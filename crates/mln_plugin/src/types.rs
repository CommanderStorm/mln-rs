//! Safe Rust value types bridging the C Plugin ABI.

use crate::sys;

/// Straight (non-premultiplied) extended-sRGB RGBA color.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const BLACK: Self = Self::rgba(0.0, 0.0, 0.0, 1.0);
    pub const WHITE: Self = Self::rgba(1.0, 1.0, 1.0, 1.0);
    pub const TRANSPARENT: Self = Self::rgba(0.0, 0.0, 0.0, 0.0);

    #[must_use]
    pub const fn rgba(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    /// Converts this straight RGBA color into premultiplied RGBA via the host
    /// C ABI (`mln_plugin_color_to_premultiplied`).
    #[must_use]
    pub fn to_premultiplied(self) -> [f32; 4] {
        let mut out = [0.0f32; 4];
        // SAFETY: `out` is a writable 4-float array.
        unsafe { sys::mln_plugin_color_to_premultiplied(self.into(), out.as_mut_ptr()) };
        out
    }
}

impl From<Color> for sys::mln_plugin_color {
    fn from(c: Color) -> Self {
        Self { r: c.r, g: c.g, b: c.b, a: c.a }
    }
}

impl From<sys::mln_plugin_color> for Color {
    fn from(c: sys::mln_plugin_color) -> Self {
        Self { r: c.r, g: c.g, b: c.b, a: c.a }
    }
}

/// Two-component float vector.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

impl Vec2 {
    #[must_use]
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

impl From<[f32; 2]> for Vec2 {
    fn from([x, y]: [f32; 2]) -> Self {
        Self { x, y }
    }
}

impl From<Vec2> for [f32; 2] {
    fn from(v: Vec2) -> Self {
        [v.x, v.y]
    }
}

impl From<Vec2> for sys::mln_plugin_vec2 {
    fn from(v: Vec2) -> Self {
        Self { x: v.x, y: v.y }
    }
}

impl From<sys::mln_plugin_vec2> for Vec2 {
    fn from(v: sys::mln_plugin_vec2) -> Self {
        Self { x: v.x, y: v.y }
    }
}

/// Geographic coordinate in WGS84 degrees.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LatLng {
    pub latitude: f64,
    pub longitude: f64,
}

impl LatLng {
    #[must_use]
    pub const fn new(latitude: f64, longitude: f64) -> Self {
        Self { latitude, longitude }
    }

    /// Wraps longitude into `[-180, 180]`.
    #[must_use]
    pub fn wrapped(self) -> Self {
        let lon = if (-180.0..=180.0).contains(&self.longitude) {
            self.longitude
        } else {
            let w = (self.longitude + 180.0).rem_euclid(360.0) - 180.0;
            if w == -180.0 && self.longitude > 0.0 { 180.0 } else { w }
        };
        Self { latitude: self.latitude, longitude: lon }
    }
}

impl From<LatLng> for sys::mln_lat_lng {
    fn from(ll: LatLng) -> Self {
        Self { latitude: ll.latitude, longitude: ll.longitude }
    }
}

impl From<sys::mln_lat_lng> for LatLng {
    fn from(ll: sys::mln_lat_lng) -> Self {
        Self { latitude: ll.latitude, longitude: ll.longitude }
    }
}

/// Geographic bounding box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LatLngBounds {
    pub southwest: LatLng,
    pub northeast: LatLng,
}

impl From<LatLngBounds> for sys::mln_lat_lng_bounds {
    fn from(b: LatLngBounds) -> Self {
        Self { southwest: b.southwest.into(), northeast: b.northeast.into() }
    }
}

/// Screen-space coordinate in logical pixels from top-left.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScreenPoint {
    pub x: f64,
    pub y: f64,
}

impl From<sys::mln_screen_point> for ScreenPoint {
    fn from(p: sys::mln_screen_point) -> Self {
        Self { x: p.x, y: p.y }
    }
}

/// Tile-space integer point.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PointI16 {
    pub x: i16,
    pub y: i16,
}

