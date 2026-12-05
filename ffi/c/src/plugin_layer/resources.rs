//! Renderer-thread GPU resources, meshes, ground heights, and draw group host
//! calls for plugin layers.

use core::ffi::c_void;

use glam::Vec2;
use mln_engine::draw::ground::{GroundHeights, height_binding};
use mln_engine::draw::{
    AfterGpu, Composite, Depth, Draw, DrawRange, Draws, GpuEnd, Group, IndexBuffer, LendAt, Mesh, MeshDesc, Resources,
    Target, Texture, Textures, Uniforms, VertexAttribute, VertexBinding, VertexBuffer,
};
use mln_engine::layer::binders::PaintAttributes;
use mln_engine::layer::dynamic::{DynamicPrepareCx, DynamicTileCx};
use mln_gfx::color_mode::{BlendFunction, ColorMode, LinearBlend, Mask};
use mln_gfx::cull_face_mode::CullFaceMode;
use mln_gfx::draw_mode::DrawMode;
use mln_gfx::gfx_types::DrawModeType;
use mln_gfx::gpu::TextureFormat;
use mln_gfx::shaders::bindings::MAX_TEXTURES;
use mln_gfx::shaders::program::Program;
use mln_gfx::texture2d::SamplerState;
use mln_gfx::types::{
    ColorBlendFactorType, CullFaceSideType, CullFaceWindingType, DepthMaskType, TextureChannelDataType,
    TextureFilterType, TextureWrapType,
};
use mln_gfx::{Rgba, Size};
use mln_style::types::LayerBlendType;

use crate::abi::read_sized;
use crate::buffer;
use crate::callback::UserData;
use crate::error::Error;
use crate::generated::types::{
    MLN_PLUGIN_BLEND_EQUATION_ADD, MLN_PLUGIN_BLEND_EQUATION_REPLACE, MLN_PLUGIN_BLEND_EQUATION_REVERSE_SUBTRACT,
    MLN_PLUGIN_BLEND_EQUATION_SUBTRACT, MLN_PLUGIN_BLEND_FACTOR_CONSTANT_ALPHA, MLN_PLUGIN_BLEND_FACTOR_CONSTANT_COLOR,
    MLN_PLUGIN_BLEND_FACTOR_DST_ALPHA, MLN_PLUGIN_BLEND_FACTOR_DST_COLOR, MLN_PLUGIN_BLEND_FACTOR_ONE,
    MLN_PLUGIN_BLEND_FACTOR_ONE_MINUS_CONSTANT_ALPHA, MLN_PLUGIN_BLEND_FACTOR_ONE_MINUS_CONSTANT_COLOR,
    MLN_PLUGIN_BLEND_FACTOR_ONE_MINUS_DST_ALPHA, MLN_PLUGIN_BLEND_FACTOR_ONE_MINUS_DST_COLOR,
    MLN_PLUGIN_BLEND_FACTOR_ONE_MINUS_SRC_ALPHA, MLN_PLUGIN_BLEND_FACTOR_ONE_MINUS_SRC_COLOR,
    MLN_PLUGIN_BLEND_FACTOR_SRC_ALPHA, MLN_PLUGIN_BLEND_FACTOR_SRC_ALPHA_SATURATE, MLN_PLUGIN_BLEND_FACTOR_SRC_COLOR,
    MLN_PLUGIN_BLEND_FACTOR_ZERO, MLN_PLUGIN_COLOR_MODE_ADDITIVE, MLN_PLUGIN_COLOR_MODE_ALPHA_BLENDED,
    MLN_PLUGIN_COLOR_MODE_CUSTOM, MLN_PLUGIN_COLOR_MODE_DISABLED, MLN_PLUGIN_COLOR_MODE_UNBLENDED,
    MLN_PLUGIN_CULL_FACE_BACK, MLN_PLUGIN_CULL_FACE_FRONT, MLN_PLUGIN_CULL_FACE_FRONT_AND_BACK,
    MLN_PLUGIN_CULL_FACE_WINDING_CCW, MLN_PLUGIN_CULL_FACE_WINDING_CW, MLN_PLUGIN_DEPTH_MODE_LAYER,
    MLN_PLUGIN_DEPTH_MODE_OFF, MLN_PLUGIN_DEPTH_MODE_VOLUME, MLN_PLUGIN_DRAW_MODE_LINE_LOOP,
    MLN_PLUGIN_DRAW_MODE_LINE_STRIP, MLN_PLUGIN_DRAW_MODE_LINES, MLN_PLUGIN_DRAW_MODE_POINTS,
    MLN_PLUGIN_DRAW_MODE_TRIANGLE_FAN, MLN_PLUGIN_DRAW_MODE_TRIANGLE_STRIP, MLN_PLUGIN_DRAW_MODE_TRIANGLES,
    MLN_PLUGIN_GPU_END_COMPLETED, MLN_PLUGIN_GPU_END_CONTEXT_LOST, MLN_PLUGIN_LAYER_BLEND_COLOR,
    MLN_PLUGIN_LAYER_BLEND_COLOR_BURN, MLN_PLUGIN_LAYER_BLEND_COLOR_DODGE, MLN_PLUGIN_LAYER_BLEND_DARKEN,
    MLN_PLUGIN_LAYER_BLEND_DIFFERENCE, MLN_PLUGIN_LAYER_BLEND_EXCLUSION, MLN_PLUGIN_LAYER_BLEND_HARD_LIGHT,
    MLN_PLUGIN_LAYER_BLEND_HUE, MLN_PLUGIN_LAYER_BLEND_LIGHTEN, MLN_PLUGIN_LAYER_BLEND_LUMINOSITY,
    MLN_PLUGIN_LAYER_BLEND_MULTIPLY, MLN_PLUGIN_LAYER_BLEND_NORMAL, MLN_PLUGIN_LAYER_BLEND_OVERLAY,
    MLN_PLUGIN_LAYER_BLEND_PLUS_LIGHTER, MLN_PLUGIN_LAYER_BLEND_SATURATION, MLN_PLUGIN_LAYER_BLEND_SCREEN,
    MLN_PLUGIN_LAYER_BLEND_SOFT_LIGHT, MLN_PLUGIN_LEND_AT_BEFORE_PASSES, MLN_PLUGIN_LEND_AT_PASS,
    MLN_PLUGIN_TEXTURE_CHANNEL_FLOAT, MLN_PLUGIN_TEXTURE_CHANNEL_HALF_FLOAT, MLN_PLUGIN_TEXTURE_CHANNEL_UNSIGNED_BYTE,
    MLN_PLUGIN_TEXTURE_FILTER_LINEAR, MLN_PLUGIN_TEXTURE_FILTER_NEAREST, MLN_PLUGIN_TEXTURE_FORMAT_A8_UNORM,
    MLN_PLUGIN_TEXTURE_FORMAT_R8_UNORM, MLN_PLUGIN_TEXTURE_FORMAT_R16_FLOAT, MLN_PLUGIN_TEXTURE_FORMAT_R32_FLOAT,
    MLN_PLUGIN_TEXTURE_FORMAT_RGBA8_UNORM, MLN_PLUGIN_TEXTURE_FORMAT_RGBA16_FLOAT,
    MLN_PLUGIN_TEXTURE_FORMAT_RGBA32_FLOAT, MLN_PLUGIN_TEXTURE_WRAP_CLAMP, MLN_PLUGIN_TEXTURE_WRAP_REPEAT,
    mln_buffer_view, mln_plugin_after_gpu, mln_plugin_blend_factor, mln_plugin_color, mln_plugin_color_mode,
    mln_plugin_composite, mln_plugin_cull_face_mode, mln_plugin_draw_group, mln_plugin_draw_mode_type,
    mln_plugin_draw_options, mln_plugin_draws, mln_plugin_frame, mln_plugin_gpu_end_handler, mln_plugin_ground_heights,
    mln_plugin_index_buffer, mln_plugin_layer_blend, mln_plugin_lend_at, mln_plugin_mesh, mln_plugin_mesh_desc,
    mln_plugin_paint_attributes, mln_plugin_point_i16, mln_plugin_program, mln_plugin_projection_ubo,
    mln_plugin_resources, mln_plugin_sampler_state, mln_plugin_target, mln_plugin_texture,
    mln_plugin_texture_channel_type, mln_plugin_texture_format, mln_plugin_vertex_binding, mln_plugin_vertex_buffer,
    mln_status, mln_tile_id, mln_user_data_release,
};
use crate::plugin_layer::context::{CFrame, projection_ubo_from_c};
use crate::plugin_layer::program::{
    resolve as resolve_program, resolve_attribute_name, resolve_uniform_block, to_attribute_format,
};
use crate::plugin_layer::{
    arg, arg_mut, out, overscaled_tile_id, status_call, to_projection_variant, unwrapped_tile_id, value_call,
};

