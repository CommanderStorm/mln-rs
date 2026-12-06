//! Cold-path JSON descriptor schemas for plugin registration and shader
//! program creation (`HOST_OP_REGISTER_*`, `HOST_OP_PROGRAM_CREATE`).
//!
//! Fields carry sensible `#[serde(default)]` values so hand-written JSON in C
//! plugins and tests stays concise (for example,
//! `{"name":"test.lend-a","input":"frame"}`).

use serde::{Deserialize, Serialize};

/// Earth's mean radius in meters (IUGG), default for [`DistanceMetricJson`].
pub const MEAN_EARTH_RADIUS_M: f64 = 6_371_008.8;

const fn default_meters_per_unit() -> f64 {
    1.0
}

// ---------------------------------------------------------------------------
// Layer registration (`HOST_OP_REGISTER_LAYER`)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayerInputJson {
    #[default]
    Frame,
    ViewportTiles,
    GeometryTiles,
    RasterTiles,
    RasterDemTiles,
    SourceTiles,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TileOrderJson {
    #[default]
    ById,
    ByY,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerrainModeJson {
    #[default]
    Flat,
    Stands,
    StandsHidingBehindGround,
    Drapes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PropertyScopeJson {
    Paint,
    Layout,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceUseFlagJson {
    Draw,
    Layout,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PropertyDefaultJson {
    Float {
        #[serde(default)]
        value: f32,
    },
    Bool {
        #[serde(default)]
        value: bool,
    },
    Color {
        #[serde(default)]
        r: f32,
        #[serde(default)]
        g: f32,
        #[serde(default)]
        b: f32,
        #[serde(default = "default_alpha")]
        a: f32,
    },
    Vec2 {
        #[serde(default)]
        x: f32,
        #[serde(default)]
        y: f32,
    },
    LatLng {
        #[serde(default)]
        latitude: f64,
        #[serde(default)]
        longitude: f64,
    },
    RotationDegrees {
        #[serde(default)]
        value: f32,
    },
    String {
        #[serde(default)]
        value: String,
    },
    Enum {
        variants: Vec<String>,
        #[serde(default)]
        default_index: u32,
    },
    Resource {
        #[serde(default)]
        default_url: String,
        #[serde(default)]
        usage: Vec<ResourceUseFlagJson>,
        #[serde(default)]
        kind: u32,
    },
}

const fn default_alpha() -> f32 {
    1.0
}

impl PropertyDefaultJson {
    /// Whether paint properties with this default transition by default.
    #[must_use]
    pub const fn default_transitions(&self) -> bool {
        matches!(
            self,
            Self::Float { .. }
                | Self::Color { .. }
                | Self::Vec2 { .. }
                | Self::LatLng { .. }
                | Self::RotationDegrees { .. }
        )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PropertyDescJson {
    pub name: String,
    pub scope: PropertyScopeJson,
    #[serde(default)]
    pub data_driven: bool,
    #[serde(default)]
    pub paint_lays_out: bool,
    #[serde(default)]
    pub attribute_name: String,
    pub default: PropertyDefaultJson,
    /// When `None`, defaults to `default.default_transitions()` for paint
    /// properties and `false` for layout properties.
    #[serde(default)]
    pub transitions: Option<bool>,
}

impl PropertyDescJson {
    #[must_use]
    pub const fn effective_transitions(&self) -> bool {
        match self.transitions {
            Some(v) => v,
            None => matches!(self.scope, PropertyScopeJson::Paint) && self.default.default_transitions(),
        }
    }
}

/// Static descriptor for `HOST_OP_REGISTER_LAYER`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LayerDescJson {
    pub name: String,
    #[serde(default)]
    pub input: LayerInputJson,
    #[serde(default)]
    pub tile_order: TileOrderJson,
    #[serde(default)]
    pub terrain_mode: TerrainModeJson,
    #[serde(default)]
    pub is_volume: bool,
    #[serde(default)]
    pub properties: Vec<PropertyDescJson>,
    #[serde(default)]
    pub reports_content_elevation: bool,
    #[serde(default)]
    pub reads_style_images: bool,
    #[serde(default)]
    pub participates_in_placement: bool,
}

// ---------------------------------------------------------------------------
// Shader program creation (`HOST_OP_PROGRAM_CREATE`)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShaderStagesJson {
    Vertex,
    Fragment,
    Both,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectionModeJson {
    #[default]
    None,
    PerDraw,
    Own,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VariantsJson {
    #[default]
    All,
    Standing,
    PerVertex,
    Defined(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockMemberTypeJson {
    Float,
    Int,
    Uint,
    Vec2,
    Vec3,
    Vec4,
    Mat4,
    Vec4Array(u32),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockMemberJson {
    pub name: String,
    pub ty: BlockMemberTypeJson,
    pub offset: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockDescJson {
    pub name: String,
    pub byte_size: u32,
    #[serde(default)]
    pub members: Vec<BlockMemberJson>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BufferKindJson {
    Uniform,
    DrawUniform,
    Storage,
    VerticesUint,
    VerticesFloat,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BufferDescJson {
    pub name: String,
    pub kind: BufferKindJson,
    #[serde(default)]
    pub slot: u32,
    pub stages: ShaderStagesJson,
    #[serde(default)]
    pub variants: VariantsJson,
    #[serde(default)]
    pub block: Option<BlockDescJson>,
    #[serde(default)]
    pub storage_stride: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttributeFormatJson {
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttributeDescJson {
    pub name: String,
    pub format: AttributeFormatJson,
    #[serde(default)]
    pub variants: VariantsJson,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextureReadJson {
    #[default]
    Filtered,
    Unfiltered,
    Texels,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextureDescJson {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub read: TextureReadJson,
    #[serde(default = "default_fragment_stage")]
    pub stages: ShaderStagesJson,
    #[serde(default)]
    pub variants: VariantsJson,
}

const fn default_fragment_stage() -> ShaderStagesJson {
    ShaderStagesJson::Fragment
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GlslPrecisionJson {
    Low,
    Medium,
    High,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WgslSourceJson {
    pub vertex: String,
    pub fragment: String,
    #[serde(default)]
    pub prelude: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MslSourceJson {
    pub vertex_main_function: String,
    pub fragment_main_function: String,
    pub source: String,
    #[serde(default)]
    pub fast_math: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlslSourceJson {
    pub vertex: String,
    pub fragment: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlslEsMemberPrecisionJson {
    pub block_name: String,
    pub precision: GlslPrecisionJson,
    #[serde(default)]
    pub member_names: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlslEsAttributePrecisionJson {
    pub precision: GlslPrecisionJson,
    #[serde(default)]
    pub attribute_names: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlslEsSourceJson {
    pub vertex: String,
    pub fragment: String,
    #[serde(default)]
    pub member_precisions: Vec<GlslEsMemberPrecisionJson>,
    #[serde(default)]
    pub attribute_precisions: Vec<GlslEsAttributePrecisionJson>,
    #[serde(default)]
    pub highp_samplers: Vec<String>,
}

/// Complete multi-backend shader program descriptor for `HOST_OP_PROGRAM_CREATE`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgramDescJson {
    pub name: String,
    #[serde(default)]
    pub buffers: Vec<BufferDescJson>,
    #[serde(default)]
    pub paint_params: Option<ShaderStagesJson>,
    #[serde(default)]
    pub projection: ProjectionModeJson,
    #[serde(default)]
    pub attributes: Vec<AttributeDescJson>,
    #[serde(default)]
    pub instance_attributes: Vec<AttributeDescJson>,
    #[serde(default)]
    pub textures: Vec<TextureDescJson>,
    #[serde(default)]
    pub properties: Vec<String>,
    #[serde(default)]
    pub wgsl: Option<WgslSourceJson>,
    #[serde(default)]
    pub msl: Option<MslSourceJson>,
    #[serde(default)]
    pub glsl: Option<GlslSourceJson>,
    #[serde(default)]
    pub glsl_es: Option<GlslEsSourceJson>,
}

// ---------------------------------------------------------------------------
// Expression function registration (`HOST_OP_REGISTER_EXPRESSION`)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExprCapabilityJson {
    Camera,
    Host,
    Tile,
    Feature,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExprTypeJson {
    Null,
    Boolean,
    Number,
    String,
    Color,
    Object,
    Value,
    Array {
        item: Box<ExprTypeJson>,
        #[serde(default)]
        len: Option<u32>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExprParamsJson {
    Fixed(Vec<ExprTypeJson>),
    Varargs(ExprTypeJson),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExprOverloadDescJson {
    pub params: ExprParamsJson,
    pub result: ExprTypeJson,
    #[serde(default)]
    pub capabilities: Vec<ExprCapabilityJson>,
}

/// Descriptor for `HOST_OP_REGISTER_EXPRESSION`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExprFunctionDescJson {
    pub name: String,
    pub overloads: Vec<ExprOverloadDescJson>,
}

// ---------------------------------------------------------------------------
// Projection registration (`HOST_OP_REGISTER_PROJECTION`)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CrsPointJson {
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CrsBoundsJson {
    pub min: CrsPointJson,
    pub max: CrsPointJson,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TileMatrixSetJson {
    pub origin: CrsPointJson,
    pub extent_at_zoom0: f64,
}

impl TileMatrixSetJson {
    #[must_use]
    pub fn full_bounds(self) -> CrsBoundsJson {
        CrsBoundsJson {
            min: CrsPointJson { x: self.origin.x, y: self.origin.y - self.extent_at_zoom0 },
            max: CrsPointJson { x: self.origin.x + self.extent_at_zoom0, y: self.origin.y },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DistanceMetricJson {
    Spherical {
        #[serde(default = "default_earth_radius")]
        radius_m: f64,
    },
    Planar,
}

const fn default_earth_radius() -> f64 {
    MEAN_EARTH_RADIUS_M
}

impl Default for DistanceMetricJson {
    fn default() -> Self {
        Self::Spherical { radius_m: MEAN_EARTH_RADIUS_M }
    }
}

/// Descriptor for `HOST_OP_REGISTER_PROJECTION`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProjectionDescJson {
    pub name: String,
    pub tile_matrix_set: TileMatrixSetJson,
    /// When `None`, defaults to `tile_matrix_set.full_bounds()`.
    #[serde(default)]
    pub valid_bounds: Option<CrsBoundsJson>,
    pub latitude_range: [f64; 2],
    #[serde(default = "default_meters_per_unit")]
    pub meters_per_unit: f64,
    #[serde(default)]
    pub wraps: bool,
    #[serde(default)]
    pub distance_metric: DistanceMetricJson,
}

// ---------------------------------------------------------------------------
// Style extension member & router registration
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberPlaceJson {
    Root,
    Layer,
}

/// Descriptor for `HOST_OP_REGISTER_MEMBER`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberDescJson {
    pub name: String,
    pub place: MemberPlaceJson,
}

/// Descriptor for `HOST_OP_REGISTER_ROUTER`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouterDescJson {
    #[serde(default)]
    pub name: String,
}