impl PointI16 {
    #[must_use]
    pub const fn new(x: i16, y: i16) -> Self {
        Self { x, y }
    }
}

impl From<PointI16> for sys::mln_plugin_point_i16 {
    fn from(p: PointI16) -> Self {
        Self { x: p.x, y: p.y }
    }
}

impl From<sys::mln_plugin_point_i16> for PointI16 {
    fn from(p: sys::mln_plugin_point_i16) -> Self {
        Self { x: p.x, y: p.y }
    }
}

/// Canonical tile coordinate (`z`, `x`, `y`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct CanonicalTileId {
    pub z: u32,
    pub x: u32,
    pub y: u32,
}

impl CanonicalTileId {
    #[must_use]
    pub const fn new(z: u32, x: u32, y: u32) -> Self {
        Self { z, x, y }
    }
}

impl From<CanonicalTileId> for sys::mln_canonical_tile_id {
    fn from(t: CanonicalTileId) -> Self {
        Self { z: t.z, x: t.x, y: t.y }
    }
}

impl From<sys::mln_canonical_tile_id> for CanonicalTileId {
    fn from(t: sys::mln_canonical_tile_id) -> Self {
        Self { z: t.z, x: t.x, y: t.y }
    }
}

/// Overscaled/unwrapped tile identifier.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct TileId {
    pub overscaled_z: u32,
    pub wrap: i32,
    pub canonical_z: u32,
    pub canonical_x: u32,
    pub canonical_y: u32,
}

impl TileId {
    #[must_use]
    pub const fn new(overscaled_z: u32, wrap: i32, canonical_z: u32, canonical_x: u32, canonical_y: u32) -> Self {
        Self { overscaled_z, wrap, canonical_z, canonical_x, canonical_y }
    }

    #[must_use]
    pub const fn unwrapped(wrap: i32, z: u32, x: u32, y: u32) -> Self {
        Self { overscaled_z: z, wrap, canonical_z: z, canonical_x: x, canonical_y: y }
    }

    /// Converts a logical pixel length into tile units for this tile at `zoom`.
    #[must_use]
    pub fn pixels_to_tile_units(self, pixel_value: f32, zoom: f32) -> f32 {
        // SAFETY: pure value computation on the C side.
        unsafe { sys::mln_plugin_tile_pixels_to_tile_units(self.into(), pixel_value, zoom) }
    }
}

impl From<TileId> for sys::mln_tile_id {
    fn from(t: TileId) -> Self {
        Self {
            overscaled_z: t.overscaled_z,
            wrap: t.wrap,
            canonical_z: t.canonical_z,
            canonical_x: t.canonical_x,
            canonical_y: t.canonical_y,
        }
    }
}

impl From<sys::mln_tile_id> for TileId {
    fn from(t: sys::mln_tile_id) -> Self {
        Self {
            overscaled_z: t.overscaled_z,
            wrap: t.wrap,
            canonical_z: t.canonical_z,
            canonical_x: t.canonical_x,
            canonical_y: t.canonical_y,
        }
    }
}

/// One indexed draw call range within a mesh.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DrawRange {
    pub first_index: u32,
    pub index_count: u32,
    pub base_vertex: i32,
    pub first_instance: u32,
    pub instance_count: u32,
}

impl DrawRange {
    #[must_use]
    pub const fn indexes(index_count: u32) -> Self {
        Self { first_index: 0, index_count, base_vertex: 0, first_instance: 0, instance_count: 1 }
    }
}

impl From<DrawRange> for sys::mln_plugin_draw_range {
    fn from(r: DrawRange) -> Self {
        Self {
            first_index: r.first_index,
            index_count: r.index_count,
            base_vertex: r.base_vertex,
            first_instance: r.first_instance,
            instance_count: r.instance_count,
        }
    }
}