// ---------------------------------------------------------------------------
// Opaque wrapper types
// ---------------------------------------------------------------------------

type ResourcesAccess = unsafe fn(*mut c_void, &mut dyn FnMut(&mut Resources<'_>));

/// Stable handle to the enclosing `DynamicTileCx` or `DynamicPrepareCx`'s
/// `Resources` field.
///
/// Accessed only through `&CResources` (`as_ref()`), reborrowing `&mut Resources`
/// exclusively for the duration of each synchronous FFI call from the parent
/// context's raw `SharedReadWrite` pointer. Caching `mln_plugin_resources*`
/// across sibling `prepare_cx_*` calls never aliases or invalidates the pointer.
pub(crate) struct CResources {
    owner: *mut c_void,
    access: ResourcesAccess,
}

impl CResources {
    pub(crate) fn from_tile_cx(cx: *mut DynamicTileCx<'_, '_>) -> Self {
        unsafe fn access_tile(owner: *mut c_void, f: &mut dyn FnMut(&mut Resources<'_>)) {
            // SAFETY: `owner` is the `SharedReadWrite` raw pointer to the live
            // `DynamicTileCx`, borrowed exclusively only for this synchronous call.
            let cx = unsafe { &mut *owner.cast::<DynamicTileCx<'_, '_>>() };
            f(&mut cx.res);
        }
        Self { owner: cx.cast(), access: access_tile }
    }

    pub(crate) fn from_prepare_cx(cx: *mut DynamicPrepareCx<'_, '_>) -> Self {
        unsafe fn access_prepare(owner: *mut c_void, f: &mut dyn FnMut(&mut Resources<'_>)) {
            // SAFETY: `owner` is the `SharedReadWrite` raw pointer to the live
            // `DynamicPrepareCx`, borrowed exclusively only for this synchronous call.
            let cx = unsafe { &mut *owner.cast::<DynamicPrepareCx<'_, '_>>() };
            f(&mut cx.res);
        }
        Self { owner: cx.cast(), access: access_prepare }
    }

    pub(crate) fn with_result<R>(&self, f: impl FnOnce(&mut Resources<'_>) -> Result<R, Error>) -> Result<R, Error> {
        let mut f = Some(f);
        let mut out: Result<R, Error> = Err(Error::failed("internal: resources callback did not execute"));
        // SAFETY: `self.owner` lives for the enclosing synchronous `create_tile` or `prepare` call.
        unsafe {
            (self.access)(self.owner, &mut |res| {
                if let Some(call) = f.take() {
                    out = call(res);
                }
            });
        }
        out
    }

    pub(crate) fn with_default<R>(&self, default: R, f: impl FnOnce(&mut Resources<'_>) -> R) -> R {
        let mut f = Some(f);
        let mut out = default;
        // SAFETY: `self.owner` lives for the enclosing synchronous `create_tile` or `prepare` call.
        unsafe {
            (self.access)(self.owner, &mut |res| {
                if let Some(call) = f.take() {
                    out = call(res);
                }
            });
        }
        out
    }
}

enum DrawGroupTarget {
    Main,
    Offscreen(Target),
}

pub(crate) struct CDraws<'a> {
    /// Raw pointer derived once from `&mut Draws` for the synchronous `prepare`
    /// call so borrowed `CDrawGroup` wrappers can resolve groups on demand
    /// without aliasing `&mut Draws`.
    inner: *mut Draws,
    /// Stable heap-allocated handles kept alive for the duration of `prepare`,
    /// stored as raw pointers so returning or re-finding a handle never moves a
    /// `Box` or invalidates previously handed-out `mln_plugin_draw_group*`.
    main_group: Option<*mut CDrawGroup>,
    target_groups: Vec<*mut CDrawGroup>,
    _marker: core::marker::PhantomData<&'a mut Draws>,
}

impl<'a> CDraws<'a> {
    pub(crate) fn new(draws: &'a mut Draws) -> Self {
        Self {
            inner: core::ptr::from_mut(draws),
            main_group: None,
            target_groups: Vec::new(),
            _marker: core::marker::PhantomData,
        }
    }

    fn main_group_ptr(&mut self) -> *mut CDrawGroup {
        let draws = self.inner;
        *self
            .main_group
            .get_or_insert_with(|| Box::into_raw(Box::new(CDrawGroup { draws, target: DrawGroupTarget::Main })))
    }

    fn target_group_ptr(&mut self, target: &Target) -> *mut CDrawGroup {
        // Ensure the target entry exists in `Draws` in first-request order.
        // SAFETY: `self.inner` lives for the enclosing synchronous `prepare` call.
        let _ = unsafe { (*self.inner).target(target) };
        if let Some(&existing) = self
            .target_groups
            .iter()
            // SAFETY: every pointer in `target_groups` was created by `Box::into_raw`
            // and remains alive and immutable until `CDraws` drops.
            .find(|&&ptr| matches!(unsafe { &(*ptr).target }, DrawGroupTarget::Offscreen(t) if t == target))
        {
            return existing;
        }
        let ptr = Box::into_raw(Box::new(CDrawGroup {
            draws: self.inner,
            target: DrawGroupTarget::Offscreen(target.clone()),
        }));
        self.target_groups.push(ptr);
        ptr
    }

    fn lend(&mut self, at: LendAt) {
        // SAFETY: `self.inner` lives for the enclosing synchronous `prepare` call.
        unsafe { (*self.inner).lend(at) };
    }
}

impl Drop for CDraws<'_> {
    fn drop(&mut self) {
        if let Some(ptr) = self.main_group.take() {
            // SAFETY: allocated by `Box::into_raw` in `main_group_ptr`.
            drop(unsafe { Box::from_raw(ptr) });
        }
        for ptr in self.target_groups.drain(..) {
            // SAFETY: allocated by `Box::into_raw` in `target_group_ptr`.
            drop(unsafe { Box::from_raw(ptr) });
        }
    }
}

pub(crate) struct CDrawGroup {
    draws: *mut Draws,
    target: DrawGroupTarget,
}

impl CDrawGroup {
    fn with_group<R>(&self, f: impl FnOnce(&mut Group) -> R) -> R {
        // SAFETY: `self.draws` lives for the enclosing synchronous `prepare` call,
        // and every C callback runs serially on the render thread.
        let draws = unsafe { &mut *self.draws };
        let group = match &self.target {
            DrawGroupTarget::Main => draws.main(),
            DrawGroupTarget::Offscreen(target) => draws.target(target),
        };
        f(group)
    }
}

pub(crate) struct CMesh {
    pub(crate) inner: Mesh,
}

pub(crate) struct CVertexBuffer {
    pub(crate) inner: VertexBuffer,
}

pub(crate) struct CIndexBuffer {
    pub(crate) inner: IndexBuffer,
}

pub(crate) struct CTexture {
    pub(crate) inner: Texture,
}

pub(crate) struct CTarget {
    pub(crate) inner: Target,
}

pub(crate) struct CPaintAttributes {
    pub(crate) inner: PaintAttributes,
}

pub(crate) struct CGroundHeights {
    pub(crate) inner: GroundHeights,
}

// ---------------------------------------------------------------------------
// Conversion helpers
// ---------------------------------------------------------------------------

fn to_blend_factor(f: mln_plugin_blend_factor) -> Result<ColorBlendFactorType, Error> {
    match f {
        MLN_PLUGIN_BLEND_FACTOR_ZERO => Ok(ColorBlendFactorType::Zero),
        MLN_PLUGIN_BLEND_FACTOR_ONE => Ok(ColorBlendFactorType::One),
        MLN_PLUGIN_BLEND_FACTOR_SRC_COLOR => Ok(ColorBlendFactorType::SrcColor),
        MLN_PLUGIN_BLEND_FACTOR_ONE_MINUS_SRC_COLOR => Ok(ColorBlendFactorType::OneMinusSrcColor),
        MLN_PLUGIN_BLEND_FACTOR_SRC_ALPHA => Ok(ColorBlendFactorType::SrcAlpha),
        MLN_PLUGIN_BLEND_FACTOR_ONE_MINUS_SRC_ALPHA => Ok(ColorBlendFactorType::OneMinusSrcAlpha),
        MLN_PLUGIN_BLEND_FACTOR_DST_ALPHA => Ok(ColorBlendFactorType::DstAlpha),
        MLN_PLUGIN_BLEND_FACTOR_ONE_MINUS_DST_ALPHA => Ok(ColorBlendFactorType::OneMinusDstAlpha),
        MLN_PLUGIN_BLEND_FACTOR_DST_COLOR => Ok(ColorBlendFactorType::DstColor),
        MLN_PLUGIN_BLEND_FACTOR_ONE_MINUS_DST_COLOR => Ok(ColorBlendFactorType::OneMinusDstColor),
        MLN_PLUGIN_BLEND_FACTOR_SRC_ALPHA_SATURATE => Ok(ColorBlendFactorType::SrcAlphaSaturate),
        MLN_PLUGIN_BLEND_FACTOR_CONSTANT_COLOR => Ok(ColorBlendFactorType::ConstantColor),
        MLN_PLUGIN_BLEND_FACTOR_ONE_MINUS_CONSTANT_COLOR => Ok(ColorBlendFactorType::OneMinusConstantColor),
        MLN_PLUGIN_BLEND_FACTOR_CONSTANT_ALPHA => Ok(ColorBlendFactorType::ConstantAlpha),
        MLN_PLUGIN_BLEND_FACTOR_ONE_MINUS_CONSTANT_ALPHA => Ok(ColorBlendFactorType::OneMinusConstantAlpha),
        _ => Err(Error::invalid_argument(format!("unknown mln_plugin_blend_factor {f}"))),
    }
}

fn to_color_mode(mode: mln_plugin_color_mode) -> Result<ColorMode, Error> {
    match mode.kind {
        MLN_PLUGIN_COLOR_MODE_ALPHA_BLENDED => Ok(ColorMode::alpha_blended()),
        MLN_PLUGIN_COLOR_MODE_UNBLENDED => Ok(ColorMode::unblended()),
        MLN_PLUGIN_COLOR_MODE_ADDITIVE => Ok(ColorMode::additive()),
        MLN_PLUGIN_COLOR_MODE_DISABLED => Ok(ColorMode::disabled()),
        MLN_PLUGIN_COLOR_MODE_CUSTOM => {
            let linear = || -> Result<LinearBlend, Error> {
                Ok(LinearBlend {
                    src_factor: to_blend_factor(mode.src_factor)?,
                    dst_factor: to_blend_factor(mode.dst_factor)?,
                })
            };
            let blend_function = match mode.equation {
                MLN_PLUGIN_BLEND_EQUATION_REPLACE => BlendFunction::Replace,
                MLN_PLUGIN_BLEND_EQUATION_ADD => BlendFunction::Add(linear()?),
                MLN_PLUGIN_BLEND_EQUATION_SUBTRACT => BlendFunction::Subtract(linear()?),
                MLN_PLUGIN_BLEND_EQUATION_REVERSE_SUBTRACT => BlendFunction::ReverseSubtract(linear()?),
                other => {
                    return Err(Error::invalid_argument(format!("unknown mln_plugin_blend_equation {other}")));
                }
            };
            let c = mode.blend_color;
            Ok(ColorMode {
                blend_function,
                blend_color: Rgba::new(c.r, c.g, c.b, c.a),
                mask: Mask { r: mode.mask_r, g: mode.mask_g, b: mode.mask_b, a: mode.mask_a },
            })
        }
        other => Err(Error::invalid_argument(format!("unknown mln_plugin_color_mode_kind {other}"))),
    }
}

fn to_cull_face_mode(mode: mln_plugin_cull_face_mode) -> Result<CullFaceMode, Error> {
    let side = match mode.side {
        MLN_PLUGIN_CULL_FACE_BACK => CullFaceSideType::Back,
        MLN_PLUGIN_CULL_FACE_FRONT => CullFaceSideType::Front,
        MLN_PLUGIN_CULL_FACE_FRONT_AND_BACK => CullFaceSideType::FrontAndBack,
        other => return Err(Error::invalid_argument(format!("unknown mln_plugin_cull_face_side {other}"))),
    };
    let winding = match mode.winding {
        MLN_PLUGIN_CULL_FACE_WINDING_CCW => CullFaceWindingType::CounterClockwise,
        MLN_PLUGIN_CULL_FACE_WINDING_CW => CullFaceWindingType::Clockwise,
        other => return Err(Error::invalid_argument(format!("unknown mln_plugin_cull_face_winding {other}"))),
    };
    Ok(CullFaceMode { enabled: mode.enabled, side, winding })
}

fn to_draw_mode(ty: mln_plugin_draw_mode_type, size: f32) -> Result<DrawMode, Error> {
    let size = if size > 0.0 { size } else { 1.0 };
    match ty {
        MLN_PLUGIN_DRAW_MODE_TRIANGLES => Ok(DrawMode::Triangles()),
        MLN_PLUGIN_DRAW_MODE_TRIANGLE_STRIP => Ok(DrawMode { kind: DrawModeType::TriangleStrip, size: 0.0 }),
        MLN_PLUGIN_DRAW_MODE_TRIANGLE_FAN => Ok(DrawMode { kind: DrawModeType::TriangleFan, size: 0.0 }),
        MLN_PLUGIN_DRAW_MODE_LINES => Ok(DrawMode { kind: DrawModeType::Lines, size }),
        MLN_PLUGIN_DRAW_MODE_LINE_LOOP => Ok(DrawMode { kind: DrawModeType::LineLoop, size }),
        MLN_PLUGIN_DRAW_MODE_LINE_STRIP => Ok(DrawMode { kind: DrawModeType::LineStrip, size }),
        MLN_PLUGIN_DRAW_MODE_POINTS => Ok(DrawMode { kind: DrawModeType::Points, size }),
        other => Err(Error::invalid_argument(format!("unknown mln_plugin_draw_mode_type {other}"))),
    }
}

fn to_texture_format(fmt: mln_plugin_texture_format) -> Result<TextureFormat, Error> {
    match fmt {
        MLN_PLUGIN_TEXTURE_FORMAT_RGBA8_UNORM => Ok(TextureFormat::Rgba8Unorm),
        MLN_PLUGIN_TEXTURE_FORMAT_R8_UNORM => Ok(TextureFormat::R8Unorm),
        MLN_PLUGIN_TEXTURE_FORMAT_A8_UNORM => Ok(TextureFormat::A8Unorm),
        MLN_PLUGIN_TEXTURE_FORMAT_R16_FLOAT => Ok(TextureFormat::R16Float),
        MLN_PLUGIN_TEXTURE_FORMAT_R32_FLOAT => Ok(TextureFormat::R32Float),
        MLN_PLUGIN_TEXTURE_FORMAT_RGBA16_FLOAT => Ok(TextureFormat::Rgba16Float),
        MLN_PLUGIN_TEXTURE_FORMAT_RGBA32_FLOAT => Ok(TextureFormat::Rgba32Float),
        other => Err(Error::invalid_argument(format!("unknown mln_plugin_texture_format {other}"))),
    }
}

pub(crate) fn to_channel_type(ty: mln_plugin_texture_channel_type) -> Result<TextureChannelDataType, Error> {
    match ty {
        MLN_PLUGIN_TEXTURE_CHANNEL_UNSIGNED_BYTE => Ok(TextureChannelDataType::UnsignedByte),
        MLN_PLUGIN_TEXTURE_CHANNEL_HALF_FLOAT => Ok(TextureChannelDataType::HalfFloat),
        MLN_PLUGIN_TEXTURE_CHANNEL_FLOAT => Ok(TextureChannelDataType::Float),
        other => Err(Error::invalid_argument(format!("unknown mln_plugin_texture_channel_type {other}"))),
    }
}

pub(crate) fn from_channel_type(ty: TextureChannelDataType) -> mln_plugin_texture_channel_type {
    match ty {
        TextureChannelDataType::UnsignedByte => MLN_PLUGIN_TEXTURE_CHANNEL_UNSIGNED_BYTE,
        TextureChannelDataType::HalfFloat => MLN_PLUGIN_TEXTURE_CHANNEL_HALF_FLOAT,
        TextureChannelDataType::Float => MLN_PLUGIN_TEXTURE_CHANNEL_FLOAT,
    }
}

fn to_sampler(s: mln_plugin_sampler_state) -> Result<SamplerState, Error> {
    let filter = match s.filter {
        MLN_PLUGIN_TEXTURE_FILTER_NEAREST => TextureFilterType::Nearest,
        MLN_PLUGIN_TEXTURE_FILTER_LINEAR => TextureFilterType::Linear,
        other => return Err(Error::invalid_argument(format!("unknown mln_plugin_texture_filter {other}"))),
    };
    let wrap_u = match s.wrap_u {
        MLN_PLUGIN_TEXTURE_WRAP_CLAMP => TextureWrapType::Clamp,
        MLN_PLUGIN_TEXTURE_WRAP_REPEAT => TextureWrapType::Repeat,
        other => return Err(Error::invalid_argument(format!("unknown mln_plugin_texture_wrap {other}"))),
    };
    let wrap_v = match s.wrap_v {
        MLN_PLUGIN_TEXTURE_WRAP_CLAMP => TextureWrapType::Clamp,
        MLN_PLUGIN_TEXTURE_WRAP_REPEAT => TextureWrapType::Repeat,
        other => return Err(Error::invalid_argument(format!("unknown mln_plugin_texture_wrap {other}"))),
    };
    Ok(SamplerState { filter, wrap_u, wrap_v, max_anisotropy: s.max_anisotropy.max(1), mipmapped: s.mipmapped })
}

fn to_layer_blend(blend: mln_plugin_layer_blend) -> Result<LayerBlendType, Error> {
    match blend {
        MLN_PLUGIN_LAYER_BLEND_NORMAL => Ok(LayerBlendType::Normal),
        MLN_PLUGIN_LAYER_BLEND_MULTIPLY => Ok(LayerBlendType::Multiply),
        MLN_PLUGIN_LAYER_BLEND_SCREEN => Ok(LayerBlendType::Screen),
        MLN_PLUGIN_LAYER_BLEND_OVERLAY => Ok(LayerBlendType::Overlay),
        MLN_PLUGIN_LAYER_BLEND_DARKEN => Ok(LayerBlendType::Darken),
        MLN_PLUGIN_LAYER_BLEND_LIGHTEN => Ok(LayerBlendType::Lighten),
        MLN_PLUGIN_LAYER_BLEND_COLOR_DODGE => Ok(LayerBlendType::ColorDodge),
        MLN_PLUGIN_LAYER_BLEND_COLOR_BURN => Ok(LayerBlendType::ColorBurn),
        MLN_PLUGIN_LAYER_BLEND_HARD_LIGHT => Ok(LayerBlendType::HardLight),
        MLN_PLUGIN_LAYER_BLEND_SOFT_LIGHT => Ok(LayerBlendType::SoftLight),
        MLN_PLUGIN_LAYER_BLEND_DIFFERENCE => Ok(LayerBlendType::Difference),
        MLN_PLUGIN_LAYER_BLEND_EXCLUSION => Ok(LayerBlendType::Exclusion),
        MLN_PLUGIN_LAYER_BLEND_HUE => Ok(LayerBlendType::Hue),
        MLN_PLUGIN_LAYER_BLEND_SATURATION => Ok(LayerBlendType::Saturation),
        MLN_PLUGIN_LAYER_BLEND_COLOR => Ok(LayerBlendType::Color),
        MLN_PLUGIN_LAYER_BLEND_LUMINOSITY => Ok(LayerBlendType::Luminosity),
        MLN_PLUGIN_LAYER_BLEND_PLUS_LIGHTER => Ok(LayerBlendType::PlusLighter),
        other => Err(Error::invalid_argument(format!("unknown mln_plugin_layer_blend {other}"))),
    }
}

/// Converts a C `mln_plugin_vertex_binding` into a Rust [`VertexBinding`],
/// resolving every attribute name against `program`'s declared `&'static str`
/// attributes (zero string leaks!).
///
/// # Safety
///
/// `binding` and its `attributes` array follow the header's contract.
unsafe fn convert_vertex_binding(
    program: &'static Program,
    binding: &mln_plugin_vertex_binding,
) -> Result<VertexBinding, Error> {
    // SAFETY: caller's contract.
    let buf = unsafe { arg::<CVertexBuffer>(binding.buffer, "vertex_binding.buffer must not be null") }?;
    if binding.stride == 0 {
        return Err(Error::invalid_argument("vertex_binding.stride must not be zero"));
    }
    if binding.attribute_count > 0 && binding.attributes.is_null() {
        return Err(Error::invalid_argument("vertex_binding.attributes is null with a nonzero attribute_count"));
    }
    // SAFETY: non-null when attribute_count > 0, and caller's contract.
    let raw_attrs = if binding.attribute_count == 0 {
        &[]
    } else {
        unsafe { core::slice::from_raw_parts(binding.attributes, binding.attribute_count) }
    };
    let mut attrs = Vec::with_capacity(raw_attrs.len());
    for raw in raw_attrs {
        // SAFETY: caller's contract.
        let name = unsafe { buffer::text(raw.name, "vertex_attribute.name") }?;
        let static_name = resolve_attribute_name(program, name)?;
        let format = to_attribute_format(raw.format)?;
        attrs.push(VertexAttribute { name: static_name, format, offset: raw.offset });
    }
    Ok(VertexBinding::new(&buf.inner, binding.stride, attrs).starting_at(binding.first_vertex))
}

/// # Safety
///
/// `options` is null or points to a readable sized `mln_plugin_draw_options`.
unsafe fn read_draw_options(options: *const mln_plugin_draw_options) -> Result<Draw, Error> {
    if options.is_null() {
        return Ok(Draw::DEFAULT);
    }
    // SAFETY: caller's contract.
    let opts = unsafe { read_sized(options) }?;
    let mask = if opts.depth_write { DepthMaskType::ReadWrite } else { DepthMaskType::ReadOnly };
    let depth = match opts.depth_mode {
        MLN_PLUGIN_DEPTH_MODE_LAYER => Depth::Layer { sub_layer: opts.sub_layer, mask },
        MLN_PLUGIN_DEPTH_MODE_OFF => Depth::Off,
        MLN_PLUGIN_DEPTH_MODE_VOLUME => Depth::Volume { mask },
        other => return Err(Error::invalid_argument(format!("unknown mln_plugin_depth_mode {other}"))),
    };
    Ok(Draw { order: opts.order, opaque: opts.opaque, depth, clip: opts.clip })
}

// ---------------------------------------------------------------------------
// Resources host calls
// ---------------------------------------------------------------------------

/// `mln_plugin_resources_create_vertices()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_resources_create_vertices(
    res: *mut mln_plugin_resources,
    bytes: mln_buffer_view,
    vertex_count: usize,
    stride: u32,
    out_buffer: *mut *mut mln_plugin_vertex_buffer,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let res = unsafe { arg::<CResources>(res, "res must not be null") }?;
        // SAFETY: caller's contract.
        let out_buffer = unsafe { out(out_buffer, "out_buffer must not be null") }?;
        if stride == 0 {
            return Err(Error::invalid_argument("stride must not be zero"));
        }
        // SAFETY: caller's contract.
        let data = unsafe { buffer::bytes(bytes, "bytes") }?;
        let expected = vertex_count
            .checked_mul(stride as usize)
            .ok_or_else(|| Error::invalid_argument("vertex_count * stride overflow"))?;
        if data.len() != expected {
            return Err(Error::invalid_argument(format!(
                "vertex bytes length {} does not match vertex_count ({vertex_count}) * stride ({stride})",
                data.len()
            )));
        }
        let buf = res.with_result(|r| Ok(r.vertices(data)))?;
        out_buffer.write(Box::into_raw(Box::new(CVertexBuffer { inner: buf })).cast());
        Ok(())
    })
}

/// `mln_plugin_resources_create_dynamic_vertices()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_resources_create_dynamic_vertices(
    res: *mut mln_plugin_resources,
    bytes: mln_buffer_view,
    vertex_count: usize,
    stride: u32,
    out_buffer: *mut *mut mln_plugin_vertex_buffer,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let res = unsafe { arg::<CResources>(res, "res must not be null") }?;
        // SAFETY: caller's contract.
        let out_buffer = unsafe { out(out_buffer, "out_buffer must not be null") }?;
        if stride == 0 {
            return Err(Error::invalid_argument("stride must not be zero"));
        }
        // SAFETY: caller's contract.
        let data = unsafe { buffer::bytes(bytes, "bytes") }?;
        let expected = vertex_count
            .checked_mul(stride as usize)
            .ok_or_else(|| Error::invalid_argument("vertex_count * stride overflow"))?;
        if data.len() != expected {
            return Err(Error::invalid_argument(format!(
                "vertex bytes length {} does not match vertex_count ({vertex_count}) * stride ({stride})",
                data.len()
            )));
        }
        let buf = res.with_result(|r| Ok(r.dynamic_vertices(data)))?;
        out_buffer.write(Box::into_raw(Box::new(CVertexBuffer { inner: buf })).cast());
        Ok(())
    })
}

