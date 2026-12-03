//! The [`Gpu`] interface on Metal.

use std::any::Any;
use std::collections::VecDeque;
use std::ptr::NonNull;
use std::sync::Arc;

use block2::RcBlock;
use mln_gfx::Size;
use mln_gfx::color_mode::{BlendFunction, Mask};
use mln_gfx::cull_face_mode::CullFaceMode;
use mln_gfx::gfx_types::{AttributeDataType, DrawModeType};
use mln_gfx::gpu::validation::{
    self, BindingsTags, BufferInfo, Dependents, GeometryTags, LayoutTags, Lookup, PipelineTags, ShaderBinding,
    TextureInfo, no_pass, open_pass,
};
use mln_gfx::gpu::{
    BindingsDesc, BindingsId, BufferDesc, BufferId, BufferUsage, BufferWindows, Caps, ClipDepthRange, DepthState, Draw,
    FixedState, GeometryDesc, GeometryId, Gpu, GpuError, LoadOp, PassDesc, PassState, PipelineDesc, PipelineId,
    ReadbackId, ResourceId, SamplerId, ShaderId, ShaderKey, SlotMap, StencilState, TargetFormats, TextureDesc,
    TextureFormat, TextureId, TextureRegion, TextureUsage, VertexAttribute as GpuVertexAttribute, VertexBufferLayout,
    VertexStep, WindowRing,
};
use mln_gfx::shaders::bindings::GLOBAL_INDEX_ID;
use mln_gfx::shaders::program::Program;
use mln_gfx::stencil_mode::StencilMode;
use mln_gfx::texture2d::SamplerState;
use mln_gfx::types::{
    ColorBlendEquationType, ColorBlendFactorType, CompareFunction, CullFaceSideType, CullFaceWindingType,
    StencilOpType, TextureFilterType, TextureWrapType,
};
use mln_gfx::util_hash::HashMap;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{NSObject, NSObjectProtocol as _, ProtocolObject};
use objc2::{Message, sel};
use objc2_foundation::{NSDictionary, NSString};
use objc2_metal::{
    MTLBinding, MTLBindingType, MTLBlendFactor, MTLBlendOperation, MTLBlitCommandEncoder, MTLBuffer, MTLBufferBinding,
    MTLClearColor, MTLColorWriteMask, MTLCommandBuffer, MTLCommandEncoder, MTLCommandQueue, MTLCompareFunction,
    MTLCompileOptions, MTLCullMode, MTLDepthStencilDescriptor, MTLDepthStencilState, MTLDevice, MTLDrawable, MTLEvent,
    MTLFunction, MTLGPUFamily, MTLIndexType, MTLLanguageVersion, MTLLibrary, MTLLoadAction, MTLOrigin,
    MTLPipelineOption, MTLPixelFormat, MTLPrimitiveType, MTLRenderCommandEncoder, MTLRenderPassDescriptor,
    MTLRenderPipelineDescriptor, MTLRenderPipelineReflection, MTLRenderPipelineState, MTLResource, MTLResourceOptions,
    MTLSamplerAddressMode, MTLSamplerDescriptor, MTLSamplerMinMagFilter, MTLSamplerMipFilter, MTLSamplerState,
    MTLScissorRect, MTLSize, MTLStencilDescriptor, MTLStencilOperation, MTLStorageMode, MTLStoreAction, MTLTexture,
    MTLTextureDescriptor, MTLTextureUsage, MTLVertexDescriptor, MTLVertexFormat, MTLVertexStepFunction, MTLViewport,
    MTLWinding,
};
use parking_lot::{Condvar, Mutex};

use crate::custom_layer::{AttachmentFormats, CustomLayerEncoder, CustomLayerPass};
use crate::readback::{buffer_bytes, encode_region_copy};
use crate::shaders::shader_source::{compose, first_vertex_buffer};
use crate::{Device, Id};

/// The entries of a stage's buffer argument table.
const MAX_BUFFERS: usize = 31;

/// The alignment Metal asks of a constant buffer's offset on a Mac with an
/// Intel or AMD GPU, which Apple GPUs' 4 bytes divide.
const BUFFER_OFFSET_ALIGNMENT: u32 = 256;

/// The flushes whose uniform and storage buffers' windows may be in
/// flight: those of the drawables of a `CAMetalLayer`.
const WINDOWS: usize = 3;

/// A buffer, and what the checks read of it.
struct Buffer {
    buffer: Id<dyn MTLBuffer>,
    usage: BufferUsage,
    /// The size asked for, rounded up to a multiple of 4.
    size: u64,
    /// The windows of a uniform or storage buffer, which is in shared
    /// memory; other buffers are private.
    windows: Option<BufferWindows>,
}

/// Copies `bytes` into the shared `buffer` at `offset`.
fn copy_shared(buffer: &ProtocolObject<dyn MTLBuffer>, offset: usize, bytes: &[u8]) {
    debug_assert!(offset + bytes.len() <= buffer.length());
    // SAFETY: the buffer is shared and holds the range, which no command
    // buffer in flight reads (`MetalGpu::open_window`).
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer.contents().as_ptr().cast::<u8>().add(offset), bytes.len());
    }
}

struct Texture {
    texture: Id<dyn MTLTexture>,
    format: TextureFormat,
    copy_src: bool,
    mipmapped: bool,
    /// The events that the next flush whose passes draw into it, or that
    /// reads it back, waits for: of
    /// [`wait_before_using`](MetalGpu::wait_before_using).
    waits: Vec<(Id<dyn MTLEvent>, u64)>,
}

/// A program's library functions, and what they read, once a pipeline of
/// them or its bindings reflected it.
struct Shader {
    program: &'static Program,
    vertex: Id<dyn MTLFunction>,
    /// The attribute indexes that `vertex` reads, by bit.
    active_attributes: u32,
    fragment: Option<Id<dyn MTLFunction>>,
    table: Option<ShaderTable>,
}

/// Where a shader's functions read what they read, and what the checks
/// read of it.
struct ShaderTable {
    bindings: Vec<Binding>,
    reads: Vec<ShaderBinding>,
}

/// What a shader reads from its bindings.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Resource {
    /// `globalIndex`, set with `setVertexBytes`.
    GlobalIndex,
    /// The buffer at a uniform or storage buffer id.
    Buffer(u32),
    /// The texture at a slot of the program.
    Texture(u32),
    /// The sampler of the texture at a slot of the program.
    Sampler(u32),
}

/// A resource that a pipeline's shader reads at argument table index
/// `index` of its vertex stage, its fragment stage or both.
struct Binding {
    resource: Resource,
    index: usize,
    vertex: bool,
    fragment: bool,
}

struct Pipeline {
    state: Id<dyn MTLRenderPipelineState>,
    depth_stencil: Id<dyn MTLDepthStencilState>,
    primitive: MTLPrimitiveType,
    cull: MTLCullMode,
    winding: MTLWinding,
    tags: PipelineTags,
}

/// Where a stage's argument table takes a resource.
#[derive(Clone, Copy)]
struct Slot {
    index: usize,
    vertex: bool,
    fragment: bool,
}

/// What a shader's draws bind, at the indexes its functions read them.
struct Bindings {
    /// The buffers, their offsets, and the bytes between their windows, 0
    /// for a buffer without.
    buffers: Vec<(Slot, Id<dyn MTLBuffer>, usize, usize)>,
    textures: Vec<(Slot, Id<dyn MTLTexture>)>,
    samplers: Vec<(Slot, Id<dyn MTLSamplerState>)>,
    /// Where the functions read `globalIndex`.
    global_index: Vec<Slot>,
    tags: BindingsTags,
}

/// One vertex or instance buffer bound by a [`Geometry`].
struct VertexBuffer {
    index: usize,
    buffer: Id<dyn MTLBuffer>,
    offset: usize,
    stride: usize,
    step: VertexStep,
}

/// The byte offset at which a vertex or instance buffer starts when emulating
/// `base_vertex` / `first_instance` on devices without hardware support.
fn shifted_offset(vb: &VertexBuffer, base_vertex: i32, first_instance: u32) -> Result<usize, GpuError> {
    let first = match vb.step {
        VertexStep::Vertex => i64::from(base_vertex),
        VertexStep::Instance => i64::from(first_instance),
    };
    if first == 0 {
        return Ok(vb.offset);
    }
    i64::try_from(vb.offset)
        .ok()
        .and_then(|base| i64::try_from(vb.stride).ok()?.checked_mul(first)?.checked_add(base))
        .and_then(|start| usize::try_from(start).ok())
        .ok_or_else(|| GpuError::Unsupported("a draw from a base vertex or instance".to_owned()))
}

/// The vertex buffers, at their buffer indexes and from their offsets, and
/// the index buffer, of draws.
struct Geometry {
    vertex_buffers: Vec<VertexBuffer>,
    index_buffer: Id<dyn MTLBuffer>,
    tags: GeometryTags,
}

/// A texture's texels, copied into shared memory.
struct Readback {
    buffer: Id<dyn MTLBuffer>,
    /// The bytes of the texels, at the start of `buffer`.
    len: usize,
    /// The number of the command buffer that copies them.
    number: u64,
}

/// The open pass's encoder, and what the draws in it set so far.
///
/// The geometry key includes, when emulating base vertex/instance offsets on
/// devices without `base_vertex_instance`, the `(base_vertex, first_instance)`
/// whose offsets are currently bound.
struct OpenPass {
    encoder: Id<dyn MTLRenderCommandEncoder>,
    state: PassState<(GeometryId, i32, u32)>,
    bound: Bound,
    formats: AttachmentFormats,
}

/// What the encoder holds of what the pass's draws set, so a draw sets only
/// what differs: `None` where unknown, as when the encoder begins or after
/// a custom layer used it.
#[derive(Default)]
struct Bound {
    vertex: StageBound,
    fragment: StageBound,
    depth_stencil: Option<Id<dyn MTLDepthStencilState>>,
    cull: Option<MTLCullMode>,
    winding: Option<MTLWinding>,
}

/// A stage's argument tables, by index, with each buffer's offset. Metal's
/// tables hold at least as many textures and samplers; an index past these
/// is never recorded, so it's set every time.
#[derive(Default)]
struct StageBound {
    buffers: [Option<(Id<dyn MTLBuffer>, usize)>; MAX_BUFFERS],
    textures: [Option<(Id<dyn MTLTexture>, usize)>; 31],
    samplers: [Option<(Id<dyn MTLSamplerState>, usize)>; 16],
}