impl From<sys::mln_plugin_draw_range> for DrawRange {
    fn from(r: sys::mln_plugin_draw_range) -> Self {
        Self {
            first_index: r.first_index,
            index_count: r.index_count,
            base_vertex: r.base_vertex,
            first_instance: r.first_instance,
            instance_count: r.instance_count,
        }
    }
}

/// Per-draw tile projection uniform block.
pub type ProjectionUbo = sys::mln_plugin_projection_ubo;

/// What input data drives a plugin layer's per-frame preparation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayerInput {
    /// No source tiles; `prepare` renders against the frame and camera view.
    Frame,
    /// No source tiles; `update` receives viewport tiles and picks tiles for `prepare`.
    ViewportTiles,
    /// Vector/GeoJSON geometry source tiles; tile workers run `build_tile_geometry`.
    GeometryTiles,
    /// Decoded RGBA raster source tiles.
    RasterTiles,
    /// Elevation DEM source tiles.
    RasterDemTiles,
}

impl LayerInput {
    #[must_use]
    pub const fn to_raw(self) -> sys::mln_plugin_layer_input {
        match self {
            Self::Frame => sys::MLN_PLUGIN_LAYER_INPUT_FRAME,
            Self::ViewportTiles => sys::MLN_PLUGIN_LAYER_INPUT_VIEWPORT_TILES,
            Self::GeometryTiles => sys::MLN_PLUGIN_LAYER_INPUT_GEOMETRY_TILES,
            Self::RasterTiles => sys::MLN_PLUGIN_LAYER_INPUT_RASTER_TILES,
            Self::RasterDemTiles => sys::MLN_PLUGIN_LAYER_INPUT_RASTER_DEM_TILES,
        }
    }
}

/// Graphics backend active for a render session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderBackend {
    Metal,
    Vulkan,
    OpenGl,
    WebGpu,
    D3d12,
}

impl RenderBackend {
    #[must_use]
    pub const fn from_raw(raw: sys::mln_render_backend) -> Option<Self> {
        match raw {
            sys::MLN_RENDER_BACKEND_METAL => Some(Self::Metal),
            sys::MLN_RENDER_BACKEND_VULKAN => Some(Self::Vulkan),
            sys::MLN_RENDER_BACKEND_OPEN_GL => Some(Self::OpenGl),
            sys::MLN_RENDER_BACKEND_WEB_GPU => Some(Self::WebGpu),
            sys::MLN_RENDER_BACKEND_D3D12 => Some(Self::D3d12),
            _ => None,
        }
    }
}

/// When in a frame the renderer lends raw backend GPU commands to a layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LendAt {
    /// Outside the map's render pass, before passes begin (prerender).
    BeforePasses,
    /// Inside the map's translucent render pass, at the layer's place.
    Pass,
}

impl LendAt {
    #[must_use]
    pub const fn to_raw(self) -> sys::mln_plugin_lend_at {
        match self {
            Self::BeforePasses => sys::MLN_PLUGIN_LEND_AT_BEFORE_PASSES,
            Self::Pass => sys::MLN_PLUGIN_LEND_AT_PASS,
        }
    }

    #[must_use]
    pub const fn from_raw(raw: sys::mln_plugin_lend_at) -> Option<Self> {
        match raw {
            sys::MLN_PLUGIN_LEND_AT_BEFORE_PASSES => Some(Self::BeforePasses),
            sys::MLN_PLUGIN_LEND_AT_PASS => Some(Self::Pass),
            _ => None,
        }
    }
}

/// How the GPU work waited on by [`crate::AfterGpu::push`] ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuEnd {
    /// The GPU finished the renderer's work; GPU objects can be destroyed.
    Completed,
    /// The renderer's graphics objects were lost; forget GPU objects without destroying them.
    ContextLost,
}

impl GpuEnd {
    #[must_use]
    pub const fn from_raw(raw: sys::mln_plugin_gpu_end) -> Self {
        match raw {
            sys::MLN_PLUGIN_GPU_END_CONTEXT_LOST => Self::ContextLost,
            _ => Self::Completed,
        }
    }
}

/// Map rendering mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapMode {
    Continuous,
    Static,
    Tile,
}

