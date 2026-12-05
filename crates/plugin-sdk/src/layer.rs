//! Safe, host-agnostic traits, descriptors, contexts, and RAII GPU handles for
//! layer plugins.

use core::any::Any;
use core::marker::PhantomData;
use std::borrow::Cow;
use std::sync::Arc;

use crate::backend::{
    AfterGpuHandle, AfterGpuRefBackend, DrawGroupBackend, DrawsBackend, EvaluateCxBackend, EvaluatedLayerBackend,
    FrameBackend, FrameQueryCxMutBackend, FrameQueryCxReadBackend, GroundHeightsHandle, HitCxBackend, HostBackend,
    IndexBufferHandle, LoadedResourceHandle, MeshHandle, PaintAttributesHandle, PaintResourcesBackend,
    PrepareCxMutBackend, PrepareCxReadBackend, ResourceBuilderBackend, ResourceDecodeCxBackend, ResourcesBackend,
    TargetHandle, TextureHandle, TileBackend, TileBuildCxBackend, TileGeometryBackend, TileGeometryBuilderBackend,
    UpdateCxMutBackend, UpdateCxReadBackend, VertexBufferHandle, ViewBackend, WeakResourceHandle,
};
use crate::error::Result;
use crate::extension::CompiledExpr;
use crate::program::{AttributeFormat, Program, ProgramDesc};
use crate::types::{
    Alignment, CollisionItem, CollisionShape, Color, ColorMode, CullFaceMode, DrawMode, DrawOptions, DrawRange,
    FeatureId, FeatureType, FrameInfo, GpuEnd, LatLng, LayerInput, LendAt, LendFrame, LendStage, LightInfo, MapMode,
    PlacementItemState, PlacementParams, PointI16, ProjectedPoint, ProjectionUbo, ProjectionVariant, RenderPasses,
    SamplerState, ScreenPoint, SharedTargetInfo, StyleImageInfo, TerrainMode, TextureChannelType, TextureFormat,
    TileChanges, TileId, TileOrder, TileTransform, Vec2, ViewInfo,
};

// ---------------------------------------------------------------------------
// Host handle for one-time plugin initialization
// ---------------------------------------------------------------------------

/// Borrowed host handle passed to [`LayerPlugin::init`] when a plugin is
/// registered, allowing one-time creation of shared resources such as shader
/// [`Program`]s.
pub struct Host<'a> {
    backend: &'a dyn HostBackend,
}

impl<'a> Host<'a> {
    #[doc(hidden)]
    #[must_use]
    pub fn from_backend(backend: &'a dyn HostBackend) -> Self {
        Self { backend }
    }

    /// Registers a multi-backend shader program with the host.
    pub fn create_program(&self, desc: &ProgramDesc<'_>) -> Result<Program> {
        self.backend.create_program(desc)
    }

    /// Creates a reusable ground-height sampler cache.
    pub fn create_ground_heights(&self) -> Result<GroundHeights> {
        self.backend.create_ground_heights()
    }
}

// ---------------------------------------------------------------------------
// Schema descriptors
// ---------------------------------------------------------------------------

/// Whether a custom property belongs to paint or layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PropertyScope {
    Paint,
    Layout,
}

/// Bitflags declaring which stages of a layer read the file a resource property
/// names.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ResourceUse(u32);

impl ResourceUse {
    pub const NONE: Self = Self(0);
    /// Drawing reads the file. A tile lays out without waiting for it:
    /// [`TileBuildCx::eval_draw_resource`] adds it to the tile, and
    /// [`Tile::resource`] / [`TileCx::resource`] reads it once it has loaded.
    pub const DRAW: Self = Self(1 << 0);
    /// The tile's layout reads the file, so the tile waits for it before
    /// running [`LayerPlugin::build_tile_geometry`].
    /// [`TileBuildCx::eval_layout_resource`] reads its compact layout bytes.
    pub const LAYOUT: Self = Self(1 << 1);
    pub const ALL: Self = Self(Self::DRAW.0 | Self::LAYOUT.0);

    #[must_use]
    pub const fn from_bits(bits: u32) -> Option<Self> {
        if bits & !Self::ALL.0 == 0 { Some(Self(bits)) } else { None }
    }

    #[must_use]
    pub const fn bits(self) -> u32 {
        self.0
    }

    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[must_use]
    pub const fn draws(self) -> bool {
        self.contains(Self::DRAW)
    }

    #[must_use]
    pub const fn lays_out(self) -> bool {
        self.contains(Self::LAYOUT)
    }
}

impl core::ops::BitOr for ResourceUse {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        self.union(rhs)
    }
}

impl core::ops::BitOrAssign for ResourceUse {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

/// Typed default value for a custom style property.
#[derive(Clone, Copy, Debug)]
pub enum PropertyDefault<'a> {
    Float(f32),
    Bool(bool),
    Color(Color),
    Vec2(Vec2),
    LatLng(LatLng),
    RotationDegrees(f32),
    String(&'a str),
    Enum {
        variants: &'a [&'a str],
        default_index: u32,
    },
    /// The URL of a file the layer loads, which [`LayerPlugin::decode_resource`]
    /// decodes on a worker. An empty URL names no file.
    Resource {
        default_url: &'a str,
        usage: ResourceUse,
        kind: u32,
    },
}

impl PropertyDefault<'_> {
    /// Whether paint properties with this value type transition by default.
    #[must_use]
    pub const fn default_transitions(&self) -> bool {
        matches!(self, Self::Float(_) | Self::Color(_) | Self::Vec2(_) | Self::LatLng(_) | Self::RotationDegrees(_))
    }
}

/// Descriptor for one custom paint or layout property.
#[derive(Clone, Copy, Debug)]
pub struct PropertyDesc<'a> {
    pub name: &'a str,
    pub scope: PropertyScope,
    pub data_driven: bool,
    pub paint_lays_out: bool,
    pub attribute_name: &'a str,
    pub default: PropertyDefault<'a>,
    /// Whether this paint property interpolates across style transitions.
    pub transitions: bool,
}

impl<'a> PropertyDesc<'a> {
    /// Constant (non-data-driven) paint property.
    #[must_use]
    pub const fn paint(name: &'a str, default: PropertyDefault<'a>) -> Self {
        let transitions = default.default_transitions();
        Self {
            name,
            scope: PropertyScope::Paint,
            data_driven: false,
            paint_lays_out: false,
            attribute_name: "",
            default,
            transitions,
        }
    }

    /// Data-driven paint property backed by a vertex attribute.
    #[must_use]
    pub const fn paint_data_driven(name: &'a str, attribute_name: &'a str, default: PropertyDefault<'a>) -> Self {
        let transitions = default.default_transitions();
        Self {
            name,
            scope: PropertyScope::Paint,
            data_driven: true,
            paint_lays_out: false,
            attribute_name,
            default,
            transitions,
        }
    }

    /// Resource property: a data-driven layout property whose value is the
    /// URL of a file the layer loads, for a [`LayerInput::GeometryTiles`]
    /// layer, with resource format `kind` = 0.
    #[must_use]
    pub const fn resource(name: &'a str, default_url: &'a str, usage: ResourceUse) -> Self {
        Self::resource_kind(name, default_url, usage, 0)
    }

    /// Resource property with an explicit plugin-defined format `kind` tag
    /// passed to [`LayerPlugin::decode_resource`].
    #[must_use]
    pub const fn resource_kind(name: &'a str, default_url: &'a str, usage: ResourceUse, kind: u32) -> Self {
        Self {
            name,
            scope: PropertyScope::Layout,
            data_driven: true,
            paint_lays_out: false,
            attribute_name: "",
            default: PropertyDefault::Resource { default_url, usage, kind },
            transitions: false,
        }
    }

    /// Paint resource property: a non-data-driven paint property whose value is
    /// the URL of one file the layer draws with, for a layer of any
    /// [`LayerInput`], with resource format `kind` = 0.
    #[must_use]
    pub const fn paint_resource(name: &'a str, default_url: &'a str) -> Self {
        Self::paint_resource_kind(name, default_url, 0)
    }

    /// Paint resource property with an explicit plugin-defined format `kind`
    /// tag passed to [`LayerPlugin::decode_resource`].
    #[must_use]
    pub const fn paint_resource_kind(name: &'a str, default_url: &'a str, kind: u32) -> Self {
        Self {
            name,
            scope: PropertyScope::Paint,
            data_driven: false,
            paint_lays_out: false,
            attribute_name: "",
            default: PropertyDefault::Resource { default_url, usage: ResourceUse::DRAW, kind },
            transitions: false,
        }
    }

    /// Constant (non-data-driven) layout property.
    #[must_use]
    pub const fn layout(name: &'a str, default: PropertyDefault<'a>) -> Self {
        Self {
            name,
            scope: PropertyScope::Layout,
            data_driven: false,
            paint_lays_out: false,
            attribute_name: "",
            default,
            transitions: false,
        }
    }

    /// Feature-dependent (data-driven) layout property.
    #[must_use]
    pub const fn layout_data_driven(name: &'a str, default: PropertyDefault<'a>) -> Self {
        Self {
            name,
            scope: PropertyScope::Layout,
            data_driven: true,
            paint_lays_out: false,
            attribute_name: "",
            default,
            transitions: false,
        }
    }