/// Records `object` at `offset` in `index` of `table`, and returns whether
/// the table held something else there.
fn record<O: Message>(
    table: &mut [Option<(Retained<O>, usize)>],
    index: usize,
    object: &Retained<O>,
    offset: usize,
) -> bool {
    let Some(entry) = table.get_mut(index) else { return true };
    if entry.as_ref().is_some_and(|(held, at)| Retained::as_ptr(held) == Retained::as_ptr(object) && *at == offset) {
        return false;
    }
    *entry = Some((object.clone(), offset));
    true
}

/// A copy out of the staging buffer of a flush.
enum Upload {
    Buffer { from: usize, to: Id<dyn MTLBuffer>, offset: usize, size: usize },
    Texture { from: usize, to: Id<dyn MTLTexture>, region: TextureRegion, bytes_per_row: usize },
}

/// The writes since the last flush, which the next one copies in before
/// its passes.
#[derive(Default)]
struct Uploads {
    data: Vec<u8>,
    copies: Vec<Upload>,
}

impl Uploads {
    /// Appends `data` at an offset that every texel size divides, and
    /// returns the offset.
    fn push(&mut self, data: &[u8]) -> usize {
        let from = self.data.len().next_multiple_of(16);
        self.data.resize(from, 0);
        self.data.extend_from_slice(data);
        from
    }

    /// Encodes the copies out of `staging`, which holds `data`.
    fn encode(&self, command_buffer: &ProtocolObject<dyn MTLCommandBuffer>, staging: &ProtocolObject<dyn MTLBuffer>) {
        let Some(blit) = command_buffer.blitCommandEncoder() else {
            return;
        };
        for upload in &self.copies {
            // SAFETY: the write checked each copy's range against its
            // destination, and `push` put its data at `from`.
            unsafe {
                match upload {
                    Upload::Buffer { from, to, offset, size } => {
                        blit.copyFromBuffer_sourceOffset_toBuffer_destinationOffset_size(
                            staging, *from, to, *offset, *size,
                        );
                    }
                    Upload::Texture { from, to, region, bytes_per_row } => {
                        let (width, height) = (region.size.width as usize, region.size.height as usize);
                        blit.copyFromBuffer_sourceOffset_sourceBytesPerRow_sourceBytesPerImage_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                            staging,
                            *from,
                            *bytes_per_row,
                            bytes_per_row * height,
                            MTLSize { width, height, depth: 1 },
                            to,
                            0,
                            0,
                            MTLOrigin { x: region.x as usize, y: region.y as usize, z: 0 },
                        );
                    }
                }
            }
        }
        blit.endEncoding();
    }
}

/// Whether a committed command buffer has finished, which its completed
/// handler sets.
///
/// The handler, not `MTLCommandBuffer::status`, says when what the command
/// buffer uses may be freed: the status reads `Completed` before the
/// handlers run, and Metal's API validation counts the command buffer's
/// unretained references until it runs its own handler, so a resource
/// freed on the status alone can fail validation.
#[derive(Default)]
struct Completion {
    done: Mutex<bool>,
    changed: Condvar,
}

impl Completion {
    fn is_done(&self) -> bool {
        *self.done.lock()
    }

    /// Blocks until the completed handler has run.
    fn wait(&self) {
        let mut done = self.done.lock();
        self.changed.wait_while(&mut done, |done| !*done);
    }

    fn set(&self) {
        *self.done.lock() = true;
        self.changed.notify_all();
    }
}

/// A test's hook into each command buffer before it's committed.
#[cfg(test)]
type BeforeCommit = Box<dyn Fn(&ProtocolObject<dyn MTLCommandBuffer>)>;

/// A [`Gpu`] on a Metal [`Device`].
///
/// Draws encode into a render encoder of the frame's command buffer at
/// once. Uniform and storage buffers are in shared memory, with a window
/// for each of the last three flushes, which writes reach at once.
/// Other writes go into a staging buffer that a command buffer of their
/// own, committed ahead of the frame's at each flush, copies in. Command
/// buffers keep what they use alive, so a destroyed resource goes once the
/// command buffers that use it do. Each call that encodes commands or
/// compiles a pipeline drains an autorelease pool of its own.
pub struct MetalGpu {
    device: Device,
    caps: Caps,
    /// Whether draws may offset their base vertex and instance, by the
    /// device's GPU family.
    base_vertex_instance: bool,
    buffers: SlotMap<BufferId, Buffer>,
    textures: SlotMap<TextureId, Texture>,
    samplers: SlotMap<SamplerId, Id<dyn MTLSamplerState>>,
    shaders: SlotMap<ShaderId, Shader>,
    layout_tags: LayoutTags,
    depth_stencil_states: HashMap<(DepthState, StencilState, Option<TextureFormat>), Id<dyn MTLDepthStencilState>>,
    pipelines: SlotMap<PipelineId, Pipeline>,
    bindings: SlotMap<BindingsId, Bindings>,
    geometries: SlotMap<GeometryId, Geometry>,
    dependents: Dependents,
    uploads: Uploads,
    /// The windows of uniform and storage buffers across flushes.
    windows: WindowRing,
    /// The number of flushes that committed a frame's command buffer.
    frames: u64,
    /// The number of the last frame's command buffer of each window's
    /// flushes, by window.
    window_reads: [u64; WINDOWS],
    /// The command buffer of the passes since the last flush.
    frame: Option<Id<dyn MTLCommandBuffer>>,
    pass: Option<OpenPass>,
    /// The number of command buffers committed so far.
    submitted: u64,
    /// The committed command buffers whose completed handlers may not have
    /// run, by their number, oldest first.
    in_flight: VecDeque<(u64, Arc<Completion>)>,
    readbacks: SlotMap<ReadbackId, Readback>,
    /// The events the frame's command buffer waits for, once made, with
    /// their values: those of the textures it uses.
    waits: Vec<(Id<dyn MTLEvent>, u64)>,
    /// The events the next flush signals, with their values.
    signals: Vec<(Id<dyn MTLEvent>, u64)>,
    /// The drawables the next flush presents.
    presents: Vec<Id<dyn MTLDrawable>>,
    /// Called with each command buffer just before it's committed.
    #[cfg(test)]
    before_commit: Option<BeforeCommit>,
    /// The timestamps of each pass, where the device samples them.
    #[cfg(feature = "bench")]
    timer: Option<crate::bench::Timer>,
}

impl MetalGpu {
    #[must_use]
    pub fn new(device: &Device) -> MetalGpu {
        let mtl_device = device.device();
        let modern = mtl_device.supportsFamily(MTLGPUFamily::Apple3) || mtl_device.supportsFamily(MTLGPUFamily::Mac2);
        let caps = Caps {
            buffer_offset_alignment: BUFFER_OFFSET_ALIGNMENT,
            max_texture_size: if modern { 16384 } else { 8192 },
            half_float_render_targets: true,
            clip_depth: ClipDepthRange::ZeroToOne,
            render_target_depth: None,
            clear_stencil_with_pass: false,
            cpu_rasterizer: false,
            max_line_width: 1.0,
            // The pulled quads draw in segments of their index buffer, past
            // the first from a first instance, which older GPUs don't take.
            binds_vertex_buffers: modern,
        };
        MetalGpu {
            device: device.clone(),
            caps,
            base_vertex_instance: modern,
            buffers: SlotMap::with_key(),
            textures: SlotMap::with_key(),
            samplers: SlotMap::with_key(),
            shaders: SlotMap::with_key(),
            layout_tags: LayoutTags::default(),
            depth_stencil_states: HashMap::default(),
            pipelines: SlotMap::with_key(),
            bindings: SlotMap::with_key(),
            geometries: SlotMap::with_key(),
            dependents: Dependents::default(),
            uploads: Uploads::default(),
            windows: WindowRing::new(WINDOWS),
            frames: 0,
            window_reads: [0; WINDOWS],
            frame: None,
            pass: None,
            submitted: 0,
            in_flight: VecDeque::new(),
            readbacks: SlotMap::with_key(),
            waits: Vec::new(),
            signals: Vec::new(),
            presents: Vec::new(),
            #[cfg(test)]
            before_commit: None,
            #[cfg(feature = "bench")]
            timer: crate::bench::Timer::new(mtl_device),
        }
    }

    /// Takes a texture made elsewhere, such as a drawable's or a host's, as
    /// a texture of this backend, of `format`, whose pixel format it has (a
    /// `Depth32Float_Stencil8` texture is of either depth and stencil
    /// format). Its usage is what its `MTLTextureUsage` allows. Destroying
    /// it drops this backend's reference.
    ///
    /// Fails with [`GpuError::Invalid`] for a texture of another pixel
    /// format.
    pub fn import_texture(
        &mut self,
        texture: &ProtocolObject<dyn MTLTexture>,
        format: TextureFormat,
    ) -> Result<TextureId, GpuError> {
        if texture.pixelFormat() != pixel_format(format) {
            return Err(GpuError::Invalid(format!("a texture of {:?} imported as {format:?}", texture.pixelFormat())));
        }
        Ok(self.textures.insert(Texture {
            texture: texture.retain(),
            format,
            copy_src: true,
            mipmapped: false,
            waits: Vec::new(),
        }))
    }

    /// Has the next pass that draws into `texture`, or the next readback of
    /// it, wait for `event` to reach `value` before its commands run. The
    /// flushes before it don't wait.
    pub fn wait_before_using(
        &mut self,
        texture: TextureId,
        event: &ProtocolObject<dyn MTLEvent>,
        value: u64,
    ) -> Result<(), GpuError> {
        let texture = self.textures.get_mut(texture).ok_or(GpuError::UnknownId("texture"))?;
        texture.waits.push((event.retain(), value));
        Ok(())
    }

    /// Has the frame's command buffer wait for what `textures` wait for.
    fn take_waits(&mut self, textures: impl IntoIterator<Item = TextureId>) {
        for id in textures {
            if let Some(texture) = self.textures.get_mut(id) {
                self.waits.append(&mut texture.waits);
            }
        }
        if let Some(frame) = &self.frame {
            for (event, value) in self.waits.drain(..) {
                frame.encodeWaitForEvent_value(&event, value);
            }
        }
    }

