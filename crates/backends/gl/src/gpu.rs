//! The [`Gpu`] interface on OpenGL.

use std::any::Any;
use std::ops::{Deref, DerefMut, Range, RangeInclusive};
use std::sync::{Arc, Once};

use glow::HasContext;
use mln_gfx::Size;
use mln_gfx::color_mode::ColorMode;
use mln_gfx::depth_mode::DepthMode;
use mln_gfx::gpu::validation::{
    self, BindingsTags, BufferInfo, GeometryTags, LayoutTags, Lookup, PipelineTags, ShaderBinding, TextureInfo,
    no_pass, open_pass,
};
use mln_gfx::gpu::{
    BindingsDesc, BindingsId, BufferDesc, BufferId, BufferUsage, Caps, ClipDepthRange, DepthState,
    DepthStencilAttachment, Draw, DynamicState, FixedState, GeometryDesc, GeometryId, Gpu, GpuError, Id, IdData,
    LoadOp, PassDesc, PassState, PipelineDesc, PipelineId, ReadbackId, ResourceId, SamplerId, ShaderId, ShaderKey,
    SlotMap, StencilClearMethod, StencilState, StoreOp, TextureDesc, TextureFormat, TextureId, TextureRegion,
    TextureUsage, VertexBufferLayout, VertexStep,
};
use mln_gfx::stencil_mode::StencilMode;
use mln_gfx::texture2d::{MAX_ACTIVE_TEXTURE_UNITS, SamplerState};
use mln_gfx::types::{DepthMaskType, TextureFilterType};
use mln_gfx::util_hash::HashMap;

use crate::bytes::Bytes;
use crate::custom_layer::{CustomLayerEncoder, CustomLayerPass, lend_context};
use crate::enums::{self, AttributeFormat};
use crate::log_target;
use crate::renderer_backend::GlContext;
use crate::shaders::declarations::{GLOBAL_INDEX, Stage, element_offset};
use crate::shaders::shader_source::{ElementArray, compose, uniform_block};
use crate::state::State;
#[cfg(not(target_family = "wasm"))]
use crate::types::FenceID;
use crate::types::{
    BufferID, FramebufferID, Gl, ProgramID, SamplerID, ShaderID, TextureID, UniformLocationID, VertexArrayID,
};

/// `GL_TEXTURE_MAX_ANISOTROPY_EXT` (`EXT_texture_filter_anisotropic`).
const TEXTURE_MAX_ANISOTROPY: u32 = 0x84FE;
/// `GL_MAX_TEXTURE_MAX_ANISOTROPY_EXT` (`EXT_texture_filter_anisotropic`).
const MAX_TEXTURE_MAX_ANISOTROPY: u32 = 0x84FF;

/// A storage buffer's bytes. OpenGL ES 3.0 has no storage buffers, so a
/// draw binds a window of the elements around the one at its global index
/// as a uniform block of an array of them ([`ElementArray`]), which the
/// shader indexes. The element size and the windows are those of the block
/// that reads the buffer, so the GL buffer is made by the first draw that
/// reads it.
struct Elements {
    /// The GL buffer, made by the first draw that reads the elements.
    object: Option<BufferID>,
    data: Vec<u8>,
    /// The bytes of `data` written since its upload, which the next one
    /// uploads: empty where none were.
    dirty: Range<usize>,
    /// The element size and the windows the GL buffer holds the elements
    /// for; `None` before the first upload.
    layout: Option<(usize, ElementArray)>,
    /// The bytes the GL buffer holds.
    capacity: usize,
}

impl Elements {
    /// Notes that `data` is to be written at `offset`: false where the bytes
    /// there are `data` already.
    fn write(&mut self, offset: usize, data: &[u8]) -> bool {
        let end = offset + data.len();
        if self.data[offset..end] == *data {
            return false;
        }
        self.data[offset..end].copy_from_slice(data);
        self.dirty =
            if self.dirty.is_empty() { offset..end } else { self.dirty.start.min(offset)..self.dirty.end.max(end) };
        true
    }

    /// The GL buffer that holds the elements, of `element_size` bytes, in
    /// `windows`, uploaded where they changed. `gl`'s context is current,
    /// `state` is its state, and `uploads` hands it the bytes. `spaced` is
    /// scratch for the elements spaced out, where the windows space them,
    /// which grows to the largest upload.
    fn upload(
        &mut self,
        (gl, state, uploads): (&Gl, &mut State, Bytes<'_>),
        spaced: &mut Vec<u8>,
        element_size: usize,
        windows: ElementArray,
    ) -> Result<BufferID, GpuError> {
        let layout = Some((element_size, windows));
        if let Some(object) = self.object
            && self.layout == layout
            && self.dirty.is_empty()
        {
            return Ok(object);
        }
        let count = self.data.len() / element_size;
        let unsupported = || GpuError::Unsupported(format!("a GL buffer of {count} elements of {element_size} bytes"));
        let size = windows.buffer_size(count).ok_or_else(unsupported)?;
        let gl_size = i32::try_from(size).map_err(|_| unsupported())?;
        let allocate = self.object.is_none() || self.capacity < size;
        // Bytes past the last whole element are no element's. New storage
        // starts undefined on OpenGL ES, and writes of the bytes `data`
        // holds already mark nothing, so new storage and a new layout take
        // every element; otherwise only the bytes written since the last
        // upload change.
        let whole = count * element_size;
        let range = if allocate || self.layout != layout {
            0..whole
        } else {
            self.dirty.start.min(whole)..self.dirty.end.min(whole)
        };
        let object = match self.object {
            Some(object) => object,
            // SAFETY: the context is current.
            None => unsafe { gl.create_buffer() }.map_err(GpuError::Invalid)?,
        };
        // The written elements, at the windows' stride.
        let (offset, bytes): (usize, &[u8]) = if windows.stride == element_size {
            (range.start, &self.data[range])
        } else {
            let first = range.start / element_size;
            let elements = &self.data[first * element_size..range.end.next_multiple_of(element_size).min(whole)];
            let len = elements.len() / element_size * windows.stride;
            if spaced.len() < len {
                spaced.resize(len, 0);
            }
            // The bytes between elements are never read.
            let spaced = &mut spaced[..len];
            for (target, source) in spaced.chunks_exact_mut(windows.stride).zip(elements.chunks_exact(element_size)) {
                target[..element_size].copy_from_slice(source);
            }
            (first * windows.stride, spaced)
        };
        // SAFETY: the buffer is alive, or new, and holds the bytes written,
        // whose offset fits the size. Where its storage is replaced, the
        // cached bindings of it are forgotten.
        unsafe {
            gl.bind_buffer(glow::UNIFORM_BUFFER, Some(object));
            if allocate {
                state.forget_uniform_buffer(object);
                gl.buffer_data_size(glow::UNIFORM_BUFFER, gl_size, glow::DYNAMIC_DRAW);
                self.capacity = size;
            }
            if !bytes.is_empty() {
                uploads.buffer_sub_data(glow::UNIFORM_BUFFER, offset as i32, bytes);
            }
        }
        self.object = Some(object);
        self.dirty = 0..0;
        self.layout = layout;
        Ok(object)
    }
}

/// The key of a storage buffer's [`Elements`] in [`GlGpu::elements`].
#[derive(Clone, Copy)]
struct ElementsId(IdData);

impl Id for ElementsId {
    const KIND: &'static str = "buffer";

    fn from_data(data: IdData) -> ElementsId {
        ElementsId(data)
    }

    fn data(self) -> IdData {
        self.0
    }
}

/// What a buffer is to GL.
#[derive(Clone, Copy)]
enum BufferObject {
    /// A GL buffer.
    Buffer(BufferID),
    /// A storage buffer's elements in [`GlGpu::elements`], which draws
    /// upload.
    Elements(ElementsId),
}

struct Buffer {
    object: BufferObject,
    usage: BufferUsage,
    size: u64,
    /// A uniform buffer's bytes that GL holds, of `uploaded`, so that a
    /// write of the bytes it holds already skips the upload.
    contents: Vec<u8>,
    /// The bytes of `contents` that were uploaded, empty for another
    /// buffer.
    uploaded: Range<usize>,
}

impl Buffer {
    /// Notes that `data` is to be written at `offset` of a uniform buffer:
    /// false where GL holds those bytes there already.
    fn write_uniform(&mut self, offset: usize, data: &[u8]) -> bool {
        let end = offset + data.len();
        let uploaded = &self.uploaded;
        if uploaded.start <= offset && end <= uploaded.end && self.contents[offset..end] == *data {
            return false;
        }
        self.contents[offset..end].copy_from_slice(data);
        // The bytes known stay one range: the write's, joined to those it
        // touches.
        self.uploaded = if uploaded.is_empty() || end < uploaded.start || uploaded.end < offset {
            offset..end
        } else {
            uploaded.start.min(offset)..uploaded.end.max(end)
        };
        true
    }
}

/// What a texture is to GL.
enum Object {
    /// A texture, which the backend deletes with its texture if it made it
    /// (`owned`).
    Texture { name: TextureID, owned: bool },
    /// A host `WebGLTexture`, imported for rendering into a framebuffer. The
    /// host owns it, so the backend never deletes it.
    #[cfg(target_family = "wasm")]
    WebTexture(web_sys::WebGlTexture),
    /// An attachment of a framebuffer made elsewhere, `None` for the
    /// default framebuffer, which passes draw into as it is.
    Framebuffer(Option<FramebufferID>),
}

impl Object {
    /// The GL texture, unless it is a framebuffer's attachment or a host WebGL
    /// texture outside `glow`'s table.
    fn name(&self) -> Option<TextureID> {
        match *self {
            Object::Texture { name, .. } => Some(name),
            #[cfg(target_family = "wasm")]
            Object::WebTexture(_) => None,
            Object::Framebuffer(_) => None,
        }
    }

    /// The GL texture that the backend made, which it deletes.
    fn owned(&self) -> Option<TextureID> {
        match *self {
            Object::Texture { name, owned: true } => Some(name),
            _ => None,
        }
    }
}

struct Texture {
    object: Object,
    size: Size,
    format: TextureFormat,
    usage: TextureUsage,
    mipmapped: bool,
}

struct Sampler {
    object: SamplerID,
    /// Non-mipmapped twin used when a mipmapped sampler is bound to a
    /// single-level texture, so drivers such as older Mesa llvmpipe do not
    /// apply anisotropic multi-tap filtering on level 0.
    unmipmapped: Option<SamplerID>,
}

/// A uniform block of a program.
pub(crate) struct Block {
    /// The block's binding point: its uniform or storage buffer id.
    pub(crate) id: usize,
    /// `GL_UNIFORM_BLOCK_DATA_SIZE`
    pub(crate) size: usize,
    /// Where the block holds a window of a storage buffer's elements, its
    /// elements; `None` where it reads a uniform buffer.
    elements: Option<BlockElements>,
}

/// The elements of a storage buffer that a uniform block holds a window of.
struct BlockElements {
    /// The size of an element.
    size: usize,
    windows: ElementArray,
    /// The uniform of the element of the window at global index 0, where
    /// the program reads it.
    offset: Option<IntUniform<i64>>,
}

/// A linked program and where it reads what the bindings and vertex
/// buffers give it.
pub(crate) struct Program {
    name: &'static str,
    object: ProgramID,
    pub(crate) blocks: Vec<Block>,
    /// The uniform of the draw's global index, where the program reads
    /// elements of storage buffers.
    global_index: Option<IntUniform<u32>>,
    /// The slots of the textures it samples. A texture's sampler reads the
    /// texture unit of its slot.
    pub(crate) textures: Vec<usize>,
    /// The GL location of each per-vertex attribute, by the program's
    /// location of it.
    pub(crate) vertex_locations: Vec<(u32, u32)>,
    /// The GL location of each per-instance attribute, likewise.
    instance_locations: Vec<(u32, u32)>,
}

/// The textures of a framebuffer made elsewhere, which
/// [`GlGpu::import_framebuffer`] takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FramebufferTextures {
    pub(crate) color: Option<TextureId>,
    pub(crate) depth_stencil: Option<TextureId>,
}

