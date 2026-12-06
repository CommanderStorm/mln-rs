//! Hot- and warm-path `mln_wire` binary request/reply messages covering 100%
//! of `crates/plugin-sdk/src/backend.rs` with zero cross-memory raw pointers.
//!
//! Bulk byte buffers (vertices, `u16` indices, RGBA pixels, `PointI16` rings,
//! raw resource bytes, uniform block bytes, GeoJSON feature strings) travel in
//! the separate `payload` slice rather than inside wire structs.

use mln_wire::Wire;

// ---------------------------------------------------------------------------
// Shared value types
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Wire)]
pub struct WireColor {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Wire)]
pub struct WireVec2 {
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Wire)]
pub struct WireLatLng {
    pub latitude: f64,
    pub longitude: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Wire)]
pub struct WireScreenPoint {
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Wire)]
pub struct WirePointI16 {
    pub x: i16,
    pub y: i16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Wire)]
pub struct WireCanonicalTileId {
    pub z: u32,
    pub x: u32,
    pub y: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Wire)]
pub struct WireTileId {
    pub overscaled_z: u32,
    pub wrap: i32,
    pub canonical_z: u32,
    pub canonical_x: u32,
    pub canonical_y: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Wire)]
pub struct WireDrawRange {
    pub first_index: u32,
    pub index_count: u32,
    pub base_vertex: i32,
    pub first_instance: u32,
    pub instance_count: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Wire)]
pub struct WireProjectionUbo {
    pub matrix: [f32; 16],
    pub fallback_matrix: [f32; 16],
    pub tile_mercator_coords: [f32; 4],
    pub clipping_plane: [f32; 4],
    pub projection_transition: f32,
    pub depth_offset: f32,
    pub translate: [f32; 2],
    pub anchor: [f32; 4],
    pub anchor_angles: [f32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Wire)]
pub enum WireCollisionShapeKind {
    Box { min: WireVec2, max: WireVec2 },
    Circle { center: WireVec2, radius: f32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Wire)]