    /// Whether the next flush has events to wait for or signal, or
    /// drawables to present.
    fn has_sync(&self) -> bool {
        !(self.waits.is_empty() && self.signals.is_empty() && self.presents.is_empty())
    }

    /// Forgets the command buffers whose completed handlers have run.
    fn retire(&mut self) {
        while self.in_flight.front().is_some_and(|(_, completion)| completion.is_done()) {
            self.in_flight.pop_front();
        }
        #[cfg(feature = "bench")]
        {
            let finished = self.finished();
            if let Some(timer) = &mut self.timer {
                timer.finished(finished);
            }
        }
    }

    /// Has the next flush signal `event` with `value` once its commands are
    /// done. A flush without passes signals it too.
    pub fn signal_after_next_submit(&mut self, event: &ProtocolObject<dyn MTLEvent>, value: u64) {
        self.signals.push((event.retain(), value));
    }

    /// Has the next flush present `drawable` once its commands are done.
    pub fn present_after_next_submit(&mut self, drawable: &ProtocolObject<dyn MTLDrawable>) {
        self.presents.push(drawable.retain());
    }

    /// The number of the last command buffer known to have finished, as
    /// every one before it has (see [`Completion`]).
    fn finished(&self) -> u64 {
        self.in_flight.front().map_or(self.submitted, |(number, _)| number - 1)
    }

    /// Blocks until the command buffers up to number `number` finish.
    fn wait_for(&self, number: u64) {
        for (_, completion) in self.in_flight.iter().take_while(|(at, _)| *at <= number) {
            completion.wait();
        }
    }

    /// The window of uniform and storage buffers that the flush being
    /// recorded reads. Its first call in a flush waits for the flushes that
    /// read the window before, then brings the window up to date.
    fn open_window(&mut self) -> usize {
        let serial = self.frames + 1;
        if let Some(window) = self.windows.opened(serial) {
            return window;
        }
        self.wait_for(self.window_reads[serial as usize % WINDOWS]);
        let buffers = &mut self.buffers;
        self.windows.activate(serial, |id, sync| {
            if let Some(Buffer { buffer, windows: Some(windows), .. }) = buffers.get_mut(id) {
                sync.sync(windows, |at, bytes| copy_shared(buffer, at, bytes));
            }
        })
    }

    /// The command buffer of the passes since the last flush, which waits
    /// for the events the textures they use wait for.
    fn frame(&mut self) -> Result<Id<dyn MTLCommandBuffer>, GpuError> {
        if let Some(frame) = &self.frame {
            return Ok(frame.clone());
        }
        let frame = self.command_buffer("frame")?;
        for (event, value) in self.waits.drain(..) {
            frame.encodeWaitForEvent_value(&event, value);
        }
        self.frame = Some(frame.clone());
        Ok(frame)
    }

    /// A command buffer of the queue, labelled `label`.
    fn command_buffer(&self, label: &str) -> Result<Id<dyn MTLCommandBuffer>, GpuError> {
        let command_buffer = self
            .device
            .queue()
            .commandBuffer()
            .ok_or_else(|| GpuError::Invalid("the command queue gave no command buffer".to_owned()))?;
        command_buffer.setLabel(Some(&NSString::from_str(label)));
        Ok(command_buffer)
    }

    /// Commits `command_buffer`, which a completed handler marks finished.
    fn commit(&mut self, command_buffer: &ProtocolObject<dyn MTLCommandBuffer>) {
        #[cfg(test)]
        if let Some(before_commit) = &self.before_commit {
            before_commit(command_buffer);
        }
        let completion = Arc::new(Completion::default());
        let handler = RcBlock::new({
            let completion = Arc::clone(&completion);
            move |_: NonNull<ProtocolObject<dyn MTLCommandBuffer>>| completion.set()
        });
        // SAFETY: the block is valid, and Metal copies it.
        unsafe { command_buffer.addCompletedHandler(RcBlock::as_ptr(&handler)) };
        command_buffer.commit();
        self.submitted += 1;
        self.in_flight.push_back((self.submitted, completion));
    }

    /// Commits a command buffer of the copies of the writes made so far,
    /// then the frame's, which signals and presents what the next flush
    /// does. Call it in an autorelease pool, outside a pass.
    fn commit_frame(&mut self) -> Result<(), GpuError> {
        self.retire();
        if !self.uploads.copies.is_empty() {
            let data = &self.uploads.data;
            let staging =
                new_metal_buffer(self.device.device(), Some(data), data.len(), MTLResourceOptions::StorageModeShared)
                    .ok_or_else(|| GpuError::Invalid("Metal made no staging buffer".to_owned()))?;
            let uploads = self.command_buffer("uploads")?;
            std::mem::take(&mut self.uploads).encode(&uploads, &staging);
            self.commit(&uploads);
        }
        if self.frame.is_none() && !self.has_sync() {
            return Ok(());
        }
        let frame = self.frame()?;
        self.frame = None;
        for (event, value) in self.signals.drain(..) {
            frame.encodeSignalEvent_value(&event, value);
        }
        for drawable in self.presents.drain(..) {
            frame.presentDrawable(&drawable);
        }
        self.commit(&frame);
        self.frames += 1;
        self.window_reads[self.frames as usize % WINDOWS] = self.submitted;
        #[cfg(feature = "bench")]
        if let Some(timer) = &mut self.timer {
            timer.committed(self.submitted);
        }
        Ok(())
    }

    /// Flushes the work recorded so far with what `encode` encodes into the
    /// frame's command buffer after it, native commands such as an
    /// overlay's.
    pub(crate) fn submit_native(
        &mut self,
        encode: impl FnOnce(&ProtocolObject<dyn MTLCommandBuffer>),
    ) -> Result<(), GpuError> {
        if self.pass.is_some() {
            return Err(open_pass("a flush"));
        }
        autoreleasepool(|_| {
            encode(&*self.frame()?);
            self.commit_frame()
        })
    }

    /// Drops what `texture` still waits for, which no flush takes now.
    /// Returns whether it waited for something, which no pass took.
    pub(crate) fn forget_waits(&mut self, texture: TextureId) -> bool {
        self.textures.get_mut(texture).is_some_and(|texture| {
            let waited = !texture.waits.is_empty();
            texture.waits.clear();
            waited
        })
    }

    /// Has the next flush wait for what `texture` still waits for
    /// ([`wait_before_using`](Self::wait_before_using)), as when nothing of
    /// a frame used it.
    pub(crate) fn take_waits_into_next_submit(&mut self, texture: TextureId) {
        self.take_waits([texture]);
    }

    fn texture(&self, id: TextureId) -> Result<&Texture, GpuError> {
        self.textures.get(id).ok_or(GpuError::UnknownId("texture"))
    }

    /// Gives `shader` its table of what its functions read, if no pipeline
    /// of them has yet, by reflecting a pipeline of one of each of its
    /// attributes in a buffer of its own, drawing into an `Rgba8Unorm`
    /// attachment.
    fn reflect(&mut self, shader: ShaderId) -> Result<(), GpuError> {
        let entry = self.shaders.get(shader).ok_or(GpuError::UnknownId("shader"))?;
        if entry.table.is_some() {
            return Ok(());
        }
        let layouts: Vec<VertexBufferLayout> = entry
            .program
            .locations()
            .map(|(location, step, attribute)| VertexBufferLayout {
                stride: attribute.format.stride() as u32,
                step,
                attributes: vec![GpuVertexAttribute { location: location as u32, format: attribute.format, offset: 0 }],
            })
            .collect();
        let state = FixedState {
            primitive: DrawModeType::Triangles,
            cull: CullFaceMode::disabled(),
            blend: BlendFunction::Replace,
            color_mask: Mask { r: true, g: true, b: true, a: true },
            depth: DepthState { compare: CompareFunction::Always, write: false },
            stencil: StencilState::from(&StencilMode::disabled()),
        };
        let targets = TargetFormats { color: Some(TextureFormat::Rgba8Unorm), depth_stencil: None };
        let desc = PipelineDesc { shader, vertex_buffers: &layouts, state, targets };
        autoreleasepool(|_| self.make_pipeline(&desc))?;
        Ok(())
    }

    /// The depth-stencil state of `depth` and `stencil`, for attachments of
    /// `format`, made on first use. Metal rejects a depth or stencil test
    /// without the attachment, so a state for one without them tests
    /// nothing.
    fn depth_stencil_state(
        &mut self,
        depth: DepthState,
        stencil: StencilState,
        format: Option<TextureFormat>,
    ) -> Result<Id<dyn MTLDepthStencilState>, GpuError> {
        if let Some(state) = self.depth_stencil_states.get(&(depth, stencil, format)) {
            return Ok(state.clone());
        }
        let descriptor = MTLDepthStencilDescriptor::new();
        if let Some(format) = format {
            descriptor.setDepthCompareFunction(map_compare_func(depth.compare));
            descriptor.setDepthWriteEnabled(depth.write);
            if format.has_stencil() {
                let face = MTLStencilDescriptor::new();
                face.setStencilCompareFunction(map_compare_func(stencil.test.func()));
                face.setReadMask(stencil.test.masked().unwrap_or(u32::MAX));
                face.setWriteMask(stencil.write_mask);
                face.setStencilFailureOperation(map_operation(stencil.fail));
                face.setDepthFailureOperation(map_operation(stencil.depth_fail));
                face.setDepthStencilPassOperation(map_operation(stencil.pass));
                descriptor.setFrontFaceStencil(Some(&face));
                descriptor.setBackFaceStencil(Some(&face));
            }
        }
        let state = self
            .device
            .device()
            .newDepthStencilStateWithDescriptor(&descriptor)
            .ok_or_else(|| GpuError::Invalid("Metal made no depth-stencil state".to_owned()))?;
        self.depth_stencil_states.insert((depth, stencil, format), state.clone());
        Ok(state)
    }

