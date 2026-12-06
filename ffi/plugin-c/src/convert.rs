//! Conversions between `mln_plugin` SDK types and `mln_plugin_abi` JSON/POD/Wire
//! protocol types.

use mln_plugin::{
    Alignment, AttributeDesc, AttributeFormat, BlockDesc, BlockMember, BlockMemberType, BufferDesc, BufferKind,
    CollisionItem, CollisionShape, CollisionShapeKind, Color, ColorMode, Composite, CrsBounds, CrsPoint, CullFaceMode,
    CullFaceSide, CullFaceWinding, D3d12Encoder, D3d12Pass, DepthMode, DistanceMetric, DrawMode, DrawOptions,
    DrawRange, Error, Evaluation, ExprCapabilities, ExprParams, ExprType, FeatureId, FeatureType, FrameInfo,
    GlslEsAttributePrecision, GlslEsMemberPrecision, GlslEsSource, GlslPrecision, GlslSource, GpuEnd, ImageAlpha,
    LatLng, LayerBlend, LayerDesc, LayerInput, LendAt, LendEncoder, LendFrame, LendPass, LendStage, LightAnchor,
    LightInfo, MapMode, MemberPlace, MetalEncoder, MetalPass, MslSource, OpenGlEncoder, OpenGlPass, OverlapMode,
    PlacementItemState, PlacementParams, PointI16, ProgramDesc, ProjectedPoint, ProjectionDesc, ProjectionMode,
    ProjectionUbo, ProjectionVariant, PropertyDefault, PropertyDesc, PropertyScope, RenderBackend, ResourceUse,
    SamplerState, ScreenPoint, ShaderStages, SharedTargetInfo, Status, StyleImageInfo, TerrainMode, TextureChannelType,
    TextureDesc, TextureFilter, TextureFormat, TextureRead, TextureWrap, TileId, TileMatrixSet, TileOrder,
    TileTransform, Variants, Vec2, ViewInfo, VulkanContextDescriptor, VulkanEncoder, VulkanPass, WebGpuEncoder,
    WgslSource,
};
use mln_plugin_abi::json::{
    AttributeDescJson, AttributeFormatJson, BlockDescJson, BlockMemberJson, BlockMemberTypeJson, BufferDescJson,
    BufferKindJson, CrsBoundsJson, CrsPointJson, DistanceMetricJson, ExprCapabilityJson, ExprParamsJson, ExprTypeJson,
    GlslEsAttributePrecisionJson, GlslEsMemberPrecisionJson, GlslEsSourceJson, GlslPrecisionJson, GlslSourceJson,
    LayerDescJson, LayerInputJson, MemberPlaceJson, MslSourceJson, ProgramDescJson, ProjectionDescJson,
    ProjectionModeJson, PropertyDefaultJson, PropertyDescJson, PropertyScopeJson, ResourceUseFlagJson,
    ShaderStagesJson, TerrainModeJson, TextureDescJson, TextureReadJson, TileMatrixSetJson, TileOrderJson,
    VariantsJson, WgslSourceJson,
};
use mln_plugin_abi::pod::{
    AlignmentPod, EvaluationResultPod, GpuEndPod, LendAtPod, LendEncoderPod, LendFramePod, LendParametersPod,
    LendPassPod, LendStagePod, OverlapModePod, PlacementParamsPod, ProjectionVariantPod, RenderBackendPod,
    VulkanContextPod,
};
use mln_plugin_abi::raw;
use mln_plugin_abi::wire::{
    WireAlignment, WireAttributeFormat, WireCollisionItem, WireCollisionShape, WireCollisionShapeKind, WireColor,
    WireColorMode, WireComposite, WireCullFaceMode, WireCullFaceSide, WireCullFaceWinding, WireDepthMode, WireDrawMode,
    WireDrawOptions, WireDrawRange, WireFeatureId, WireFeatureType, WireFrameInfo, WireImageAlpha, WireLatLng,
    WireLayerBlend, WireLightAnchor, WireLightInfo, WireMapMode, WirePlacementItemState, WirePointI16,
    WireProjectedPoint, WireProjectionUbo, WireProjectionVariant, WireSamplerState, WireScreenPoint,
    WireSharedTargetInfo, WireStyleImageInfo, WireTextureChannelType, WireTextureFilter, WireTextureFormat,
    WireTextureWrap, WireTileId, WireTileTransform, WireVec2, WireViewInfo,
};

// ---------------------------------------------------------------------------
// Status & Error conversions
// ---------------------------------------------------------------------------

#[must_use]
pub(crate) const fn status_from_raw(code: raw::Status) -> Status {
    match code {
        raw::STATUS_INVALID_ARGUMENT => Status::InvalidArgument,
        raw::STATUS_INVALID_STATE => Status::InvalidState,
        raw::STATUS_WRONG_THREAD => Status::WrongThread,
        raw::STATUS_UNSUPPORTED => Status::Unsupported,
        raw::STATUS_NATIVE_ERROR => Status::NativeError,
        raw::STATUS_CANCELLED => Status::Cancelled,
        raw::STATUS_BUSY => Status::Busy,
        raw::STATUS_TARGET_LOST => Status::TargetLost,
        raw::STATUS_NOT_FOUND => Status::NotFound,
        raw::STATUS_ALREADY_EXISTS => Status::AlreadyExists,
        other => Status::Other(other),
    }
}

#[must_use]
pub(crate) const fn status_to_raw(status: Status) -> raw::Status {
    match status {
        Status::InvalidArgument => raw::STATUS_INVALID_ARGUMENT,
        Status::InvalidState => raw::STATUS_INVALID_STATE,
        Status::WrongThread => raw::STATUS_WRONG_THREAD,
        Status::Unsupported => raw::STATUS_UNSUPPORTED,
        Status::NativeError => raw::STATUS_NATIVE_ERROR,
        Status::Cancelled => raw::STATUS_CANCELLED,
        Status::Busy => raw::STATUS_BUSY,
        Status::TargetLost => raw::STATUS_TARGET_LOST,
        Status::NotFound => raw::STATUS_NOT_FOUND,
        Status::AlreadyExists => raw::STATUS_ALREADY_EXISTS,
        Status::Other(code) => code,
    }
}