/// `mln_plugin_resources_update_vertices()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_resources_update_vertices(
    res: *mut mln_plugin_resources,
    buf: *const mln_plugin_vertex_buffer,
    bytes: mln_buffer_view,
) -> bool {
    value_call(false, || {
        // SAFETY: caller's contract.
        let Some(res) = (unsafe { res.cast::<CResources>().as_ref() }) else {
            return false;
        };
        // SAFETY: caller's contract.
        let Some(buf) = (unsafe { buf.cast::<CVertexBuffer>().as_ref() }) else {
            return false;
        };
        // SAFETY: caller's contract.
        let Ok(data) = (unsafe { buffer::bytes(bytes, "bytes") }) else {
            return false;
        };
        res.with_default(false, |r| r.update_vertices(&buf.inner, data))
    })
}

/// `mln_plugin_resources_create_indexes()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_resources_create_indexes(
    res: *mut mln_plugin_resources,
    indexes: *const u16,
    index_count: usize,
    out_buffer: *mut *mut mln_plugin_index_buffer,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let res = unsafe { arg::<CResources>(res, "res must not be null") }?;
        // SAFETY: caller's contract.
        let out_buffer = unsafe { out(out_buffer, "out_buffer must not be null") }?;
        if index_count > 0 && indexes.is_null() {
            return Err(Error::invalid_argument("indexes is null with a nonzero index_count"));
        }
        // SAFETY: non-null when index_count > 0, and caller's contract.
        let slice = if index_count == 0 { &[] } else { unsafe { core::slice::from_raw_parts(indexes, index_count) } };
        let buf = res.with_result(|r| Ok(r.indexes(slice)))?;
        out_buffer.write(Box::into_raw(Box::new(CIndexBuffer { inner: buf })).cast());
        Ok(())
    })
}

