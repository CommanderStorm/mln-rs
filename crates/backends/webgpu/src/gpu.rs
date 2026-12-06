//! The [`Gpu`] interface on wgpu.

use std::any::Any;
use std::ops::Range;
use std::sync::{Arc, OnceLock};

use mln_gfx::gpu::validation::{
    self, BindingsTags, BufferInfo, GeometryTags, LayoutTags, Lookup, PipelineTags, ShaderBinding, TextureInfo,
    no_pass, open_pass,
};
use mln_gfx::gpu::{
    BindGroupEntry, BindingsDesc, BindingsId, BufferDesc, BufferId, BufferUsage, Caps, ClipDepthRange, Draw,
    DynamicState, GeometryDesc, GeometryId, Gpu, GpuError, LoadOp, PassDesc, PassState, PipelineDesc, PipelineId,
    ReadbackId, ResourceId, SamplerId, Scissor, ShaderId, ShaderKey, SlotMap, StencilClearMethod, StoreOp, TextureDesc,
    TextureFormat, TextureId, TextureRegion, TextureUsage,
};
use mln_gfx::texture2d::SamplerState;
use mln_gfx::types::{TextureFilterType, TextureWrapType};
use mln_gfx::{Rgba, Size};

use crate::bundles::{self, BundleCache, BundleDraw, BundleFormats, MIN_BUNDLE_DRAWS};
use crate::index_table::IndexTable;
use crate::mipmaps::Mipmapper;
use crate::shaders::declaration;
use crate::shaders::shader_program::{self, BindingType, ShaderProgram, validated};
use crate::writes::Writes;
use crate::{CustomLayerEncoder, CustomLayerPass, Device};

/// The size of the buffers that small buffers share: uniform and storage
/// buffers in one kind of page, vertex and index buffers in another.
const PAGE: u64 = 16 << 10;

/// How a vertex buffer binds: to a draw's vertex buffer slots, and as a
/// storage buffer that a shader reads by vertex index
/// (`Caps::binds_vertex_buffers`).
const VERTEX_USAGES: wgpu::BufferUsages = wgpu::BufferUsages::VERTEX.union(wgpu::BufferUsages::STORAGE);

/// The most storage buffers that a program's vertex stage reads, which a
/// device's `max_storage_buffers_per_shader_stage` has to allow for its
/// bindings to bind vertex buffers (`Caps::binds_vertex_buffers`). A device
/// that allows fewer, such as one made with
/// `wgpu::Limits::downlevel_defaults()`, draws instances instead.
pub(crate) const VERTEX_STAGE_STORAGE_BUFFERS: u32 = 5;

/// The alignment of a small uniform or storage buffer in its page: WebGPU's
/// largest allowed `minUniformBufferOffsetAlignment`, so an offset any
/// device binds.
const UNIFORM_ALIGNMENT: u64 = 256;

/// A buffer, or the part of a shared page that a small buffer takes.
struct Buffer {
    buffer: wgpu::Buffer,
    usage: BufferUsage,
    /// Where the buffer starts in `buffer`.
    offset: u64,
    /// The bytes of `buffer` from `offset` that the buffer takes, which
    /// its writes and bindings stay in.
    size: u64,
    /// Of a buffer in a page, the end of the bytes written so far: those
    /// after it hold nothing yet, so a write may pad its copy with zeros
    /// over them. `None` for a buffer of its own.
    written: Option<u64>,
    /// Of a buffer in a page, the page's kind and the slot it takes there.
    slot: Option<(PageKind, Slot)>,
}

/// The kinds of pages that small buffers share.
#[derive(Clone, Copy)]
enum PageKind {
    /// Uniform and storage buffers.
    Uniform,
    /// Vertex and index buffers.
    Geometry,
}

/// The bytes of a page that a small buffer takes.
struct Slot {
    page: usize,
    range: Range<u64>,
}

/// A buffer that small buffers share, and which of its bytes are free: those
/// from `tail` on, and the holes before it that given-back slots left. The
/// bytes that aligning a slot skips are free again once the page empties.
struct Page {
    buffer: wgpu::Buffer,
    /// The holes, in order, neither overlapping nor touching nor reaching
    /// `tail`.
    holes: Vec<Range<u64>>,
    tail: u64,
    /// How many slots are taken, retired ones included.
    taken: usize,
    /// Whether the page was empty at the last release.
    idle: bool,
}

impl Page {
    fn new(buffer: wgpu::Buffer) -> Page {
        Page { buffer, holes: Vec::new(), tail: 0, taken: 0, idle: false }
    }

    /// `size` bytes at a multiple of `alignment` after `tail`, if they fit.
    fn take_tail(&mut self, size: u64, alignment: u64) -> Option<u64> {
        let start = self.tail.next_multiple_of(alignment);
        if start + size > PAGE {
            return None;
        }
        self.tail = start + size;
        Some(self.took(start))
    }

    /// `size` bytes at a multiple of `alignment` in the first hole they fit
    /// in, if there is one.
    fn take_hole(&mut self, size: u64, alignment: u64) -> Option<u64> {
        let (i, start) = self.holes.iter().enumerate().find_map(|(i, range)| {
            let start = range.start.next_multiple_of(alignment);
            (start + size <= range.end).then_some((i, start))
        })?;
        let Range { start: before, end: after } = self.holes[i].clone();
        let end = start + size;
        match (before < start, end < after) {
            (false, false) => drop(self.holes.remove(i)),
            (true, false) => self.holes[i] = before..start,
            (false, true) => self.holes[i] = end..after,
            (true, true) => {
                self.holes[i] = before..start;
                self.holes.insert(i + 1, end..after);
            }
        }
        Some(self.took(start))
    }

    fn took(&mut self, start: u64) -> u64 {
        self.taken += 1;
        self.idle = false;
        start
    }

    /// Frees `range`, which a slot took.
    fn give_back(&mut self, range: Range<u64>) {
        self.taken = self.taken.saturating_sub(1);
        if self.taken == 0 {
            self.holes.clear();
            self.tail = 0;
            return;
        }
        if range.end == self.tail {
            self.tail = range.start;
            if let Some(last) = self.holes.last()
                && last.end == self.tail
            {
                self.tail = last.start;
                self.holes.pop();
            }
            return;
        }
        let i = self.holes.partition_point(|hole| hole.start < range.start);
        let joins_before = i > 0 && self.holes[i - 1].end == range.start;
        let joins_after = self.holes.get(i).is_some_and(|hole| hole.start == range.end);
        match (joins_before, joins_after) {
            (true, true) => {
                self.holes[i - 1].end = self.holes[i].end;
                self.holes.remove(i);
            }
            (true, false) => self.holes[i - 1].end = range.end,
            (false, true) => self.holes[i].start = range.start,
            (false, false) => self.holes.insert(i, range),
        }
    }
}

/// The pages that small buffers of one kind share. A destroyed buffer's
/// slot is taken again once the work recorded before the destroy is
/// submitted, and a page whose slots stay free from one release to the next
/// is dropped: one that a frame's buffers free and the next frame's take
/// again stays.
struct Pages {
    label: &'static str,
    usage: wgpu::BufferUsages,
    /// By number; `None` where a page was dropped.
    pages: Vec<Option<Page>>,
    /// The page the last slot came from, which the next tries first, so
    /// that buffers made together sit together and their writes join.
    current: usize,
    /// The slots of destroyed buffers. Until the work recorded before the
    /// destroy is submitted, that work may still read them, and a write to
    /// them would land ahead of it.
    retired: Vec<Slot>,
}

impl Pages {
    fn new(label: &'static str, usage: wgpu::BufferUsages) -> Pages {
        Pages { label, usage, pages: Vec::new(), current: 0, retired: Vec::new() }
    }

    /// `size` bytes at a multiple of `alignment` in a page, a new one where
    /// none has room: the page and the slot. An empty buffer takes a slot of
    /// a word, so that every slot holds bytes of its own to give back.
    fn allocate(&mut self, device: &wgpu::Device, size: u64, alignment: u64) -> Result<(wgpu::Buffer, Slot), GpuError> {
        let size = size.max(wgpu::COPY_BUFFER_ALIGNMENT);
        let slot = |page: usize, offset: u64| Slot { page, range: offset..offset + size };
        // A tail first, where slots taken one after another sit together and
        // their writes join one copy; then the holes, before a new page.
        let tails = std::iter::once(self.current).chain(0..self.pages.len()).map(|n| (n, false));
        let holes = (0..self.pages.len()).map(|n| (n, true));
        for (n, hole) in tails.chain(holes) {
            let Some(Some(page)) = self.pages.get_mut(n) else {
                continue;
            };
            let taken = if hole { page.take_hole(size, alignment) } else { page.take_tail(size, alignment) };
            if let Some(offset) = taken {
                self.current = n;
                return Ok((page.buffer.clone(), slot(n, offset)));
            }
        }
        let buffer = validated(device, || {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(self.label),
                size: PAGE,
                usage: self.usage,
                mapped_at_creation: false,
            })
        })
        .map_err(|error| GpuError::Invalid(format!("{}: {error}", self.label)))?;
        let mut page = Page::new(buffer.clone());
        let offset =
            page.take_tail(size, alignment).ok_or_else(|| GpuError::Invalid(format!("{size} bytes in a page")))?;
        let n = self.pages.iter().position(Option::is_none).unwrap_or(self.pages.len());
        match self.pages.get_mut(n) {
            Some(empty) => *empty = Some(page),
            None => self.pages.push(Some(page)),
        }
        self.current = n;
        Ok((buffer, slot(n, offset)))
    }

    /// Frees the retired slots, once the work that may read them is
    /// submitted, and drops the pages that were empty at the last release
    /// and still are.
    fn release(&mut self) {
        for Slot { page, range } in self.retired.drain(..) {
            if let Some(Some(page)) = self.pages.get_mut(page) {
                page.give_back(range);
            }
        }
        for slot in &mut self.pages {
            if let Some(page) = slot
                && page.taken == 0
            {
                if page.idle {
                    *slot = None;
                } else {
                    page.idle = true;
                }
            }
        }
        while matches!(self.pages.last(), Some(None)) {
            self.pages.pop();
        }
    }
}