    /// The pipeline of `desc`, whose reflection gives its shader the table
    /// of what it reads where it has none yet.
    fn make_pipeline(&mut self, desc: &PipelineDesc<'_>) -> Result<Pipeline, GpuError> {
        let state = &desc.state;
        let primitive = primitive_type(state.primitive)
            .ok_or_else(|| GpuError::Unsupported(format!("{:?} primitives", state.primitive)))?;
        let depth_stencil = self.depth_stencil_state(state.depth, state.stencil, desc.targets.depth_stencil)?;
        let device = self.device.device().clone();
        let shader = self.shaders.get(desc.shader).ok_or(GpuError::UnknownId("shader"))?;
        let name = shader.program.name;
        let (vertex_descriptor, vertex_buffer_indices) =
            vertex_descriptor(shader.program, shader.active_attributes, desc.vertex_buffers)?;

        let descriptor = MTLRenderPipelineDescriptor::new();
        descriptor.setLabel(Some(&NSString::from_str(name)));
        descriptor.setVertexFunction(Some(&shader.vertex));
        descriptor.setFragmentFunction(shader.fragment.as_deref());
        descriptor.setVertexDescriptor(Some(&vertex_descriptor));
        // A pipeline without a color target leaves the attachment's format
        // invalid, and Metal discards what the fragment function writes.
        if let Some(format) = desc.targets.color {
            set_color_target(&descriptor, pixel_format(format), state.blend, state.color_mask);
        }
        if let Some(format) = desc.targets.depth_stencil {
            descriptor.setDepthAttachmentPixelFormat(pixel_format(format));
            if format.has_stencil() {
                descriptor.setStencilAttachmentPixelFormat(pixel_format(format));
            }
        }
        let mut reflection = None;
        let pipeline_state = device
            .newRenderPipelineStateWithDescriptor_options_reflection_error(
                &descriptor,
                MTLPipelineOption::BindingInfo,
                Some(&mut reflection),
            )
            .map_err(|error| GpuError::Invalid(format!("{name}: {}", error.localizedDescription())))?;
        let reflection =
            reflection.ok_or_else(|| GpuError::Invalid(format!("{name}: Metal gave no pipeline reflection")))?;
        if shader.table.is_none() {
            let reflected = reflected(&reflection);
            // Each pipeline of the tests reads as iOS 15 reads it, too.
            #[cfg(test)]
            assert_eq!(reflected_arguments(&reflection), reflected, "{name}'s MTLArguments");
            let (bindings, reads) = shader_bindings(&reflected, shader.program, &vertex_buffer_indices)?;
            if let Some(shader) = self.shaders.get_mut(desc.shader) {
                shader.table = Some(ShaderTable { bindings, reads });
            }
        }

        let CullFaceMode { enabled, side, winding } = state.cull;
        let tags = PipelineTags {
            shader: desc.shader,
            layout: self.layout_tags.tag(desc.shader, desc.vertex_buffers),
            targets: desc.targets,
        };
        Ok(Pipeline {
            state: pipeline_state,
            depth_stencil,
            primitive,
            cull: if enabled { map_cull_mode(side) } else { MTLCullMode::None },
            winding: map_winding_mode(winding),
            tags,
        })
    }

    /// Begins `pass` in `command_buffer`, and returns its encoder.
    fn begin_render_pass(
        &mut self,
        command_buffer: &ProtocolObject<dyn MTLCommandBuffer>,
        pass: &PassDesc<'_>,
    ) -> Result<Id<dyn MTLRenderCommandEncoder>, GpuError> {
        let descriptor = MTLRenderPassDescriptor::new();
        if let Some(attachment) = pass.color {
            let texture = &self.texture(attachment.texture)?.texture;
            // SAFETY: index 0 is in the attachment array's bounds.
            let color = unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) };
            color.setTexture(Some(texture));
            match attachment.load {
                LoadOp::Load => color.setLoadAction(MTLLoadAction::Load),
                LoadOp::Clear(value) => {
                    color.setLoadAction(MTLLoadAction::Clear);
                    color.setClearColor(MTLClearColor {
                        red: f64::from(value.r),
                        green: f64::from(value.g),
                        blue: f64::from(value.b),
                        alpha: f64::from(value.a),
                    });
                }
            }
            color.setStoreAction(MTLStoreAction::Store);
        }
        if let Some(attachment) = pass.depth_stencil {
            let texture = &self.texture(attachment.texture)?.texture;
            let depth = descriptor.depthAttachment();
            depth.setTexture(Some(texture));
            match attachment.depth {
                LoadOp::Load => depth.setLoadAction(MTLLoadAction::Load),
                LoadOp::Clear(value) => {
                    depth.setLoadAction(MTLLoadAction::Clear);
                    depth.setClearDepth(f64::from(value));
                }
            }
            depth.setStoreAction(MTLStoreAction::Store);
            if has_stencil(texture.pixelFormat()) {
                let stencil = descriptor.stencilAttachment();
                stencil.setTexture(Some(texture));
                match attachment.stencil {
                    LoadOp::Load => stencil.setLoadAction(MTLLoadAction::Load),
                    LoadOp::Clear(value) => {
                        stencil.setLoadAction(MTLLoadAction::Clear);
                        stencil.setClearStencil(value);
                    }
                }
                stencil.setStoreAction(MTLStoreAction::Store);
            }
        }
        #[cfg(feature = "bench")]
        if let Some(timer) = &mut self.timer {
            timer.time(&descriptor);
        }
        let encoder = command_buffer
            .renderCommandEncoderWithDescriptor(&descriptor)
            .ok_or_else(|| GpuError::Invalid(format!("{}: Metal made no render encoder", pass.label)))?;
        encoder.setLabel(Some(&NSString::from_str(pass.label)));
        Ok(encoder)
    }
}

/// Copies `data` into a new buffer of `size` bytes, or allocates an empty
/// one when there is no data.
fn new_metal_buffer(
    device: &ProtocolObject<dyn MTLDevice>,
    data: Option<&[u8]>,
    size: usize,
    usage: MTLResourceOptions,
) -> Option<Id<dyn MTLBuffer>> {
    match data.filter(|d| !d.is_empty() && size != 0) {
        Some(data) => {
            debug_assert!(data.len() >= size);
            // SAFETY: `data` holds at least `size` bytes, which Metal copies.
            unsafe {
                device.newBufferWithBytes_length_options(
                    NonNull::new_unchecked(data.as_ptr().cast_mut().cast::<std::ffi::c_void>()),
                    size,
                    usage,
                )
            }
        }
        None => device.newBufferWithLength_options(size.max(1), usage),
    }
}

/// The vertex descriptor of `layouts` for the attributes of `program` that
/// `active` marks by index, and the buffer index each layout's slot binds
/// at, `None` for a slot without such attributes.
///
/// A shader variant that takes a property as a uniform doesn't declare its
/// attribute, which the layouts still hold. Metal rejects a layout that no
/// attribute reads, so such a slot gets no layout and binds no buffer.
///
/// The slots bind in order from the program's first vertex buffer index
/// ([`first_vertex_buffer`]), which is past the indexes of the shader's own
/// buffers. Which attributes a slot holds is the layouts' choice, not the
/// tables' grouping of them.
fn vertex_descriptor(
    program: &Program,
    active: u32,
    layouts: &[VertexBufferLayout],
) -> Result<(Retained<MTLVertexDescriptor>, Vec<Option<usize>>), GpuError> {
    let descriptor = MTLVertexDescriptor::vertexDescriptor();
    let name = program.name;
    let first = first_vertex_buffer(program);
    let mut buffer_indices: Vec<Option<usize>> = Vec::with_capacity(layouts.len());
    for (slot, layout) in layouts.iter().enumerate() {
        let mut attributes = Vec::with_capacity(layout.attributes.len());
        for attribute in &layout.attributes {
            let location = attribute.location as usize;
            if program.attribute_at(location).is_none_or(|(step, _)| step != layout.step) {
                return Err(GpuError::Invalid(format!("{name} has no {:?} attribute at {location}", layout.step)));
            }
            if active & (1 << location) != 0 {
                attributes.push((attribute, location));
            }
        }
        if attributes.is_empty() {
            buffer_indices.push(None);
            continue;
        }
        let buffer_index = first.map(|first| first + slot).filter(|&index| index < MAX_BUFFERS).ok_or_else(|| {
            GpuError::Unsupported(format!("{name}: vertex buffer slot {slot} past Metal's buffer indexes"))
        })?;
        for (attribute, location) in attributes {
            let format = vertex_format(attribute.format);
            // SAFETY: the shaders' attribute indexes are below Metal's 31,
            // and the buffer index below MAX_BUFFERS.
            unsafe {
                let descriptor = descriptor.attributes().objectAtIndexedSubscript(location);
                descriptor.setFormat(format);
                descriptor.setOffset(attribute.offset as usize);
                descriptor.setBufferIndex(buffer_index);
            }
        }
        // SAFETY: as above.
        unsafe {
            let descriptor = descriptor.layouts().objectAtIndexedSubscript(buffer_index);
            descriptor.setStride(layout.stride as usize);
            descriptor.setStepFunction(match layout.step {
                VertexStep::Vertex => MTLVertexStepFunction::PerVertex,
                VertexStep::Instance => MTLVertexStepFunction::PerInstance,
            });
            descriptor.setStepRate(1);
        }
        buffer_indices.push(Some(buffer_index));
    }
    Ok((descriptor, buffer_indices))
}

/// The attribute indexes that `function`, a vertex function, reads, by bit.
fn active_attributes(function: &ProtocolObject<dyn MTLFunction>) -> u32 {
    function.vertexAttributes().map_or(0, |attributes| {
        attributes
            .iter()
            .filter(|attribute| attribute.isActive())
            .fold(0, |active, attribute| active | 1 << attribute.attributeIndex())
    })
}