/// `mln_plugin_resources_quad_indexes()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_resources_quad_indexes(
    res: *mut mln_plugin_resources,
    out_buffer: *mut *mut mln_plugin_index_buffer,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let res = unsafe { arg::<CResources>(res, "res must not be null") }?;
        // SAFETY: caller's contract.
        let out_buffer = unsafe { out(out_buffer, "out_buffer must not be null") }?;
        let buf = res.with_result(|r| Ok(r.quad_indexes()))?;
        out_buffer.write(Box::into_raw(Box::new(CIndexBuffer { inner: buf })).cast());
        Ok(())
    })
}

/// `mln_plugin_resources_create_texture()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_resources_create_texture(
    res: *mut mln_plugin_resources,
    format: mln_plugin_texture_format,
    sampler: mln_plugin_sampler_state,
    out_texture: *mut *mut mln_plugin_texture,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let res = unsafe { arg::<CResources>(res, "res must not be null") }?;
        // SAFETY: caller's contract.
        let out_texture = unsafe { out(out_texture, "out_texture must not be null") }?;
        let fmt = to_texture_format(format)?;
        let samp = to_sampler(sampler)?;
        let tex = res.with_result(|r| Ok(r.texture(fmt, samp)))?;
        out_texture.write(Box::into_raw(Box::new(CTexture { inner: tex })).cast());
        Ok(())
    })
}