impl MapMode {
    #[must_use]
    pub const fn from_raw(raw: sys::mln_map_mode) -> Self {
        match raw {
            sys::MLN_MAP_MODE_STATIC => Self::Static,
            sys::MLN_MAP_MODE_TILE => Self::Tile,
            _ => Self::Continuous,
        }
    }
}

/// Active projection variant for shader compilation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectionVariant {
    Mercator,
    Globe,
    MercatorStanding,
    GlobeStanding,
}

impl ProjectionVariant {
    #[must_use]
    pub const fn from_raw(raw: sys::mln_plugin_projection_variant) -> Self {
        match raw {
            sys::MLN_PLUGIN_PROJECTION_VARIANT_GLOBE => Self::Globe,
            sys::MLN_PLUGIN_PROJECTION_VARIANT_MERCATOR_STANDING => Self::MercatorStanding,
            sys::MLN_PLUGIN_PROJECTION_VARIANT_GLOBE_STANDING => Self::GlobeStanding,
            _ => Self::Mercator,
        }
    }

    #[must_use]
    pub const fn to_raw(self) -> sys::mln_plugin_projection_variant {
        match self {
            Self::Mercator => sys::MLN_PLUGIN_PROJECTION_VARIANT_MERCATOR,
            Self::Globe => sys::MLN_PLUGIN_PROJECTION_VARIANT_GLOBE,
            Self::MercatorStanding => sys::MLN_PLUGIN_PROJECTION_VARIANT_MERCATOR_STANDING,
            Self::GlobeStanding => sys::MLN_PLUGIN_PROJECTION_VARIANT_GLOBE_STANDING,
        }
    }
}

/// Translate anchor or pitch alignment frame of reference.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alignment {
    Map,
    Viewport,
}

impl Alignment {
    #[must_use]
    pub const fn to_raw(self) -> sys::mln_plugin_alignment {
        match self {
            Self::Map => sys::MLN_PLUGIN_ALIGNMENT_MAP,
            Self::Viewport => sys::MLN_PLUGIN_ALIGNMENT_VIEWPORT,
        }
    }
}

/// Vector tile feature geometry type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeatureType {
    Unknown,
    Point,
    LineString,
    Polygon,
}

impl FeatureType {
    #[must_use]
    pub const fn from_raw(raw: sys::mln_plugin_feature_type) -> Self {
        match raw {
            sys::MLN_PLUGIN_FEATURE_TYPE_POINT => Self::Point,
            sys::MLN_PLUGIN_FEATURE_TYPE_LINE_STRING => Self::LineString,
            sys::MLN_PLUGIN_FEATURE_TYPE_POLYGON => Self::Polygon,
            _ => Self::Unknown,
        }
    }
}

/// Render pass bitmask.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderPasses(pub sys::mln_plugin_render_pass_flags);

impl RenderPasses {
    pub const NONE: Self = Self(0);
    pub const OPAQUE: Self = Self(sys::MLN_PLUGIN_RENDER_PASS_OPAQUE);
    pub const TRANSLUCENT: Self = Self(sys::MLN_PLUGIN_RENDER_PASS_TRANSLUCENT);

    #[must_use]
    pub const fn from_bits(bits: sys::mln_plugin_render_pass_flags) -> Self {
        Self(bits)
    }

    #[must_use]
    pub const fn bits(self) -> sys::mln_plugin_render_pass_flags {
        self.0
    }

    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }
}

/// Tile change bitmask reported by `PrepareCx::take_tile_changes`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TileChanges(pub sys::mln_plugin_tile_change_flags);

impl TileChanges {
    #[must_use]
    pub const fn from_bits(bits: sys::mln_plugin_tile_change_flags) -> Self {
        Self(bits)
    }

    #[must_use]
    pub const fn paint(self) -> bool {
        (self.0 & sys::MLN_PLUGIN_TILE_CHANGE_PAINT) != 0
    }