    /// Overrides whether this paint property interpolates across style transitions.
    #[must_use]
    pub const fn with_transitions(mut self, transitions: bool) -> Self {
        self.transitions = transitions;
        self
    }
}

/// Static descriptor for a custom layer type returned by [`LayerPlugin::desc`].
#[derive(Clone, Debug)]
pub struct LayerDesc<'a> {
    pub name: &'a str,
    pub input: LayerInput,
    pub tile_order: TileOrder,
    pub terrain_mode: TerrainMode,
    pub is_volume: bool,
    pub properties: &'a [PropertyDesc<'a>],
    /// Whether tile buckets built for this layer report content elevation via
    /// [`TileGeometryBuilder::set_max_elevation`] for high-pitch tile cover.
    pub reports_content_elevation: bool,
    /// Whether this layer reads style images during `prepare` and declares
    /// per-tile image dependencies via [`TileBuildCx::depend_on_image`].
    pub reads_style_images: bool,
    /// Whether this layer participates in engine collision placement via
    /// [`TileGeometryBuilder::add_collision_item`] and [`Evaluation::placement`].
    pub participates_in_placement: bool,
}

impl<'a> LayerDesc<'a> {
    /// Creates a descriptor for `name` and `input` with default options.
    #[must_use]
    pub const fn new(name: &'a str, input: LayerInput) -> Self {
        Self {
            name,
            input,
            tile_order: TileOrder::ById,
            terrain_mode: TerrainMode::Flat,
            is_volume: false,
            properties: &[],
            reports_content_elevation: false,
            reads_style_images: false,
            participates_in_placement: false,
        }
    }
}

impl Default for LayerDesc<'_> {
    fn default() -> Self {
        Self::new("", LayerInput::Frame)
    }
}

/// Output of [`LayerInstance::evaluate`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Evaluation {
    pub passes: RenderPasses,
    pub solid_color: Option<Color>,
    pub drapes_by_bearing: bool,
    pub drapes_by_zoom: bool,
    pub needs_repaint: bool,
    pub repaint_after_ns: Option<u64>,
    /// Whether the layer reads the shapes the frame's placement tested
    /// ([`Frame::collision_shapes`]). Placement records them only while a
    /// layer the frame draws reads them.
    pub reads_collision_shapes: bool,
    /// Whether the layer's composite blend mode reads the backdrop behind it
    /// (prevents routing into a shared target).
    pub reads_backdrop: bool,
    /// Whether the layer uses a non-normal composite blend mode (affects
    /// terrain drape stacking).
    pub blends: bool,
    /// Per-frame placement parameters when [`LayerDesc::participates_in_placement`]
    /// is `true` (`None` skips placement for this frame).
    pub placement: Option<PlacementParams>,
}

impl Evaluation {
    #[must_use]
    pub const fn passes(passes: RenderPasses) -> Self {
        Self {
            passes,
            solid_color: None,
            drapes_by_bearing: false,
            drapes_by_zoom: false,
            needs_repaint: false,
            repaint_after_ns: None,
            reads_collision_shapes: false,
            reads_backdrop: false,
            blends: false,
            placement: None,
        }
    }
}

/// Outcome of a tile-feature hit test ([`LayerInstance::hit`]).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Hit {
    #[default]
    Miss,
    InPlace,
    AtDistance(f64),
}

// ---------------------------------------------------------------------------
// Layer blend & compositing
// ---------------------------------------------------------------------------

/// Compositing blend mode for a draw group.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LayerBlend {
    #[default]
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

/// Compositing configuration for a [`DrawGroup`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Composite {
    pub opacity: f32,
    pub blend: LayerBlend,
    pub frame_depth: bool,
}

// ---------------------------------------------------------------------------
// RAII GPU handles
// ---------------------------------------------------------------------------

/// Owned GPU vertex buffer handle.
#[derive(Debug)]
pub struct VertexBuffer {
    inner: Box<dyn VertexBufferHandle>,
}

impl VertexBuffer {
    #[doc(hidden)]
    #[must_use]
    pub fn from_handle(inner: Box<dyn VertexBufferHandle>) -> Self {
        Self { inner }
    }

    #[doc(hidden)]
    #[must_use]
    pub fn handle(&self) -> &dyn VertexBufferHandle {
        &*self.inner
    }
}

/// Owned GPU index buffer handle.
#[derive(Debug)]
pub struct IndexBuffer {
    inner: Box<dyn IndexBufferHandle>,
}

impl IndexBuffer {
    #[doc(hidden)]
    #[must_use]
    pub fn from_handle(inner: Box<dyn IndexBufferHandle>) -> Self {
        Self { inner }
    }

    #[doc(hidden)]
    #[must_use]
    pub fn handle(&self) -> &dyn IndexBufferHandle {
        &*self.inner
    }
}

/// Owned GPU texture handle.
#[derive(Debug)]
pub struct Texture {
    inner: Box<dyn TextureHandle>,
}

impl Texture {
    #[doc(hidden)]
    #[must_use]
    pub fn from_handle(inner: Box<dyn TextureHandle>) -> Self {
        Self { inner }
    }

    #[doc(hidden)]
    #[must_use]
    pub fn handle(&self) -> &dyn TextureHandle {
        &*self.inner
    }

    /// Stable, non-zero identifier for comparing texture handles.
    #[must_use]
    pub fn id(&self) -> u64 {
        self.inner.id()
    }
}

impl Clone for Texture {
    fn clone(&self) -> Self {
        Self { inner: self.inner.clone_handle() }
    }
}

impl PartialEq for Texture {
    fn eq(&self, other: &Self) -> bool {
        self.id() == other.id()
    }
}

impl Eq for Texture {}

/// Owned offscreen render target handle.
#[derive(Debug)]
pub struct Target {
    inner: Box<dyn TargetHandle>,
}

impl Target {
    #[doc(hidden)]
    #[must_use]
    pub fn from_handle(inner: Box<dyn TargetHandle>) -> Self {
        Self { inner }
    }

    #[doc(hidden)]
    #[must_use]
    pub fn handle(&self) -> &dyn TargetHandle {
        &*self.inner
    }

    /// Returns a handle to the color texture backed by this render target.
    #[must_use]
    pub fn texture(&self) -> Option<Texture> {
        self.inner.texture()
    }

    /// Resizes this render target in place without changing its texture identity.
    ///
    /// When the size changes, any previously rendered contents are discarded.
    pub fn set_size(&self, res: &mut Resources<'_>, width: u32, height: u32) -> Result<()> {
        res.backend.target_set_size(self, width, height)
    }

    /// Returns whether this target still holds contents rendered in a prior frame.
    #[must_use]
    pub fn holds(&self, res: &Resources<'_>) -> bool {
        res.backend.target_holds(self)
    }
}

/// Owned paint-attribute binder snapshot for a tile/layer.
#[derive(Debug)]
pub struct PaintAttributes {
    inner: Box<dyn PaintAttributesHandle>,
}

impl PaintAttributes {
    #[doc(hidden)]
    #[must_use]
    pub fn from_handle(inner: Box<dyn PaintAttributesHandle>) -> Self {
        Self { inner }
    }

    #[doc(hidden)]
    #[must_use]
    pub fn handle(&self) -> &dyn PaintAttributesHandle {
        &*self.inner
    }
}

/// Owned GPU mesh handle.
#[derive(Debug)]
pub struct Mesh {
    inner: Box<dyn MeshHandle>,
}

impl Mesh {
    #[doc(hidden)]
    #[must_use]
    pub fn from_handle(inner: Box<dyn MeshHandle>) -> Self {
        Self { inner }
    }

    #[doc(hidden)]
    #[must_use]
    pub fn handle(&self) -> &dyn MeshHandle {
        &*self.inner
    }

    /// Monotonic sequence number suitable for [`DrawOptions::order`].
    #[must_use]
    pub fn seq(&self) -> i64 {
        self.inner.seq()
    }

    /// Binds or clears a texture at `slot` on this mesh.
    pub fn set_texture(&self, res: &mut Resources<'_>, slot: u32, texture: Option<&Texture>) -> Result<()> {
        res.backend.mesh_set_texture(self, slot, texture)
    }

    /// Overrides the sampler state at `slot` on this mesh.
    pub fn set_sampler(&self, res: &mut Resources<'_>, slot: u32, sampler: SamplerState) -> Result<()> {
        res.backend.mesh_set_sampler(self, slot, sampler)
    }

    /// Updates paint attributes on this mesh after paint property changes.
    pub fn set_paint(&self, res: &mut Resources<'_>, paint: &PaintAttributes) -> Result<()> {
        res.backend.mesh_set_paint(self, paint)
    }

    /// Rebinds a vertex stream on this mesh.
    pub fn bind_vertices(&self, res: &mut Resources<'_>, binding: &VertexBinding<'_>) -> Result<()> {
        res.backend.mesh_bind_vertices(self, binding)
    }
}

/// Owned ground-height sampler cache for standing geometry layers.
#[derive(Debug)]
pub struct GroundHeights {
    inner: Box<dyn GroundHeightsHandle>,
}

impl GroundHeights {
    #[doc(hidden)]
    #[must_use]
    pub fn from_handle(inner: Box<dyn GroundHeightsHandle>) -> Self {
        Self { inner }
    }