/// `mln_plugin_resources_write_texture()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_resources_write_texture(
    res: *mut mln_plugin_resources,
    texture: *const mln_plugin_texture,
    data: mln_buffer_view,
    width: u32,
    height: u32,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let res = unsafe { arg::<CResources>(res, "res must not be null") }?;
        // SAFETY: caller's contract.
        let texture = unsafe { arg::<CTexture>(texture, "texture must not be null") }?;
        // SAFETY: caller's contract.
        let bytes = unsafe { buffer::bytes(data, "data") }?;
        res.with_result(|r| {
            r.write_texture(&texture.inner, bytes, Size::new(width, height))
                .map_err(|e| Error::failed(format!("write_texture failed: {e}")))
        })
    })
}

/// `mln_plugin_resources_write_texture_region()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_resources_write_texture_region(
    res: *mut mln_plugin_resources,
    texture: *const mln_plugin_texture,
    data: mln_buffer_view,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let res = unsafe { arg::<CResources>(res, "res must not be null") }?;
        // SAFETY: caller's contract.
        let texture = unsafe { arg::<CTexture>(texture, "texture must not be null") }?;
        // SAFETY: caller's contract.
        let bytes = unsafe { buffer::bytes(data, "data") }?;
        res.with_result(|r| {
            r.write_texture_region(&texture.inner, bytes, x, y, Size::new(width, height))
                .map_err(|e| Error::failed(format!("write_texture_region failed: {e}")))
        })
    })
}

/// `mln_plugin_texture_clone()`.
///
/// # Safety
///
/// `texture` is null or a valid owned handle pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_texture_clone(
    texture: *const mln_plugin_texture,
) -> *mut mln_plugin_texture {
    value_call(core::ptr::null_mut(), || {
        // SAFETY: caller's contract.
        let Some(texture) = (unsafe { texture.cast::<CTexture>().as_ref() }) else {
            return core::ptr::null_mut();
        };
        Box::into_raw(Box::new(CTexture { inner: texture.inner.clone() })).cast()
    })
}

/// `mln_plugin_texture_id()`.
///
/// # Safety
///
/// `texture` is null or a valid owned handle pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_texture_id(texture: *const mln_plugin_texture) -> u64 {
    value_call(0, || {
        // SAFETY: caller's contract.
        let Some(texture) = (unsafe { texture.cast::<CTexture>().as_ref() }) else {
            return 0;
        };
        texture.inner.id()
    })
}

/// `mln_plugin_resources_create_target()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_resources_create_target(
    res: *mut mln_plugin_resources,
    width: u32,
    height: u32,
    channel_type: mln_plugin_texture_channel_type,
    clear_color: mln_plugin_color,
    out_target: *mut *mut mln_plugin_target,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let res = unsafe { arg::<CResources>(res, "res must not be null") }?;
        // SAFETY: caller's contract.
        let out_target = unsafe { out(out_target, "out_target must not be null") }?;
        let ch = to_channel_type(channel_type)?;
        let clear = Rgba::new(clear_color.r, clear_color.g, clear_color.b, clear_color.a);
        let target = res.with_result(|r| Ok(r.target(Size::new(width, height), ch, clear)))?;
        out_target.write(Box::into_raw(Box::new(CTarget { inner: target })).cast());
        Ok(())
    })
}

/// `mln_plugin_target_texture()`.
///
/// # Safety
///
/// `target` is null or a valid owned handle pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_target_texture(target: *const mln_plugin_target) -> *mut mln_plugin_texture {
    value_call(core::ptr::null_mut(), || {
        // SAFETY: caller's contract.
        let Some(target) = (unsafe { target.cast::<CTarget>().as_ref() }) else {
            return core::ptr::null_mut();
        };
        Box::into_raw(Box::new(CTexture { inner: target.inner.texture().clone() })).cast()
    })
}

/// `mln_plugin_target_set_size()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_target_set_size(
    target: *const mln_plugin_target,
    res: *mut mln_plugin_resources,
    width: u32,
    height: u32,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let target = unsafe { arg::<CTarget>(target, "target must not be null") }?;
        // SAFETY: caller's contract.
        let res = unsafe { arg::<CResources>(res, "res must not be null") }?;
        res.with_result(|r| {
            target.inner.set_size(r, Size::new(width, height));
            Ok(())
        })
    })
}

/// `mln_plugin_target_holds()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_target_holds(
    target: *const mln_plugin_target,
    res: *const mln_plugin_resources,
) -> bool {
    value_call(false, || {
        // SAFETY: caller's contract.
        let Some(target) = (unsafe { target.cast::<CTarget>().as_ref() }) else {
            return false;
        };
        // SAFETY: caller's contract.
        let Some(res) = (unsafe { res.cast::<CResources>().as_ref() }) else {
            return false;
        };
        res.with_result(|r| Ok(target.inner.holds(r))).unwrap_or(false)
    })
}