#[expect(clippy::needless_pass_by_value, reason = "used directly as map_err(abi_err) function item")]
pub(crate) fn abi_err(err: mln_plugin_abi::AbiError) -> Error {
    Error::native(err.to_string())
}

// ---------------------------------------------------------------------------
// Shared scalar & geometry wire conversions
// ---------------------------------------------------------------------------

#[must_use]
pub(crate) const fn color_to_wire(c: Color) -> WireColor {
    WireColor { r: c.r, g: c.g, b: c.b, a: c.a }
}

#[must_use]
pub(crate) const fn color_from_wire(c: WireColor) -> Color {
    Color { r: c.r, g: c.g, b: c.b, a: c.a }
}

#[must_use]
pub(crate) const fn vec2_to_wire(v: Vec2) -> WireVec2 {
    WireVec2 { x: v.x, y: v.y }
}

#[must_use]
pub(crate) const fn vec2_from_wire(v: WireVec2) -> Vec2 {
    Vec2 { x: v.x, y: v.y }
}

#[must_use]
pub(crate) const fn lat_lng_to_wire(ll: LatLng) -> WireLatLng {
    WireLatLng { latitude: ll.latitude, longitude: ll.longitude }
}

#[must_use]
pub(crate) const fn lat_lng_from_wire(ll: WireLatLng) -> LatLng {
    LatLng { latitude: ll.latitude, longitude: ll.longitude }
}

#[must_use]
pub(crate) const fn screen_point_from_wire(pt: WireScreenPoint) -> ScreenPoint {
    ScreenPoint { x: pt.x, y: pt.y }
}

#[must_use]
pub(crate) const fn point_i16_to_wire(pt: PointI16) -> WirePointI16 {
    WirePointI16 { x: pt.x, y: pt.y }
}

#[must_use]
pub(crate) const fn point_i16_from_wire(pt: WirePointI16) -> PointI16 {
    PointI16 { x: pt.x, y: pt.y }
}

#[must_use]
pub(crate) const fn tile_id_to_wire(id: TileId) -> WireTileId {
    WireTileId {
        overscaled_z: id.overscaled_z,
        wrap: id.wrap,
        canonical_z: id.canonical_z,
        canonical_x: id.canonical_x,
        canonical_y: id.canonical_y,
    }
}

#[must_use]
pub(crate) const fn tile_id_from_wire(id: WireTileId) -> TileId {
    TileId {
        overscaled_z: id.overscaled_z,
        wrap: id.wrap,
        canonical_z: id.canonical_z,
        canonical_x: id.canonical_x,
        canonical_y: id.canonical_y,
    }
}

#[must_use]
pub(crate) const fn draw_range_to_wire(r: DrawRange) -> WireDrawRange {
    WireDrawRange {
        first_index: r.first_index,
        index_count: r.index_count,
        base_vertex: r.base_vertex,
        first_instance: r.first_instance,
        instance_count: r.instance_count,
    }
}

#[must_use]
pub(crate) const fn draw_range_from_wire(r: WireDrawRange) -> DrawRange {
    DrawRange {
        first_index: r.first_index,
        index_count: r.index_count,
        base_vertex: r.base_vertex,
        first_instance: r.first_instance,
        instance_count: r.instance_count,
    }
}

#[must_use]
pub(crate) const fn projection_ubo_to_wire(u: &ProjectionUbo) -> WireProjectionUbo {
    WireProjectionUbo {
        matrix: u.matrix,
        fallback_matrix: u.fallback_matrix,
        tile_mercator_coords: u.tile_mercator_coords,
        clipping_plane: u.clipping_plane,
        projection_transition: u.projection_transition,
        depth_offset: u.depth_offset,
        translate: u.translate,
        anchor: u.anchor,
        anchor_angles: u.anchor_angles,
    }
}

#[must_use]
pub(crate) const fn projection_ubo_from_wire(u: WireProjectionUbo) -> ProjectionUbo {
    ProjectionUbo {
        matrix: u.matrix,
        fallback_matrix: u.fallback_matrix,
        tile_mercator_coords: u.tile_mercator_coords,
        clipping_plane: u.clipping_plane,
        projection_transition: u.projection_transition,
        depth_offset: u.depth_offset,
        translate: u.translate,
        anchor: u.anchor,
        anchor_angles: u.anchor_angles,
    }
}

#[must_use]
pub(crate) const fn collision_shape_from_wire(s: WireCollisionShape) -> CollisionShape {
    let kind = match s.kind {
        WireCollisionShapeKind::Box { min, max } => {
            CollisionShapeKind::Box { min: vec2_from_wire(min), max: vec2_from_wire(max) }
        }
        WireCollisionShapeKind::Circle { center, radius } => {
            CollisionShapeKind::Circle { center: vec2_from_wire(center), radius }
        }
    };
    CollisionShape { kind, placed: s.placed }
}

#[must_use]
pub(crate) const fn map_mode_from_wire(m: WireMapMode) -> MapMode {
    match m {
        WireMapMode::Continuous => MapMode::Continuous,
        WireMapMode::Static => MapMode::Static,
        WireMapMode::Tile => MapMode::Tile,
    }
}

#[must_use]
pub(crate) const fn projection_variant_to_wire(v: ProjectionVariant) -> WireProjectionVariant {
    match v {
        ProjectionVariant::Mercator => WireProjectionVariant::Mercator,
        ProjectionVariant::Globe => WireProjectionVariant::Globe,
        ProjectionVariant::MercatorStanding => WireProjectionVariant::MercatorStanding,
        ProjectionVariant::GlobeStanding => WireProjectionVariant::GlobeStanding,
    }
}

#[must_use]
pub(crate) const fn projection_variant_from_pod(v: ProjectionVariantPod) -> ProjectionVariant {
    match v {
        ProjectionVariantPod::Mercator => ProjectionVariant::Mercator,
        ProjectionVariantPod::Globe => ProjectionVariant::Globe,
        ProjectionVariantPod::MercatorStanding => ProjectionVariant::MercatorStanding,
        ProjectionVariantPod::GlobeStanding => ProjectionVariant::GlobeStanding,
    }
}

#[must_use]
pub(crate) const fn alignment_to_wire(a: Alignment) -> WireAlignment {
    match a {
        Alignment::Map => WireAlignment::Map,
        Alignment::Viewport => WireAlignment::Viewport,
    }
}