struct Texture {
    texture: wgpu::Texture,
    /// The view of every level, which shaders sample.
    view: wgpu::TextureView,
    /// Of a texture with mips, a view of each level, which passes draw into
    /// level 0 of.
    levels: Vec<wgpu::TextureView>,
    /// Of a texture whose mips a compute pass writes, what the write of each
    /// level binds, made when its mips are first written.
    mip_groups: Vec<wgpu::BindGroup>,
}

impl Texture {
    /// The view of level 0, which passes draw into.
    fn attachment(&self) -> &wgpu::TextureView {
        self.levels.first().unwrap_or(&self.view)
    }
}

/// A compiled program, and what it reads from its bindings.
struct Shader {
    program: ShaderProgram,
    reads: Vec<ShaderBinding>,
}

struct Pipeline {
    pipeline: wgpu::RenderPipeline,
    tags: PipelineTags,
    /// Whether the pipeline reads or writes the pass's dynamic stencil
    /// reference (`wgpu-core`'s `PipelineFlags::STENCIL_REFERENCE` predicate).
    needs_stencil_reference: bool,
}

/// A shader's bind groups, by the pipeline layout's slot, and the slot of
/// its group of `globalIndex`.
struct Bindings {
    groups: Vec<BindGroup>,
    index_slot: Option<u32>,
    tags: BindingsTags,
}

/// A bind group, the slot it binds at, and the entries it binds, which
/// tell it apart from another bindings' group of the same shader.
struct BindGroup {
    slot: u32,
    group: wgpu::BindGroup,
    entries: Vec<BindGroupEntry>,
}

/// The vertex buffers and the index buffer of a draw, each with the range
/// of its wgpu buffer that it binds: from its offset to the end of its
/// buffer, which in a page is short of the page's end.
struct Geometry {
    vertex_buffers: Vec<(wgpu::Buffer, Range<u64>)>,
    index_buffer: (wgpu::Buffer, Range<u64>),
    /// The ids and offsets of the vertex buffers and of the index buffer,
    /// which a draw compares with what the pass has bound.
    vertex_ids: Vec<(BufferId, u64)>,
    index_id: (BufferId, u64),
    tags: GeometryTags,
}

/// A texture's texels, copied into a buffer that the CPU maps.
struct Readback {
    buffer: wgpu::Buffer,
    /// The bytes in each row of `buffer`, which WebGPU pads, and of the
    /// texels.
    padded_bytes_per_row: usize,
    bytes_per_row: usize,
    rows: usize,
    #[cfg_attr(target_family = "wasm", expect(dead_code, reason = "a browser can't wait for a submission"))]
    submission: wgpu::SubmissionIndex,
    /// How the map ended, once it has.
    mapped: Arc<OnceLock<Result<(), wgpu::BufferAsyncError>>>,
}

/// The pass draws record into, and what the draws so far set on it.
/// Resource bindings currently set on a render pass or render bundle encoder,
/// deduplicated across consecutive draws.
#[derive(Default)]
struct BoundResources {
    /// The vertex buffers bound, by slot, and the index buffer, as
    /// [`Geometry::vertex_ids`]: geometries of other indices or attributes often
    /// share vertex buffers.
    vertex_buffers: Vec<(BufferId, u64)>,
    index_buffer: Option<(BufferId, u64)>,
    /// The bindings whose group each slot holds, by slot: consecutive
    /// draws' bindings often bind a group of the same resources.
    groups: Vec<Option<BindingsId>>,
}

impl BoundResources {
    fn clear(&mut self) {
        self.vertex_buffers.clear();
        self.index_buffer = None;
        self.groups.clear();
    }
}

struct OpenPass {
    pass: wgpu::RenderPass<'static>,
    /// Whether a pipeline statistics query counts the pass's work.
    #[cfg(feature = "bench")]
    counted: bool,
    state: PassState,
    /// The wgpu formats of its attachments, which a custom layer's pass
    /// tells.
    color_format: Option<wgpu::TextureFormat>,
    depth_stencil_format: Option<wgpu::TextureFormat>,
    bound: BoundResources,
    /// Clamped dynamic state shared by the draws buffered in
    /// [`WebGpu::pending_draws`].
    pending_dynamic: Option<DynamicState>,
}

impl OpenPass {
    /// Forgets what the draws set, as after a custom layer drew.
    fn forget_state(&mut self) {
        self.state.forget();
        self.bound.clear();
    }

    /// Forgets the state cleared by `wgpu::RenderPass::execute_bundles` while
    /// preserving dynamic state (`viewport`, `scissor`, `stencil_reference`,
    /// `blend_constant`), which WebGPU inherits and keeps across bundles.
    fn forget_bundle_state(&mut self) {
        self.state.pipeline = None;
        self.state.bindings = None;
        self.state.global_index = None;
        self.state.geometry = None;
        self.bound.clear();
    }
}

/// A [`Gpu`] on a WebGPU [`Device`].
///
/// A shader's groups are WebGPU bind groups, made with the bindings.
/// `globalIndex` is a dynamic offset into a table of indices. Draws record
/// into a pass of the frame's command encoder at once, setting only what
/// changed since the draw before.
///
/// Small buffers share larger ones, so that buffers made together sit
/// together, their writes join one copy, and a frame that remakes many
/// small buffers makes few wgpu buffers. Writes are gathered and copied into
/// place ahead of the next flush's commands.
///
/// On a browser's WebGPU, a `create_*` call returns before the browser
/// validates it, so a rejected descriptor reaches the device's
/// uncaptured-error callback instead of the call's result.
pub struct WebGpu {
    device: Device,
    caps: Caps,
    index_table: IndexTable,
    buffers: SlotMap<BufferId, Buffer>,
    /// The pages that small uniform and storage buffers take slots of.
    uniform_pages: Pages,
    /// The pages that small vertex and index buffers take slots of.
    geometry_pages: Pages,
    /// The alignment of the offset a storage buffer binds at, which a small
    /// vertex buffer starts at in its page.
    storage_alignment: u64,
    writes: Writes,
    textures: SlotMap<TextureId, Texture>,
    samplers: SlotMap<SamplerId, wgpu::Sampler>,
    shaders: SlotMap<ShaderId, Shader>,
    layout_tags: LayoutTags,
    pipelines: SlotMap<PipelineId, Pipeline>,
    bindings: SlotMap<BindingsId, Bindings>,
    geometries: SlotMap<GeometryId, Geometry>,
    dependents: validation::Dependents,
    readbacks: SlotMap<ReadbackId, Readback>,
    /// What draws mips, made for the first texture whose mips are made.
    mipmapper: Option<Mipmapper>,
    /// The buffer of the last readback taken, which the next readback of
    /// its size copies into, as a frame read back each time is.
    spare_readback: Option<wgpu::Buffer>,
    /// The commands recorded since the last flush.
    encoder: Option<wgpu::CommandEncoder>,
    pass: Option<OpenPass>,
    /// Draws buffered for the current constant-dynamic-state run in `pass`,
    /// reused across passes and frames.
    pending_draws: Vec<BundleDraw>,
    /// Cached `wgpu::RenderBundle`s for steady-state draw runs.
    bundles: BundleCache,
    /// The pipeline statistics and timestamp queries of each pass, where
    /// the device has them.
    #[cfg(feature = "bench")]
    queries: Option<crate::bench::Queries>,
}

impl WebGpu {
    /// How many textures the `WebGpu` has, imports included.
    #[cfg(test)]
    pub(crate) fn texture_count(&self) -> usize {
        self.textures.len()
    }

    /// How many pages small buffers share.
    #[cfg(test)]
    pub(crate) fn page_count(&self) -> usize {
        [&self.uniform_pages, &self.geometry_pages].iter().map(|pages| pages.pages.iter().flatten().count()).sum()
    }