pub struct WireCollisionShape {
    pub kind: WireCollisionShapeKind,
    pub placed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub enum WireMapMode {
    Continuous,
    Static,
    Tile,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub enum WireProjectionVariant {
    Mercator,
    Globe,
    MercatorStanding,
    GlobeStanding,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub enum WireAlignment {
    Map,
    Viewport,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub enum WireFeatureType {
    Unknown,
    Point,
    LineString,
    Polygon,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Wire)]
pub enum WireFeatureId {
    U64(u64),
    I64(i64),
    String(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Wire)]
pub struct WireStyleImageInfo {
    pub width: u32,
    pub height: u32,
    pub pixel_ratio: f32,
    pub sdf: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub enum WireTextureChannelType {
    UnsignedByte,
    HalfFloat,
    Float,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub struct WireSharedTargetInfo {
    pub width: u32,
    pub height: u32,
    pub channel_type: WireTextureChannelType,
}

#[derive(Clone, Copy, Debug, PartialEq, Wire)]
pub struct WireTileTransform {
    pub translate: [f32; 2],
    pub translate_anchor: WireAlignment,
    pub near_clipped: bool,
    pub pixel_aligned: bool,
    pub volume_depth: bool,
    pub depth_setback: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub enum WireLightAnchor {
    Map,
    Viewport,
}

#[derive(Clone, Copy, Debug, PartialEq, Wire)]
pub struct WireLightInfo {
    pub anchor: WireLightAnchor,
    pub position: [f32; 3],
    pub color: WireColor,
    pub intensity: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Wire)]
pub struct WireCollisionItem {
    pub anchor: [f32; 2],
    pub elevation: f32,
    pub base_box_px: [f32; 4],
    pub sort_key: f32,
    pub cross_tile_key: u64,
    pub feature_index: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Wire)]
pub struct WirePlacementItemState {
    pub opacity: f32,
    pub placed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Wire)]
pub struct WireFrameInfo {
    pub width: u32,
    pub height: u32,
    pub pixel_ratio: f32,
    pub pixel_scale: f64,
    pub pixels_to_gl_units: [f32; 2],
    pub camera_moving: bool,
    pub terrain: bool,
    pub composites_with_frame_depth: bool,
    pub drape_lit: bool,
    pub has_ground: bool,
    pub time_point_ns: Option<i64>,
    pub placement_fade: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Wire)]
pub struct WireViewInfo {
    pub width: u32,
    pub height: u32,
    pub zoom: f64,
    pub integer_zoom: u8,
    pub angle_rad: f64,
    pub pitch_rad: f64,
    pub camera_to_center_distance: f64,
    pub is_globe: bool,
    pub world_wraps: bool,
    pub center: WireLatLng,
    pub roll_rad: f64,
    pub fov_rad: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Wire)]
pub struct WireProjectedPoint {
    pub clip_x: f64,
    pub clip_y: f64,
    pub signed_distance_from_camera: f64,
    pub occluded: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub enum WireColorMode {
    AlphaBlended,
    Unblended,
    Additive,
    Disabled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub enum WireCullFaceSide {
    Back,
    Front,
    FrontAndBack,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub enum WireCullFaceWinding {
    Ccw,
    Cw,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub struct WireCullFaceMode {
    pub enabled: bool,
    pub side: WireCullFaceSide,
    pub winding: WireCullFaceWinding,
}

#[derive(Clone, Copy, Debug, PartialEq, Wire)]
pub enum WireDrawMode {
    Triangles,
    TriangleStrip,
    TriangleFan,
    Lines(f32),
    LineLoop(f32),
    LineStrip(f32),
    Points(f32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub enum WireDepthMode {
    Layer { sub_layer: u8, write: bool },
    Off,
    Volume { write: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub struct WireDrawOptions {
    pub order: i64,
    pub opaque: bool,
    pub depth: WireDepthMode,
    pub clip: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub enum WireTextureFormat {
    Rgba8Unorm,
    R8Unorm,
    A8Unorm,
    R16Float,
    R32Float,
    Rgba16Float,
    Rgba32Float,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub enum WireTextureFilter {
    Nearest,
    Linear,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub enum WireTextureWrap {
    Clamp,
    Repeat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub struct WireSamplerState {
    pub filter: WireTextureFilter,
    pub wrap_u: WireTextureWrap,
    pub wrap_v: WireTextureWrap,
    pub max_anisotropy: u8,
    pub mipmapped: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub enum WireLayerBlend {
    Normal,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
    PlusLighter,
}

#[derive(Clone, Copy, Debug, PartialEq, Wire)]
pub struct WireComposite {
    pub opacity: f32,
    pub blend: WireLayerBlend,
    pub frame_depth: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Wire)]
pub enum WireImageAlpha {
    Premultiplied,
    Straight,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub enum WireAttributeFormat {
    Byte,
    Byte2,
    Byte3,
    Byte4,
    UByte,
    UByte2,
    UByte3,
    UByte4,
    Short,
    Short2,
    Short3,
    Short4,
    UShort,
    UShort2,
    UShort3,
    UShort4,
    Int,
    Int2,
    Int3,
    Int4,
    UInt,
    UInt2,
    UInt3,
    UInt4,
    Float,
    Float2,
    Float3,
    Float4,
    UByte4Normalized,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub enum WirePropertyScope {
    Paint,
    Layout,
}

#[derive(Clone, Debug, PartialEq, Eq, Wire)]
pub struct WireVertexAttribute {
    pub name: String,
    pub format: WireAttributeFormat,
    pub offset: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Wire)]
pub struct WireVertexBinding {
    pub buffer_handle: u64,
    pub stride: u32,
    pub first_vertex: u32,
    pub attributes: Vec<WireVertexAttribute>,
}

#[derive(Clone, Debug, PartialEq, Wire)]
pub struct WireMeshDesc {
    pub program_handle: u64,
    pub projection_variant: WireProjectionVariant,
    pub extra_defines: Vec<String>,
    pub paint_attributes_handle: Option<u64>,
    pub color_mode: WireColorMode,
    pub cull_face_mode: WireCullFaceMode,
    pub draw_mode: WireDrawMode,
    pub vertex_bindings: Vec<WireVertexBinding>,
    pub vertex_count: u32,
    pub instance_bindings: Vec<WireVertexBinding>,
    pub indexes_handle: u64,
    pub ranges: Vec<WireDrawRange>,
    pub texture_handles: Vec<Option<u64>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Wire)]
pub struct WireLoadedFeatureInfo {
    pub feature_index: u32,
    pub feature_type: WireFeatureType,
    pub ring_count: u32,
    pub id: Option<WireFeatureId>,
}

// ---------------------------------------------------------------------------
// Generic small request / reply envelopes
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, Wire)]
pub struct NameReq {
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub struct U32Req {
    pub value: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub struct U32Reply {
    pub value: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub struct HandleReq {
    pub handle: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub struct BoolReply {
    pub value: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Wire)]
pub struct StringReply {
    pub value: String,
}

/// Guest-owned style extension member value reference returned by host lookups.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub struct MemberValueRef {
    pub registration_id: u64,
    pub value_handle: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub struct OptionalMemberValueReply {
    pub value: Option<MemberValueRef>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub struct TextureInfoReply {
    pub handle: u64,
    pub id: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub struct MeshInfoReply {
    pub handle: u64,
    pub seq: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub struct LoadedResourceMeta {
    pub handle: u64,
    pub id: u64,
    pub buffer_count: u32,
    pub image_count: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub struct DecodedImageMeta {
    pub width: u32,
    pub height: u32,
    pub alpha: WireImageAlpha,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub struct RasterTileMeta {
    pub image_id: u64,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub struct VertexStreamInfo {
    pub count: u32,
    pub stride: u32,
}

// ---------------------------------------------------------------------------
// GroundHeights
// ---------------------------------------------------------------------------

/// `HOST_OP_GROUND_HEIGHTS_APPLY` (`payload` holds packed `PointI16` centers).
#[derive(Clone, Debug, PartialEq, Eq, Wire)]
pub struct GroundHeightsApplyReq {
    pub mesh_handle: u64,
    pub resources_handle: u64,
    pub frame_handle: u64,
    pub tile_id: WireTileId,
    pub attribute_name: String,
}

// ---------------------------------------------------------------------------
// EvaluatedLayer & EvaluateCx
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Wire)]
pub enum EvaluatedPaintQuery {
    IsConstant,
    F32,
    F32ConstantOr(f32),
    Bool,
    Color,
    ColorConstantOr(WireColor),
    Vec2,
    LatLng,
    RotationDegrees,
    String,
    Enum,
}

/// `HOST_OP_EVALUATED_LAYER_PAINT`.
#[derive(Clone, Copy, Debug, PartialEq, Wire)]
pub struct EvaluatedPaintReq {
    pub slot: u32,
    pub query: EvaluatedPaintQuery,
}

/// Unified typed property reply for `EvaluatedLayer`, `TileBuildCx`, and `HitCx`.
#[derive(Clone, Debug, PartialEq, Wire)]
pub enum PropertyValueReply {
    Bool(bool),
    F32(f32),
    Color(WireColor),
    Vec2(WireVec2),
    LatLng(WireLatLng),
    String(String),
    Enum(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Wire)]
pub enum CompiledExprValue {
    F32(f32),
    Color(WireColor),
    Vec2(WireVec2),
}

/// `HOST_OP_EVALUATE_CX_EVAL_EXPR`.
#[derive(Clone, Copy, Debug, PartialEq, Wire)]
pub struct EvalCompiledExprReq {
    pub expr_handle: u64,
    pub fallback: CompiledExprValue,
}

// ---------------------------------------------------------------------------
// View & Frame
// ---------------------------------------------------------------------------

/// `HOST_OP_VIEW_PROJECT_TILE_POINT`.
#[derive(Clone, Copy, Debug, PartialEq, Wire)]
pub struct ProjectTilePointReq {
    pub tile_id: WireTileId,
    pub x: f64,
    pub y: f64,
    pub elevation_m: f64,
}

/// `HOST_OP_VIEW_MAP_ALIGNED_SCALE_AT`.
#[derive(Clone, Copy, Debug, PartialEq, Wire)]
pub struct TilePointF64Req {
    pub tile_id: WireTileId,
    pub x: f64,
    pub y: f64,
}

/// `HOST_OP_VIEW_TILE_UNIT_TRANSLATION`.
#[derive(Clone, Copy, Debug, PartialEq, Wire)]
pub struct TileUnitTranslationReq {
    pub tile_id: WireTileId,
    pub translate: WireVec2,
    pub anchor: WireAlignment,
}

/// `HOST_OP_FRAME_INFO`.
#[derive(Clone, Copy, Debug, PartialEq, Wire)]
pub struct FrameMetaReply {
    pub info: WireFrameInfo,
    pub view_handle: u64,
    pub light: WireLightInfo,
}

/// `HOST_OP_FRAME_TILE_PROJECTION`.
#[derive(Clone, Copy, Debug, PartialEq, Wire)]
pub struct TileProjectionReq {
    pub tile_id: WireTileId,
    pub transform: WireTileTransform,
}

/// `HOST_OP_FRAME_CAMERA_RELATIVE_PROJECTION`.
#[derive(Clone, Copy, Debug, PartialEq, Wire)]
pub struct CameraRelativeProjectionReq {
    pub origin_world: [f64; 3],
    pub volume_depth: bool,
}

/// `HOST_OP_FRAME_GROUND_HEIGHT` and `HOST_OP_FRAME_QUERY_CX_GROUND_HEIGHT`.
#[derive(Clone, Copy, Debug, PartialEq, Wire)]
pub struct GroundHeightF32Req {
    pub tile_id: WireTileId,
    pub x: f32,
    pub y: f32,
}

// ---------------------------------------------------------------------------
// Tile & TileGeometry
// ---------------------------------------------------------------------------

/// `HOST_OP_TILE_INFO`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub struct TileInfoReply {
    pub id: WireTileId,
    pub draw_id: WireTileId,
    pub render_passes: u32,
    pub data_passes: u32,
    /// Borrowed `TileGeometry` handle, or `0` if this tile has no geometry.
    pub geometry_handle: u64,
    pub placement_version: u64,
}

/// `HOST_OP_TILE_PAINT_ATTRIBUTES`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub struct TilePaintAttributesReq {
    pub resources_handle: u64,
    pub evaluated_handle: u64,
}

/// `HOST_OP_TILE_GEOMETRY_INFO` (`payload` carries raw metadata bytes).
#[derive(Clone, Debug, PartialEq, Wire)]
pub struct TileGeometryInfoReply {
    pub vertex_streams: Vec<VertexStreamInfo>,
    pub index_counts: Vec<u32>,
    pub draw_ranges: Vec<WireDrawRange>,
    pub max_elevation: f32,
}

/// `HOST_OP_TILE_GEOMETRY_BINDER_INTERPOLATION_FACTOR`.
#[derive(Clone, Debug, PartialEq, Wire)]
pub struct BinderInterpReq {
    pub layer_id: String,
    pub paint_slot: u32,
    pub zoom: f32,
}

/// `HOST_OP_TILE_GEOMETRY_BINDER_STATISTICS_MAX_F32`.
#[derive(Clone, Debug, PartialEq, Eq, Wire)]
pub struct BinderStatsReq {
    pub layer_id: String,
    pub paint_slot: u32,
}

// ---------------------------------------------------------------------------
// UpdateCx & PrepareCx
// ---------------------------------------------------------------------------

/// `HOST_OP_UPDATE_CX_INFO`.
#[derive(Clone, Debug, PartialEq, Eq, Wire)]
pub struct UpdateCxInfoReply {
    pub source_max_zoom: Option<u8>,
    pub tile_handles: Vec<u64>,
}

/// `HOST_OP_PREPARE_CX_INFO`.
#[derive(Clone, Debug, PartialEq, Eq, Wire)]
pub struct PrepareCxInfoReply {
    pub resources_handle: u64,
    pub tile_handles: Vec<u64>,
    pub picked_tiles: Vec<WireTileId>,
    pub destination_size: (u32, u32),
    pub style_image_version: u64,
}

/// `HOST_OP_PREPARE_CX_STYLE_IMAGE`.
#[derive(Clone, Debug, PartialEq, Eq, Wire)]
pub struct StyleImageReq {
    pub name: String,
    pub include_pixels: bool,
}

// ---------------------------------------------------------------------------
// TileBuildCx & TileGeometryBuilder
// ---------------------------------------------------------------------------

/// `HOST_OP_TILE_BUILD_CX_INFO`.
#[derive(Clone, Debug, PartialEq, Wire)]
pub struct TileBuildCxInfoReply {
    pub tile_id: WireTileId,
    pub zoom: f64,
    pub mode: WireMapMode,
    pub pixel_ratio: f32,
    pub first_load: bool,
    pub feature_count: u32,
    pub layer_handles: Vec<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub enum LayoutValueKind {
    F32,
    Bool,
    Color,
    Vec2,
    LatLng,
    RotationDegrees,
    String,
    Enum,
}

/// `HOST_OP_TILE_BUILD_CX_EVAL_LAYOUT`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub struct TileBuildEvalLayoutReq {
    pub layer_index: u32,
    pub layout_slot: u32,
    pub for_current_feature: bool,
    pub kind: LayoutValueKind,
}

/// `HOST_OP_TILE_BUILD_CX_EVAL_DRAW_RESOURCE` and `EVAL_LAYOUT_RESOURCE`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub struct TileBuildResourceReq {
    pub layer_index: u32,
    pub layout_slot: u32,
    pub for_current_feature: bool,
}

/// `HOST_OP_TILE_GEOM_BUILDER_ADD_VERTICES` (`payload` carries raw vertex bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub struct AddVerticesReq {
    pub vertex_count: u32,
    pub stride: u32,
}

// ---------------------------------------------------------------------------
// Resources & Draws
// ---------------------------------------------------------------------------

/// `HOST_OP_RESOURCES_CREATE_VERTICES` (`payload` carries raw vertex bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub struct CreateVerticesReq {
    pub vertex_count: u32,
    pub stride: u32,
    pub dynamic: bool,
}

/// `HOST_OP_RESOURCES_CREATE_TEXTURE`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub struct CreateTextureReq {
    pub format: WireTextureFormat,
    pub sampler: WireSamplerState,
}

/// `HOST_OP_RESOURCES_WRITE_TEXTURE` (`payload` carries raw texel bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub struct WriteTextureReq {
    pub texture_handle: u64,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub is_region: bool,
}

/// `HOST_OP_RESOURCES_CREATE_TARGET`.
#[derive(Clone, Copy, Debug, PartialEq, Wire)]
pub struct CreateTargetReq {
    pub width: u32,
    pub height: u32,
    pub channel_type: WireTextureChannelType,
    pub clear_color: WireColor,
}

/// `HOST_OP_RESOURCES_TARGET_SET_SIZE`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub struct TargetSetSizeReq {
    pub target_handle: u64,
    pub width: u32,
    pub height: u32,
}

/// `HOST_OP_RESOURCES_MESH_SET_TEXTURE`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub struct MeshSetTextureReq {
    pub mesh_handle: u64,
    pub slot: u32,
    pub texture_handle: Option<u64>,
}

/// `HOST_OP_RESOURCES_MESH_SET_SAMPLER`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub struct MeshSetSamplerReq {
    pub mesh_handle: u64,
    pub slot: u32,
    pub sampler: WireSamplerState,
}

/// `HOST_OP_RESOURCES_MESH_SET_PAINT`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub struct MeshSetPaintReq {
    pub mesh_handle: u64,
    pub paint_handle: u64,
}

/// `HOST_OP_RESOURCES_MESH_BIND_VERTICES`.
#[derive(Clone, Debug, PartialEq, Eq, Wire)]
pub struct MeshBindVerticesReq {
    pub mesh_handle: u64,
    pub binding: WireVertexBinding,
}

#[derive(Clone, Copy, Debug, PartialEq, Wire)]
pub struct TileDrawAt {
    pub tile_id: WireTileId,
    pub projection: WireProjectionUbo,
}

/// `HOST_OP_DRAWS_PUSH` (`payload` carries concatenated block bytes described by
/// `block_lengths`).
#[derive(Clone, Debug, PartialEq, Wire)]
pub struct DrawsPushReq {
    pub target_handle: Option<u64>,
    pub mesh_handle: u64,
    pub tile: Option<TileDrawAt>,
    pub options: WireDrawOptions,
    pub block_lengths: Vec<u32>,
}

/// `HOST_OP_DRAWS_SET_BLOCK` (`payload` carries raw uniform block bytes).
#[derive(Clone, Debug, PartialEq, Eq, Wire)]
pub struct DrawsSetBlockReq {
    pub target_handle: Option<u64>,
    pub program_handle: u64,
    pub buffer_name: String,
}

/// `HOST_OP_DRAWS_SET_COMPOSITE`.
#[derive(Clone, Copy, Debug, PartialEq, Wire)]
pub struct DrawsSetCompositeReq {
    pub target_handle: Option<u64>,
    pub composite: Option<WireComposite>,
}

// ---------------------------------------------------------------------------
// Queries (HitCx & FrameQueryCx)
// ---------------------------------------------------------------------------

/// `HOST_OP_HIT_CX_INFO`.
#[derive(Clone, Debug, PartialEq, Wire)]
pub struct HitCxInfoReply {
    pub evaluated_handle: u64,
    pub view_handle: u64,
    pub tile_id: WireTileId,
    pub pixels_to_tile_units: f32,
    pub has_ground: bool,
    pub query_geometry: Vec<WirePointI16>,
    pub screen_geometry: Vec<WireScreenPoint>,
    pub feature_ring_count: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub enum HitValueKind {
    F32,
    Bool,
    Color,
    Vec2,
    RotationDegrees,
    Enum,
    String,
}

/// `HOST_OP_HIT_CX_EVAL_PROPERTY`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub struct HitEvalPropertyReq {
    pub scope: WirePropertyScope,
    pub slot: u32,
    pub kind: HitValueKind,
}

/// `HOST_OP_HIT_CX_TRANSLATED_QUERY_GEOMETRY`.
#[derive(Clone, Copy, Debug, PartialEq, Wire)]
pub struct HitTranslatedGeometryReq {
    pub translate: WireVec2,
    pub anchor: WireAlignment,
}

/// `HOST_OP_HIT_CX_PLANE_GEOMETRY`.
#[derive(Clone, Copy, Debug, PartialEq, Wire)]
pub struct HitPlaneGeometryReq {
    pub elevation_m: f64,
    pub translate: WireVec2,
    pub anchor: WireAlignment,
}

/// `HOST_OP_HIT_CX_VIEWPORT_POINT` and `HOST_OP_HIT_CX_SHOWS`.
#[derive(Clone, Copy, Debug, PartialEq, Wire)]
pub struct HitPoint3Req {
    pub x: f64,
    pub y: f64,
    pub elevation_m: f64,
}

/// `HOST_OP_HIT_CX_PITCH_SCALED_SIZE`.
#[derive(Clone, Copy, Debug, PartialEq, Wire)]
pub struct HitPitchScaledSizeReq {
    pub size: f32,
    pub point: WirePointI16,
    pub elevation_m: f64,
    pub pitch_scale: WireAlignment,
    pub pitch_alignment: WireAlignment,
}

/// `HOST_OP_FRAME_QUERY_CX_INFO`.
#[derive(Clone, Debug, PartialEq, Wire)]
pub struct FrameQueryCxInfoReply {
    pub evaluated_handle: u64,
    pub view_handle: u64,
    pub has_ground: bool,
    pub geometry: Vec<WireScreenPoint>,
}

/// `HOST_OP_FRAME_QUERY_CX_GROUND_VISIBILITY`.
#[derive(Clone, Copy, Debug, PartialEq, Wire)]
pub struct GroundVisibilityReq {
    pub tile_id: WireTileId,
    pub x: f64,
    pub y: f64,
    pub elevation_m: f64,
}

// ---------------------------------------------------------------------------
// Style extensions (ExprCompileCx, StyleView & Routes)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub enum CompiledExprKind {
    F32,
    Color,
    Vec2,
}

/// `HOST_OP_EXPR_COMPILE` (`payload` carries UTF-8 JSON expression bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Wire)]
pub struct ExprCompileReq {
    pub kind: CompiledExprKind,
}

/// `HOST_OP_STYLE_VIEW_LAYER_MEMBER`.
#[derive(Clone, Debug, PartialEq, Eq, Wire)]
pub struct StyleViewLayerMemberReq {
    pub layer_index: u32,
    pub name: String,
}

/// `HOST_OP_ROUTES_TARGET`.
#[derive(Clone, Debug, PartialEq, Wire)]
pub struct RoutesTargetReq {
    pub name: String,
    pub channel_type: WireTextureChannelType,
    pub max_scale: Option<f32>,
}

/// `HOST_OP_ROUTES_ROUTE`.
#[derive(Clone, Debug, PartialEq, Eq, Wire)]
pub struct RoutesRouteReq {
    pub layer_id: String,
    pub target_name: String,
}

// ---------------------------------------------------------------------------
// Guest callback wire messages
// ---------------------------------------------------------------------------

/// `GUEST_OP_LAYER_DECODE_RESOURCE` (`payload` carries raw resource file bytes).
#[derive(Clone, Debug, PartialEq, Eq, Wire)]
pub struct DecodeResourceReq {
    pub kind: u32,
    pub url: String,
    pub builder_handle: u64,
}

/// `GUEST_OP_LAYER_HIT` reply.
#[derive(Clone, Copy, Debug, Default, PartialEq, Wire)]
pub enum LayerHitReply {
    #[default]
    Miss,
    InPlace,
    AtDistance(f64),
}

/// Camera context inside `GUEST_OP_EXPR_EVAL`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Wire)]
pub struct WireExprCamera {
    pub zoom: f64,
    pub bearing: f64,
    pub pitch: f64,
    pub roll: f64,
    pub field_of_view: f64,
    pub center: WireLatLng,
    pub center_altitude: f64,
    pub viewport_width: f64,
    pub viewport_height: f64,
    pub meters_per_pixel: f64,
    pub is_globe: bool,
}

/// Evaluated argument inside `GUEST_OP_EXPR_EVAL`.
#[derive(Clone, Debug, PartialEq, Wire)]
pub enum WireExprArg {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Color(WireColor),
    ArrayJson(String),
    ObjectJson(String),
}

/// `GUEST_OP_EXPR_EVAL` request.
#[derive(Clone, Debug, PartialEq, Wire)]
pub struct ExprEvalReq {
    pub overload_index: u32,
    pub args: Vec<WireExprArg>,
    pub camera: Option<WireExprCamera>,
    pub tile: Option<WireCanonicalTileId>,
}

/// Value returned by `GUEST_OP_EXPR_EVAL`.
#[derive(Clone, Debug, Default, PartialEq, Wire)]
pub enum WireExprValue {
    #[default]
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Color(WireColor),
    Json(String),
}

/// `GUEST_OP_EXPR_EVAL` reply.
#[derive(Clone, Debug, PartialEq, Wire)]
pub enum ExprEvalReply {
    Ok(WireExprValue),
    Err(String),
}

// ---------------------------------------------------------------------------
// Zero-allocation borrowed wire codecs for hot-path messages
//
// Each encoder/decoder below uses the exact same `mln_wire` byte layout as the
// owned struct above, allowing callers to reuse scratch buffers and borrow
// strings directly from the request slice.
// ---------------------------------------------------------------------------

/// Borrowed view of [`WireExprArg`] with identical `mln_wire` encoding.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WireExprArgRef<'a> {
    Null,
    Bool(bool),
    Number(f64),
    String(&'a str),
    Color(WireColor),
    ArrayJson(&'a str),
    ObjectJson(&'a str),
}

impl<'a> WireExprArgRef<'a> {
    /// Writes this argument in the exact wire format of [`WireExprArg`].
    pub fn write(&self, w: &mut mln_wire::Writer<'_>) {
        match *self {
            Self::Null => mln_wire::write_tag(w, 0),
            Self::Bool(b) => {
                mln_wire::write_tag(w, 1);
                b.write(w);
            }
            Self::Number(n) => {
                mln_wire::write_tag(w, 2);
                n.write(w);
            }
            Self::String(s) => {
                mln_wire::write_tag(w, 3);
                mln_wire::write_str(w, s);
            }
            Self::Color(c) => {
                mln_wire::write_tag(w, 4);
                c.write(w);
            }
            Self::ArrayJson(s) => {
                mln_wire::write_tag(w, 5);
                mln_wire::write_str(w, s);
            }
            Self::ObjectJson(s) => {
                mln_wire::write_tag(w, 6);
                mln_wire::write_str(w, s);
            }
        }
    }

    /// Reads an argument borrowing strings directly from `r`.
    pub fn read(r: &mut mln_wire::Reader<'a>) -> Option<Self> {
        match r.tag()? {
            0 => Some(Self::Null),
            1 => Some(Self::Bool(bool::read(r)?)),
            2 => Some(Self::Number(f64::read(r)?)),
            3 => Some(Self::String(mln_wire::read_str(r)?)),
            4 => Some(Self::Color(WireColor::read(r)?)),
            5 => Some(Self::ArrayJson(mln_wire::read_str(r)?)),
            6 => Some(Self::ObjectJson(mln_wire::read_str(r)?)),
            _ => r.fail_tag(),
        }
    }
}

/// Decoded header of [`ExprEvalReq`] with arguments delivered to a callback.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExprEvalMeta {
    pub overload_index: u32,
    pub camera: Option<WireExprCamera>,
    pub tile: Option<WireCanonicalTileId>,
}

/// Encodes [`ExprEvalReq`] into `out` by streaming arguments from `write_args`
/// without allocating intermediate `Vec<WireExprArg>` or `String` values.
pub fn encode_expr_eval_req_into<E>(
    out: &mut Vec<u8>,
    overload_index: u32,
    arg_count: usize,
    write_args: impl FnOnce(&mut mln_wire::Writer<'_>) -> Result<(), E>,
    camera: Option<WireExprCamera>,
    tile: Option<WireCanonicalTileId>,
) -> Result<Result<(), E>, crate::AbiError> {
    out.clear();
    let mut writer = mln_wire::Writer::from_vec(core::mem::take(out));
    overload_index.write(&mut writer);
    mln_wire::write_varint(&mut writer, arg_count as u64);
    if let Err(err) = write_args(&mut writer) {
        if let Ok(bytes) = writer.finish() {
            *out = bytes;
        }
        return Ok(Err(err));
    }
    camera.write(&mut writer);
    tile.write(&mut writer);
    match writer.finish() {
        Ok(bytes) => {
            *out = bytes;
            Ok(Ok(()))
        }
        Err(err) => Err(crate::AbiError::WireEncode(err)),
    }
}

/// Decodes [`ExprEvalReq`] borrowing string arguments directly from `bytes`.
///
/// Up to 8 arguments are stored on the stack; calls with more than 8 arguments
/// fall back to a heap `Vec`.
pub fn decode_expr_eval_req_borrowed<'a, R>(
    bytes: &'a [u8],
    f: impl FnOnce(ExprEvalMeta, &[WireExprArgRef<'a>]) -> R,
) -> Result<R, crate::AbiError> {
    const STACK_ARGS: usize = 8;
    let mut r = mln_wire::Reader::new(bytes);
    let Some(overload_index) = u32::read(&mut r) else {
        return Err(crate::AbiError::WireDecode(crate::wire_error_str(r.error())));
    };
    let Some(arg_len) = r.length() else {
        return Err(crate::AbiError::WireDecode(crate::wire_error_str(r.error())));
    };
    if arg_len <= STACK_ARGS {
        let mut stack_args = [WireExprArgRef::Null; STACK_ARGS];
        for slot in &mut stack_args[..arg_len] {
            let Some(arg) = WireExprArgRef::read(&mut r) else {
                return Err(crate::AbiError::WireDecode(crate::wire_error_str(r.error())));
            };
            *slot = arg;
        }
        let Some(camera) = Option::<WireExprCamera>::read(&mut r) else {
            return Err(crate::AbiError::WireDecode(crate::wire_error_str(r.error())));
        };
        let Some(tile) = Option::<WireCanonicalTileId>::read(&mut r) else {
            return Err(crate::AbiError::WireDecode(crate::wire_error_str(r.error())));
        };
        if !r.rest().is_empty() {
            return Err(crate::AbiError::WireDecode("bytes after the end"));
        }
        Ok(f(ExprEvalMeta { overload_index, camera, tile }, &stack_args[..arg_len]))
    } else {
        let mut heap_args = Vec::with_capacity(arg_len.min(r.rest().len()));
        for _ in 0..arg_len {
            let Some(arg) = WireExprArgRef::read(&mut r) else {
                return Err(crate::AbiError::WireDecode(crate::wire_error_str(r.error())));
            };
            heap_args.push(arg);
        }
        let Some(camera) = Option::<WireExprCamera>::read(&mut r) else {
            return Err(crate::AbiError::WireDecode(crate::wire_error_str(r.error())));
        };
        let Some(tile) = Option::<WireCanonicalTileId>::read(&mut r) else {
            return Err(crate::AbiError::WireDecode(crate::wire_error_str(r.error())));
        };
        if !r.rest().is_empty() {
            return Err(crate::AbiError::WireDecode("bytes after the end"));
        }
        Ok(f(ExprEvalMeta { overload_index, camera, tile }, &heap_args))
    }
}

/// Encodes [`BinderInterpReq`] into `out` without cloning `layer_id`.
pub fn encode_binder_interp_req_into(
    out: &mut Vec<u8>,
    layer_id: &str,
    paint_slot: u32,
    zoom: f32,
) -> Result<(), crate::AbiError> {
    out.clear();
    let mut writer = mln_wire::Writer::from_vec(core::mem::take(out));
    mln_wire::write_str(&mut writer, layer_id);
    paint_slot.write(&mut writer);
    zoom.write(&mut writer);
    match writer.finish() {
        Ok(bytes) => {
            *out = bytes;
            Ok(())
        }
        Err(err) => Err(crate::AbiError::WireEncode(err)),
    }
}

/// Decodes [`BinderInterpReq`] borrowing `layer_id` from `bytes`.
pub fn decode_binder_interp_req_borrowed(bytes: &[u8]) -> Result<(&str, u32, f32), crate::AbiError> {
    let mut r = mln_wire::Reader::new(bytes);
    let result = (|| {
        let layer_id = mln_wire::read_str(&mut r)?;
        let paint_slot = u32::read(&mut r)?;
        let zoom = f32::read(&mut r)?;
        Some((layer_id, paint_slot, zoom))
    })();
    match result {
        Some(_) if !r.rest().is_empty() => Err(crate::AbiError::WireDecode("bytes after the end")),
        Some(v) => Ok(v),
        None => Err(crate::AbiError::WireDecode(crate::wire_error_str(r.error()))),
    }
}

/// Encodes [`DrawsSetBlockReq`] into `out` without cloning `buffer_name`.
pub fn encode_draws_set_block_req_into(
    out: &mut Vec<u8>,
    target_handle: Option<u64>,
    program_handle: u64,
    buffer_name: &str,
) -> Result<(), crate::AbiError> {
    out.clear();
    let mut writer = mln_wire::Writer::from_vec(core::mem::take(out));
    target_handle.write(&mut writer);
    program_handle.write(&mut writer);
    mln_wire::write_str(&mut writer, buffer_name);
    match writer.finish() {
        Ok(bytes) => {
            *out = bytes;
            Ok(())
        }
        Err(err) => Err(crate::AbiError::WireEncode(err)),
    }
}

/// Decodes [`DrawsSetBlockReq`] borrowing `buffer_name` from `bytes`.
pub fn decode_draws_set_block_req_borrowed(bytes: &[u8]) -> Result<(Option<u64>, u64, &str), crate::AbiError> {
    let mut r = mln_wire::Reader::new(bytes);
    let result = (|| {
        let target_handle = Option::<u64>::read(&mut r)?;
        let program_handle = u64::read(&mut r)?;
        let buffer_name = mln_wire::read_str(&mut r)?;
        Some((target_handle, program_handle, buffer_name))
    })();
    match result {
        Some(_) if !r.rest().is_empty() => Err(crate::AbiError::WireDecode("bytes after the end")),
        Some(v) => Ok(v),
        None => Err(crate::AbiError::WireDecode(crate::wire_error_str(r.error()))),
    }
}

/// Encodes [`DrawsPushReq`] into `out` without allocating `block_lengths: Vec<u32>`.
pub fn encode_draws_push_req_into(
    out: &mut Vec<u8>,
    target_handle: Option<u64>,
    mesh_handle: u64,
    tile: Option<TileDrawAt>,
    options: WireDrawOptions,
    blocks: &[&[u8]],
) -> Result<(), crate::AbiError> {
    out.clear();
    let mut writer = mln_wire::Writer::from_vec(core::mem::take(out));
    target_handle.write(&mut writer);
    mesh_handle.write(&mut writer);
    tile.write(&mut writer);
    options.write(&mut writer);
    mln_wire::write_varint(&mut writer, blocks.len() as u64);
    for block in blocks {
        let len = u32::try_from(block.len()).map_err(|_| crate::AbiError::InvalidValue("block exceeds u32::MAX"))?;
        len.write(&mut writer);
    }
    match writer.finish() {
        Ok(bytes) => {
            *out = bytes;
            Ok(())
        }
        Err(err) => Err(crate::AbiError::WireEncode(err)),
    }
}

/// Decoded fields of [`DrawsPushReq`] with block slices carved directly out of
/// `payload` without heap allocation for up to 8 uniform blocks.
pub fn decode_draws_push_borrowed<'p, R>(
    req: &[u8],
    payload: &'p [u8],
    f: impl FnOnce(Option<u64>, u64, Option<TileDrawAt>, WireDrawOptions, &[&'p [u8]]) -> R,
) -> Result<R, crate::AbiError> {
    const STACK_BLOCKS: usize = 8;
    let mut r = mln_wire::Reader::new(req);
    let header = (|| {
        let target_handle = Option::<u64>::read(&mut r)?;
        let mesh_handle = u64::read(&mut r)?;
        let tile = Option::<TileDrawAt>::read(&mut r)?;
        let options = WireDrawOptions::read(&mut r)?;
        let block_count = r.length()?;
        Some((target_handle, mesh_handle, tile, options, block_count))
    })();
    let Some((target_handle, mesh_handle, tile, options, block_count)) = header else {
        return Err(crate::AbiError::WireDecode(crate::wire_error_str(r.error())));
    };

    let mut offset = 0usize;
    if block_count <= STACK_BLOCKS {
        let mut stack_slices: [&'p [u8]; STACK_BLOCKS] = [&[]; STACK_BLOCKS];
        for slot in &mut stack_slices[..block_count] {
            let Some(len) = u32::read(&mut r) else {
                return Err(crate::AbiError::WireDecode(crate::wire_error_str(r.error())));
            };
            let end = offset
                .checked_add(len as usize)
                .ok_or(crate::AbiError::InvalidValue("draws_push block_lengths overflow"))?;
            if end > payload.len() {
                return Err(crate::AbiError::InvalidValue("draws_push block_lengths exceed payload size"));
            }
            *slot = &payload[offset..end];
            offset = end;
        }
        if !r.rest().is_empty() {
            return Err(crate::AbiError::WireDecode("bytes after the end"));
        }
        if offset != payload.len() {
            return Err(crate::AbiError::InvalidValue("draws_push payload size does not match sum of block_lengths"));
        }
        Ok(f(target_handle, mesh_handle, tile, options, &stack_slices[..block_count]))
    } else {
        let mut slices = Vec::with_capacity(block_count.min(r.rest().len()));
        for _ in 0..block_count {
            let Some(len) = u32::read(&mut r) else {
                return Err(crate::AbiError::WireDecode(crate::wire_error_str(r.error())));
            };
            let end = offset
                .checked_add(len as usize)
                .ok_or(crate::AbiError::InvalidValue("draws_push block_lengths overflow"))?;
            if end > payload.len() {
                return Err(crate::AbiError::InvalidValue("draws_push block_lengths exceed payload size"));
            }
            slices.push(&payload[offset..end]);
            offset = end;
        }
        if !r.rest().is_empty() {
            return Err(crate::AbiError::WireDecode("bytes after the end"));
        }
        if offset != payload.len() {
            return Err(crate::AbiError::InvalidValue("draws_push payload size does not match sum of block_lengths"));
        }
        Ok(f(target_handle, mesh_handle, tile, options, &slices))
    }
}