#[must_use]
pub(crate) const fn alignment_to_pod(a: Alignment) -> AlignmentPod {
    match a {
        Alignment::Map => AlignmentPod::Map,
        Alignment::Viewport => AlignmentPod::Viewport,
    }
}

#[must_use]
pub(crate) const fn feature_type_from_wire(ft: WireFeatureType) -> FeatureType {
    match ft {
        WireFeatureType::Unknown => FeatureType::Unknown,
        WireFeatureType::Point => FeatureType::Point,
        WireFeatureType::LineString => FeatureType::LineString,
        WireFeatureType::Polygon => FeatureType::Polygon,
    }
}

#[must_use]
pub(crate) fn feature_id_from_wire(id: WireFeatureId) -> FeatureId {
    match id {
        WireFeatureId::U64(v) => FeatureId::U64(v),
        WireFeatureId::I64(v) => FeatureId::I64(v),
        WireFeatureId::String(s) => FeatureId::String(s),
    }
}

#[must_use]
pub(crate) const fn style_image_info_from_wire(i: WireStyleImageInfo) -> StyleImageInfo {
    StyleImageInfo { width: i.width, height: i.height, pixel_ratio: i.pixel_ratio, sdf: i.sdf }
}

#[must_use]
pub(crate) const fn texture_channel_type_to_wire(ct: TextureChannelType) -> WireTextureChannelType {
    match ct {
        TextureChannelType::UnsignedByte => WireTextureChannelType::UnsignedByte,
        TextureChannelType::HalfFloat => WireTextureChannelType::HalfFloat,
        TextureChannelType::Float => WireTextureChannelType::Float,
    }
}

#[must_use]
pub(crate) const fn texture_channel_type_from_wire(ct: WireTextureChannelType) -> TextureChannelType {
    match ct {
        WireTextureChannelType::UnsignedByte => TextureChannelType::UnsignedByte,
        WireTextureChannelType::HalfFloat => TextureChannelType::HalfFloat,
        WireTextureChannelType::Float => TextureChannelType::Float,
    }
}

#[must_use]
pub(crate) const fn shared_target_info_from_wire(i: WireSharedTargetInfo) -> SharedTargetInfo {
    SharedTargetInfo { width: i.width, height: i.height, channel_type: texture_channel_type_from_wire(i.channel_type) }
}

#[must_use]
pub(crate) const fn tile_transform_to_wire(t: TileTransform) -> WireTileTransform {
    WireTileTransform {
        translate: t.translate,
        translate_anchor: alignment_to_wire(t.translate_anchor),
        near_clipped: t.near_clipped,
        pixel_aligned: t.pixel_aligned,
        volume_depth: t.volume_depth,
        depth_setback: t.depth_setback,
    }
}

#[must_use]
pub(crate) const fn light_info_from_wire(l: WireLightInfo) -> LightInfo {
    let anchor = match l.anchor {
        WireLightAnchor::Map => LightAnchor::Map,
        WireLightAnchor::Viewport => LightAnchor::Viewport,
    };
    LightInfo { anchor, position: l.position, color: color_from_wire(l.color), intensity: l.intensity }
}

#[must_use]
pub(crate) const fn collision_item_to_wire(c: CollisionItem) -> WireCollisionItem {
    WireCollisionItem {
        anchor: c.anchor,
        elevation: c.elevation,
        base_box_px: c.base_box_px,
        sort_key: c.sort_key,
        cross_tile_key: c.cross_tile_key,
        feature_index: c.feature_index,
    }
}

#[must_use]
pub(crate) const fn placement_item_state_from_wire(s: WirePlacementItemState) -> PlacementItemState {
    PlacementItemState { opacity: s.opacity, placed: s.placed }
}

#[must_use]
pub(crate) const fn frame_info_from_wire(f: WireFrameInfo) -> FrameInfo {
    FrameInfo {
        width: f.width,
        height: f.height,
        pixel_ratio: f.pixel_ratio,
        pixel_scale: f.pixel_scale,
        pixels_to_gl_units: f.pixels_to_gl_units,
        camera_moving: f.camera_moving,
        terrain: f.terrain,
        composites_with_frame_depth: f.composites_with_frame_depth,
        drape_lit: f.drape_lit,
        has_ground: f.has_ground,
        time_point_ns: f.time_point_ns,
        placement_fade: f.placement_fade,
    }
}

#[must_use]
pub(crate) const fn view_info_from_wire(v: WireViewInfo) -> ViewInfo {
    ViewInfo {
        width: v.width,
        height: v.height,
        zoom: v.zoom,
        integer_zoom: v.integer_zoom,
        angle_rad: v.angle_rad,
        pitch_rad: v.pitch_rad,
        camera_to_center_distance: v.camera_to_center_distance,
        is_globe: v.is_globe,
        world_wraps: v.world_wraps,
        center: lat_lng_from_wire(v.center),
        roll_rad: v.roll_rad,
        fov_rad: v.fov_rad,
    }
}

#[must_use]
pub(crate) const fn projected_point_from_wire(p: WireProjectedPoint) -> ProjectedPoint {
    ProjectedPoint {
        clip_x: p.clip_x,
        clip_y: p.clip_y,
        signed_distance_from_camera: p.signed_distance_from_camera,
        occluded: p.occluded,
    }
}

#[must_use]
pub(crate) const fn color_mode_to_wire(m: ColorMode) -> WireColorMode {
    match m {
        ColorMode::AlphaBlended => WireColorMode::AlphaBlended,
        ColorMode::Unblended => WireColorMode::Unblended,
        ColorMode::Additive => WireColorMode::Additive,
        ColorMode::Disabled => WireColorMode::Disabled,
    }
}

#[must_use]
pub(crate) const fn cull_face_mode_to_wire(m: CullFaceMode) -> WireCullFaceMode {
    let side = match m.side {
        CullFaceSide::Back => WireCullFaceSide::Back,
        CullFaceSide::Front => WireCullFaceSide::Front,
        CullFaceSide::FrontAndBack => WireCullFaceSide::FrontAndBack,
    };
    let winding = match m.winding {
        CullFaceWinding::Ccw => WireCullFaceWinding::Ccw,
        CullFaceWinding::Cw => WireCullFaceWinding::Cw,
    };
    WireCullFaceMode { enabled: m.enabled, side, winding }
}