impl Program {
    /// The GL location of the attribute at the program's `location`, which
    /// steps by `step`.
    fn location(&self, step: VertexStep, location: u32) -> Option<u32> {
        let locations = match step {
            VertexStep::Vertex => &self.vertex_locations,
            VertexStep::Instance => &self.instance_locations,
        };
        locations.iter().find(|&&(attribute, _)| attribute == location).map(|&(_, gl_location)| gl_location)
    }
}

struct Pipeline {
    program: ProgramID,
    state: FixedState,
    tags: PipelineTags,
}

/// Where a draw reads a uniform block from.
enum BlockRange {
    /// `size` bytes from `offset` of a uniform buffer.
    Uniform { buffer: BufferID, offset: u64, size: u64 },
    /// The element at the draw's global index of a storage buffer's
    /// elements, from element `first`, in the window that holds it.
    Element { elements: ElementsId, first: u64 },
}

struct BlockBinding {
    /// The block's binding point.
    id: usize,
    range: BlockRange,
    /// The size of the block.
    size: usize,
}

/// A texture a draw samples, at the texture unit of its id.
struct TextureBinding {
    unit: u32,
    /// The GL texture, `None` for a framebuffer's attachment.
    texture: Option<TextureID>,
    sampler: SamplerID,
}

/// What a program's draws bind: its uniform blocks and textures.
struct Bindings {
    blocks: Vec<BlockBinding>,
    textures: Vec<TextureBinding>,
    /// Whether a block reads an element of a storage buffer, which the
    /// global index picks.
    elements: bool,
    tags: BindingsTags,
}

impl Bindings {
    /// Binds the uniform blocks of `program` for a draw at `global_index`,
    /// uploading the storage buffers' `elements` they read, and with
    /// `textures`, the textures. `gl`'s context is current, with the state
    /// `state`, `uploads` hands it the elements' bytes, and `spaced` is the
    /// scratch [`Elements::upload`] spaces them out in.
    fn bind(
        &self,
        (gl, state, uploads): (&Gl, &mut State, Bytes<'_>),
        elements: &mut SlotMap<ElementsId, Elements>,
        spaced: &mut Vec<u8>,
        program: &mut Program,
        global_index: u32,
        textures: bool,
    ) -> Result<(), GpuError> {
        state.use_program(gl, Some(program.object));
        for (block, of) in self.blocks.iter().zip(&mut program.blocks) {
            let (object, offset, size) = match block.range {
                BlockRange::Uniform { buffer, offset, size } => (buffer, offset, size),
                BlockRange::Element { elements: key, first } => {
                    let of = of.elements.as_mut().ok_or(GpuError::UnknownId("shader"))?;
                    let elements = elements.get_mut(key).ok_or(GpuError::UnknownId("buffer"))?;
                    let object = elements.upload((gl, state, uploads), spaced, of.size, of.windows)?;
                    let window = of.windows.window(first + u64::from(global_index));
                    if let Some(offset) = &mut of.offset {
                        offset.set(gl, first as i64 - window as i64);
                    }
                    let stride = of.windows.stride as u64;
                    (object, window * stride, block.size as u64)
                }
            };
            state.bind_uniform_buffer_range(gl, block.id, object, offset as i32, size as i32);
        }
        if let Some(uniform) = &mut program.global_index {
            uniform.set(gl, global_index);
        }
        if textures {
            for binding in &self.textures {
                state.bind_texture(gl, binding.unit, binding.texture);
                state.bind_sampler(gl, binding.unit, Some(binding.sampler));
            }
        }
        Ok(())
    }
}

/// An `int` uniform of a program, with the value the program has for it.
struct IntUniform<T> {
    location: UniformLocationID,
    value: Option<T>,
}

impl<T: Copy + PartialEq + TryInto<i32>> IntUniform<T> {
    fn new(location: UniformLocationID) -> IntUniform<T> {
        IntUniform { location, value: None }
    }

    /// Sets the uniform, of the program in use, to `value`, unless it is
    /// `value` already.
    fn set(&mut self, gl: &Gl, value: T) {
        if self.value == Some(value) {
            return;
        }
        self.value = Some(value);
        let value = value.try_into().unwrap_or(i32::MAX);
        // SAFETY: the location is of the program in use, of an `int`.
        unsafe { gl.uniform_1_i32(Some(&self.location), value) };
    }
}

/// A vertex attribute as `glVertexAttribPointer` takes it.
struct AttributePointer {
    location: u32,
    buffer: BufferID,
    format: AttributeFormat,
    stride: i32,
    offset: i32,
    divisor: u32,
}

/// The vertex buffers and index buffer of draws, and a vertex array for
/// each base vertex and first instance they draw from, which OpenGL ES 3.0
/// draws don't take, so the attributes start at them.
struct Geometry {
    /// The shader whose program's attribute locations the vertex arrays
    /// take.
    shader: ShaderId,
    layouts: Vec<VertexBufferLayout>,
    vertex_buffers: Vec<(BufferID, u64)>,
    index_buffer: BufferID,
    vertex_arrays: Vec<((i32, u32), VertexArrayID)>,
    tags: GeometryTags,
}

/// The open pass, and what the draws in it set so far. The context is
/// current while it is open, for its draws.
///
/// The geometry key includes its base vertex and first instance.
struct OpenPass {
    state: PassState<(GeometryId, (i32, u32))>,
    framebuffer: Option<FramebufferID>,
    /// Whether the pass names a color and a depth-stencil attachment.
    attachments: (bool, bool),
    /// The attachments of `framebuffer` that the pass discards when it
    /// ends, for `glInvalidateFramebuffer`.
    discards: Vec<u32>,
    /// The attachments' ids.
    textures: Vec<TextureId>,
    /// The attachments destroyed while the pass draws into them, whose
    /// framebuffers, and GL textures if the backend made them, go when it
    /// ends: deleting an attachment of the bound framebuffer detaches it.
    destroyed: Vec<(TextureId, Option<TextureID>)>,
}

/// The internal format, format and type of a texture of `format` on a
/// `desktop` context or an OpenGL ES one, or `None` for a format OpenGL ES
/// 3.0 lacks. Desktop OpenGL has no alpha textures: its `A8Unorm` texture is
/// a red one that [`ALPHA_SWIZZLE`] reads as alpha.
fn texture_format(format: TextureFormat, desktop: bool) -> Option<(u32, u32, u32)> {
    Some(match format {
        TextureFormat::R8Unorm => (glow::R8, glow::RED, glow::UNSIGNED_BYTE),
        TextureFormat::A8Unorm if desktop => (glow::R8, glow::RED, glow::UNSIGNED_BYTE),
        TextureFormat::A8Unorm => (glow::ALPHA, glow::ALPHA, glow::UNSIGNED_BYTE),
        TextureFormat::R16Float => (glow::R16F, glow::RED, glow::HALF_FLOAT),
        TextureFormat::R32Float => (glow::R32F, glow::RED, glow::FLOAT),
        TextureFormat::Rgba8Unorm => (glow::RGBA8, glow::RGBA, glow::UNSIGNED_BYTE),
        TextureFormat::Rgba8UnormSrgb => (glow::SRGB8_ALPHA8, glow::RGBA, glow::UNSIGNED_BYTE),
        TextureFormat::Rgb10a2Unorm => (glow::RGB10_A2, glow::RGBA, glow::UNSIGNED_INT_2_10_10_10_REV),
        TextureFormat::Rgba16Float => (glow::RGBA16F, glow::RGBA, glow::HALF_FLOAT),
        TextureFormat::Rgba32Float => (glow::RGBA32F, glow::RGBA, glow::FLOAT),
        TextureFormat::Depth32Float => (glow::DEPTH_COMPONENT32F, glow::DEPTH_COMPONENT, glow::FLOAT),
        TextureFormat::Depth24PlusStencil8 => (glow::DEPTH24_STENCIL8, glow::DEPTH_STENCIL, glow::UNSIGNED_INT_24_8),
        TextureFormat::Depth32FloatStencil8 => {
            (glow::DEPTH32F_STENCIL8, glow::DEPTH_STENCIL, glow::FLOAT_32_UNSIGNED_INT_24_8_REV)
        }
        TextureFormat::Bgra8Unorm | TextureFormat::Bgra8UnormSrgb => return None,
    })
}

/// The `GL_TEXTURE_SWIZZLE_R`, `_G`, `_B` and `_A` of a desktop OpenGL
/// `A8Unorm` texture.
const ALPHA_SWIZZLE: [(u32, u32); 4] = [
    (glow::TEXTURE_SWIZZLE_R, glow::ZERO),
    (glow::TEXTURE_SWIZZLE_G, glow::ZERO),
    (glow::TEXTURE_SWIZZLE_B, glow::ZERO),
    (glow::TEXTURE_SWIZZLE_A, glow::RED),
];

/// The GL buffer target a buffer of `usage` binds to.
fn buffer_target(usage: BufferUsage) -> u32 {
    match usage {
        BufferUsage::Vertex => glow::ARRAY_BUFFER,
        BufferUsage::Index => glow::ELEMENT_ARRAY_BUFFER,
        BufferUsage::Uniform | BufferUsage::Storage => glow::UNIFORM_BUFFER,
    }
}

/// The major and minor version of the Mesa that `vendor_info`, what
/// `GL_VERSION` says after its version number, names, as in
/// `(Core Profile) Mesa 25.1.0`.
pub(crate) fn mesa_version(vendor_info: &str) -> Option<(u32, u32)> {
    let mut numbers = vendor_info.split_once("Mesa ")?.1.split(|c: char| !c.is_ascii_digit());
    Some((numbers.next()?.parse().ok()?, numbers.next()?.parse().ok()?))
}

/// Logs `renderer`, the GPU that a `GlGpu` renders on, once per process. A
/// `GlGpu` logs it at its first pass or flush: the first time it draws or
/// waits on the GPU.
fn log_gpu_identifier(renderer: &str) {
    static LOGGED: Once = Once::new();
    LOGGED.call_once(|| tracing::info!(target: log_target::GENERAL, renderer, "GPU identified"));
}

/// A [`Gpu`] on an OpenGL ES 3.0, WebGL2 or desktop OpenGL 3.3 context,
/// which it makes current inside each call.
///
/// GL keeps a deleted object until the commands so far are done with it,
/// so destroying a resource deletes its GL objects at once, with the
/// context current.
///
/// What a pass draws is stored bottom row first, as GL stores it, so its
/// scissors, and readbacks, which count rows from the top, are flipped. A
/// texture's written rows read back in the other order.
///
/// A storage buffer is a uniform buffer of its elements, of the size the
/// shader's block reads, so bindings bind one from a whole number of
/// elements.
///
/// A readback reads the texels at once, since GL runs the commands before
/// it first: a texture of 8-bit red or RGBA texels, which GL reads as RGBA.
pub struct GlGpu {
    context: GlContext,
    /// `GL_RENDERER`: the name of the GL implementation.
    renderer: String,
    desktop: bool,
    /// Whether the context has `glInvalidateFramebuffer`, which passes
    /// discard their depth and stencil with: OpenGL ES 3.0 and WebGL2 do,
    /// desktop OpenGL from 4.3 or with `ARB_invalidate_subdata`.
    invalidates: bool,
    caps: Caps,
    /// The most anisotropy that samplers filter with: 1 without
    /// `EXT_texture_filter_anisotropic`, or where it blurs.
    max_anisotropy: f32,
    /// The widths that lines may be drawn at.
    line_widths: RangeInclusive<f32>,
    /// The vertex array bound outside draws, which takes the index buffers
    /// that writes bind, made by the first call that makes the context
    /// current.
    vertex_array: Option<VertexArrayID>,
    buffers: SlotMap<BufferId, Buffer>,
    /// The storage buffers' elements.
    elements: SlotMap<ElementsId, Elements>,
    /// Scratch for the storage buffers' elements spaced out for an upload,
    /// where their windows space them.
    spaced: Vec<u8>,
    textures: SlotMap<TextureId, Texture>,
    samplers: SlotMap<SamplerId, Sampler>,
    shaders: SlotMap<ShaderId, Program>,
    layout_tags: LayoutTags,
    pipelines: SlotMap<PipelineId, Pipeline>,
    bindings: SlotMap<BindingsId, Bindings>,
    geometries: SlotMap<GeometryId, Geometry>,
    /// What the live pipelines, bindings and geometry were made of.
    dependents: validation::Dependents,
    /// The framebuffer of each pair of attachments a pass has drawn into,
    /// or a readback has read.
    framebuffers: HashMap<(Option<TextureId>, Option<TextureId>), FramebufferID>,
    pass: Option<OpenPass>,
    /// The texels each readback read.
    readbacks: SlotMap<ReadbackId, Vec<u8>>,
    /// Whether storage buffers pack elements into 16 KiB `std140` UBO windows
    /// (WebGL2) instead of binding one element per uniform block (native GL/GLES).
    packed_storage_windows: bool,
    /// The time queries of each pass, where the context has them.
    #[cfg(feature = "bench")]
    timer: Option<crate::bench::Timer>,
}

impl GlGpu {
    /// A backend on a context of its own in `device`'s share group.
    #[cfg(test)]
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn new(device: &crate::device::Device) -> Result<GlGpu, mln_gfx::Error> {
        let (gl, platform) = device.create_context()?;
        Ok(GlGpu::on(GlContext::new(gl, platform)))
    }

