//! The [`Gpu`] interface on Vulkan.

use std::any::Any;
use std::collections::VecDeque;
use std::collections::hash_map::Entry;
use std::fmt::Write as _;
use std::mem::ManuallyDrop;

use ash::vk;
use gpu_allocator::MemoryLocation;
use gpu_allocator::vulkan::Allocator;
use mln_gfx::Size;
use mln_gfx::color_mode::BlendFunction;
use mln_gfx::gfx_types::DrawModeType;
use mln_gfx::gpu::validation::{
    self, BindingsTags, BufferInfo, GeometryTags, LayoutTags, Lookup, PassTarget, PipelineTags, ShaderBinding,
    TextureInfo as Info,
};
use mln_gfx::gpu::{
    BindGroupEntry, BindingsDesc, BindingsId, BufferDesc, BufferId, BufferUsage, Caps, ClipDepthRange, Draw,
    DynamicState, GeometryDesc, GeometryId, Gpu, GpuError, LoadOp, PassDesc, PipelineDesc, PipelineId, ReadbackId,
    ResourceId, SamplerId, ShaderId, ShaderKey, SlotMap, TargetFormats, TextureDesc, TextureFormat, TextureId,
    TextureRegion, TextureUsage, VertexStep,
};
use mln_gfx::shaders::bindings::{FIRST_UNIFORM_ID, VERTEX_DRAW_ID};
use mln_gfx::shaders::program::Program;
use mln_gfx::texture2d::SamplerState;
use mln_gfx::types::{DepthFunctionType, TextureFilterType, TextureWrapType};
use mln_gfx::util_hash::HashMap;
use mln_glsl::layout::{
    DescriptorSetType, IMAGE_SAMPLER_START, IMAGE_TEXTURE_COUNT, LAYER_STORAGE_COUNT, UBO_INDEX_PUSH_CONSTANT_SIZE,
    image_sampler_binding, image_texture_binding,
};
use mln_glsl::{ResourceUse, Stage};

use crate::allocation::{BufferAllocation, ImageAllocation, transition_image};
use crate::custom_layer::{CustomLayerEncoder, CustomLayerPass};
use crate::descriptor_set::{
    DescriptorPoolGrowable, VERTEX_STAGE_STORAGE_BUFFERS, buffer_shape, build_descriptor_set_layout,
    build_pipeline_layout,
};
use crate::device::Device;
use crate::{shaders, vk_state};

/// The sets each descriptor pool starts with room for.
const DESCRIPTOR_POOL_SIZE: u32 = 256;

/// The largest write that goes into the command buffer itself
/// (`vkCmdUpdateBuffer`) rather than through a staging buffer.
const MAX_INLINE_WRITE: usize = 65536;

struct Buffer {
    allocation: BufferAllocation,
    size: u64,
    usage: BufferUsage,
    /// The `uploads_epoch` of the last write to it, for a buffer that
    /// writes reach through `uploads`.
    written: u64,
    /// The windows of a uniform or storage buffer.
    windows: Option<Windows>,
}

/// A uniform or storage buffer's contents, and its windows in host-visible
/// memory: one for each batch that may be in flight, so that the CPU writes
/// the window of the batch being built while the GPU reads the others.
struct Windows {
    contents: Vec<u8>,
    /// The bytes from the start of one window to the next.
    stride: u64,
    /// A bit for each window that holds `contents`.
    current: u32,
}

impl Windows {
    /// Copies `contents[start..end]` into `window` of `allocation`, in
    /// host-visible memory.
    fn copy(&self, allocation: &BufferAllocation, window: usize, start: usize, end: usize) {
        let into = allocation.mapped_buffer();
        debug_assert!(!into.is_null() && end <= self.contents.len());
        // SAFETY: the mapping holds `stride` bytes for each window, each at
        // least `contents.len()`, outside `contents`. The batches that read
        // this window have finished (`VulkanGpu::open_window`).
        unsafe {
            std::ptr::copy_nonoverlapping(
                self.contents.as_ptr().add(start),
                into.add(window * self.stride as usize + start),
                end - start,
            );
        }
    }
}

/// A texture's image: one this backend made, or one it imported, which
/// stays the caller's.
enum Image {
    Owned(ImageAllocation),
    Imported { image: vk::Image, view: vk::ImageView },
}

impl Image {
    fn image(&self) -> vk::Image {
        match self {
            Image::Owned(allocation) => allocation.image(),
            Image::Imported { image, .. } => *image,
        }
    }

    fn image_view(&self) -> vk::ImageView {
        match self {
            Image::Owned(allocation) => allocation.image_view(),
            Image::Imported { view, .. } => *view,
        }
    }

    /// The view of level 0, which framebuffers take.
    fn level_view(&self) -> vk::ImageView {
        match self {
            Image::Owned(allocation) => allocation.level_view(),
            Image::Imported { view, .. } => *view,
        }
    }
}

struct Texture {
    image: Image,
    format: TextureFormat,
    vk_format: vk::Format,
    size: Size,
    usage: TextureUsage,
    aspect: vk::ImageAspectFlags,
    mipmapped: bool,
    mip_levels: u32,
    /// The layout the image is in between commands, at every level.
    layout: vk::ImageLayout,
    /// The queue family that each flush whose passes draw into the image
    /// releases it to.
    release_to: Option<u32>,
    /// Whether it is in `release_to`'s hands.
    released: bool,
    /// The semaphores that the next flush whose passes draw into it, or
    /// that reads it back, waits for: of
    /// [`wait_before_using`](VulkanGpu::wait_before_using).
    waits: Vec<(vk::Semaphore, Option<u64>, vk::PipelineStageFlags)>,
}

/// An image made elsewhere, such as a swapchain's or a host's, for
/// [`VulkanGpu::import_image`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImportedImage {
    pub image: vk::Image,
    /// A 2D view of its one mip level and layer, of each of its aspects.
    pub view: vk::ImageView,
    pub format: vk::Format,
    pub size: Size,
    /// What its `VkImageUsageFlags` allow: `sampled` with `SAMPLED`,
    /// `render_target` with a color or depth-stencil attachment's,
    /// `copy_src` with `TRANSFER_SRC`.
    pub usage: TextureUsage,
    /// The layout it is in when imported, which commands that use it leave
    /// it in again. A pass that clears it reads nothing of it, so its first
    /// pass may also find it `UNDEFINED`, such as a swapchain image's.
    pub layout: vk::ImageLayout,
    /// The queue family that holds it, such as `VK_QUEUE_FAMILY_EXTERNAL`,
    /// and that each submit that draws into it releases it to again; `None`
    /// for one that stays with the device's queue. A pass or readback that
    /// reads it acquires it first; one that clears it doesn't need to. Such
    /// an image isn't sampled.
    pub release_to: Option<u32>,
}

/// What a shader binding reads: a buffer by its id, a texture or its
/// sampler by the texture's slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Binding {
    Buffer(u32),
    Texture(u32),
    Sampler(u32),
}

/// A compiled program.
pub(crate) struct Shader {
    program: &'static Program,
    vertex: vk::ShaderModule,
    fragment: vk::ShaderModule,
    /// The bindings its stages use, by descriptor set.
    bindings: [Vec<(u32, Binding)>; DescriptorSetType::COUNT],
    /// What its stages read from its bindings.
    reads: Vec<ShaderBinding>,
}

impl Shader {
    /// `location`, where the program has an attribute there that steps by
    /// `step`.
    fn location(&self, step: VertexStep, location: u32) -> Result<u32, GpuError> {
        match self.program.attribute_at(location as usize) {
            Some((at, _)) if at == step => Ok(location),
            _ => Err(GpuError::Invalid(format!("{} has no {step:?} attribute at {location}", self.program.name))),
        }
    }
}

struct Pipeline {
    pipeline: vk::Pipeline,
    tags: PipelineTags,
}

/// A resource a descriptor set binds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Resource {
    Buffer(BufferId, u64, u64),
    Texture(TextureId),
    Sampler(SamplerId),
}

/// What a descriptor set is made from. The bindings its shader doesn't use
/// bind placeholders.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct SetKey {
    set: DescriptorSetType,
    resources: Vec<(u32, Resource)>,
}

/// A descriptor set that bindings of the same resources share, which goes
/// back to its pool once the last of them is destroyed and the submits that
/// may use it have finished. A set that binds a uniform or storage buffer
/// has one for each of their windows; another has one.
struct DescriptorSet {
    /// The set of each window, with the pool it came from.
    sets: Vec<(vk::DescriptorSet, usize)>,
    /// The live bindings that share it.
    users: u32,
}

/// A shader's descriptor sets, by set index, as the keys of
/// [`VulkanGpu::descriptor_sets`].
struct Bindings {
    sets: [Option<SetKey>; DescriptorSetType::COUNT],
    /// The sets to bind in each window, by set index, `null` for a set the
    /// shader doesn't read.
    handles: Vec<[vk::DescriptorSet; DescriptorSetType::COUNT]>,
    tags: BindingsTags,
}

/// The vertex buffers and offsets, and the index buffer, of draws.
struct Geometry {
    buffers: Vec<vk::Buffer>,
    offsets: Vec<u64>,
    index_buffer: vk::Buffer,
    tags: GeometryTags,
}

/// An attachment of a render pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct AttachmentKey {
    format: vk::Format,
    /// The layout the image is in before and after the pass.
    layout: vk::ImageLayout,
    /// Whether the pass keeps the color or depth, rather than clearing it.
    load: bool,
    /// Whether the pass keeps the stencil, for a format with one.
    stencil_load: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct RenderPassKey {
    color: Option<AttachmentKey>,
    depth_stencil: Option<AttachmentKey>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct FramebufferKey {
    render_pass: vk::RenderPass,
    color: Option<TextureId>,
    depth_stencil: Option<TextureId>,
}

/// A texture's texels, copied into a buffer the CPU reads.
struct Readback {
    staging: BufferAllocation,
    /// The bytes of the texels, at the start of `staging`.
    len: usize,
    /// The serial of the submit that copies them.
    serial: u64,
}

/// A submit the GPU may still be running.
struct Submission {
    serial: u64,
    fence: vk::Fence,
    command_buffers: Vec<vk::CommandBuffer>,
}

/// Something to destroy once the submits that may use it are done.
enum Garbage {
    Buffer(BufferAllocation),
    Image(ImageAllocation),
    Sampler(vk::Sampler),
    Pipeline(vk::Pipeline),
    Framebuffer(vk::Framebuffer),
    DescriptorSet(DescriptorSetType, usize, vk::DescriptorSet),
    /// A caller's objects, which [`VulkanGpu::destroy_later`] destroys.
    Task(Box<dyn FnOnce(&ash::Device)>),
}

/// The open render pass, and what the draws in it set so far: `None` or a
/// null set where a draw sets it again.
struct OpenPass {
    target: PassTarget,
    render_pass: vk::RenderPass,
    extent: vk::Extent2D,
    color_format: vk::Format,
    depth_stencil_format: vk::Format,
    pipeline: Option<PipelineId>,
    sets: [vk::DescriptorSet; DescriptorSetType::COUNT],
    global_index: Option<u32>,
    geometry: Option<GeometryId>,
    dynamic: Option<DynamicState>,
}

impl OpenPass {
    /// Forgets what the draws set, as after a custom layer drew.
    fn forget_state(&mut self) {
        self.pipeline = None;
        self.sets = [vk::DescriptorSet::null(); DescriptorSetType::COUNT];
        self.global_index = None;
        self.geometry = None;
        self.dynamic = None;
    }
}

/// A [`Gpu`] on a Vulkan [`Device`].
///
/// Each flush is one batch on the device's queue, made holding the host's
/// lock on it where the host submits to it too
/// ([`Device::with_queue_lock`]): the commands of the writes and new
/// textures since the last flush, then those of its passes, which draws
/// record into at once. A destroyed resource waits in one list, keyed by
/// the serial of the next submit, and goes once the submits up to it have
/// finished.
///
/// Bindings are a descriptor set for each set of the shared pipeline layout
/// that their shader uses (`mln_glsl::layout`), shared by bindings of the
/// same resources. `globalIndex` is a push constant.
pub struct VulkanGpu {
    /// Before `device`: it drops while the device it frees memory on lives.
    allocator: Allocator,
    device: Device,
    /// The pool of the command buffers, which only this `Gpu` uses.
    command_pool: vk::CommandPool,
    /// The frames that may be in flight.
    max_frames: u32,
    caps: Caps,
    set_layouts: [vk::DescriptorSetLayout; DescriptorSetType::COUNT],
    pipeline_layout: vk::PipelineLayout,
    /// The cache that pipelines are made through, seeded with what the
    /// last `VulkanGpu` on a GPU of the same pipeline cache UUID left.
    pipeline_cache: vk::PipelineCache,
    descriptor_pools: [DescriptorPoolGrowable; DescriptorSetType::COUNT],
    /// The format of `Depth24PlusStencil8` textures.
    depth24_stencil8: vk::Format,
    /// The widths that lines may be drawn at, where the device draws wide
    /// lines.
    line_widths: Option<(f32, f32)>,
    /// Bound where a descriptor set has a binding its shader doesn't use,
    /// and destroyed in `drop`.
    placeholder_buffer: ManuallyDrop<BufferAllocation>,
    placeholder_image: ManuallyDrop<ImageAllocation>,
    placeholder_sampler: vk::Sampler,

    /// The serial of the next submit.
    next_serial: u64,
    /// What was destroyed, or used once, with the serial of the submit
    /// after which it goes.
    garbage: Vec<(u64, Garbage)>,
    buffers: SlotMap<BufferId, Buffer>,
    textures: SlotMap<TextureId, Texture>,
    samplers: SlotMap<SamplerId, vk::Sampler>,
    shaders: SlotMap<ShaderId, Shader>,
    layout_tags: LayoutTags,
    pipelines: SlotMap<PipelineId, Pipeline>,
    bindings: SlotMap<BindingsId, Bindings>,
    geometries: SlotMap<GeometryId, Geometry>,
    /// What the live pipelines, bindings and geometry were made of.
    dependents: validation::Dependents,
    /// The descriptor sets of the live bindings, by what they bind, which
    /// bindings of equal resources share.
    descriptor_sets: HashMap<SetKey, DescriptorSet>,
    render_passes: HashMap<RenderPassKey, vk::RenderPass>,
    framebuffers: HashMap<FramebufferKey, vk::Framebuffer>,

    /// The windows of each uniform and storage buffer.
    window_count: usize,
    /// The serial of the batch whose window is ready, and its window.
    window: (u64, usize),
    /// The buffers that some window doesn't hold the contents of.
    stale: Vec<BufferId>,
    /// The commands of the writes since the last flush.
    uploads: Option<vk::CommandBuffer>,
    /// A number that changes at each barrier between writes in `uploads`,
    /// so that a write to a buffer written since the last one barriers.
    uploads_epoch: u64,
    /// The commands of the passes since the last flush.
    frame: Option<vk::CommandBuffer>,
    /// The textures that passes since the last flush drew into, which go
    /// to another queue family after them.
    drawn: Vec<TextureId>,
    pass: Option<OpenPass>,
    /// The serial of the last submit known to have finished.
    finished_serial: u64,
    in_flight: VecDeque<Submission>,
    free_command_buffers: Vec<vk::CommandBuffer>,
    free_fences: Vec<vk::Fence>,
    readbacks: SlotMap<ReadbackId, Readback>,
    /// The semaphores that the batch being built waits for, with the value a
    /// timeline reaches (0 for a binary semaphore) and the stages that wait.
    waits: Vec<(vk::Semaphore, u64, vk::PipelineStageFlags)>,
    /// The semaphores that the next submit signals, with a timeline's
    /// value.
    signals: Vec<(vk::Semaphore, u64)>,
    /// Whether a wait or signal of the next submit is of a timeline.
    timeline: bool,
    /// The timestamps of each pass, where the device writes them.
    #[cfg(feature = "bench")]
    timer: Option<crate::bench::Timer>,
}

fn vk_error(what: &str) -> impl FnOnce(vk::Result) -> GpuError + '_ {
    move |error| GpuError::Invalid(format!("{what}: {error}"))
}