/// `mln_plugin_resources_create_mesh()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_resources_create_mesh(
    res: *mut mln_plugin_resources,
    desc: *const mln_plugin_mesh_desc,
    out_mesh: *mut *mut mln_plugin_mesh,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let res = unsafe { arg::<CResources>(res, "res must not be null") }?;
        // SAFETY: caller's contract.
        let out_mesh = unsafe { out(out_mesh, "out_mesh must not be null") }?;
        // SAFETY: caller's contract.
        let desc = unsafe { read_sized(desc) }?;
        let program = resolve_program(desc.program)?;
        let variant = to_projection_variant(desc.projection_variant)?;
        let color_mode = to_color_mode(desc.color_mode)?;
        let cull_face_mode = to_cull_face_mode(desc.cull_face_mode)?;
        let mode = to_draw_mode(desc.draw_mode_type, desc.draw_mode_size)?;

        // SAFETY: caller's contract.
        let indexes = unsafe { arg::<CIndexBuffer>(desc.indexes, "mesh_desc.indexes must not be null") }?;

        // Build vertex bindings (resolving attribute names against `program`!).
        if desc.vertex_binding_count > 0 && desc.vertex_bindings.is_null() {
            return Err(Error::invalid_argument("mesh_desc.vertex_bindings is null with a nonzero count"));
        }
        // SAFETY: non-null when count > 0, and caller's contract.
        let raw_vb = if desc.vertex_binding_count == 0 {
            &[]
        } else {
            unsafe { core::slice::from_raw_parts(desc.vertex_bindings, desc.vertex_binding_count) }
        };
        let mut vertices = Vec::with_capacity(raw_vb.len() + 1);
        for b in raw_vb {
            // SAFETY: caller's contract.
            vertices.push(unsafe { convert_vertex_binding(program, b) }?);
        }

        // Build optional instance bindings.
        let mut instances = if desc.instance_binding_count == 0 {
            None
        } else {
            if desc.instance_bindings.is_null() {
                return Err(Error::invalid_argument("mesh_desc.instance_bindings is null with a nonzero count"));
            }
            // SAFETY: non-null and caller's contract.
            let raw_ib = unsafe { core::slice::from_raw_parts(desc.instance_bindings, desc.instance_binding_count) };
            let mut inst = Vec::with_capacity(raw_ib.len() + 1);
            for b in raw_ib {
                // SAFETY: caller's contract.
                inst.push(unsafe { convert_vertex_binding(program, b) }?);
            }
            Some(inst)
        };

        // Merge optional paint attributes (both uniforms and vertex/instance binding).
        let mut uniforms = Uniforms::default();
        if let Some(paint) = unsafe { desc.paint_attributes.cast::<CPaintAttributes>().as_ref() } {
            uniforms = paint.inner.uniforms;
            if let Some(ref paint_binding) = paint.inner.vertices {
                if let Some(ref mut inst) = instances {
                    inst.push(paint_binding.clone());
                } else {
                    vertices.push(paint_binding.clone());
                }
            }
        }

        // Build shader key and apply any extra defines.
        let mut shader = res.with_result(|r| Ok(r.shader_key(program, uniforms, variant)))?;
        if desc.extra_define_count > 0 {
            if desc.extra_defines.is_null() {
                return Err(Error::invalid_argument("mesh_desc.extra_defines is null with a nonzero count"));
            }
            // SAFETY: non-null and caller's contract.
            let defines = unsafe { core::slice::from_raw_parts(desc.extra_defines, desc.extra_define_count) };
            for &d in defines {
                // SAFETY: caller's contract.
                let define = unsafe { buffer::text(d, "extra_define") }?;
                if !define.is_empty() {
                    shader = shader.with_define(define);
                }
            }
        }

        // Read draw ranges.
        if desc.range_count > 0 && desc.ranges.is_null() {
            return Err(Error::invalid_argument("mesh_desc.ranges is null with a nonzero count"));
        }
        // SAFETY: non-null when range_count > 0, and caller's contract.
        let raw_ranges = if desc.range_count == 0 {
            &[]
        } else {
            unsafe { core::slice::from_raw_parts(desc.ranges, desc.range_count) }
        };
        let ranges: Vec<DrawRange> = raw_ranges
            .iter()
            .map(|r| DrawRange {
                first_index: r.first_index,
                index_count: r.index_count,
                base_vertex: r.base_vertex,
                first_instance: r.first_instance,
                instance_count: r.instance_count,
            })
            .collect();

        // Read optional textures.
        let mut textures = Textures::default();
        if desc.texture_count > MAX_TEXTURES {
            return Err(Error::invalid_argument(format!(
                "mesh_desc.texture_count ({}) exceeds maximum ({MAX_TEXTURES})",
                desc.texture_count
            )));
        }
        if desc.texture_count > 0 {
            if desc.textures.is_null() {
                return Err(Error::invalid_argument("mesh_desc.textures is null with a nonzero count"));
            }
            // SAFETY: non-null and caller's contract.
            let raw_tex = unsafe { core::slice::from_raw_parts(desc.textures, desc.texture_count) };
            for (slot, &tex_ptr) in raw_tex.iter().enumerate() {
                // SAFETY: caller's contract.
                if let Some(tex) = unsafe { tex_ptr.cast::<CTexture>().as_ref() } {
                    textures[slot] = Some(tex.inner.clone());
                }
            }
        }

        let mesh = res.with_result(|r| {
            Ok(r.mesh(MeshDesc {
                shader,
                color_mode,
                cull_face_mode,
                mode,
                vertices,
                vertex_count: desc.vertex_count,
                instances,
                indexes: indexes.inner.clone(),
                ranges,
                textures,
            }))
        })?;
        out_mesh.write(Box::into_raw(Box::new(CMesh { inner: mesh })).cast());
        Ok(())
    })
}

/// `mln_plugin_mesh_seq()`.
///
/// # Safety
///
/// `mesh` is null or a valid owned handle pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_mesh_seq(mesh: *const mln_plugin_mesh) -> i64 {
    value_call(0, || {
        // SAFETY: caller's contract.
        unsafe { mesh.cast::<CMesh>().as_ref() }.map_or(0, |m| m.inner.seq())
    })
}

/// `mln_plugin_mesh_set_texture()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_mesh_set_texture(
    mesh: *const mln_plugin_mesh,
    res: *mut mln_plugin_resources,
    slot: u32,
    texture: *const mln_plugin_texture,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let mesh = unsafe { arg::<CMesh>(mesh, "mesh must not be null") }?;
        // SAFETY: caller's contract.
        let res = unsafe { arg::<CResources>(res, "res must not be null") }?;
        let slot = slot as usize;
        if slot >= MAX_TEXTURES {
            return Err(Error::invalid_argument(format!("texture slot {slot} exceeds maximum ({MAX_TEXTURES})")));
        }
        // SAFETY: caller's contract.
        let tex = unsafe { texture.cast::<CTexture>().as_ref() }.map(|t| &t.inner);
        res.with_result(|r| {
            mesh.inner.set_texture(r, slot, tex);
            Ok(())
        })
    })
}

/// `mln_plugin_mesh_set_sampler()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_mesh_set_sampler(
    mesh: *const mln_plugin_mesh,
    res: *mut mln_plugin_resources,
    slot: u32,
    sampler: *const mln_plugin_sampler_state,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let mesh = unsafe { arg::<CMesh>(mesh, "mesh must not be null") }?;
        // SAFETY: caller's contract.
        let res = unsafe { arg::<CResources>(res, "res must not be null") }?;
        let slot = slot as usize;
        if slot >= MAX_TEXTURES {
            return Err(Error::invalid_argument(format!("texture slot {slot} exceeds maximum ({MAX_TEXTURES})")));
        }
        // SAFETY: caller's contract.
        let state = unsafe { sampler.as_ref() }.map(|s| to_sampler(*s)).transpose()?;
        res.with_result(|r| {
            mesh.inner.set_sampler(r, slot, state);
            Ok(())
        })
    })
}