    /// A backend on `context`.
    pub(crate) fn on(mut context: GlContext) -> GlGpu {
        context.make_current();
        let gl = context.gl();
        let desktop = !gl.version().is_embedded;
        // SAFETY: the context is current, and the parameters and the
        // capability are GL ES 3.0's or desktop OpenGL 3.0's.
        let (caps, max_anisotropy, line_widths, renderer, invalidates) = unsafe {
            if desktop {
                // OpenGL ES encodes what it writes to an sRGB framebuffer as
                // sRGB; desktop OpenGL only with this.
                gl.enable(glow::FRAMEBUFFER_SRGB);
            }
            let alignment = gl.get_parameter_i32(glow::UNIFORM_BUFFER_OFFSET_ALIGNMENT);
            let max_texture_size = gl.get_parameter_i32(glow::MAX_TEXTURE_SIZE);
            let extensions = gl.supported_extensions();
            let has = |name: &str| extensions.contains(name) || extensions.contains(&format!("GL_{name}"));
            let version = gl.version();
            let invalidates = !desktop || (version.major, version.minor) >= (4, 3) || has("ARB_invalidate_subdata");
            // Mesa's software rasterizers, also under zink, whose renderer
            // names the Vulkan device it runs on.
            let renderer = gl.get_parameter_string(glow::RENDERER);
            // Before Mesa 25.1, llvmpipe picks too coarse a mip when it
            // samples anisotropically, which blurs even a texture drawn at
            // its own size, so its samplers take no anisotropy.
            let coarse_anisotropy = renderer.contains("llvmpipe")
                && mesa_version(&gl.version().vendor_info).is_some_and(|version| version < (25, 1));
            let max_anisotropy = if has("EXT_texture_filter_anisotropic") && !coarse_anisotropy {
                gl.get_parameter_f32(MAX_TEXTURE_MAX_ANISOTROPY).max(1.0)
            } else {
                1.0
            };
            // Desktop OpenGL draws into half floats without an extension.
            let half_float_render_targets =
                desktop || has("EXT_color_buffer_half_float") || has("EXT_color_buffer_float");
            let mut line_widths = [1.0; 2];
            gl.get_parameter_f32_slice(glow::ALIASED_LINE_WIDTH_RANGE, &mut line_widths);
            // A forward-compatible desktop context draws no wide lines.
            let forward_compatible = desktop
                && gl.get_parameter_i32(glow::CONTEXT_FLAGS) as u32 & glow::CONTEXT_FLAG_FORWARD_COMPATIBLE_BIT != 0;
            let max_line_width = if forward_compatible { 1.0 } else { line_widths[1].max(1.0) };
            let caps = Caps {
                buffer_offset_alignment: alignment.max(1) as u32,
                max_texture_size: max_texture_size.max(0) as u32,
                half_float_render_targets,
                clip_depth: ClipDepthRange::NegativeOneToOne,
                render_target_depth: None,
                stencil_clear: StencilClearMethod::Draw,
                cpu_rasterizer: renderer.contains("llvmpipe") || renderer.contains("softpipe"),
                max_line_width,
                binds_vertex_buffers: false,
                shader_tile_clip: false,
            };
            (caps, max_anisotropy, line_widths[0].min(1.0)..=max_line_width, renderer, invalidates)
        };
        #[cfg(feature = "bench")]
        let timer = crate::bench::Timer::new(gl, caps.cpu_rasterizer);
        context.done_current();
        GlGpu {
            context,
            renderer,
            desktop,
            invalidates,
            caps,
            max_anisotropy,
            line_widths,
            vertex_array: None,
            buffers: SlotMap::with_key(),
            elements: SlotMap::with_key(),
            spaced: Vec::new(),
            textures: SlotMap::with_key(),
            samplers: SlotMap::with_key(),
            shaders: SlotMap::with_key(),
            layout_tags: LayoutTags::default(),
            pipelines: SlotMap::with_key(),
            bindings: SlotMap::with_key(),
            geometries: SlotMap::with_key(),
            dependents: validation::Dependents::default(),
            framebuffers: HashMap::default(),
            pass: None,
            readbacks: SlotMap::with_key(),
            packed_storage_windows: cfg!(target_family = "wasm"),
            #[cfg(feature = "bench")]
            timer,
        }
    }

    /// Overrides packed `std140` storage windows for unit tests.
    #[cfg(test)]
    pub(crate) fn set_packed_storage_windows(&mut self, packed: bool) {
        self.packed_storage_windows = packed;
    }

    /// Has the context current until the returned guard drops.
    pub(crate) fn enter(&mut self) -> CurrentGpu<'_> {
        self.context.make_current();
        CurrentGpu(self)
    }

    /// Runs `f` with the context current, with the vertex array of calls
    /// outside draws bound. What `f` binds, the open pass's next draw binds
    /// again.
    fn current<T>(&mut self, f: impl FnOnce(&mut GlGpu) -> T) -> T {
        let mut current = self.enter();
        let gpu = &mut *current;
        if let Some(pass) = &mut gpu.pass {
            pass.state.forget();
        }
        if gpu.vertex_array.is_none() {
            // SAFETY: the context is current. A failure leaves no vertex
            // array bound, which GL reports at the draws.
            gpu.vertex_array = unsafe { gpu.context.gl().create_vertex_array() }.ok();
        }
        let (gl, state) = gpu.context.parts();
        state.bind_vertex_array(gl, gpu.vertex_array);
        f(gpu)
    }

    /// Runs `delete`, which deletes GL objects, with the context current.
    /// It binds nothing, so the open pass's state stays.
    fn delete(&mut self, delete: impl FnOnce(&Gl, &mut State)) {
        let mut current = self.enter();
        let (gl, state) = current.context.parts();
        delete(gl, state);
    }

    /// The context the `GlGpu` calls.
    #[cfg(test)]
    pub(crate) fn context(&self) -> &GlContext {
        &self.context
    }

    /// The context the `GlGpu` calls, which its targets make current around
    /// their own calls to it.
    pub(crate) fn context_mut(&mut self) -> &mut GlContext {
        &mut self.context
    }

    /// `GL_RENDERER`: the name of the GL implementation.
    pub(crate) fn renderer_name(&self) -> &str {
        &self.renderer
    }

    /// Ends a lend of the `GlGpu` (`GlScope`): on a context that a host
    /// draws on too, what the host draws samples with its textures' own
    /// parameters. Elsewhere the samplers stay bound for the next frame,
    /// and code that the backend lends the context to unbinds them first
    /// (`lend_context`, an overlay). In debug builds, logs an error GL
    /// recorded, which waits for GL to run every call so far.
    pub(crate) fn end_frame(&mut self) {
        self.current(|gpu| {
            let shared = gpu.context.shared_with_host();
            let (gl, state) = gpu.context.parts();
            if shared {
                state.unbind_samplers(gl);
            }
            if cfg!(debug_assertions) {
                // SAFETY: no preconditions.
                let error = unsafe { gl.get_error() };
                if error != glow::NO_ERROR {
                    tracing::error!(target: log_target::GRAPHICS_BACKEND, error = %format_args!("{error:#x}"), "OpenGL error in this frame");
                }
            }
        });
    }

    #[cfg(not(target_family = "wasm"))]
    /// Takes a `GL_TEXTURE_2D` texture made elsewhere, such as a host's in
    /// the context's share group, of `desc`'s size, format, usage and mips,
    /// as a texture of this backend. Destroying it forgets it; the texture
    /// stays the caller's.
    pub(crate) fn import_texture(&mut self, texture: TextureID, desc: &TextureDesc<'_>) -> TextureId {
        let object = Object::Texture { name: texture, owned: false };
        let (size, format, usage, mipmapped) = (desc.size, desc.format, desc.usage, desc.mipmapped);
        self.textures.insert(Texture { object, size, format, usage, mipmapped })
    }

    #[cfg(target_family = "wasm")]
    /// Takes a host `WebGLTexture` of `desc`'s size, format, usage and mips
    /// as a render-target texture of this backend. Destroying it deletes its
    /// cached framebuffers and forgets it; the texture stays the host's.
    pub(crate) fn import_web_texture(&mut self, texture: web_sys::WebGlTexture, desc: &TextureDesc<'_>) -> TextureId {
        let object = Object::WebTexture(texture);
        let (size, format, usage, mipmapped) = (desc.size, desc.format, desc.usage, desc.mipmapped);
        self.textures.insert(Texture { object, size, format, usage, mipmapped })
    }

    /// Takes a framebuffer made elsewhere, of `size` pixels, such as a
    /// window surface's default framebuffer (`None`) or a host's, as
    /// textures of this backend: its color attachment of the format
    /// `color`, which readbacks read, and its depth and stencil attachment
    /// of the format `depth_stencil`. A pass draws into them together, or
    /// into one of them alone. Destroying them forgets them; the framebuffer
    /// stays the caller's.
    pub(crate) fn import_framebuffer(
        &mut self,
        framebuffer: Option<FramebufferID>,
        size: Size,
        color: Option<TextureFormat>,
        depth_stencil: Option<TextureFormat>,
    ) -> FramebufferTextures {
        let mut attachment = |format, copy_src| {
            self.textures.insert(Texture {
                object: Object::Framebuffer(framebuffer),
                size,
                format,
                usage: TextureUsage { render_target: true, copy_src, ..TextureUsage::default() },
                mipmapped: false,
            })
        };
        FramebufferTextures {
            color: color.map(|format| attachment(format, true)),
            depth_stencil: depth_stencil.map(|format| attachment(format, false)),
        }
    }

    /// How many framebuffers the `GlGpu` made and keeps.
    #[cfg(test)]
    pub(crate) fn framebuffer_count(&self) -> usize {
        self.framebuffers.len()
    }