fn has_depth(format: TextureFormat) -> bool {
    format.bytes_per_texel().is_none()
}

fn aspect(format: TextureFormat) -> vk::ImageAspectFlags {
    if format.has_stencil() {
        vk::ImageAspectFlags::DEPTH | vk::ImageAspectFlags::STENCIL
    } else if has_depth(format) {
        vk::ImageAspectFlags::DEPTH
    } else {
        vk::ImageAspectFlags::COLOR
    }
}

/// The layout a texture of `usage` stays in between commands.
fn resting_layout(format: TextureFormat, usage: TextureUsage) -> vk::ImageLayout {
    if usage.sampled {
        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL
    } else if usage.render_target && has_depth(format) {
        vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL
    } else if usage.render_target {
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL
    } else {
        vk::ImageLayout::TRANSFER_SRC_OPTIMAL
    }
}

/// Of `aspect`, `level_count` mip levels from `base_mip_level`.
fn levels(aspect: vk::ImageAspectFlags, base_mip_level: u32, level_count: u32) -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange { aspect_mask: aspect, base_mip_level, level_count, base_array_layer: 0, layer_count: 1 }
}

fn clear_color(color: mln_gfx::Rgba) -> vk::ClearValue {
    vk::ClearValue { color: vk::ClearColorValue { float32: [color.r, color.g, color.b, color.a] } }
}

/// The resource of `binding` in `set` of the shared layout, for `program`:
/// the inverse of `mln_glsl::layout`'s `*_binding` functions.
fn binding_of(program: &Program, set: u32, binding: u32) -> Result<(DescriptorSetType, Binding), GpuError> {
    let texture_id = |slot: u32| match program.textures.get(slot as usize) {
        Some(texture) if !texture.is_unused() => Ok(slot),
        _ => Err(GpuError::Invalid(format!("{}: no texture at slot {slot} of set {set}", program.name))),
    };
    let start = VERTEX_DRAW_ID as u32;
    let storage = LAYER_STORAGE_COUNT as u32;
    let resource = match DescriptorSetType::ALL.get(set as usize) {
        Some(DescriptorSetType::Global) => (DescriptorSetType::Global, Binding::Buffer(binding)),
        Some(DescriptorSetType::Layer) if binding < storage => {
            (DescriptorSetType::Layer, Binding::Buffer(binding + start))
        }
        Some(DescriptorSetType::Layer) => {
            (DescriptorSetType::Layer, Binding::Buffer(binding - storage + FIRST_UNIFORM_ID as u32))
        }
        Some(DescriptorSetType::DrawableUniform) => {
            (DescriptorSetType::DrawableUniform, Binding::Buffer(binding + start))
        }
        Some(DescriptorSetType::DrawableImage) if binding < IMAGE_SAMPLER_START as u32 => {
            (DescriptorSetType::DrawableImage, Binding::Texture(texture_id(binding)?))
        }
        Some(DescriptorSetType::DrawableImage) => {
            (DescriptorSetType::DrawableImage, Binding::Sampler(texture_id(binding - IMAGE_SAMPLER_START as u32)?))
        }
        None => return Err(GpuError::Invalid(format!("{}: no descriptor set {set}", program.name))),
    };
    Ok(resource)
}

/// Adds `resource`, which a stage reads `size` bytes of, to what a shader
/// `reads`: a buffer that both stages read, as many bytes as either reads.
fn read(reads: &mut Vec<ShaderBinding>, resource: Binding, size: u64) {
    let read = match resource {
        Binding::Buffer(id) => ShaderBinding::Buffer { id, min_size: size },
        Binding::Texture(slot) | Binding::Sampler(slot) => ShaderBinding::Texture { slot },
    };
    for earlier in reads.iter_mut() {
        match (earlier, read) {
            (ShaderBinding::Buffer { id, min_size }, ShaderBinding::Buffer { id: read_id, min_size: read_size })
                if *id == read_id =>
            {
                *min_size = (*min_size).max(read_size);
                return;
            }
            (earlier, read) if *earlier == read => return,
            _ => {}
        }
    }
    reads.push(read);
}

impl VulkanGpu {
    /// A backend on `device`. Fails if the device can't make its pipeline
    /// layout or the placeholders it binds.
    pub fn new(device: &Device) -> Result<VulkanGpu, GpuError> {
        VulkanGpu::with_frames(device, 1)
    }