    #[doc(hidden)]
    #[must_use]
    pub fn handle_mut(&mut self) -> &mut dyn GroundHeightsHandle {
        &mut *self.inner
    }

    /// Samples terrain heights at `centers` in `tile_id` and binds them to
    /// `attribute_name` on `mesh` when terrain data changes.
    pub fn apply(
        &mut self,
        mesh: &Mesh,
        res: &mut Resources<'_>,
        frame: Frame<'_>,
        tile_id: TileId,
        attribute_name: &str,
        centers: &[PointI16],
    ) -> Result<()> {
        res.backend.apply_ground_heights(self, mesh, frame, tile_id, attribute_name, centers)
    }
}

// ---------------------------------------------------------------------------
// Mesh descriptors
// ---------------------------------------------------------------------------

/// Attribute entry inside a [`VertexBinding`].
#[derive(Clone, Copy, Debug)]
pub struct VertexAttribute<'a> {
    pub name: &'a str,
    pub format: AttributeFormat,
    pub offset: u32,
}

impl<'a> VertexAttribute<'a> {
    #[must_use]
    pub const fn new(name: &'a str, format: AttributeFormat, offset: u32) -> Self {
        Self { name, format, offset }
    }
}

/// Vertex buffer stream binding passed to [`MeshDesc`] or [`Mesh::bind_vertices`].
#[derive(Clone, Copy, Debug)]
pub struct VertexBinding<'a> {
    pub buffer: &'a VertexBuffer,
    pub stride: u32,
    pub first_vertex: u32,
    pub attributes: &'a [VertexAttribute<'a>],
}

/// Descriptor passed to [`Resources::create_mesh`].
pub struct MeshDesc<'a> {
    pub program: &'a Program,
    pub projection_variant: ProjectionVariant,
    pub extra_defines: &'a [&'a str],
    pub paint_attributes: Option<&'a PaintAttributes>,
    pub color_mode: ColorMode,
    pub cull_face_mode: CullFaceMode,
    pub draw_mode: DrawMode,
    pub vertex_bindings: &'a [VertexBinding<'a>],
    pub vertex_count: usize,
    pub instance_bindings: &'a [VertexBinding<'a>],
    pub indexes: &'a IndexBuffer,
    pub ranges: &'a [DrawRange],
    pub textures: &'a [Option<&'a Texture>],
}

// ---------------------------------------------------------------------------
// Borrowed host contexts
// ---------------------------------------------------------------------------

/// Borrowed view of an evaluated custom style layer.
#[derive(Clone, Copy)]
pub struct EvaluatedLayer<'a> {
    backend: &'a dyn EvaluatedLayerBackend,
}

impl<'a> EvaluatedLayer<'a> {
    #[doc(hidden)]
    #[must_use]
    pub fn from_backend(backend: &'a dyn EvaluatedLayerBackend) -> Self {
        Self { backend }
    }

    #[doc(hidden)]
    #[must_use]
    pub fn backend(&self) -> &'a dyn EvaluatedLayerBackend {
        self.backend
    }

    /// Layer ID from the style.
    #[must_use]
    pub fn id(&self) -> &'a str {
        self.backend.id()
    }

    /// Returns true if paint property `slot` has a constant (non-data-driven) value.
    #[must_use]
    pub fn paint_is_constant(&self, slot: u32) -> bool {
        self.backend.paint_is_constant(slot)
    }

    /// Reads a constant float paint property.
    pub fn paint_f32(&self, slot: u32) -> Result<f32> {
        self.backend.paint_f32(slot)
    }

    /// Reads a float paint property if constant, or returns `fallback` when data-driven.
    pub fn paint_f32_constant_or(&self, slot: u32, fallback: f32) -> Result<f32> {
        self.backend.paint_f32_constant_or(slot, fallback)
    }

    /// Reads a constant bool paint property.
    pub fn paint_bool(&self, slot: u32) -> Result<bool> {
        self.backend.paint_bool(slot)
    }

    /// Reads a constant color paint property.
    pub fn paint_color(&self, slot: u32) -> Result<Color> {
        self.backend.paint_color(slot)
    }

    /// Reads a color paint property if constant, or returns `fallback` when data-driven.
    pub fn paint_color_constant_or(&self, slot: u32, fallback: Color) -> Result<Color> {
        self.backend.paint_color_constant_or(slot, fallback)
    }

    /// Reads a constant 2-vector paint property.
    pub fn paint_vec2(&self, slot: u32) -> Result<Vec2> {
        self.backend.paint_vec2(slot)
    }

    /// Reads a constant geographic position paint property.
    pub fn paint_lat_lng(&self, slot: u32) -> Result<LatLng> {
        self.backend.paint_lat_lng(slot)
    }

    /// Reads a constant rotation paint property in degrees.
    pub fn paint_rotation_degrees(&self, slot: u32) -> Result<f32> {
        self.backend.paint_rotation_degrees(slot)
    }

    /// Reads a constant string (or enum label) paint property.
    pub fn paint_str(&self, slot: u32) -> Result<&'a str> {
        self.backend.paint_str(slot)
    }

    /// Reads a constant enum paint property as its 0-based variant index.
    pub fn paint_enum(&self, slot: u32) -> Result<u32> {
        self.backend.paint_enum(slot)
    }

    /// Reads the parsed value of layer extension member `name`, if set and of type `T`.
    #[must_use]
    pub fn member<T: 'static>(&self, name: &str) -> Option<&'a T> {
        self.backend.member_any(name)?.downcast_ref()
    }
}

/// Borrowed context for [`LayerInstance::evaluate`].
#[derive(Clone, Copy)]
pub struct EvaluateCx<'a> {
    backend: &'a dyn EvaluateCxBackend,
}

impl<'a> EvaluateCx<'a> {
    #[doc(hidden)]
    #[must_use]
    pub fn from_backend(backend: &'a dyn EvaluateCxBackend) -> Self {
        Self { backend }
    }

    #[must_use]
    pub fn evaluated(&self) -> EvaluatedLayer<'a> {
        self.backend.evaluated()
    }

    /// Current frame clock offset in signed nanoseconds relative to the host's
    /// process epoch, if a frame clock is active.
    #[must_use]
    pub fn time_point_ns(&self) -> Option<i64> {
        self.backend.time_point_ns()
    }

    /// Evaluates a compiled `f32` expression against the current evaluation
    /// context (zoom, camera, global state), returning `fallback` when undefined.
    #[must_use]
    pub fn eval_expr_f32(&self, expr: &CompiledExpr<f32>, fallback: f32) -> f32 {
        if let Some(&value) = expr.constant_value() {
            return value;
        }
        self.backend.eval_expr_f32(expr, fallback)
    }

    /// Evaluates a compiled [`Color`] expression against the current evaluation
    /// context (zoom, camera, global state), returning `fallback` when undefined.
    #[must_use]
    pub fn eval_expr_color(&self, expr: &CompiledExpr<Color>, fallback: Color) -> Color {
        if let Some(&value) = expr.constant_value() {
            return value;
        }
        self.backend.eval_expr_color(expr, fallback)
    }

    /// Evaluates a compiled [`Vec2`] expression against the current evaluation
    /// context (zoom, camera, global state), returning `fallback` when undefined.
    #[must_use]
    pub fn eval_expr_vec2(&self, expr: &CompiledExpr<Vec2>, fallback: Vec2) -> Vec2 {
        if let Some(&value) = expr.constant_value() {
            return value;
        }
        self.backend.eval_expr_vec2(expr, fallback)
    }
}

/// Borrowed context for [`LayerInstance::update`].
pub struct UpdateCx<'a> {
    ro: &'a dyn UpdateCxReadBackend,
    rw: &'a mut dyn UpdateCxMutBackend,
}

impl<'a> UpdateCx<'a> {
    #[doc(hidden)]
    #[must_use]
    pub fn from_backends(ro: &'a dyn UpdateCxReadBackend, rw: &'a mut dyn UpdateCxMutBackend) -> Self {
        Self { ro, rw }
    }

    #[must_use]
    pub fn evaluated(&self) -> EvaluatedLayer<'a> {
        self.ro.evaluated()
    }

    #[must_use]
    pub fn source_max_zoom(&self) -> Option<u8> {
        self.ro.source_max_zoom()
    }

    #[must_use]
    pub fn tile_count(&self) -> usize {
        self.ro.tile_count()
    }

    #[must_use]
    pub fn tile(&self, index: usize) -> Option<Tile<'a>> {
        self.ro.tile(index)
    }

    pub fn pick_tiles(&mut self, tiles: &[TileId]) -> Result<()> {
        self.rw.pick_tiles(tiles)
    }
}

/// Alpha representation for host-decoded images in [`ResourceBuilder::add_encoded_image`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ImageAlpha {
    /// RGB channels premultiplied by alpha (standard for alpha-blended color textures).
    Premultiplied,
    /// Unpremultiplied straight RGBA8 (for non-color data maps such as normals or PBR channels).
    Straight,
}

/// Borrowed RGBA8 image decoded by the host's image decoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecodedImage<'a> {
    pub width: u32,
    pub height: u32,
    pub alpha: ImageAlpha,
    pub pixels: &'a [u8],
}

/// Names one load of a resource's file. Every tile that draws with the file
/// sees the same id, so it keys what a layer makes of the file once, such as
/// its meshes; a file loaded again after a failure gets a new one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ResourceId(pub u64);

