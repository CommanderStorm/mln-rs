//! Conversions between `mln_plugin` types and `mln_plugin_c::sys` C ABI structs.

use core::ffi::CStr;
use core::slice;

use mln_plugin::{
    Alignment, AttributeFormat, BlockMemberType, BufferKind, CanonicalTileId, CollisionItem, Color, ColorMode,
    Composite, CrsBounds, CrsPoint, CullFaceMode, CullFaceSide, CullFaceWinding, D3d12Encoder, D3d12Pass, DepthMode,
    DrawMode, DrawOptions, DrawRange, Error, FeatureType, FrameInfo, GeometrySourceOptions, GlslPrecision, GpuEnd,
    LatLng, LatLngBounds, LayerBlend, LayerInput, LendAt, LendEncoder, LendFrame, LendPass, LendStage, LightAnchor,
    LightInfo, MapMode, MetalEncoder, MetalPass, OpenGlEncoder, OpenGlPass, OverlapMode, PlacementParams, PointI16,
    ProjectedPoint, ProjectionMode, ProjectionUbo, ProjectionVariant, PropertyScope, RasterDemSourceOptions,
    RasterEncoding, RenderBackend, Result, SamplerState, ScreenPoint, ShaderStages, SourceKindOptions,
    SourceTypeOptions, Status, TerrainMode, TextureChannelType, TextureFilter, TextureFormat, TextureRead, TextureWrap,
    TileId, TileNecessity, TileOrder, TileResponse, TileScheme, TileTimes, TileTransform, Variants, Vec2, ViewInfo,
    VulkanContextDescriptor, VulkanEncoder, VulkanPass, WebGpuEncoder,
};

use crate::sys;

pub(crate) fn status_from_raw(code: sys::mln_status) -> Status {
    match code {
        sys::MLN_STATUS_INVALID_ARGUMENT => Status::InvalidArgument,
        sys::MLN_STATUS_INVALID_STATE => Status::InvalidState,
        sys::MLN_STATUS_WRONG_THREAD => Status::WrongThread,
        sys::MLN_STATUS_UNSUPPORTED => Status::Unsupported,
        sys::MLN_STATUS_NATIVE_ERROR => Status::NativeError,
        sys::MLN_STATUS_CANCELLED => Status::Cancelled,
        sys::MLN_STATUS_BUSY => Status::Busy,
        sys::MLN_STATUS_TARGET_LOST => Status::TargetLost,
        sys::MLN_STATUS_NOT_FOUND => Status::NotFound,
        sys::MLN_STATUS_ALREADY_EXISTS => Status::AlreadyExists,
        other => Status::Other(other),
    }
}

pub(crate) fn status_to_raw(status: Status) -> sys::mln_status {
    match status {
        Status::InvalidArgument => sys::MLN_STATUS_INVALID_ARGUMENT,
        Status::InvalidState => sys::MLN_STATUS_INVALID_STATE,
        Status::WrongThread => sys::MLN_STATUS_WRONG_THREAD,
        Status::Unsupported => sys::MLN_STATUS_UNSUPPORTED,
        Status::NativeError => sys::MLN_STATUS_NATIVE_ERROR,
        Status::Cancelled => sys::MLN_STATUS_CANCELLED,
        Status::Busy => sys::MLN_STATUS_BUSY,
        Status::TargetLost => sys::MLN_STATUS_TARGET_LOST,
        Status::NotFound => sys::MLN_STATUS_NOT_FOUND,
        Status::AlreadyExists => sys::MLN_STATUS_ALREADY_EXISTS,
        Status::Other(code) => code,
    }
}

pub(crate) fn new_diagnostic() -> sys::mln_diagnostic {
    sys::mln_diagnostic { size: size_of::<sys::mln_diagnostic>() as u32, message: [0; 4096] }
}

pub(crate) fn check_status(status: sys::mln_status) -> Result<()> {
    if status == sys::MLN_STATUS_OK { Ok(()) } else { Err(Error::new(status_from_raw(status), String::new())) }
}

pub(crate) fn check_diagnostic(status: sys::mln_status, diag: &sys::mln_diagnostic) -> Result<()> {
    if status == sys::MLN_STATUS_OK {
        return Ok(());
    }
    // SAFETY: `mln_diagnostic.message` is NUL-terminated by the C library on error
    // and zero-initialized by `new_diagnostic`.
    let msg = unsafe { CStr::from_ptr(diag.message.as_ptr()) }.to_string_lossy().into_owned();
    Err(Error::new(status_from_raw(status), msg))
}

pub(crate) fn buffer_view_to_str<'a>(view: sys::mln_buffer_view) -> &'a str {
    if view.data.is_null() || view.size == 0 {
        return "";
    }
    // SAFETY: Caller guarantees the borrowed `mln_buffer_view` stays valid for `'a`.
    let bytes = unsafe { slice::from_raw_parts(view.data.cast::<u8>(), view.size) };
    core::str::from_utf8(bytes).unwrap_or("")
}

pub(crate) const fn color_to_raw(c: Color) -> sys::mln_plugin_color {
    sys::mln_plugin_color { r: c.r, g: c.g, b: c.b, a: c.a }
}

pub(crate) const fn color_from_raw(c: sys::mln_plugin_color) -> Color {
    Color { r: c.r, g: c.g, b: c.b, a: c.a }
}

pub(crate) const fn vec2_to_raw(v: Vec2) -> sys::mln_plugin_vec2 {
    sys::mln_plugin_vec2 { x: v.x, y: v.y }
}

pub(crate) const fn vec2_from_raw(v: sys::mln_plugin_vec2) -> Vec2 {
    Vec2 { x: v.x, y: v.y }
}

pub(crate) const fn lat_lng_to_raw(ll: LatLng) -> sys::mln_lat_lng {
    sys::mln_lat_lng { latitude: ll.latitude, longitude: ll.longitude }
}

pub(crate) const fn lat_lng_from_raw(ll: sys::mln_lat_lng) -> LatLng {
    LatLng { latitude: ll.latitude, longitude: ll.longitude }
}

pub(crate) const fn crs_point_to_raw(p: CrsPoint) -> sys::mln_crs_point {
    sys::mln_crs_point { x: p.x, y: p.y }
}

pub(crate) const fn crs_point_from_raw(p: sys::mln_crs_point) -> CrsPoint {
    CrsPoint { x: p.x, y: p.y }
}

pub(crate) const fn crs_bounds_to_raw(b: CrsBounds) -> sys::mln_crs_bounds {
    sys::mln_crs_bounds { min: crs_point_to_raw(b.min), max: crs_point_to_raw(b.max) }
}