#[must_use]
pub(crate) const fn draw_mode_to_wire(m: DrawMode) -> WireDrawMode {
    match m {
        DrawMode::Triangles => WireDrawMode::Triangles,
        DrawMode::TriangleStrip => WireDrawMode::TriangleStrip,
        DrawMode::TriangleFan => WireDrawMode::TriangleFan,
        DrawMode::Lines(w) => WireDrawMode::Lines(w),
        DrawMode::LineLoop(w) => WireDrawMode::LineLoop(w),
        DrawMode::LineStrip(w) => WireDrawMode::LineStrip(w),
        DrawMode::Points(s) => WireDrawMode::Points(s),
    }
}

#[must_use]
pub(crate) const fn draw_options_to_wire(o: DrawOptions) -> WireDrawOptions {
    let depth = match o.depth {
        DepthMode::Layer { sub_layer, write } => WireDepthMode::Layer { sub_layer, write },
        DepthMode::Off => WireDepthMode::Off,
        DepthMode::Volume { write } => WireDepthMode::Volume { write },
    };
    WireDrawOptions { order: o.order, opaque: o.opaque, depth, clip: o.clip }
}

#[must_use]
pub(crate) const fn texture_format_to_wire(f: TextureFormat) -> WireTextureFormat {
    match f {
        TextureFormat::Rgba8Unorm => WireTextureFormat::Rgba8Unorm,
        TextureFormat::R8Unorm => WireTextureFormat::R8Unorm,
        TextureFormat::A8Unorm => WireTextureFormat::A8Unorm,
        TextureFormat::R16Float => WireTextureFormat::R16Float,
        TextureFormat::R32Float => WireTextureFormat::R32Float,
        TextureFormat::Rgba16Float => WireTextureFormat::Rgba16Float,
        TextureFormat::Rgba32Float => WireTextureFormat::Rgba32Float,
    }
}

#[must_use]
pub(crate) const fn sampler_state_to_wire(s: SamplerState) -> WireSamplerState {
    let filter = match s.filter {
        TextureFilter::Nearest => WireTextureFilter::Nearest,
        TextureFilter::Linear => WireTextureFilter::Linear,
    };
    let wrap_u = match s.wrap_u {
        TextureWrap::Clamp => WireTextureWrap::Clamp,
        TextureWrap::Repeat => WireTextureWrap::Repeat,
    };
    let wrap_v = match s.wrap_v {
        TextureWrap::Clamp => WireTextureWrap::Clamp,
        TextureWrap::Repeat => WireTextureWrap::Repeat,
    };
    WireSamplerState { filter, wrap_u, wrap_v, max_anisotropy: s.max_anisotropy, mipmapped: s.mipmapped }
}

#[must_use]
pub(crate) const fn composite_to_wire(c: Composite) -> WireComposite {
    let blend = match c.blend {
        LayerBlend::Normal => WireLayerBlend::Normal,
        LayerBlend::Multiply => WireLayerBlend::Multiply,
        LayerBlend::Screen => WireLayerBlend::Screen,
        LayerBlend::Overlay => WireLayerBlend::Overlay,
        LayerBlend::Darken => WireLayerBlend::Darken,
        LayerBlend::Lighten => WireLayerBlend::Lighten,
        LayerBlend::ColorDodge => WireLayerBlend::ColorDodge,
        LayerBlend::ColorBurn => WireLayerBlend::ColorBurn,
        LayerBlend::HardLight => WireLayerBlend::HardLight,
        LayerBlend::SoftLight => WireLayerBlend::SoftLight,
        LayerBlend::Difference => WireLayerBlend::Difference,
        LayerBlend::Exclusion => WireLayerBlend::Exclusion,
        LayerBlend::Hue => WireLayerBlend::Hue,
        LayerBlend::Saturation => WireLayerBlend::Saturation,
        LayerBlend::Color => WireLayerBlend::Color,
        LayerBlend::Luminosity => WireLayerBlend::Luminosity,
        LayerBlend::PlusLighter => WireLayerBlend::PlusLighter,
    };
    WireComposite { opacity: c.opacity, blend, frame_depth: c.frame_depth }
}

#[must_use]
pub(crate) const fn image_alpha_to_wire(a: ImageAlpha) -> WireImageAlpha {
    match a {
        ImageAlpha::Premultiplied => WireImageAlpha::Premultiplied,
        ImageAlpha::Straight => WireImageAlpha::Straight,
    }
}

#[must_use]
pub(crate) const fn image_alpha_from_wire(a: WireImageAlpha) -> ImageAlpha {
    match a {
        WireImageAlpha::Premultiplied => ImageAlpha::Premultiplied,
        WireImageAlpha::Straight => ImageAlpha::Straight,
    }
}

#[must_use]
pub(crate) const fn attribute_format_to_wire(f: AttributeFormat) -> WireAttributeFormat {
    match f {
        AttributeFormat::Byte => WireAttributeFormat::Byte,
        AttributeFormat::Byte2 => WireAttributeFormat::Byte2,
        AttributeFormat::Byte3 => WireAttributeFormat::Byte3,
        AttributeFormat::Byte4 => WireAttributeFormat::Byte4,
        AttributeFormat::UByte => WireAttributeFormat::UByte,
        AttributeFormat::UByte2 => WireAttributeFormat::UByte2,
        AttributeFormat::UByte3 => WireAttributeFormat::UByte3,
        AttributeFormat::UByte4 => WireAttributeFormat::UByte4,
        AttributeFormat::Short => WireAttributeFormat::Short,
        AttributeFormat::Short2 => WireAttributeFormat::Short2,
        AttributeFormat::Short3 => WireAttributeFormat::Short3,
        AttributeFormat::Short4 => WireAttributeFormat::Short4,
        AttributeFormat::UShort => WireAttributeFormat::UShort,
        AttributeFormat::UShort2 => WireAttributeFormat::UShort2,
        AttributeFormat::UShort3 => WireAttributeFormat::UShort3,
        AttributeFormat::UShort4 => WireAttributeFormat::UShort4,
        AttributeFormat::Int => WireAttributeFormat::Int,
        AttributeFormat::Int2 => WireAttributeFormat::Int2,
        AttributeFormat::Int3 => WireAttributeFormat::Int3,
        AttributeFormat::Int4 => WireAttributeFormat::Int4,
        AttributeFormat::UInt => WireAttributeFormat::UInt,
        AttributeFormat::UInt2 => WireAttributeFormat::UInt2,
        AttributeFormat::UInt3 => WireAttributeFormat::UInt3,
        AttributeFormat::UInt4 => WireAttributeFormat::UInt4,
        AttributeFormat::Float => WireAttributeFormat::Float,
        AttributeFormat::Float2 => WireAttributeFormat::Float2,
        AttributeFormat::Float3 => WireAttributeFormat::Float3,
        AttributeFormat::Float4 => WireAttributeFormat::Float4,
        AttributeFormat::UByte4Normalized => WireAttributeFormat::UByte4Normalized,
    }
}