/// `mln_plugin_mesh_set_paint()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_mesh_set_paint(
    mesh: *const mln_plugin_mesh,
    res: *mut mln_plugin_resources,
    paint: *const mln_plugin_paint_attributes,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let mesh = unsafe { arg::<CMesh>(mesh, "mesh must not be null") }?;
        // SAFETY: caller's contract.
        let res = unsafe { arg::<CResources>(res, "res must not be null") }?;
        // SAFETY: caller's contract.
        let paint = unsafe { arg::<CPaintAttributes>(paint, "paint must not be null") }?;
        if let Some(ref binding) = paint.inner.vertices {
            res.with_result(|r| {
                mesh.inner.set_paint(r, binding);
                Ok(())
            })?;
        }
        Ok(())
    })
}

/// `mln_plugin_mesh_bind_vertices()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_mesh_bind_vertices(
    mesh: *const mln_plugin_mesh,
    res: *mut mln_plugin_resources,
    binding: *const mln_plugin_vertex_binding,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let mesh = unsafe { arg::<CMesh>(mesh, "mesh must not be null") }?;
        // SAFETY: caller's contract.
        let res = unsafe { arg::<CResources>(res, "res must not be null") }?;
        // SAFETY: caller's contract.
        let binding = unsafe { arg::<mln_plugin_vertex_binding>(binding, "binding must not be null") }?;
        // SAFETY: caller's contract.
        let vb = unsafe { convert_vertex_binding(mesh.inner.program(), binding) }?;
        res.with_result(|r| {
            mesh.inner.bind_vertices(r, &vb);
            Ok(())
        })
    })
}

// ---------------------------------------------------------------------------
// Release functions for owned renderer-thread handles
// ---------------------------------------------------------------------------

/// `mln_plugin_mesh_release()`.
///
/// # Safety
///
/// `mesh` is null or a live handle returned by `mln_plugin_resources_create_mesh`.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_mesh_release(mesh: *mut mln_plugin_mesh) {
    crate::export::catch_and_log(|| {
        if !mesh.is_null() {
            // SAFETY: caller's contract.
            drop(unsafe { Box::from_raw(mesh.cast::<CMesh>()) });
        }
    });
}

/// `mln_plugin_vertex_buffer_release()`.
///
/// # Safety
///
/// `buf` is null or a live handle returned by a vertex buffer creation function.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_vertex_buffer_release(buf: *mut mln_plugin_vertex_buffer) {
    crate::export::catch_and_log(|| {
        if !buf.is_null() {
            // SAFETY: caller's contract.
            drop(unsafe { Box::from_raw(buf.cast::<CVertexBuffer>()) });
        }
    });
}

/// `mln_plugin_index_buffer_release()`.
///
/// # Safety
///
/// `buf` is null or a live handle returned by an index buffer creation function.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_index_buffer_release(buf: *mut mln_plugin_index_buffer) {
    crate::export::catch_and_log(|| {
        if !buf.is_null() {
            // SAFETY: caller's contract.
            drop(unsafe { Box::from_raw(buf.cast::<CIndexBuffer>()) });
        }
    });
}

/// `mln_plugin_texture_release()`.
///
/// # Safety
///
/// `texture` is null or a live handle returned by a texture creation/accessor function.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_texture_release(texture: *mut mln_plugin_texture) {
    crate::export::catch_and_log(|| {
        if !texture.is_null() {
            // SAFETY: caller's contract.
            drop(unsafe { Box::from_raw(texture.cast::<CTexture>()) });
        }
    });
}

/// `mln_plugin_target_release()`.
///
/// # Safety
///
/// `target` is null or a live handle returned by `mln_plugin_resources_create_target`.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_target_release(target: *mut mln_plugin_target) {
    crate::export::catch_and_log(|| {
        if !target.is_null() {
            // SAFETY: caller's contract.
            drop(unsafe { Box::from_raw(target.cast::<CTarget>()) });
        }
    });
}

/// `mln_plugin_paint_attributes_release()`.
///
/// # Safety
///
/// `paint` is null or a live handle returned by `mln_plugin_tile_paint_attributes`.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_paint_attributes_release(paint: *mut mln_plugin_paint_attributes) {
    crate::export::catch_and_log(|| {
        if !paint.is_null() {
            // SAFETY: caller's contract.
            drop(unsafe { Box::from_raw(paint.cast::<CPaintAttributes>()) });
        }
    });
}

// ---------------------------------------------------------------------------
// GroundHeights helper
// ---------------------------------------------------------------------------

/// `mln_plugin_ground_heights_create()`.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_ground_heights_create() -> *mut mln_plugin_ground_heights {
    value_call(core::ptr::null_mut(), || {
        Box::into_raw(Box::new(CGroundHeights { inner: GroundHeights::default() })).cast()
    })
}

/// `mln_plugin_ground_heights_release()`.
///
/// # Safety
///
/// `heights` is null or a live handle returned by `mln_plugin_ground_heights_create`.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_ground_heights_release(heights: *mut mln_plugin_ground_heights) {
    crate::export::catch_and_log(|| {
        if !heights.is_null() {
            // SAFETY: caller's contract.
            drop(unsafe { Box::from_raw(heights.cast::<CGroundHeights>()) });
        }
    });
}

/// `mln_plugin_ground_heights_apply()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_ground_heights_apply(
    heights: *mut mln_plugin_ground_heights,
    mesh: *const mln_plugin_mesh,
    res: *mut mln_plugin_resources,
    frame: *const mln_plugin_frame,
    tile_id: mln_tile_id,
    attribute_name: mln_buffer_view,
    centers: *const mln_plugin_point_i16,
    center_count: usize,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let heights = unsafe { arg_mut::<CGroundHeights>(heights, "heights must not be null") }?;
        // SAFETY: caller's contract.
        let mesh = unsafe { arg::<CMesh>(mesh, "mesh must not be null") }?;
        // SAFETY: caller's contract.
        let res = unsafe { arg::<CResources>(res, "res must not be null") }?;
        // SAFETY: caller's contract.
        let frame = unsafe { arg::<CFrame<'_, '_>>(frame, "frame must not be null") }?;
        // SAFETY: caller's contract.
        let attr_name = unsafe { buffer::text(attribute_name, "attribute_name") }?;
        let static_attr = resolve_attribute_name(mesh.inner.program(), attr_name)?;
        if center_count > 0 && centers.is_null() {
            return Err(Error::invalid_argument("centers is null with a nonzero center_count"));
        }
        let tile = unwrapped_tile_id(tile_id)?;
        let Some(ground) = frame.inner.ground.as_deref() else {
            return Ok(());
        };
        if heights.inner.are_of(ground) {
            return Ok(());
        }
        // SAFETY: non-null when center_count > 0, and caller's contract.
        let raw_centers =
            if center_count == 0 { &[] } else { unsafe { core::slice::from_raw_parts(centers, center_count) } };
        let tile_ground = ground.tile(tile);
        let sampled: Vec<f32> =
            raw_centers.iter().map(|c| tile_ground.height(Vec2::new(f32::from(c.x), f32::from(c.y)))).collect();
        res.with_result(|r| {
            if let Some(vb) = heights.inner.write(r, ground, &sampled) {
                let binding = height_binding(&vb, static_attr);
                mesh.inner.set_paint(r, &binding);
            }
            Ok(())
        })
    })
}

// ---------------------------------------------------------------------------
// Draws & DrawGroup host calls
// ---------------------------------------------------------------------------

/// `mln_plugin_draws_main()`.
///
/// # Safety
///
/// `draws` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_draws_main(draws: *mut mln_plugin_draws) -> *mut mln_plugin_draw_group {
    value_call(core::ptr::null_mut(), || {
        // SAFETY: caller's contract.
        let Some(draws) = (unsafe { draws.cast::<CDraws<'_>>().as_mut() }) else {
            return core::ptr::null_mut();
        };
        draws.main_group_ptr().cast()
    })
}