/// A resource that a pipeline's vertex or fragment function takes, as Metal
/// reflects it.
#[derive(Debug, PartialEq, Eq)]
struct Reflected {
    vertex: bool,
    /// Whether the function reads it.
    used: bool,
    /// Whether it is an argument of the function, not a buffer of the vertex
    /// descriptor that its `[[stage_in]]` reads.
    argument: bool,
    index: usize,
    kind: ReflectedKind,
    /// The size of a buffer's data, 0 for another resource.
    buffer_size: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReflectedKind {
    Buffer,
    Texture,
    Sampler,
    Other,
}

/// What the functions of the pipeline of `reflection` take. Metal reflects
/// them as `MTLBinding`s from macOS 13 and iOS 16, and before that as the
/// `MTLArgument`s those replace.
fn reflected(reflection: &MTLRenderPipelineReflection) -> Vec<Reflected> {
    if !reflection.respondsToSelector(sel!(vertexBindings)) {
        return reflected_arguments(reflection);
    }
    let mut reflected = Vec::new();
    for (vertex, stage) in [(true, reflection.vertexBindings()), (false, reflection.fragmentBindings())] {
        for binding in stage.to_vec() {
            let kind = match binding.r#type() {
                MTLBindingType::Buffer => ReflectedKind::Buffer,
                MTLBindingType::Texture => ReflectedKind::Texture,
                MTLBindingType::Sampler => ReflectedKind::Sampler,
                _ => ReflectedKind::Other,
            };
            let buffer_size = if kind == ReflectedKind::Buffer {
                // SAFETY: Metal reflects a buffer binding as an
                // MTLBufferBinding, which ProtocolObject wraps alike.
                let buffer = unsafe { &*std::ptr::from_ref(&*binding).cast::<ProtocolObject<dyn MTLBufferBinding>>() };
                buffer.bufferDataSize()
            } else {
                0
            };
            reflected.push(Reflected {
                vertex,
                used: binding.isUsed(),
                argument: binding.isArgument(),
                index: binding.index(),
                kind,
                buffer_size,
            });
        }
    }
    reflected
}

/// [`reflected`] from the `MTLArgument`s of `reflection`.
#[expect(deprecated, reason = "MTLBinding, which replaces MTLArgument, needs iOS 16")]
fn reflected_arguments(reflection: &MTLRenderPipelineReflection) -> Vec<Reflected> {
    use objc2_metal::MTLArgumentType;

    let mut reflected = Vec::new();
    for (vertex, stage) in [(true, reflection.vertexArguments()), (false, reflection.fragmentArguments())] {
        for argument in stage.iter().flat_map(|arguments| arguments.to_vec()) {
            let kind = match argument.r#type() {
                MTLArgumentType::Buffer => ReflectedKind::Buffer,
                MTLArgumentType::Texture => ReflectedKind::Texture,
                MTLArgumentType::Sampler => ReflectedKind::Sampler,
                _ => ReflectedKind::Other,
            };
            reflected.push(Reflected {
                vertex,
                used: argument.isActive(),
                // Metal names a buffer of the vertex descriptor
                // `vertexBuffer.N`, which no MSL identifier can be.
                argument: !argument.name().to_string().starts_with("vertexBuffer."),
                index: argument.index(),
                kind,
                buffer_size: if kind == ReflectedKind::Buffer { argument.bufferDataSize() } else { 0 },
            });
        }
    }
    reflected
}

/// What a pipeline reads by its `reflected` resources, besides its vertex
/// buffers at `vertex_buffer_indices`: where in its argument tables, and by
/// the shaders' ids, as the shared checks read it.
///
/// Fails for a vertex function that reads a buffer from the indexes the
/// vertex buffers bind at other than through its attributes: which slot's
/// buffer it would read depends on the layouts, and no check bounds it.
fn shader_bindings(
    reflected: &[Reflected],
    program: &Program,
    vertex_buffer_indices: &[Option<usize>],
) -> Result<(Vec<Binding>, Vec<ShaderBinding>), GpuError> {
    let name = program.name;
    let first_vertex_buffer = first_vertex_buffer(program);
    let mut bindings: Vec<Binding> = Vec::new();
    let mut reads: Vec<ShaderBinding> = Vec::new();
    for &Reflected { vertex, used, argument, index, kind, buffer_size } in reflected {
        if !used {
            continue;
        }
        let texture_id = || match program.textures.get(index) {
            Some(texture) if !texture.is_unused() => Ok(index as u32),
            _ => Err(GpuError::Invalid(format!("{name} reads texture {index}, which it doesn't declare"))),
        };
        let resource = match kind {
            // An argument of the vertex function, not its `[[stage_in]]`.
            ReflectedKind::Buffer if vertex && argument && first_vertex_buffer.is_some_and(|first| index >= first) => {
                return Err(GpuError::Invalid(format!(
                    "{name} reads buffer {index}, where the vertex buffers bind, other than as attributes"
                )));
            }
            ReflectedKind::Buffer if vertex && vertex_buffer_indices.contains(&Some(index)) => continue,
            ReflectedKind::Buffer if index == GLOBAL_INDEX_ID => Resource::GlobalIndex,
            ReflectedKind::Buffer => Resource::Buffer(index as u32),
            ReflectedKind::Texture => Resource::Texture(texture_id()?),
            ReflectedKind::Sampler => Resource::Sampler(texture_id()?),
            ReflectedKind::Other => continue,
        };
        let read = match resource {
            Resource::GlobalIndex => None,
            Resource::Buffer(id) => Some(ShaderBinding::Buffer { id, min_size: buffer_size as u64 }),
            Resource::Texture(slot) | Resource::Sampler(slot) => Some(ShaderBinding::Texture { slot }),
        };
        if let Some(read) = read {
            ShaderBinding::merge(&mut reads, read);
        }
        match bindings.iter_mut().find(|binding| binding.resource == resource && binding.index == index) {
            Some(binding) if vertex => binding.vertex = true,
            Some(binding) => binding.fragment = true,
            None => bindings.push(Binding { resource, index, vertex, fragment: !vertex }),
        }
    }
    Ok((bindings, reads))
}

/// A shader's vertex function, and its fragment function, if it has one.
type Functions = (Id<dyn MTLFunction>, Option<Id<dyn MTLFunction>>);

/// Compiles `source`, with `defines` as preprocessor macros and with fast
/// math if `fast_math`, and finds its `vertex` function and its `fragment`
/// one, if named.
pub(crate) fn compile<'a>(
    device: &ProtocolObject<dyn MTLDevice>,
    name: &str,
    source: &str,
    vertex: &str,
    fragment: &str,
    defines: impl IntoIterator<Item = (&'a str, &'a str)>,
    fast_math: bool,
) -> Result<Functions, GpuError> {
    let (keys, values): (Vec<_>, Vec<_>) = defines
        .into_iter()
        .map(|(key, value)| (NSString::from_str(key), Retained::into_super(NSString::from_str(value))))
        .unzip();
    let keys: Vec<&NSString> = keys.iter().map(|key| &**key).collect();
    let defines: Retained<NSDictionary<NSString, NSObject>> = NSDictionary::from_retained_objects(&keys, &values);
    let options = MTLCompileOptions::new();
    // SAFETY: the dictionary maps strings to strings, as Metal expects.
    unsafe { options.setPreprocessorMacros(Some(&defines)) };
    // Fast math is Metal's default.
    if !fast_math {
        #[expect(deprecated, reason = "its replacement, mathMode, needs macOS 15 and iOS 18")]
        options.setFastMathEnabled(false);
    }
    options.setLanguageVersion(MTLLanguageVersion::Version2_4);
    // Lets the position outputs marked [[invariant]] be computed the same
    // way in every shader.
    options.setPreserveInvariance(true);

    let library = device
        .newLibraryWithSource_options_error(&NSString::from_str(source), Some(&options))
        .map_err(|error| GpuError::Invalid(format!("{name}: {}", error.localizedDescription())))?;
    let function = |function: &str| {
        library
            .newFunctionWithName(&NSString::from_str(function))
            .ok_or_else(|| GpuError::Invalid(format!("{name} has no function {function}")))
    };
    let vertex = function(vertex)?;
    let fragment = if fragment.is_empty() { None } else { Some(function(fragment)?) };
    Ok((vertex, fragment))
}

/// Sets the color attachment of `descriptor` to `format`, blending with
/// `blend` (none for [`BlendFunction::Replace`]) and writing the channels of
/// `mask`.
pub(crate) fn set_color_target(
    descriptor: &MTLRenderPipelineDescriptor,
    format: MTLPixelFormat,
    blend: BlendFunction,
    mask: Mask,
) {
    // SAFETY: index 0 is in the attachment array's bounds.
    let color = unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) };
    let blending = blend != BlendFunction::Replace;
    let (operation, src_factor, dst_factor) = if blending {
        (blend_operation(blend.equation()), blend_factor(blend.src_factor()), blend_factor(blend.dst_factor()))
    } else {
        (MTLBlendOperation::Add, MTLBlendFactor::One, MTLBlendFactor::One)
    };
    color.setPixelFormat(format);
    color.setBlendingEnabled(blending);
    color.setRgbBlendOperation(operation);
    color.setAlphaBlendOperation(operation);
    color.setSourceRGBBlendFactor(src_factor);
    color.setSourceAlphaBlendFactor(src_factor);
    color.setDestinationRGBBlendFactor(dst_factor);
    color.setDestinationAlphaBlendFactor(dst_factor);
    let mut write_mask = MTLColorWriteMask::None;
    for (enabled, bit) in [
        (mask.r, MTLColorWriteMask::Red),
        (mask.g, MTLColorWriteMask::Green),
        (mask.b, MTLColorWriteMask::Blue),
        (mask.a, MTLColorWriteMask::Alpha),
    ] {
        if enabled {
            write_mask |= bit;
        }
    }
    color.setWriteMask(write_mask);
}

fn blend_operation(equation: ColorBlendEquationType) -> MTLBlendOperation {
    match equation {
        ColorBlendEquationType::Add => MTLBlendOperation::Add,
        ColorBlendEquationType::Subtract => MTLBlendOperation::Subtract,
        ColorBlendEquationType::ReverseSubtract => MTLBlendOperation::ReverseSubtract,
    }
}

fn blend_factor(factor: ColorBlendFactorType) -> MTLBlendFactor {
    match factor {
        ColorBlendFactorType::Zero => MTLBlendFactor::Zero,
        ColorBlendFactorType::One => MTLBlendFactor::One,
        ColorBlendFactorType::SrcColor => MTLBlendFactor::SourceColor,
        ColorBlendFactorType::OneMinusSrcColor => MTLBlendFactor::OneMinusSourceColor,
        ColorBlendFactorType::SrcAlpha => MTLBlendFactor::SourceAlpha,
        ColorBlendFactorType::OneMinusSrcAlpha => MTLBlendFactor::OneMinusSourceAlpha,
        ColorBlendFactorType::DstAlpha => MTLBlendFactor::DestinationAlpha,
        ColorBlendFactorType::OneMinusDstAlpha => MTLBlendFactor::OneMinusDestinationAlpha,
        ColorBlendFactorType::DstColor => MTLBlendFactor::DestinationColor,
        ColorBlendFactorType::OneMinusDstColor => MTLBlendFactor::OneMinusDestinationColor,
        ColorBlendFactorType::SrcAlphaSaturate => MTLBlendFactor::SourceAlphaSaturated,
        ColorBlendFactorType::ConstantColor => MTLBlendFactor::BlendColor,
        ColorBlendFactorType::OneMinusConstantColor => MTLBlendFactor::OneMinusBlendColor,
        ColorBlendFactorType::ConstantAlpha => MTLBlendFactor::BlendAlpha,
        ColorBlendFactorType::OneMinusConstantAlpha => MTLBlendFactor::OneMinusBlendAlpha,
    }
}