pub(crate) const fn crs_bounds_from_raw(b: sys::mln_crs_bounds) -> CrsBounds {
    CrsBounds { min: crs_point_from_raw(b.min), max: crs_point_from_raw(b.max) }
}

pub(crate) const fn bounds_to_raw(b: LatLngBounds) -> sys::mln_lat_lng_bounds {
    sys::mln_lat_lng_bounds { southwest: lat_lng_to_raw(b.southwest), northeast: lat_lng_to_raw(b.northeast) }
}

pub(crate) const fn canonical_tile_id_to_raw(t: CanonicalTileId) -> sys::mln_canonical_tile_id {
    sys::mln_canonical_tile_id { z: t.z, x: t.x, y: t.y }
}

pub(crate) const fn canonical_tile_id_from_raw(t: sys::mln_canonical_tile_id) -> CanonicalTileId {
    CanonicalTileId { z: t.z, x: t.x, y: t.y }
}

pub(crate) const fn tile_id_to_raw(t: TileId) -> sys::mln_tile_id {
    sys::mln_tile_id {
        overscaled_z: t.overscaled_z,
        wrap: t.wrap,
        canonical_z: t.canonical_z,
        canonical_x: t.canonical_x,
        canonical_y: t.canonical_y,
    }
}

pub(crate) const fn tile_id_from_raw(t: sys::mln_tile_id) -> TileId {
    TileId {
        overscaled_z: t.overscaled_z,
        wrap: t.wrap,
        canonical_z: t.canonical_z,
        canonical_x: t.canonical_x,
        canonical_y: t.canonical_y,
    }
}

pub(crate) const fn draw_range_to_raw(r: DrawRange) -> sys::mln_plugin_draw_range {
    sys::mln_plugin_draw_range {
        first_index: r.first_index,
        index_count: r.index_count,
        base_vertex: r.base_vertex,
        first_instance: r.first_instance,
        instance_count: r.instance_count,
    }
}