    #[must_use]
    pub fn new(device: &Device) -> WebGpu {
        let limits = device.device().limits();
        let caps = Caps {
            buffer_offset_alignment: limits
                .min_uniform_buffer_offset_alignment
                .max(limits.min_storage_buffer_offset_alignment),
            max_texture_size: limits.max_texture_dimension_2d,
            half_float_render_targets: true,
            clip_depth: ClipDepthRange::ZeroToOne,
            render_target_depth: Some(TextureFormat::Depth32Float),
            stencil_clear: StencilClearMethod::Draw,
            cpu_rasterizer: device.adapter_info().device_type == wgpu::DeviceType::Cpu,
            max_line_width: 1.0,
            binds_vertex_buffers: limits.max_storage_buffers_per_shader_stage >= VERTEX_STAGE_STORAGE_BUFFERS,
            shader_tile_clip: true,
        };
        WebGpu {
            index_table: IndexTable::new(device.device()),
            device: device.clone(),
            caps,
            buffers: SlotMap::with_key(),
            uniform_pages: Pages::new(
                "uniform page",
                wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            ),
            geometry_pages: Pages::new(
                "geometry page",
                VERTEX_USAGES | wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            ),
            storage_alignment: u64::from(limits.min_storage_buffer_offset_alignment).max(wgpu::COPY_BUFFER_ALIGNMENT),
            writes: Writes::default(),
            textures: SlotMap::with_key(),
            samplers: SlotMap::with_key(),
            shaders: SlotMap::with_key(),
            layout_tags: LayoutTags::default(),
            pipelines: SlotMap::with_key(),
            bindings: SlotMap::with_key(),
            geometries: SlotMap::with_key(),
            dependents: validation::Dependents::default(),
            readbacks: SlotMap::with_key(),
            mipmapper: None,
            spare_readback: None,
            #[cfg(feature = "bench")]
            queries: crate::bench::Queries::new(device.device())
                .map(|queries| queries.timed(device.device(), device.queue())),
            encoder: None,
            pass: None,
            pending_draws: Vec::new(),
            bundles: BundleCache::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn bundle_stats(&self) -> (usize, usize, usize) {
        (self.bundles.len(), self.bundles.promotions, self.bundles.hits)
    }

    /// The device the backend renders on.
    pub(crate) fn device(&self) -> &Device {
        &self.device
    }

    /// Takes a texture made elsewhere, such as a surface's frame, as a
    /// texture of this backend. Destroying it drops this backend's
    /// reference.
    pub fn import_texture(&mut self, texture: &wgpu::Texture) -> TextureId {
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.textures.insert(Texture { texture: texture.clone(), view, levels: Vec::new(), mip_groups: Vec::new() })
    }

    /// The wgpu texture of `texture`.
    #[cfg(test)]
    pub(crate) fn native_texture(&self, texture: TextureId) -> Option<&wgpu::Texture> {
        self.textures.get(texture).map(|texture| &texture.texture)
    }

    /// The wgpu buffer that `readback` copies into.
    #[cfg(test)]
    pub(crate) fn readback_buffer(&self, readback: ReadbackId) -> Option<&wgpu::Buffer> {
        self.readbacks.get(readback).map(|readback| &readback.buffer)
    }

    /// Submits the commands since the last flush after the copies of the
    /// writes made so far, with `then` recorded after them.
    fn submit(&mut self, then: impl FnOnce(&mut wgpu::CommandEncoder)) -> Result<wgpu::SubmissionIndex, GpuError> {
        let mut encoder = self.encoder.take().unwrap_or_else(|| {
            self.device.device().create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("frame") })
        });
        then(&mut encoder);
        #[cfg(feature = "bench")]
        let measured = self.queries.as_mut().and_then(|queries| queries.resolve(self.device.device(), &mut encoder));
        // wgpu reports what it rejects in the passes when they finish. The
        // writes stay for the next flush.
        let command_buffer = self.validated("flush", |_| encoder.finish())?;
        let writes = self.writes.encode(self.device.device(), self.device.queue());
        let submission = self.device.queue().submit(writes.into_iter().chain([command_buffer]));
        self.writes.submitted();
        self.uniform_pages.release();
        self.geometry_pages.release();
        #[cfg(feature = "bench")]
        if let Some(measured) = measured {
            crate::bench::Queries::read_back(measured);
        }
        Ok(submission)
    }

    fn info(&self) -> (impl Fn(BufferId) -> Option<BufferInfo> + '_, impl Fn(TextureId) -> Option<TextureInfo> + '_) {
        let buffer =
            |id| self.buffers.get(id).map(|buffer: &Buffer| BufferInfo { usage: buffer.usage, size: buffer.size });
        let texture = |id| self.textures.get(id).map(|texture: &Texture| texture_info(&texture.texture));
        (buffer, texture)
    }

    /// Begins a pass of `desc`, which the checks passed, on the frame's
    /// encoder. Returns it, and the formats of its color and depth-stencil
    /// attachments.
    fn begin_render_pass(
        &mut self,
        desc: &PassDesc<'_>,
    ) -> Result<(wgpu::RenderPass<'static>, Option<wgpu::TextureFormat>, Option<wgpu::TextureFormat>), GpuError> {
        let texture = |id| self.textures.get(id).ok_or(GpuError::UnknownId("texture"));
        let color = desc
            .color
            .map(|attachment| Ok::<_, GpuError>((texture(attachment.texture)?, attachment.load)))
            .transpose()?;
        let depth_stencil = desc
            .depth_stencil
            .map(|attachment| Ok::<_, GpuError>((texture(attachment.texture)?, attachment)))
            .transpose()?;
        let color_format = color.map(|(texture, _)| texture.texture.format());
        let depth_stencil_format = depth_stencil.map(|(texture, _)| texture.texture.format());
        let color_attachment = color.map(|(texture, load)| wgpu::RenderPassColorAttachment {
            view: texture.attachment(),
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: match load {
                    LoadOp::Load => wgpu::LoadOp::Load,
                    LoadOp::Clear(color) => wgpu::LoadOp::Clear(wgpu_color(color)),
                },
                store: wgpu::StoreOp::Store,
            },
        });
        let depth_stencil_attachment =
            depth_stencil.map(|(texture, attachment)| wgpu::RenderPassDepthStencilAttachment {
                view: texture.attachment(),
                depth_ops: Some(wgpu::Operations {
                    load: match attachment.depth {
                        LoadOp::Load => wgpu::LoadOp::Load,
                        LoadOp::Clear(depth) => wgpu::LoadOp::Clear(depth),
                    },
                    store: wgpu_store(attachment.depth_store),
                }),
                stencil_ops: texture.texture.format().has_stencil_aspect().then_some(wgpu::Operations {
                    load: match attachment.stencil {
                        LoadOp::Load => wgpu::LoadOp::Load,
                        LoadOp::Clear(stencil) => wgpu::LoadOp::Clear(stencil),
                    },
                    store: wgpu_store(attachment.stencil_store),
                }),
            });
        let device = self.device.device();
        let encoder = self.encoder.get_or_insert_with(|| {
            device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("frame") })
        });
        #[cfg(feature = "bench")]
        let timestamp_writes = self.queries.as_ref().and_then(crate::bench::Queries::timestamp_writes);
        #[cfg(not(feature = "bench"))]
        let timestamp_writes = None;
        let pass = encoder
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(desc.label),
                color_attachments: &[color_attachment],
                depth_stencil_attachment,
                timestamp_writes,
                occlusion_query_set: None,
                multiview_mask: None,
            })
            .forget_lifetime();
        Ok((pass, color_format, depth_stencil_format))
    }

    /// Blocks until the GPU has finished `submission`, or everything
    /// submitted with `None`.
    #[cfg(not(target_family = "wasm"))]
    fn wait_for(&self, submission: Option<&wgpu::SubmissionIndex>) -> Result<(), GpuError> {
        /// How long the wait goes on asking after waits that reported a
        /// timeout.
        const WAIT_AGAIN_LIMIT: std::time::Duration = std::time::Duration::from_secs(1);
        let device = self.device.device();
        let wait = || device.poll(wgpu::PollType::Wait { submission_index: submission.cloned(), timeout: None });
        // A wait without a timeout can still report one: PowerVR's Vulkan
        // driver on Android ends the wait shortly before the fence value
        // that wgpu reads afterwards shows the submission finished. Waiting
        // again returns at once then, so this asks until the value caught up.
        let start = web_time::Instant::now();
        let mut waited = wait();
        while matches!(waited, Err(wgpu::PollError::Timeout)) && start.elapsed() < WAIT_AGAIN_LIMIT {
            waited = wait();
        }
        waited.map(drop).map_err(|error| GpuError::Invalid(format!("waiting for the GPU: {error}")))
    }

    /// `size` bytes of a page that small uniform and storage buffers share:
    /// the page, and the slot, at a multiple of [`UNIFORM_ALIGNMENT`].
    fn allocate_uniform(&mut self, size: u64) -> Result<(wgpu::Buffer, Slot), GpuError> {
        let size = size.next_multiple_of(UNIFORM_ALIGNMENT);
        self.uniform_pages.allocate(self.device.device(), size, UNIFORM_ALIGNMENT)
    }

    /// `size` bytes of a page that small vertex and index buffers share:
    /// the page, and the slot, at a multiple of `alignment`.
    fn allocate_geometry(&mut self, size: u64, alignment: u64) -> Result<(wgpu::Buffer, Slot), GpuError> {
        self.geometry_pages.allocate(self.device.device(), size, alignment)
    }

    /// A buffer that binds as a uniform or a storage buffer.
    fn create_uniform_buffer(&self, label: &str, size: u64) -> Result<wgpu::Buffer, GpuError> {
        self.validated(label, |device| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        })
    }

    /// Runs `create` in a validation error scope, as the error of the call
    /// that `what` names.
    fn validated<T>(&self, what: &str, create: impl FnOnce(&wgpu::Device) -> T) -> Result<T, GpuError> {
        let device = self.device.device();
        validated(device, || create(device)).map_err(|error| GpuError::Invalid(format!("{what}: {error}")))
    }

    /// Encodes the buffered constant-dynamic-state run in `pending_draws` into
    /// the open pass, either directly or through a cached `wgpu::RenderBundle`.
    fn flush_pending_draws(&mut self) -> Result<(), GpuError> {
        if self.pending_draws.is_empty() {
            return Ok(());
        }
        let WebGpu { device, index_table, pipelines, bindings, geometries, bundles, pending_draws, pass, .. } = self;
        let Some(open) = pass.as_mut() else {
            pending_draws.clear();
            return Ok(());
        };
        let current_stencil = if let Some(dynamic) = open.pending_dynamic.take() {
            let changes = open.state.update_dynamic(dynamic);
            if let Some((min, max)) = changes.depth_range {
                let size = open.state.target.size;
                open.pass.set_viewport(0.0, 0.0, size.width as f32, size.height as f32, min, max);
            }
            if let Some(Scissor { x, y, width, height }) = changes.scissor {
                open.pass.set_scissor_rect(x, y, width, height);
            }
            if let Some(reference) = changes.stencil_reference {
                open.pass.set_stencil_reference(reference);
            }
            if let Some(color) = changes.blend_constant {
                open.pass.set_blend_constant(wgpu_color(color));
            }
            dynamic.stencil_reference
        } else {
            0
        };
        let mut max_index = None;
        for draw in pending_draws.iter() {
            if let Some(entry) = bindings.get(draw.bindings)
                && entry.index_slot.is_some()
            {
                max_index = Some(max_index.map_or(draw.global_index, |m: u32| m.max(draw.global_index)));
            }
        }
        if let Some(max_index) = max_index
            && index_table.reserve(device.device(), device.queue(), max_index).is_some()
        {
            bundles.clear();
        }

        let execute_bundle = |open: &mut OpenPass, bundle: &wgpu::RenderBundle| {
            // wgpu-core 30.0.1 only forwards `set_stencil_reference` to the raw
            // command encoder when a pipeline with `STENCIL_REFERENCE` is bound
            // on the parent pass, and `execute_bundles` does not flush a
            // deferred reference (nor set the default 0 on Vulkan). Bind one
            // right before replay when the bundle relies on the reference.
            if let Some(pipeline) = pending_draws
                .iter()
                .find_map(|draw| pipelines.get(draw.pipeline).filter(|pipeline| pipeline.needs_stencil_reference))
            {
                open.pass.set_pipeline(&pipeline.pipeline);
                open.pass.set_stencil_reference(current_stencil);
            }
            open.pass.execute_bundles(std::iter::once(bundle));
            open.forget_bundle_state();
        };

        let result = if pending_draws.len() >= MIN_BUNDLE_DRAWS {
            let formats = BundleFormats { color: open.color_format, depth_stencil: open.depth_stencil_format };
            match bundles.lookup(formats, pending_draws) {
                bundles::Lookup::Hit(bundle) => {
                    execute_bundle(open, bundle);
                    Ok(())
                }
                bundles::Lookup::Promote { hash } => {
                    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        record_bundle(
                            device.device(),
                            formats,
                            pending_draws,
                            pipelines,
                            bindings,
                            geometries,
                            index_table,
                        )
                    })) {
                        Ok(Ok(recorded)) => {
                            let bundle = bundles.insert(hash, formats, pending_draws, recorded);
                            execute_bundle(open, bundle);
                            Ok(())
                        }
                        Ok(Err(error)) => Err(error),
                        Err(_) => {
                            bundles.disable();
                            tracing::warn!(
                                target: crate::log_target::RENDER,
                                "WebGPU render bundle recording panicked; disabling bundle caching for this instance"
                            );
                            encode_direct_draws(open, pending_draws, index_table, pipelines, bindings, geometries)
                        }
                    }
                }
                bundles::Lookup::FirstSight => {
                    encode_direct_draws(open, pending_draws, index_table, pipelines, bindings, geometries)
                }
            }
        } else {
            encode_direct_draws(open, pending_draws, index_table, pipelines, bindings, geometries)
        };
        pending_draws.clear();
        result
    }
}