/// Compact layout data produced by [`LayerPlugin::decode_resource`] via
/// [`ResourceBuilder::set_layout`], borrowed on tile workers during
/// [`LayerPlugin::build_tile_geometry`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayoutResource<'a> {
    pub id: ResourceId,
    pub bytes: &'a [u8],
}

/// A loaded, worker-decoded resource ([`LayerPlugin::decode_resource`]).
#[derive(Debug)]
pub struct LoadedResource {
    inner: Box<dyn LoadedResourceHandle>,
}

impl LoadedResource {
    #[doc(hidden)]
    #[must_use]
    pub fn from_handle(inner: Box<dyn LoadedResourceHandle>) -> Self {
        Self { inner }
    }

    #[must_use]
    pub fn id(&self) -> ResourceId {
        self.inner.id()
    }

    /// Number of binary draw buffers written by [`ResourceBuilder::add_buffer`].
    #[must_use]
    pub fn buffer_count(&self) -> usize {
        self.inner.buffer_count()
    }

    /// Binary draw buffer at `index`.
    #[must_use]
    pub fn buffer(&self, index: usize) -> Option<&[u8]> {
        self.inner.buffer(index)
    }

    /// Number of host-decoded images queued by [`ResourceBuilder::add_encoded_image`].
    #[must_use]
    pub fn image_count(&self) -> usize {
        self.inner.image_count()
    }

    /// Host-decoded RGBA8 image at `index`.
    #[must_use]
    pub fn image(&self, index: usize) -> Option<DecodedImage<'_>> {
        self.inner.image(index)
    }

    /// A handle that doesn't keep the resource alive, which tells a layer when
    /// no tile or layer holds the file anymore, so that it can drop what it
    /// cached for it (such as GPU meshes or textures).
    #[must_use]
    pub fn downgrade(&self) -> WeakResource {
        self.inner.downgrade()
    }
}

/// A handle to a resource that doesn't keep it alive
/// ([`LoadedResource::downgrade`]).
#[derive(Clone, Debug)]
pub struct WeakResource {
    id: ResourceId,
    inner: Arc<dyn WeakResourceHandle>,
}

impl WeakResource {
    #[doc(hidden)]
    #[must_use]
    pub fn from_handle(id: ResourceId, inner: Arc<dyn WeakResourceHandle>) -> Self {
        Self { id, inner }
    }

    #[must_use]
    pub fn id(&self) -> ResourceId {
        self.id
    }

    /// Whether any tile or layer still holds the resource.
    #[must_use]
    pub fn is_alive(&self) -> bool {
        self.inner.is_alive()
    }
}

/// Worker context passed to [`LayerPlugin::decode_resource`].
pub struct ResourceDecodeCx<'a> {
    backend: &'a dyn ResourceDecodeCxBackend,
}

impl<'a> ResourceDecodeCx<'a> {
    #[doc(hidden)]
    #[must_use]
    pub fn from_backend(backend: &'a dyn ResourceDecodeCxBackend) -> Self {
        Self { backend }
    }

    /// Plugin-defined format `kind` tag declared on the resource property.
    #[must_use]
    pub fn kind(&self) -> u32 {
        self.backend.kind()
    }

    /// URL of the resource file being decoded.
    #[must_use]
    pub fn url(&self) -> &str {
        self.backend.url()
    }

    /// Raw bytes of the resource file.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        self.backend.bytes()
    }
}

/// Output builder passed to [`LayerPlugin::decode_resource`].
pub struct ResourceBuilder<'a> {
    backend: &'a mut dyn ResourceBuilderBackend,
}

impl<'a> ResourceBuilder<'a> {
    #[doc(hidden)]
    #[must_use]
    pub fn from_backend(backend: &'a mut dyn ResourceBuilderBackend) -> Self {
        Self { backend }
    }

    /// Writes small layout-only bytes delivered to tile layout workers.
    pub fn set_layout(&mut self, bytes: &[u8]) -> Result<()> {
        self.backend.set_layout(bytes)
    }

    /// Appends a transferable binary draw buffer and returns its 0-based index.
    pub fn add_buffer(&mut self, bytes: &[u8]) -> Result<usize> {
        self.backend.add_buffer(bytes)
    }

    /// Queues an encoded PNG, JPEG, or WebP image for host decoding (using
    /// `createImageBitmap` on Web Workers in the browser) and returns its
    /// 0-based image index in [`LoadedResource::image`].
    pub fn add_encoded_image(&mut self, bytes: &[u8], alpha: ImageAlpha) -> Result<usize> {
        self.backend.add_encoded_image(bytes, alpha)
    }
}

/// Borrowed context for [`LayerInstance::create_tile_resources`].
pub struct TileCx<'a> {
    evaluated: EvaluatedLayer<'a>,
    projection_variant: ProjectionVariant,
    frame: Frame<'a>,
    tile: Tile<'a>,
    resources: &'a mut dyn ResourcesBackend,
    paint_resources: &'a dyn PaintResourcesBackend,
}

impl<'a> TileCx<'a> {
    #[doc(hidden)]
    #[must_use]
    pub fn new(
        evaluated: EvaluatedLayer<'a>,
        projection_variant: ProjectionVariant,
        frame: Frame<'a>,
        tile: Tile<'a>,
        resources: &'a mut dyn ResourcesBackend,
        paint_resources: &'a dyn PaintResourcesBackend,
    ) -> Self {
        Self { evaluated, projection_variant, frame, tile, resources, paint_resources }
    }

    /// The draw resource at `index` among those the tile's layout added
    /// ([`TileBuildCx::eval_draw_resource`]), once its file has loaded and
    /// decoded. `None` while it loads, after it failed, or for an index the
    /// layout didn't add. When the file arrives, the engine asks for the
    /// tile's resources again, handing back the previous ones.
    #[must_use]
    pub fn resource(&self, index: u32) -> Option<LoadedResource> {
        self.tile.resource(index)
    }

    /// The resource named by the paint resource property at `paint_slot`, once
    /// its file has loaded and decoded. `None` while it loads, after it failed,
    /// or when the property's URL is empty.
    #[must_use]
    pub fn paint_resource(&self, paint_slot: u32) -> Option<LoadedResource> {
        self.paint_resources.paint_resource(paint_slot)
    }

    #[must_use]
    pub fn evaluated(&self) -> EvaluatedLayer<'a> {
        self.evaluated
    }

    #[must_use]
    pub fn projection_variant(&self) -> ProjectionVariant {
        self.projection_variant
    }

    #[must_use]
    pub fn frame(&self) -> Frame<'a> {
        self.frame
    }

    #[must_use]
    pub fn tile(&self) -> Tile<'a> {
        self.tile
    }

    #[must_use]
    pub fn resources(&mut self) -> Resources<'_> {
        Resources::from_backend(self.resources)
    }
}

/// Borrowed context for [`LayerInstance::prepare`].
pub struct PrepareCx<'a, T: 'static> {
    evaluated: EvaluatedLayer<'a>,
    frame: Frame<'a>,
    projection_variant: ProjectionVariant,
    ro: &'a dyn PrepareCxReadBackend,
    rw: &'a mut dyn PrepareCxMutBackend,
    _marker: PhantomData<*mut T>,
}