// ---------------------------------------------------------------------------
// POD conversions (Evaluation, Lend, GpuEnd)
// ---------------------------------------------------------------------------

#[must_use]
pub(crate) const fn lend_at_to_pod(at: LendAt) -> LendAtPod {
    match at {
        LendAt::BeforePasses => LendAtPod::BeforePasses,
        LendAt::Pass => LendAtPod::Pass,
    }
}

#[must_use]
pub(crate) const fn lend_at_from_pod(at: LendAtPod) -> LendAt {
    match at {
        LendAtPod::BeforePasses => LendAt::BeforePasses,
        LendAtPod::Pass => LendAt::Pass,
    }
}

#[must_use]
pub(crate) const fn gpu_end_from_pod(end: GpuEndPod) -> GpuEnd {
    match end {
        GpuEndPod::Completed => GpuEnd::Completed,
        GpuEndPod::ContextLost => GpuEnd::ContextLost,
    }
}

#[must_use]
pub(crate) const fn render_backend_from_pod(b: RenderBackendPod) -> RenderBackend {
    match b {
        RenderBackendPod::Metal => RenderBackend::Metal,
        RenderBackendPod::Vulkan => RenderBackend::Vulkan,
        RenderBackendPod::OpenGl => RenderBackend::OpenGl,
        RenderBackendPod::WebGpu => RenderBackend::WebGpu,
        RenderBackendPod::D3d12 => RenderBackend::D3d12,
    }
}

#[must_use]
pub(crate) const fn evaluation_to_pod(e: Evaluation) -> EvaluationResultPod {
    let solid_color = match e.solid_color {
        Some(c) => Some([c.r, c.g, c.b, c.a]),
        None => None,
    };
    let placement = match e.placement {
        Some(p) => Some(placement_params_to_pod(p)),
        None => None,
    };
    EvaluationResultPod {
        passes: e.passes.bits(),
        solid_color,
        drapes_by_bearing: e.drapes_by_bearing,
        drapes_by_zoom: e.drapes_by_zoom,
        needs_repaint: e.needs_repaint,
        repaint_after_ns: e.repaint_after_ns,
        reads_collision_shapes: e.reads_collision_shapes,
        reads_backdrop: e.reads_backdrop,
        blends: e.blends,
        placement,
    }
}

#[must_use]
const fn placement_params_to_pod(p: PlacementParams) -> PlacementParamsPod {
    let overlap = match p.overlap {
        OverlapMode::Never => OverlapModePod::Never,
        OverlapMode::Always => OverlapModePod::Always,
        OverlapMode::Cooperative => OverlapModePod::Cooperative,
    };
    PlacementParamsPod {
        overlap,
        translate_x: p.translate_px.x,
        translate_y: p.translate_px.y,
        translate_anchor: alignment_to_pod(p.translate_anchor),
        box_scale: p.box_scale,
        ignore_placement: p.ignore_placement,
        pitch_with_map: p.pitch_with_map,
        rotate_with_map: p.rotate_with_map,
    }
}

#[must_use]
pub(crate) const fn lend_frame_from_pod(f: &LendFramePod) -> LendFrame {
    LendFrame {
        center: LatLng::new(f.center_latitude, f.center_longitude),
        zoom: f.zoom,
        bearing_deg: f.bearing_deg,
        pitch_deg: f.pitch_deg,
        projection_matrix: f.projection_matrix,
        clip_depth_zero_to_one: f.clip_depth_zero_to_one,
        near_distance: f.near_distance,
        far_distance: f.far_distance,
        far_depth: f.far_depth,
        globe: f.globe,
        width: f.width,
        height: f.height,
    }
}

#[must_use]
const fn u64_to_ptr(addr: u64) -> *mut core::ffi::c_void {
    #[expect(clippy::cast_possible_truncation, reason = "native GPU pointer addresses fit in usize on native targets")]
    {
        addr as usize as *mut core::ffi::c_void
    }
}

#[must_use]
const fn vulkan_context_from_pod(c: VulkanContextPod) -> VulkanContextDescriptor {
    VulkanContextDescriptor {
        instance: u64_to_ptr(c.instance),
        physical_device: u64_to_ptr(c.physical_device),
        device: u64_to_ptr(c.device),
        graphics_queue: u64_to_ptr(c.graphics_queue),
        graphics_queue_family_index: c.graphics_queue_family_index,
        get_instance_proc_addr: u64_to_ptr(c.get_instance_proc_addr),
        get_device_proc_addr: u64_to_ptr(c.get_device_proc_addr),
    }
}