/// Whether `a` and `b` (with already-clamped scissors) have identical dynamic
/// state for WebGPU (which ignores `line_width`).
fn same_webgpu_dynamic(a: DynamicState, b: DynamicState) -> bool {
    a.depth_range == b.depth_range
        && a.scissor == b.scissor
        && a.stencil_reference == b.stencil_reference
        && a.blend_constant == b.blend_constant
}

/// Draw commands shared by `wgpu::RenderPass` and `wgpu::RenderBundleEncoder`.
trait DrawEncoder<'a> {
    fn set_pipeline(&mut self, pipeline: &'a wgpu::RenderPipeline);
    fn set_bind_group(&mut self, slot: u32, group: &'a wgpu::BindGroup, offsets: &[u32]);
    fn set_vertex_buffer(&mut self, slot: u32, slice: wgpu::BufferSlice<'a>);
    fn set_index_buffer(&mut self, slice: wgpu::BufferSlice<'a>, format: wgpu::IndexFormat);
    fn draw_indexed(&mut self, indices: Range<u32>, base_vertex: i32, instances: Range<u32>);
}

impl<'a> DrawEncoder<'a> for wgpu::RenderPass<'static> {
    fn set_pipeline(&mut self, pipeline: &'a wgpu::RenderPipeline) {
        wgpu::RenderPass::set_pipeline(self, pipeline);
    }

    fn set_bind_group(&mut self, slot: u32, group: &'a wgpu::BindGroup, offsets: &[u32]) {
        wgpu::RenderPass::set_bind_group(self, slot, group, offsets);
    }

    fn set_vertex_buffer(&mut self, slot: u32, slice: wgpu::BufferSlice<'a>) {
        wgpu::RenderPass::set_vertex_buffer(self, slot, slice);
    }

    fn set_index_buffer(&mut self, slice: wgpu::BufferSlice<'a>, format: wgpu::IndexFormat) {
        wgpu::RenderPass::set_index_buffer(self, slice, format);
    }

    fn draw_indexed(&mut self, indices: Range<u32>, base_vertex: i32, instances: Range<u32>) {
        wgpu::RenderPass::draw_indexed(self, indices, base_vertex, instances);
    }
}

impl<'a> DrawEncoder<'a> for wgpu::RenderBundleEncoder<'a> {
    fn set_pipeline(&mut self, pipeline: &'a wgpu::RenderPipeline) {
        wgpu::RenderBundleEncoder::set_pipeline(self, pipeline);
    }

    fn set_bind_group(&mut self, slot: u32, group: &'a wgpu::BindGroup, offsets: &[u32]) {
        wgpu::RenderBundleEncoder::set_bind_group(self, slot, group, offsets);
    }

    fn set_vertex_buffer(&mut self, slot: u32, slice: wgpu::BufferSlice<'a>) {
        wgpu::RenderBundleEncoder::set_vertex_buffer(self, slot, slice);
    }

    fn set_index_buffer(&mut self, slice: wgpu::BufferSlice<'a>, format: wgpu::IndexFormat) {
        wgpu::RenderBundleEncoder::set_index_buffer(self, slice, format);
    }

    fn draw_indexed(&mut self, indices: Range<u32>, base_vertex: i32, instances: Range<u32>) {
        wgpu::RenderBundleEncoder::draw_indexed(self, indices, base_vertex, instances);
    }
}

/// Bound pipeline, bindings, global index, and geometry ids tracked across a
/// sequence of draws.
struct DrawIds {
    pipeline: Option<PipelineId>,
    bindings: Option<BindingsId>,
    global_index: Option<u32>,
    geometry: Option<GeometryId>,
}

/// Encodes `draws` into `encoder`, deduplicating pipeline, bind group, and
/// buffer transitions through `ids` and `bound`.
#[expect(clippy::too_many_arguments, reason = "disjoint field borrows of WebGpu")]
fn encode_draw_run<'a>(
    encoder: &mut impl DrawEncoder<'a>,
    ids: &mut DrawIds,
    bound: &mut BoundResources,
    draws: &[BundleDraw],
    index_table: &'a IndexTable,
    pipelines: &'a SlotMap<PipelineId, Pipeline>,
    bindings_map: &'a SlotMap<BindingsId, Bindings>,
    geometries: &'a SlotMap<GeometryId, Geometry>,
) -> Result<(), GpuError> {
    for draw in draws {
        let pipeline = pipelines.require(draw.pipeline)?;
        let bindings = bindings_map.require(draw.bindings)?;
        let geometry = geometries.require(draw.geometry)?;
        if ids.pipeline != Some(draw.pipeline) {
            ids.pipeline = Some(draw.pipeline);
            encoder.set_pipeline(&pipeline.pipeline);
        }
        let bindings_changed = ids.bindings != Some(draw.bindings);
        if bindings_changed {
            ids.bindings = Some(draw.bindings);
            for group in &bindings.groups {
                let slot = group.slot as usize;
                if bound.groups.len() <= slot {
                    bound.groups.resize(slot + 1, None);
                }
                let held = bound.groups[slot].replace(draw.bindings).and_then(|id| bindings_map.get(id));
                // A group of the same shader and entries binds the same
                // resources with the same layout, so the slot keeps it.
                let holds = held.is_some_and(|held| {
                    held.tags.shader == bindings.tags.shader
                        && held.groups.iter().any(|held| held.slot == group.slot && held.entries == group.entries)
                });
                if !holds {
                    encoder.set_bind_group(group.slot, &group.group, &[]);
                }
            }
        }
        if let Some(slot) = bindings.index_slot
            && (bindings_changed || ids.global_index != Some(draw.global_index))
        {
            let (group, offset) = index_table
                .get(draw.global_index)
                .ok_or_else(|| GpuError::Invalid(format!("global index {}", draw.global_index)))?;
            encoder.set_bind_group(slot, group, &[offset]);
            ids.global_index = Some(draw.global_index);
            if let Some(held) = bound.groups.get_mut(slot as usize) {
                *held = None;
            }
        }
        if ids.geometry != Some(draw.geometry) {
            ids.geometry = Some(draw.geometry);
            for (slot, ((buffer, range), id)) in geometry.vertex_buffers.iter().zip(&geometry.vertex_ids).enumerate() {
                if bound.vertex_buffers.get(slot) != Some(id) {
                    encoder.set_vertex_buffer(slot as u32, buffer.slice(range.clone()));
                    match bound.vertex_buffers.get_mut(slot) {
                        Some(entry) => *entry = *id,
                        None => bound.vertex_buffers.push(*id),
                    }
                }
            }
            if bound.index_buffer != Some(geometry.index_id) {
                let (buffer, range) = &geometry.index_buffer;
                encoder.set_index_buffer(buffer.slice(range.clone()), wgpu::IndexFormat::Uint16);
                bound.index_buffer = Some(geometry.index_id);
            }
        }
        let indices = draw.first_index..draw.first_index + draw.index_count;
        let instances = draw.first_instance..draw.first_instance + draw.instance_count;
        encoder.draw_indexed(indices, draw.base_vertex, instances);
    }
    Ok(())
}