impl<'a, T: 'static> PrepareCx<'a, T> {
    #[doc(hidden)]
    #[must_use]
    pub fn new(
        evaluated: EvaluatedLayer<'a>,
        frame: Frame<'a>,
        projection_variant: ProjectionVariant,
        ro: &'a dyn PrepareCxReadBackend,
        rw: &'a mut dyn PrepareCxMutBackend,
    ) -> Self {
        Self { evaluated, frame, projection_variant, ro, rw, _marker: PhantomData }
    }

    #[must_use]
    pub fn evaluated(&self) -> EvaluatedLayer<'a> {
        self.evaluated
    }

    #[must_use]
    pub fn frame(&self) -> Frame<'a> {
        self.frame
    }

    #[must_use]
    pub fn projection_variant(&self) -> ProjectionVariant {
        self.projection_variant
    }

    /// The resource named by the paint resource property at `paint_slot`, once
    /// its file has loaded and decoded. `None` while it loads, after it failed,
    /// or when the property's URL is empty.
    #[must_use]
    pub fn paint_resource(&self, paint_slot: u32) -> Option<LoadedResource> {
        self.ro.paint_resource(paint_slot)
    }

    #[must_use]
    pub fn tile_count(&self) -> usize {
        self.ro.tile_count()
    }

    #[must_use]
    pub fn tile(&self, index: usize) -> Option<Tile<'a>> {
        self.ro.tile(index)
    }

    pub fn tiles(&self) -> impl Iterator<Item = Tile<'a>> + '_ {
        (0..self.tile_count()).filter_map(|i| self.tile(i))
    }

    #[must_use]
    pub fn resources(&mut self) -> Resources<'_> {
        self.rw.resources()
    }

    /// Mutably borrows the tile resources for `tile_id` together with [`Resources`].
    #[must_use]
    pub fn tile_resources_and_allocator(&mut self, tile_id: TileId) -> (Option<&mut T>, Resources<'_>) {
        let (slot, res) = self.rw.tile_resources_and_allocator(tile_id);
        (slot.and_then(<dyn Any>::downcast_mut::<T>), res)
    }

    #[must_use]
    pub fn tile_resources_mut(&mut self, tile_id: TileId) -> Option<&mut T> {
        self.rw.tile_resources_mut(tile_id).and_then(<dyn Any>::downcast_mut::<T>)
    }

    #[must_use]
    pub fn take_tile_changes(&mut self, tile_id: TileId) -> TileChanges {
        self.rw.take_tile_changes(tile_id)
    }

    #[must_use]
    pub fn picked_tiles(&self) -> Vec<TileId> {
        self.ro.picked_tiles()
    }

    #[must_use]
    pub fn read_shared_target(&mut self, name: &str) -> Option<Texture> {
        self.rw.read_shared_target(name)
    }

    /// Pixel dimensions `(width, height)` of the attachment that `draws.main()`
    /// draws into: the routed destination shared target's size if routed, or
    /// the frame's device pixel dimensions otherwise.
    #[must_use]
    pub fn destination_size(&self) -> (u32, u32) {
        self.ro.destination_size()
    }

    /// Pixel dimensions and channel precision of the declared shared target
    /// `name`, or `None` if no shared target with that name exists in the
    /// frame. Does not record a read dependency on `name`.
    #[must_use]
    pub fn shared_target_info(&self, name: &str) -> Option<SharedTargetInfo> {
        self.rw.shared_target_info(name)
    }

    /// Monotonic version that increments whenever a style image is added,
    /// updated, removed, or cleared.
    #[must_use]
    pub fn style_image_version(&self) -> u64 {
        self.ro.style_image_version()
    }

    /// Metadata of the style image named `name`, or `None` if absent.
    #[must_use]
    pub fn style_image_info(&self, name: &str) -> Option<StyleImageInfo> {
        self.ro.style_image_info(name)
    }

    /// Borrowed premultiplied RGBA8 pixel bytes of the style image named
    /// `name`, or `None` if absent.
    #[must_use]
    pub fn style_image_pixels(&self, name: &str) -> Option<&'a [u8]> {
        self.ro.style_image_pixels(name)
    }

    /// Requests another frame on the next vsync (in continuous mode).
    pub fn request_repaint(&mut self) {
        self.rw.request_repaint();
    }

    /// Requests another frame after `delay_ns` nanoseconds from the current
    /// frame's time point (in continuous mode; ignored in still modes).
    pub fn request_repaint_after_ns(&mut self, delay_ns: u64) {
        self.rw.request_repaint_after_ns(delay_ns);
    }
}

/// Borrowed raster pixel info for a raster tile.
#[derive(Clone, Copy, Debug)]
pub struct RasterTileInfo<'a> {
    pub image_id: u64,
    pub width: u32,
    pub height: u32,
    pub pixels: &'a [u8],
}

/// Borrowed tile handle valid during `update`, `create_tile_resources`, and `prepare`.
#[derive(Clone, Copy)]
pub struct Tile<'a> {
    backend: &'a dyn TileBackend,
}

impl<'a> Tile<'a> {
    #[doc(hidden)]
    #[must_use]
    pub fn from_backend(backend: &'a dyn TileBackend) -> Self {
        Self { backend }
    }

    #[must_use]
    pub fn id(&self) -> TileId {
        self.backend.id()
    }

    #[must_use]
    pub fn draw_id(&self) -> TileId {
        self.backend.draw_id()
    }

    #[must_use]
    pub fn render_passes(&self) -> RenderPasses {
        self.backend.render_passes()
    }

    #[must_use]
    pub fn has_data_for_pass(&self, pass: RenderPasses) -> bool {
        self.backend.has_data_for_pass(pass)
    }

    #[must_use]
    pub fn geometry(&self) -> Option<TileGeometry<'a>> {
        self.backend.geometry()
    }

    #[must_use]
    pub fn geometry_vertices(&self, stream_index: usize) -> Option<VertexBuffer> {
        self.backend.geometry_vertices(stream_index)
    }

    #[must_use]
    pub fn geometry_indexes(&self, stream_index: usize) -> Option<IndexBuffer> {
        self.backend.geometry_indexes(stream_index)
    }

    #[must_use]
    pub fn paint_attributes(&self, res: &mut Resources<'_>, evaluated: EvaluatedLayer<'_>) -> Option<PaintAttributes> {
        self.backend.paint_attributes(res, evaluated)
    }

    #[must_use]
    pub fn raster_info(&self) -> Option<RasterTileInfo<'a>> {
        self.backend.raster_info()
    }

    /// The draw resource at `index` among those this tile's layout added
    /// ([`TileBuildCx::eval_draw_resource`]), once its file has loaded and
    /// decoded.
    #[must_use]
    pub fn resource(&self, index: u32) -> Option<LoadedResource> {
        self.backend.resource(index as usize)
    }

    /// Monotonic version incremented whenever engine placement updates this
    /// tile's [`placement_states`](Self::placement_states).
    #[must_use]
    pub fn placement_version(&self) -> u64 {
        self.backend.placement_version()
    }

    /// Latest per-collision-item placement states for this tile, parallel to
    /// the items emitted via [`TileGeometryBuilder::add_collision_item`].
    #[must_use]
    pub fn placement_states(&self) -> Cow<'a, [PlacementItemState]> {
        self.backend.placement_states()
    }
}

/// Borrowed worker-built tile geometry handle.
#[derive(Clone, Copy)]
pub struct TileGeometry<'a> {
    backend: &'a dyn TileGeometryBackend,
}

impl<'a> TileGeometry<'a> {
    #[doc(hidden)]
    #[must_use]
    pub fn from_backend(backend: &'a dyn TileGeometryBackend) -> Self {
        Self { backend }
    }

    #[must_use]
    pub fn vertex_stream_count(&self) -> usize {
        self.backend.vertex_stream_count()
    }

    #[must_use]
    pub fn vertex_count(&self, stream_index: usize) -> usize {
        self.backend.vertex_count(stream_index)
    }

    #[must_use]
    pub fn vertex_stride(&self, stream_index: usize) -> u32 {
        self.backend.vertex_stride(stream_index)
    }

    #[must_use]
    pub fn index_stream_count(&self) -> usize {
        self.backend.index_stream_count()
    }

    #[must_use]
    pub fn index_count(&self, stream_index: usize) -> usize {
        self.backend.index_count(stream_index)
    }

    #[must_use]
    pub fn draw_ranges(&self) -> Cow<'a, [DrawRange]> {
        self.backend.draw_ranges()
    }

    #[must_use]
    pub fn metadata(&self) -> &'a [u8] {
        self.backend.metadata()
    }

    #[must_use]
    pub fn max_elevation(&self) -> f32 {
        self.backend.max_elevation()
    }

    #[must_use]
    pub fn binder_interpolation_factor(&self, layer_id: &str, paint_slot: u32, zoom: f32) -> f32 {
        self.backend.binder_interpolation_factor(layer_id, paint_slot, zoom)
    }

    #[must_use]
    pub fn binder_statistics_max_f32(&self, layer_id: &str, paint_slot: u32) -> Option<f32> {
        self.backend.binder_statistics_max_f32(layer_id, paint_slot)
    }
}

/// Information about the currently loaded feature inside [`TileBuildCx`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadedFeatureInfo {
    pub feature_index: usize,
    pub feature_type: FeatureType,
    pub ring_count: usize,
    pub id: Option<FeatureId>,
}

/// Tile-worker layout context passed to [`LayerPlugin::build_tile_geometry`].
pub struct TileBuildCx<'a> {
    backend: &'a mut dyn TileBuildCxBackend,
}

impl<'a> TileBuildCx<'a> {
    #[doc(hidden)]
    #[must_use]
    pub fn from_backend(backend: &'a mut dyn TileBuildCxBackend) -> Self {
        Self { backend }
    }

    #[must_use]
    pub fn tile_id(&self) -> TileId {
        self.backend.tile_id()
    }

    /// Tile layout zoom level (`tile_id().overscaled_z as f64`).
    #[must_use]
    pub fn zoom(&self) -> f64 {
        self.backend.zoom()
    }

    #[must_use]
    pub fn mode(&self) -> MapMode {
        self.backend.mode()
    }

    #[must_use]
    pub fn pixel_ratio(&self) -> f32 {
        self.backend.pixel_ratio()
    }

    #[must_use]
    pub fn first_load(&self) -> bool {
        self.backend.first_load()
    }

    #[must_use]
    pub fn layer_count(&self) -> usize {
        self.backend.layer_count()
    }