    /// A backend on `device` with `max_frames` frames in flight.
    pub(crate) fn with_frames(device: &Device, max_frames: u32) -> Result<VulkanGpu, GpuError> {
        let shared = &device.shared;
        let mut allocator =
            crate::allocation::allocator(device).map_err(|error| GpuError::Invalid(error.to_string()))?;
        let raw = shared.device();
        let placeholder_buffer = BufferAllocation::create(
            raw,
            &mut allocator,
            256,
            vk::BufferUsageFlags::UNIFORM_BUFFER | vk::BufferUsageFlags::STORAGE_BUFFER,
            MemoryLocation::GpuOnly,
            "Gpu_PlaceholderBuffer",
        )
        .ok_or_else(|| GpuError::Invalid("Vulkan couldn't make the placeholder buffer".to_owned()))?;
        let placeholder_image = ImageAllocation::create(
            raw,
            &mut allocator,
            &vk::ImageCreateInfo::default()
                .image_type(vk::ImageType::TYPE_2D)
                .format(vk::Format::R8G8B8A8_UNORM)
                .extent(vk::Extent3D { width: 1, height: 1, depth: 1 })
                .mip_levels(1)
                .array_layers(1)
                .samples(vk::SampleCountFlags::TYPE_1)
                .tiling(vk::ImageTiling::OPTIMAL)
                .usage(vk::ImageUsageFlags::SAMPLED),
            MemoryLocation::GpuOnly,
            "Gpu_PlaceholderImage",
        );
        let Some(mut placeholder_image) = placeholder_image else {
            placeholder_buffer.destroy(raw, &mut allocator);
            return Err(GpuError::Invalid("Vulkan couldn't make the placeholder image".to_owned()));
        };
        if !placeholder_image.create_view(
            raw,
            vk::Format::R8G8B8A8_UNORM,
            vk::ComponentMapping::default(),
            vk::ImageAspectFlags::COLOR,
            1,
        ) {
            placeholder_image.destroy(raw, &mut allocator);
            placeholder_buffer.destroy(raw, &mut allocator);
            return Err(GpuError::Invalid("Vulkan couldn't make the placeholder image's view".to_owned()));
        }

        // SAFETY: a plain query of the GPU.
        let d24s8 = unsafe {
            shared
                .instance()
                .get_physical_device_format_properties(shared.physical_device(), vk::Format::D24_UNORM_S8_UINT)
        };
        let depth24_stencil8 =
            if d24s8.optimal_tiling_features.contains(vk::FormatFeatureFlags::DEPTH_STENCIL_ATTACHMENT) {
                vk::Format::D24_UNORM_S8_UINT
            } else {
                vk::Format::D32_SFLOAT_S8_UINT
            };

        let properties = shared.properties();
        let limits = &properties.limits;
        let line_widths = (shared.enabled_features().wide_lines == vk::TRUE).then(|| limits.line_width_range.into());
        let caps = Caps {
            buffer_offset_alignment: limits
                .min_uniform_buffer_offset_alignment
                .max(limits.min_storage_buffer_offset_alignment) as u32,
            max_texture_size: limits.max_image_dimension2_d,
            half_float_render_targets: true,
            clip_depth: ClipDepthRange::ZeroToOne,
            render_target_depth: None,
            clear_stencil_with_pass: true,
            cpu_rasterizer: properties.device_type == vk::PhysicalDeviceType::CPU,
            max_line_width: line_widths.map_or(1.0, |(_, max)| max),
            binds_vertex_buffers: limits.max_per_stage_descriptor_storage_buffers as usize
                >= VERTEX_STAGE_STORAGE_BUFFERS,
        };
        let pool = |type_: DescriptorSetType, textures: usize| {
            let shape = buffer_shape(type_, caps.binds_vertex_buffers);
            DescriptorPoolGrowable::new(
                DESCRIPTOR_POOL_SIZE,
                (shape.storage + shape.vertex) as u32,
                shape.uniform as u32,
                textures as u32,
            )
        };
        // At least two, so that the CPU writes the next batch's while the
        // GPU runs the last.
        let window_count = max_frames.max(2) as usize;

        // Made with null handles, which `drop` destroys as it does the
        // others if a step below fails.
        let mut gpu = VulkanGpu {
            allocator,
            device: device.clone(),
            command_pool: vk::CommandPool::null(),
            max_frames,
            caps,
            set_layouts: [vk::DescriptorSetLayout::null(); DescriptorSetType::COUNT],
            pipeline_layout: vk::PipelineLayout::null(),
            pipeline_cache: vk::PipelineCache::null(),
            descriptor_pools: [
                pool(DescriptorSetType::Global, 0),
                pool(DescriptorSetType::Layer, 0),
                pool(DescriptorSetType::DrawableUniform, 0),
                pool(DescriptorSetType::DrawableImage, IMAGE_TEXTURE_COUNT),
            ],
            depth24_stencil8,
            line_widths,
            placeholder_buffer: ManuallyDrop::new(placeholder_buffer),
            placeholder_image: ManuallyDrop::new(placeholder_image),
            placeholder_sampler: vk::Sampler::null(),
            next_serial: 1,
            garbage: Vec::new(),
            buffers: SlotMap::with_key(),
            textures: SlotMap::with_key(),
            samplers: SlotMap::with_key(),
            shaders: SlotMap::with_key(),
            layout_tags: LayoutTags::default(),
            pipelines: SlotMap::with_key(),
            bindings: SlotMap::with_key(),
            geometries: SlotMap::with_key(),
            dependents: validation::Dependents::default(),
            descriptor_sets: HashMap::default(),
            render_passes: HashMap::default(),
            framebuffers: HashMap::default(),
            window_count,
            window: (0, 0),
            stale: Vec::new(),
            uploads: None,
            uploads_epoch: 0,
            frame: None,
            drawn: Vec::new(),
            pass: None,
            finished_serial: 0,
            in_flight: VecDeque::new(),
            free_command_buffers: Vec::new(),
            free_fences: Vec::new(),
            readbacks: SlotMap::with_key(),
            waits: Vec::new(),
            signals: Vec::new(),
            timeline: false,
            #[cfg(feature = "bench")]
            timer: None,
        };
        #[cfg(feature = "bench")]
        {
            gpu.timer = crate::bench::Timer::new(device);
        }
        let create_info = vk::CommandPoolCreateInfo::default()
            .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER)
            .queue_family_index(shared.queue_family_index());
        // SAFETY: the queue family is the device's.
        gpu.command_pool =
            unsafe { raw.create_command_pool(&create_info, None) }.map_err(vk_error("the command pool"))?;
        for type_ in DescriptorSetType::ALL {
            gpu.set_layouts[type_ as usize] =
                build_descriptor_set_layout(device, type_, gpu.caps.binds_vertex_buffers).map_err(GpuError::Invalid)?;
        }
        gpu.pipeline_layout =
            build_pipeline_layout(device, &gpu.set_layouts, UBO_INDEX_PUSH_CONSTANT_SIZE, "Gpu_PipelineLayout")
                .map_err(GpuError::Invalid)?;
        let seed = PIPELINE_CACHES
            .lock()
            .get_or_insert_default()
            .get(&properties.pipeline_cache_uuid)
            .cloned()
            .unwrap_or_default();
        // SAFETY: the driver checks the seed's header, and ignores data
        // of another GPU or driver.
        gpu.pipeline_cache = unsafe {
            gpu.vk().create_pipeline_cache(&vk::PipelineCacheCreateInfo::default().initial_data(&seed), None)
        }
        .map_err(vk_error("the pipeline cache"))?;
        // SAFETY: the create info is valid for the device.
        gpu.placeholder_sampler = unsafe { gpu.vk().create_sampler(&vk::SamplerCreateInfo::default(), None) }
            .map_err(vk_error("the placeholder sampler"))?;
        let uploads = gpu.uploads()?;
        transition_image(
            gpu.vk(),
            uploads,
            gpu.placeholder_image.image(),
            levels(vk::ImageAspectFlags::COLOR, 0, 1),
            (vk::ImageLayout::UNDEFINED, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL),
            (vk::AccessFlags::empty(), vk::AccessFlags::SHADER_READ),
            (vk::PipelineStageFlags::TOP_OF_PIPE, vk::PipelineStageFlags::ALL_COMMANDS),
        );
        Ok(gpu)
    }

    fn vk(&self) -> &ash::Device {
        self.device.shared.device()
    }

    /// The device the backend renders on.
    pub(crate) fn device(&self) -> &Device {
        &self.device
    }

    /// The frames that may be in flight.
    pub(crate) fn max_frames(&self) -> u32 {
        self.max_frames
    }

    /// Takes an image made elsewhere, such as a swapchain's or a host's, as
    /// a texture of this backend. Its format is one that a
    /// [`TextureFormat`] names, as this backend makes it. Destroying the
    /// texture forgets the image, which stays the caller's: the caller keeps
    /// it alive until the submits that use it have finished
    /// ([`Gpu::flush`] that waits, or a semaphore of
    /// [`signal_after_next_submit`](Self::signal_after_next_submit)).
    ///
    /// Fails with [`GpuError::Unsupported`] for a format that no
    /// [`TextureFormat`] names, and with [`GpuError::Invalid`] for a sampled
    /// image of another queue family.
    pub fn import_image(&mut self, imported: &ImportedImage) -> Result<TextureId, GpuError> {
        if imported.usage.sampled && imported.release_to.is_some() {
            return Err(GpuError::Invalid("a sampled image of another queue family".to_owned()));
        }
        let format = self
            .texture_format(imported.format)
            .ok_or_else(|| GpuError::Unsupported(format!("importing an image of {:?}", imported.format)))?;
        let image = Image::Imported { image: imported.image, view: imported.view };
        Ok(self.textures.insert(Texture {
            image,
            format,
            vk_format: imported.format,
            size: imported.size,
            usage: imported.usage,
            aspect: aspect(format),
            mipmapped: false,
            mip_levels: 1,
            layout: imported.layout,
            release_to: imported.release_to,
            released: imported.release_to.is_some(),
            waits: Vec::new(),
        }))
    }

    /// `texture`, as an import of its image would describe it.
    #[cfg(test)]
    pub(crate) fn as_imported(&self, texture: TextureId) -> Option<ImportedImage> {
        let texture = self.textures.get(texture)?;
        Some(ImportedImage {
            image: texture.image.image(),
            view: texture.image.image_view(),
            format: texture.vk_format,
            size: texture.size,
            usage: texture.usage,
            layout: texture.layout,
            release_to: texture.release_to,
        })
    }

    /// The `VkBuffer` of `buffer`, for commands of the caller's, such as an
    /// overlay's.
    #[must_use]
    pub fn raw_buffer(&self, buffer: BufferId) -> Option<vk::Buffer> {
        self.buffers.get(buffer).map(|entry| entry.allocation.buffer())
    }

    /// The view of `texture`, and the layout it is in between commands, for
    /// commands of the caller's, such as an overlay's.
    #[must_use]
    pub fn raw_texture(&self, texture: TextureId) -> Option<(vk::ImageView, vk::ImageLayout)> {
        self.textures.get(texture).map(|entry| (entry.image.image_view(), entry.layout))
    }

    /// The `VkSampler` of `sampler`, for commands of the caller's, such as
    /// an overlay's.
    #[must_use]
    pub fn raw_sampler(&self, sampler: SamplerId) -> Option<vk::Sampler> {
        self.samplers.get(sampler).copied()
    }

    /// Runs `destroy` with the device once the submits so far, and the
    /// next one, have finished, or when the `Gpu` is dropped: for objects of
    /// the caller's that their commands use.
    pub fn destroy_later(&mut self, destroy: impl FnOnce(&ash::Device) + 'static) {
        self.discard(Garbage::Task(Box::new(destroy)));
    }

    /// Destroys `garbage` once the submits so far, and the next one, have
    /// finished.
    fn discard(&mut self, garbage: Garbage) {
        self.garbage.push((self.next_serial, garbage));
    }

    /// Has the next flush whose passes draw into `texture`, or the next
    /// readback of it, wait for `semaphore` before the commands of `stages`
    /// run: a timeline until it reaches `value`, or a binary semaphore,
    /// whose `value` is `None`, until it is signaled. The flushes before it
    /// don't wait.
    pub fn wait_before_using(
        &mut self,
        texture: TextureId,
        semaphore: vk::Semaphore,
        value: Option<u64>,
        stages: vk::PipelineStageFlags,
    ) -> Result<(), GpuError> {
        let texture = self.textures.get_mut(texture).ok_or(GpuError::UnknownId("texture"))?;
        texture.waits.push((semaphore, value, stages));
        Ok(())
    }

    /// Has the batch being built wait for what `textures` wait for.
    fn take_waits(&mut self, textures: impl IntoIterator<Item = TextureId>) {
        for id in textures {
            let Some(texture) = self.textures.get_mut(id) else { continue };
            for (semaphore, value, stages) in std::mem::take(&mut texture.waits) {
                self.timeline |= value.is_some();
                self.waits.push((semaphore, value.unwrap_or(0), stages));
            }
        }
    }

    /// Has the next flush signal `semaphore` once its commands and those
    /// submitted before it finish: a timeline with `value`, or a binary
    /// semaphore, whose `value` is `None`. A flush without passes signals
    /// it too.
    pub fn signal_after_next_submit(&mut self, semaphore: vk::Semaphore, value: Option<u64>) {
        self.timeline |= value.is_some();
        self.signals.push((semaphore, value.unwrap_or(0)));
    }

    /// Acquires each texture of `uses` whose contents are read, the `bool`,
    /// back from the queue family that a submit released it to. A use that
    /// reads nothing of it needs it in no queue family's hands.
    fn acquire(&mut self, command_buffer: vk::CommandBuffer, uses: impl IntoIterator<Item = (TextureId, bool)>) {
        let queue = self.device.shared.queue_family_index();
        let mut barriers = Vec::new();
        for (id, load) in uses {
            let Some(texture) = self.textures.get_mut(id) else { continue };
            let (Some(from), true) = (texture.release_to.filter(|_| texture.released), load) else {
                texture.released = false;
                continue;
            };
            texture.released = false;
            let access = if has_depth(texture.format) {
                vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_READ | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE
            } else {
                vk::AccessFlags::COLOR_ATTACHMENT_READ | vk::AccessFlags::COLOR_ATTACHMENT_WRITE
            };
            barriers.push(ownership_barrier(texture, (from, queue), (vk::AccessFlags::empty(), access)));
        }
        if barriers.is_empty() {
            return;
        }
        // SAFETY: the command buffer is recording outside a render pass, and
        // the images are in their resting layouts.
        unsafe {
            self.vk().cmd_pipeline_barrier(
                command_buffer,
                vk::PipelineStageFlags::TOP_OF_PIPE,
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
                    | vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS
                    | vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &barriers,
            );
        }
    }

    /// Releases the textures that the passes since the last flush drew into
    /// and that go to another queue family, after those passes.
    fn release(&mut self, command_buffer: vk::CommandBuffer) {
        let queue = self.device.shared.queue_family_index();
        let mut barriers = Vec::new();
        for id in std::mem::take(&mut self.drawn) {
            let Some(texture) = self.textures.get_mut(id) else { continue };
            let Some(to) = texture.release_to.filter(|_| !texture.released) else { continue };
            texture.released = true;
            let access = if has_depth(texture.format) {
                vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE
            } else {
                vk::AccessFlags::COLOR_ATTACHMENT_WRITE
            };
            barriers.push(ownership_barrier(texture, (queue, to), (access, vk::AccessFlags::empty())));
        }
        if barriers.is_empty() {
            return;
        }
        // SAFETY: the command buffer is recording outside a render pass, and
        // the images are in their resting layouts.
        unsafe {
            self.vk().cmd_pipeline_barrier(
                command_buffer,
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS,
                vk::PipelineStageFlags::BOTTOM_OF_PIPE,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &barriers,
            );
        }
    }

    fn vk_format(&self, format: TextureFormat) -> vk::Format {
        match format {
            TextureFormat::R8Unorm | TextureFormat::A8Unorm => vk::Format::R8_UNORM,
            TextureFormat::R16Float => vk::Format::R16_SFLOAT,
            TextureFormat::R32Float => vk::Format::R32_SFLOAT,
            TextureFormat::Rgba8Unorm => vk::Format::R8G8B8A8_UNORM,
            TextureFormat::Rgba8UnormSrgb => vk::Format::R8G8B8A8_SRGB,
            TextureFormat::Bgra8Unorm => vk::Format::B8G8R8A8_UNORM,
            TextureFormat::Bgra8UnormSrgb => vk::Format::B8G8R8A8_SRGB,
            TextureFormat::Rgb10a2Unorm => vk::Format::A2B10G10R10_UNORM_PACK32,
            TextureFormat::Rgba16Float => vk::Format::R16G16B16A16_SFLOAT,
            TextureFormat::Rgba32Float => vk::Format::R32G32B32A32_SFLOAT,
            TextureFormat::Depth32Float => vk::Format::D32_SFLOAT,
            TextureFormat::Depth24PlusStencil8 => self.depth24_stencil8,
            TextureFormat::Depth32FloatStencil8 => vk::Format::D32_SFLOAT_S8_UINT,
        }
    }

    /// A command buffer, recording.
    fn begin_command_buffer(&mut self) -> Result<vk::CommandBuffer, GpuError> {
        let command_buffer = if let Some(command_buffer) = self.free_command_buffers.pop() {
            command_buffer
        } else {
            let allocate_info = vk::CommandBufferAllocateInfo::default()
                .command_pool(self.command_pool)
                .level(vk::CommandBufferLevel::PRIMARY)
                .command_buffer_count(1);
            // SAFETY: the pool is the backend's, which only this thread uses.
            unsafe { self.vk().allocate_command_buffers(&allocate_info) }
                .map_err(vk_error("allocating a command buffer"))?[0]
        };
        let begin_info = vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
        // SAFETY: the command buffer isn't pending: it is new, or its
        // submission's fence has signaled. Beginning it resets it, as its
        // pool allows.
        if let Err(error) = unsafe { self.vk().begin_command_buffer(command_buffer, &begin_info) } {
            self.free_command_buffers.push(command_buffer);
            return Err(vk_error("beginning a command buffer")(error));
        }
        Ok(command_buffer)
    }

    /// The command buffer of the writes since the last flush, which waits
    /// for the submits before it.
    fn uploads(&mut self) -> Result<vk::CommandBuffer, GpuError> {
        if let Some(uploads) = self.uploads {
            return Ok(uploads);
        }
        let uploads = self.begin_command_buffer()?;
        memory_barrier(
            self.device.shared.device(),
            uploads,
            (vk::PipelineStageFlags::ALL_COMMANDS, vk::PipelineStageFlags::TRANSFER),
            (vk::AccessFlags::MEMORY_WRITE, vk::AccessFlags::TRANSFER_READ | vk::AccessFlags::TRANSFER_WRITE),
        );
        self.uploads = Some(uploads);
        self.uploads_epoch += 1;
        Ok(uploads)
    }

    /// The command buffer of the passes since the last flush.
    fn frame(&mut self) -> Result<vk::CommandBuffer, GpuError> {
        if let Some(frame) = self.frame {
            return Ok(frame);
        }
        let frame = self.begin_command_buffer()?;
        self.frame = Some(frame);
        Ok(frame)
    }

    /// The window of uniform and storage buffers that the batch being built
    /// reads. Its first call in a batch waits for the batch that read the
    /// window before, then brings the window up to date.
    fn open_window(&mut self) -> Result<usize, GpuError> {
        let serial = self.next_serial;
        if self.window.0 == serial {
            return Ok(self.window.1);
        }
        let count = self.window_count as u64;
        if serial > count {
            self.wait_for(serial - count)?;
        }
        let window = (serial % count) as usize;
        let all = (1 << self.window_count) - 1;
        let buffers = &mut self.buffers;
        self.stale.retain(|&id| {
            let Some(Buffer { allocation, windows: Some(windows), .. }) = buffers.get_mut(id) else { return false };
            if windows.current & (1 << window) == 0 {
                windows.copy(allocation, window, 0, windows.contents.len());
                windows.current |= 1 << window;
            }
            windows.current != all
        });
        self.window = (serial, window);
        Ok(window)
    }

    /// Takes back what the finished submits used, and destroys what waited
    /// for them.
    fn collect_garbage(&mut self) {
        let device = self.device.shared.device();
        // SAFETY: the fences are this backend's.
        let signaled = |fence| unsafe { device.get_fence_status(fence) }.unwrap_or(false);
        while let Some(submission) = self.in_flight.pop_front_if(|submission| signaled(submission.fence)) {
            self.finished_serial = submission.serial;
            self.free_command_buffers.extend(submission.command_buffers);
            self.free_fences.push(submission.fence);
        }
        let finished = self.finished_serial;
        #[cfg(feature = "bench")]
        if let Some(timer) = &mut self.timer {
            timer.finished(device, finished);
        }
        let done: Vec<_> = self.garbage.extract_if(.., |(serial, _)| *serial <= finished).collect();
        for (_, garbage) in done {
            self.destroy_now(garbage);
        }
    }

    fn destroy_now(&mut self, garbage: Garbage) {
        let device = self.device.shared.device();
        // SAFETY: the submits that used it have finished, and nothing
        // recorded since names it.
        unsafe {
            match garbage {
                Garbage::Buffer(buffer) => buffer.destroy(device, &mut self.allocator),
                Garbage::Image(image) => image.destroy(device, &mut self.allocator),
                Garbage::Sampler(sampler) => device.destroy_sampler(sampler, None),
                Garbage::Pipeline(pipeline) => device.destroy_pipeline(pipeline, None),
                Garbage::Framebuffer(framebuffer) => device.destroy_framebuffer(framebuffer, None),
                Garbage::DescriptorSet(type_, pool, set) => {
                    self.descriptor_pools[type_ as usize].give_back(pool, set);
                }
                Garbage::Task(destroy) => destroy(device),
            }
        }
    }

    /// Compiles the program of `key`.
    fn compile(&self, key: &ShaderKey) -> Result<Shader, GpuError> {
        let name = key.program().name;
        let source = key.program().sources.glsl.ok_or_else(|| GpuError::Unsupported(format!("{name} has no GLSL")))?;
        let mut defines = String::new();
        for (name, value) in key.define_values() {
            let _ = writeln!(defines, "#define {name} {value}");
        }

        let mut bindings: [Vec<(u32, Binding)>; DescriptorSetType::COUNT] = Default::default();
        let mut reads: Vec<ShaderBinding> = Vec::new();
        let mut modules = Vec::with_capacity(2);
        let destroy = |modules: &[vk::ShaderModule]| {
            // SAFETY: no pipeline is made from them yet.
            unsafe {
                for &module in modules {
                    self.vk().destroy_shader_module(module, None);
                }
            }
        };
        for stage in [Stage::Vertex, Stage::Fragment] {
            let result = mln_glsl::compose(source, key.program(), stage, &defines)
                .and_then(|composed| shaders::compile_program(stage, &composed))
                .map_err(|error| GpuError::Invalid(format!("{name}: {error}")))
                .and_then(|compiled| {
                    for &ResourceUse { set, binding, size } in &compiled.resources {
                        let (type_, resource) = binding_of(key.program(), set, binding)?;
                        let set_bindings = &mut bindings[type_ as usize];
                        if !set_bindings.contains(&(binding, resource)) {
                            set_bindings.push((binding, resource));
                        }
                        read(&mut reads, resource, size);
                    }
                    let create_info = vk::ShaderModuleCreateInfo::default().code(&compiled.spirv);
                    // SAFETY: the code is the SPIR-V module naga wrote.
                    unsafe { self.vk().create_shader_module(&create_info, None) }.map_err(vk_error(name))
                });
            match result {
                Ok(module) => modules.push(module),
                Err(error) => {
                    destroy(&modules);
                    return Err(error);
                }
            }
        }
        for set_bindings in &mut bindings {
            set_bindings.sort_unstable_by_key(|&(binding, _)| binding);
        }
        self.device.set_debug_name(modules[0], &format!("{name}.vert"));
        self.device.set_debug_name(modules[1], &format!("{name}.frag"));
        Ok(Shader { program: key.program(), vertex: modules[0], fragment: modules[1], bindings, reads })
    }

    /// The render pass of `key`, made on first use.
    fn render_pass(&mut self, key: RenderPassKey) -> Result<vk::RenderPass, GpuError> {
        if let Some(&render_pass) = self.render_passes.get(&key) {
            return Ok(render_pass);
        }
        let load_op = |load| if load { vk::AttachmentLoadOp::LOAD } else { vk::AttachmentLoadOp::CLEAR };
        let mut attachments = Vec::with_capacity(2);
        let mut color_ref = Vec::with_capacity(1);
        let mut depth_ref = None;
        if let Some(color) = key.color {
            color_ref.push(
                vk::AttachmentReference::default()
                    .attachment(attachments.len() as u32)
                    .layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL),
            );
            attachments.push(
                vk::AttachmentDescription::default()
                    .format(color.format)
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .load_op(load_op(color.load))
                    .store_op(vk::AttachmentStoreOp::STORE)
                    .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
                    .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
                    .initial_layout(if color.load { color.layout } else { vk::ImageLayout::UNDEFINED })
                    .final_layout(color.layout),
            );
        }
        if let Some(depth) = key.depth_stencil {
            depth_ref = Some(
                vk::AttachmentReference::default()
                    .attachment(attachments.len() as u32)
                    .layout(vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL),
            );
            let loads = depth.load || depth.stencil_load;
            attachments.push(
                vk::AttachmentDescription::default()
                    .format(depth.format)
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .load_op(load_op(depth.load))
                    .store_op(vk::AttachmentStoreOp::STORE)
                    .stencil_load_op(load_op(depth.stencil_load))
                    .stencil_store_op(vk::AttachmentStoreOp::STORE)
                    .initial_layout(if loads { depth.layout } else { vk::ImageLayout::UNDEFINED })
                    .final_layout(depth.layout),
            );
        }
        let mut subpass = vk::SubpassDescription::default()
            .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
            .color_attachments(&color_ref);
        if let Some(depth_ref) = &depth_ref {
            subpass = subpass.depth_stencil_attachment(depth_ref);
        }
        // Each pass waits for what the commands before it wrote, and the
        // commands after it for what it wrote, as a pass may sample or load
        // what an earlier one drew, or draw over what an earlier one
        // sampled. Render passes are compatible, so that a pipeline fits each
        // of a format's, only where their dependencies are the same.
        let attachment_stages = vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
            | vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS
            | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS;
        let attachment_writes =
            vk::AccessFlags::COLOR_ATTACHMENT_WRITE | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE;
        let attachment_access =
            attachment_writes | vk::AccessFlags::COLOR_ATTACHMENT_READ | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_READ;
        let shader_stages = vk::PipelineStageFlags::VERTEX_SHADER | vk::PipelineStageFlags::FRAGMENT_SHADER;
        let dependencies = [
            vk::SubpassDependency::default()
                .src_subpass(vk::SUBPASS_EXTERNAL)
                .dst_subpass(0)
                .src_stage_mask(attachment_stages | shader_stages | vk::PipelineStageFlags::TRANSFER)
                .dst_stage_mask(attachment_stages | shader_stages)
                .src_access_mask(attachment_writes | vk::AccessFlags::TRANSFER_WRITE)
                .dst_access_mask(attachment_access | vk::AccessFlags::SHADER_READ),
            vk::SubpassDependency::default()
                .src_subpass(0)
                .dst_subpass(vk::SUBPASS_EXTERNAL)
                .src_stage_mask(attachment_stages)
                .dst_stage_mask(attachment_stages | shader_stages | vk::PipelineStageFlags::TRANSFER)
                .src_access_mask(attachment_writes)
                .dst_access_mask(attachment_access | vk::AccessFlags::SHADER_READ | vk::AccessFlags::TRANSFER_READ),
        ];
        let subpasses = [subpass];
        let create_info = vk::RenderPassCreateInfo::default()
            .attachments(&attachments)
            .subpasses(&subpasses)
            .dependencies(&dependencies);
        // SAFETY: the create info points at live state.
        let render_pass =
            unsafe { self.vk().create_render_pass(&create_info, None) }.map_err(vk_error("creating a render pass"))?;
        self.render_passes.insert(key, render_pass);
        Ok(render_pass)
    }

    /// A render pass that pipelines drawing into `targets` are made for:
    /// any pass with attachments of these formats can use them.
    fn compatible_render_pass(&mut self, targets: TargetFormats) -> Result<vk::RenderPass, GpuError> {
        let color = targets.color.map(|format| AttachmentKey {
            format: self.vk_format(format),
            layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            load: false,
            stencil_load: false,
        });
        let depth_stencil = targets.depth_stencil.map(|format| AttachmentKey {
            format: self.vk_format(format),
            layout: vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
            load: false,
            stencil_load: false,
        });
        self.render_pass(RenderPassKey { color, depth_stencil })
    }

    fn create_vk_pipeline(&mut self, desc: &PipelineDesc<'_>) -> Result<vk::Pipeline, GpuError> {
        let shader = self.shaders.get(desc.shader).ok_or(GpuError::UnknownId("shader"))?;
        let state = &desc.state;
        let mut input_bindings = Vec::with_capacity(desc.vertex_buffers.len());
        let mut input_attributes = Vec::new();
        for (slot, layout) in desc.vertex_buffers.iter().enumerate() {
            input_bindings.push(
                vk::VertexInputBindingDescription::default().binding(slot as u32).stride(layout.stride).input_rate(
                    match layout.step {
                        VertexStep::Vertex => vk::VertexInputRate::VERTEX,
                        VertexStep::Instance => vk::VertexInputRate::INSTANCE,
                    },
                ),
            );
            for attribute in &layout.attributes {
                let format = vk_state::format(attribute.format);
                if format == vk::Format::UNDEFINED {
                    return Err(GpuError::Unsupported(format!("vertex attribute format {:?}", attribute.format)));
                }
                input_attributes.push(
                    vk::VertexInputAttributeDescription::default()
                        .location(shader.location(layout.step, attribute.location)?)
                        .binding(slot as u32)
                        .format(format)
                        .offset(attribute.offset),
                );
            }
        }
        let vertex_input_state = vk::PipelineVertexInputStateCreateInfo::default()
            .vertex_binding_descriptions(&input_bindings)
            .vertex_attribute_descriptions(&input_attributes);
        // Vulkan has no line loops; a strip would leave the loop open.
        if state.primitive == DrawModeType::LineLoop {
            return Err(GpuError::Unsupported(format!("{:?} primitives", state.primitive)));
        }
        let input_assembly_state =
            vk::PipelineInputAssemblyStateCreateInfo::default().topology(vk_state::primitive_topology(state.primitive));
        let viewport_state = vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1);

        let raster_state = vk::PipelineRasterizationStateCreateInfo::default()
            .cull_mode(if state.cull.enabled { vk_state::cull_mode(state.cull.side) } else { vk::CullModeFlags::NONE })
            .front_face(vk_state::front_face(state.cull.winding))
            .polygon_mode(vk::PolygonMode::FILL)
            .line_width(1.0);
        let multisample_state =
            vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(vk::SampleCountFlags::TYPE_1);

        let has_depth_stencil = desc.targets.depth_stencil.is_some();
        let stencil = &state.stencil;
        let stencil_op = vk::StencilOpState::default()
            .compare_op(vk_state::stencil_compare_op(stencil.test.func()))
            .compare_mask(stencil.test.masked().unwrap_or(0xFF))
            .write_mask(stencil.write_mask)
            .pass_op(vk_state::stencil_op(stencil.pass))
            .fail_op(vk_state::stencil_op(stencil.fail))
            .depth_fail_op(vk_state::stencil_op(stencil.depth_fail));
        let depth = &state.depth;
        // Vulkan writes depth only where it tests it.
        let depth_test = has_depth_stencil && (depth.write || depth.compare != DepthFunctionType::Always);
        let depth_stencil_state = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(depth_test)
            .depth_write_enable(has_depth_stencil && depth.write)
            .depth_compare_op(vk_state::depth_compare_op(depth.compare))
            .stencil_test_enable(has_depth_stencil && !stencil.is_disabled())
            .front(stencil_op)
            .back(stencil_op)
            .min_depth_bounds(0.0)
            .max_depth_bounds(1.0);

        let blend = state.blend;
        let mask = state.color_mask;
        let mut color_mask = vk::ColorComponentFlags::empty();
        for (enabled, bit) in [
            (mask.r, vk::ColorComponentFlags::R),
            (mask.g, vk::ColorComponentFlags::G),
            (mask.b, vk::ColorComponentFlags::B),
            (mask.a, vk::ColorComponentFlags::A),
        ] {
            if enabled {
                color_mask |= bit;
            }
        }
        let blend_op = vk_state::blend_op(blend.equation());
        let src_factor = vk_state::blend_factor(blend.src_factor());
        let dst_factor = vk_state::blend_factor(blend.dst_factor());
        let color_blend_attachments = [vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(!matches!(blend, BlendFunction::Replace))
            .color_blend_op(blend_op)
            .src_color_blend_factor(src_factor)
            .dst_color_blend_factor(dst_factor)
            .alpha_blend_op(blend_op)
            .src_alpha_blend_factor(src_factor)
            .dst_alpha_blend_factor(dst_factor)
            .color_write_mask(color_mask)];
        // A pipeline without a color target blends into no attachment.
        let color_blend_attachments = if desc.targets.color.is_some() { &color_blend_attachments[..] } else { &[] };
        let color_blend_state = vk::PipelineColorBlendStateCreateInfo::default().attachments(color_blend_attachments);

        // The state that commands set is dynamic in every pipeline, so
        // binding one keeps what was set.
        let mut dynamic_states = vec![
            vk::DynamicState::VIEWPORT,
            vk::DynamicState::SCISSOR,
            vk::DynamicState::STENCIL_REFERENCE,
            vk::DynamicState::BLEND_CONSTANTS,
        ];
        if self.line_widths.is_some() {
            dynamic_states.push(vk::DynamicState::LINE_WIDTH);
        }
        let dynamic_state = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);

        let (name, vertex, fragment) = (shader.program.name, shader.vertex, shader.fragment);
        let shader_stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(vertex)
                .name(c"main"),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(fragment)
                .name(c"main"),
        ];
        let render_pass = self.compatible_render_pass(desc.targets)?;
        let create_info = vk::GraphicsPipelineCreateInfo::default()
            .stages(&shader_stages)
            .vertex_input_state(&vertex_input_state)
            .input_assembly_state(&input_assembly_state)
            .viewport_state(&viewport_state)
            .rasterization_state(&raster_state)
            .multisample_state(&multisample_state)
            .depth_stencil_state(&depth_stencil_state)
            .color_blend_state(&color_blend_state)
            .dynamic_state(&dynamic_state)
            .layout(self.pipeline_layout)
            .render_pass(render_pass);
        // SAFETY: the create info points at live state, and the modules,
        // the layout and the render pass are this backend's.
        let pipeline = unsafe { self.vk().create_graphics_pipelines(self.pipeline_cache, &[create_info], None) }
            .map_err(|(_, error)| GpuError::Invalid(format!("{name} pipeline: {error}")))?[0];
        self.device.set_debug_name(pipeline, &format!("{name}_pipeline"));
        Ok(pipeline)
    }

    /// Takes a share of the descriptor set of `key`, which live bindings
    /// share, made on first use. [`release_sets`](Self::release_sets) gives
    /// it back.
    fn descriptor_set(&mut self, key: &SetKey) -> Result<(), GpuError> {
        if let Some(set) = self.descriptor_sets.get_mut(key) {
            set.users += 1;
            return Ok(());
        }
        let type_ = key.set;
        let resource = |binding: u32| key.resources.iter().find(|(b, _)| *b == binding).map(|&(_, resource)| resource);

        let mut buffer_infos = Vec::new();
        // The bytes between the windows of each buffer, 0 for one without.
        let mut strides = Vec::new();
        let mut image_infos = Vec::new();
        // The descriptors in binding order: (binding, type, index into the
        // infos).
        let mut descriptors = Vec::new();
        if type_ == DescriptorSetType::DrawableImage {
            for index in 0..IMAGE_TEXTURE_COUNT {
                for (binding, descriptor_type) in [
                    (image_texture_binding(index), vk::DescriptorType::SAMPLED_IMAGE),
                    (image_sampler_binding(index), vk::DescriptorType::SAMPLER),
                ] {
                    let info = match resource(binding) {
                        Some(Resource::Texture(id)) => {
                            let texture = self.textures.get(id).ok_or(GpuError::UnknownId("texture"))?;
                            vk::DescriptorImageInfo::default()
                                .image_view(texture.image.image_view())
                                .image_layout(texture.layout)
                        }
                        Some(Resource::Sampler(id)) => {
                            let sampler = *self.samplers.get(id).ok_or(GpuError::UnknownId("sampler"))?;
                            vk::DescriptorImageInfo::default().sampler(sampler)
                        }
                        _ if descriptor_type == vk::DescriptorType::SAMPLER => {
                            vk::DescriptorImageInfo::default().sampler(self.placeholder_sampler)
                        }
                        _ => vk::DescriptorImageInfo::default()
                            .image_view(self.placeholder_image.image_view())
                            .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL),
                    };
                    descriptors.push((binding, descriptor_type, image_infos.len()));
                    image_infos.push(info);
                }
            }
        } else {
            let shape = buffer_shape(type_, self.caps.binds_vertex_buffers);
            for binding in 0..shape.len() as u32 {
                let storage = shape.is_storage(binding as usize);
                let info = if let Some(Resource::Buffer(id, offset, size)) = resource(binding) {
                    let buffer = self.buffers.get(id).ok_or(GpuError::UnknownId("buffer"))?;
                    let expected = match binding as usize {
                        binding if binding < shape.storage => BufferUsage::Storage,
                        binding if binding < shape.storage + shape.uniform => BufferUsage::Uniform,
                        _ => BufferUsage::Vertex,
                    };
                    if buffer.usage != expected {
                        return Err(GpuError::Invalid(format!(
                            "a {:?} buffer bound where the shader reads a {expected:?} buffer",
                            buffer.usage
                        )));
                    }
                    strides.push(buffer.windows.as_ref().map_or(0, |windows| windows.stride));
                    vk::DescriptorBufferInfo::default().buffer(buffer.allocation.buffer()).offset(offset).range(size)
                } else {
                    strides.push(0);
                    vk::DescriptorBufferInfo::default()
                        .buffer(self.placeholder_buffer.buffer())
                        .offset(0)
                        .range(vk::WHOLE_SIZE)
                };
                let descriptor_type =
                    if storage { vk::DescriptorType::STORAGE_BUFFER } else { vk::DescriptorType::UNIFORM_BUFFER };
                descriptors.push((binding, descriptor_type, buffer_infos.len()));
                buffer_infos.push(info);
            }
        }

        let device = self.device.shared.device();
        let windows = if strides.iter().any(|&stride| stride > 0) { self.window_count } else { 1 };
        let mut sets = Vec::with_capacity(windows);
        for window in 0..windows {
            let Some((set, pool)) =
                self.descriptor_pools[type_ as usize].allocate(device, self.set_layouts[type_ as usize])
            else {
                for &(set, pool) in &sets {
                    self.descriptor_pools[type_ as usize].give_back(pool, set);
                }
                return Err(GpuError::Invalid("Vulkan couldn't allocate a descriptor set".to_owned()));
            };
            let window_infos: Vec<vk::DescriptorBufferInfo> = buffer_infos
                .iter()
                .zip(&strides)
                .map(|(&info, &stride)| info.offset(info.offset + window as u64 * stride))
                .collect();
            let writes: Vec<vk::WriteDescriptorSet<'_>> = descriptors
                .iter()
                .map(|&(binding, descriptor_type, index)| {
                    let write = vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .dst_binding(binding)
                        .descriptor_type(descriptor_type);
                    if type_ == DescriptorSetType::DrawableImage {
                        write.image_info(std::slice::from_ref(&image_infos[index]))
                    } else {
                        write.buffer_info(std::slice::from_ref(&window_infos[index]))
                    }
                })
                .collect();
            // SAFETY: the set is new, and the writes name live resources of
            // the descriptor types of its layout.
            unsafe { device.update_descriptor_sets(&writes, &[]) };
            sets.push((set, pool));
        }
        self.descriptor_sets.insert(key.clone(), DescriptorSet { sets, users: 1 });
        Ok(())
    }

    /// Gives back the shares of the descriptor sets of `keys`: a set that
    /// no live bindings share goes back to its pool once the submits that
    /// may use it have finished.
    fn release_sets(&mut self, keys: impl IntoIterator<Item = SetKey>) {
        for key in keys {
            let type_ = key.set;
            let Entry::Occupied(mut set) = self.descriptor_sets.entry(key) else { continue };
            set.get_mut().users -= 1;
            if set.get().users > 0 {
                continue;
            }
            for (handle, pool) in set.remove().sets {
                self.discard(Garbage::DescriptorSet(type_, pool, handle));
            }
        }
    }

    /// The framebuffer of `render_pass` over the attachments, made on first
    /// use.
    fn framebuffer(
        &mut self,
        render_pass: vk::RenderPass,
        color: Option<TextureId>,
        depth_stencil: Option<TextureId>,
        size: Size,
    ) -> Result<vk::Framebuffer, GpuError> {
        let key = FramebufferKey { render_pass, color, depth_stencil };
        if let Some(&framebuffer) = self.framebuffers.get(&key) {
            return Ok(framebuffer);
        }
        let views: Vec<vk::ImageView> = [color, depth_stencil]
            .into_iter()
            .flatten()
            .map(|id| self.textures.get(id).map(|texture| texture.image.level_view()))
            .collect::<Option<_>>()
            .ok_or(GpuError::UnknownId("texture"))?;
        let create_info = vk::FramebufferCreateInfo::default()
            .render_pass(render_pass)
            .attachments(&views)
            .width(size.width)
            .height(size.height)
            .layers(1);
        // SAFETY: the views are of live images of the pass's formats and of
        // at least `size`.
        let framebuffer =
            unsafe { self.vk().create_framebuffer(&create_info, None) }.map_err(vk_error("creating a framebuffer"))?;
        self.framebuffers.insert(key, framebuffer);
        Ok(framebuffer)
    }

    /// Begins the render pass of `pass`, which the shared validation
    /// passed, in `command_buffer`, and returns it and its attachments'
    /// extent.
    fn begin_render_pass(
        &mut self,
        command_buffer: vk::CommandBuffer,
        pass: &PassDesc<'_>,
    ) -> Result<(vk::RenderPass, vk::Extent2D), GpuError> {
        let lookup = |id| self.textures.get(id).ok_or(GpuError::UnknownId("texture"));
        let mut size = None;
        let mut key = RenderPassKey { color: None, depth_stencil: None };
        let mut clear_values = Vec::with_capacity(2);
        if let Some(attachment) = pass.color {
            let texture = lookup(attachment.texture)?;
            size = Some(texture.size);
            key.color = Some(AttachmentKey {
                format: texture.vk_format,
                layout: texture.layout,
                load: attachment.load == LoadOp::Load,
                stencil_load: false,
            });
            clear_values.push(match attachment.load {
                LoadOp::Clear(color) => clear_color(color),
                LoadOp::Load => vk::ClearValue::default(),
            });
        }
        if let Some(attachment) = pass.depth_stencil {
            let texture = lookup(attachment.texture)?;
            size = Some(texture.size);
            key.depth_stencil = Some(AttachmentKey {
                format: texture.vk_format,
                layout: texture.layout,
                load: attachment.depth == LoadOp::Load,
                stencil_load: texture.format.has_stencil() && attachment.stencil == LoadOp::Load,
            });
            let depth = match attachment.depth {
                LoadOp::Clear(depth) => depth,
                LoadOp::Load => 0.0,
            };
            let stencil = match attachment.stencil {
                LoadOp::Clear(stencil) => stencil,
                LoadOp::Load => 0,
            };
            clear_values.push(vk::ClearValue { depth_stencil: vk::ClearDepthStencilValue { depth, stencil } });
        }
        let size = size.ok_or_else(|| GpuError::Invalid(format!("{}: a pass without attachments", pass.label)))?;
        let render_pass = self.render_pass(key)?;
        let framebuffer = self.framebuffer(
            render_pass,
            pass.color.map(|attachment| attachment.texture),
            pass.depth_stencil.map(|attachment| attachment.texture),
            size,
        )?;

        let extent = vk::Extent2D { width: size.width, height: size.height };
        let full = vk::Rect2D { offset: vk::Offset2D::default(), extent };
        let begin_info = vk::RenderPassBeginInfo::default()
            .render_pass(render_pass)
            .framebuffer(framebuffer)
            .render_area(full)
            .clear_values(&clear_values);
        let device = self.device.shared.device();
        self.device.begin_debug_label(command_buffer, pass.label, [0.0, 0.0, 0.0, 0.0]);
        // SAFETY: the command buffer is recording outside a render pass, and
        // the framebuffer is of the render pass.
        unsafe { device.cmd_begin_render_pass(command_buffer, &begin_info, vk::SubpassContents::INLINE) };
        Ok((render_pass, extent))
    }

    /// The format a texture of `format` has, `None` for a format no
    /// texture has.
    pub(crate) fn texture_format(&self, format: vk::Format) -> Option<TextureFormat> {
        const FORMATS: [TextureFormat; 14] = [
            TextureFormat::R8Unorm,
            TextureFormat::A8Unorm,
            TextureFormat::R16Float,
            TextureFormat::R32Float,
            TextureFormat::Rgba8Unorm,
            TextureFormat::Rgba8UnormSrgb,
            TextureFormat::Bgra8Unorm,
            TextureFormat::Bgra8UnormSrgb,
            TextureFormat::Rgb10a2Unorm,
            TextureFormat::Rgba16Float,
            TextureFormat::Rgba32Float,
            TextureFormat::Depth32Float,
            TextureFormat::Depth24PlusStencil8,
            TextureFormat::Depth32FloatStencil8,
        ];
        FORMATS.into_iter().find(|&candidate| self.vk_format(candidate) == format)
    }

    /// A command buffer, recording, for a target to record native commands
    /// into, such as an overlay's: [`submit_recording`](Self::submit_recording)
    /// submits it after the work recorded before then, and
    /// [`abandon_recording`](Self::abandon_recording) drops it.
    pub(crate) fn begin_recording(&mut self) -> Result<vk::CommandBuffer, GpuError> {
        self.begin_command_buffer()
    }

    /// Flushes the work recorded so far, then `command_buffer`, of
    /// [`begin_recording`](Self::begin_recording). Fails while a pass is
    /// open.
    pub(crate) fn submit_recording(&mut self, command_buffer: vk::CommandBuffer) -> Result<(), GpuError> {
        if self.pass.is_some() {
            self.abandon_recording(command_buffer);
            return Err(open_pass("a flush"));
        }
        self.collect_garbage();
        self.submit_batch(Some(command_buffer))
    }

    /// Drops `command_buffer`, recording, unsubmitted.
    pub(crate) fn abandon_recording(&mut self, command_buffer: vk::CommandBuffer) {
        // SAFETY: the command buffer is recording, not pending.
        let _ = unsafe { self.vk().reset_command_buffer(command_buffer, vk::CommandBufferResetFlags::empty()) };
        self.free_command_buffers.push(command_buffer);
    }

    /// The render pass that draws over `texture`, a color render target,
    /// keeping what it holds, and its framebuffer and extent: for native
    /// commands, such as an overlay's, recorded into a command buffer of
    /// [`begin_recording`](Self::begin_recording). The pass leaves the
    /// texture in the layout it found it in.
    pub(crate) fn load_pass(
        &mut self,
        texture: TextureId,
    ) -> Result<(vk::RenderPass, vk::Framebuffer, vk::Extent2D), GpuError> {
        let entry = self.textures.get(texture).ok_or(GpuError::UnknownId("texture"))?;
        let size = entry.size;
        let color = AttachmentKey { format: entry.vk_format, layout: entry.layout, load: true, stencil_load: false };
        let render_pass = self.render_pass(RenderPassKey { color: Some(color), depth_stencil: None })?;
        let framebuffer = self.framebuffer(render_pass, Some(texture), None, size)?;
        Ok((render_pass, framebuffer, vk::Extent2D { width: size.width, height: size.height }))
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

    /// Has the commands submitted from now on wait for every command
    /// submitted to the queue before then, such as a host's reads of an
    /// image that they draw into.
    pub(crate) fn wait_for_queue(&mut self) -> Result<(), GpuError> {
        let uploads = self.uploads()?;
        // SAFETY: the command buffer is recording outside a render pass. An
        // execution dependency is enough: the earlier work only reads what
        // the later work writes.
        unsafe {
            self.vk().cmd_pipeline_barrier(
                uploads,
                vk::PipelineStageFlags::ALL_COMMANDS,
                vk::PipelineStageFlags::ALL_COMMANDS,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[],
            );
        }
        Ok(())
    }

    /// The serial of the last submit, 0 before the first.
    pub(crate) fn last_serial(&self) -> u64 {
        self.next_serial - 1
    }

    /// Submits a batch of the writes since the last flush, the passes
    /// since then, which release what they drew into to its queue family,
    /// then `recorded`, with the waits and signals of the next submit.
    fn submit_batch(&mut self, recorded: Option<vk::CommandBuffer>) -> Result<(), GpuError> {
        let mut command_buffers = Vec::with_capacity(3);
        if let Some(uploads) = self.uploads.take() {
            memory_barrier(
                self.device.shared.device(),
                uploads,
                (vk::PipelineStageFlags::TRANSFER, vk::PipelineStageFlags::ALL_COMMANDS),
                (vk::AccessFlags::TRANSFER_WRITE, vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE),
            );
            command_buffers.push(uploads);
        }
        if let Some(frame) = self.frame.take() {
            self.release(frame);
            command_buffers.push(frame);
            #[cfg(feature = "bench")]
            if let Some(timer) = &mut self.timer {
                timer.submitted(self.next_serial);
            }
        }
        command_buffers.extend(recorded);
        let fence = match self.free_fences.pop() {
            // SAFETY: the fence's submission has finished.
            Some(fence) => unsafe { self.vk().reset_fences(&[fence]) }.map(|()| fence),
            // SAFETY: the create info is valid for the device.
            None => unsafe { self.vk().create_fence(&vk::FenceCreateInfo::default(), None) },
        }
        .map_err(vk_error("making a fence"))?;
        let device = self.device.shared.device();
        // SAFETY: the command buffers are recording, and their commands
        // name live resources.
        let ended =
            command_buffers.iter().try_for_each(|&command_buffer| unsafe { device.end_command_buffer(command_buffer) });
        let wait_semaphores: Vec<vk::Semaphore> = self.waits.iter().map(|&(semaphore, ..)| semaphore).collect();
        let wait_values: Vec<u64> = self.waits.iter().map(|&(_, value, _)| value).collect();
        let wait_stages: Vec<vk::PipelineStageFlags> = self.waits.iter().map(|&(.., stages)| stages).collect();
        let signal_semaphores: Vec<vk::Semaphore> = self.signals.iter().map(|&(semaphore, _)| semaphore).collect();
        let signal_values: Vec<u64> = self.signals.iter().map(|&(_, value)| value).collect();
        let mut timeline_info = vk::TimelineSemaphoreSubmitInfo::default()
            .wait_semaphore_values(&wait_values)
            .signal_semaphore_values(&signal_values);
        let mut submit_info = vk::SubmitInfo::default()
            .command_buffers(&command_buffers)
            .wait_semaphores(&wait_semaphores)
            .wait_dst_stage_mask(&wait_stages)
            .signal_semaphores(&signal_semaphores);
        // A timeline semaphore needs its value, even zero.
        if self.timeline {
            submit_info = submit_info.push_next(&mut timeline_info);
        }
        // SAFETY: the submission names live objects of the device, and the
        // queue is held for the call.
        let submitted = ended.and_then(|()| {
            self.device.with_queue(|queue| unsafe { device.queue_submit(queue, &[submit_info], fence) })
        });
        if let Err(error) = submitted {
            self.free_fences.push(fence);
            self.free_command_buffers.extend(command_buffers);
            return Err(vk_error("submitting")(error));
        }
        self.waits.clear();
        self.signals.clear();
        self.timeline = false;
        let serial = self.next_serial;
        self.in_flight.push_back(Submission { serial, fence, command_buffers });
        self.next_serial = serial + 1;
        Ok(())
    }

    /// Blocks until the submit of `serial` has finished.
    pub(crate) fn wait_for(&mut self, serial: u64) -> Result<(), GpuError> {
        if serial <= self.finished_serial {
            return Ok(());
        }
        let fence = self
            .in_flight
            .iter()
            .find(|submission| submission.serial == serial)
            .ok_or_else(|| GpuError::Invalid(format!("submit {serial} was never made")))?
            .fence;
        // SAFETY: the fence is this backend's, and its submission was made.
        unsafe { self.vk().wait_for_fences(&[fence], true, u64::MAX) }.map_err(vk_error("waiting for a submit"))?;
        self.collect_garbage();
        Ok(())
    }

    /// Has the batch being built wait for what the attachments of `pass`
    /// wait for, and acquires those it loads back from the queue family
    /// that a flush released them to.
    fn acquire_attachments(&mut self, command_buffer: vk::CommandBuffer, pass: &PassDesc<'_>) {
        let attachments = [pass.color.map(|color| color.texture), pass.depth_stencil.map(|depth| depth.texture)];
        self.take_waits(attachments.into_iter().flatten());
        let loads = [
            pass.color.map(|attachment| (attachment.texture, attachment.load == LoadOp::Load)),
            pass.depth_stencil.map(|attachment| {
                (attachment.texture, attachment.depth == LoadOp::Load || attachment.stencil == LoadOp::Load)
            }),
        ];
        self.acquire(command_buffer, loads.into_iter().flatten());
        for id in attachments.into_iter().flatten() {
            if self.textures.get(id).is_some_and(|texture| texture.release_to.is_some()) && !self.drawn.contains(&id) {
                self.drawn.push(id);
            }
        }
    }

    /// Takes a share of each descriptor set of `shader` that binds what
    /// `entries` bind, and returns their keys.
    fn descriptor_sets(
        &mut self,
        shader: ShaderId,
        entries: &[BindGroupEntry],
    ) -> Result<[Option<SetKey>; DescriptorSetType::COUNT], GpuError> {
        let mut sets: [Option<SetKey>; DescriptorSetType::COUNT] = Default::default();
        if let Err(error) = self.take_sets(shader, entries, &mut sets) {
            self.release_sets(sets.into_iter().flatten());
            return Err(error);
        }
        Ok(sets)
    }

    /// Takes the shares of [`descriptor_sets`](Self::descriptor_sets) into
    /// `sets`, up to the first that fails.
    fn take_sets(
        &mut self,
        shader: ShaderId,
        entries: &[BindGroupEntry],
        sets: &mut [Option<SetKey>; DescriptorSetType::COUNT],
    ) -> Result<(), GpuError> {
        for type_ in DescriptorSetType::ALL {
            let shader = self.shaders.get(shader).ok_or(GpuError::UnknownId("shader"))?;
            let bindings = &shader.bindings[type_ as usize];
            if bindings.is_empty() {
                continue;
            }
            let mut resources = Vec::with_capacity(bindings.len());
            for &(binding, read) in bindings {
                let resource = entries.iter().find_map(|entry| match (*entry, read) {
                    (BindGroupEntry::Buffer { id, buffer, offset, size }, Binding::Buffer(wanted)) if id == wanted => {
                        Some(Resource::Buffer(buffer, offset, size))
                    }
                    (BindGroupEntry::Texture { slot, texture, .. }, Binding::Texture(wanted)) if slot == wanted => {
                        Some(Resource::Texture(texture))
                    }
                    (BindGroupEntry::Texture { slot, sampler, .. }, Binding::Sampler(wanted)) if slot == wanted => {
                        Some(Resource::Sampler(sampler))
                    }
                    _ => None,
                });
                let resource = resource.ok_or_else(|| {
                    GpuError::Invalid(format!("{} reads {read:?}, which no entry binds", shader.program.name))
                })?;
                resources.push((binding, resource));
            }
            let key = SetKey { set: type_, resources };
            self.descriptor_set(&key)?;
            sets[type_ as usize] = Some(key);
        }
        Ok(())
    }

    /// What the checks read of the buffers and textures.
    fn lookup(&self) -> (impl Fn(BufferId) -> Option<BufferInfo> + '_, impl Fn(TextureId) -> Option<Info> + '_) {
        let buffer =
            |id| self.buffers.get(id).map(|buffer: &Buffer| BufferInfo { usage: buffer.usage, size: buffer.size });
        let texture = |id| self.textures.get(id).map(texture_info);
        (buffer, texture)
    }
}