pub(crate) fn map_compare_func(func: CompareFunction) -> MTLCompareFunction {
    match func {
        CompareFunction::Never => MTLCompareFunction::Never,
        CompareFunction::Less => MTLCompareFunction::Less,
        CompareFunction::Equal => MTLCompareFunction::Equal,
        CompareFunction::LessEqual => MTLCompareFunction::LessEqual,
        CompareFunction::Greater => MTLCompareFunction::Greater,
        CompareFunction::NotEqual => MTLCompareFunction::NotEqual,
        CompareFunction::GreaterEqual => MTLCompareFunction::GreaterEqual,
        CompareFunction::Always => MTLCompareFunction::Always,
    }
}

pub(crate) fn map_operation(op: StencilOpType) -> MTLStencilOperation {
    match op {
        StencilOpType::Zero => MTLStencilOperation::Zero,
        StencilOpType::Keep => MTLStencilOperation::Keep,
        StencilOpType::Replace => MTLStencilOperation::Replace,
        StencilOpType::Increment => MTLStencilOperation::IncrementClamp,
        StencilOpType::Decrement => MTLStencilOperation::DecrementClamp,
        StencilOpType::Invert => MTLStencilOperation::Invert,
        StencilOpType::IncrementWrap => MTLStencilOperation::IncrementWrap,
        StencilOpType::DecrementWrap => MTLStencilOperation::DecrementWrap,
    }
}

pub(crate) fn map_cull_mode(side: CullFaceSideType) -> MTLCullMode {
    match side {
        CullFaceSideType::Front => MTLCullMode::Front,
        CullFaceSideType::Back => MTLCullMode::Back,
        CullFaceSideType::FrontAndBack => MTLCullMode::None,
    }
}

pub(crate) fn map_winding_mode(winding: CullFaceWindingType) -> MTLWinding {
    match winding {
        CullFaceWindingType::Clockwise => MTLWinding::Clockwise,
        CullFaceWindingType::CounterClockwise => MTLWinding::CounterClockwise,
    }
}

/// The primitive of `mode`; `None` for the fans and loops Metal lacks.
pub(crate) fn primitive_type(mode: DrawModeType) -> Option<MTLPrimitiveType> {
    match mode {
        DrawModeType::Points => Some(MTLPrimitiveType::Point),
        DrawModeType::Lines => Some(MTLPrimitiveType::Line),
        DrawModeType::LineStrip => Some(MTLPrimitiveType::LineStrip),
        DrawModeType::Triangles => Some(MTLPrimitiveType::Triangle),
        DrawModeType::TriangleStrip => Some(MTLPrimitiveType::TriangleStrip),
        DrawModeType::LineLoop | DrawModeType::TriangleFan => None,
    }
}

pub(crate) fn vertex_format(kind: AttributeDataType) -> MTLVertexFormat {
    use AttributeDataType as A;
    use MTLVertexFormat as F;
    match kind {
        A::Byte => F::Char,
        A::Byte2 => F::Char2,
        A::Byte3 => F::Char3,
        A::Byte4 => F::Char4,
        A::UByte => F::UChar,
        A::UByte2 => F::UChar2,
        A::UByte3 => F::UChar3,
        A::UByte4 => F::UChar4,
        A::UByte4Normalized => F::UChar4Normalized,
        A::Short => F::Short,
        A::Short2 => F::Short2,
        A::Short3 => F::Short3,
        A::Short4 => F::Short4,
        A::UShort => F::UShort,
        A::UShort2 => F::UShort2,
        A::UShort3 => F::UShort3,
        A::UShort4 => F::UShort4,
        A::Int => F::Int,
        A::Int2 => F::Int2,
        A::Int3 => F::Int3,
        A::Int4 => F::Int4,
        A::UInt => F::UInt,
        A::UInt2 => F::UInt2,
        A::UInt3 => F::UInt3,
        A::UInt4 => F::UInt4,
        A::Float => F::Float,
        A::Float2 => F::Float2,
        A::Float3 => F::Float3,
        A::Float4 => F::Float4,
    }
}

/// The format of textures of `pixel_format`, `None` for a format the
/// interface has no name for.
pub(crate) fn texture_format(pixel_format: MTLPixelFormat) -> Option<TextureFormat> {
    TextureFormat::ALL.into_iter().find(|&format| self::pixel_format(format) == pixel_format)
}

/// A descriptor of a 2D texture of `size` pixels, neither of them zero. It's
/// made with `new`: the factory methods would leave it in the caller's
/// autorelease pool.
pub(crate) fn texture_descriptor(format: MTLPixelFormat, size: Size) -> Retained<MTLTextureDescriptor> {
    let descriptor = MTLTextureDescriptor::new();
    descriptor.setPixelFormat(format);
    // SAFETY: the size isn't zero, and a texture past the device's limits
    // fails to be made.
    unsafe {
        descriptor.setWidth(size.width as usize);
        descriptor.setHeight(size.height as usize);
    }
    descriptor
}

fn pixel_format(format: TextureFormat) -> MTLPixelFormat {
    match format {
        TextureFormat::R8Unorm => MTLPixelFormat::R8Unorm,
        TextureFormat::A8Unorm => MTLPixelFormat::A8Unorm,
        TextureFormat::R16Float => MTLPixelFormat::R16Float,
        TextureFormat::R32Float => MTLPixelFormat::R32Float,
        TextureFormat::Rgba8Unorm => MTLPixelFormat::RGBA8Unorm,
        TextureFormat::Rgba8UnormSrgb => MTLPixelFormat::RGBA8Unorm_sRGB,
        TextureFormat::Bgra8Unorm => MTLPixelFormat::BGRA8Unorm,
        TextureFormat::Bgra8UnormSrgb => MTLPixelFormat::BGRA8Unorm_sRGB,
        TextureFormat::Rgb10a2Unorm => MTLPixelFormat::RGB10A2Unorm,
        TextureFormat::Rgba16Float => MTLPixelFormat::RGBA16Float,
        TextureFormat::Rgba32Float => MTLPixelFormat::RGBA32Float,
        TextureFormat::Depth32Float => MTLPixelFormat::Depth32Float,
        // Apple GPUs have no 24-bit depth format.
        TextureFormat::Depth24PlusStencil8 | TextureFormat::Depth32FloatStencil8 => {
            MTLPixelFormat::Depth32Float_Stencil8
        }
    }
}

fn has_stencil(format: MTLPixelFormat) -> bool {
    matches!(
        format,
        MTLPixelFormat::Depth32Float_Stencil8
            | MTLPixelFormat::Depth24Unorm_Stencil8
            | MTLPixelFormat::Stencil8
            | MTLPixelFormat::X32_Stencil8
            | MTLPixelFormat::X24_Stencil8
    )
}

impl Gpu for MetalGpu {
    fn caps(&self) -> &Caps {
        &self.caps
    }

    fn create_buffer(&mut self, desc: &BufferDesc<'_>) -> Result<BufferId, GpuError> {
        let size = desc.size.max(4).next_multiple_of(4);
        let windows = matches!(desc.usage, BufferUsage::Uniform | BufferUsage::Storage)
            .then(|| self.windows.new_buffer(size, u64::from(BUFFER_OFFSET_ALIGNMENT)));
        let (length, options) = match &windows {
            Some(windows) => (windows.stride() as usize * WINDOWS, MTLResourceOptions::StorageModeShared),
            None => (size as usize, MTLResourceOptions::StorageModePrivate),
        };
        let buffer = self
            .device
            .device()
            .newBufferWithLength_options(length, options)
            .ok_or_else(|| GpuError::Invalid(format!("{}: Metal made no buffer of {length} bytes", desc.label)))?;
        buffer.setLabel(Some(&NSString::from_str(desc.label)));
        if windows.is_some() {
            // The windows start out holding their zeroed contents.
            // SAFETY: the buffer is shared, of `length` bytes, which nothing
            // reads yet.
            unsafe { std::ptr::write_bytes(buffer.contents().as_ptr().cast::<u8>(), 0, length) };
        }
        Ok(self.buffers.insert(Buffer { buffer, usage: desc.usage, size, windows }))
    }

    fn write_buffer(&mut self, buffer: BufferId, offset: u64, data: &[u8]) -> Result<(), GpuError> {
        let entry = self.buffers.require(buffer)?;
        validation::check_write(offset, data.len(), entry.size)?;
        let (offset, size) = (offset as usize, data.len());
        if let Some(windows) = &entry.windows {
            if !windows.matches(offset, data) {
                let window = self.open_window();
                let Buffer { buffer: native, windows: Some(windows), .. } = self.buffers.require_mut(buffer)? else {
                    return Err(GpuError::UnknownId("buffer"));
                };
                self.windows.write(buffer, windows, window, offset, data, |at, bytes| copy_shared(native, at, bytes));
            }
        } else if size > 0 {
            let to = entry.buffer.clone();
            let from = self.uploads.push(data);
            self.uploads.copies.push(Upload::Buffer { from, to, offset, size });
        }
        Ok(())
    }

    fn create_texture(&mut self, desc: &TextureDesc<'_>) -> Result<TextureId, GpuError> {
        let (width, height) = (desc.size.width, desc.size.height);
        let max = self.caps.max_texture_size;
        if !(1..=max).contains(&width) || !(1..=max).contains(&height) {
            return Err(GpuError::Unsupported(format!("{}: a {width}x{height} texture", desc.label)));
        }
        let mip_levels = validation::check_mips(desc)?;
        let descriptor = texture_descriptor(pixel_format(desc.format), desc.size);
        // SAFETY: the count is the full chain's for the size, or 1.
        unsafe { descriptor.setMipmapLevelCount(mip_levels as usize) };
        let mut usage = MTLTextureUsage::empty();
        if desc.usage.sampled {
            usage |= MTLTextureUsage::ShaderRead;
        }
        if desc.usage.render_target {
            usage |= MTLTextureUsage::RenderTarget;
        }
        descriptor.setUsage(usage);
        descriptor.setStorageMode(MTLStorageMode::Private);
        let texture = self
            .device
            .device()
            .newTextureWithDescriptor(&descriptor)
            .ok_or_else(|| GpuError::Invalid(format!("{}: Metal made no texture", desc.label)))?;
        texture.setLabel(Some(&NSString::from_str(desc.label)));
        Ok(self.textures.insert(Texture {
            texture,
            format: desc.format,
            copy_src: desc.usage.copy_src,
            mipmapped: desc.mipmapped,
            waits: Vec::new(),
        }))
    }