    #[must_use]
    pub const fn opacity(self) -> bool {
        (self.0 & sys::MLN_PLUGIN_TILE_CHANGE_OPACITY) != 0
    }

    #[must_use]
    pub const fn dynamic(self) -> bool {
        (self.0 & sys::MLN_PLUGIN_TILE_CHANGE_DYNAMIC) != 0
    }

    #[must_use]
    pub const fn sort(self) -> bool {
        (self.0 & sys::MLN_PLUGIN_TILE_CHANGE_SORT) != 0
    }

    #[must_use]
    pub const fn any_paint(self) -> bool {
        self.paint() || self.dynamic()
    }
}

/// Order in which tiles are passed to a layer's prepare callback.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TileOrder {
    #[default]
    ById,
    ByY,
}

impl TileOrder {
    #[must_use]
    pub const fn to_raw(self) -> sys::mln_plugin_tile_order {
        match self {
            Self::ById => sys::MLN_PLUGIN_TILE_ORDER_BY_ID,
            Self::ByY => sys::MLN_PLUGIN_TILE_ORDER_BY_Y,
        }
    }
}

/// How a plugin layer interacts with 3D terrain.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TerrainMode {
    #[default]
    Flat,
    Stands,
    StandsHidingBehindGround,
    Drapes,
}

impl TerrainMode {
    #[must_use]
    pub const fn to_raw(self) -> sys::mln_plugin_terrain_mode {
        match self {
            Self::Flat => sys::MLN_PLUGIN_TERRAIN_FLAT,
            Self::Stands => sys::MLN_PLUGIN_TERRAIN_STANDS,
            Self::StandsHidingBehindGround => sys::MLN_PLUGIN_TERRAIN_STANDS_HIDING_BEHIND_GROUND,
            Self::Drapes => sys::MLN_PLUGIN_TERRAIN_DRAPES,
        }
    }
}

/// Tile transform parameters for `Frame::tile_projection`.
#[derive(Clone, Copy, Debug)]
pub struct TileTransform {
    pub translate: [f32; 2],
    pub translate_anchor: Alignment,
    pub near_clipped: bool,
    pub pixel_aligned: bool,
}

impl Default for TileTransform {
    fn default() -> Self {
        Self { translate: [0.0, 0.0], translate_anchor: Alignment::Map, near_clipped: false, pixel_aligned: false }
    }
}

impl TileTransform {
    #[must_use]
    pub const fn to_raw(self) -> sys::mln_plugin_tile_transform {
        sys::mln_plugin_tile_transform {
            size: size_of::<sys::mln_plugin_tile_transform>() as u32,
            translate: self.translate,
            translate_anchor: self.translate_anchor.to_raw(),
            near_clipped: self.near_clipped,
            pixel_aligned: self.pixel_aligned,
        }
    }
}

/// Snapshot of frame-level parameters (sizes in device pixels).
#[derive(Clone, Copy, Debug)]
pub struct FrameInfo {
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
}

impl From<sys::mln_plugin_frame_info> for FrameInfo {
    fn from(raw: sys::mln_plugin_frame_info) -> Self {
        Self {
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
            time_point_ns: raw.has_time_point.then_some(raw.time_point_ns),
        }
    }
}

/// Snapshot of camera view parameters (sizes in logical pixels, angles in radians).
#[derive(Clone, Copy, Debug)]
pub struct ViewInfo {
    pub width: u32,
    pub height: u32,
    pub zoom: f64,
    pub integer_zoom: u8,
    pub angle_rad: f64,
    pub pitch_rad: f64,
    pub camera_to_center_distance: f64,
    pub is_globe: bool,
    pub world_wraps: bool,
}

impl From<sys::mln_plugin_view_info> for ViewInfo {
    fn from(raw: sys::mln_plugin_view_info) -> Self {
        Self {
            width: raw.width,
            height: raw.height,
            zoom: raw.zoom,
            integer_zoom: raw.integer_zoom,
            angle_rad: raw.angle_rad,
            pitch_rad: raw.pitch_rad,
            camera_to_center_distance: raw.camera_to_center_distance,
            is_globe: raw.is_globe,
            world_wraps: raw.world_wraps,
        }
    }
}