    /// An import of the GL texture of `texture`, which this backend made.
    #[cfg(test)]
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn import_again(&mut self, texture: TextureId) -> Option<TextureId> {
        let entry = self.textures.get(texture)?;
        let desc = TextureDesc {
            label: "imported",
            size: entry.size,
            format: entry.format,
            usage: entry.usage,
            mipmapped: entry.mipmapped,
        };
        Some(self.import_texture(entry.object.name()?, &desc))
    }

    /// Runs `f` with the context current, and forgets the GL state after.
    #[cfg(test)]
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn with_gl<T>(&mut self, f: impl FnOnce(&Gl) -> T) -> T {
        self.current(|gpu| {
            let (gl, state) = gpu.context.parts();
            let result = f(gl);
            state.set_dirty();
            result
        })
    }

    #[cfg(not(target_family = "wasm"))]
    /// Has the commands that follow wait, on the GPU, for `fence`, a
    /// `GLsync` in the context's share group such as a host's, which it
    /// then deletes.
    pub(crate) fn wait_sync(&mut self, fence: FenceID) {
        // SAFETY: the caller's fence, in the share group, which the call
        // takes.
        self.current(|gpu| unsafe {
            gpu.context.gl().wait_sync(fence, 0, glow::TIMEOUT_IGNORED);
            gpu.context.gl().delete_sync(fence);
        });
    }

    #[cfg(not(target_family = "wasm"))]
    /// A `GLsync` that signals once the commands so far finish, flushed so
    /// that a wait for it in another context of the share group ends. The
    /// caller deletes it with [`delete_sync`](Self::delete_sync).
    pub(crate) fn fence_sync(&mut self) -> Result<FenceID, GpuError> {
        // SAFETY: the context is current; the flush sends the fence to the
        // GPU.
        self.current(|gpu| unsafe {
            let fence = gpu.context.gl().fence_sync(glow::SYNC_GPU_COMMANDS_COMPLETE, 0).map_err(GpuError::Invalid)?;
            gpu.context.gl().flush();
            Ok(fence)
        })
    }

    #[cfg(not(target_family = "wasm"))]
    /// Deletes `fence`, which [`fence_sync`](Self::fence_sync) made.
    pub(crate) fn delete_sync(&mut self, fence: FenceID) {
        // SAFETY: the fence is alive, and the call takes it.
        self.current(|gpu| unsafe { gpu.context.gl().delete_sync(fence) });
    }

    /// What the program of a shader of `key` reads, whose fragment shader
    /// defaults to highp if `highp_fragment`, as
    /// [`compile`](Self::compile)'s does. Its GL program is deleted.
    #[cfg(test)]
    pub(crate) fn program(&mut self, key: &ShaderKey, highp_fragment: bool) -> Result<Program, GpuError> {
        let program = self.current(|gpu| gpu.compile(key, highp_fragment))?;
        self.delete(|gl, state| delete_program(gl, state, program.object));
        Ok(program)
    }

    /// Compiles and links the program of `key`. On OpenGL ES, its fragment
    /// shader defaults to highp floats if `highp_fragment`, and to mediump
    /// otherwise.
    fn compile(&mut self, key: &ShaderKey, highp_fragment: bool) -> Result<Program, GpuError> {
        let declared = key.program();
        let name = declared.name;
        let source = declared.sources.glsl_es.ok_or_else(|| GpuError::Unsupported(format!("{name} has no GLSL ES")))?;
        // Desktop OpenGL compiles GLSL ES 3.00 only with
        // `GL_ARB_ES3_compatibility`, and every 3.3 context the GLSL 3.30
        // that the shaders are as well: what they use of GLSL ES is in it,
        // and it ignores their precision qualifiers.
        let version = if self.desktop { "#version 330 core\n" } else { "#version 300 es\n" };
        let defines: String =
            key.define_values().flat_map(|(name, value)| ["#define ", name, " ", value, "\n"]).collect();
        let fragment_defines = if highp_fragment { "#define HIGHP_FRAGMENT\n" } else { "" };
        let alignment = self.caps.buffer_offset_alignment as usize;
        let packed = self.packed_storage_windows;
        let (gl, state) = self.context.parts();
        let shader = |stage, stage_defines| {
            let text =
                compose(source, declared, stage, &[version, &defines, stage_defines].concat(), alignment, packed)
                    .map_err(|error| GpuError::Invalid(format!("{name}: {error}")))?;
            let stage = match stage {
                Stage::Vertex => glow::VERTEX_SHADER,
                Stage::Fragment => glow::FRAGMENT_SHADER,
            };
            // SAFETY: the shader is new, and deleted if it doesn't compile.
            unsafe {
                let shader = gl.create_shader(stage).map_err(GpuError::Invalid)?;
                gl.shader_source(shader, &text);
                gl.compile_shader(shader);
                if gl.get_shader_compile_status(shader) {
                    return Ok(shader);
                }
                let log = gl.get_shader_info_log(shader);
                gl.delete_shader(shader);
                Err(GpuError::Invalid(format!("{name} doesn't compile: {log}")))
            }
        };
        let vertex: ShaderID = shader(Stage::Vertex, "")?;
        let fragment = match shader(Stage::Fragment, fragment_defines) {
            Ok(fragment) => fragment,
            Err(error) => {
                // SAFETY: the shader is alive and no program has it.
                unsafe { gl.delete_shader(vertex) };
                return Err(error);
            }
        };
        // SAFETY: the shaders are alive, and the program is new and deleted
        // if it doesn't link.
        let object = unsafe {
            let linked = gl.create_program().map_err(GpuError::Invalid).and_then(|program| {
                gl.attach_shader(program, vertex);
                gl.attach_shader(program, fragment);
                gl.link_program(program);
                if gl.get_program_link_status(program) {
                    return Ok(program);
                }
                let log = gl.get_program_info_log(program);
                gl.delete_program(program);
                Err(GpuError::Invalid(format!("{name} doesn't link: {log}")))
            });
            gl.delete_shader(vertex);
            gl.delete_shader(fragment);
            linked?
        };

        let mut program = Program {
            name,
            object,
            blocks: Vec::new(),
            global_index: None,
            textures: Vec::with_capacity(declared.textures.len()),
            vertex_locations: Vec::with_capacity(declared.attributes.len()),
            instance_locations: Vec::with_capacity(declared.instance_attributes.len()),
        };
        // A closure, so that its early returns reach the program's deletion
        // below.
        let mut describe = || -> Result<(), GpuError> {
            // SAFETY: the program is alive and linked, and the indexes and
            // names asked about are the ones it reports or its sources declare.
            unsafe {
                let block_count = gl.get_program_parameter_i32(object, glow::ACTIVE_UNIFORM_BLOCKS).max(0) as u32;
                (0..block_count).try_for_each(|index| {
                    let block_name = gl.get_active_uniform_block_name(object, index);
                    let info = uniform_block(declared, &block_name, alignment, packed).ok_or_else(|| {
                        GpuError::Invalid(format!("{name}'s uniform block {block_name} has no buffer"))
                    })?;
                    let size = gl.get_active_uniform_block_parameter_i32(object, index, glow::UNIFORM_BLOCK_DATA_SIZE);
                    gl.uniform_block_binding(object, index, info.id as u32);
                    let elements = info.elements.map(|(size, windows)| {
                        let offset = windows
                            .is_window()
                            .then(|| gl.get_uniform_location(object, &element_offset(info.buffer)))
                            .flatten();
                        BlockElements { size, windows, offset: offset.map(IntUniform::new) }
                    });
                    program.blocks.push(Block { id: info.id, size: size.max(0) as usize, elements });
                    Ok(())
                })?;
                program.global_index =
                    packed.then(|| gl.get_uniform_location(object, GLOBAL_INDEX)).flatten().map(IntUniform::new);

                state.use_program(gl, Some(object));
                for (slot, texture) in declared.textures.iter().enumerate().filter(|(_, texture)| !texture.is_unused())
                {
                    if let Some(location) = gl.get_uniform_location(object, &format!("u_{}", texture.name)) {
                        if slot >= MAX_ACTIVE_TEXTURE_UNITS as usize {
                            return Err(GpuError::Unsupported(format!("{name} samples texture slot {slot}")));
                        }
                        gl.uniform_1_i32(Some(&location), slot as i32);
                        program.textures.push(slot);
                    }
                }
                for (location, step, attribute) in declared.locations() {
                    if let Some(gl_location) = gl.get_attrib_location(object, &format!("a_{}", attribute.name)) {
                        let locations = match step {
                            VertexStep::Vertex => &mut program.vertex_locations,
                            VertexStep::Instance => &mut program.instance_locations,
                        };
                        locations.push((location as u32, gl_location));
                    }
                }
                Ok(())
            }
        };
        let described = describe();
        if described.is_err() {
            delete_program(gl, state, object);
        }
        described.map(|()| program)
    }

    /// The framebuffer of `color` and `depth_stencil`, made on first use,
    /// for what `label` names, or the imported framebuffer they are of.
    fn framebuffer_of(
        &mut self,
        color: Option<TextureId>,
        depth_stencil: Option<TextureId>,
        label: &str,
    ) -> Result<Option<FramebufferID>, GpuError> {
        let GlGpu { textures, context, framebuffers, .. } = self;
        let imported = |id: Option<TextureId>| match &id.and_then(|id| textures.get(id))?.object {
            Object::Framebuffer(framebuffer) => Some(*framebuffer),
            Object::Texture { .. } => None,
            #[cfg(target_family = "wasm")]
            Object::WebTexture(_) => None,
        };
        match (imported(color), imported(depth_stencil)) {
            (None, None) => {}
            (Some(framebuffer), None) if depth_stencil.is_none() => return Ok(framebuffer),
            (None, Some(framebuffer)) if color.is_none() => return Ok(framebuffer),
            (Some(color), Some(depth_stencil)) if color == depth_stencil => return Ok(color),
            _ => {
                return Err(GpuError::Invalid(format!(
                    "{label}: an attachment of an imported framebuffer with another framebuffer's"
                )));
            }
        }
        if let Some(&framebuffer) = framebuffers.get(&(color, depth_stencil)) {
            return Ok(Some(framebuffer));
        }
        let color_object = color.and_then(|id| textures.get(id)).map(|texture| &texture.object);
        let depth_object = depth_stencil.and_then(|id| textures.get(id)).map(|texture| {
            let attachment =
                if texture.format.has_stencil() { glow::DEPTH_STENCIL_ATTACHMENT } else { glow::DEPTH_ATTACHMENT };
            (attachment, &texture.object)
        });
        let attach = |context: &GlContext, attachment: u32, object: &Object| match object {
            Object::Texture { name, .. } => {
                // SAFETY: the framebuffer is bound and the texture is alive.
                unsafe {
                    context.gl().framebuffer_texture_2d(
                        glow::FRAMEBUFFER,
                        attachment,
                        glow::TEXTURE_2D,
                        Some(*name),
                        0,
                    );
                }
            }
            #[cfg(target_family = "wasm")]
            Object::WebTexture(texture) => {
                context.webgl2().framebuffer_texture_2d(
                    web_sys::WebGl2RenderingContext::FRAMEBUFFER,
                    attachment,
                    web_sys::WebGl2RenderingContext::TEXTURE_2D,
                    Some(texture),
                    0,
                );
            }
            Object::Framebuffer(_) => {}
        };
        // SAFETY: the framebuffer is new, the textures are alive, and the
        // framebuffer is deleted if GL can't draw into them.
        let framebuffer = unsafe {
            let (gl, state) = context.parts();
            let framebuffer = gl.create_framebuffer().map_err(GpuError::Invalid)?;
            state.bind_framebuffer(gl, Some(framebuffer));
            if let Some(object) = color_object {
                attach(context, glow::COLOR_ATTACHMENT0, object);
            } else {
                // Desktop OpenGL 3.3 finds a framebuffer incomplete where a
                // draw or read buffer has no attachment.
                let gl = context.gl();
                gl.draw_buffers(&[glow::NONE]);
                gl.read_buffer(glow::NONE);
            }
            if let Some((attachment, object)) = depth_object {
                attach(context, attachment, object);
            }
            let status = context.gl().check_framebuffer_status(glow::FRAMEBUFFER);
            if status != glow::FRAMEBUFFER_COMPLETE {
                let (gl, state) = context.parts();
                state.forget_framebuffer(framebuffer);
                gl.delete_framebuffer(framebuffer);
                return Err(GpuError::Invalid(format!("{label}: GL can't draw into its attachments ({status:#x})")));
            }
            framebuffer
        };
        framebuffers.insert((color, depth_stencil), framebuffer);
        Ok(Some(framebuffer))
    }