/// What the checks read of `texture`.
fn texture_info(texture: &Texture) -> Info {
    Info { format: Some(texture.format), size: texture.size, usage: texture.usage }
}

fn no_pass(what: &str) -> GpuError {
    GpuError::Invalid(format!("{what} outside a pass"))
}

fn open_pass(what: &str) -> GpuError {
    GpuError::Invalid(format!("{what} while a pass is open"))
}

/// A barrier that moves `texture` between queue families, in its resting
/// layout.
fn ownership_barrier(
    texture: &Texture,
    (from, to): (u32, u32),
    (src_access, dst_access): (vk::AccessFlags, vk::AccessFlags),
) -> vk::ImageMemoryBarrier<'static> {
    vk::ImageMemoryBarrier::default()
        .src_access_mask(src_access)
        .dst_access_mask(dst_access)
        .old_layout(texture.layout)
        .new_layout(texture.layout)
        .src_queue_family_index(from)
        .dst_queue_family_index(to)
        .image(texture.image.image())
        .subresource_range(levels(texture.aspect, 0, texture.mip_levels))
}

/// Records a barrier between all memory accesses of `stages`.
fn memory_barrier(
    device: &ash::Device,
    command_buffer: vk::CommandBuffer,
    (src_stage, dst_stage): (vk::PipelineStageFlags, vk::PipelineStageFlags),
    (src_access, dst_access): (vk::AccessFlags, vk::AccessFlags),
) {
    let barrier = vk::MemoryBarrier::default().src_access_mask(src_access).dst_access_mask(dst_access);
    // SAFETY: the command buffer is recording outside a render pass.
    unsafe {
        device.cmd_pipeline_barrier(
            command_buffer,
            src_stage,
            dst_stage,
            vk::DependencyFlags::empty(),
            &[barrier],
            &[],
            &[],
        );
    }
}