/// Result of projecting a tile point through the active projection.
#[derive(Clone, Copy, Debug)]
pub struct ProjectedPoint {
    pub clip_x: f64,
    pub clip_y: f64,
    pub signed_distance_from_camera: f64,
    pub occluded: bool,
}

impl From<sys::mln_plugin_projected_point> for ProjectedPoint {
    fn from(raw: sys::mln_plugin_projected_point) -> Self {
        Self {
            clip_x: raw.clip_x,
            clip_y: raw.clip_y,
            signed_distance_from_camera: raw.signed_distance_from_camera,
            occluded: raw.occluded,
        }
    }
}

/// Color blend mode preset for a mesh.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ColorMode {
    AlphaBlended,
    Unblended,
    Additive,
    Disabled,
}

impl ColorMode {
    #[must_use]
    pub const fn to_raw(self) -> sys::mln_plugin_color_mode {
        let kind = match self {
            Self::AlphaBlended => sys::MLN_PLUGIN_COLOR_MODE_ALPHA_BLENDED,
            Self::Unblended => sys::MLN_PLUGIN_COLOR_MODE_UNBLENDED,
            Self::Additive => sys::MLN_PLUGIN_COLOR_MODE_ADDITIVE,
            Self::Disabled => sys::MLN_PLUGIN_COLOR_MODE_DISABLED,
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
}

/// Face culling configuration for a mesh.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CullFaceMode {
    pub enabled: bool,
    pub side: CullFaceSide,
    pub winding: CullFaceWinding,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CullFaceSide {
    #[default]
    Back,
    Front,
    FrontAndBack,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CullFaceWinding {
    #[default]
    Ccw,
    Cw,
}

impl CullFaceMode {
    pub const DISABLED: Self = Self { enabled: false, side: CullFaceSide::Back, winding: CullFaceWinding::Ccw };

    #[must_use]
    pub const fn to_raw(self) -> sys::mln_plugin_cull_face_mode {
        sys::mln_plugin_cull_face_mode {
            enabled: self.enabled,
            side: match self.side {
                CullFaceSide::Back => sys::MLN_PLUGIN_CULL_FACE_BACK,
                CullFaceSide::Front => sys::MLN_PLUGIN_CULL_FACE_FRONT,
                CullFaceSide::FrontAndBack => sys::MLN_PLUGIN_CULL_FACE_FRONT_AND_BACK,
            },
            winding: match self.winding {
                CullFaceWinding::Ccw => sys::MLN_PLUGIN_CULL_FACE_WINDING_CCW,
                CullFaceWinding::Cw => sys::MLN_PLUGIN_CULL_FACE_WINDING_CW,
            },
        }
    }
}

/// Primitive draw mode for a mesh.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DrawMode {
    Triangles,
    TriangleStrip,
    TriangleFan,
    Lines(f32),
    LineLoop(f32),
    LineStrip(f32),
    Points(f32),
}

impl DrawMode {
    #[must_use]
    pub const fn to_raw(self) -> (sys::mln_plugin_draw_mode_type, f32) {
        match self {
            Self::Triangles => (sys::MLN_PLUGIN_DRAW_MODE_TRIANGLES, 0.0),
            Self::TriangleStrip => (sys::MLN_PLUGIN_DRAW_MODE_TRIANGLE_STRIP, 0.0),
            Self::TriangleFan => (sys::MLN_PLUGIN_DRAW_MODE_TRIANGLE_FAN, 0.0),
            Self::Lines(w) => (sys::MLN_PLUGIN_DRAW_MODE_LINES, w),
            Self::LineLoop(w) => (sys::MLN_PLUGIN_DRAW_MODE_LINE_LOOP, w),
            Self::LineStrip(w) => (sys::MLN_PLUGIN_DRAW_MODE_LINE_STRIP, w),
            Self::Points(s) => (sys::MLN_PLUGIN_DRAW_MODE_POINTS, s),
        }
    }
}

/// Depth testing mode for a draw call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DepthMode {
    Layer { sub_layer: u8, write: bool },
    Off,
    Volume { write: bool },
}

impl Default for DepthMode {
    fn default() -> Self {
        Self::Layer { sub_layer: 0, write: false }
    }
}

/// Per-draw submission options.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DrawOptions {
    pub order: i64,
    pub opaque: bool,
    pub depth: DepthMode,
    pub clip: bool,
}

