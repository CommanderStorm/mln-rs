//! Renderer-thread GPU resources, meshes, ground heights, draw submission, and
//! `AfterGpu` lifecycle host calls (`0x0105..0x0107`, `0x0700..0x0812`).

use core::ffi::c_void;

use glam::Vec2;
use mln_engine::draw::ground::{GroundHeights, height_binding};
use mln_engine::draw::{
    Composite, Depth, Draw, DrawRange, Draws, GpuEnd, LendAt, Mesh, MeshDesc, Resources, SendAfterGpu, Textures,
    Uniforms, VertexAttribute, VertexBinding,
};
use mln_engine::layer::dynamic::{DynamicPrepareCx, DynamicTileCx};
use mln_gfx::color_mode::ColorMode;
use mln_gfx::cull_face_mode::CullFaceMode;
use mln_gfx::draw_mode::DrawMode;
use mln_gfx::gfx_types::DrawModeType;
use mln_gfx::gpu::TextureFormat;
use mln_gfx::shaders::bindings::MAX_TEXTURES;
use mln_gfx::shaders::program::Program;
use mln_gfx::texture2d::SamplerState;
use mln_gfx::types::{
    CullFaceSideType, CullFaceWindingType, DepthMaskType, TextureChannelDataType, TextureFilterType, TextureWrapType,
};
use mln_gfx::{Rgba, Size};
use mln_plugin_abi::pod::{GpuEndPod, LendAtPod};
use mln_plugin_abi::wire::{
    BoolReply, CreateTargetReq, CreateTextureReq, CreateVerticesReq, DrawsSetCompositeReq, GroundHeightsApplyReq,
    HandleReq, MeshBindVerticesReq, MeshInfoReply, MeshSetPaintReq, MeshSetSamplerReq, MeshSetTextureReq,
    TargetSetSizeReq, TextureInfoReply, WireColorMode, WireCullFaceMode, WireCullFaceSide, WireCullFaceWinding,
    WireDepthMode, WireDrawMode, WireDrawOptions, WireLayerBlend, WireMeshDesc, WireSamplerState,
    WireTextureChannelType, WireTextureFilter, WireTextureFormat, WireTextureWrap, WireVertexBinding, WriteTextureReq,
    decode_draws_push_borrowed, decode_draws_set_block_req_borrowed,
};
use mln_plugin_abi::{GuestOp, decode_wire, pod};
#[cfg(target_family = "wasm")]
use mln_style::error::ErrorKind;
use mln_style::types::LayerBlendType;

use crate::error::Error;
use crate::plugin_host::context::{borrow_frame, projection_ubo_from_wire};
use crate::plugin_host::program::{
    resolve as resolve_program, resolve_attribute_name, resolve_uniform_block, wire_to_attribute_format,
};
use crate::plugin_host::{
    BorrowedEntry, GLOBAL_HANDLES, HandleOwner, HostReply, abi_error, lookup_borrowed, next_handle, overscaled_tile_id,
    parse_registration_target, to_projection_variant_wire, unwrapped_tile_id, with_render_handles,
};

// ---------------------------------------------------------------------------
// Scoped Resources & Draws wrappers
// ---------------------------------------------------------------------------