    /// Deletes the framebuffers that draw into `texture`, and `owned`, its
    /// GL texture if the backend made it.
    fn delete_texture(&mut self, texture: TextureId, owned: Option<TextureID>) {
        let mut current = self.enter();
        let gpu = &mut *current;
        let (gl, state) = gpu.context.parts();
        gpu.framebuffers.retain(|&(color, depth_stencil), &mut framebuffer| {
            if color != Some(texture) && depth_stencil != Some(texture) {
                return true;
            }
            state.forget_framebuffer(framebuffer);
            // SAFETY: the framebuffer is alive, and only this map has it.
            unsafe { gl.delete_framebuffer(framebuffer) };
            false
        });
        if let Some(name) = owned {
            state.forget_texture(name);
            // SAFETY: the texture is alive, and only this backend's.
            unsafe { gl.delete_texture(name) };
        }
    }

    /// Binds the vertex array of `geometry` that draws from `bases`, the
    /// base vertex and first instance, made at its first draw.
    fn bind_vertex_array(&mut self, geometry: GeometryId, bases: (i32, u32)) -> Result<VertexArrayID, GpuError> {
        let entry = self.geometries.get_mut(geometry).ok_or(GpuError::UnknownId("geometry"))?;
        let (gl, state) = self.context.parts();
        if let Some(&(_, vertex_array)) = entry.vertex_arrays.iter().find(|(made, _)| *made == bases) {
            state.bind_vertex_array(gl, Some(vertex_array));
            return Ok(vertex_array);
        }
        let program = self.shaders.get(entry.shader).ok_or(GpuError::UnknownId("shader"))?;
        let pointers = attribute_pointers(entry, program, bases)?;
        // SAFETY: the context is current.
        let vertex_array = unsafe { gl.create_vertex_array() }.map_err(GpuError::Invalid)?;
        state.bind_vertex_array(gl, Some(vertex_array));
        // SAFETY: the new vertex array is bound, the buffers are alive and
        // the locations are the program's.
        unsafe {
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(entry.index_buffer));
            for pointer in &pointers {
                gl.enable_vertex_attrib_array(pointer.location);
                gl.bind_buffer(glow::ARRAY_BUFFER, Some(pointer.buffer));
                gl.vertex_attrib_pointer_f32(
                    pointer.location,
                    pointer.format.components,
                    pointer.format.kind,
                    pointer.format.normalized,
                    pointer.stride,
                    pointer.offset,
                );
                gl.vertex_attrib_divisor(pointer.location, pointer.divisor);
            }
        }
        entry.vertex_arrays.push((bases, vertex_array));
        Ok(vertex_array)
    }

    /// Binds the open pass's framebuffer, with the viewport over it.
    fn bind_pass(&mut self) {
        let Some(pass) = &self.pass else { return };
        let (gl, state) = self.context.parts();
        let size = pass.state.target.size;
        state.bind_framebuffer(gl, pass.framebuffer);
        state.set_viewport(gl, (0, 0, size.width as i32, size.height as i32));
    }
}

/// The attachments of `framebuffer`, the default framebuffer where `None`,
/// that `attachment`, of a format with stencil where `has_stencil`,
/// discards when its pass ends.
fn discarded_attachments(
    framebuffer: Option<FramebufferID>,
    attachment: DepthStencilAttachment,
    has_stencil: bool,
) -> Vec<u32> {
    let (depth, stencil) = match framebuffer {
        Some(_) => (glow::DEPTH_ATTACHMENT, glow::STENCIL_ATTACHMENT),
        None => (glow::DEPTH, glow::STENCIL),
    };
    let depth = (attachment.depth_store == StoreOp::Discard).then_some(depth);
    let stencil = (has_stencil && attachment.stencil_store == StoreOp::Discard).then_some(stencil);
    depth.into_iter().chain(stencil).collect()
}

/// Sets, on `gl`'s context of the state `state`, the state of a draw in
/// `open` with `pipeline`, which is another than the last draw's where
/// `changed`, and `dynamic`, where it differs from the last draw's. Leaves
/// alone the attachments that the pass doesn't name. Lines are drawn at
/// widths in `line_widths`.
fn set_state(
    (gl, state): (&Gl, &mut State),
    open: &OpenPass,
    pipeline: &Pipeline,
    changed: bool,
    dynamic: &DynamicState,
    line_widths: &RangeInclusive<f32>,
) {
    let (color, depth_stencil) = open.attachments;
    let changes = open.state.diff_dynamic(*dynamic, changed);
    let fixed = &pipeline.state;
    // An imported framebuffer keeps the attachment that a pass leaves
    // out bound, which the draw leaves alone.
    if let Some(range) = changes.depth_range {
        let depth = if depth_stencil { fixed.depth } else { DepthState::from(&DepthMode::disabled()) };
        let mask = if depth.write { DepthMaskType::ReadWrite } else { DepthMaskType::ReadOnly };
        state.set_depth_mode(gl, &DepthMode { func: depth.compare, mask, range });
    }
    if let Some(reference) = changes.stencil_reference {
        let stencil = if depth_stencil { fixed.stencil } else { StencilState::from(&StencilMode::disabled()) };
        state.set_stencil_mode(
            gl,
            &StencilMode {
                test: stencil.test,
                ref_: reference as i32,
                mask: stencil.write_mask,
                fail: stencil.fail,
                depth_fail: stencil.depth_fail,
                pass: stencil.pass,
            },
        );
    }
    if let Some(blend_color) = changes.blend_constant {
        let mask = if color { fixed.color_mask } else { ColorMode::disabled().mask };
        let color_mode = ColorMode { blend_function: fixed.blend, blend_color, mask };
        state.set_color_mode(gl, &color_mode);
    }
    if let Some(width) = changes.line_width {
        state.set_line_width(gl, width.clamp(*line_widths.start(), *line_widths.end()));
    }
    if let Some(scissor) = changes.scissor {
        // A rectangle counted from the top, from the bottom as GL counts it.
        let height = open.state.target.size.height as i32;
        let rect = (
            scissor.x as i32,
            height - scissor.y as i32 - scissor.height as i32,
            scissor.width as i32,
            scissor.height as i32,
        );
        state.set_scissor(gl, Some(rect));
    }
    if changed {
        state.set_cull_face_mode(gl, fixed.cull);
        state.use_program(gl, Some(pipeline.program));
    }
}

impl GlGpu {
    /// What the checks read of the buffers and textures.
    fn lookup(&self) -> (impl Fn(BufferId) -> Option<BufferInfo> + '_, impl Fn(TextureId) -> Option<TextureInfo> + '_) {
        let buffer =
            |id| self.buffers.get(id).map(|buffer: &Buffer| BufferInfo { usage: buffer.usage, size: buffer.size });
        let texture = |id| {
            self.textures.get(id).map(|texture: &Texture| TextureInfo {
                format: Some(texture.format),
                size: texture.size,
                usage: texture.usage,
            })
        };
        (buffer, texture)
    }
}

/// The vertex attributes of `geometry` that `program` reads, from `bases`,
/// its base vertex and first instance.
fn attribute_pointers(
    geometry: &Geometry,
    program: &Program,
    (base_vertex, base_instance): (i32, u32),
) -> Result<Vec<AttributePointer>, GpuError> {
    let mut pointers = Vec::new();
    for (&(object, offset), layout) in geometry.vertex_buffers.iter().zip(&geometry.layouts) {
        let (first, divisor) = match layout.step {
            VertexStep::Vertex => (i64::from(base_vertex), 0),
            VertexStep::Instance => (i64::from(base_instance), 1),
        };
        for attribute in &layout.attributes {
            // The program reads no such attribute, or optimized it out.
            let Some(location) = program.location(layout.step, attribute.location) else {
                continue;
            };
            let format = enums::attribute_format(attribute.format);
            let start = offset as i64 + i64::from(attribute.offset) + i64::from(layout.stride) * first;
            // OpenGL ES 3.0 can't read before where the pointer starts, as
            // a negative base vertex would.
            let start = i32::try_from(start).ok().filter(|&start| start >= 0).ok_or_else(|| {
                GpuError::Invalid(format!("vertex attribute {} at offset {start}", attribute.location))
            })?;
            pointers.push(AttributePointer {
                location,
                buffer: object,
                format,
                stride: layout.stride as i32,
                offset: start,
                divisor,
            });
        }
    }
    Ok(pointers)
}

/// Deletes `buffer`, with the context current.
fn delete_buffer(gl: &Gl, state: &mut State, buffer: BufferID) {
    state.forget_uniform_buffer(buffer);
    // SAFETY: the buffer is alive, and only the backend's.
    unsafe { gl.delete_buffer(buffer) };
}

/// Deletes `program`, with the context current.
fn delete_program(gl: &Gl, state: &mut State, program: ProgramID) {
    state.forget_program(program);
    // SAFETY: the program is alive, and only the backend's.
    unsafe { gl.delete_program(program) };
}

/// Deletes the vertex arrays of `geometry`, with the context current.
fn delete_vertex_arrays(gl: &Gl, state: &mut State, geometry: &Geometry) {
    for &(_, vertex_array) in &geometry.vertex_arrays {
        state.forget_vertex_array(vertex_array);
        // SAFETY: the vertex array is alive, and only the geometry's.
        unsafe { gl.delete_vertex_array(vertex_array) };
    }
}

/// Takes the errors GL recorded, which waits for GL to run every call so far.
/// GL keeps one flag per kind of error, so there are only a few; a lost
/// context can report one on every call, so this stops after a handful.
fn take_errors(gl: &Gl) -> impl Iterator<Item = u32> + '_ {
    // SAFETY: no preconditions.
    core::iter::from_fn(|| Some(unsafe { gl.get_error() }).filter(|&error| error != glow::NO_ERROR)).take(8)
}