impl Default for DrawOptions {
    fn default() -> Self {
        Self { order: 0, opaque: false, depth: DepthMode::Layer { sub_layer: 0, write: false }, clip: false }
    }
}

impl DrawOptions {
    #[must_use]
    pub const fn to_raw(self) -> sys::mln_plugin_draw_options {
        let (depth_mode, sub_layer, depth_write) = match self.depth {
            DepthMode::Layer { sub_layer, write } => (sys::MLN_PLUGIN_DEPTH_MODE_LAYER, sub_layer, write),
            DepthMode::Off => (sys::MLN_PLUGIN_DEPTH_MODE_OFF, 0, false),
            DepthMode::Volume { write } => (sys::MLN_PLUGIN_DEPTH_MODE_VOLUME, 0, write),
        };
        sys::mln_plugin_draw_options {
            size: size_of::<sys::mln_plugin_draw_options>() as u32,
            order: self.order,
            opaque: self.opaque,
            depth_mode,
            sub_layer,
            depth_write,
            clip: self.clip,
        }
    }
}

/// Texture texel format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextureFormat {
    Rgba8Unorm,
    R8Unorm,
    A8Unorm,
    R16Float,
    R32Float,
    Rgba16Float,
    Rgba32Float,
}

impl TextureFormat {
    #[must_use]
    pub const fn to_raw(self) -> sys::mln_plugin_texture_format {
        match self {
            Self::Rgba8Unorm => sys::MLN_PLUGIN_TEXTURE_FORMAT_RGBA8_UNORM,
            Self::R8Unorm => sys::MLN_PLUGIN_TEXTURE_FORMAT_R8_UNORM,
            Self::A8Unorm => sys::MLN_PLUGIN_TEXTURE_FORMAT_A8_UNORM,
            Self::R16Float => sys::MLN_PLUGIN_TEXTURE_FORMAT_R16_FLOAT,
            Self::R32Float => sys::MLN_PLUGIN_TEXTURE_FORMAT_R32_FLOAT,
            Self::Rgba16Float => sys::MLN_PLUGIN_TEXTURE_FORMAT_RGBA16_FLOAT,
            Self::Rgba32Float => sys::MLN_PLUGIN_TEXTURE_FORMAT_RGBA32_FLOAT,
        }
    }
}

/// Render target color channel type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextureChannelType {
    UnsignedByte,
    HalfFloat,
    Float,
}

impl TextureChannelType {
    #[must_use]
    pub const fn to_raw(self) -> sys::mln_plugin_texture_channel_type {
        match self {
            Self::UnsignedByte => sys::MLN_PLUGIN_TEXTURE_CHANNEL_UNSIGNED_BYTE,
            Self::HalfFloat => sys::MLN_PLUGIN_TEXTURE_CHANNEL_HALF_FLOAT,
            Self::Float => sys::MLN_PLUGIN_TEXTURE_CHANNEL_FLOAT,
        }
    }
}

/// Texture sampler filter mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextureFilter {
    Nearest,
    #[default]
    Linear,
}

/// Texture sampler wrap mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextureWrap {
    #[default]
    Clamp,
    Repeat,
}

/// Texture sampler configuration.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SamplerState {
    pub filter: TextureFilter,
    pub wrap_u: TextureWrap,
    pub wrap_v: TextureWrap,
    pub max_anisotropy: u8,
    pub mipmapped: bool,
}