/// Encodes `draws` directly into `open.pass`, updating `open`'s tracked state.
fn encode_direct_draws(
    open: &mut OpenPass,
    draws: &[BundleDraw],
    index_table: &IndexTable,
    pipelines: &SlotMap<PipelineId, Pipeline>,
    bindings_map: &SlotMap<BindingsId, Bindings>,
    geometries: &SlotMap<GeometryId, Geometry>,
) -> Result<(), GpuError> {
    let mut ids = DrawIds {
        pipeline: open.state.pipeline,
        bindings: open.state.bindings,
        global_index: open.state.global_index,
        geometry: open.state.geometry,
    };
    let result = encode_draw_run(
        &mut open.pass,
        &mut ids,
        &mut open.bound,
        draws,
        index_table,
        pipelines,
        bindings_map,
        geometries,
    );
    open.state.pipeline = ids.pipeline;
    open.state.bindings = ids.bindings;
    open.state.global_index = ids.global_index;
    open.state.geometry = ids.geometry;
    result
}

/// Records `draws` into a reusable `wgpu::RenderBundle`, deduplicating state
/// transitions across consecutive draws within the bundle.
fn record_bundle(
    device: &wgpu::Device,
    formats: BundleFormats,
    draws: &[BundleDraw],
    pipelines: &SlotMap<PipelineId, Pipeline>,
    bindings_map: &SlotMap<BindingsId, Bindings>,
    geometries: &SlotMap<GeometryId, Geometry>,
    index_table: &IndexTable,
) -> Result<wgpu::RenderBundle, GpuError> {
    let color_formats = [formats.color];
    let depth_stencil = formats.depth_stencil.map(|format| wgpu::RenderBundleDepthStencil {
        format,
        depth_read_only: false,
        stencil_read_only: !format.has_stencil_aspect(),
    });
    let mut encoder = device.create_render_bundle_encoder(&wgpu::RenderBundleEncoderDescriptor {
        label: Some("draw run"),
        color_formats: &color_formats,
        depth_stencil,
        sample_count: 1,
        multiview: None,
    });
    let mut ids = DrawIds { pipeline: None, bindings: None, global_index: None, geometry: None };
    let mut bound = BoundResources::default();
    encode_draw_run(&mut encoder, &mut ids, &mut bound, draws, index_table, pipelines, bindings_map, geometries)?;
    Ok(encoder.finish(&wgpu::RenderBundleDescriptor { label: Some("draw run") }))
}

/// What the checks read of `texture`.
fn texture_info(texture: &wgpu::Texture) -> TextureInfo {
    let usage = texture.usage();
    TextureInfo {
        format: from_wgpu_format(texture.format()),
        size: Size { width: texture.width(), height: texture.height() },
        usage: TextureUsage {
            sampled: usage.contains(wgpu::TextureUsages::TEXTURE_BINDING),
            render_target: usage.contains(wgpu::TextureUsages::RENDER_ATTACHMENT),
            copy_src: usage.contains(wgpu::TextureUsages::COPY_SRC),
        },
    }
}

fn wgpu_color(color: Rgba) -> wgpu::Color {
    wgpu::Color { r: f64::from(color.r), g: f64::from(color.g), b: f64::from(color.b), a: f64::from(color.a) }
}

fn wgpu_store(store: StoreOp) -> wgpu::StoreOp {
    match store {
        StoreOp::Store => wgpu::StoreOp::Store,
        StoreOp::Discard => wgpu::StoreOp::Discard,
    }
}

fn texture_format(format: TextureFormat) -> wgpu::TextureFormat {
    match format {
        // WGSL reads an alpha texture's one channel as red.
        TextureFormat::R8Unorm | TextureFormat::A8Unorm => wgpu::TextureFormat::R8Unorm,
        TextureFormat::R16Float => wgpu::TextureFormat::R16Float,
        TextureFormat::R32Float => wgpu::TextureFormat::R32Float,
        TextureFormat::Rgba8Unorm => wgpu::TextureFormat::Rgba8Unorm,
        TextureFormat::Rgba8UnormSrgb => wgpu::TextureFormat::Rgba8UnormSrgb,
        TextureFormat::Bgra8Unorm => wgpu::TextureFormat::Bgra8Unorm,
        TextureFormat::Bgra8UnormSrgb => wgpu::TextureFormat::Bgra8UnormSrgb,
        TextureFormat::Rgb10a2Unorm => wgpu::TextureFormat::Rgb10a2Unorm,
        TextureFormat::Rgba16Float => wgpu::TextureFormat::Rgba16Float,
        TextureFormat::Rgba32Float => wgpu::TextureFormat::Rgba32Float,
        TextureFormat::Depth32Float => wgpu::TextureFormat::Depth32Float,
        TextureFormat::Depth24PlusStencil8 => wgpu::TextureFormat::Depth24PlusStencil8,
        TextureFormat::Depth32FloatStencil8 => wgpu::TextureFormat::Depth32FloatStencil8,
    }
}

/// What `shader` reads from its bindings, by the shaders' ids.
fn shader_bindings(shader: &ShaderProgram) -> Vec<ShaderBinding> {
    let mut bindings = Vec::new();
    for &group in shader.bind_group_order() {
        if Some(group) == shader.index_group() {
            continue;
        }
        for info in shader.binding_infos(group) {
            let binding = match info.kind {
                BindingType::UniformBuffer | BindingType::ReadOnlyStorageBuffer => {
                    ShaderBinding::Buffer { id: info.binding, min_size: info.min_size }
                }
                BindingType::Sampler
                | BindingType::NonFilteringSampler
                | BindingType::Texture
                | BindingType::UnfilterableTexture => {
                    ShaderBinding::Texture { slot: declaration::texture_slot(info.binding) as u32 }
                }
            };
            ShaderBinding::merge(&mut bindings, binding);
        }
    }
    bindings
}

/// The format of `format`, `None` for a format the interface has no name
/// for.
pub(crate) fn from_wgpu_format(format: wgpu::TextureFormat) -> Option<TextureFormat> {
    Some(match format {
        wgpu::TextureFormat::R8Unorm => TextureFormat::R8Unorm,
        wgpu::TextureFormat::R16Float => TextureFormat::R16Float,
        wgpu::TextureFormat::R32Float => TextureFormat::R32Float,
        wgpu::TextureFormat::Rgba8Unorm => TextureFormat::Rgba8Unorm,
        wgpu::TextureFormat::Rgba8UnormSrgb => TextureFormat::Rgba8UnormSrgb,
        wgpu::TextureFormat::Bgra8Unorm => TextureFormat::Bgra8Unorm,
        wgpu::TextureFormat::Bgra8UnormSrgb => TextureFormat::Bgra8UnormSrgb,
        wgpu::TextureFormat::Rgb10a2Unorm => TextureFormat::Rgb10a2Unorm,
        wgpu::TextureFormat::Rgba16Float => TextureFormat::Rgba16Float,
        wgpu::TextureFormat::Rgba32Float => TextureFormat::Rgba32Float,
        wgpu::TextureFormat::Depth32Float => TextureFormat::Depth32Float,
        wgpu::TextureFormat::Depth24PlusStencil8 => TextureFormat::Depth24PlusStencil8,
        wgpu::TextureFormat::Depth32FloatStencil8 => TextureFormat::Depth32FloatStencil8,
        _ => return None,
    })
}