    #[must_use]
    pub fn layer(&self, index: usize) -> Option<EvaluatedLayer<'_>> {
        self.backend.layer(index)
    }

    pub fn eval_layout_f32(&self, layer_index: usize, layout_slot: u32, for_current_feature: bool) -> Result<f32> {
        self.backend.eval_layout_f32(layer_index, layout_slot, for_current_feature)
    }

    pub fn eval_layout_bool(&self, layer_index: usize, layout_slot: u32, for_current_feature: bool) -> Result<bool> {
        self.backend.eval_layout_bool(layer_index, layout_slot, for_current_feature)
    }

    pub fn eval_layout_color(&self, layer_index: usize, layout_slot: u32, for_current_feature: bool) -> Result<Color> {
        self.backend.eval_layout_color(layer_index, layout_slot, for_current_feature)
    }

    pub fn eval_layout_vec2(&self, layer_index: usize, layout_slot: u32, for_current_feature: bool) -> Result<Vec2> {
        self.backend.eval_layout_vec2(layer_index, layout_slot, for_current_feature)
    }

    pub fn eval_layout_lat_lng(
        &self,
        layer_index: usize,
        layout_slot: u32,
        for_current_feature: bool,
    ) -> Result<LatLng> {
        self.backend.eval_layout_lat_lng(layer_index, layout_slot, for_current_feature)
    }

    pub fn eval_layout_rotation_degrees(
        &self,
        layer_index: usize,
        layout_slot: u32,
        for_current_feature: bool,
    ) -> Result<f32> {
        self.backend.eval_layout_rotation_degrees(layer_index, layout_slot, for_current_feature)
    }

    pub fn eval_layout_str(&mut self, layer_index: usize, layout_slot: u32, for_current_feature: bool) -> Result<&str> {
        self.backend.eval_layout_str(layer_index, layout_slot, for_current_feature)
    }

    /// Evaluates the draw resource property at `layout_slot`
    /// ([`ResourceUse::DRAW`]) and adds the file it names to the tile, for
    /// [`Tile::resource`] / [`TileCx::resource`] once the file has loaded.
    /// Returns the file's index among the tile's draw resources, the same for
    /// every feature that names the same `(kind, url)`, or `None` for an empty
    /// URL.
    pub fn eval_draw_resource(
        &mut self,
        layer_index: usize,
        layout_slot: u32,
        for_current_feature: bool,
    ) -> Result<Option<u32>> {
        self.backend.eval_draw_resource(layer_index, layout_slot, for_current_feature)
    }

    /// Evaluates the layout resource property at `layout_slot`
    /// ([`ResourceUse::LAYOUT`]) and returns its resolved compact layout bytes,
    /// or `None` for an empty URL or a file that failed to load or decode.
    pub fn eval_layout_resource(
        &mut self,
        layer_index: usize,
        layout_slot: u32,
        for_current_feature: bool,
    ) -> Result<Option<LayoutResource<'_>>> {
        self.backend.eval_layout_resource(layer_index, layout_slot, for_current_feature)
    }

    pub fn eval_layout_enum(&self, layer_index: usize, layout_slot: u32, for_current_feature: bool) -> Result<u32> {
        self.backend.eval_layout_enum(layer_index, layout_slot, for_current_feature)
    }

    #[must_use]
    pub fn feature_count(&self) -> usize {
        self.backend.feature_count()
    }

    pub fn load_feature(&mut self, selected_index: usize) -> Result<LoadedFeatureInfo> {
        self.backend.load_feature(selected_index)
    }

    #[must_use]
    pub fn feature_ring(&self, ring_index: usize) -> Option<Cow<'_, [PointI16]>> {
        self.backend.feature_ring(ring_index)
    }

    pub fn populate_binders(&mut self, vertex_count: usize) -> Result<()> {
        self.backend.populate_binders(vertex_count)
    }

    pub fn index_current_feature(&mut self) -> Result<()> {
        self.backend.index_current_feature()
    }

    /// Records a style-image dependency for this tile, triggering
    /// `styleimagemissing` when absent and relayout when added or updated.
    ///
    /// Effective when [`LayerDesc::reads_style_images`] is `true`.
    pub fn depend_on_image(&mut self, name: &str) -> Result<()> {
        self.backend.depend_on_image(name)
    }
}

/// Output builder passed to [`LayerPlugin::build_tile_geometry`].
pub struct TileGeometryBuilder<'a> {
    backend: &'a mut dyn TileGeometryBuilderBackend,
}

impl<'a> TileGeometryBuilder<'a> {
    #[doc(hidden)]
    #[must_use]
    pub fn from_backend(backend: &'a mut dyn TileGeometryBuilderBackend) -> Self {
        Self { backend }
    }

    pub fn add_vertices(&mut self, bytes: &[u8], vertex_count: usize, stride: u32) -> Result<usize> {
        self.backend.add_vertices(bytes, vertex_count, stride)
    }

    pub fn add_indexes(&mut self, indexes: &[u16]) -> Result<usize> {
        self.backend.add_indexes(indexes)
    }

    pub fn add_draw_range(&mut self, range: DrawRange) -> Result<()> {
        self.backend.add_draw_range(range)
    }

    pub fn set_metadata(&mut self, bytes: &[u8]) -> Result<()> {
        self.backend.set_metadata(bytes)
    }

    pub fn set_max_elevation(&mut self, max_elevation: f32) -> Result<()> {
        self.backend.set_max_elevation(max_elevation)
    }

    /// Appends a declarative collision item for engine placement when
    /// [`LayerDesc::participates_in_placement`] is `true`.
    pub fn add_collision_item(&mut self, item: CollisionItem) -> Result<()> {
        self.backend.add_collision_item(item)
    }
}

/// Borrowed per-frame read-only state (viewport, ground, tile projection).
#[derive(Clone, Copy)]
pub struct Frame<'a> {
    backend: &'a dyn FrameBackend,
}

impl<'a> Frame<'a> {
    #[doc(hidden)]
    #[must_use]
    pub fn from_backend(backend: &'a dyn FrameBackend) -> Self {
        Self { backend }
    }

    #[doc(hidden)]
    #[must_use]
    pub fn backend(&self) -> &'a dyn FrameBackend {
        self.backend
    }

    #[must_use]
    pub fn info(&self) -> FrameInfo {
        self.backend.info()
    }

    #[must_use]
    pub fn view(&self) -> View<'a> {
        self.backend.view()
    }

    /// Returns the style's evaluated directional light for this frame.
    #[must_use]
    pub fn light(&self) -> LightInfo {
        self.backend.light()
    }

    pub fn tile_projection(&self, tile_id: TileId, transform: TileTransform) -> Result<ProjectionUbo> {
        self.backend.tile_projection(tile_id, transform)
    }

    /// Computes a column-major world-to-clip matrix in `f64` relative to
    /// `origin_world` (`[world_x, world_y, altitude_m]`) before casting to `f32`.
    ///
    /// Accounts for viewport padding, center altitude, roll, FOV, and (when
    /// `volume_depth` is true) OpenGL `[0, 1]` clip-Z remapping.
    #[must_use]
    pub fn camera_relative_projection(&self, origin_world: [f64; 3], volume_depth: bool) -> [f32; 16] {
        self.backend.camera_relative_projection(origin_world, volume_depth)
    }

    #[must_use]
    pub fn ground_height(&self, tile_id: TileId, x: f32, y: f32) -> f32 {
        self.backend.ground_height(tile_id, x, y)
    }

    #[must_use]
    pub fn ground_depth_texture(&self) -> Option<Texture> {
        self.backend.ground_depth_texture()
    }

    /// The shapes the frame's placement tested for its labels and icons, in
    /// the order it tested them. Empty unless a layer the frame draws reads
    /// them ([`Evaluation::reads_collision_shapes`]).
    pub fn collision_shapes(&self) -> impl ExactSizeIterator<Item = CollisionShape> + 'a {
        let backend = self.backend;
        (0..backend.collision_shape_count()).map(move |index| backend.collision_shape(index).unwrap_or_default())
    }
}

/// Borrowed camera/projection view handle.
#[derive(Clone, Copy)]
pub struct View<'a> {
    backend: &'a dyn ViewBackend,
}

impl<'a> View<'a> {
    #[doc(hidden)]
    #[must_use]
    pub fn from_backend(backend: &'a dyn ViewBackend) -> Self {
        Self { backend }
    }

    #[must_use]
    pub fn info(&self) -> ViewInfo {
        self.backend.info()
    }

    /// Camera eye position in world `[0..1]` x/y coordinates and altitude in meters
    /// (works for both Mercator and globe projections).
    #[must_use]
    pub fn eye_world(&self) -> [f64; 3] {
        self.backend.eye_world()
    }

    pub fn world_from_lat_lng(&self, lat_lng: LatLng) -> Result<(f64, f64)> {
        self.backend.world_from_lat_lng(lat_lng)
    }

    pub fn lat_lng_near_center(&self, lat_lng: LatLng) -> Result<LatLng> {
        self.backend.lat_lng_near_center(lat_lng)
    }

    #[must_use]
    pub fn ground_meters_per_world_unit_at(&self, lat_lng: LatLng) -> f64 {
        self.backend.ground_meters_per_world_unit_at(lat_lng)
    }

    pub fn world_copies(&self) -> Result<Vec<i16>> {
        self.backend.world_copies()
    }

    pub fn project_tile_point(&self, tile_id: TileId, x: f64, y: f64, elevation_m: f64) -> Result<ProjectedPoint> {
        self.backend.project_tile_point(tile_id, x, y, elevation_m)
    }

    #[must_use]
    pub fn map_aligned_scale_at(&self, tile_id: TileId, x: f64, y: f64) -> f64 {
        self.backend.map_aligned_scale_at(tile_id, x, y)
    }

    #[must_use]
    pub fn globe_extrude_scale(&self, tile_id: TileId) -> f32 {
        self.backend.globe_extrude_scale(tile_id)
    }

    pub fn tile_unit_translation(&self, tile_id: TileId, translate: Vec2, anchor: Alignment) -> Result<Vec2> {
        self.backend.tile_unit_translation(tile_id, translate, anchor)
    }
}