pub(crate) const fn projection_ubo_to_raw(u: &ProjectionUbo) -> sys::mln_plugin_projection_ubo {
    sys::mln_plugin_projection_ubo {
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

pub(crate) const fn projection_ubo_from_raw(u: sys::mln_plugin_projection_ubo) -> ProjectionUbo {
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

pub(crate) const fn layer_input_to_raw(v: LayerInput) -> sys::mln_plugin_layer_input {
    match v {
        LayerInput::Frame => sys::MLN_PLUGIN_LAYER_INPUT_FRAME,
        LayerInput::ViewportTiles => sys::MLN_PLUGIN_LAYER_INPUT_VIEWPORT_TILES,
        LayerInput::GeometryTiles => sys::MLN_PLUGIN_LAYER_INPUT_GEOMETRY_TILES,
        LayerInput::RasterTiles => sys::MLN_PLUGIN_LAYER_INPUT_RASTER_TILES,
        LayerInput::RasterDemTiles => sys::MLN_PLUGIN_LAYER_INPUT_RASTER_DEM_TILES,
        LayerInput::SourceTiles => sys::MLN_PLUGIN_LAYER_INPUT_SOURCE_TILES,
    }
}

pub(crate) const fn property_scope_to_raw(v: PropertyScope) -> sys::mln_plugin_property_scope {
    match v {
        PropertyScope::Paint => sys::MLN_PLUGIN_PROPERTY_SCOPE_PAINT,
        PropertyScope::Layout => sys::MLN_PLUGIN_PROPERTY_SCOPE_LAYOUT,
    }
}

pub(crate) const fn render_backend_from_raw(raw: sys::mln_render_backend) -> Option<RenderBackend> {
    match raw {
        sys::MLN_RENDER_BACKEND_METAL => Some(RenderBackend::Metal),
        sys::MLN_RENDER_BACKEND_VULKAN => Some(RenderBackend::Vulkan),
        sys::MLN_RENDER_BACKEND_OPEN_GL => Some(RenderBackend::OpenGl),
        sys::MLN_RENDER_BACKEND_WEB_GPU => Some(RenderBackend::WebGpu),
        sys::MLN_RENDER_BACKEND_D3D12 => Some(RenderBackend::D3d12),
        _ => None,
    }
}

pub(crate) const fn lend_at_to_raw(v: LendAt) -> sys::mln_plugin_lend_at {
    match v {
        LendAt::BeforePasses => sys::MLN_PLUGIN_LEND_AT_BEFORE_PASSES,
        LendAt::Pass => sys::MLN_PLUGIN_LEND_AT_PASS,
    }
}

pub(crate) const fn lend_at_from_raw(raw: sys::mln_plugin_lend_at) -> Option<LendAt> {
    match raw {
        sys::MLN_PLUGIN_LEND_AT_BEFORE_PASSES => Some(LendAt::BeforePasses),
        sys::MLN_PLUGIN_LEND_AT_PASS => Some(LendAt::Pass),
        _ => None,
    }
}

pub(crate) const fn gpu_end_from_raw(raw: sys::mln_plugin_gpu_end) -> GpuEnd {
    match raw {
        sys::MLN_PLUGIN_GPU_END_CONTEXT_LOST => GpuEnd::ContextLost,
        _ => GpuEnd::Completed,
    }
}

pub(crate) const fn map_mode_from_raw(raw: sys::mln_map_mode) -> MapMode {
    match raw {
        sys::MLN_MAP_MODE_STATIC => MapMode::Static,
        sys::MLN_MAP_MODE_TILE => MapMode::Tile,
        _ => MapMode::Continuous,
    }
}

pub(crate) const fn projection_variant_from_raw(raw: sys::mln_plugin_projection_variant) -> ProjectionVariant {
    match raw {
        sys::MLN_PLUGIN_PROJECTION_VARIANT_GLOBE => ProjectionVariant::Globe,
        sys::MLN_PLUGIN_PROJECTION_VARIANT_MERCATOR_STANDING => ProjectionVariant::MercatorStanding,
        sys::MLN_PLUGIN_PROJECTION_VARIANT_GLOBE_STANDING => ProjectionVariant::GlobeStanding,
        _ => ProjectionVariant::Mercator,
    }
}

pub(crate) const fn projection_variant_to_raw(v: ProjectionVariant) -> sys::mln_plugin_projection_variant {
    match v {
        ProjectionVariant::Mercator => sys::MLN_PLUGIN_PROJECTION_VARIANT_MERCATOR,
        ProjectionVariant::Globe => sys::MLN_PLUGIN_PROJECTION_VARIANT_GLOBE,
        ProjectionVariant::MercatorStanding => sys::MLN_PLUGIN_PROJECTION_VARIANT_MERCATOR_STANDING,
        ProjectionVariant::GlobeStanding => sys::MLN_PLUGIN_PROJECTION_VARIANT_GLOBE_STANDING,
    }
}

pub(crate) const fn alignment_to_raw(v: Alignment) -> sys::mln_plugin_alignment {
    match v {
        Alignment::Map => sys::MLN_PLUGIN_ALIGNMENT_MAP,
        Alignment::Viewport => sys::MLN_PLUGIN_ALIGNMENT_VIEWPORT,
    }
}

pub(crate) const fn feature_type_from_raw(raw: sys::mln_plugin_feature_type) -> FeatureType {
    match raw {
        sys::MLN_PLUGIN_FEATURE_TYPE_POINT => FeatureType::Point,
        sys::MLN_PLUGIN_FEATURE_TYPE_LINE_STRING => FeatureType::LineString,
        sys::MLN_PLUGIN_FEATURE_TYPE_POLYGON => FeatureType::Polygon,
        _ => FeatureType::Unknown,
    }
}

pub(crate) const fn tile_order_to_raw(v: TileOrder) -> sys::mln_plugin_tile_order {
    match v {
        TileOrder::ById => sys::MLN_PLUGIN_TILE_ORDER_BY_ID,
        TileOrder::ByY => sys::MLN_PLUGIN_TILE_ORDER_BY_Y,
    }
}

pub(crate) const fn terrain_mode_to_raw(v: TerrainMode) -> sys::mln_plugin_terrain_mode {
    match v {
        TerrainMode::Flat => sys::MLN_PLUGIN_TERRAIN_FLAT,
        TerrainMode::Stands => sys::MLN_PLUGIN_TERRAIN_STANDS,
        TerrainMode::StandsHidingBehindGround => sys::MLN_PLUGIN_TERRAIN_STANDS_HIDING_BEHIND_GROUND,
        TerrainMode::Drapes => sys::MLN_PLUGIN_TERRAIN_DRAPES,
    }
}

pub(crate) const fn tile_transform_to_raw(t: TileTransform) -> sys::mln_plugin_tile_transform {
    sys::mln_plugin_tile_transform {
        size: size_of::<sys::mln_plugin_tile_transform>() as u32,
        translate: t.translate,
        translate_anchor: alignment_to_raw(t.translate_anchor),
        near_clipped: t.near_clipped,
        pixel_aligned: t.pixel_aligned,
        volume_depth: t.volume_depth,
        depth_setback: t.depth_setback,
    }
}

pub(crate) const fn light_info_from_raw(raw: sys::mln_plugin_light_info) -> LightInfo {
    let anchor = match raw.anchor {
        sys::MLN_PLUGIN_LIGHT_ANCHOR_MAP => LightAnchor::Map,
        _ => LightAnchor::Viewport,
    };
    LightInfo { anchor, position: raw.position, color: color_from_raw(raw.color), intensity: raw.intensity }
}

pub(crate) const fn overlap_mode_to_raw(v: OverlapMode) -> sys::mln_plugin_overlap_mode {
    match v {
        OverlapMode::Never => sys::MLN_PLUGIN_OVERLAP_NEVER,
        OverlapMode::Always => sys::MLN_PLUGIN_OVERLAP_ALWAYS,
        OverlapMode::Cooperative => sys::MLN_PLUGIN_OVERLAP_COOPERATIVE,
    }
}

pub(crate) const fn placement_params_to_raw(p: PlacementParams) -> sys::mln_plugin_placement_params {
    sys::mln_plugin_placement_params {
        size: size_of::<sys::mln_plugin_placement_params>() as u32,
        overlap: overlap_mode_to_raw(p.overlap),
        ignore_placement: p.ignore_placement,
        pitch_with_map: p.pitch_with_map,
        rotate_with_map: p.rotate_with_map,
        translate_px: vec2_to_raw(p.translate_px),
        translate_anchor: alignment_to_raw(p.translate_anchor),
        box_scale: p.box_scale,
    }
}

pub(crate) const fn collision_item_to_raw(item: CollisionItem) -> sys::mln_plugin_collision_item {
    sys::mln_plugin_collision_item {
        size: size_of::<sys::mln_plugin_collision_item>() as u32,
        anchor_x: item.anchor[0],
        anchor_y: item.anchor[1],
        elevation: item.elevation,
        box_x1: item.base_box_px[0],
        box_y1: item.base_box_px[1],
        box_x2: item.base_box_px[2],
        box_y2: item.base_box_px[3],
        sort_key: item.sort_key,
        cross_tile_key: item.cross_tile_key,
        feature_index: item.feature_index,
    }
}

pub(crate) const fn frame_info_from_raw(raw: sys::mln_plugin_frame_info) -> FrameInfo {
    FrameInfo {
        width: raw.width,
        height: raw.height,
        pixel_ratio: raw.pixel_ratio,
        pixel_scale: raw.pixel_scale,
        pixels_to_gl_units: raw.pixels_to_gl_units,
        camera_moving: raw.camera_moving,
        terrain: raw.terrain,
        composites_with_frame_depth: raw.composites_with_frame_depth,
        drape_lit: raw.drape_lit,
        has_ground: raw.has_ground,
        time_point_ns: if raw.has_time_point { Some(raw.time_point_ns) } else { None },
        placement_fade: raw.placement_fade,
    }
}

pub(crate) const fn view_info_from_raw(raw: sys::mln_plugin_view_info) -> ViewInfo {
    ViewInfo {
        width: raw.width,
        height: raw.height,
        zoom: raw.zoom,
        integer_zoom: raw.integer_zoom,
        angle_rad: raw.angle_rad,
        pitch_rad: raw.pitch_rad,
        camera_to_center_distance: raw.camera_to_center_distance,
        is_globe: raw.is_globe,
        world_wraps: raw.world_wraps,
        center: lat_lng_from_raw(raw.center),
        roll_rad: raw.roll_rad,
        fov_rad: raw.fov_rad,
    }
}

pub(crate) const fn projected_point_from_raw(raw: sys::mln_plugin_projected_point) -> ProjectedPoint {
    ProjectedPoint {
        clip_x: raw.clip_x,
        clip_y: raw.clip_y,
        signed_distance_from_camera: raw.signed_distance_from_camera,
        occluded: raw.occluded,
    }
}

pub(crate) const fn color_mode_to_raw(v: ColorMode) -> sys::mln_plugin_color_mode {
    let kind = match v {
        ColorMode::AlphaBlended => sys::MLN_PLUGIN_COLOR_MODE_ALPHA_BLENDED,
        ColorMode::Unblended => sys::MLN_PLUGIN_COLOR_MODE_UNBLENDED,
        ColorMode::Additive => sys::MLN_PLUGIN_COLOR_MODE_ADDITIVE,
        ColorMode::Disabled => sys::MLN_PLUGIN_COLOR_MODE_DISABLED,
    };
    sys::mln_plugin_color_mode {
        kind,
        equation: sys::MLN_PLUGIN_BLEND_EQUATION_ADD,
        src_factor: sys::MLN_PLUGIN_BLEND_FACTOR_ONE,
        dst_factor: sys::MLN_PLUGIN_BLEND_FACTOR_ONE_MINUS_SRC_ALPHA,
        blend_color: sys::mln_plugin_color { r: 0.0, g: 0.0, b: 0.0, a: 0.0 },
        mask_r: true,
        mask_g: true,
        mask_b: true,
        mask_a: true,
    }
}

pub(crate) const fn cull_face_mode_to_raw(v: CullFaceMode) -> sys::mln_plugin_cull_face_mode {
    sys::mln_plugin_cull_face_mode {
        enabled: v.enabled,
        side: match v.side {
            CullFaceSide::Back => sys::MLN_PLUGIN_CULL_FACE_BACK,
            CullFaceSide::Front => sys::MLN_PLUGIN_CULL_FACE_FRONT,
            CullFaceSide::FrontAndBack => sys::MLN_PLUGIN_CULL_FACE_FRONT_AND_BACK,
        },
        winding: match v.winding {
            CullFaceWinding::Ccw => sys::MLN_PLUGIN_CULL_FACE_WINDING_CCW,
            CullFaceWinding::Cw => sys::MLN_PLUGIN_CULL_FACE_WINDING_CW,
        },
    }
}

pub(crate) const fn draw_mode_to_raw(v: DrawMode) -> (sys::mln_plugin_draw_mode_type, f32) {
    match v {
        DrawMode::Triangles => (sys::MLN_PLUGIN_DRAW_MODE_TRIANGLES, 0.0),
        DrawMode::TriangleStrip => (sys::MLN_PLUGIN_DRAW_MODE_TRIANGLE_STRIP, 0.0),
        DrawMode::TriangleFan => (sys::MLN_PLUGIN_DRAW_MODE_TRIANGLE_FAN, 0.0),
        DrawMode::Lines(w) => (sys::MLN_PLUGIN_DRAW_MODE_LINES, w),
        DrawMode::LineLoop(w) => (sys::MLN_PLUGIN_DRAW_MODE_LINE_LOOP, w),
        DrawMode::LineStrip(w) => (sys::MLN_PLUGIN_DRAW_MODE_LINE_STRIP, w),
        DrawMode::Points(s) => (sys::MLN_PLUGIN_DRAW_MODE_POINTS, s),
    }
}

pub(crate) const fn draw_options_to_raw(v: DrawOptions) -> sys::mln_plugin_draw_options {
    let (depth_mode, sub_layer, depth_write) = match v.depth {
        DepthMode::Layer { sub_layer, write } => (sys::MLN_PLUGIN_DEPTH_MODE_LAYER, sub_layer, write),
        DepthMode::Off => (sys::MLN_PLUGIN_DEPTH_MODE_OFF, 0, false),
        DepthMode::Volume { write } => (sys::MLN_PLUGIN_DEPTH_MODE_VOLUME, 0, write),
    };
    sys::mln_plugin_draw_options {
        size: size_of::<sys::mln_plugin_draw_options>() as u32,
        order: v.order,
        opaque: v.opaque,
        depth_mode,
        sub_layer,
        depth_write,
        clip: v.clip,
    }
}

pub(crate) const fn layer_blend_to_raw(v: LayerBlend) -> sys::mln_plugin_layer_blend {
    match v {
        LayerBlend::Normal => sys::MLN_PLUGIN_LAYER_BLEND_NORMAL,
        LayerBlend::Multiply => sys::MLN_PLUGIN_LAYER_BLEND_MULTIPLY,
        LayerBlend::Screen => sys::MLN_PLUGIN_LAYER_BLEND_SCREEN,
        LayerBlend::Overlay => sys::MLN_PLUGIN_LAYER_BLEND_OVERLAY,
        LayerBlend::Darken => sys::MLN_PLUGIN_LAYER_BLEND_DARKEN,
        LayerBlend::Lighten => sys::MLN_PLUGIN_LAYER_BLEND_LIGHTEN,
        LayerBlend::ColorDodge => sys::MLN_PLUGIN_LAYER_BLEND_COLOR_DODGE,
        LayerBlend::ColorBurn => sys::MLN_PLUGIN_LAYER_BLEND_COLOR_BURN,
        LayerBlend::HardLight => sys::MLN_PLUGIN_LAYER_BLEND_HARD_LIGHT,
        LayerBlend::SoftLight => sys::MLN_PLUGIN_LAYER_BLEND_SOFT_LIGHT,
        LayerBlend::Difference => sys::MLN_PLUGIN_LAYER_BLEND_DIFFERENCE,
        LayerBlend::Exclusion => sys::MLN_PLUGIN_LAYER_BLEND_EXCLUSION,
        LayerBlend::Hue => sys::MLN_PLUGIN_LAYER_BLEND_HUE,
        LayerBlend::Saturation => sys::MLN_PLUGIN_LAYER_BLEND_SATURATION,
        LayerBlend::Color => sys::MLN_PLUGIN_LAYER_BLEND_COLOR,
        LayerBlend::Luminosity => sys::MLN_PLUGIN_LAYER_BLEND_LUMINOSITY,
        LayerBlend::PlusLighter => sys::MLN_PLUGIN_LAYER_BLEND_PLUS_LIGHTER,
    }
}

pub(crate) const fn composite_to_raw(v: Composite) -> sys::mln_plugin_composite {
    sys::mln_plugin_composite {
        size: size_of::<sys::mln_plugin_composite>() as u32,
        opacity: v.opacity,
        blend: layer_blend_to_raw(v.blend),
        frame_depth: v.frame_depth,
    }
}

pub(crate) const fn texture_format_to_raw(v: TextureFormat) -> sys::mln_plugin_texture_format {
    match v {
        TextureFormat::Rgba8Unorm => sys::MLN_PLUGIN_TEXTURE_FORMAT_RGBA8_UNORM,
        TextureFormat::R8Unorm => sys::MLN_PLUGIN_TEXTURE_FORMAT_R8_UNORM,
        TextureFormat::A8Unorm => sys::MLN_PLUGIN_TEXTURE_FORMAT_A8_UNORM,
        TextureFormat::R16Float => sys::MLN_PLUGIN_TEXTURE_FORMAT_R16_FLOAT,
        TextureFormat::R32Float => sys::MLN_PLUGIN_TEXTURE_FORMAT_R32_FLOAT,
        TextureFormat::Rgba16Float => sys::MLN_PLUGIN_TEXTURE_FORMAT_RGBA16_FLOAT,
        TextureFormat::Rgba32Float => sys::MLN_PLUGIN_TEXTURE_FORMAT_RGBA32_FLOAT,
    }
}

pub(crate) const fn texture_channel_type_to_raw(v: TextureChannelType) -> sys::mln_plugin_texture_channel_type {
    match v {
        TextureChannelType::UnsignedByte => sys::MLN_PLUGIN_TEXTURE_CHANNEL_UNSIGNED_BYTE,
        TextureChannelType::HalfFloat => sys::MLN_PLUGIN_TEXTURE_CHANNEL_HALF_FLOAT,
        TextureChannelType::Float => sys::MLN_PLUGIN_TEXTURE_CHANNEL_FLOAT,
    }
}

pub(crate) const fn texture_channel_type_from_raw(v: sys::mln_plugin_texture_channel_type) -> TextureChannelType {
    match v {
        sys::MLN_PLUGIN_TEXTURE_CHANNEL_HALF_FLOAT => TextureChannelType::HalfFloat,
        sys::MLN_PLUGIN_TEXTURE_CHANNEL_FLOAT => TextureChannelType::Float,
        _ => TextureChannelType::UnsignedByte,
    }
}

pub(crate) const fn sampler_state_to_raw(v: SamplerState) -> sys::mln_plugin_sampler_state {
    sys::mln_plugin_sampler_state {
        filter: match v.filter {
            TextureFilter::Nearest => sys::MLN_PLUGIN_TEXTURE_FILTER_NEAREST,
            TextureFilter::Linear => sys::MLN_PLUGIN_TEXTURE_FILTER_LINEAR,
        },
        wrap_u: match v.wrap_u {
            TextureWrap::Clamp => sys::MLN_PLUGIN_TEXTURE_WRAP_CLAMP,
            TextureWrap::Repeat => sys::MLN_PLUGIN_TEXTURE_WRAP_REPEAT,
        },
        wrap_v: match v.wrap_v {
            TextureWrap::Clamp => sys::MLN_PLUGIN_TEXTURE_WRAP_CLAMP,
            TextureWrap::Repeat => sys::MLN_PLUGIN_TEXTURE_WRAP_REPEAT,
        },
        max_anisotropy: v.max_anisotropy,
        mipmapped: v.mipmapped,
    }
}

pub(crate) const fn shader_stages_to_raw(v: ShaderStages) -> sys::mln_plugin_shader_stages {
    match v {
        ShaderStages::Vertex => sys::MLN_PLUGIN_SHADER_STAGES_VERTEX,
        ShaderStages::Fragment => sys::MLN_PLUGIN_SHADER_STAGES_FRAGMENT,
        ShaderStages::Both => sys::MLN_PLUGIN_SHADER_STAGES_BOTH,
    }
}

pub(crate) const fn projection_mode_to_raw(v: ProjectionMode) -> sys::mln_plugin_projection_mode {
    match v {
        ProjectionMode::None => sys::MLN_PLUGIN_PROJECTION_MODE_NONE,
        ProjectionMode::PerDraw => sys::MLN_PLUGIN_PROJECTION_MODE_PER_DRAW,
        ProjectionMode::Own => sys::MLN_PLUGIN_PROJECTION_MODE_OWN,
    }
}

pub(crate) const fn variants_to_raw(v: Variants<'_>) -> (sys::mln_plugin_variants_kind, sys::mln_buffer_view) {
    match v {
        Variants::All => (sys::MLN_PLUGIN_VARIANTS_ALL, sys::mln_buffer_view::empty()),
        Variants::Standing => (sys::MLN_PLUGIN_VARIANTS_STANDING, sys::mln_buffer_view::empty()),
        Variants::PerVertex => (sys::MLN_PLUGIN_VARIANTS_PER_VERTEX, sys::mln_buffer_view::empty()),
        Variants::Defined(name) => (sys::MLN_PLUGIN_VARIANTS_DEFINED, sys::mln_buffer_view::from_str(name)),
    }
}

pub(crate) const fn block_member_type_to_raw(v: BlockMemberType) -> (sys::mln_plugin_block_member_type, u32) {
    match v {
        BlockMemberType::Float => (sys::MLN_PLUGIN_BLOCK_MEMBER_FLOAT, 0),
        BlockMemberType::Int => (sys::MLN_PLUGIN_BLOCK_MEMBER_INT, 0),
        BlockMemberType::Uint => (sys::MLN_PLUGIN_BLOCK_MEMBER_UINT, 0),
        BlockMemberType::Vec2 => (sys::MLN_PLUGIN_BLOCK_MEMBER_VEC2, 0),
        BlockMemberType::Vec3 => (sys::MLN_PLUGIN_BLOCK_MEMBER_VEC3, 0),
        BlockMemberType::Vec4 => (sys::MLN_PLUGIN_BLOCK_MEMBER_VEC4, 0),
        BlockMemberType::Mat4 => (sys::MLN_PLUGIN_BLOCK_MEMBER_MAT4, 0),
        BlockMemberType::Vec4Array(len) => (sys::MLN_PLUGIN_BLOCK_MEMBER_VEC4_ARRAY, len),
    }
}

pub(crate) const fn buffer_kind_to_raw(v: BufferKind) -> sys::mln_plugin_buffer_kind {
    match v {
        BufferKind::Uniform => sys::MLN_PLUGIN_BUFFER_KIND_UNIFORM,
        BufferKind::DrawUniform => sys::MLN_PLUGIN_BUFFER_KIND_DRAW_UNIFORM,
        BufferKind::Storage => sys::MLN_PLUGIN_BUFFER_KIND_STORAGE,
        BufferKind::VerticesUint => sys::MLN_PLUGIN_BUFFER_KIND_VERTICES_UINT,
        BufferKind::VerticesFloat => sys::MLN_PLUGIN_BUFFER_KIND_VERTICES_FLOAT,
    }
}

pub(crate) const fn attribute_format_to_raw(v: AttributeFormat) -> sys::mln_plugin_attribute_format {
    match v {
        AttributeFormat::Byte => sys::MLN_PLUGIN_ATTRIBUTE_BYTE,
        AttributeFormat::Byte2 => sys::MLN_PLUGIN_ATTRIBUTE_BYTE2,
        AttributeFormat::Byte3 => sys::MLN_PLUGIN_ATTRIBUTE_BYTE3,
        AttributeFormat::Byte4 => sys::MLN_PLUGIN_ATTRIBUTE_BYTE4,
        AttributeFormat::UByte => sys::MLN_PLUGIN_ATTRIBUTE_UBYTE,
        AttributeFormat::UByte2 => sys::MLN_PLUGIN_ATTRIBUTE_UBYTE2,
        AttributeFormat::UByte3 => sys::MLN_PLUGIN_ATTRIBUTE_UBYTE3,
        AttributeFormat::UByte4 => sys::MLN_PLUGIN_ATTRIBUTE_UBYTE4,
        AttributeFormat::Short => sys::MLN_PLUGIN_ATTRIBUTE_SHORT,
        AttributeFormat::Short2 => sys::MLN_PLUGIN_ATTRIBUTE_SHORT2,
        AttributeFormat::Short3 => sys::MLN_PLUGIN_ATTRIBUTE_SHORT3,
        AttributeFormat::Short4 => sys::MLN_PLUGIN_ATTRIBUTE_SHORT4,
        AttributeFormat::UShort => sys::MLN_PLUGIN_ATTRIBUTE_USHORT,
        AttributeFormat::UShort2 => sys::MLN_PLUGIN_ATTRIBUTE_USHORT2,
        AttributeFormat::UShort3 => sys::MLN_PLUGIN_ATTRIBUTE_USHORT3,
        AttributeFormat::UShort4 => sys::MLN_PLUGIN_ATTRIBUTE_USHORT4,
        AttributeFormat::Int => sys::MLN_PLUGIN_ATTRIBUTE_INT,
        AttributeFormat::Int2 => sys::MLN_PLUGIN_ATTRIBUTE_INT2,
        AttributeFormat::Int3 => sys::MLN_PLUGIN_ATTRIBUTE_INT3,
        AttributeFormat::Int4 => sys::MLN_PLUGIN_ATTRIBUTE_INT4,
        AttributeFormat::UInt => sys::MLN_PLUGIN_ATTRIBUTE_UINT,
        AttributeFormat::UInt2 => sys::MLN_PLUGIN_ATTRIBUTE_UINT2,
        AttributeFormat::UInt3 => sys::MLN_PLUGIN_ATTRIBUTE_UINT3,
        AttributeFormat::UInt4 => sys::MLN_PLUGIN_ATTRIBUTE_UINT4,
        AttributeFormat::Float => sys::MLN_PLUGIN_ATTRIBUTE_FLOAT,
        AttributeFormat::Float2 => sys::MLN_PLUGIN_ATTRIBUTE_FLOAT2,
        AttributeFormat::Float3 => sys::MLN_PLUGIN_ATTRIBUTE_FLOAT3,
        AttributeFormat::Float4 => sys::MLN_PLUGIN_ATTRIBUTE_FLOAT4,
        AttributeFormat::UByte4Normalized => sys::MLN_PLUGIN_ATTRIBUTE_UBYTE4_NORMALIZED,
    }
}

pub(crate) const fn texture_read_to_raw(v: TextureRead) -> sys::mln_plugin_texture_read {
    match v {
        TextureRead::Filtered => sys::MLN_PLUGIN_TEXTURE_READ_FILTERED,
        TextureRead::Unfiltered => sys::MLN_PLUGIN_TEXTURE_READ_UNFILTERED,
        TextureRead::Texels => sys::MLN_PLUGIN_TEXTURE_READ_TEXELS,
    }
}

pub(crate) const fn glsl_precision_to_raw(v: GlslPrecision) -> sys::mln_plugin_glsl_precision {
    match v {
        GlslPrecision::Low => sys::MLN_PLUGIN_GLSL_PRECISION_LOW,
        GlslPrecision::Medium => sys::MLN_PLUGIN_GLSL_PRECISION_MEDIUM,
        GlslPrecision::High => sys::MLN_PLUGIN_GLSL_PRECISION_HIGH,
    }
}

pub(crate) const fn tile_scheme_to_raw(v: TileScheme) -> sys::mln_plugin_tile_scheme {
    match v {
        TileScheme::Xyz => sys::MLN_PLUGIN_TILE_SCHEME_XYZ,
        TileScheme::Tms => sys::MLN_PLUGIN_TILE_SCHEME_TMS,
    }
}

pub(crate) const fn tile_times_to_raw(v: TileTimes) -> sys::mln_plugin_tile_times {
    let mut fields = 0u32;
    let modified_unix_ms = match v.modified_unix_ms {
        Some(t) => {
            fields |= sys::MLN_PLUGIN_TILE_TIMES_MODIFIED;
            t
        }
        None => 0,
    };
    let expires_unix_ms = match v.expires_unix_ms {
        Some(t) => {
            fields |= sys::MLN_PLUGIN_TILE_TIMES_EXPIRES;
            t
        }
        None => 0,
    };
    sys::mln_plugin_tile_times { fields, modified_unix_ms, expires_unix_ms }
}

pub(crate) const fn tile_necessity_from_raw(raw: sys::mln_plugin_tile_necessity) -> TileNecessity {
    match raw {
        sys::MLN_PLUGIN_TILE_NECESSITY_OPTIONAL => TileNecessity::Optional,
        _ => TileNecessity::Required,
    }
}

pub(crate) const fn raster_encoding_to_raw(v: RasterEncoding) -> sys::mln_style_raster_dem_encoding {
    match v {
        RasterEncoding::Mapbox => sys::MLN_STYLE_RASTER_DEM_ENCODING_MAPBOX,
        RasterEncoding::Terrarium => sys::MLN_STYLE_RASTER_DEM_ENCODING_TERRARIUM,
    }
}

pub(crate) const fn geometry_source_options_to_raw(
    opts: GeometrySourceOptions,
) -> sys::mln_plugin_geometry_source_options {
    let mut fields = 0u32;
    let buffer = match opts.buffer {
        Some(v) => {
            fields |= sys::MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_BUFFER;
            v
        }
        None => 128,
    };
    let tolerance = match opts.tolerance {
        Some(v) => {
            fields |= sys::MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_TOLERANCE;
            v
        }
        None => 0.375,
    };
    let clip = match opts.clip {
        Some(v) => {
            fields |= sys::MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_CLIP;
            v
        }
        None => false,
    };
    let wrap = match opts.wrap {
        Some(v) => {
            fields |= sys::MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_WRAP;
            v
        }
        None => false,
    };
    sys::mln_plugin_geometry_source_options { fields, buffer, tolerance, clip, wrap }
}

pub(crate) const fn raster_dem_source_options_to_raw(
    opts: RasterDemSourceOptions,
) -> sys::mln_plugin_raster_dem_source_options {
    let mut fields = 0u32;
    let encoding = match opts.encoding {
        Some(v) => {
            fields |= sys::MLN_PLUGIN_RASTER_DEM_SOURCE_OPTION_ENCODING;
            raster_encoding_to_raw(v)
        }
        None => sys::MLN_STYLE_RASTER_DEM_ENCODING_MAPBOX,
    };
    sys::mln_plugin_raster_dem_source_options { fields, encoding }
}

pub(crate) fn source_type_options_to_raw(opts: SourceTypeOptions<'_>) -> sys::mln_plugin_source_type_options {
    let mut fields = 0u32;
    let min_zoom = match opts.min_zoom {
        Some(v) => {
            fields |= sys::MLN_PLUGIN_SOURCE_TYPE_OPTION_MIN_ZOOM;
            v
        }
        None => 0.0,
    };
    let max_zoom = match opts.max_zoom {
        Some(v) => {
            fields |= sys::MLN_PLUGIN_SOURCE_TYPE_OPTION_MAX_ZOOM;
            v
        }
        None => 22.0,
    };
    let tile_size = match opts.tile_size {
        Some(v) => {
            fields |= sys::MLN_PLUGIN_SOURCE_TYPE_OPTION_TILE_SIZE;
            v
        }
        None => 512,
    };
    let scheme = match opts.scheme {
        Some(v) => {
            fields |= sys::MLN_PLUGIN_SOURCE_TYPE_OPTION_SCHEME;
            tile_scheme_to_raw(v)
        }
        None => sys::MLN_PLUGIN_TILE_SCHEME_XYZ,
    };
    let bounds = match opts.bounds {
        Some(v) => {
            fields |= sys::MLN_PLUGIN_SOURCE_TYPE_OPTION_BOUNDS;
            bounds_to_raw(v)
        }
        None => bounds_to_raw(LatLngBounds {
            southwest: LatLng::new(-85.051_129, -180.0),
            northeast: LatLng::new(85.051_129, 180.0),
        }),
    };
    let attribution = match opts.attribution {
        Some(v) => {
            fields |= sys::MLN_PLUGIN_SOURCE_TYPE_OPTION_ATTRIBUTION;
            sys::mln_buffer_view::from_str(v)
        }
        None => sys::mln_buffer_view::empty(),
    };
    let fetches_optional = match opts.fetches_optional {
        Some(v) => {
            fields |= sys::MLN_PLUGIN_SOURCE_TYPE_OPTION_FETCHES_OPTIONAL;
            v
        }
        None => false,
    };
    let (kind, kind_options) = match opts.kind {
        SourceKindOptions::Geometry(geom) => (
            sys::MLN_PLUGIN_SOURCE_KIND_GEOMETRY,
            sys::mln_plugin_source_kind_options { geometry: geometry_source_options_to_raw(geom) },
        ),
        SourceKindOptions::Raster => (
            sys::MLN_PLUGIN_SOURCE_KIND_RASTER,
            // SAFETY: all-zero union is valid for the empty RASTER variant.
            unsafe { core::mem::zeroed() },
        ),
        SourceKindOptions::RasterDem(dem) => (
            sys::MLN_PLUGIN_SOURCE_KIND_RASTER_DEM,
            sys::mln_plugin_source_kind_options { raster_dem: raster_dem_source_options_to_raw(dem) },
        ),
    };
    sys::mln_plugin_source_type_options {
        size: size_of::<sys::mln_plugin_source_type_options>() as u32,
        fields,
        name: sys::mln_buffer_view::from_str(opts.name),
        kind,
        kind_options,
        min_zoom,
        max_zoom,
        tile_size,
        scheme,
        bounds,
        attribution,
        fetches_optional,
    }
}

pub(crate) fn tile_response_to_raw(response: TileResponse<'_>) -> sys::mln_plugin_tile_response {
    let size = size_of::<sys::mln_plugin_tile_response>() as u32;
    match response {
        TileResponse::GeoJson { json, times } => sys::mln_plugin_tile_response {
            size,
            kind: sys::MLN_PLUGIN_TILE_RESPONSE_GEOJSON,
            data: sys::mln_plugin_tile_response_data {
                geojson: sys::mln_plugin_tile_json {
                    json: sys::mln_buffer_view::from_str(json),
                    times: tile_times_to_raw(times),
                },
            },
        },
        TileResponse::Mvt { bytes, times } => sys::mln_plugin_tile_response {
            size,
            kind: sys::MLN_PLUGIN_TILE_RESPONSE_MVT,
            data: sys::mln_plugin_tile_response_data {
                mvt: sys::mln_plugin_tile_bytes {
                    bytes: sys::mln_buffer_view::from_bytes(bytes),
                    times: tile_times_to_raw(times),
                },
            },
        },
        TileResponse::Mlt { bytes, times } => sys::mln_plugin_tile_response {
            size,
            kind: sys::MLN_PLUGIN_TILE_RESPONSE_MLT,
            data: sys::mln_plugin_tile_response_data {
                mlt: sys::mln_plugin_tile_bytes {
                    bytes: sys::mln_buffer_view::from_bytes(bytes),
                    times: tile_times_to_raw(times),
                },
            },
        },
        TileResponse::EncodedImage { bytes, times } => sys::mln_plugin_tile_response {
            size,
            kind: sys::MLN_PLUGIN_TILE_RESPONSE_ENCODED_IMAGE,
            data: sys::mln_plugin_tile_response_data {
                encoded_image: sys::mln_plugin_tile_bytes {
                    bytes: sys::mln_buffer_view::from_bytes(bytes),
                    times: tile_times_to_raw(times),
                },
            },
        },
        TileResponse::Empty { times } => sys::mln_plugin_tile_response {
            size,
            kind: sys::MLN_PLUGIN_TILE_RESPONSE_EMPTY,
            data: sys::mln_plugin_tile_response_data { empty: tile_times_to_raw(times) },
        },
        TileResponse::Missing => sys::mln_plugin_tile_response {
            size,
            kind: sys::MLN_PLUGIN_TILE_RESPONSE_MISSING,
            // SAFETY: `MISSING` carries no union payload.
            data: unsafe { core::mem::zeroed() },
        },
        TileResponse::Error { message, retrying } => sys::mln_plugin_tile_response {
            size,
            kind: sys::MLN_PLUGIN_TILE_RESPONSE_ERROR,
            data: sys::mln_plugin_tile_response_data {
                error: sys::mln_plugin_tile_error { message: sys::mln_buffer_view::from_str(message), retrying },
            },
        },
    }
}

pub(crate) fn lend_frame_from_raw(raw: &sys::mln_plugin_lend_frame) -> LendFrame {
    let m = raw.frame_projection.matrix;
    LendFrame {
        center: lat_lng_from_raw(raw.view.camera.center),
        zoom: raw.view.camera.zoom,
        bearing_deg: raw.view.camera.bearing,
        pitch_deg: raw.view.camera.pitch,
        projection_matrix: [
            [m.x.x, m.x.y, m.x.z, m.x.w],
            [m.y.x, m.y.y, m.y.z, m.y.w],
            [m.z.x, m.z.y, m.z.z, m.z.w],
            [m.w.x, m.w.y, m.w.z, m.w.w],
        ],
        clip_depth_zero_to_one: raw.frame_projection.clip_depth_range == sys::MLN_CLIP_DEPTH_RANGE_ZERO_TO_ONE,
        near_distance: raw.frame_projection.near_distance,
        far_distance: raw.frame_projection.far_distance,
        far_depth: raw.frame_projection.far_depth,
        globe: raw.frame_projection.globe,
        width: raw.width,
        height: raw.height,
    }
}

const fn vulkan_context_from_raw(raw: sys::mln_vulkan_context_descriptor) -> VulkanContextDescriptor {
    VulkanContextDescriptor {
        instance: raw.instance,
        physical_device: raw.physical_device,
        device: raw.device,
        graphics_queue: raw.graphics_queue,
        graphics_queue_family_index: raw.graphics_queue_family_index,
        get_instance_proc_addr: raw.get_instance_proc_addr,
        get_device_proc_addr: raw.get_device_proc_addr,
    }
}

pub(crate) fn lend_stage_from_raw(raw: &sys::mln_plugin_lend_parameters) -> Result<(LendAt, LendStage<'_>)> {
    let at = lend_at_from_raw(raw.at).ok_or_else(|| Error::invalid_argument("unknown lend stage"))?;
    match at {
        LendAt::BeforePasses => {
            // SAFETY: `raw.at == MLN_PLUGIN_LEND_AT_BEFORE_PASSES` selects `before_passes`.
            let bp = unsafe { raw.data.before_passes };
            let backend =
                render_backend_from_raw(bp.backend).ok_or_else(|| Error::invalid_argument("unknown render backend"))?;
            // SAFETY: `bp.backend` tags the active union variant.
            let encoder = match backend {
                RenderBackend::Metal => {
                    let m = unsafe { bp.encoder.metal };
                    LendEncoder::Metal(MetalEncoder { command_buffer: m.command_buffer })
                }
                RenderBackend::Vulkan => {
                    let v = unsafe { bp.encoder.vulkan };
                    LendEncoder::Vulkan(VulkanEncoder {
                        context: vulkan_context_from_raw(v.context),
                        command_buffer: v.command_buffer,
                    })
                }
                RenderBackend::OpenGl => {
                    let g = unsafe { bp.encoder.open_gl };
                    LendEncoder::OpenGl(OpenGlEncoder { web_context: g.web_context })
                }
                RenderBackend::WebGpu => {
                    let w = unsafe { bp.encoder.web_gpu };
                    LendEncoder::WebGpu(WebGpuEncoder { device: w.device, encoder: w.encoder })
                }
                RenderBackend::D3d12 => {
                    let d = unsafe { bp.encoder.d3d12 };
                    LendEncoder::D3d12(D3d12Encoder { device: d.device, command_list: d.command_list })
                }
            };
            Ok((at, LendStage::BeforePasses { backend, encoder }))
        }
        LendAt::Pass => {
            // SAFETY: `raw.at == MLN_PLUGIN_LEND_AT_PASS` selects `pass`.
            let lp = unsafe { raw.data.pass };
            let backend =
                render_backend_from_raw(lp.backend).ok_or_else(|| Error::invalid_argument("unknown render backend"))?;
            // SAFETY: `lp.backend` tags the active union variant.
            let pass = match backend {
                RenderBackend::Metal => {
                    let m = unsafe { lp.pass.metal };
                    LendPass::Metal(MetalPass {
                        encoder: m.encoder,
                        command_buffer: m.command_buffer,
                        color_format: m.color_format,
                        depth_format: m.depth_format,
                        stencil_format: m.stencil_format,
                        sample_count: m.sample_count,
                    })
                }
                RenderBackend::Vulkan => {
                    let v = unsafe { lp.pass.vulkan };
                    LendPass::Vulkan(VulkanPass {
                        context: vulkan_context_from_raw(v.context),
                        command_buffer: v.command_buffer,
                        render_pass: v.render_pass,
                        subpass: v.subpass,
                        sample_count: v.sample_count,
                        color_format: v.color_format,
                        depth_stencil_format: v.depth_stencil_format,
                    })
                }
                RenderBackend::OpenGl => {
                    let g = unsafe { lp.pass.open_gl };
                    LendPass::OpenGl(OpenGlPass {
                        framebuffer: g.framebuffer,
                        web_context: g.web_context,
                        web_framebuffer: g.web_framebuffer,
                    })
                }
                RenderBackend::WebGpu => {
                    let w = unsafe { lp.pass.web_gpu };
                    LendPass::WebGpu {
                        device: w.device,
                        encoder: w.encoder,
                        color_format: buffer_view_to_str(w.color_format),
                        depth_stencil_format: buffer_view_to_str(w.depth_stencil_format),
                        sample_count: w.sample_count,
                    }
                }
                RenderBackend::D3d12 => {
                    let d = unsafe { lp.pass.d3d12 };
                    LendPass::D3d12(D3d12Pass {
                        device: d.device,
                        command_list: d.command_list,
                        render_target_view: d.render_target_view,
                        color_format: d.color_format,
                        depth_stencil_view: d.depth_stencil_view,
                        depth_stencil_format: d.depth_stencil_format,
                    })
                }
            };
            Ok((at, LendStage::Pass { backend, pass, layer_depth: lp.layer_depth }))
        }
    }
}

// Compile-time layout checks for zero-copy slice casts between `mln_plugin` and `sys`.
const _: () = {
    assert!(size_of::<PointI16>() == size_of::<sys::mln_plugin_point_i16>());
    assert!(align_of::<PointI16>() == align_of::<sys::mln_plugin_point_i16>());
    assert!(size_of::<ScreenPoint>() == size_of::<sys::mln_screen_point>());
    assert!(align_of::<ScreenPoint>() == align_of::<sys::mln_screen_point>());
    assert!(size_of::<DrawRange>() == size_of::<sys::mln_plugin_draw_range>());
    assert!(align_of::<DrawRange>() == align_of::<sys::mln_plugin_draw_range>());
};