impl SamplerState {
    #[must_use]
    pub const fn to_raw(self) -> sys::mln_plugin_sampler_state {
        sys::mln_plugin_sampler_state {
            filter: match self.filter {
                TextureFilter::Nearest => sys::MLN_PLUGIN_TEXTURE_FILTER_NEAREST,
                TextureFilter::Linear => sys::MLN_PLUGIN_TEXTURE_FILTER_LINEAR,
            },
            wrap_u: match self.wrap_u {
                TextureWrap::Clamp => sys::MLN_PLUGIN_TEXTURE_WRAP_CLAMP,
                TextureWrap::Repeat => sys::MLN_PLUGIN_TEXTURE_WRAP_REPEAT,
            },
            wrap_v: match self.wrap_v {
                TextureWrap::Clamp => sys::MLN_PLUGIN_TEXTURE_WRAP_CLAMP,
                TextureWrap::Repeat => sys::MLN_PLUGIN_TEXTURE_WRAP_REPEAT,
            },
            max_anisotropy: self.max_anisotropy,
            mipmapped: self.mipmapped,
        }
    }
}

/// Whether a plugin source counts tile rows from the north (XYZ) or south (TMS).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TileScheme {
    #[default]
    Xyz,
    Tms,
}

impl TileScheme {
    #[must_use]
    pub const fn to_raw(self) -> sys::mln_plugin_tile_scheme {
        match self {
            Self::Xyz => sys::MLN_PLUGIN_TILE_SCHEME_XYZ,
            Self::Tms => sys::MLN_PLUGIN_TILE_SCHEME_TMS,
        }
    }
}

/// Cache timestamps for a delivered plugin source tile.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TileTimes {
    pub modified_unix_ms: Option<i64>,
    pub expires_unix_ms: Option<i64>,
}

impl TileTimes {
    #[must_use]
    pub const fn to_raw(self) -> sys::mln_plugin_tile_times {
        let mut fields = 0u32;
        let modified_unix_ms = match self.modified_unix_ms {
            Some(v) => {
                fields |= sys::MLN_PLUGIN_TILE_TIMES_MODIFIED;
                v
            }
            None => 0,
        };
        let expires_unix_ms = match self.expires_unix_ms {
            Some(v) => {
                fields |= sys::MLN_PLUGIN_TILE_TIMES_EXPIRES;
                v
            }
            None => 0,
        };
        sys::mln_plugin_tile_times { fields, modified_unix_ms, expires_unix_ms }
    }
}

/// Tile urgency reported to plugin sources.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TileNecessity {
    Required,
    Optional,
}

impl TileNecessity {
    #[must_use]
    pub const fn from_raw(raw: sys::mln_plugin_tile_necessity) -> Self {
        match raw {
            sys::MLN_PLUGIN_TILE_NECESSITY_OPTIONAL => Self::Optional,
            _ => Self::Required,
        }
    }
}

/// Elevation encoding for `RasterDem` plugin sources.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RasterEncoding {
    Mapbox,
    Terrarium,
}

impl RasterEncoding {
    #[must_use]
    pub const fn to_raw(self) -> sys::mln_style_raster_dem_encoding {
        match self {
            Self::Mapbox => sys::MLN_STYLE_RASTER_DEM_ENCODING_MAPBOX,
            Self::Terrarium => sys::MLN_STYLE_RASTER_DEM_ENCODING_TERRARIUM,
        }
    }
}

// Compile-time layout checks for zero-copy slice casts between `types` and `sys`.
const _: () = {
    assert!(size_of::<PointI16>() == size_of::<sys::mln_plugin_point_i16>());
    assert!(align_of::<PointI16>() == align_of::<sys::mln_plugin_point_i16>());
    assert!(size_of::<ScreenPoint>() == size_of::<sys::mln_screen_point>());
    assert!(align_of::<ScreenPoint>() == align_of::<sys::mln_screen_point>());
    assert!(size_of::<DrawRange>() == size_of::<sys::mln_plugin_draw_range>());
    assert!(align_of::<DrawRange>() == align_of::<sys::mln_plugin_draw_range>());
};