impl Gpu for VulkanGpu {
    fn caps(&self) -> &Caps {
        &self.caps
    }

    fn create_buffer(&mut self, desc: &BufferDesc<'_>) -> Result<BufferId, GpuError> {
        let usage = match desc.usage {
            // A shader may read a vertex buffer as a storage buffer.
            BufferUsage::Vertex if self.caps.binds_vertex_buffers => {
                vk::BufferUsageFlags::VERTEX_BUFFER | vk::BufferUsageFlags::STORAGE_BUFFER
            }
            BufferUsage::Vertex => vk::BufferUsageFlags::VERTEX_BUFFER,
            BufferUsage::Index => vk::BufferUsageFlags::INDEX_BUFFER,
            BufferUsage::Uniform => vk::BufferUsageFlags::UNIFORM_BUFFER,
            BufferUsage::Storage => vk::BufferUsageFlags::STORAGE_BUFFER,
        };
        let size = desc.size.max(4).next_multiple_of(4);
        let windowed = matches!(desc.usage, BufferUsage::Uniform | BufferUsage::Storage);
        let stride = size.next_multiple_of(u64::from(self.caps.buffer_offset_alignment));
        let allocation = if windowed {
            BufferAllocation::create(
                self.device.shared.device(),
                &mut self.allocator,
                (stride * self.window_count as u64) as usize,
                usage,
                MemoryLocation::CpuToGpu,
                desc.label,
            )
        } else {
            BufferAllocation::create(
                self.device.shared.device(),
                &mut self.allocator,
                size as usize,
                usage | vk::BufferUsageFlags::TRANSFER_DST,
                MemoryLocation::GpuOnly,
                desc.label,
            )
        }
        .ok_or_else(|| GpuError::Invalid(format!("{}: Vulkan couldn't make the buffer", desc.label)))?;
        self.device.set_debug_name(allocation.buffer(), desc.label);
        let windows = windowed.then(|| {
            // SAFETY: the mapping holds every window, which nothing reads
            // yet.
            unsafe {
                std::ptr::write_bytes(allocation.mapped_buffer(), 0, (stride * self.window_count as u64) as usize);
            };
            Windows { contents: vec![0; size as usize], stride, current: (1 << self.window_count) - 1 }
        });
        Ok(self.buffers.insert(Buffer { allocation, size, usage: desc.usage, written: 0, windows }))
    }