impl Gpu for WebGpu {
    fn caps(&self) -> &Caps {
        &self.caps
    }

    fn create_buffer(&mut self, desc: &BufferDesc<'_>) -> Result<BufferId, GpuError> {
        let size = desc.size.next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT);
        let usage = match desc.usage {
            BufferUsage::Vertex | BufferUsage::Index if size <= PAGE / 4 => {
                // A vertex buffer starts where a storage buffer may bind.
                let alignment = match desc.usage {
                    BufferUsage::Vertex => self.storage_alignment,
                    _ => wgpu::COPY_BUFFER_ALIGNMENT,
                };
                let (buffer, slot) = self.allocate_geometry(size, alignment)?;
                let (offset, written, slot) = (slot.range.start, Some(0), Some((PageKind::Geometry, slot)));
                return Ok(self.buffers.insert(Buffer { buffer, usage: desc.usage, offset, size, written, slot }));
            }
            BufferUsage::Vertex => VERTEX_USAGES,
            BufferUsage::Index => wgpu::BufferUsages::INDEX,
            BufferUsage::Uniform | BufferUsage::Storage => {
                let (buffer, offset, written, slot) = if size <= PAGE / 4 {
                    let (page, slot) = self.allocate_uniform(size)?;
                    (page, slot.range.start, Some(0), Some((PageKind::Uniform, slot)))
                } else {
                    (self.create_uniform_buffer(desc.label, size)?, 0, None, None)
                };
                return Ok(self.buffers.insert(Buffer { buffer, usage: desc.usage, offset, size, written, slot }));
            }
        };
        let buffer = self.validated(desc.label, |device| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(desc.label),
                size,
                usage: usage | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        })?;
        Ok(self.buffers.insert(Buffer { buffer, usage: desc.usage, offset: 0, size, written: None, slot: None }))
    }

    fn write_buffer(&mut self, buffer: BufferId, offset: u64, data: &[u8]) -> Result<(), GpuError> {
        let entry = self.buffers.get_mut(buffer).ok_or(GpuError::UnknownId("buffer"))?;
        validation::check_write(offset, data.len(), entry.size)?;
        let end = offset + data.len() as u64;
        // Where the rest of a buffer in a page still holds its zeros, they
        // can be written with the data, so that the copy joins the next
        // buffer's.
        let padded = match &mut entry.written {
            Some(written) if end >= *written => {
                *written = end;
                entry.size - offset
            }
            _ => data.len() as u64,
        };
        let (device, queue) = (self.device.device(), self.device.queue());
        self.writes.write_padded(device, queue, &entry.buffer, entry.offset + offset, data, padded);
        Ok(())
    }

    /// Writes from the JS array with `GPUQueue.writeBuffer`
    /// (`Writes::write_from_host`).
    #[cfg(target_family = "wasm")]
    fn write_buffer_from_host(
        &mut self,
        buffer: BufferId,
        offset: u64,
        data: &js_sys::Uint8Array,
    ) -> Result<(), GpuError> {
        let entry = self.buffers.get_mut(buffer).ok_or(GpuError::UnknownId("buffer"))?;
        let len = data.length() as usize;
        validation::check_write(offset, len.next_multiple_of(4), entry.size)?;
        let len = len as u64;
        // A later write past these bytes pads only past them.
        if let Some(written) = &mut entry.written {
            *written = (*written).max(offset + len);
        }
        let (device, queue) = (self.device.device(), self.device.queue());
        let at = entry.offset + offset;
        let aligned = len & !(wgpu::COPY_BUFFER_ALIGNMENT - 1);
        self.writes.write_from_host(device, queue, &entry.buffer, at, data, aligned);
        if aligned < len {
            // writeBuffer takes whole 4-byte words.
            let mut tail = [0u8; wgpu::COPY_BUFFER_ALIGNMENT as usize];
            data.subarray(aligned as u32, len as u32).copy_to(&mut tail[..(len - aligned) as usize]);
            self.writes.write_padded(device, queue, &entry.buffer, at + aligned, &tail, wgpu::COPY_BUFFER_ALIGNMENT);
        }
        Ok(())
    }

    fn create_texture(&mut self, desc: &TextureDesc<'_>) -> Result<TextureId, GpuError> {
        let mip_level_count = validation::check_mips(desc)?;
        let mut usage = wgpu::TextureUsages::empty();
        if desc.usage.sampled {
            usage |= wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
        }
        let format = texture_format(desc.format);
        // `copyExternalImageToTexture` (`write_texture_from_bitmap`) writes
        // only to textures it can render to.
        if cfg!(target_family = "wasm") && desc.usage.sampled && format == wgpu::TextureFormat::Rgba8Unorm {
            usage |= wgpu::TextureUsages::RENDER_ATTACHMENT;
        }
        if desc.usage.render_target {
            usage |= wgpu::TextureUsages::RENDER_ATTACHMENT;
        }
        if desc.usage.copy_src {
            usage |= wgpu::TextureUsages::COPY_SRC;
        }
        // A compute pass writes the mips of a texture that shaders can write,
        // on a device that runs it, and a render pass for each level those of
        // another (`generate_mipmaps`).
        if desc.mipmapped {
            usage |= if format == wgpu::TextureFormat::Rgba8Unorm
                && crate::mipmaps::computes(&self.device.device().limits())
            {
                wgpu::TextureUsages::STORAGE_BINDING
            } else {
                wgpu::TextureUsages::RENDER_ATTACHMENT
            };
        }
        let required = format.required_features();
        if !self.device.device().features().contains(required) {
            return Err(GpuError::Unsupported(format!("{:?} textures need {required:?}", desc.format)));
        }
        let texture = self.validated(desc.label, |device| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(desc.label),
                size: wgpu::Extent3d { width: desc.size.width, height: desc.size.height, depth_or_array_layers: 1 },
                mip_level_count,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        })?;
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let levels = if desc.mipmapped {
            let level = |base_mip_level| wgpu::TextureViewDescriptor {
                base_mip_level,
                mip_level_count: Some(1),
                ..Default::default()
            };
            (0..mip_level_count).map(|base| texture.create_view(&level(base))).collect()
        } else {
            Vec::new()
        };
        Ok(self.textures.insert(Texture { texture, view, levels, mip_groups: Vec::new() }))
    }

    fn write_texture(&mut self, texture: TextureId, region: TextureRegion, data: &[u8]) -> Result<(), GpuError> {
        let texture = &self.textures.get(texture).ok_or(GpuError::UnknownId("texture"))?.texture;
        if !texture.usage().contains(wgpu::TextureUsages::COPY_DST) {
            return Err(GpuError::Invalid("a write to a texture that isn't sampled".to_owned()));
        }
        let format = from_wgpu_format(texture.format())
            .ok_or_else(|| GpuError::Invalid(format!("{:?} textures take no writes", texture.format())))?;
        let size = Size::new(texture.width(), texture.height());
        let bytes_per_row = region.write_bytes_per_row(size, format, data)?;
        self.device.queue().write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x: region.x, y: region.y, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row as u32),
                rows_per_image: Some(region.size.height),
            },
            wgpu::Extent3d { width: region.size.width, height: region.size.height, depth_or_array_layers: 1 },
        );
        self.writes.note_queue_write();
        Ok(())
    }

    /// Copies the bitmap with `GPUQueue.copyExternalImageToTexture`, which
    /// takes its texels as they are: premultiplied, unflipped, and with no
    /// colour conversion from a bitmap decoded without one.
    ///
    /// wgpu panics where the browser's call throws, so this checks first
    /// what makes it throw: a closed or transferred bitmap, which has no
    /// texels left, and a copy outside the bitmap, which the whole bitmap's
    /// can't be. A bitmap decoded from bytes is never cross-origin.
    #[cfg(target_family = "wasm")]
    fn write_texture_from_bitmap(
        &mut self,
        texture: TextureId,
        x: u32,
        y: u32,
        bitmap: &web_sys::ImageBitmap,
    ) -> Result<(), GpuError> {
        let texture = &self.textures.get(texture).ok_or(GpuError::UnknownId("texture"))?.texture;
        let usage = wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::RENDER_ATTACHMENT;
        if !texture.usage().contains(usage) || texture.format() != wgpu::TextureFormat::Rgba8Unorm {
            return Err(GpuError::Invalid("a bitmap written to a texture that isn't sampled RGBA8".to_owned()));
        }
        let (width, height) = (bitmap.width(), bitmap.height());
        if width == 0 || height == 0 {
            return Err(GpuError::Invalid("a bitmap that was closed or transferred".to_owned()));
        }
        if width > texture.width().saturating_sub(x) || height > texture.height().saturating_sub(y) {
            return Err(GpuError::Invalid("a bitmap written outside its texture".to_owned()));
        }
        self.device.queue().copy_external_image_to_texture(
            &wgpu::CopyExternalImageSourceInfo {
                source: wgpu::ExternalImageSource::ImageBitmap(bitmap.clone()),
                origin: wgpu::Origin2d::ZERO,
                flip_y: false,
            },
            wgpu::CopyExternalImageDestInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x, y, z: 0 },
                aspect: wgpu::TextureAspect::All,
                color_space: wgpu::PredefinedColorSpace::Srgb,
                premultiplied_alpha: true,
            },
            wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        );
        self.writes.note_queue_write();
        Ok(())
    }

    /// Draws each level from the one before, in a pass of its own.
    fn generate_mipmaps(&mut self, texture: TextureId) -> Result<(), GpuError> {
        if self.pass.is_some() {
            return Err(open_pass("generating mips"));
        }
        let texture = self.textures.get_mut(texture).ok_or(GpuError::UnknownId("texture"))?;
        if texture.levels.is_empty() {
            return Err(GpuError::Invalid("generating the mips of a texture without them".to_owned()));
        }
        let device = self.device.device();
        let encoder = self.encoder.get_or_insert_with(|| {
            device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("frame") })
        });
        let mipmapper = self.mipmapper.get_or_insert_with(|| Mipmapper::new(device));
        if texture.texture.usage().contains(wgpu::TextureUsages::STORAGE_BINDING) {
            let size = texture.texture.size();
            mipmapper.generate_in_compute(
                device,
                encoder,
                size,
                &texture.levels,
                &mut texture.mip_groups,
                #[cfg(feature = "bench")]
                self.queries.as_mut(),
            );
            return Ok(());
        }
        mipmapper.generate(
            device,
            encoder,
            texture.texture.format(),
            &texture.levels,
            #[cfg(feature = "bench")]
            self.queries.as_mut(),
        );
        Ok(())
    }

    fn create_sampler(&mut self, state: SamplerState) -> Result<SamplerId, GpuError> {
        let filter = match state.filter {
            TextureFilterType::Linear => wgpu::FilterMode::Linear,
            TextureFilterType::Nearest => wgpu::FilterMode::Nearest,
        };
        let address_mode = |wrap| match wrap {
            TextureWrapType::Repeat => wgpu::AddressMode::Repeat,
            TextureWrapType::Clamp => wgpu::AddressMode::ClampToEdge,
        };
        let sampler = self.validated("sampler", |device| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                label: None,
                address_mode_u: address_mode(state.wrap_u),
                address_mode_v: address_mode(state.wrap_v),
                address_mode_w: wgpu::AddressMode::ClampToEdge,
                mag_filter: filter,
                min_filter: filter,
                mipmap_filter: if state.mipmapped {
                    wgpu::MipmapFilterMode::Linear
                } else {
                    wgpu::MipmapFilterMode::Nearest
                },
                // Without mips, level 0 only.
                lod_max_clamp: if state.mipmapped { 32.0 } else { 0.0 },
                anisotropy_clamp: u16::from(state.anisotropy()),
                ..Default::default()
            })
        })?;
        Ok(self.samplers.insert(sampler))
    }

    fn create_shader(&mut self, key: &ShaderKey) -> Result<ShaderId, GpuError> {
        let declared = key.program();
        let source =
            declared.sources.wgsl.ok_or_else(|| GpuError::Unsupported(format!("{} has no WGSL", declared.name)))?;
        let program = shader_program::compile(self.device.device(), self.index_table.layout(), key, source)?;
        let reads = shader_bindings(&program);
        Ok(self.shaders.insert(Shader { program, reads }))
    }

    fn create_pipeline(&mut self, desc: &PipelineDesc<'_>) -> Result<PipelineId, GpuError> {
        let shader = self.shaders.require(desc.shader)?;
        let depth_stencil_format = desc.targets.depth_stencil.map(texture_format);
        let pipeline = shader.program.render_pipeline(
            desc.vertex_buffers,
            &desc.state,
            desc.targets.color.map(texture_format),
            depth_stencil_format,
        )?;
        let layout = self.layout_tags.tag(desc.shader, desc.vertex_buffers);
        let tags = PipelineTags { shader: desc.shader, layout, targets: desc.targets };
        let wgpu_stencil = shader_program::stencil_state(&desc.state.stencil);
        let needs_stencil_reference = depth_stencil_format.is_some_and(|format| format.has_stencil_aspect())
            && wgpu_stencil.is_enabled()
            && wgpu_stencil.needs_ref_value();
        Ok(self.dependents.insert_pipeline(
            &mut self.pipelines,
            desc.shader,
            Pipeline { pipeline, tags, needs_stencil_reference },
        ))
    }

    fn create_bindings(&mut self, desc: &BindingsDesc<'_>) -> Result<BindingsId, GpuError> {
        let shader = self.shaders.require(desc.shader)?;
        let elements = {
            let (buffer, texture) = self.info();
            let sampler = |id| self.samplers.contains_key(id);
            let lookup = Lookup { buffer: &buffer, texture: &texture, sampler: &sampler };
            validation::check_bindings(
                desc,
                &shader.reads,
                self.caps.buffer_offset_alignment,
                self.caps.binds_vertex_buffers,
                &lookup,
            )?
        };
        let program = &shader.program;
        let mut groups = Vec::new();
        let mut index_slot = None;
        for &group in program.bind_group_order() {
            if Some(group) == program.index_group() {
                index_slot = Some(group);
                continue;
            }
            let layout = program.bind_group_layout(group).ok_or(GpuError::UnknownId("bind group layout"))?;
            let mut entries = Vec::new();
            let mut bound = Vec::new();
            for info in program.binding_infos(group) {
                let missing = || {
                    GpuError::Invalid(format!(
                        "{} reads binding {} of group {}, which no entry binds",
                        program.name(),
                        info.binding,
                        info.group
                    ))
                };
                let resource = match info.kind {
                    BindingType::UniformBuffer | BindingType::ReadOnlyStorageBuffer => {
                        let (buffer, offset, size) = desc.buffer(info.binding).ok_or_else(missing)?;
                        bound.push(BindGroupEntry::Buffer { id: info.binding, buffer, offset, size });
                        let buffer = self.buffers.require(buffer)?;
                        wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &buffer.buffer,
                            offset: buffer.offset + offset,
                            size: wgpu::BufferSize::new(size),
                        })
                    }
                    BindingType::Sampler
                    | BindingType::NonFilteringSampler
                    | BindingType::Texture
                    | BindingType::UnfilterableTexture => {
                        let sampler = matches!(info.kind, BindingType::Sampler | BindingType::NonFilteringSampler);
                        let texture_slot = declaration::texture_slot(info.binding) as u32;
                        let (texture, texture_sampler) = desc.texture(texture_slot).ok_or_else(missing)?;
                        bound.push(BindGroupEntry::Texture { slot: texture_slot, texture, sampler: texture_sampler });
                        if sampler {
                            wgpu::BindingResource::Sampler(self.samplers.require(texture_sampler)?)
                        } else {
                            wgpu::BindingResource::TextureView(&self.textures.require(texture)?.view)
                        }
                    }
                };
                entries.push(wgpu::BindGroupEntry { binding: info.binding, resource });
            }
            let bind_group = self.validated(desc.label, |device| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some(desc.label),
                    layout,
                    entries: &entries,
                })
            })?;
            groups.push(BindGroup { slot: group, group: bind_group, entries: bound });
        }
        let tags = BindingsTags { shader: desc.shader, elements };
        Ok(self.dependents.insert_bindings(&mut self.bindings, desc, Bindings { groups, index_slot, tags }))
    }

    fn create_geometry(&mut self, desc: &GeometryDesc<'_>) -> Result<GeometryId, GpuError> {
        self.shaders.check(desc.shader)?;
        let ranges = {
            let (buffer, _) = self.info();
            validation::check_geometry(desc, &buffer)?
        };
        let native = |id: BufferId, offset: u64| {
            let buffer = self.buffers.require(id)?;
            Ok::<_, GpuError>((buffer.buffer.clone(), buffer.offset + offset..buffer.offset + buffer.size))
        };
        let vertex_buffers =
            desc.vertex_buffers.iter().map(|&(id, offset)| native(id, offset)).collect::<Result<Vec<_>, _>>()?;
        let index_buffer = native(desc.index_buffer, 0)?;
        let tags = GeometryTags { layout: self.layout_tags.tag(desc.shader, desc.layouts), ranges };
        Ok(self.dependents.insert_geometry(
            &mut self.geometries,
            desc,
            Geometry {
                vertex_buffers,
                index_buffer,
                vertex_ids: desc.vertex_buffers.to_vec(),
                index_id: (desc.index_buffer, 0),
                tags,
            },
        ))
    }

    /// Drops this backend's references: wgpu keeps a resource while
    /// bindings, geometry or recorded commands hold it.
    fn destroy(&mut self, resource: ResourceId) -> Result<(), GpuError> {
        if self.pass.is_some() {
            self.flush_pending_draws()?;
        }
        self.dependents.destroy(resource)?;
        self.bundles.evict_resource(resource);
        match resource {
            ResourceId::Buffer(id) => {
                if let Some(Buffer { slot: Some((kind, slot)), .. }) = self.buffers.remove(id) {
                    match kind {
                        PageKind::Uniform => self.uniform_pages.retired.push(slot),
                        PageKind::Geometry => self.geometry_pages.retired.push(slot),
                    }
                }
            }
            ResourceId::Texture(id) => drop(self.textures.remove(id)),
            ResourceId::Sampler(id) => drop(self.samplers.remove(id)),
            ResourceId::Shader(id) => drop(self.shaders.remove(id)),
            ResourceId::Pipeline(id) => drop(self.pipelines.remove(id)),
            ResourceId::Bindings(id) => drop(self.bindings.remove(id)),
            ResourceId::Geometry(id) => drop(self.geometries.remove(id)),
            ResourceId::Readback(id) => drop(self.readbacks.remove(id)),
        }
        Ok(())
    }

    fn begin_pass(&mut self, desc: &PassDesc<'_>) -> Result<(), GpuError> {
        if self.pass.is_some() {
            return Err(open_pass("a pass"));
        }
        let target = {
            let (_, texture) = self.info();
            validation::check_pass(desc, &texture)?
        };
        let (mut pass, color_format, depth_stencil_format) = self.begin_render_pass(desc)?;
        // Explicitly initialize the pass's blend constant to match `PassState`'s
        // initial `(0, 0, 0, 0)` so a bundled draw with constant blend factors
        // never inherits undefined Vulkan state before any dynamic change.
        pass.set_blend_constant(wgpu::Color::TRANSPARENT);
        #[cfg(feature = "bench")]
        let counted = self.queries.as_mut().is_some_and(|queries| queries.begin(&mut pass));
        self.pass = Some(OpenPass {
            #[cfg(feature = "bench")]
            counted,
            pass,
            state: PassState::with_dynamic(
                target,
                DynamicState {
                    depth_range: (0.0, 1.0),
                    scissor: Scissor::whole(target.size),
                    stencil_reference: 0,
                    blend_constant: Rgba::new(0.0, 0.0, 0.0, 0.0),
                    line_width: 1.0,
                },
            ),
            color_format,
            depth_stencil_format,
            bound: BoundResources::default(),
            pending_dynamic: None,
        });
        Ok(())
    }

    fn draw(&mut self, draw: &Draw) -> Result<(), GpuError> {
        let target = {
            let open = self.pass.as_ref().ok_or_else(|| no_pass("a draw"))?;
            let pipeline = self.pipelines.require(draw.pipeline)?;
            let bindings = self.bindings.require(draw.bindings)?;
            let geometry = self.geometries.require(draw.geometry)?;
            validation::check_draw(draw, open.state.target.targets, &pipeline.tags, &bindings.tags, &geometry.tags)?;
            open.state.target
        };
        let dynamic = DynamicState { scissor: draw.dynamic.scissor.clamp(target.size), ..draw.dynamic };
        let split = !self.pending_draws.is_empty()
            && self
                .pass
                .as_ref()
                .and_then(|open| open.pending_dynamic)
                .is_some_and(|pending| !same_webgpu_dynamic(pending, dynamic));
        if split {
            self.flush_pending_draws()?;
        }
        if self.pending_draws.is_empty()
            && let Some(open) = self.pass.as_mut()
        {
            open.pending_dynamic = Some(dynamic);
        }
        self.pending_draws.push(BundleDraw::from(draw));
        Ok(())
    }

    /// Lends the open pass, or the frame's command encoder. A pass that a
    /// custom layer draws into has a color attachment.
    fn lend(&mut self, f: &mut dyn FnMut(&mut dyn Any)) -> Result<(), GpuError> {
        if self.pass.is_some() {
            self.flush_pending_draws()?;
        }
        let (device, queue) = (self.device.device().clone(), self.device.queue().clone());
        if let Some(mut open) = self.pass.take() {
            let Some(color_format) = open.color_format else {
                self.pass = Some(open);
                return Err(GpuError::Unsupported("a custom layer's pass without a color attachment".to_owned()));
            };
            let depth_stencil_format = open.depth_stencil_format;
            let mut lent =
                CustomLayerPass { device, queue, pass: open.pass, color_format, depth_stencil_format, sample_count: 1 };
            f(&mut lent);
            open.pass = lent.pass;
            open.forget_state();
            self.pass = Some(open);
            return Ok(());
        }
        let encoder = self
            .encoder
            .take()
            .unwrap_or_else(|| device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("frame") }));
        let mut lent = CustomLayerEncoder { device, queue, encoder };
        f(&mut lent);
        self.encoder = Some(lent.encoder);
        Ok(())
    }

    fn end_pass(&mut self) -> Result<(), GpuError> {
        if self.pass.is_some() {
            self.flush_pending_draws()?;
        }
        #[cfg_attr(not(feature = "bench"), expect(unused_mut, reason = "only the benchmarks' builds count the pass"))]
        let mut open = self.pass.take().ok_or_else(|| no_pass("the end of a pass"))?;
        #[cfg(feature = "bench")]
        if open.counted {
            crate::bench::Queries::end(&mut open.pass);
        }
        drop(open);
        Ok(())
    }

    fn flush(&mut self, wait: bool) -> Result<(), GpuError> {
        if self.pass.is_some() {
            return Err(open_pass("a flush"));
        }
        if !wait && self.encoder.is_none() && self.writes.is_empty() {
            // The work that read the retired slots is all submitted.
            self.uniform_pages.release();
            self.geometry_pages.release();
            return Ok(());
        }
        let submission = self.submit(|_| {})?;
        #[cfg(not(target_family = "wasm"))]
        if wait {
            return self.wait_for(Some(&submission));
        }
        let _ = (wait, submission);
        Ok(())
    }

    /// Copies into a buffer that is mapped once the copy is done: the last
    /// readback's where it's as big, else a new one.
    fn read_texture(&mut self, texture: TextureId, region: TextureRegion) -> Result<ReadbackId, GpuError> {
        if self.pass.is_some() {
            return Err(open_pass("a readback"));
        }
        let texture = self.textures.get(texture).map(|texture| texture.texture.clone());
        let readback = validation::check_readback(texture.as_ref().map(texture_info), region)?;
        let texture = texture.ok_or(GpuError::UnknownId("texture"))?;
        let padded_bytes_per_row = readback.bytes_per_row.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize);
        let (width, rows) = (region.size.width, region.size.height);
        let size = (padded_bytes_per_row * rows as usize) as u64;
        let buffer = match self.spare_readback.take() {
            Some(buffer) if buffer.size() == size => buffer,
            _ => self.validated("readback", |device| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("readback"),
                    size,
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                })
            })?,
        };
        let submission = self.submit(|encoder| {
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x: region.x, y: region.y, z: 0 },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(padded_bytes_per_row as u32),
                        rows_per_image: Some(rows),
                    },
                },
                wgpu::Extent3d { width, height: rows, depth_or_array_layers: 1 },
            );
        })?;
        let mapped = Arc::new(OnceLock::new());
        let map_ended = Arc::clone(&mapped);
        buffer.map_async(wgpu::MapMode::Read, .., move |result| {
            let _ = map_ended.set(result);
        });
        Ok(self.readbacks.insert(Readback {
            buffer,
            padded_bytes_per_row,
            bytes_per_row: readback.bytes_per_row,
            rows: rows as usize,
            submission,
            mapped,
        }))
    }

    /// Polls the device for the map, or on a browser leaves it to the
    /// browser's event loop, which can't wait.
    fn take_readback(&mut self, readback: ReadbackId, wait: bool) -> Result<Option<Vec<u8>>, GpuError> {
        let entry = self.readbacks.get(readback).ok_or(GpuError::UnknownId("readback"))?;
        let mapped = Arc::clone(&entry.mapped);
        if mapped.get().is_none() {
            #[cfg(not(target_family = "wasm"))]
            if wait {
                if let Err(error) = self.wait_for(Some(&entry.submission)) {
                    self.readbacks.remove(readback);
                    return Err(error);
                }
            } else {
                let _ = self.device.device().poll(wgpu::PollType::Poll);
            }
            #[cfg(target_family = "wasm")]
            let _ = wait;
        }
        let Some(mapped) = mapped.get() else {
            return Ok(None);
        };
        let Readback { buffer, padded_bytes_per_row, bytes_per_row, rows, .. } =
            self.readbacks.remove(readback).ok_or(GpuError::UnknownId("readback"))?;
        if let Err(error) = mapped {
            return Err(GpuError::Invalid(format!("mapping a readback: {error}")));
        }
        let texels = {
            let range = buffer
                .get_mapped_range(..)
                .map_err(|error| GpuError::Invalid(format!("a readback's range: {error}")))?;
            if padded_bytes_per_row == bytes_per_row {
                range[..bytes_per_row * rows].to_vec()
            } else {
                let mut texels = Vec::with_capacity(bytes_per_row * rows);
                for row in range.chunks(padded_bytes_per_row).take(rows) {
                    texels.extend_from_slice(&row[..bytes_per_row]);
                }
                texels
            }
        };
        buffer.unmap();
        self.spare_readback = Some(buffer);
        Ok(Some(texels))
    }
}