type ResourcesAccess = unsafe fn(*mut c_void, &mut dyn FnMut(&mut Resources<'_>));

pub(crate) struct HostResources {
    owner: *mut c_void,
    access: ResourcesAccess,
}

impl HostResources {
    pub(crate) fn from_tile_cx(cx: *mut DynamicTileCx<'_, '_>) -> Self {
        unsafe fn access_tile(owner: *mut c_void, f: &mut dyn FnMut(&mut Resources<'_>)) {
            // SAFETY: `owner` points to the live `DynamicTileCx` for this synchronous call.
            let cx = unsafe { &mut *owner.cast::<DynamicTileCx<'_, '_>>() };
            f(&mut cx.res);
        }
        Self { owner: cx.cast(), access: access_tile }
    }

    pub(crate) fn from_prepare_cx(cx: *mut DynamicPrepareCx<'_, '_>) -> Self {
        unsafe fn access_prepare(owner: *mut c_void, f: &mut dyn FnMut(&mut Resources<'_>)) {
            // SAFETY: `owner` points to the live `DynamicPrepareCx` for this synchronous call.
            let cx = unsafe { &mut *owner.cast::<DynamicPrepareCx<'_, '_>>() };
            f(&mut cx.res);
        }
        Self { owner: cx.cast(), access: access_prepare }
    }

    pub(crate) fn with_result<R>(&self, f: impl FnOnce(&mut Resources<'_>) -> Result<R, Error>) -> Result<R, Error> {
        let mut f = Some(f);
        let mut out: Result<R, Error> = Err(Error::failed("internal: resources callback did not execute"));
        // SAFETY: `self.owner` lives for the enclosing synchronous `tile` or `prepare` call.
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

pub(crate) struct HostDraws<'a> {
    inner: &'a mut Draws,
}

impl<'a> HostDraws<'a> {
    pub(crate) fn new(draws: &'a mut Draws) -> Self {
        Self { inner: draws }
    }
}

pub(crate) fn borrow_resources<'a>(handle: u64) -> Result<&'a HostResources, Error> {
    match lookup_borrowed(handle) {
        // SAFETY: borrowed handle is valid for the enclosing synchronous callback.
        Some(BorrowedEntry::Resources(ptr)) => Ok(unsafe { &*ptr }),
        _ => Err(Error::invalid_argument(format!("invalid resources handle {handle}"))),
    }
}

fn borrow_draws<'a>(handle: u64) -> Result<&'a mut Draws, Error> {
    match lookup_borrowed(handle) {
        // SAFETY: borrowed handle is valid for the enclosing synchronous `prepare` callback.
        Some(BorrowedEntry::Draws(ptr)) => Ok(unsafe { (*ptr.cast::<HostDraws<'a>>()).inner }),
        _ => Err(Error::invalid_argument(format!("invalid draws handle {handle}"))),
    }
}

// ---------------------------------------------------------------------------
// Conversion helpers
// ---------------------------------------------------------------------------

pub(crate) fn to_channel_type(ty: WireTextureChannelType) -> TextureChannelDataType {
    match ty {
        WireTextureChannelType::UnsignedByte => TextureChannelDataType::UnsignedByte,
        WireTextureChannelType::HalfFloat => TextureChannelDataType::HalfFloat,
        WireTextureChannelType::Float => TextureChannelDataType::Float,
    }
}

pub(crate) fn from_channel_type(ty: TextureChannelDataType) -> WireTextureChannelType {
    match ty {
        TextureChannelDataType::UnsignedByte => WireTextureChannelType::UnsignedByte,
        TextureChannelDataType::HalfFloat => WireTextureChannelType::HalfFloat,
        TextureChannelDataType::Float => WireTextureChannelType::Float,
    }
}

fn to_color_mode(mode: WireColorMode) -> ColorMode {
    match mode {
        WireColorMode::AlphaBlended => ColorMode::alpha_blended(),
        WireColorMode::Unblended => ColorMode::unblended(),
        WireColorMode::Additive => ColorMode::additive(),
        WireColorMode::Disabled => ColorMode::disabled(),
    }
}

fn to_cull_face_mode(mode: WireCullFaceMode) -> CullFaceMode {
    let side = match mode.side {
        WireCullFaceSide::Back => CullFaceSideType::Back,
        WireCullFaceSide::Front => CullFaceSideType::Front,
        WireCullFaceSide::FrontAndBack => CullFaceSideType::FrontAndBack,
    };
    let winding = match mode.winding {
        WireCullFaceWinding::Ccw => CullFaceWindingType::CounterClockwise,
        WireCullFaceWinding::Cw => CullFaceWindingType::Clockwise,
    };
    CullFaceMode { enabled: mode.enabled, side, winding }
}

fn to_draw_mode(mode: WireDrawMode) -> DrawMode {
    let clamped = |s: f32| if s > 0.0 { s } else { 1.0 };
    match mode {
        WireDrawMode::Triangles => DrawMode::Triangles(),
        WireDrawMode::TriangleStrip => DrawMode { kind: DrawModeType::TriangleStrip, size: 0.0 },
        WireDrawMode::TriangleFan => DrawMode { kind: DrawModeType::TriangleFan, size: 0.0 },
        WireDrawMode::Lines(s) => DrawMode { kind: DrawModeType::Lines, size: clamped(s) },
        WireDrawMode::LineLoop(s) => DrawMode { kind: DrawModeType::LineLoop, size: clamped(s) },
        WireDrawMode::LineStrip(s) => DrawMode { kind: DrawModeType::LineStrip, size: clamped(s) },
        WireDrawMode::Points(s) => DrawMode { kind: DrawModeType::Points, size: clamped(s) },
    }
}

fn to_texture_format(fmt: WireTextureFormat) -> TextureFormat {
    match fmt {
        WireTextureFormat::Rgba8Unorm => TextureFormat::Rgba8Unorm,
        WireTextureFormat::R8Unorm => TextureFormat::R8Unorm,
        WireTextureFormat::A8Unorm => TextureFormat::A8Unorm,
        WireTextureFormat::R16Float => TextureFormat::R16Float,
        WireTextureFormat::R32Float => TextureFormat::R32Float,
        WireTextureFormat::Rgba16Float => TextureFormat::Rgba16Float,
        WireTextureFormat::Rgba32Float => TextureFormat::Rgba32Float,
    }
}

fn to_sampler(s: WireSamplerState) -> SamplerState {
    let filter = match s.filter {
        WireTextureFilter::Nearest => TextureFilterType::Nearest,
        WireTextureFilter::Linear => TextureFilterType::Linear,
    };
    let wrap = |w: WireTextureWrap| match w {
        WireTextureWrap::Clamp => TextureWrapType::Clamp,
        WireTextureWrap::Repeat => TextureWrapType::Repeat,
    };
    SamplerState {
        filter,
        wrap_u: wrap(s.wrap_u),
        wrap_v: wrap(s.wrap_v),
        max_anisotropy: s.max_anisotropy.max(1),
        mipmapped: s.mipmapped,
    }
}

fn to_layer_blend(blend: WireLayerBlend) -> LayerBlendType {
    match blend {
        WireLayerBlend::Normal => LayerBlendType::Normal,
        WireLayerBlend::Multiply => LayerBlendType::Multiply,
        WireLayerBlend::Screen => LayerBlendType::Screen,
        WireLayerBlend::Overlay => LayerBlendType::Overlay,
        WireLayerBlend::Darken => LayerBlendType::Darken,
        WireLayerBlend::Lighten => LayerBlendType::Lighten,
        WireLayerBlend::ColorDodge => LayerBlendType::ColorDodge,
        WireLayerBlend::ColorBurn => LayerBlendType::ColorBurn,
        WireLayerBlend::HardLight => LayerBlendType::HardLight,
        WireLayerBlend::SoftLight => LayerBlendType::SoftLight,
        WireLayerBlend::Difference => LayerBlendType::Difference,
        WireLayerBlend::Exclusion => LayerBlendType::Exclusion,
        WireLayerBlend::Hue => LayerBlendType::Hue,
        WireLayerBlend::Saturation => LayerBlendType::Saturation,
        WireLayerBlend::Color => LayerBlendType::Color,
        WireLayerBlend::Luminosity => LayerBlendType::Luminosity,
        WireLayerBlend::PlusLighter => LayerBlendType::PlusLighter,
    }
}

fn to_draw_options(opts: WireDrawOptions) -> Draw {
    let depth = match opts.depth {
        WireDepthMode::Layer { sub_layer, write } => {
            let mask = if write { DepthMaskType::ReadWrite } else { DepthMaskType::ReadOnly };
            Depth::Layer { sub_layer, mask }
        }
        WireDepthMode::Off => Depth::Off,
        WireDepthMode::Volume { write } => {
            let mask = if write { DepthMaskType::ReadWrite } else { DepthMaskType::ReadOnly };
            Depth::Volume { mask }
        }
    };
    Draw { order: opts.order, opaque: opts.opaque, depth, clip: opts.clip }
}

fn convert_vertex_binding(
    owner: HandleOwner,
    program: &'static Program,
    binding: &WireVertexBinding,
) -> Result<VertexBinding, Error> {
    if binding.stride == 0 {
        return Err(Error::invalid_argument("vertex_binding.stride must not be zero"));
    }
    let buf = with_render_handles(|tables| tables.vertex_buffers.get(owner, binding.buffer_handle).cloned())
        .ok_or_else(|| Error::invalid_argument(format!("unknown vertex_buffer handle {}", binding.buffer_handle)))?;
    let mut attrs = Vec::with_capacity(binding.attributes.len());
    for raw in &binding.attributes {
        let static_name = resolve_attribute_name(program, &raw.name)?;
        let format = wire_to_attribute_format(raw.format);
        attrs.push(VertexAttribute { name: static_name, format, offset: raw.offset });
    }
    Ok(VertexBinding::new(&buf, binding.stride, attrs).starting_at(binding.first_vertex))
}

// ---------------------------------------------------------------------------
// 0x0700: GPU Resources
// ---------------------------------------------------------------------------

pub(crate) fn create_vertices(owner: HandleOwner, handle: u64, req: &[u8], payload: &[u8]) -> Result<HostReply, Error> {
    let res = borrow_resources(handle)?;
    let CreateVerticesReq { vertex_count, stride, dynamic } = decode_wire(req).map_err(abi_error)?;
    if stride == 0 {
        return Err(Error::invalid_argument("stride must not be zero"));
    }
    let expected = (vertex_count as usize)
        .checked_mul(stride as usize)
        .ok_or_else(|| Error::invalid_argument("vertex_count * stride overflow"))?;
    if payload.len() != expected {
        return Err(Error::invalid_argument(format!(
            "vertex bytes length {} does not match vertex_count ({vertex_count}) * stride ({stride})",
            payload.len()
        )));
    }
    let buf = res.with_result(|r| Ok(if dynamic { r.dynamic_vertices(payload) } else { r.vertices(payload) }))?;
    let id = next_handle();
    with_render_handles(|tables| {
        tables.vertex_buffers.insert(owner, id, buf);
    });
    Ok(HostReply::reply(pod::encode_u64(id).to_vec()))
}

pub(crate) fn update_vertices(owner: HandleOwner, handle: u64, req: &[u8], payload: &[u8]) -> Result<HostReply, Error> {
    let res = borrow_resources(handle)?;
    let HandleReq { handle: vb_handle } = decode_wire(req).map_err(abi_error)?;
    let Some(vb) = with_render_handles(|tables| tables.vertex_buffers.get(owner, vb_handle).cloned()) else {
        return HostReply::wire(&BoolReply { value: false });
    };
    let ok = res.with_result(|r| Ok(r.update_vertices(&vb, payload)))?;
    HostReply::wire(&BoolReply { value: ok })
}

pub(crate) fn create_indexes(owner: HandleOwner, handle: u64, payload: &[u8]) -> Result<HostReply, Error> {
    let res = borrow_resources(handle)?;
    let indexes = pod::decode_u16_slice(payload).map_err(abi_error)?;
    let buf = res.with_result(|r| Ok(r.indexes(&indexes)))?;
    let id = next_handle();
    with_render_handles(|tables| {
        tables.index_buffers.insert(owner, id, buf);
    });
    Ok(HostReply::reply(pod::encode_u64(id).to_vec()))
}

pub(crate) fn quad_indexes(owner: HandleOwner, handle: u64) -> Result<HostReply, Error> {
    let res = borrow_resources(handle)?;
    let buf = res.with_result(|r| Ok(r.quad_indexes()))?;
    let id = next_handle();
    with_render_handles(|tables| {
        tables.index_buffers.insert(owner, id, buf);
    });
    Ok(HostReply::reply(pod::encode_u64(id).to_vec()))
}

pub(crate) fn create_texture(owner: HandleOwner, handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let res = borrow_resources(handle)?;
    let CreateTextureReq { format, sampler } = decode_wire(req).map_err(abi_error)?;
    let tex = res.with_result(|r| Ok(r.texture(to_texture_format(format), to_sampler(sampler))))?;
    let tex_id = tex.id();
    let id = next_handle();
    with_render_handles(|tables| {
        tables.textures.insert(owner, id, tex);
    });
    HostReply::wire(&TextureInfoReply { handle: id, id: tex_id })
}

pub(crate) fn write_texture(owner: HandleOwner, handle: u64, req: &[u8], payload: &[u8]) -> Result<HostReply, Error> {
    let res = borrow_resources(handle)?;
    let WriteTextureReq { texture_handle, x, y, width, height, is_region } = decode_wire(req).map_err(abi_error)?;
    let tex = with_render_handles(|tables| tables.textures.get(owner, texture_handle).cloned())
        .ok_or_else(|| Error::invalid_argument(format!("unknown texture handle {texture_handle}")))?;
    res.with_result(|r| {
        if is_region {
            r.write_texture_region(&tex, payload, x, y, Size::new(width, height))
                .map_err(|e| Error::failed(format!("write_texture_region failed: {e}")))
        } else {
            r.write_texture(&tex, payload, Size::new(width, height))
                .map_err(|e| Error::failed(format!("write_texture failed: {e}")))
        }
    })?;
    Ok(HostReply::empty())
}

pub(crate) fn create_target(owner: HandleOwner, handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let res = borrow_resources(handle)?;
    let CreateTargetReq { width, height, channel_type, clear_color } = decode_wire(req).map_err(abi_error)?;
    let clear = Rgba::new(clear_color.r, clear_color.g, clear_color.b, clear_color.a);
    let target = res.with_result(|r| Ok(r.target(Size::new(width, height), to_channel_type(channel_type), clear)))?;
    let id = next_handle();
    with_render_handles(|tables| {
        tables.targets.insert(owner, id, target);
    });
    Ok(HostReply::reply(pod::encode_u64(id).to_vec()))
}

pub(crate) fn target_set_size(owner: HandleOwner, handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let res = borrow_resources(handle)?;
    let TargetSetSizeReq { target_handle, width, height } = decode_wire(req).map_err(abi_error)?;
    let target = with_render_handles(|tables| tables.targets.get(owner, target_handle).cloned())
        .ok_or_else(|| Error::invalid_argument(format!("unknown target handle {target_handle}")))?;
    res.with_result(|r| {
        target.set_size(r, Size::new(width, height));
        Ok(())
    })?;
    Ok(HostReply::empty())
}

pub(crate) fn target_holds(owner: HandleOwner, handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let res = borrow_resources(handle)?;
    let HandleReq { handle: target_handle } = decode_wire(req).map_err(abi_error)?;
    let Some(target) = with_render_handles(|tables| tables.targets.get(owner, target_handle).cloned()) else {
        return HostReply::wire(&BoolReply { value: false });
    };
    let holds = res.with_result(|r| Ok(target.holds(r)))?;
    HostReply::wire(&BoolReply { value: holds })
}

pub(crate) fn target_texture(owner: HandleOwner, handle: u64) -> Result<HostReply, Error> {
    let Some(target) = with_render_handles(|tables| tables.targets.get(owner, handle).cloned()) else {
        return HostReply::wire(&Option::<TextureInfoReply>::None);
    };
    let tex = target.texture().clone();
    let tex_id = tex.id();
    let id = next_handle();
    with_render_handles(|tables| {
        tables.textures.insert(owner, id, tex);
    });
    HostReply::wire(&Some(TextureInfoReply { handle: id, id: tex_id }))
}

pub(crate) fn create_mesh(owner: HandleOwner, handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let res = borrow_resources(handle)?;
    let desc: WireMeshDesc = decode_wire(req).map_err(abi_error)?;
    let program = resolve_program(owner, desc.program_handle)?;
    let variant = to_projection_variant_wire(desc.projection_variant);
    let color_mode = to_color_mode(desc.color_mode);
    let cull_face_mode = to_cull_face_mode(desc.cull_face_mode);
    let mode = to_draw_mode(desc.draw_mode);

    let indexes = with_render_handles(|tables| tables.index_buffers.get(owner, desc.indexes_handle).cloned())
        .ok_or_else(|| Error::invalid_argument(format!("unknown index_buffer handle {}", desc.indexes_handle)))?;

    let mut vertices = Vec::with_capacity(desc.vertex_bindings.len() + 1);
    for b in &desc.vertex_bindings {
        vertices.push(convert_vertex_binding(owner, program, b)?);
    }

    let mut instances = if desc.instance_bindings.is_empty() {
        None
    } else {
        let mut inst = Vec::with_capacity(desc.instance_bindings.len() + 1);
        for b in &desc.instance_bindings {
            inst.push(convert_vertex_binding(owner, program, b)?);
        }
        Some(inst)
    };

    let mut uniforms = Uniforms::default();
    if let Some(paint_handle) = desc.paint_attributes_handle {
        let (paint_uniforms, paint_binding) = with_render_handles(|tables| {
            tables.paint_attributes.get(owner, paint_handle).map(|p| (p.uniforms, p.vertices.clone()))
        })
        .ok_or_else(|| Error::invalid_argument(format!("unknown paint_attributes handle {paint_handle}")))?;
        uniforms = paint_uniforms;
        if let Some(binding) = paint_binding {
            if let Some(ref mut inst) = instances {
                inst.push(binding);
            } else {
                vertices.push(binding);
            }
        }
    }

    let mut shader = res.with_result(|r| Ok(r.shader_key(program, uniforms, variant)))?;
    for define in &desc.extra_defines {
        if !define.is_empty() {
            shader = shader.with_define(define);
        }
    }

    let ranges: Vec<DrawRange> = desc
        .ranges
        .iter()
        .map(|r| DrawRange {
            first_index: r.first_index,
            index_count: r.index_count,
            base_vertex: r.base_vertex,
            first_instance: r.first_instance,
            instance_count: r.instance_count,
        })
        .collect();

    if desc.texture_handles.len() > MAX_TEXTURES {
        return Err(Error::invalid_argument(format!(
            "mesh_desc.texture_handles length ({}) exceeds maximum ({MAX_TEXTURES})",
            desc.texture_handles.len()
        )));
    }
    let mut textures = Textures::default();
    with_render_handles(|tables| -> Result<(), Error> {
        for (slot, maybe_handle) in desc.texture_handles.iter().enumerate() {
            if let Some(tex_handle) = maybe_handle {
                let tex = tables
                    .textures
                    .get(owner, *tex_handle)
                    .ok_or_else(|| Error::invalid_argument(format!("unknown texture handle {tex_handle}")))?;
                textures[slot] = Some(tex.clone());
            }
        }
        Ok(())
    })?;

    let mesh = res.with_result(|r| {
        Ok(r.mesh(MeshDesc {
            shader,
            color_mode,
            cull_face_mode,
            mode,
            vertices,
            vertex_count: desc.vertex_count as usize,
            instances,
            indexes,
            ranges,
            textures,
        }))
    })?;
    let seq = mesh.seq();
    let id = next_handle();
    with_render_handles(|tables| {
        tables.meshes.insert(owner, id, mesh);
    });
    HostReply::wire(&MeshInfoReply { handle: id, seq })
}

pub(crate) fn mesh_set_texture(owner: HandleOwner, handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let res = borrow_resources(handle)?;
    let MeshSetTextureReq { mesh_handle, slot, texture_handle } = decode_wire(req).map_err(abi_error)?;
    let slot = slot as usize;
    if slot >= MAX_TEXTURES {
        return Err(Error::invalid_argument(format!("texture slot {slot} exceeds maximum ({MAX_TEXTURES})")));
    }
    let tex = match texture_handle {
        Some(th) => Some(
            with_render_handles(|tables| tables.textures.get(owner, th).cloned())
                .ok_or_else(|| Error::invalid_argument(format!("unknown texture handle {th}")))?,
        ),
        None => None,
    };
    with_render_handles(|tables| -> Result<(), Error> {
        let mesh = tables
            .meshes
            .get(owner, mesh_handle)
            .ok_or_else(|| Error::invalid_argument(format!("unknown mesh handle {mesh_handle}")))?;
        res.with_result(|r| {
            mesh.set_texture(r, slot, tex.as_ref());
            Ok(())
        })
    })?;
    Ok(HostReply::empty())
}

pub(crate) fn mesh_set_sampler(owner: HandleOwner, handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let res = borrow_resources(handle)?;
    let MeshSetSamplerReq { mesh_handle, slot, sampler } = decode_wire(req).map_err(abi_error)?;
    let slot = slot as usize;
    if slot >= MAX_TEXTURES {
        return Err(Error::invalid_argument(format!("texture slot {slot} exceeds maximum ({MAX_TEXTURES})")));
    }
    let state = to_sampler(sampler);
    with_render_handles(|tables| -> Result<(), Error> {
        let mesh = tables
            .meshes
            .get(owner, mesh_handle)
            .ok_or_else(|| Error::invalid_argument(format!("unknown mesh handle {mesh_handle}")))?;
        res.with_result(|r| {
            mesh.set_sampler(r, slot, Some(state));
            Ok(())
        })
    })?;
    Ok(HostReply::empty())
}

pub(crate) fn mesh_set_paint(owner: HandleOwner, handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let res = borrow_resources(handle)?;
    let MeshSetPaintReq { mesh_handle, paint_handle } = decode_wire(req).map_err(abi_error)?;
    let binding = with_render_handles(|tables| {
        tables
            .paint_attributes
            .get(owner, paint_handle)
            .map(|p| p.vertices.clone())
            .ok_or_else(|| Error::invalid_argument(format!("unknown paint_attributes handle {paint_handle}")))
    })?;
    if let Some(binding) = binding {
        with_render_handles(|tables| -> Result<(), Error> {
            let mesh = tables
                .meshes
                .get(owner, mesh_handle)
                .ok_or_else(|| Error::invalid_argument(format!("unknown mesh handle {mesh_handle}")))?;
            res.with_result(|r| {
                mesh.set_paint(r, &binding);
                Ok(())
            })
        })?;
    }
    Ok(HostReply::empty())
}

pub(crate) fn mesh_bind_vertices(owner: HandleOwner, handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let res = borrow_resources(handle)?;
    let MeshBindVerticesReq { mesh_handle, binding } = decode_wire(req).map_err(abi_error)?;
    let program = with_render_handles(|tables| {
        tables
            .meshes
            .get(owner, mesh_handle)
            .map(Mesh::program)
            .ok_or_else(|| Error::invalid_argument(format!("unknown mesh handle {mesh_handle}")))
    })?;
    let vb = convert_vertex_binding(owner, program, &binding)?;
    with_render_handles(|tables| -> Result<(), Error> {
        let mesh = tables
            .meshes
            .get(owner, mesh_handle)
            .ok_or_else(|| Error::invalid_argument(format!("unknown mesh handle {mesh_handle}")))?;
        res.with_result(|r| {
            mesh.bind_vertices(r, &vb);
            Ok(())
        })
    })?;
    Ok(HostReply::empty())
}

pub(crate) fn texture_clone(owner: HandleOwner, handle: u64) -> Result<HostReply, Error> {
    let tex = with_render_handles(|tables| tables.textures.get(owner, handle).cloned())
        .ok_or_else(|| Error::invalid_argument(format!("unknown texture handle {handle}")))?;
    let tex_id = tex.id();
    let id = next_handle();
    with_render_handles(|tables| {
        tables.textures.insert(owner, id, tex);
    });
    HostReply::wire(&TextureInfoReply { handle: id, id: tex_id })
}

pub(crate) fn vertex_buffer_release(owner: HandleOwner, handle: u64) -> HostReply {
    if handle != 0 {
        let removed = with_render_handles(|tables| tables.vertex_buffers.remove(owner, handle));
        drop(removed);
    }
    HostReply::empty()
}

pub(crate) fn index_buffer_release(owner: HandleOwner, handle: u64) -> HostReply {
    if handle != 0 {
        let removed = with_render_handles(|tables| tables.index_buffers.remove(owner, handle));
        drop(removed);
    }
    HostReply::empty()
}

pub(crate) fn texture_release(owner: HandleOwner, handle: u64) -> HostReply {
    if handle != 0 {
        let removed = with_render_handles(|tables| tables.textures.remove(owner, handle));
        drop(removed);
    }
    HostReply::empty()
}

pub(crate) fn target_release(owner: HandleOwner, handle: u64) -> HostReply {
    if handle != 0 {
        let removed = with_render_handles(|tables| tables.targets.remove(owner, handle));
        drop(removed);
    }
    HostReply::empty()
}

pub(crate) fn paint_attributes_release(owner: HandleOwner, handle: u64) -> HostReply {
    if handle != 0 {
        let removed = with_render_handles(|tables| tables.paint_attributes.remove(owner, handle));
        drop(removed);
    }
    HostReply::empty()
}

pub(crate) fn mesh_release(owner: HandleOwner, handle: u64) -> HostReply {
    if handle != 0 {
        let removed = with_render_handles(|tables| tables.meshes.remove(owner, handle));
        drop(removed);
    }
    HostReply::empty()
}

// ---------------------------------------------------------------------------
// 0x0105..0x0107: GroundHeights
// ---------------------------------------------------------------------------

pub(crate) fn ground_heights_create(owner: HandleOwner) -> HostReply {
    let id = next_handle();
    with_render_handles(|tables| {
        tables.ground_heights.insert(owner, id, GroundHeights::default());
    });
    HostReply::reply(pod::encode_u64(id).to_vec())
}

pub(crate) fn ground_heights_release(owner: HandleOwner, handle: u64) -> HostReply {
    if handle != 0 {
        let removed = with_render_handles(|tables| tables.ground_heights.remove(owner, handle));
        drop(removed);
    }
    HostReply::empty()
}

pub(crate) fn ground_heights_apply(
    owner: HandleOwner,
    handle: u64,
    req: &[u8],
    payload: &[u8],
) -> Result<HostReply, Error> {
    let GroundHeightsApplyReq { mesh_handle, resources_handle, frame_handle, tile_id, attribute_name } =
        decode_wire(req).map_err(abi_error)?;
    let res = borrow_resources(resources_handle)?;
    let frame = borrow_frame(frame_handle)?;
    let tile = unwrapped_tile_id(tile_id)?;
    let program = with_render_handles(|tables| {
        tables
            .meshes
            .get(owner, mesh_handle)
            .map(Mesh::program)
            .ok_or_else(|| Error::invalid_argument(format!("unknown mesh handle {mesh_handle}")))
    })?;
    let static_attr = resolve_attribute_name(program, &attribute_name)?;
    let Some(ground) = frame.inner.ground.as_deref() else {
        return Ok(HostReply::empty());
    };
    with_render_handles(|tables| -> Result<(), Error> {
        let already = tables
            .ground_heights
            .get(owner, handle)
            .ok_or_else(|| Error::invalid_argument(format!("unknown ground_heights handle {handle}")))?
            .are_of(ground);
        if already {
            return Ok(());
        }
        let (chunks, rem) = payload.as_chunks::<4>();
        if !rem.is_empty() {
            return Err(Error::invalid_argument("invalid ground_heights centers payload stride"));
        }
        let tile_ground = ground.tile(tile);
        let sampled: Vec<f32> = chunks
            .iter()
            .map(|c| {
                let x = i16::from_le_bytes([c[0], c[1]]);
                let y = i16::from_le_bytes([c[2], c[3]]);
                tile_ground.height(Vec2::new(f32::from(x), f32::from(y)))
            })
            .collect();
        let vb = {
            let heights = tables
                .ground_heights
                .get_mut(owner, handle)
                .ok_or_else(|| Error::invalid_argument(format!("unknown ground_heights handle {handle}")))?;
            res.with_result(|r| Ok(heights.write(r, ground, &sampled)))?
        };
        if let Some(vb) = vb {
            let mesh = tables
                .meshes
                .get(owner, mesh_handle)
                .ok_or_else(|| Error::invalid_argument(format!("unknown mesh handle {mesh_handle}")))?;
            let binding = height_binding(&vb, static_attr);
            res.with_result(|r| {
                mesh.set_paint(r, &binding);
                Ok(())
            })?;
        }
        Ok(())
    })?;
    Ok(HostReply::empty())
}

// ---------------------------------------------------------------------------
// 0x0800: Draws & AfterGpu
// ---------------------------------------------------------------------------

pub(crate) fn draws_push(owner: HandleOwner, handle: u64, req: &[u8], payload: &[u8]) -> Result<HostReply, Error> {
    let draws = borrow_draws(handle)?;
    decode_draws_push_borrowed(req, payload, |target_handle, mesh_handle, tile, options, slices| {
        let draw = to_draw_options(options);
        let target = match target_handle {
            Some(th) => Some(
                with_render_handles(|tables| tables.targets.get(owner, th).cloned())
                    .ok_or_else(|| Error::invalid_argument(format!("unknown target handle {th}")))?,
            ),
            None => None,
        };
        with_render_handles(|tables| -> Result<(), Error> {
            let mesh = tables
                .meshes
                .get(owner, mesh_handle)
                .ok_or_else(|| Error::invalid_argument(format!("unknown mesh handle {mesh_handle}")))?;
            let group = match target.as_ref() {
                Some(t) => draws.target(t),
                None => draws.main(),
            };
            if let Some(tile_at) = tile {
                let tile_id = overscaled_tile_id(tile_at.tile_id)?;
                let ubo = projection_ubo_from_wire(tile_at.projection);
                group.push_at_raw(mesh, tile_id, &ubo, draw, slices)?;
            } else {
                group.push_raw(mesh, draw, slices)?;
            }
            Ok(())
        })
    })
    .map_err(abi_error)??;
    Ok(HostReply::empty())
}

pub(crate) fn draws_set_block(owner: HandleOwner, handle: u64, req: &[u8], payload: &[u8]) -> Result<HostReply, Error> {
    let draws = borrow_draws(handle)?;
    let (target_handle, program_handle, buffer_name) = decode_draws_set_block_req_borrowed(req).map_err(abi_error)?;
    let program = resolve_program(owner, program_handle)?;
    let block = resolve_uniform_block(program, buffer_name)?;
    let target = match target_handle {
        Some(th) => Some(
            with_render_handles(|tables| tables.targets.get(owner, th).cloned())
                .ok_or_else(|| Error::invalid_argument(format!("unknown target handle {th}")))?,
        ),
        None => None,
    };
    let group = match target.as_ref() {
        Some(t) => draws.target(t),
        None => draws.main(),
    };
    group.block_raw(block, payload)?;
    Ok(HostReply::empty())
}

pub(crate) fn draws_set_composite(owner: HandleOwner, handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let draws = borrow_draws(handle)?;
    let DrawsSetCompositeReq { target_handle, composite } = decode_wire(req).map_err(abi_error)?;
    let target = match target_handle {
        Some(th) => Some(
            with_render_handles(|tables| tables.targets.get(owner, th).cloned())
                .ok_or_else(|| Error::invalid_argument(format!("unknown target handle {th}")))?,
        ),
        None => None,
    };
    let group = match target.as_ref() {
        Some(t) => draws.target(t),
        None => draws.main(),
    };
    let composite =
        composite.map(|c| Composite { opacity: c.opacity, blend: to_layer_blend(c.blend), frame_depth: c.frame_depth });
    group.composite(composite);
    Ok(HostReply::empty())
}

pub(crate) fn draws_lend(owner: HandleOwner, handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    #[cfg(target_family = "wasm")]
    if matches!(owner, HandleOwner::Wasm(_)) {
        return Err(Error::new(
            ErrorKind::Unsupported,
            "Draws::lend is not supported for standalone WebAssembly plugins",
        ));
    }
    #[cfg(not(target_family = "wasm"))]
    let _ = owner;
    let draws = borrow_draws(handle)?;
    let at = match LendAtPod::from_bytes(req).map_err(abi_error)? {
        LendAtPod::BeforePasses => LendAt::BeforePasses,
        LendAtPod::Pass => LendAt::Pass,
    };
    draws.lend(at);
    Ok(HostReply::empty())
}

fn resolve_after_gpu(owner: HandleOwner, handle: u64) -> Result<SendAfterGpu, Error> {
    if let Some(BorrowedEntry::AfterGpu(ptr)) = lookup_borrowed(handle) {
        // SAFETY: borrowed handle is valid for the enclosing synchronous `LayerLend` call.
        return Ok(unsafe { &*ptr }.send_handle());
    }
    GLOBAL_HANDLES
        .lock()
        .after_gpus
        .get(owner, handle)
        .cloned()
        .ok_or_else(|| Error::invalid_argument(format!("unknown after_gpu handle {handle}")))
}

pub(crate) fn after_gpu_clone(owner: HandleOwner, handle: u64) -> Result<HostReply, Error> {
    let cloned = resolve_after_gpu(owner, handle)?;
    let id = next_handle();
    GLOBAL_HANDLES.lock().after_gpus.insert(owner, id, cloned);
    Ok(HostReply::reply(pod::encode_u64(id).to_vec()))
}

pub(crate) fn after_gpu_release(owner: HandleOwner, handle: u64) -> HostReply {
    if handle != 0 {
        let removed = GLOBAL_HANDLES.lock().after_gpus.remove(owner, handle);
        drop(removed);
    }
    HostReply::empty()
}

pub(crate) fn after_gpu_push(owner: HandleOwner, handle: u64, req: &[u8], payload: &[u8]) -> Result<HostReply, Error> {
    let after_gpu = resolve_after_gpu(owner, handle)?;
    let callback_id = pod::decode_u64(req).map_err(abi_error)?;
    let target = parse_registration_target(owner, payload, callback_id, false)?;
    Ok(HostReply::empty().with_on_commit(move || {
        target.accept();
        after_gpu.push(move |end| {
            let gpu_end = match end {
                GpuEnd::Finished => GpuEndPod::Completed,
                GpuEnd::Lost => GpuEndPod::ContextLost,
            };
            if !crate::process_exit::exiting() {
                let _ = target.invoke_isolated(GuestOp::GpuEnd, callback_id, &gpu_end.to_bytes(), &[]);
            }
            drop(target);
        });
        Ok(())
    }))
}