    fn write_buffer(&mut self, buffer: BufferId, offset: u64, data: &[u8]) -> Result<(), GpuError> {
        let entry = self.buffers.get(buffer).ok_or(GpuError::UnknownId("buffer"))?;
        validation::check_write(offset, data.len(), entry.size)?;
        let length = data.len() as u64;
        if data.is_empty() {
            return Ok(());
        }
        let (start, end) = (offset as usize, (offset + length) as usize);
        if let Some(windows) = &entry.windows {
            if windows.contents[start..end] == *data {
                return Ok(());
            }
            let window = self.open_window()?;
            let all = (1 << self.window_count) - 1;
            let Some(Buffer { allocation, windows: Some(windows), .. }) = self.buffers.get_mut(buffer) else {
                return Err(GpuError::UnknownId("buffer"));
            };
            windows.contents[start..end].copy_from_slice(data);
            // The window holds the rest of the contents already, or gets
            // all of them.
            let (start, end) =
                if windows.current & (1 << window) != 0 { (start, end) } else { (0, windows.contents.len()) };
            windows.copy(allocation, window, start, end);
            if windows.current == all {
                self.stale.push(buffer);
            }
            windows.current = 1 << window;
            return Ok(());
        }
        let target = entry.allocation.buffer();
        let uploads = self.uploads()?;
        // After the writes recorded before it to the buffer, which may
        // overlap it. Writes to other buffers don't.
        let entry = self.buffers.get_mut(buffer).ok_or(GpuError::UnknownId("buffer"))?;
        if entry.written == self.uploads_epoch {
            memory_barrier(
                self.device.shared.device(),
                uploads,
                (vk::PipelineStageFlags::TRANSFER, vk::PipelineStageFlags::TRANSFER),
                (vk::AccessFlags::TRANSFER_WRITE, vk::AccessFlags::TRANSFER_WRITE),
            );
            self.uploads_epoch += 1;
        }
        entry.written = self.uploads_epoch;
        if data.len() <= MAX_INLINE_WRITE {
            // SAFETY: the command buffer is recording outside a render
            // pass, and the write fits the buffer in multiples of 4.
            unsafe { self.vk().cmd_update_buffer(uploads, target, offset, data) };
            return Ok(());
        }
        let staging = BufferAllocation::create(
            self.device.shared.device(),
            &mut self.allocator,
            data.len(),
            vk::BufferUsageFlags::TRANSFER_SRC,
            MemoryLocation::CpuToGpu,
            "Gpu_Staging",
        )
        .ok_or_else(|| GpuError::Invalid("Vulkan couldn't make a staging buffer".to_owned()))?;
        // SAFETY: the mapping holds `data.len()` bytes, which nothing reads
        // until the copy runs.
        unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), staging.mapped_buffer(), data.len()) };
        let region = vk::BufferCopy { src_offset: 0, dst_offset: offset, size: length };
        // SAFETY: the command buffer is recording outside a render pass,
        // and the copy fits both buffers.
        unsafe { self.vk().cmd_copy_buffer(uploads, staging.buffer(), target, &[region]) };
        self.discard(Garbage::Buffer(staging));
        Ok(())
    }

    fn create_texture(&mut self, desc: &TextureDesc<'_>) -> Result<TextureId, GpuError> {
        let mip_levels = validation::check_mips(desc)?;
        let format = desc.format;
        let vk_format = self.vk_format(format);
        let aspect = aspect(format);
        let usage = desc.usage;
        if usage.sampled && format.has_stencil() {
            return Err(GpuError::Unsupported(format!("sampling a {format:?} texture")));
        }
        let mut vk_usage = vk::ImageUsageFlags::empty();
        let mut features = vk::FormatFeatureFlags::empty();
        if usage.sampled {
            vk_usage |= vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST;
            features |= vk::FormatFeatureFlags::SAMPLED_IMAGE;
        }
        if usage.render_target {
            if has_depth(format) {
                vk_usage |= vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT;
                features |= vk::FormatFeatureFlags::DEPTH_STENCIL_ATTACHMENT;
            } else {
                vk_usage |= vk::ImageUsageFlags::COLOR_ATTACHMENT;
                features |= vk::FormatFeatureFlags::COLOR_ATTACHMENT;
            }
        }
        if usage.copy_src {
            vk_usage |= vk::ImageUsageFlags::TRANSFER_SRC;
        }
        if desc.mipmapped {
            // Each level is blitted from the one before.
            vk_usage |= vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::TRANSFER_DST;
            features |= vk::FormatFeatureFlags::BLIT_SRC
                | vk::FormatFeatureFlags::BLIT_DST
                | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR;
        }
        if vk_usage.is_empty() {
            return Err(GpuError::Invalid(format!("{}: a texture without a usage", desc.label)));
        }
        // SAFETY: a plain query of the GPU.
        let properties = unsafe {
            let shared = &self.device.shared;
            shared.instance().get_physical_device_format_properties(shared.physical_device(), vk_format)
        };
        if !properties.optimal_tiling_features.contains(features) {
            return Err(GpuError::Unsupported(format!("{format:?} textures for {usage:?}, {mip_levels} levels")));
        }
        let max = self.caps.max_texture_size;
        let size = desc.size;
        if size.width == 0 || size.height == 0 || size.width > max || size.height > max {
            return Err(GpuError::Invalid(format!("{}: a texture of {}x{}", desc.label, size.width, size.height)));
        }

        let image_info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(vk_format)
            .extent(vk::Extent3D { width: size.width, height: size.height, depth: 1 })
            .mip_levels(mip_levels)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(vk_usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED);
        let mut image = ImageAllocation::create(
            self.device.shared.device(),
            &mut self.allocator,
            &image_info,
            MemoryLocation::GpuOnly,
            desc.label,
        )
        .ok_or_else(|| GpuError::Invalid(format!("{}: Vulkan couldn't make the texture", desc.label)))?;
        // Alpha-only formats aren't core Vulkan: an `A8Unorm` texture is a
        // red one whose view reads red as alpha.
        let components = if format == TextureFormat::A8Unorm {
            vk::ComponentMapping {
                r: vk::ComponentSwizzle::ZERO,
                g: vk::ComponentSwizzle::ZERO,
                b: vk::ComponentSwizzle::ZERO,
                a: vk::ComponentSwizzle::R,
            }
        } else {
            vk::ComponentMapping::default()
        };
        if !image.create_view(self.vk(), vk_format, components, aspect, mip_levels) {
            image.destroy(self.device.shared.device(), &mut self.allocator);
            return Err(GpuError::Invalid(format!("{}: Vulkan couldn't make the texture's view", desc.label)));
        }
        self.device.set_debug_name(image.image(), desc.label);

        let layout = resting_layout(format, usage);
        let uploads = match self.uploads() {
            Ok(uploads) => uploads,
            Err(error) => {
                image.destroy(self.device.shared.device(), &mut self.allocator);
                return Err(error);
            }
        };
        transition_image(
            self.device.shared.device(),
            uploads,
            image.image(),
            levels(aspect, 0, mip_levels),
            (vk::ImageLayout::UNDEFINED, layout),
            (vk::AccessFlags::empty(), vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE),
            (vk::PipelineStageFlags::TOP_OF_PIPE, vk::PipelineStageFlags::ALL_COMMANDS),
        );
        Ok(self.textures.insert(Texture {
            image: Image::Owned(image),
            format,
            vk_format,
            size,
            usage,
            aspect,
            mipmapped: desc.mipmapped,
            mip_levels,
            layout,
            release_to: None,
            released: false,
            waits: Vec::new(),
        }))
    }

    fn write_texture(&mut self, texture: TextureId, region: TextureRegion, data: &[u8]) -> Result<(), GpuError> {
        let entry = self.textures.get(texture).ok_or(GpuError::UnknownId("texture"))?;
        if !entry.usage.sampled {
            return Err(GpuError::Invalid("a write to a texture that isn't sampled".to_owned()));
        }
        region.write_bytes_per_row(entry.size, entry.format, data)?;
        let size = region.size;
        if data.is_empty() {
            return Ok(());
        }
        let (image, layout, aspect) = (entry.image.image(), entry.layout, entry.aspect);
        let uploads = self.uploads()?;
        let staging = BufferAllocation::create(
            self.device.shared.device(),
            &mut self.allocator,
            data.len(),
            vk::BufferUsageFlags::TRANSFER_SRC,
            MemoryLocation::CpuToGpu,
            "Gpu_Staging",
        )
        .ok_or_else(|| GpuError::Invalid("Vulkan couldn't make a staging buffer".to_owned()))?;
        // SAFETY: the mapping holds `data.len()` bytes, which nothing reads
        // until the copy runs.
        unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), staging.mapped_buffer(), data.len()) };

        let device = self.device.shared.device();
        let range = levels(aspect, 0, 1);
        transition_image(
            device,
            uploads,
            image,
            range,
            (layout, vk::ImageLayout::TRANSFER_DST_OPTIMAL),
            (vk::AccessFlags::TRANSFER_WRITE, vk::AccessFlags::TRANSFER_WRITE),
            (vk::PipelineStageFlags::TRANSFER, vk::PipelineStageFlags::TRANSFER),
        );
        let copy = vk::BufferImageCopy::default()
            .image_subresource(vk::ImageSubresourceLayers {
                aspect_mask: aspect,
                mip_level: 0,
                base_array_layer: 0,
                layer_count: 1,
            })
            .image_offset(vk::Offset3D { x: region.x as i32, y: region.y as i32, z: 0 })
            .image_extent(vk::Extent3D { width: size.width, height: size.height, depth: 1 });
        // SAFETY: the image is in the transfer destination layout, and the
        // staging buffer holds the region's texels.
        unsafe {
            device.cmd_copy_buffer_to_image(
                uploads,
                staging.buffer(),
                image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &[copy],
            );
        }
        transition_image(
            device,
            uploads,
            image,
            range,
            (vk::ImageLayout::TRANSFER_DST_OPTIMAL, layout),
            (vk::AccessFlags::TRANSFER_WRITE, vk::AccessFlags::empty()),
            (vk::PipelineStageFlags::TRANSFER, vk::PipelineStageFlags::TRANSFER),
        );
        self.discard(Garbage::Buffer(staging));
        Ok(())
    }

    /// Blits each level from the one before, in the frame's commands.
    fn generate_mipmaps(&mut self, texture: TextureId) -> Result<(), GpuError> {
        if self.pass.is_some() {
            return Err(open_pass("generating mips"));
        }
        let entry = self.textures.get(texture).ok_or(GpuError::UnknownId("texture"))?;
        if !entry.mipmapped {
            return Err(GpuError::Invalid("generating the mips of a texture without them".to_owned()));
        }
        let (image, layout, size, count) = (entry.image.image(), entry.layout, entry.size, entry.mip_levels);
        if count == 1 {
            return Ok(());
        }
        let frame = self.frame()?;
        let device = self.device.shared.device();
        let color = vk::ImageAspectFlags::COLOR;
        let barrier = |range, (old, new), (src, dst)| {
            vk::ImageMemoryBarrier::default()
                .image(image)
                .old_layout(old)
                .new_layout(new)
                .src_access_mask(src)
                .dst_access_mask(dst)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .subresource_range(range)
        };
        let shader_stages = vk::PipelineStageFlags::VERTEX_SHADER | vk::PipelineStageFlags::FRAGMENT_SHADER;
        let transfer = vk::PipelineStageFlags::TRANSFER;
        let extent = |level: u32| {
            let offset = |length: u32| (length >> level).max(1) as i32;
            [vk::Offset3D::default(), vk::Offset3D { x: offset(size.width), y: offset(size.height), z: 1 }]
        };
        let layers = |mip_level| vk::ImageSubresourceLayers {
            aspect_mask: color,
            mip_level,
            base_array_layer: 0,
            layer_count: 1,
        };
        // SAFETY: the command buffer is recording outside a render pass,
        // the image is in `layout` at every level until the first barrier,
        // and each blit reads a level in the source layout that the blit
        // before wrote.
        unsafe {
            // After the passes that drew level 0 and the shaders that read
            // any level, level 0 is the first blit's source and the others
            // its destinations.
            device.cmd_pipeline_barrier(
                frame,
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT | shader_stages | transfer,
                transfer,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[
                    barrier(
                        levels(color, 0, 1),
                        (layout, vk::ImageLayout::TRANSFER_SRC_OPTIMAL),
                        (
                            vk::AccessFlags::COLOR_ATTACHMENT_WRITE | vk::AccessFlags::TRANSFER_WRITE,
                            vk::AccessFlags::TRANSFER_READ,
                        ),
                    ),
                    barrier(
                        levels(color, 1, count - 1),
                        (layout, vk::ImageLayout::TRANSFER_DST_OPTIMAL),
                        (vk::AccessFlags::empty(), vk::AccessFlags::TRANSFER_WRITE),
                    ),
                ],
            );
            for level in 1..count {
                let blit = vk::ImageBlit::default()
                    .src_subresource(layers(level - 1))
                    .src_offsets(extent(level - 1))
                    .dst_subresource(layers(level))
                    .dst_offsets(extent(level));
                device.cmd_blit_image(
                    frame,
                    image,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    image,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    &[blit],
                    vk::Filter::LINEAR,
                );
                device.cmd_pipeline_barrier(
                    frame,
                    transfer,
                    transfer,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &[barrier(
                        levels(color, level, 1),
                        (vk::ImageLayout::TRANSFER_DST_OPTIMAL, vk::ImageLayout::TRANSFER_SRC_OPTIMAL),
                        (vk::AccessFlags::TRANSFER_WRITE, vk::AccessFlags::TRANSFER_READ),
                    )],
                );
            }
            device.cmd_pipeline_barrier(
                frame,
                transfer,
                shader_stages,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[barrier(
                    levels(color, 0, count),
                    (vk::ImageLayout::TRANSFER_SRC_OPTIMAL, layout),
                    (vk::AccessFlags::TRANSFER_WRITE, vk::AccessFlags::SHADER_READ),
                )],
            );
        }
        Ok(())
    }

    fn create_sampler(&mut self, state: &SamplerState) -> Result<SamplerId, GpuError> {
        let filter = match state.filter {
            TextureFilterType::Linear => vk::Filter::LINEAR,
            TextureFilterType::Nearest => vk::Filter::NEAREST,
        };
        let address_mode = |wrap| match wrap {
            TextureWrapType::Repeat => vk::SamplerAddressMode::REPEAT,
            TextureWrapType::Clamp => vk::SamplerAddressMode::CLAMP_TO_EDGE,
        };
        let mut create_info = vk::SamplerCreateInfo::default()
            .mag_filter(filter)
            .min_filter(filter)
            .mipmap_mode(if state.mipmapped { vk::SamplerMipmapMode::LINEAR } else { vk::SamplerMipmapMode::NEAREST })
            .address_mode_u(address_mode(state.wrap_u))
            .address_mode_v(address_mode(state.wrap_v))
            .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .min_lod(0.0)
            // Without mips, level 0 only.
            .max_lod(if state.mipmapped { vk::LOD_CLAMP_NONE } else { 0.0 });
        let anisotropy = state.anisotropy();
        if anisotropy > 1 && self.device.shared.enabled_features().sampler_anisotropy == vk::TRUE {
            let max = self.device.shared.properties().limits.max_sampler_anisotropy;
            create_info = create_info.anisotropy_enable(true).max_anisotropy(max.min(f32::from(anisotropy)));
        }
        // SAFETY: the create info is valid for the device.
        let sampler = unsafe { self.vk().create_sampler(&create_info, None) }.map_err(vk_error("sampler"))?;
        Ok(self.samplers.insert(sampler))
    }

    fn create_shader(&mut self, key: &ShaderKey) -> Result<ShaderId, GpuError> {
        let shader = self.compile(key)?;
        Ok(self.shaders.insert(shader))
    }

    fn create_pipeline(&mut self, desc: &PipelineDesc<'_>) -> Result<PipelineId, GpuError> {
        let pipeline = self.create_vk_pipeline(desc)?;
        let layout = self.layout_tags.tag(desc.shader, desc.vertex_buffers);
        let tags = PipelineTags { shader: desc.shader, layout, targets: desc.targets };
        let id = self.pipelines.insert(Pipeline { pipeline, tags });
        self.dependents.pipeline(id, desc.shader);
        Ok(id)
    }

    fn create_bindings(&mut self, desc: &BindingsDesc<'_>) -> Result<BindingsId, GpuError> {
        let shader = self.shaders.get(desc.shader).ok_or(GpuError::UnknownId("shader"))?;
        let elements = {
            let (buffer, texture) = self.lookup();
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
        let sets = self.descriptor_sets(desc.shader, desc.entries)?;
        let mut handles = vec![[vk::DescriptorSet::null(); DescriptorSetType::COUNT]; self.window_count];
        for (index, key) in sets.iter().enumerate() {
            let Some(set) = key.as_ref().and_then(|key| self.descriptor_sets.get(key)) else { continue };
            for (window, handles) in handles.iter_mut().enumerate() {
                handles[index] = set.sets[window % set.sets.len()].0;
            }
        }
        let tags = BindingsTags { shader: desc.shader, elements };
        let id = self.bindings.insert(Bindings { sets, handles, tags });
        self.dependents.bindings(id, desc);
        Ok(id)
    }

    fn create_geometry(&mut self, desc: &GeometryDesc<'_>) -> Result<GeometryId, GpuError> {
        if !self.shaders.contains_key(desc.shader) {
            return Err(GpuError::UnknownId("shader"));
        }
        let ranges = {
            let (buffer, texture) = self.lookup();
            let lookup = Lookup { buffer: &buffer, texture: &texture, sampler: &|_| false };
            validation::check_geometry(desc, &lookup)?
        };
        let native =
            |id| self.buffers.get(id).map(|buffer| buffer.allocation.buffer()).ok_or(GpuError::UnknownId("buffer"));
        let buffers = desc.vertex_buffers.iter().map(|&(buffer, _)| native(buffer)).collect::<Result<_, _>>()?;
        let offsets = desc.vertex_buffers.iter().map(|&(_, offset)| offset).collect();
        let index_buffer = native(desc.index_buffer)?;
        let tags = GeometryTags { layout: self.layout_tags.tag(desc.shader, desc.layouts), ranges };
        let id = self.geometries.insert(Geometry { buffers, offsets, index_buffer, tags });
        self.dependents.geometry(id, desc);
        Ok(id)
    }

    /// Forgets `resource`, whose native objects go once the submits that
    /// may use them have finished. A shader's modules go at once: the
    /// pipelines made of them don't need them.
    fn destroy(&mut self, resource: ResourceId) -> Result<(), GpuError> {
        self.dependents.destroy(resource)?;
        match resource {
            ResourceId::Buffer(id) => {
                if let Some(buffer) = self.buffers.remove(id) {
                    self.discard(Garbage::Buffer(buffer.allocation));
                }
            }
            ResourceId::Texture(id) => {
                let Some(texture) = self.textures.remove(id) else { return Ok(()) };
                let framebuffers =
                    self.framebuffers.extract_if(|key, _| key.color == Some(id) || key.depth_stencil == Some(id));
                let framebuffers: Vec<_> = framebuffers.map(|(_, framebuffer)| framebuffer).collect();
                for framebuffer in framebuffers {
                    self.discard(Garbage::Framebuffer(framebuffer));
                }
                if let Image::Owned(image) = texture.image {
                    self.discard(Garbage::Image(image));
                }
            }
            ResourceId::Sampler(id) => {
                if let Some(sampler) = self.samplers.remove(id) {
                    self.discard(Garbage::Sampler(sampler));
                }
            }
            ResourceId::Shader(id) => {
                if let Some(shader) = self.shaders.remove(id) {
                    // SAFETY: the pipelines made of the modules don't need
                    // them, and nothing else does.
                    unsafe {
                        self.vk().destroy_shader_module(shader.vertex, None);
                        self.vk().destroy_shader_module(shader.fragment, None);
                    }
                }
            }
            ResourceId::Pipeline(id) => {
                if let Some(pipeline) = self.pipelines.remove(id) {
                    self.discard(Garbage::Pipeline(pipeline.pipeline));
                }
            }
            ResourceId::Bindings(id) => {
                if let Some(bindings) = self.bindings.remove(id) {
                    self.release_sets(bindings.sets.into_iter().flatten());
                }
            }
            ResourceId::Geometry(id) => drop(self.geometries.remove(id)),
            ResourceId::Readback(id) => {
                if let Some(Readback { staging, .. }) = self.readbacks.remove(id) {
                    self.discard(Garbage::Buffer(staging));
                }
            }
        }
        Ok(())
    }

    fn begin_pass(&mut self, desc: &PassDesc<'_>) -> Result<(), GpuError> {
        if self.pass.is_some() {
            return Err(open_pass("a pass"));
        }
        let target = {
            let (_, texture) = self.lookup();
            validation::check_pass(desc, &texture)?
        };
        self.open_window()?;
        let frame = self.frame()?;
        self.acquire_attachments(frame, desc);
        #[cfg(feature = "bench")]
        if let Some(timer) = &mut self.timer {
            timer.prepare(self.device.shared.device(), frame);
        }
        let (render_pass, extent) = self.begin_render_pass(frame, desc)?;
        #[cfg(feature = "bench")]
        if let Some(timer) = &mut self.timer {
            timer.begin(self.device.shared.device(), frame);
        }
        let format = |attachment: Option<TextureId>| {
            attachment.and_then(|id| self.textures.get(id)).map_or(vk::Format::UNDEFINED, |texture| texture.vk_format)
        };
        self.pass = Some(OpenPass {
            target,
            render_pass,
            extent,
            color_format: format(desc.color.map(|attachment| attachment.texture)),
            depth_stencil_format: format(desc.depth_stencil.map(|attachment| attachment.texture)),
            pipeline: None,
            sets: [vk::DescriptorSet::null(); DescriptorSetType::COUNT],
            global_index: None,
            geometry: None,
            dynamic: None,
        });
        Ok(())
    }

    fn draw(&mut self, draw: &Draw) -> Result<(), GpuError> {
        let open = self.pass.as_mut().ok_or_else(|| no_pass("a draw"))?;
        let pipeline = self.pipelines.get(draw.pipeline).ok_or(GpuError::UnknownId("pipeline"))?;
        let bindings = self.bindings.get(draw.bindings).ok_or(GpuError::UnknownId("bindings"))?;
        let geometry = self.geometries.get(draw.geometry).ok_or(GpuError::UnknownId("geometry"))?;
        validation::check_draw(draw, open.target.targets, &pipeline.tags, &bindings.tags, &geometry.tags)?;
        let Some(command_buffer) = self.frame else {
            return Err(no_pass("a draw"));
        };
        let device = self.device.shared.device();
        // SAFETY (each command): the command buffer is recording inside the
        // pass's render pass, which the pipeline is compatible with; what
        // the draw names is live, and its checks passed. The descriptor
        // sets have the layouts of their indices in the shared pipeline
        // layout.
        if open.pipeline != Some(draw.pipeline) {
            unsafe { device.cmd_bind_pipeline(command_buffer, vk::PipelineBindPoint::GRAPHICS, pipeline.pipeline) };
            open.pipeline = Some(draw.pipeline);
        }
        let handles = &bindings.handles[self.window.1];
        for type_ in DescriptorSetType::ALL {
            let set = handles[type_ as usize];
            if set != vk::DescriptorSet::null() && open.sets[type_ as usize] != set {
                unsafe {
                    device.cmd_bind_descriptor_sets(
                        command_buffer,
                        vk::PipelineBindPoint::GRAPHICS,
                        self.pipeline_layout,
                        type_.set_index(),
                        &[set],
                        &[],
                    );
                }
                open.sets[type_ as usize] = set;
            }
        }
        if open.global_index != Some(draw.global_index) {
            unsafe {
                device.cmd_push_constants(
                    command_buffer,
                    self.pipeline_layout,
                    vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                    0,
                    &draw.global_index.to_ne_bytes(),
                );
            }
            open.global_index = Some(draw.global_index);
        }
        if open.geometry != Some(draw.geometry) {
            unsafe {
                if !geometry.buffers.is_empty() {
                    device.cmd_bind_vertex_buffers(command_buffer, 0, &geometry.buffers, &geometry.offsets);
                }
                device.cmd_bind_index_buffer(command_buffer, geometry.index_buffer, 0, vk::IndexType::UINT16);
            }
            open.geometry = Some(draw.geometry);
        }
        let dynamic = draw.dynamic;
        let last = open.dynamic.replace(dynamic);
        let changed = |same: fn(&DynamicState, &DynamicState) -> bool| last.is_none_or(|last| !same(&last, &dynamic));
        let extent = open.extent;
        if changed(|a, b| a.depth_range == b.depth_range) {
            let (min_depth, max_depth) = dynamic.depth_range;
            let viewport = vk::Viewport {
                x: 0.0,
                y: 0.0,
                width: extent.width as f32,
                height: extent.height as f32,
                min_depth,
                max_depth,
            };
            unsafe { device.cmd_set_viewport(command_buffer, 0, &[viewport]) };
        }
        if changed(|a, b| a.scissor == b.scissor) {
            let scissor = dynamic.scissor;
            let x = scissor.x.min(extent.width);
            let y = scissor.y.min(extent.height);
            let rect = vk::Rect2D {
                offset: vk::Offset2D { x: x as i32, y: y as i32 },
                extent: vk::Extent2D {
                    width: scissor.width.min(extent.width - x),
                    height: scissor.height.min(extent.height - y),
                },
            };
            unsafe { device.cmd_set_scissor(command_buffer, 0, &[rect]) };
        }
        if changed(|a, b| a.stencil_reference == b.stencil_reference) {
            unsafe {
                device.cmd_set_stencil_reference(
                    command_buffer,
                    vk::StencilFaceFlags::FRONT_AND_BACK,
                    dynamic.stencil_reference,
                );
            }
        }
        if changed(|a, b| a.blend_constant == b.blend_constant) {
            let color = dynamic.blend_constant;
            unsafe { device.cmd_set_blend_constants(command_buffer, &[color.r, color.g, color.b, color.a]) };
        }
        // Every pipeline has the line width dynamic, which only lines read.
        if let Some((min, max)) = self.line_widths
            && changed(|a, b| a.line_width == b.line_width)
        {
            unsafe { device.cmd_set_line_width(command_buffer, dynamic.line_width.clamp(min, max)) };
        }
        unsafe {
            device.cmd_draw_indexed(
                command_buffer,
                draw.index_count,
                draw.instance_count,
                draw.first_index,
                draw.base_vertex,
                draw.first_instance,
            );
        }
        Ok(())
    }

    /// Lends the frame's command buffer, inside the open pass's render pass
    /// or outside any.
    fn lend(&mut self, f: &mut dyn FnMut(&mut dyn Any)) -> Result<(), GpuError> {
        let device = self.device.raw();
        let command_buffer = self.frame()?;
        let Some(open) = &mut self.pass else {
            f(&mut CustomLayerEncoder { device, command_buffer });
            return Ok(());
        };
        f(&mut CustomLayerPass {
            device,
            command_buffer,
            render_pass: open.render_pass,
            subpass: 0,
            samples: vk::SampleCountFlags::TYPE_1,
            color_format: open.color_format,
            depth_stencil_format: open.depth_stencil_format,
            extent: open.extent,
        });
        open.forget_state();
        Ok(())
    }

    fn end_pass(&mut self) -> Result<(), GpuError> {
        self.pass.take().ok_or_else(|| no_pass("the end of a pass"))?;
        if let Some(command_buffer) = self.frame {
            // SAFETY: the command buffer is recording inside a render pass.
            unsafe { self.vk().cmd_end_render_pass(command_buffer) };
            self.device.end_debug_label(command_buffer);
            #[cfg(feature = "bench")]
            if let Some(timer) = &mut self.timer {
                timer.end(self.device.shared.device(), command_buffer);
            }
        }
        Ok(())
    }

    fn flush(&mut self, wait: bool) -> Result<(), GpuError> {
        if self.pass.is_some() {
            return Err(open_pass("a flush"));
        }
        self.collect_garbage();
        self.submit_batch(None)?;
        if wait {
            return self.wait_for(self.last_serial());
        }
        Ok(())
    }

    /// Copies into a host-visible buffer after the passes so far, and
    /// flushes.
    fn read_texture(&mut self, texture: TextureId, region: TextureRegion) -> Result<ReadbackId, GpuError> {
        if self.pass.is_some() {
            return Err(open_pass("a readback"));
        }
        let readback = validation::check_readback(self.textures.get(texture).map(texture_info), region)?;
        let frame = self.frame()?;
        self.acquire(frame, [(texture, true)]);
        self.take_waits([texture]);
        let entry = self.textures.get(texture).ok_or(GpuError::UnknownId("texture"))?;
        let (image, layout) = (entry.image.image(), entry.layout);
        let staging = BufferAllocation::create(
            self.device.shared.device(),
            &mut self.allocator,
            readback.len(),
            vk::BufferUsageFlags::TRANSFER_DST,
            MemoryLocation::GpuToCpu,
            "Gpu_Readback",
        )
        .ok_or_else(|| GpuError::Invalid("Vulkan couldn't make a readback buffer".to_owned()))?;
        let device = self.device.shared.device();
        let range = levels(vk::ImageAspectFlags::COLOR, 0, 1);
        transition_image(
            device,
            frame,
            image,
            range,
            (layout, vk::ImageLayout::TRANSFER_SRC_OPTIMAL),
            (vk::AccessFlags::TRANSFER_WRITE, vk::AccessFlags::TRANSFER_READ),
            (vk::PipelineStageFlags::TRANSFER, vk::PipelineStageFlags::TRANSFER),
        );
        let copy = vk::BufferImageCopy::default()
            .image_subresource(vk::ImageSubresourceLayers {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                mip_level: 0,
                base_array_layer: 0,
                layer_count: 1,
            })
            .image_offset(vk::Offset3D { x: region.x as i32, y: region.y as i32, z: 0 })
            .image_extent(vk::Extent3D { width: region.size.width, height: region.size.height, depth: 1 });
        // SAFETY: the image is in the transfer source layout, and the
        // buffer holds the region's texels.
        unsafe {
            device.cmd_copy_image_to_buffer(
                frame,
                image,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                staging.buffer(),
                &[copy],
            );
        }
        transition_image(
            device,
            frame,
            image,
            range,
            (vk::ImageLayout::TRANSFER_SRC_OPTIMAL, layout),
            (vk::AccessFlags::empty(), vk::AccessFlags::empty()),
            (vk::PipelineStageFlags::TRANSFER, vk::PipelineStageFlags::ALL_COMMANDS),
        );
        memory_barrier(
            device,
            frame,
            (vk::PipelineStageFlags::TRANSFER, vk::PipelineStageFlags::HOST),
            (vk::AccessFlags::TRANSFER_WRITE, vk::AccessFlags::HOST_READ),
        );
        let serial = self.next_serial;
        if let Err(error) = self.flush(false) {
            self.discard(Garbage::Buffer(staging));
            return Err(error);
        }
        Ok(self.readbacks.insert(Readback { staging, len: readback.len(), serial }))
    }

    fn take_readback(&mut self, readback: ReadbackId, wait: bool) -> Result<Option<Vec<u8>>, GpuError> {
        let serial = self.readbacks.get(readback).ok_or(GpuError::UnknownId("readback"))?.serial;
        if wait {
            if let Err(error) = self.wait_for(serial) {
                if let Some(Readback { staging, .. }) = self.readbacks.remove(readback) {
                    self.discard(Garbage::Buffer(staging));
                }
                return Err(error);
            }
        } else {
            self.collect_garbage();
        }
        if serial > self.finished_serial {
            return Ok(None);
        }
        let Readback { staging, len, .. } = self.readbacks.remove(readback).ok_or(GpuError::UnknownId("readback"))?;
        // SAFETY: the copy has finished, and the mapping starts with the
        // region's `len` bytes of texels.
        let texels = unsafe { std::slice::from_raw_parts(staging.mapped_buffer(), len) }.to_vec();
        staging.destroy(self.device.shared.device(), &mut self.allocator);
        Ok(Some(texels))
    }
}