/// Reads `region` of the bound framebuffer, `height` pixels tall, as RGBA
/// texels in rows from the top: GL's rows start at the bottom.
pub(crate) fn read_pixels(
    (gl, state, bytes): (&Gl, &mut State, Bytes<'_>),
    height: u32,
    region: TextureRegion,
) -> Vec<u8> {
    let row = region.size.width as usize * 4;
    let mut pixels = vec![0u8; row * region.size.height as usize];
    if pixels.is_empty() {
        return pixels;
    }
    // Packed tightly into `pixels`.
    state.set_pixel_store_pack_alignment(gl, 1);
    let bottom = height - region.y - region.size.height;
    let rect = [region.x as i32, bottom as i32, region.size.width as i32, region.size.height as i32];
    // SAFETY: `pixels` holds the region's RGBA texels.
    unsafe { bytes.read_pixels(rect, &mut pixels) };
    // GL's rows start at the bottom: copied out from the last, whole rows
    // at a time.
    let mut flipped = Vec::with_capacity(pixels.len());
    for texels in pixels.chunks_exact(row).rev() {
        flipped.extend_from_slice(texels);
    }
    flipped
}

impl Gpu for GlGpu {
    fn caps(&self) -> &Caps {
        &self.caps
    }

    fn create_buffer(&mut self, desc: &BufferDesc<'_>) -> Result<BufferId, GpuError> {
        let size = desc.size.next_multiple_of(4);
        let unsupported = || GpuError::Unsupported(format!("{size} bytes"));
        if desc.usage == BufferUsage::Storage {
            let data = vec![0u8; usize::try_from(size).map_err(|_| unsupported())?];
            let elements = Elements { object: None, data, dirty: 0..0, layout: None, capacity: 0 };
            let object = BufferObject::Elements(self.elements.insert(elements));
            let buffer = Buffer { object, usage: desc.usage, size, contents: Vec::new(), uploaded: 0..0 };
            return Ok(self.buffers.insert(buffer));
        }
        let gl_size = i32::try_from(size).map_err(|_| unsupported())?;
        let object = self.current(|gpu| {
            let target = buffer_target(desc.usage);
            // SAFETY: the buffer is new; the vertex array of calls outside
            // draws takes an index buffer bound here. Its storage starts
            // undefined, and the caller writes what it draws.
            unsafe {
                let object = gpu.context.gl().create_buffer().map_err(GpuError::Invalid)?;
                gpu.context.gl().bind_buffer(target, Some(object));
                gpu.context.gl().buffer_data_size(target, gl_size, glow::DYNAMIC_DRAW);
                Ok::<_, GpuError>(object)
            }
        })?;
        let contents = if desc.usage == BufferUsage::Uniform { vec![0; gl_size as usize] } else { Vec::new() };
        let object = BufferObject::Buffer(object);
        Ok(self.buffers.insert(Buffer { object, usage: desc.usage, size, contents, uploaded: 0..0 }))
    }

    fn write_buffer(&mut self, buffer: BufferId, offset: u64, data: &[u8]) -> Result<(), GpuError> {
        let entry = self.buffers.get_mut(buffer).ok_or(GpuError::UnknownId("buffer"))?;
        validation::check_write(offset, data.len(), entry.size)?;
        let (usage, object) = match entry.object {
            BufferObject::Buffer(object) => (entry.usage, object),
            BufferObject::Elements(key) => {
                let elements = self.elements.get_mut(key).ok_or(GpuError::UnknownId("buffer"))?;
                // The open pass's next draw uploads them.
                if elements.write(offset as usize, data)
                    && let Some(pass) = &mut self.pass
                {
                    pass.state.bindings = None;
                }
                return Ok(());
            }
        };
        if usage == BufferUsage::Uniform && !entry.write_uniform(offset as usize, data) {
            return Ok(());
        }
        self.current(|gpu| {
            let target = buffer_target(usage);
            // SAFETY: the buffer is alive and holds the bytes written; the
            // vertex array of calls outside draws takes an index buffer.
            unsafe {
                gpu.context.gl().bind_buffer(target, Some(object));
                gpu.context.bytes().buffer_sub_data(target, offset as i32, data);
            }
        });
        Ok(())
    }

    /// Writes from the JS array with `bufferSubData`, except to a storage or
    /// uniform buffer, whose bytes are kept in wasm memory.
    #[cfg(target_family = "wasm")]
    fn write_buffer_from_host(
        &mut self,
        buffer: BufferId,
        offset: u64,
        data: &js_sys::Uint8Array,
    ) -> Result<(), GpuError> {
        let entry = self.buffers.get(buffer).ok_or(GpuError::UnknownId("buffer"))?;
        let len = data.length() as usize;
        validation::check_write(offset, len.next_multiple_of(4), entry.size)?;
        let len = len as u64;
        let end = offset + len.next_multiple_of(4);
        // A uniform buffer's bytes are kept in wasm memory too.
        let object = match entry.object {
            BufferObject::Buffer(object) if entry.usage != BufferUsage::Uniform => Some(object),
            _ => None,
        };
        let usage = entry.usage;
        let Some(object) = object else {
            let mut bytes = data.to_vec();
            bytes.resize(bytes.len().next_multiple_of(4), 0);
            return self.write_buffer(buffer, offset, &bytes);
        };
        self.current(|gpu| {
            let target = buffer_target(usage);
            let gl = gpu.context.gl();
            // SAFETY: the buffer is alive and holds the bytes written.
            unsafe { gl.bind_buffer(target, Some(object)) };
            gpu.context.webgl2().buffer_sub_data_with_f64_and_array_buffer_view(target, offset as f64, data);
            // Zeros over the rest of the last word, as the trait asks.
            let zeros = [0u8; 4];
            let tail = &zeros[..(end - offset - len) as usize];
            if !tail.is_empty() {
                // SAFETY: as above, and the word is inside the buffer.
                unsafe { gpu.context.bytes().buffer_sub_data(target, (offset + len) as i32, tail) };
            }
        });
        Ok(())
    }

    fn create_texture(&mut self, desc: &TextureDesc<'_>) -> Result<TextureId, GpuError> {
        let (internal_format, format, kind) = texture_format(desc.format, self.desktop)
            .ok_or_else(|| GpuError::Unsupported(format!("{:?} textures on OpenGL ES 3.0", desc.format)))?;
        let max = self.caps.max_texture_size;
        if desc.size.width == 0 || desc.size.height == 0 || desc.size.width > max || desc.size.height > max {
            return Err(GpuError::Invalid(format!("{}: a texture of {:?}", desc.label, desc.size)));
        }
        let levels = validation::check_mips(desc)?;
        let object = self.current(|gpu| {
            let (gl, state) = gpu.context.parts();
            // SAFETY: the texture is new, and its format, internal format
            // and type are a combination GL ES 3.0 takes.
            unsafe {
                let object = gl.create_texture().map_err(GpuError::Invalid)?;
                state.activate_texture(gl, 0, Some(object));
                for level in 0..levels {
                    gl.tex_image_2d(
                        glow::TEXTURE_2D,
                        level as i32,
                        internal_format as i32,
                        (desc.size.width >> level).max(1) as i32,
                        (desc.size.height >> level).max(1) as i32,
                        0,
                        format,
                        kind,
                        glow::PixelUnpackData::Slice(None),
                    );
                }
                // Its levels and no more, so that it is complete.
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAX_LEVEL, levels as i32 - 1);
                if desc.format == TextureFormat::A8Unorm && gpu.desktop {
                    for (name, source) in ALPHA_SWIZZLE {
                        gl.tex_parameter_i32(glow::TEXTURE_2D, name, source as i32);
                    }
                }
                Ok::<_, GpuError>(object)
            }
        })?;
        let object = Object::Texture { name: object, owned: true };
        let (size, format, usage, mipmapped) = (desc.size, desc.format, desc.usage, desc.mipmapped);
        Ok(self.textures.insert(Texture { object, size, format, usage, mipmapped }))
    }

    fn write_texture(&mut self, texture: TextureId, region: TextureRegion, data: &[u8]) -> Result<(), GpuError> {
        let entry = self.textures.get(texture).ok_or(GpuError::UnknownId("texture"))?;
        if !entry.usage.sampled {
            return Err(GpuError::Invalid("a write to a texture that isn't sampled".to_owned()));
        }
        region.write_bytes_per_row(entry.size, entry.format, data)?;
        let object = entry.object.name().ok_or_else(|| GpuError::Invalid("a write to a framebuffer".to_owned()))?;
        let format = entry.format;
        let (_, gl_format, kind) = texture_format(format, self.desktop).ok_or(GpuError::UnknownId("texture"))?;
        self.current(|gpu| {
            let (gl, state, uploads) = gpu.context.parts_with_bytes();
            state.set_pixel_store_unpack_alignment(gl, 1);
            state.activate_texture(gl, 0, Some(object));
            let rect = [region.x as i32, region.y as i32, region.size.width as i32, region.size.height as i32];
            // SAFETY: the texture is alive, and `data` holds the region's
            // texels, which are inside it.
            unsafe { uploads.tex_sub_image_2d(rect, gl_format, kind, data) };
        });
        Ok(())
    }

    /// Writes the bitmap with `texSubImage2D`, which takes an `ImageBitmap`'s
    /// texels as they are. WebGL ignores the unpack flip, premultiplication
    /// and colour conversion for one, but they're set for it anyway, as for
    /// texels to take as they are, and then set back to what they were, for
    /// a host that shares the context.
    #[cfg(target_family = "wasm")]
    fn write_texture_from_bitmap(
        &mut self,
        texture: TextureId,
        x: u32,
        y: u32,
        bitmap: &web_sys::ImageBitmap,
    ) -> Result<(), GpuError> {
        let entry = self.textures.get(texture).ok_or(GpuError::UnknownId("texture"))?;
        if !entry.usage.sampled || entry.format != TextureFormat::Rgba8Unorm {
            return Err(GpuError::Invalid("a bitmap written to a texture that isn't sampled RGBA8".to_owned()));
        }
        let (width, height) = (bitmap.width(), bitmap.height());
        if width == 0 || height == 0 {
            return Err(GpuError::Invalid("a bitmap that was closed or transferred".to_owned()));
        }
        if width > entry.size.width.saturating_sub(x) || height > entry.size.height.saturating_sub(y) {
            return Err(GpuError::Invalid("a bitmap written outside its texture".to_owned()));
        }
        let object = entry.object.name().ok_or_else(|| GpuError::Invalid("a write to a framebuffer".to_owned()))?;
        let (_, gl_format, kind) = texture_format(entry.format, self.desktop).ok_or(GpuError::UnknownId("texture"))?;
        self.current(|gpu| {
            use web_sys::WebGl2RenderingContext as Gl;
            let (gl, state) = gpu.context.parts();
            state.activate_texture(gl, 0, Some(object));
            let webgl2 = gpu.context.webgl2();
            // Texels already premultiplied stay as they are with the
            // premultiplication on: off, a browser would unpremultiply them.
            let unpack = [
                (Gl::UNPACK_FLIP_Y_WEBGL, 0),
                (Gl::UNPACK_PREMULTIPLY_ALPHA_WEBGL, 1),
                (Gl::UNPACK_COLORSPACE_CONVERSION_WEBGL, Gl::NONE as i32),
            ];
            let previous = unpack.map(|(name, _)| (name, unpack_parameter(webgl2, name)));
            for (name, value) in unpack {
                webgl2.pixel_storei(name, value);
            }
            let written = webgl2.tex_sub_image_2d_with_u32_and_u32_and_image_bitmap(
                glow::TEXTURE_2D,
                0,
                x as i32,
                y as i32,
                gl_format,
                kind,
                bitmap,
            );
            for (name, value) in previous {
                if let Some(value) = value {
                    webgl2.pixel_storei(name, value);
                }
            }
            written
        })
        .map_err(|error| GpuError::Invalid(format!("texSubImage2D of a bitmap: {error:?}")))
    }

    fn generate_mipmaps(&mut self, texture: TextureId) -> Result<(), GpuError> {
        if self.pass.is_some() {
            return Err(open_pass("generating mips"));
        }
        let entry = self.textures.get(texture).ok_or(GpuError::UnknownId("texture"))?;
        let object = entry
            .object
            .name()
            .filter(|_| entry.mipmapped)
            .ok_or_else(|| GpuError::Invalid("generating the mips of a texture without them".to_owned()))?;
        self.current(|gpu| {
            let (gl, state) = gpu.context.parts();
            state.activate_texture(gl, 0, Some(object));
            // SAFETY: the texture is alive, and its levels are allocated.
            unsafe { gl.generate_mipmap(glow::TEXTURE_2D) };
        });
        Ok(())
    }

    fn create_sampler(&mut self, state: SamplerState) -> Result<SamplerId, GpuError> {
        let anisotropy = f32::from(state.anisotropy()).min(self.max_anisotropy);
        let sampler = self.current(|gpu| {
            let gl = gpu.context.gl();
            let make = |min_filter: i32, max_anisotropy: f32| {
                // SAFETY: the sampler is new, and the parameters are GL ES 3.0's
                // or the anisotropy extension's, which the context has.
                unsafe {
                    let sampler = gl.create_sampler().map_err(GpuError::Invalid)?;
                    gl.sampler_parameter_i32(sampler, glow::TEXTURE_MIN_FILTER, min_filter);
                    gl.sampler_parameter_i32(sampler, glow::TEXTURE_MAG_FILTER, enums::texture_filter(state.filter));
                    gl.sampler_parameter_i32(sampler, glow::TEXTURE_WRAP_S, enums::texture_wrap(state.wrap_u));
                    gl.sampler_parameter_i32(sampler, glow::TEXTURE_WRAP_T, enums::texture_wrap(state.wrap_v));
                    if max_anisotropy > 1.0 {
                        gl.sampler_parameter_f32(sampler, TEXTURE_MAX_ANISOTROPY, max_anisotropy);
                    }
                    Ok::<_, GpuError>(sampler)
                }
            };
            let min_filter = match (state.filter, state.mipmapped) {
                (TextureFilterType::Nearest, false) => glow::NEAREST,
                (TextureFilterType::Linear, false) => glow::LINEAR,
                (TextureFilterType::Nearest, true) => glow::NEAREST_MIPMAP_LINEAR,
                (TextureFilterType::Linear, true) => glow::LINEAR_MIPMAP_LINEAR,
            };
            let object = make(min_filter as i32, anisotropy)?;
            let unmipmapped = if state.mipmapped {
                match make(enums::texture_filter(state.filter), 1.0) {
                    Ok(twin) => Some(twin),
                    Err(error) => {
                        // SAFETY: `object` was just created and is not bound.
                        unsafe { gl.delete_sampler(object) };
                        return Err(error);
                    }
                }
            } else {
                None
            };
            Ok::<_, GpuError>(Sampler { object, unmipmapped })
        })?;
        Ok(self.samplers.insert(sampler))
    }

    fn create_shader(&mut self, key: &ShaderKey) -> Result<ShaderId, GpuError> {
        // Mesa's CPU rasterizers lower mediump to half floats, which cost
        // them more instructions than highp.
        let highp_fragment = self.caps.cpu_rasterizer;
        let program = self.current(|gpu| gpu.compile(key, highp_fragment))?;
        Ok(self.shaders.insert(program))
    }

    fn create_pipeline(&mut self, desc: &PipelineDesc<'_>) -> Result<PipelineId, GpuError> {
        let program = self.shaders.get(desc.shader).ok_or(GpuError::UnknownId("shader"))?;
        for (step, locations) in
            [(VertexStep::Vertex, &program.vertex_locations), (VertexStep::Instance, &program.instance_locations)]
        {
            for &(id, _) in locations {
                let given = desc.vertex_buffers.iter().any(|layout| {
                    layout.step == step && layout.attributes.iter().any(|attribute| attribute.location == id)
                });
                if !given {
                    return Err(GpuError::Invalid(format!(
                        "{} reads attribute {id}, which no buffer gives",
                        program.name
                    )));
                }
            }
        }
        let layout = self.layout_tags.tag(desc.shader, desc.vertex_buffers);
        let tags = PipelineTags { shader: desc.shader, layout, targets: desc.targets };
        Ok(self.dependents.insert_pipeline(
            &mut self.pipelines,
            desc.shader,
            Pipeline { program: program.object, state: desc.state, tags },
        ))
    }

    fn create_bindings(&mut self, desc: &BindingsDesc<'_>) -> Result<BindingsId, GpuError> {
        let program = self.shaders.require(desc.shader)?;
        // A block that reads a storage buffer reads one element of it.
        let blocks = program.blocks.iter().map(|block| ShaderBinding::Buffer {
            id: block.id as u32,
            min_size: block.elements.as_ref().map_or(block.size, |elements| elements.size) as u64,
        });
        let textures = program.textures.iter().map(|&slot| ShaderBinding::Texture { slot: slot as u32 });
        let reads: Vec<ShaderBinding> = blocks.chain(textures).collect();
        let elements = {
            let (buffer, texture) = self.lookup();
            let sampler = |id| self.samplers.contains_key(id);
            let lookup = Lookup { buffer: &buffer, texture: &texture, sampler: &sampler };
            validation::check_bindings(
                desc,
                &reads,
                self.caps.buffer_offset_alignment,
                self.caps.binds_vertex_buffers,
                &lookup,
            )?
        };
        let invalid = |block: &Block, problem: &str| {
            GpuError::Invalid(format!("{}: {} block {}: {problem}", desc.label, program.name, block.id))
        };
        let mut blocks = Vec::with_capacity(program.blocks.len());
        for block in &program.blocks {
            let (buffer, offset, size) =
                desc.buffer(block.id as u32).ok_or_else(|| invalid(block, "no entry binds it"))?;
            let buffer = self.buffers.require(buffer)?;
            let range = match (buffer.object, &block.elements) {
                (BufferObject::Elements(elements), Some(of)) => {
                    if !offset.is_multiple_of(of.size as u64) {
                        return Err(invalid(block, "a storage buffer bound between elements"));
                    }
                    BlockRange::Element { elements, first: offset / of.size as u64 }
                }
                (BufferObject::Elements(_), None) => {
                    return Err(invalid(block, "a storage buffer bound to a block that reads no elements"));
                }
                (BufferObject::Buffer(buffer), None) => BlockRange::Uniform { buffer, offset, size },
                (BufferObject::Buffer(_), Some(_)) => {
                    return Err(invalid(block, "a uniform buffer bound to a block of a storage buffer's elements"));
                }
            };
            blocks.push(BlockBinding { id: block.id, range, size: block.size });
        }
        let mut textures = Vec::with_capacity(program.textures.len());
        for &texture_slot in &program.textures {
            let (texture, sampler) = desc.texture(texture_slot as u32).ok_or_else(|| {
                GpuError::Invalid(format!("{} samples texture {texture_slot}, which no entry binds", program.name))
            })?;
            let texture_entry = self.textures.require(texture)?;
            let sampler_entry = self.samplers.require(sampler)?;
            textures.push(TextureBinding {
                unit: texture_slot as u32,
                texture: texture_entry.object.name(),
                sampler: if texture_entry.mipmapped {
                    sampler_entry.object
                } else {
                    sampler_entry.unmipmapped.unwrap_or(sampler_entry.object)
                },
            });
        }
        let has_elements = blocks.iter().any(|block| matches!(block.range, BlockRange::Element { .. }));
        let tags = BindingsTags { shader: desc.shader, elements };
        Ok(self.dependents.insert_bindings(
            &mut self.bindings,
            desc,
            Bindings { blocks, textures, elements: has_elements, tags },
        ))
    }

    fn create_geometry(&mut self, desc: &GeometryDesc<'_>) -> Result<GeometryId, GpuError> {
        self.shaders.check(desc.shader)?;
        let ranges = {
            let (buffer, _) = self.lookup();
            validation::check_geometry(desc, &buffer)?
        };
        let native = |id| match self.buffers.require(id)?.object {
            BufferObject::Buffer(object) => Ok(object),
            BufferObject::Elements(_) => Err(GpuError::Invalid("geometry of a storage buffer".to_owned())),
        };
        let vertex_buffers = desc
            .vertex_buffers
            .iter()
            .map(|&(buffer, offset)| Ok((native(buffer)?, offset)))
            .collect::<Result<Vec<_>, GpuError>>()?;
        let index_buffer = native(desc.index_buffer)?;
        let tags = GeometryTags { layout: self.layout_tags.tag(desc.shader, desc.layouts), ranges };
        Ok(self.dependents.insert_geometry(
            &mut self.geometries,
            desc,
            Geometry {
                shader: desc.shader,
                layouts: desc.layouts.to_vec(),
                vertex_buffers,
                index_buffer,
                vertex_arrays: Vec::new(),
                tags,
            },
        ))
    }

    /// Deletes the GL objects of `resource`, which GL keeps until the
    /// commands so far are done with them. An attachment of the open pass
    /// goes when the pass ends.
    fn destroy(&mut self, resource: ResourceId) -> Result<(), GpuError> {
        self.dependents.destroy(resource)?;
        match resource {
            ResourceId::Buffer(id) => {
                let Some(buffer) = self.buffers.remove(id) else { return Ok(()) };
                let object = match buffer.object {
                    BufferObject::Buffer(object) => Some(object),
                    BufferObject::Elements(key) => self.elements.remove(key).and_then(|elements| elements.object),
                };
                if let Some(object) = object {
                    self.delete(|gl, state| delete_buffer(gl, state, object));
                }
            }
            ResourceId::Texture(id) => {
                let Some(texture) = self.textures.remove(id) else { return Ok(()) };
                match &mut self.pass {
                    Some(pass) if pass.textures.contains(&id) => pass.destroyed.push((id, texture.object.owned())),
                    _ => self.delete_texture(id, texture.object.owned()),
                }
            }
            ResourceId::Sampler(id) => {
                if let Some(sampler) = self.samplers.remove(id) {
                    self.delete(|gl, state| {
                        for object in [Some(sampler.object), sampler.unmipmapped].into_iter().flatten() {
                            state.forget_sampler(object);
                            // SAFETY: the sampler is alive, and only this backend's.
                            unsafe { gl.delete_sampler(object) };
                        }
                    });
                }
            }
            ResourceId::Shader(id) => {
                if let Some(program) = self.shaders.remove(id) {
                    self.delete(|gl, state| delete_program(gl, state, program.object));
                }
            }
            ResourceId::Pipeline(id) => drop(self.pipelines.remove(id)),
            ResourceId::Bindings(id) => drop(self.bindings.remove(id)),
            ResourceId::Geometry(id) => {
                if let Some(geometry) = self.geometries.remove(id) {
                    self.delete(|gl, state| delete_vertex_arrays(gl, state, &geometry));
                }
            }
            ResourceId::Readback(id) => drop(self.readbacks.remove(id)),
        }
        Ok(())
    }

    fn attaches_with_any_color(&self, depth_stencil: TextureId) -> bool {
        let texture = self.textures.get(depth_stencil);
        texture.is_some_and(|texture| !matches!(texture.object, Object::Framebuffer(_)))
    }

    fn begin_pass(&mut self, desc: &PassDesc<'_>) -> Result<(), GpuError> {
        log_gpu_identifier(&self.renderer);
        if self.pass.is_some() {
            return Err(open_pass("a pass"));
        }
        let target = {
            let (_, texture) = self.lookup();
            validation::check_pass(desc, &texture)?
        };
        let color = desc.color.map(|attachment| attachment.texture);
        let depth_stencil = desc.depth_stencil.map(|attachment| attachment.texture);
        let framebuffer = self.current(|gpu| gpu.framebuffer_of(color, depth_stencil, desc.label))?;
        let textures = [color, depth_stencil].into_iter().flatten().collect();
        let discards = match desc.depth_stencil {
            Some(attachment) if self.invalidates => {
                let has_stencil =
                    self.textures.get(attachment.texture).is_some_and(|texture| texture.format.has_stencil());
                discarded_attachments(framebuffer, attachment, has_stencil)
            }
            _ => Vec::new(),
        };
        // Ended by `end_pass`.
        self.context.make_current();
        self.pass = Some(OpenPass {
            state: PassState::new(target),
            framebuffer,
            attachments: (color.is_some(), depth_stencil.is_some()),
            discards,
            textures,
            destroyed: Vec::new(),
        });
        #[cfg(feature = "bench")]
        if let Some(timer) = &mut self.timer {
            // The pass has the context current.
            timer.begin(self.context.gl());
        }
        let clear_color = desc.color.and_then(|attachment| match attachment.load {
            LoadOp::Clear(color) => Some(color),
            LoadOp::Load => None,
        });
        let (clear_depth, clear_stencil) = desc.depth_stencil.map_or((None, None), |attachment| {
            let has_stencil = self.textures.get(attachment.texture).is_some_and(|texture| texture.format.has_stencil());
            let depth = match attachment.depth {
                LoadOp::Clear(depth) => Some(depth),
                LoadOp::Load => None,
            };
            let stencil = match attachment.stencil {
                LoadOp::Clear(stencil) if has_stencil => Some(stencil as i32),
                _ => None,
            };
            (depth, stencil)
        });
        self.current(|gpu| {
            gpu.bind_pass();
            let (gl, state) = gpu.context.parts();
            state.clear(gl, clear_color, clear_depth, clear_stencil);
        });
        Ok(())
    }

    fn draw(&mut self, draw: &Draw) -> Result<(), GpuError> {
        let open = self.pass.as_ref().ok_or_else(|| no_pass("a draw"))?;
        let pipeline = self.pipelines.require(draw.pipeline)?;
        let bindings = self.bindings.require(draw.bindings)?;
        let geometry = self.geometries.require(draw.geometry)?;
        validation::check_draw(draw, open.state.target.targets, &pipeline.tags, &bindings.tags, &geometry.tags)?;
        let changed = open.state.pipeline != Some(draw.pipeline);
        set_state(self.context.parts(), open, pipeline, changed, &draw.dynamic, &self.line_widths);
        let rebind = open.state.bindings != Some(draw.bindings);
        if rebind || bindings.elements && open.state.global_index != Some(draw.global_index) {
            let program = self.shaders.get_mut(pipeline.tags.shader).ok_or(GpuError::UnknownId("shader"))?;
            let (elements, spaced) = (&mut self.elements, &mut self.spaced);
            bindings.bind(self.context.parts_with_bytes(), elements, spaced, program, draw.global_index, rebind)?;
        }
        let bases = (draw.base_vertex, draw.first_instance);
        let mode = enums::draw_mode(pipeline.state.primitive);
        if open.state.geometry != Some((draw.geometry, bases)) {
            self.bind_vertex_array(draw.geometry, bases)?;
        }
        if let Some(open) = &mut self.pass {
            open.state.pipeline = Some(draw.pipeline);
            open.state.bindings = Some(draw.bindings);
            open.state.global_index = Some(draw.global_index);
            open.state.geometry = Some((draw.geometry, bases));
            open.state.record_dynamic(draw.dynamic);
        }
        let gl = self.context.gl();
        let (count, offset) = (draw.index_count as i32, (u64::from(draw.first_index) * 2) as i32);
        // SAFETY: the draw's checks passed; its vertex array, program,
        // blocks and textures are bound.
        unsafe {
            match draw.instance_count {
                0 => {}
                1 => gl.draw_elements(mode, count, glow::UNSIGNED_SHORT, offset),
                n => gl.draw_elements_instanced(mode, count, glow::UNSIGNED_SHORT, offset, n as i32),
            }
        }
        Ok(())
    }

    /// Lends the current context: inside a pass, with its framebuffer bound
    /// and the viewport covering it.
    fn lend(&mut self, f: &mut dyn FnMut(&mut dyn Any)) -> Result<(), GpuError> {
        let Some(open) = &self.pass else {
            return self.current(|gpu| {
                let mut encoder = CustomLayerEncoder {
                    gl: Arc::clone(gpu.context.gl_shared()),
                    #[cfg(target_arch = "wasm32")]
                    webgl2: gpu.context.webgl2().clone(),
                };
                let (gl, state) = gpu.context.parts();
                lend_context(gl, state, || f(&mut encoder));
                Ok(())
            });
        };
        let (framebuffer, size) = (open.framebuffer, open.state.target.size);
        let mut current = self.enter();
        let gpu = &mut *current;
        gpu.bind_pass();
        #[cfg(target_arch = "wasm32")]
        let web_framebuffer = framebuffer.and_then(|_| {
            use wasm_bindgen::JsCast as _;
            let value =
                gpu.context.webgl2().get_parameter(web_sys::WebGl2RenderingContext::FRAMEBUFFER_BINDING).ok()?;
            value.dyn_into::<web_sys::WebGlFramebuffer>().ok()
        });
        let mut lent = CustomLayerPass {
            gl: Arc::clone(gpu.context.gl_shared()),
            #[cfg(target_arch = "wasm32")]
            webgl2: gpu.context.webgl2().clone(),
            framebuffer,
            #[cfg(target_arch = "wasm32")]
            web_framebuffer,
            size,
        };
        let (gl, state) = gpu.context.parts();
        state.set_scissor(gl, None);
        lend_context(gl, state, || f(&mut lent));
        gpu.bind_pass();
        if let Some(open) = &mut gpu.pass {
            open.state.forget();
        }
        Ok(())
    }

    fn end_pass(&mut self) -> Result<(), GpuError> {
        let pass = self.pass.take().ok_or_else(|| no_pass("the end of a pass"))?;
        #[cfg(feature = "bench")]
        if let Some(timer) = &mut self.timer {
            // The pass has the context current.
            timer.end(self.context.gl());
        }
        if !pass.discards.is_empty() {
            self.current(|gpu| {
                let (gl, state) = gpu.context.parts();
                state.bind_framebuffer(gl, pass.framebuffer);
                // SAFETY: the context is current and has the call, and the
                // framebuffer bound has the attachments.
                unsafe { gl.invalidate_framebuffer(glow::FRAMEBUFFER, &pass.discards) };
            });
        }
        for &(id, owned) in &pass.destroyed {
            self.delete_texture(id, owned);
        }
        // Ends `begin_pass`'s.
        self.context.done_current();
        Ok(())
    }

    /// Has GL run the commands so far, which with `wait` blocks until it
    /// has.
    fn flush(&mut self, wait: bool) -> Result<(), GpuError> {
        log_gpu_identifier(&self.renderer);
        if self.pass.is_some() {
            return Err(open_pass("a flush"));
        }
        self.current(|gpu| {
            if wait {
                // SAFETY: the context is current.
                unsafe { gpu.context.gl().finish() };
            }
            #[cfg(feature = "bench")]
            if let Some(timer) = &mut gpu.timer {
                timer.collect(gpu.context.gl());
            }
        });
        Ok(())
    }

    fn read_texture(&mut self, texture: TextureId, region: TextureRegion) -> Result<ReadbackId, GpuError> {
        if self.pass.is_some() {
            return Err(open_pass("a readback"));
        }
        let readback = {
            let (_, info) = self.lookup();
            validation::check_readback(info(texture), region)?
        };
        let entry = self.textures.get(texture).ok_or(GpuError::UnknownId("texture"))?;
        let height = entry.size.height;
        let red = match readback.format {
            TextureFormat::Rgba8Unorm | TextureFormat::Rgba8UnormSrgb => false,
            TextureFormat::R8Unorm => true,
            TextureFormat::A8Unorm if self.desktop => true,
            format => return Err(GpuError::Unsupported(format!("reading {format:?} texels back"))),
        };
        let rgba = self.current(|gpu| {
            let framebuffer = gpu.framebuffer_of(Some(texture), None, "readback")?;
            let (gl, state, bytes) = gpu.context.parts_with_bytes();
            state.bind_framebuffer(gl, framebuffer);
            // On macOS VMs (AppleParavirtDevice), ANGLE's Metal backend can
            // return zeroed pixels when reading from a color-only readback FBO
            // immediately after drawing to a separate FBO without a finish.
            #[cfg(target_os = "macos")]
            // SAFETY: the context is current.
            unsafe {
                gl.finish();
            }
            // GL records an error instead of failing a call, and a failed
            // read leaves the zeros `read_pixels` starts with, which look like
            // a blank frame. Errors recorded before the read belong to other
            // calls: they're logged, so that what follows is the read's.
            for error in take_errors(gl) {
                tracing::error!(target: log_target::GRAPHICS_BACKEND, error = %format_args!("{error:#x}"), "OpenGL error before a readback");
            }
            let rgba = read_pixels((gl, state, bytes), height, region);
            if let Some(error) = take_errors(gl).next() {
                return Err(GpuError::Invalid(format!("reading the texture back failed (GL error {error:#x})")));
            }
            // Reading the pixels waited for the passes before it.
            #[cfg(feature = "bench")]
            if let Some(timer) = &mut gpu.timer {
                timer.collect(gl);
            }
            Ok::<_, GpuError>(rgba)
        })?;
        let texels = if red { rgba.as_chunks::<4>().0.iter().map(|&[red, ..]| red).collect() } else { rgba };
        Ok(self.readbacks.insert(texels))
    }

    fn take_readback(&mut self, readback: ReadbackId, _wait: bool) -> Result<Option<Vec<u8>>, GpuError> {
        self.readbacks.take(readback).map(Some)
    }
}