#[must_use]
pub(crate) fn lend_stage_from_pod(pod: &LendParametersPod) -> LendStage<'_> {
    match &pod.stage {
        LendStagePod::BeforePasses(enc) => {
            let backend = render_backend_from_pod(enc.backend());
            let encoder = match *enc {
                LendEncoderPod::Metal(m) => {
                    LendEncoder::Metal(MetalEncoder { command_buffer: u64_to_ptr(m.command_buffer) })
                }
                LendEncoderPod::Vulkan(v) => LendEncoder::Vulkan(VulkanEncoder {
                    context: vulkan_context_from_pod(v.context),
                    command_buffer: u64_to_ptr(v.command_buffer),
                }),
                LendEncoderPod::OpenGl(g) => LendEncoder::OpenGl(OpenGlEncoder { web_context: g.web_context }),
                LendEncoderPod::WebGpu(w) => {
                    LendEncoder::WebGpu(WebGpuEncoder { device: w.device, encoder: w.encoder })
                }
                LendEncoderPod::D3d12(d) => LendEncoder::D3d12(D3d12Encoder {
                    device: u64_to_ptr(d.device),
                    command_list: u64_to_ptr(d.command_list),
                }),
            };
            LendStage::BeforePasses { backend, encoder }
        }
        LendStagePod::Pass { pass, layer_depth } => {
            let backend = render_backend_from_pod(pass.backend());
            let pass = match pass {
                LendPassPod::Metal(m) => LendPass::Metal(MetalPass {
                    encoder: u64_to_ptr(m.encoder),
                    command_buffer: u64_to_ptr(m.command_buffer),
                    color_format: m.color_format,
                    depth_format: m.depth_format,
                    stencil_format: m.stencil_format,
                    sample_count: m.sample_count,
                }),
                LendPassPod::Vulkan(v) => LendPass::Vulkan(VulkanPass {
                    context: vulkan_context_from_pod(v.context),
                    command_buffer: u64_to_ptr(v.command_buffer),
                    render_pass: v.render_pass,
                    subpass: v.subpass,
                    sample_count: v.sample_count,
                    color_format: v.color_format,
                    depth_stencil_format: v.depth_stencil_format,
                }),
                LendPassPod::OpenGl(g) => LendPass::OpenGl(OpenGlPass {
                    framebuffer: g.framebuffer,
                    web_context: g.web_context,
                    web_framebuffer: g.web_framebuffer,
                }),
                LendPassPod::WebGpu(w) => LendPass::WebGpu {
                    device: w.device,
                    encoder: w.encoder,
                    color_format: w.color_format.as_str(),
                    depth_stencil_format: w.depth_stencil_format.as_str(),
                    sample_count: w.sample_count,
                },
                LendPassPod::D3d12(d) => LendPass::D3d12(D3d12Pass {
                    device: u64_to_ptr(d.device),
                    command_list: u64_to_ptr(d.command_list),
                    render_target_view: d.render_target_view,
                    color_format: d.color_format,
                    depth_stencil_view: d.depth_stencil_view,
                    depth_stencil_format: d.depth_stencil_format,
                }),
            };
            LendStage::Pass { backend, pass, layer_depth: *layer_depth }
        }
    }
}

// ---------------------------------------------------------------------------
// Cold-path JSON descriptor conversions
// ---------------------------------------------------------------------------

#[must_use]
pub(crate) fn layer_desc_to_json(desc: &LayerDesc<'_>) -> LayerDescJson {
    let input = match desc.input {
        LayerInput::Frame => LayerInputJson::Frame,
        LayerInput::ViewportTiles => LayerInputJson::ViewportTiles,
        LayerInput::GeometryTiles => LayerInputJson::GeometryTiles,
        LayerInput::RasterTiles => LayerInputJson::RasterTiles,
        LayerInput::RasterDemTiles => LayerInputJson::RasterDemTiles,
        LayerInput::SourceTiles => LayerInputJson::SourceTiles,
    };
    let tile_order = match desc.tile_order {
        TileOrder::ById => TileOrderJson::ById,
        TileOrder::ByY => TileOrderJson::ByY,
    };
    let terrain_mode = match desc.terrain_mode {
        TerrainMode::Flat => TerrainModeJson::Flat,
        TerrainMode::Stands => TerrainModeJson::Stands,
        TerrainMode::StandsHidingBehindGround => TerrainModeJson::StandsHidingBehindGround,
        TerrainMode::Drapes => TerrainModeJson::Drapes,
    };
    LayerDescJson {
        name: desc.name.to_owned(),
        input,
        tile_order,
        terrain_mode,
        is_volume: desc.is_volume,
        properties: desc.properties.iter().map(property_desc_to_json).collect(),
        reports_content_elevation: desc.reports_content_elevation,
        reads_style_images: desc.reads_style_images,
        participates_in_placement: desc.participates_in_placement,
    }
}

fn property_desc_to_json(p: &PropertyDesc<'_>) -> PropertyDescJson {
    let scope = match p.scope {
        PropertyScope::Paint => PropertyScopeJson::Paint,
        PropertyScope::Layout => PropertyScopeJson::Layout,
    };
    let default = match p.default {
        PropertyDefault::Float(value) => PropertyDefaultJson::Float { value },
        PropertyDefault::Bool(value) => PropertyDefaultJson::Bool { value },
        PropertyDefault::Color(c) => PropertyDefaultJson::Color { r: c.r, g: c.g, b: c.b, a: c.a },
        PropertyDefault::Vec2(v) => PropertyDefaultJson::Vec2 { x: v.x, y: v.y },
        PropertyDefault::LatLng(ll) => PropertyDefaultJson::LatLng { latitude: ll.latitude, longitude: ll.longitude },
        PropertyDefault::RotationDegrees(value) => PropertyDefaultJson::RotationDegrees { value },
        PropertyDefault::String(value) => PropertyDefaultJson::String { value: value.to_owned() },
        PropertyDefault::Enum { variants, default_index } => {
            PropertyDefaultJson::Enum { variants: variants.iter().map(|s| (*s).to_owned()).collect(), default_index }
        }
        PropertyDefault::Resource { default_url, usage, kind } => {
            let mut flags = Vec::new();
            if usage.contains(ResourceUse::DRAW) {
                flags.push(ResourceUseFlagJson::Draw);
            }
            if usage.contains(ResourceUse::LAYOUT) {
                flags.push(ResourceUseFlagJson::Layout);
            }
            PropertyDefaultJson::Resource { default_url: default_url.to_owned(), usage: flags, kind }
        }
    };
    PropertyDescJson {
        name: p.name.to_owned(),
        scope,
        data_driven: p.data_driven,
        paint_lays_out: p.paint_lays_out,
        attribute_name: p.attribute_name.to_owned(),
        default,
        transitions: Some(p.transitions),
    }
}