/// Borrowed GPU resource allocator valid during `create_tile_resources` and `prepare`.
pub struct Resources<'a> {
    backend: &'a mut dyn ResourcesBackend,
}

impl<'a> Resources<'a> {
    #[doc(hidden)]
    #[must_use]
    pub fn from_backend(backend: &'a mut dyn ResourcesBackend) -> Self {
        Self { backend }
    }

    #[doc(hidden)]
    #[must_use]
    pub fn backend_mut(&mut self) -> &mut dyn ResourcesBackend {
        self.backend
    }

    pub fn create_program(&mut self, desc: &ProgramDesc<'_>) -> Result<Program> {
        self.backend.create_program(desc)
    }

    pub fn create_ground_heights(&mut self) -> Result<GroundHeights> {
        self.backend.create_ground_heights()
    }

    pub fn create_vertices(&mut self, bytes: &[u8], vertex_count: usize, stride: u32) -> Result<VertexBuffer> {
        self.backend.create_vertices(bytes, vertex_count, stride)
    }

    pub fn create_dynamic_vertices(&mut self, bytes: &[u8], vertex_count: usize, stride: u32) -> Result<VertexBuffer> {
        self.backend.create_dynamic_vertices(bytes, vertex_count, stride)
    }

    pub fn update_vertices(&mut self, buffer: &VertexBuffer, bytes: &[u8]) -> bool {
        self.backend.update_vertices(buffer, bytes)
    }

    pub fn create_indexes(&mut self, indexes: &[u16]) -> Result<IndexBuffer> {
        self.backend.create_indexes(indexes)
    }

    pub fn quad_indexes(&mut self) -> Result<IndexBuffer> {
        self.backend.quad_indexes()
    }

    pub fn create_texture(&mut self, format: TextureFormat, sampler: SamplerState) -> Result<Texture> {
        self.backend.create_texture(format, sampler)
    }

    pub fn write_texture(&mut self, texture: &Texture, data: &[u8], width: u32, height: u32) -> Result<()> {
        self.backend.write_texture(texture, data, width, height)
    }

    /// Writes `data` into the `width x height` sub-rectangle at `(x, y)` of `texture`.
    pub fn write_texture_region(
        &mut self,
        texture: &Texture,
        data: &[u8],
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    ) -> Result<()> {
        self.backend.write_texture_region(texture, data, x, y, width, height)
    }

    pub fn create_target(
        &mut self,
        width: u32,
        height: u32,
        channel_type: TextureChannelType,
        clear_color: Color,
    ) -> Result<Target> {
        self.backend.create_target(width, height, channel_type, clear_color)
    }

    pub fn create_mesh(&mut self, desc: &MeshDesc<'_>) -> Result<Mesh> {
        self.backend.create_mesh(desc)
    }
}

/// Borrowed draw collector passed to [`LayerInstance::prepare`].
pub struct Draws<'a> {
    backend: &'a mut dyn DrawsBackend,
}

impl<'a> Draws<'a> {
    #[doc(hidden)]
    #[must_use]
    pub fn from_backend(backend: &'a mut dyn DrawsBackend) -> Self {
        Self { backend }
    }

    /// Returns the main draw group targeting the map framebuffer.
    #[must_use]
    pub fn main(&mut self) -> DrawGroup<'_> {
        self.backend.main()
    }

    /// Returns a draw group targeting an offscreen [`Target`].
    #[must_use]
    pub fn target(&mut self, target: &Target) -> DrawGroup<'_> {
        self.backend.target(target)
    }

    /// Schedules a raw backend GPU command lending callback ([`LayerInstance::lend`])
    /// for this frame at stage `at`.
    pub fn lend(&mut self, at: LendAt) -> Result<()> {
        self.backend.lend(at)
    }
}

/// Borrowed draw group for pushing draws and uniform blocks.
pub struct DrawGroup<'a> {
    backend: &'a mut dyn DrawGroupBackend,
}

impl<'a> DrawGroup<'a> {
    #[doc(hidden)]
    #[must_use]
    pub fn from_backend(backend: &'a mut dyn DrawGroupBackend) -> Self {
        Self { backend }
    }

    pub fn push(&mut self, mesh: &Mesh, options: DrawOptions, blocks: &[&[u8]]) -> Result<()> {
        self.backend.push(mesh, options, blocks)
    }

    pub fn push_at(
        &mut self,
        mesh: &Mesh,
        tile_id: TileId,
        projection: &ProjectionUbo,
        options: DrawOptions,
        blocks: &[&[u8]],
    ) -> Result<()> {
        self.backend.push_at(mesh, tile_id, projection, options, blocks)
    }

    pub fn set_block(&mut self, program: &Program, buffer_name: &str, bytes: &[u8]) -> Result<()> {
        self.backend.set_block(program, buffer_name, bytes)
    }

    pub fn set_composite(&mut self, composite: Composite) -> Result<()> {
        self.backend.set_composite(composite)
    }
}

// ---------------------------------------------------------------------------
// AfterGpu & raw GPU lending
// ---------------------------------------------------------------------------

/// Owned handle to a render session's post-GPU cleanup queue.
///
/// Clone from [`LendParameters::after_gpu`] to schedule GPU resource teardown
/// from [`Drop`] after in-flight GPU work finishes.
#[derive(Debug)]
pub struct AfterGpu {
    inner: Arc<dyn AfterGpuHandle>,
}

impl AfterGpu {
    #[doc(hidden)]
    #[must_use]
    pub fn from_handle(inner: Arc<dyn AfterGpuHandle>) -> Self {
        Self { inner }
    }

    /// Schedules `callback` to run once after the renderer's in-flight GPU work ends.
    pub fn push<F>(&self, callback: F) -> Result<()>
    where
        F: FnOnce(GpuEnd) + Send + 'static,
    {
        self.inner.push(Box::new(callback))
    }
}

impl Clone for AfterGpu {
    fn clone(&self) -> Self {
        Self { inner: self.inner.clone_handle().unwrap_or_else(|_| Arc::clone(&self.inner)) }
    }
}

/// Borrowed reference to a render session's post-GPU cleanup queue valid during
/// [`LayerInstance::lend`].
#[derive(Clone, Copy)]
pub struct AfterGpuRef<'a> {
    backend: &'a dyn AfterGpuRefBackend,
}

impl<'a> AfterGpuRef<'a> {
    #[doc(hidden)]
    #[must_use]
    pub fn from_backend(backend: &'a dyn AfterGpuRefBackend) -> Self {
        Self { backend }
    }

    /// Clones an owned [`AfterGpu`] handle that can be stored on the layer instance.
    pub fn clone_handle(self) -> Result<AfterGpu> {
        self.backend.clone_handle()
    }

    /// Schedules `callback` to run once after the renderer's in-flight GPU work ends.
    pub fn push<F>(self, callback: F) -> Result<()>
    where
        F: FnOnce(GpuEnd) + Send + 'static,
    {
        self.backend.push(Box::new(callback))
    }
}

/// Borrowed parameters passed to [`LayerInstance::lend`].
#[derive(Clone, Copy)]
pub struct LendParameters<'a> {
    at: LendAt,
    frame: LendFrame,
    stage: LendStage<'a>,
    after_gpu: Option<AfterGpuRef<'a>>,
}

impl<'a> LendParameters<'a> {
    #[doc(hidden)]
    #[must_use]
    pub const fn new(at: LendAt, frame: LendFrame, stage: LendStage<'a>, after_gpu: Option<AfterGpuRef<'a>>) -> Self {
        Self { at, frame, stage, after_gpu }
    }

    /// Returns whether this lend callback runs before passes or inside the pass.
    #[must_use]
    pub const fn at(&self) -> LendAt {
        self.at
    }

    /// Returns the frame view, projection, and attachment dimensions.
    #[must_use]
    pub const fn frame(&self) -> &LendFrame {
        &self.frame
    }

    /// Returns the active stage and backend-specific encoder or pass handles.
    #[must_use]
    pub const fn stage(&self) -> LendStage<'a> {
        self.stage
    }

    /// Returns the borrowed after-GPU cleanup queue for this session, if present.
    #[must_use]
    pub const fn after_gpu(&self) -> Option<AfterGpuRef<'a>> {
        self.after_gpu
    }
}

// ---------------------------------------------------------------------------
// Query contexts (`HitCx`, `FrameQueryCx`)
// ---------------------------------------------------------------------------

/// Metadata snapshot for a tile-feature hit test ([`LayerInstance::hit`]).
#[derive(Clone, Debug)]
pub struct HitInfo<'a> {
    pub tile_id: TileId,
    pub pixels_to_tile_units: f32,
    pub has_ground: bool,
    pub query_geometry: Cow<'a, [PointI16]>,
    pub screen_geometry: Cow<'a, [ScreenPoint]>,
    pub feature_ring_count: usize,
}

/// Borrowed hit-test context passed to [`LayerInstance::hit`].
#[derive(Clone, Copy)]
pub struct HitCx<'a> {
    backend: &'a dyn HitCxBackend,
}

impl<'a> HitCx<'a> {
    #[doc(hidden)]
    #[must_use]
    pub fn from_backend(backend: &'a dyn HitCxBackend) -> Self {
        Self { backend }
    }