    fn write_texture(&mut self, texture: TextureId, region: TextureRegion, data: &[u8]) -> Result<(), GpuError> {
        let Texture { texture, format, .. } = self.texture(texture)?;
        if !texture.usage().contains(MTLTextureUsage::ShaderRead) {
            return Err(GpuError::Invalid("a write to a texture that isn't sampled".to_owned()));
        }
        let format = *format;
        let size = Size { width: texture.width() as u32, height: texture.height() as u32 };
        let bytes_per_row = region.write_bytes_per_row(size, format, data)?;
        if !data.is_empty() {
            let to = texture.clone();
            let from = self.uploads.push(data);
            self.uploads.copies.push(Upload::Texture { from, to, region, bytes_per_row });
        }
        Ok(())
    }

    /// Encodes Metal's blit that makes the mips, in the frame's command
    /// buffer.
    fn generate_mipmaps(&mut self, texture: TextureId) -> Result<(), GpuError> {
        if self.pass.is_some() {
            return Err(open_pass("generating mips"));
        }
        let entry = self.texture(texture)?;
        if !entry.mipmapped {
            return Err(GpuError::Invalid("generating the mips of a texture without them".to_owned()));
        }
        let texture = entry.texture.clone();
        // Metal rejects a texture of one level, which a 1x1 texture's chain is.
        if texture.mipmapLevelCount() == 1 {
            return Ok(());
        }
        autoreleasepool(|_| {
            let blit = self
                .frame()?
                .blitCommandEncoder()
                .ok_or_else(|| GpuError::Invalid("the command buffer gave no blit encoder".to_owned()))?;
            blit.generateMipmapsForTexture(&texture);
            blit.endEncoding();
            Ok(())
        })
    }

    fn create_sampler(&mut self, state: SamplerState) -> Result<SamplerId, GpuError> {
        let descriptor = MTLSamplerDescriptor::new();
        let filter = match state.filter {
            TextureFilterType::Linear => MTLSamplerMinMagFilter::Linear,
            TextureFilterType::Nearest => MTLSamplerMinMagFilter::Nearest,
        };
        let address_mode = |wrap| match wrap {
            TextureWrapType::Repeat => MTLSamplerAddressMode::Repeat,
            TextureWrapType::Clamp => MTLSamplerAddressMode::ClampToEdge,
        };
        descriptor.setMinFilter(filter);
        descriptor.setMagFilter(filter);
        descriptor.setMipFilter(if state.mipmapped {
            MTLSamplerMipFilter::Linear
        } else {
            MTLSamplerMipFilter::NotMipmapped
        });
        descriptor.setSAddressMode(address_mode(state.wrap_u));
        descriptor.setTAddressMode(address_mode(state.wrap_v));
        // Metal takes 1 to 16.
        descriptor.setMaxAnisotropy(usize::from(state.anisotropy().min(16)));
        let sampler = self
            .device
            .device()
            .newSamplerStateWithDescriptor(&descriptor)
            .ok_or_else(|| GpuError::Invalid("Metal made no sampler".to_owned()))?;
        Ok(self.samplers.insert(sampler))
    }

    fn create_shader(&mut self, key: &ShaderKey) -> Result<ShaderId, GpuError> {
        let program = key.program();
        let source =
            program.sources.msl.ok_or_else(|| GpuError::Unsupported(format!("{} has no MSL", program.name)))?;
        let text = compose(source, program)?;
        let (vertex, fragment) = autoreleasepool(|_| {
            compile(
                self.device.device(),
                program.name,
                &text,
                source.vertex_main_function,
                source.fragment_main_function,
                key.define_values(),
                source.fast_math,
            )
        })?;
        let active_attributes = active_attributes(&vertex);
        Ok(self.shaders.insert(Shader { program, vertex, active_attributes, fragment, table: None }))
    }

    fn create_pipeline(&mut self, desc: &PipelineDesc<'_>) -> Result<PipelineId, GpuError> {
        let pipeline = autoreleasepool(|_| self.make_pipeline(desc))?;
        Ok(self.dependents.insert_pipeline(&mut self.pipelines, desc.shader, pipeline))
    }

    fn create_bindings(&mut self, desc: &BindingsDesc<'_>) -> Result<BindingsId, GpuError> {
        self.reflect(desc.shader)?;
        let shader = self.shaders.require(desc.shader)?;
        let name = shader.program.name;
        let table = shader.table.as_ref().ok_or_else(|| GpuError::Invalid(format!("{name}: no reflection")))?;
        let elements = {
            let buffer =
                |id| self.buffers.get(id).map(|buffer: &Buffer| BufferInfo { usage: buffer.usage, size: buffer.size });
            let texture = |id| self.textures.get(id).map(texture_info);
            let sampler = |id| self.samplers.contains_key(id);
            let lookup = Lookup { buffer: &buffer, texture: &texture, sampler: &sampler };
            validation::check_bindings(
                desc,
                &table.reads,
                self.caps.buffer_offset_alignment,
                self.caps.binds_vertex_buffers,
                &lookup,
            )?
        };
        let missing =
            |what: &str, id: u32| GpuError::Invalid(format!("{name} reads {what} {id}, which no entry binds"));
        let mut bindings = Bindings {
            buffers: Vec::new(),
            textures: Vec::new(),
            samplers: Vec::new(),
            global_index: Vec::new(),
            tags: BindingsTags { shader: desc.shader, elements },
        };
        for binding in &table.bindings {
            let slot = Slot { index: binding.index, vertex: binding.vertex, fragment: binding.fragment };
            match binding.resource {
                Resource::GlobalIndex => bindings.global_index.push(slot),
                Resource::Buffer(id) => {
                    let (buffer, offset, _) = desc.buffer(id).ok_or_else(|| missing("buffer", id))?;
                    let buffer = self.buffers.require(buffer)?;
                    let stride = buffer.windows.as_ref().map_or(0, BufferWindows::stride);
                    bindings.buffers.push((slot, buffer.buffer.clone(), offset as usize, stride as usize));
                }
                Resource::Texture(id) => {
                    let (texture, _) = desc.texture(id).ok_or_else(|| missing("texture", id))?;
                    bindings.textures.push((slot, self.texture(texture)?.texture.clone()));
                }
                Resource::Sampler(id) => {
                    let (_, sampler) = desc.texture(id).ok_or_else(|| missing("texture", id))?;
                    let sampler = self.samplers.require(sampler)?;
                    bindings.samplers.push((slot, sampler.clone()));
                }
            }
        }
        Ok(self.dependents.insert_bindings(&mut self.bindings, desc, bindings))
    }

    fn create_geometry(&mut self, desc: &GeometryDesc<'_>) -> Result<GeometryId, GpuError> {
        let shader = self.shaders.require(desc.shader)?;
        let (program, active_attributes) = (shader.program, shader.active_attributes);
        let ranges = {
            let buffer =
                |id| self.buffers.get(id).map(|buffer: &Buffer| BufferInfo { usage: buffer.usage, size: buffer.size });
            validation::check_geometry(desc, &buffer)?
        };
        let (_, indices) = vertex_descriptor(program, active_attributes, desc.layouts)?;
        let native = |id| Ok::<_, GpuError>(self.buffers.require(id)?.buffer.clone());
        let mut vertex_buffers = Vec::with_capacity(desc.vertex_buffers.len());
        for ((&(buffer, offset), layout), index) in desc.vertex_buffers.iter().zip(desc.layouts).zip(indices) {
            if let Some(index) = index {
                vertex_buffers.push(VertexBuffer {
                    index,
                    buffer: native(buffer)?,
                    offset: offset as usize,
                    stride: layout.stride as usize,
                    step: layout.step,
                });
            }
        }
        let index_buffer = native(desc.index_buffer)?;
        let tags = GeometryTags { layout: self.layout_tags.tag(desc.shader, desc.layouts), ranges };
        Ok(self.dependents.insert_geometry(&mut self.geometries, desc, Geometry { vertex_buffers, index_buffer, tags }))
    }

    /// Drops this backend's reference: the command buffers that use a
    /// resource keep it.
    fn destroy(&mut self, resource: ResourceId) -> Result<(), GpuError> {
        self.dependents.destroy(resource)?;
        match resource {
            ResourceId::Buffer(id) => drop(self.buffers.remove(id)),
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
            let texture = |id| self.textures.get(id).map(texture_info);
            validation::check_pass(desc, &texture)?
        };
        let attachments = [desc.color.map(|color| color.texture), desc.depth_stencil.map(|depth| depth.texture)];
        self.open_window();
        autoreleasepool(|_| {
            let frame = self.frame()?;
            self.take_waits(attachments.into_iter().flatten());
            let encoder = self.begin_render_pass(&frame, desc)?;
            let format = |attachment: Option<TextureId>| {
                attachment.and_then(|id| self.textures.get(id)).map(|texture| texture.texture.pixelFormat())
            };
            let depth = format(desc.depth_stencil.map(|attachment| attachment.texture));
            let formats = AttachmentFormats {
                color: format(desc.color.map(|attachment| attachment.texture)).unwrap_or(MTLPixelFormat::Invalid),
                depth,
                stencil: depth.filter(|&format| has_stencil(format)),
            };
            self.pass = Some(OpenPass { encoder, state: PassState::new(target), bound: Bound::default(), formats });
            Ok(())
        })
    }