impl Drop for VulkanGpu {
    fn drop(&mut self) {
        self.device.wait_idle("dropping a VulkanGpu");
        self.collect_garbage();
        let (device, allocator) = (self.device.shared.device(), &mut self.allocator);
        for (_, buffer) in self.buffers.drain() {
            buffer.allocation.destroy(device, allocator);
        }
        for (_, texture) in self.textures.drain() {
            if let Image::Owned(image) = texture.image {
                image.destroy(device, allocator);
            }
        }
        for (_, Readback { staging, .. }) in self.readbacks.drain() {
            staging.destroy(device, allocator);
        }
        // SAFETY: taken here only, and never used after.
        unsafe {
            ManuallyDrop::take(&mut self.placeholder_buffer).destroy(device, allocator);
            ManuallyDrop::take(&mut self.placeholder_image).destroy(device, allocator);
        }
        for (_, garbage) in std::mem::take(&mut self.garbage) {
            self.destroy_now(garbage);
        }
        let device = self.device.shared.device();
        #[cfg(feature = "bench")]
        if let Some(timer) = &mut self.timer {
            timer.destroy(device);
        }
        // SAFETY: the device has finished this backend's work, so nothing
        // uses what is destroyed here; the command buffers go with their
        // pool, and the descriptor sets with theirs.
        unsafe {
            device.destroy_command_pool(self.command_pool, None);
            for fence in self.in_flight.drain(..).map(|submission| submission.fence).chain(self.free_fences.drain(..)) {
                device.destroy_fence(fence, None);
            }
            if let Ok(data) = device.get_pipeline_cache_data(self.pipeline_cache) {
                PIPELINE_CACHES
                    .lock()
                    .get_or_insert_default()
                    .insert(self.device.shared.properties().pipeline_cache_uuid, data);
            }
            device.destroy_pipeline_cache(self.pipeline_cache, None);
            for (_, pipeline) in self.pipelines.drain() {
                device.destroy_pipeline(pipeline.pipeline, None);
            }
            for (_, shader) in self.shaders.drain() {
                device.destroy_shader_module(shader.vertex, None);
                device.destroy_shader_module(shader.fragment, None);
            }
            for (_, sampler) in self.samplers.drain() {
                device.destroy_sampler(sampler, None);
            }
            device.destroy_sampler(self.placeholder_sampler, None);
            for pool in &mut self.descriptor_pools {
                for info in pool.pools.drain(..) {
                    device.destroy_descriptor_pool(info.pool, None);
                }
            }
            for (_, framebuffer) in self.framebuffers.drain() {
                device.destroy_framebuffer(framebuffer, None);
            }
            for (_, render_pass) in self.render_passes.drain() {
                device.destroy_render_pass(render_pass, None);
            }
            device.destroy_pipeline_layout(self.pipeline_layout, None);
            for layout in self.set_layouts {
                device.destroy_descriptor_set_layout(layout, None);
            }
        }
    }
}

/// What each GPU's pipeline cache held when the last `VulkanGpu` on it
/// dropped, by its pipeline cache UUID: the renderer of each map makes the
/// same pipelines.
static PIPELINE_CACHES: parking_lot::Mutex<Option<HashMap<[u8; vk::UUID_SIZE], Vec<u8>>>> =
    parking_lot::Mutex::new(None);