#[must_use]
pub(crate) fn program_desc_to_json(desc: &ProgramDesc<'_>) -> ProgramDescJson {
    ProgramDescJson {
        name: desc.name.to_owned(),
        buffers: desc.buffers.iter().map(buffer_desc_to_json).collect(),
        paint_params: desc.paint_params.map(shader_stages_to_json),
        projection: match desc.projection {
            ProjectionMode::None => ProjectionModeJson::None,
            ProjectionMode::PerDraw => ProjectionModeJson::PerDraw,
            ProjectionMode::Own => ProjectionModeJson::Own,
        },
        attributes: desc.attributes.iter().map(attribute_desc_to_json).collect(),
        instance_attributes: desc.instance_attributes.iter().map(attribute_desc_to_json).collect(),
        textures: desc.textures.iter().map(texture_desc_to_json).collect(),
        properties: desc.properties.iter().map(|s| (*s).to_owned()).collect(),
        wgsl: desc.wgsl.map(wgsl_source_to_json),
        msl: desc.msl.map(msl_source_to_json),
        glsl: desc.glsl.map(glsl_source_to_json),
        glsl_es: desc.glsl_es.map(glsl_es_source_to_json),
    }
}

const fn shader_stages_to_json(s: ShaderStages) -> ShaderStagesJson {
    match s {
        ShaderStages::Vertex => ShaderStagesJson::Vertex,
        ShaderStages::Fragment => ShaderStagesJson::Fragment,
        ShaderStages::Both => ShaderStagesJson::Both,
    }
}

fn variants_to_json(v: Variants<'_>) -> VariantsJson {
    match v {
        Variants::All => VariantsJson::All,
        Variants::Standing => VariantsJson::Standing,
        Variants::PerVertex => VariantsJson::PerVertex,
        Variants::Defined(s) => VariantsJson::Defined(s.to_owned()),
    }
}

fn block_desc_to_json(b: BlockDesc<'_>) -> BlockDescJson {
    BlockDescJson {
        name: b.name.to_owned(),
        byte_size: b.byte_size,
        members: b.members.iter().map(block_member_to_json).collect(),
    }
}

fn block_member_to_json(m: &BlockMember<'_>) -> BlockMemberJson {
    let ty = match m.ty {
        BlockMemberType::Float => BlockMemberTypeJson::Float,
        BlockMemberType::Int => BlockMemberTypeJson::Int,
        BlockMemberType::Uint => BlockMemberTypeJson::Uint,
        BlockMemberType::Vec2 => BlockMemberTypeJson::Vec2,
        BlockMemberType::Vec3 => BlockMemberTypeJson::Vec3,
        BlockMemberType::Vec4 => BlockMemberTypeJson::Vec4,
        BlockMemberType::Mat4 => BlockMemberTypeJson::Mat4,
        BlockMemberType::Vec4Array(n) => BlockMemberTypeJson::Vec4Array(n),
    };
    BlockMemberJson { name: m.name.to_owned(), ty, offset: m.offset }
}

fn buffer_desc_to_json(b: &BufferDesc<'_>) -> BufferDescJson {
    let kind = match b.kind {
        BufferKind::Uniform => BufferKindJson::Uniform,
        BufferKind::DrawUniform => BufferKindJson::DrawUniform,
        BufferKind::Storage => BufferKindJson::Storage,
        BufferKind::VerticesUint => BufferKindJson::VerticesUint,
        BufferKind::VerticesFloat => BufferKindJson::VerticesFloat,
    };
    BufferDescJson {
        name: b.name.to_owned(),
        kind,
        slot: b.slot,
        stages: shader_stages_to_json(b.stages),
        variants: variants_to_json(b.variants),
        block: b.block.map(block_desc_to_json),
        storage_stride: b.storage_stride,
    }
}

const fn attribute_format_to_json(f: AttributeFormat) -> AttributeFormatJson {
    match f {
        AttributeFormat::Byte => AttributeFormatJson::Byte,
        AttributeFormat::Byte2 => AttributeFormatJson::Byte2,
        AttributeFormat::Byte3 => AttributeFormatJson::Byte3,
        AttributeFormat::Byte4 => AttributeFormatJson::Byte4,
        AttributeFormat::UByte => AttributeFormatJson::UByte,
        AttributeFormat::UByte2 => AttributeFormatJson::UByte2,
        AttributeFormat::UByte3 => AttributeFormatJson::UByte3,
        AttributeFormat::UByte4 => AttributeFormatJson::UByte4,
        AttributeFormat::Short => AttributeFormatJson::Short,
        AttributeFormat::Short2 => AttributeFormatJson::Short2,
        AttributeFormat::Short3 => AttributeFormatJson::Short3,
        AttributeFormat::Short4 => AttributeFormatJson::Short4,
        AttributeFormat::UShort => AttributeFormatJson::UShort,
        AttributeFormat::UShort2 => AttributeFormatJson::UShort2,
        AttributeFormat::UShort3 => AttributeFormatJson::UShort3,
        AttributeFormat::UShort4 => AttributeFormatJson::UShort4,
        AttributeFormat::Int => AttributeFormatJson::Int,
        AttributeFormat::Int2 => AttributeFormatJson::Int2,
        AttributeFormat::Int3 => AttributeFormatJson::Int3,
        AttributeFormat::Int4 => AttributeFormatJson::Int4,
        AttributeFormat::UInt => AttributeFormatJson::UInt,
        AttributeFormat::UInt2 => AttributeFormatJson::UInt2,
        AttributeFormat::UInt3 => AttributeFormatJson::UInt3,
        AttributeFormat::UInt4 => AttributeFormatJson::UInt4,
        AttributeFormat::Float => AttributeFormatJson::Float,
        AttributeFormat::Float2 => AttributeFormatJson::Float2,
        AttributeFormat::Float3 => AttributeFormatJson::Float3,
        AttributeFormat::Float4 => AttributeFormatJson::Float4,
        AttributeFormat::UByte4Normalized => AttributeFormatJson::UByte4Normalized,
    }
}

fn attribute_desc_to_json(a: &AttributeDesc<'_>) -> AttributeDescJson {
    AttributeDescJson {
        name: a.name.to_owned(),
        format: attribute_format_to_json(a.format),
        variants: variants_to_json(a.variants),
    }
}

fn texture_desc_to_json(t: &TextureDesc<'_>) -> TextureDescJson {
    let read = match t.read {
        TextureRead::Filtered => TextureReadJson::Filtered,
        TextureRead::Unfiltered => TextureReadJson::Unfiltered,
        TextureRead::Texels => TextureReadJson::Texels,
    };
    TextureDescJson {
        name: t.name.to_owned(),
        read,
        stages: shader_stages_to_json(t.stages),
        variants: variants_to_json(t.variants),
    }
}