    fn draw(&mut self, draw: &Draw) -> Result<(), GpuError> {
        let window = self.windows.current_window();
        let open = self.pass.as_mut().ok_or_else(|| no_pass("a draw"))?;
        let pipeline = self.pipelines.require(draw.pipeline)?;
        let bindings = self.bindings.require(draw.bindings)?;
        let geometry = self.geometries.require(draw.geometry)?;
        validation::check_draw(draw, open.state.target.targets, &pipeline.tags, &bindings.tags, &geometry.tags)?;
        let (bind_base_vertex, bind_first_instance) =
            if self.base_vertex_instance { (0, 0) } else { (draw.base_vertex, draw.first_instance) };
        if !self.base_vertex_instance {
            if (draw.base_vertex != 0 && !geometry.vertex_buffers.iter().any(|vb| vb.step == VertexStep::Vertex))
                || (draw.first_instance != 0
                    && !geometry.vertex_buffers.iter().any(|vb| vb.step == VertexStep::Instance))
            {
                return Err(GpuError::Unsupported("a draw from a base vertex or instance".to_owned()));
            }
            for vb in &geometry.vertex_buffers {
                shifted_offset(vb, bind_base_vertex, bind_first_instance)?;
            }
        }
        if draw.index_count == 0 || draw.instance_count == 0 {
            return Ok(());
        }
        let (encoder, bound) = (&open.encoder, &mut open.bound);
        if open.state.set_pipeline(draw.pipeline) {
            encoder.setRenderPipelineState(&pipeline.state);
            if bound
                .depth_stencil
                .as_ref()
                .is_none_or(|held| Retained::as_ptr(held) != Retained::as_ptr(&pipeline.depth_stencil))
            {
                encoder.setDepthStencilState(Some(&pipeline.depth_stencil));
                bound.depth_stencil = Some(pipeline.depth_stencil.clone());
            }
            if bound.cull.replace(pipeline.cull) != Some(pipeline.cull) {
                encoder.setCullMode(pipeline.cull);
            }
            if bound.winding.replace(pipeline.winding) != Some(pipeline.winding) {
                encoder.setFrontFacingWinding(pipeline.winding);
            }
        }
        // SAFETY (each set): the bindings and geometry keep what they bind
        // alive, and the command buffer keeps what it uses.
        let bindings_changed = open.state.set_bindings(draw.bindings);
        if bindings_changed {
            for (slot, buffer, offset, stride) in &bindings.buffers {
                let offset = offset + window * stride;
                unsafe {
                    if slot.vertex && record(&mut bound.vertex.buffers, slot.index, buffer, offset) {
                        encoder.setVertexBuffer_offset_atIndex(Some(buffer), offset, slot.index);
                    }
                    if slot.fragment && record(&mut bound.fragment.buffers, slot.index, buffer, offset) {
                        encoder.setFragmentBuffer_offset_atIndex(Some(buffer), offset, slot.index);
                    }
                }
            }
            for (slot, texture) in &bindings.textures {
                unsafe {
                    if slot.vertex && record(&mut bound.vertex.textures, slot.index, texture, 0) {
                        encoder.setVertexTexture_atIndex(Some(texture), slot.index);
                    }
                    if slot.fragment && record(&mut bound.fragment.textures, slot.index, texture, 0) {
                        encoder.setFragmentTexture_atIndex(Some(texture), slot.index);
                    }
                }
            }
            for (slot, sampler) in &bindings.samplers {
                unsafe {
                    if slot.vertex && record(&mut bound.vertex.samplers, slot.index, sampler, 0) {
                        encoder.setVertexSamplerState_atIndex(Some(sampler), slot.index);
                    }
                    if slot.fragment && record(&mut bound.fragment.samplers, slot.index, sampler, 0) {
                        encoder.setFragmentSamplerState_atIndex(Some(sampler), slot.index);
                    }
                }
            }
        }
        let global_changed = open.state.set_global_index(draw.global_index);
        if bindings_changed || global_changed {
            let bytes = NonNull::from(&draw.global_index).cast();
            let length = size_of::<u32>();
            for slot in &bindings.global_index {
                // SAFETY: `bytes` points at `length` bytes, which Metal
                // copies.
                unsafe {
                    if slot.vertex {
                        encoder.setVertexBytes_length_atIndex(bytes, length, slot.index);
                        bound.vertex.buffers[slot.index] = None;
                    }
                    if slot.fragment {
                        encoder.setFragmentBytes_length_atIndex(bytes, length, slot.index);
                        bound.fragment.buffers[slot.index] = None;
                    }
                }
            }
        }
        if open.state.set_geometry((draw.geometry, bind_base_vertex, bind_first_instance)) {
            for vb in &geometry.vertex_buffers {
                let offset = shifted_offset(vb, bind_base_vertex, bind_first_instance)?;
                if record(&mut bound.vertex.buffers, vb.index, &vb.buffer, offset) {
                    unsafe { encoder.setVertexBuffer_offset_atIndex(Some(&vb.buffer), offset, vb.index) };
                }
            }
        }
        let changes = open.state.update_dynamic(draw.dynamic);
        let (width, height) = (open.state.target.size.width as usize, open.state.target.size.height as usize);
        if let Some((near, far)) = changes.depth_range {
            encoder.setViewport(MTLViewport {
                originX: 0.0,
                originY: 0.0,
                width: width as f64,
                height: height as f64,
                znear: f64::from(near),
                zfar: f64::from(far),
            });
        }
        if let Some(scissor) = changes.scissor {
            // Metal rejects a scissor past the attachments.
            encoder.setScissorRect(MTLScissorRect {
                x: scissor.x as usize,
                y: scissor.y as usize,
                width: scissor.width as usize,
                height: scissor.height as usize,
            });
        }
        if let Some(reference) = changes.stencil_reference {
            encoder.setStencilReferenceValue(reference);
        }
        if let Some(color) = changes.blend_constant {
            encoder.setBlendColorRed_green_blue_alpha(color.r, color.g, color.b, color.a);
        }
        // Metal draws no wide lines.
        // SAFETY: the draw's checks passed.
        unsafe {
            if self.base_vertex_instance {
                encoder.drawIndexedPrimitives_indexCount_indexType_indexBuffer_indexBufferOffset_instanceCount_baseVertex_baseInstance(
                    pipeline.primitive,
                    draw.index_count as usize,
                    MTLIndexType::UInt16,
                    &geometry.index_buffer,
                    draw.first_index as usize * size_of::<u16>(),
                    draw.instance_count as usize,
                    draw.base_vertex as isize,
                    draw.first_instance as usize,
                );
            } else {
                encoder.drawIndexedPrimitives_indexCount_indexType_indexBuffer_indexBufferOffset_instanceCount(
                    pipeline.primitive,
                    draw.index_count as usize,
                    MTLIndexType::UInt16,
                    &geometry.index_buffer,
                    draw.first_index as usize * size_of::<u16>(),
                    draw.instance_count as usize,
                );
            }
        }
        Ok(())
    }

    /// Lends the frame's command buffer, with the open pass's render
    /// encoder inside one.
    fn lend(&mut self, f: &mut dyn FnMut(&mut dyn Any)) -> Result<(), GpuError> {
        autoreleasepool(|_| {
            let command_buffer = self.frame()?;
            let Some(open) = &mut self.pass else {
                f(&mut CustomLayerEncoder { command_buffer });
                return Ok(());
            };
            f(&mut CustomLayerPass {
                encoder: open.encoder.clone(),
                command_buffer,
                formats: open.formats,
                sample_count: 1,
            });
            open.state.forget();
            open.bound = Bound::default();
            Ok(())
        })
    }

    fn end_pass(&mut self) -> Result<(), GpuError> {
        let open = self.pass.take().ok_or_else(|| no_pass("the end of a pass"))?;
        open.encoder.endEncoding();
        Ok(())
    }

    fn flush(&mut self, wait: bool) -> Result<(), GpuError> {
        if self.pass.is_some() {
            return Err(open_pass("a flush"));
        }
        autoreleasepool(|_| self.commit_frame())?;
        if wait {
            self.wait_for(self.submitted);
            self.retire();
        }
        Ok(())
    }

    /// Blits into shared memory, after the passes so far, and flushes.
    fn read_texture(&mut self, texture: TextureId, region: TextureRegion) -> Result<ReadbackId, GpuError> {
        if self.pass.is_some() {
            return Err(open_pass("a readback"));
        }
        let readback = validation::check_readback(self.textures.get(texture).map(texture_info), region)?;
        let source = self.texture(texture)?.texture.clone();
        autoreleasepool(|_| {
            let buffer = self
                .device
                .device()
                .newBufferWithLength_options(readback.len(), MTLResourceOptions::StorageModeShared)
                .ok_or_else(|| GpuError::Invalid("Metal made no readback buffer".to_owned()))?;
            let frame = self.frame()?;
            self.take_waits([texture]);
            if !encode_region_copy(&frame, &source, region, readback.bytes_per_row, &buffer) {
                return Err(GpuError::Invalid("the command buffer gave no blit encoder".to_owned()));
            }
            self.commit_frame()?;
            Ok(self.readbacks.insert(Readback { buffer, len: readback.len(), number: self.submitted }))
        })
    }

    fn take_readback(&mut self, readback: ReadbackId, wait: bool) -> Result<Option<Vec<u8>>, GpuError> {
        let number = self.readbacks.get(readback).ok_or(GpuError::UnknownId("readback"))?.number;
        if wait {
            self.wait_for(number);
        }
        self.retire();
        if number > self.finished() {
            return Ok(None);
        }
        let Readback { buffer, len, .. } = self.readbacks.remove(readback).ok_or(GpuError::UnknownId("readback"))?;
        Ok(Some(buffer_bytes(&buffer, len).to_vec()))
    }
}

/// What the checks read of `texture`.
fn texture_info(texture: &Texture) -> TextureInfo {
    let usage = texture.texture.usage();
    TextureInfo {
        format: Some(texture.format),
        size: Size { width: texture.texture.width() as u32, height: texture.texture.height() as u32 },
        usage: TextureUsage {
            sampled: usage.contains(MTLTextureUsage::ShaderRead),
            render_target: usage.contains(MTLTextureUsage::RenderTarget),
            copy_src: texture.copy_src,
        },
    }
}

impl Drop for MetalGpu {
    /// Ends the open pass, and waits for the command buffers committed so
    /// far.
    fn drop(&mut self) {
        if let Some(open) = self.pass.take() {
            open.encoder.endEncoding();
        }
        self.wait_for(self.submitted);
    }
}

#[cfg(test)]
mod tests;