/// `mln_plugin_draws_target()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_draws_target(
    draws: *mut mln_plugin_draws,
    target: *const mln_plugin_target,
) -> *mut mln_plugin_draw_group {
    value_call(core::ptr::null_mut(), || {
        // SAFETY: caller's contract.
        let Some(draws) = (unsafe { draws.cast::<CDraws<'_>>().as_mut() }) else {
            return core::ptr::null_mut();
        };
        // SAFETY: caller's contract.
        let Some(target) = (unsafe { target.cast::<CTarget>().as_ref() }) else {
            return core::ptr::null_mut();
        };
        draws.target_group_ptr(&target.inner).cast()
    })
}

/// `mln_plugin_draw_group_push()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_draw_group_push(
    group: *mut mln_plugin_draw_group,
    mesh: *const mln_plugin_mesh,
    options: *const mln_plugin_draw_options,
    blocks: *const mln_buffer_view,
    block_count: usize,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let group = unsafe { arg::<CDrawGroup>(group, "group must not be null") }?;
        // SAFETY: caller's contract.
        let mesh = unsafe { arg::<CMesh>(mesh, "mesh must not be null") }?;
        // SAFETY: caller's contract.
        let draw = unsafe { read_draw_options(options) }?;
        if block_count > 0 && blocks.is_null() {
            return Err(Error::invalid_argument("blocks is null with a nonzero block_count"));
        }
        // SAFETY: non-null when block_count > 0, and caller's contract.
        let raw_blocks =
            if block_count == 0 { &[] } else { unsafe { core::slice::from_raw_parts(blocks, block_count) } };
        let mut slices: Vec<&[u8]> = Vec::with_capacity(raw_blocks.len());
        for &b in raw_blocks {
            // SAFETY: caller's contract.
            slices.push(unsafe { buffer::bytes(b, "block") }?);
        }
        group.with_group(|g| g.push_raw(&mesh.inner, draw, &slices).map(|_| ()))?;
        Ok(())
    })
}

/// `mln_plugin_draw_group_push_at()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_draw_group_push_at(
    group: *mut mln_plugin_draw_group,
    mesh: *const mln_plugin_mesh,
    tile_id: mln_tile_id,
    projection: *const mln_plugin_projection_ubo,
    options: *const mln_plugin_draw_options,
    blocks: *const mln_buffer_view,
    block_count: usize,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let group = unsafe { arg::<CDrawGroup>(group, "group must not be null") }?;
        // SAFETY: caller's contract.
        let mesh = unsafe { arg::<CMesh>(mesh, "mesh must not be null") }?;
        // SAFETY: caller's contract.
        let projection = unsafe { arg::<mln_plugin_projection_ubo>(projection, "projection must not be null") }?;
        let tile = overscaled_tile_id(tile_id)?;
        // SAFETY: caller's contract.
        let draw = unsafe { read_draw_options(options) }?;
        if block_count > 0 && blocks.is_null() {
            return Err(Error::invalid_argument("blocks is null with a nonzero block_count"));
        }
        // SAFETY: non-null when block_count > 0, and caller's contract.
        let raw_blocks =
            if block_count == 0 { &[] } else { unsafe { core::slice::from_raw_parts(blocks, block_count) } };
        let mut slices: Vec<&[u8]> = Vec::with_capacity(raw_blocks.len());
        for &b in raw_blocks {
            // SAFETY: caller's contract.
            slices.push(unsafe { buffer::bytes(b, "block") }?);
        }
        let ubo = projection_ubo_from_c(projection);
        group.with_group(|g| g.push_at_raw(&mesh.inner, tile, &ubo, draw, &slices).map(|_| ()))?;
        Ok(())
    })
}

/// `mln_plugin_draw_group_set_block()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_draw_group_set_block(
    group: *mut mln_plugin_draw_group,
    program: mln_plugin_program,
    buffer_name: mln_buffer_view,
    bytes: mln_buffer_view,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let group = unsafe { arg::<CDrawGroup>(group, "group must not be null") }?;
        let program = resolve_program(program)?;
        // SAFETY: caller's contract.
        let name = unsafe { buffer::text(buffer_name, "buffer_name") }?;
        let block = resolve_uniform_block(program, name)?;
        // SAFETY: caller's contract.
        let data = unsafe { buffer::bytes(bytes, "bytes") }?;
        group.with_group(|g| g.block_raw(block, data).map(|_| ()))?;
        Ok(())
    })
}

/// `mln_plugin_draw_group_set_composite()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_draw_group_set_composite(
    group: *mut mln_plugin_draw_group,
    composite: *const mln_plugin_composite,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let group = unsafe { arg::<CDrawGroup>(group, "group must not be null") }?;
        if composite.is_null() {
            group.with_group(|g| {
                g.composite(None);
            });
            return Ok(());
        }
        // SAFETY: caller's contract.
        let c = unsafe { read_sized(composite) }?;
        let blend = to_layer_blend(c.blend)?;
        group.with_group(|g| {
            g.composite(Some(Composite { opacity: c.opacity, blend, frame_depth: c.frame_depth }));
        });
        Ok(())
    })
}

/// Wrapper around `mln_engine::draw::AfterGpu` exposed as `mln_plugin_after_gpu`.
pub(crate) struct CAfterGpu {
    pub(crate) inner: AfterGpu,
}

/// Ensures `release_user_data` runs once after `callback` finishes (unless the
/// process is exiting).
struct GpuEndUserData {
    user_data: UserData,
    release: mln_user_data_release,
}

impl Drop for GpuEndUserData {
    fn drop(&mut self) {
        if let Some(release) = self.release
            && !crate::process_exit::exiting()
        {
            // SAFETY: ownership transferred in `mln_plugin_after_gpu_push`.
            unsafe { release(self.user_data.get()) };
        }
    }
}

/// `mln_plugin_draws_lend()`.
///
/// # Safety
///
/// `draws` is null or a valid borrowed pointer from `prepare`.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_draws_lend(
    draws: *mut mln_plugin_draws,
    at: mln_plugin_lend_at,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let draws = unsafe { arg_mut::<CDraws<'_>>(draws, "draws must not be null") }?;
        let at = match at {
            MLN_PLUGIN_LEND_AT_BEFORE_PASSES => LendAt::BeforePasses,
            MLN_PLUGIN_LEND_AT_PASS => LendAt::Pass,
            other => return Err(Error::invalid_argument(format!("unknown mln_plugin_lend_at {other}"))),
        };
        draws.lend(at);
        Ok(())
    })
}

/// `mln_plugin_after_gpu_clone()`.
///
/// # Safety
///
/// `after_gpu` is null or a valid renderer-thread `mln_plugin_after_gpu`.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_after_gpu_clone(
    after_gpu: *const mln_plugin_after_gpu,
) -> *mut mln_plugin_after_gpu {
    value_call(core::ptr::null_mut(), || {
        // SAFETY: caller's contract.
        let Some(after_gpu) = (unsafe { after_gpu.cast::<CAfterGpu>().as_ref() }) else {
            return core::ptr::null_mut();
        };
        Box::into_raw(Box::new(CAfterGpu { inner: after_gpu.inner.clone() })).cast()
    })
}

/// `mln_plugin_after_gpu_release()`.
///
/// # Safety
///
/// `after_gpu` is null or an owned pointer returned by
/// `mln_plugin_after_gpu_clone`.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_after_gpu_release(after_gpu: *mut mln_plugin_after_gpu) {
    crate::export::catch_and_log(|| {
        if !after_gpu.is_null() {
            // SAFETY: owned pointer created by `mln_plugin_after_gpu_clone`.
            drop(unsafe { Box::from_raw(after_gpu.cast::<CAfterGpu>()) });
        }
    });
}

/// `mln_plugin_after_gpu_push()`.
///
/// # Safety
///
/// `after_gpu` is null or a valid renderer-thread `mln_plugin_after_gpu`, and
/// `handler` is null or points to a readable sized `mln_plugin_gpu_end_handler`.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_after_gpu_push(
    after_gpu: *const mln_plugin_after_gpu,
    handler: *const mln_plugin_gpu_end_handler,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let after_gpu = unsafe { arg::<CAfterGpu>(after_gpu, "after_gpu must not be null") }?;
        if handler.is_null() {
            return Err(Error::invalid_argument("handler must not be null"));
        }
        // SAFETY: non-null and caller's contract.
        let handler = unsafe { read_sized(handler) }?;
        let Some(callback) = handler.callback else {
            return Err(Error::invalid_argument("handler.callback must not be null"));
        };
        let guard = GpuEndUserData { user_data: UserData::new(handler.user_data), release: handler.release_user_data };
        after_gpu.inner.push(move |end| {
            let c_end = match end {
                GpuEnd::Finished => MLN_PLUGIN_GPU_END_COMPLETED,
                GpuEnd::Lost => MLN_PLUGIN_GPU_END_CONTEXT_LOST,
            };
            if !crate::process_exit::exiting() {
                // SAFETY: caller's callback with its user data on the session's graphics thread.
                unsafe { callback(guard.user_data.get(), c_end) };
            }
            drop(guard);
        });
        Ok(())
    })
}