fn wgsl_source_to_json(w: WgslSource<'_>) -> WgslSourceJson {
    WgslSourceJson { vertex: w.vertex.to_owned(), fragment: w.fragment.to_owned(), prelude: w.prelude.to_owned() }
}

fn msl_source_to_json(m: MslSource<'_>) -> MslSourceJson {
    MslSourceJson {
        vertex_main_function: m.vertex_main_function.to_owned(),
        fragment_main_function: m.fragment_main_function.to_owned(),
        source: m.source.to_owned(),
        fast_math: m.fast_math,
    }
}

fn glsl_source_to_json(g: GlslSource<'_>) -> GlslSourceJson {
    GlslSourceJson { vertex: g.vertex.to_owned(), fragment: g.fragment.to_owned() }
}

const fn glsl_precision_to_json(p: GlslPrecision) -> GlslPrecisionJson {
    match p {
        GlslPrecision::Low => GlslPrecisionJson::Low,
        GlslPrecision::Medium => GlslPrecisionJson::Medium,
        GlslPrecision::High => GlslPrecisionJson::High,
    }
}

fn glsl_es_source_to_json(g: GlslEsSource<'_>) -> GlslEsSourceJson {
    GlslEsSourceJson {
        vertex: g.vertex.to_owned(),
        fragment: g.fragment.to_owned(),
        member_precisions: g
            .member_precisions
            .iter()
            .map(|mp: &GlslEsMemberPrecision<'_>| GlslEsMemberPrecisionJson {
                block_name: mp.block_name.to_owned(),
                precision: glsl_precision_to_json(mp.precision),
                member_names: mp.member_names.iter().map(|s| (*s).to_owned()).collect(),
            })
            .collect(),
        attribute_precisions: g
            .attribute_precisions
            .iter()
            .map(|ap: &GlslEsAttributePrecision<'_>| GlslEsAttributePrecisionJson {
                precision: glsl_precision_to_json(ap.precision),
                attribute_names: ap.attribute_names.iter().map(|s| (*s).to_owned()).collect(),
            })
            .collect(),
        highp_samplers: g.highp_samplers.iter().map(|s| (*s).to_owned()).collect(),
    }
}

pub(crate) fn expr_type_to_json(ty: &ExprType) -> mln_plugin::Result<ExprTypeJson> {
    match ty {
        ExprType::Null => Ok(ExprTypeJson::Null),
        ExprType::Boolean => Ok(ExprTypeJson::Boolean),
        ExprType::Number => Ok(ExprTypeJson::Number),
        ExprType::String => Ok(ExprTypeJson::String),
        ExprType::Color => Ok(ExprTypeJson::Color),
        ExprType::Object => Ok(ExprTypeJson::Object),
        ExprType::Value => Ok(ExprTypeJson::Value),
        ExprType::Array { item, len } => {
            let len = match len {
                None => None,
                Some(0) => {
                    return Err(Error::invalid_argument(
                        "fixed zero-length array expression types are not supported over the Plugin ABI",
                    ));
                }
                Some(n) => Some(
                    u32::try_from(*n)
                        .map_err(|_| Error::invalid_argument("array expression type length exceeds u32::MAX"))?,
                ),
            };
            Ok(ExprTypeJson::Array { item: Box::new(expr_type_to_json(item)?), len })
        }
    }
}

pub(crate) fn expr_params_to_json(params: &ExprParams) -> mln_plugin::Result<ExprParamsJson> {
    match params {
        ExprParams::Fixed(types) => {
            let mut out = Vec::with_capacity(types.len());
            for ty in types {
                out.push(expr_type_to_json(ty)?);
            }
            Ok(ExprParamsJson::Fixed(out))
        }
        ExprParams::Varargs(item) => Ok(ExprParamsJson::Varargs(expr_type_to_json(item)?)),
    }
}

pub(crate) fn expr_capabilities_to_json(caps: ExprCapabilities) -> mln_plugin::Result<Vec<ExprCapabilityJson>> {
    let unknown = caps.bits() & !ExprCapabilities::ALL.bits();
    if unknown != 0 {
        return Err(Error::invalid_argument(format!("unknown expression capability bits: {unknown:#x}")));
    }
    let mut out = Vec::new();
    if caps.contains(ExprCapabilities::CAMERA) {
        out.push(ExprCapabilityJson::Camera);
    }
    if caps.contains(ExprCapabilities::HOST) {
        out.push(ExprCapabilityJson::Host);
    }
    if caps.contains(ExprCapabilities::TILE) {
        out.push(ExprCapabilityJson::Tile);
    }
    if caps.contains(ExprCapabilities::FEATURE) {
        out.push(ExprCapabilityJson::Feature);
    }
    Ok(out)
}

#[must_use]
pub(crate) fn projection_desc_to_json(desc: &ProjectionDesc<'_>) -> ProjectionDescJson {
    let distance_metric = match desc.distance_metric {
        DistanceMetric::Spherical { radius_m } => DistanceMetricJson::Spherical { radius_m },
        DistanceMetric::Planar => DistanceMetricJson::Planar,
    };
    ProjectionDescJson {
        name: desc.name.to_owned(),
        tile_matrix_set: tile_matrix_set_to_json(desc.tile_matrix_set),
        valid_bounds: Some(crs_bounds_to_json(desc.valid_bounds)),
        latitude_range: desc.latitude_range,
        meters_per_unit: desc.meters_per_unit,
        wraps: desc.wraps,
        distance_metric,
    }
}

const fn crs_point_to_json(pt: CrsPoint) -> CrsPointJson {
    CrsPointJson { x: pt.x, y: pt.y }
}

const fn crs_bounds_to_json(b: CrsBounds) -> CrsBoundsJson {
    CrsBoundsJson { min: crs_point_to_json(b.min), max: crs_point_to_json(b.max) }
}

const fn tile_matrix_set_to_json(tms: TileMatrixSet) -> TileMatrixSetJson {
    TileMatrixSetJson { origin: crs_point_to_json(tms.origin), extent_at_zoom0: tms.extent_at_zoom0 }
}

#[must_use]
pub(crate) const fn member_place_to_json(place: MemberPlace) -> MemberPlaceJson {
    match place {
        MemberPlace::Root => MemberPlaceJson::Root,
        MemberPlace::Layer => MemberPlaceJson::Layer,
    }
}