impl Drop for GlGpu {
    /// Deletes the backend's objects.
    fn drop(&mut self) {
        // An open pass has the context current already.
        let destroyed = if let Some(pass) = self.pass.take() {
            pass.destroyed
        } else {
            self.context.make_current();
            Vec::new()
        };
        let (gl, state) = self.context.parts();
        let textures = self.textures.drain().map(|(_, texture)| texture.object.owned());
        let buffers = self.buffers.drain().filter_map(|(_, buffer)| match buffer.object {
            BufferObject::Buffer(object) => Some(object),
            BufferObject::Elements(_) => None,
        });
        for buffer in buffers.chain(self.elements.drain().filter_map(|(_, elements)| elements.object)) {
            delete_buffer(gl, state, buffer);
        }
        for (_, program) in self.shaders.drain() {
            delete_program(gl, state, program.object);
        }
        for (_, geometry) in self.geometries.drain() {
            delete_vertex_arrays(gl, state, &geometry);
        }
        #[cfg(feature = "bench")]
        if let Some(timer) = &mut self.timer {
            timer.destroy(gl);
        }
        // SAFETY: the context is current, and the objects are alive and
        // only this backend's.
        unsafe {
            for name in destroyed.into_iter().map(|(_, owned)| owned).chain(textures).flatten() {
                state.forget_texture(name);
                gl.delete_texture(name);
            }
            for (_, sampler) in self.samplers.drain() {
                for object in [Some(sampler.object), sampler.unmipmapped].into_iter().flatten() {
                    state.forget_sampler(object);
                    gl.delete_sampler(object);
                }
            }
            for &framebuffer in self.framebuffers.values() {
                state.forget_framebuffer(framebuffer);
                gl.delete_framebuffer(framebuffer);
            }
            if let Some(vertex_array) = self.vertex_array {
                state.forget_vertex_array(vertex_array);
                gl.delete_vertex_array(vertex_array);
            }
        }
        // Ends this call's, or `begin_pass`'s.
        self.context.done_current();
    }
}

/// A [`GlGpu`] with its context current until it drops
/// ([`GlGpu::enter`]).
pub(crate) struct CurrentGpu<'a>(&'a mut GlGpu);

impl Deref for CurrentGpu<'_> {
    type Target = GlGpu;

    fn deref(&self) -> &GlGpu {
        self.0
    }
}

impl DerefMut for CurrentGpu<'_> {
    fn deref_mut(&mut self) -> &mut GlGpu {
        self.0
    }
}

impl Drop for CurrentGpu<'_> {
    fn drop(&mut self) {
        self.0.context.done_current();
    }
}

/// The value of the pixel store parameter `name`, a flag or an enum, as
/// `pixelStorei` takes it.
#[cfg(target_family = "wasm")]
fn unpack_parameter(webgl2: &web_sys::WebGl2RenderingContext, name: u32) -> Option<i32> {
    let value = webgl2.get_parameter(name).ok()?;
    value.as_bool().map(i32::from).or_else(|| value.as_f64().map(|value| value as i32))
}