    #[must_use]
    pub fn info(&self) -> HitInfo<'a> {
        self.backend.info()
    }

    #[must_use]
    pub fn evaluated(&self) -> EvaluatedLayer<'a> {
        self.backend.evaluated()
    }

    #[must_use]
    pub fn view(&self) -> View<'a> {
        self.backend.view()
    }

    #[must_use]
    pub fn feature_ring(&self, index: usize) -> Option<Cow<'a, [PointI16]>> {
        self.backend.feature_ring(index)
    }

    pub fn eval_paint_f32(&self, slot: u32) -> Result<f32> {
        self.backend.eval_paint_f32(slot)
    }

    pub fn eval_paint_bool(&self, slot: u32) -> Result<bool> {
        self.backend.eval_paint_bool(slot)
    }

    pub fn eval_paint_color(&self, slot: u32) -> Result<Color> {
        self.backend.eval_paint_color(slot)
    }

    pub fn eval_paint_vec2(&self, slot: u32) -> Result<Vec2> {
        self.backend.eval_paint_vec2(slot)
    }

    pub fn eval_paint_rotation_degrees(&self, slot: u32) -> Result<f32> {
        self.backend.eval_paint_rotation_degrees(slot)
    }

    pub fn eval_paint_enum(&self, slot: u32) -> Result<u32> {
        self.backend.eval_paint_enum(slot)
    }

    pub fn eval_paint_string(&self, slot: u32) -> Result<String> {
        self.backend.eval_paint_string(slot)
    }

    pub fn eval_layout_f32(&self, slot: u32) -> Result<f32> {
        self.backend.eval_layout_f32(slot)
    }

    pub fn eval_layout_bool(&self, slot: u32) -> Result<bool> {
        self.backend.eval_layout_bool(slot)
    }

    pub fn eval_layout_color(&self, slot: u32) -> Result<Color> {
        self.backend.eval_layout_color(slot)
    }

    pub fn eval_layout_vec2(&self, slot: u32) -> Result<Vec2> {
        self.backend.eval_layout_vec2(slot)
    }

    pub fn eval_layout_rotation_degrees(&self, slot: u32) -> Result<f32> {
        self.backend.eval_layout_rotation_degrees(slot)
    }

    pub fn eval_layout_enum(&self, slot: u32) -> Result<u32> {
        self.backend.eval_layout_enum(slot)
    }

    pub fn eval_layout_string(&self, slot: u32) -> Result<String> {
        self.backend.eval_layout_string(slot)
    }

    #[must_use]
    pub fn ground_height(&self, point: PointI16) -> f64 {
        self.backend.ground_height(point)
    }

    pub fn translated_query_geometry(&self, translate: Vec2, anchor: Alignment) -> Result<Vec<PointI16>> {
        self.backend.translated_query_geometry(translate, anchor)
    }

    pub fn plane_geometry(&self, elevation_m: f64, translate: Vec2, anchor: Alignment) -> Result<Vec<PointI16>> {
        self.backend.plane_geometry(elevation_m, translate, anchor)
    }

    #[must_use]
    pub fn viewport_point(&self, x: f64, y: f64, elevation_m: f64) -> Option<Vec2> {
        self.backend.viewport_point(x, y, elevation_m)
    }

    #[must_use]
    pub fn map_aligned_scale_at(&self, x: f64, y: f64) -> f64 {
        self.backend.map_aligned_scale_at(x, y)
    }

    #[must_use]
    pub fn pitch_scaled_size(
        &self,
        size: f32,
        point: PointI16,
        elevation_m: f64,
        pitch_scale: Alignment,
        pitch_alignment: Alignment,
    ) -> f32 {
        self.backend.pitch_scaled_size(size, point, elevation_m, pitch_scale, pitch_alignment)
    }

    #[must_use]
    pub fn shows(&self, x: f64, y: f64, elevation_m: f64) -> bool {
        self.backend.shows(x, y, elevation_m)
    }
}

/// Borrowed frame-query context passed to [`LayerInstance::hit_frame`].
pub struct FrameQueryCx<'a> {
    ro: &'a dyn FrameQueryCxReadBackend,
    rw: &'a mut dyn FrameQueryCxMutBackend,
}

impl<'a> FrameQueryCx<'a> {
    #[doc(hidden)]
    #[must_use]
    pub fn from_backends(ro: &'a dyn FrameQueryCxReadBackend, rw: &'a mut dyn FrameQueryCxMutBackend) -> Self {
        Self { ro, rw }
    }

    #[must_use]
    pub fn evaluated(&self) -> EvaluatedLayer<'a> {
        self.ro.evaluated()
    }

    #[must_use]
    pub fn view(&self) -> View<'a> {
        self.ro.view()
    }

    #[must_use]
    pub fn geometry(&self) -> Cow<'a, [ScreenPoint]> {
        self.ro.geometry()
    }

    #[must_use]
    pub fn has_ground(&self) -> bool {
        self.ro.has_ground()
    }

    #[must_use]
    pub fn ground_height(&self, tile_id: TileId, x: f32, y: f32) -> f32 {
        self.ro.ground_height(tile_id, x, y)
    }

    #[must_use]
    pub fn ground_visibility(&self, tile_id: TileId, x: f64, y: f64, elevation_m: f64) -> f64 {
        self.ro.ground_visibility(tile_id, x, y, elevation_m)
    }

    pub fn push_feature_json(&mut self, geojson_feature: &str) -> Result<()> {
        self.rw.push_feature_json(geojson_feature)
    }

    pub fn push_point_feature(&mut self, position: LatLng) -> Result<()> {
        self.rw.push_point_feature(position)
    }
}

// ---------------------------------------------------------------------------
// LayerPlugin & LayerInstance traits
// ---------------------------------------------------------------------------

/// Custom style layer type implemented against the MapLibre Plugin SDK.
///
/// One `LayerPlugin` value is registered once per registry builder (either
/// directly in `mln_engine::RegistryBuilder::add_layer_plugin` or over the C
/// Plugin ABI via `mln_plugin_c::RegistryBuilder::register_layer`) and lives
/// for the lifetime of the registered type.
pub trait LayerPlugin: Send + Sync + 'static {
    /// Per-style-layer instance state owned on the render thread.
    type Instance: LayerInstance;

    /// Returns the static layer descriptor (name, input, properties, terrain mode).
    fn desc(&self) -> LayerDesc<'_>;

    /// Optional one-time initialization against `host` when this plugin is
    /// registered (for example, registering shader [`Program`]s with
    /// [`Host::create_program`]).
    fn init(&mut self, _host: &Host<'_>) -> Result<()> {
        Ok(())
    }

    /// Creates per-layer render state when a style adds a layer of this type.
    fn create_instance(&self, evaluated: EvaluatedLayer<'_>) -> Result<Self::Instance>;

    /// Optional tile fade-in duration in nanoseconds.
    fn tile_fade_ns(&self, _evaluated: EvaluatedLayer<'_>) -> u64 {
        0
    }

    /// Optional tile-worker geometry layout hook (required for `LayerInput::GeometryTiles` layers).
    fn build_tile_geometry(&self, _cx: &mut TileBuildCx<'_>, _out: &mut TileGeometryBuilder<'_>) -> Result<()> {
        Ok(())
    }

    /// Decodes a fetched file into wire-native layout and draw data (`out`).
    /// Runs once per `(kind, url)` on a worker (worker thread natively, Web
    /// Worker in the browser). May queue host-decoded images via
    /// [`ResourceBuilder::add_encoded_image`].
    fn decode_resource(&self, _cx: &ResourceDecodeCx<'_>, _out: &mut ResourceBuilder<'_>) -> Result<()> {
        Err(crate::Error::unsupported("the layer type decodes no resources"))
    }

    /// Optional query padding radius in pixels for worker-built tile geometry.
    fn query_radius(&self, _geometry: TileGeometry<'_>, _evaluated: EvaluatedLayer<'_>) -> f32 {
        0.0
    }
}

/// Per-style-layer render-thread instance for a [`LayerPlugin`].
pub trait LayerInstance: 'static {
    /// Per-tile GPU resources created in [`create_tile_resources`](Self::create_tile_resources).
    type TileResources: 'static;

    /// Evaluates render passes and repaint scheduling for the current frame.
    fn evaluate(&mut self, cx: EvaluateCx<'_>) -> Evaluation;

    /// Optional per-frame update hook before tile resource creation / draw preparation.
    fn update(&mut self, _cx: &mut UpdateCx<'_>) {}

    /// Optional per-tile GPU resource creation hook.
    fn create_tile_resources(
        &mut self,
        _cx: &mut TileCx<'_>,
        _previous: Option<&mut Self::TileResources>,
    ) -> Result<Option<Self::TileResources>> {
        Ok(None)
    }

    /// Records draw calls for the current frame.
    fn prepare(&mut self, _cx: &mut PrepareCx<'_, Self::TileResources>, _draws: &mut Draws<'_>) {}

    /// Tile-feature hit test for geometry layers.
    fn hit(&self, _cx: HitCx<'_>) -> Hit {
        Hit::Miss
    }

    /// Frame-level hit test for sourceless (`LayerInput::Frame`) layers.
    fn hit_frame(&self, _cx: &mut FrameQueryCx<'_>) {}

    /// Records raw backend GPU commands requested via [`Draws::lend`].
    fn lend(&mut self, _params: &LendParameters<'_>) {}
}
