//! Safe Rust traits, descriptors, contexts, and RAII GPU handles over `plugin_layer.h`.

use core::ffi::{c_char, c_void};
use core::marker::PhantomData;
use core::slice;
use std::panic::{AssertUnwindSafe, catch_unwind};

use crate::error::{Error, Result, Status, check_diagnostic, check_status, new_diagnostic};
use crate::program::{AttributeFormat, Program};
use crate::sys;
use crate::types::{
    Alignment, Color, ColorMode, CullFaceMode, DrawMode, DrawOptions, DrawRange, FeatureType, FrameInfo, GpuEnd,
    LatLng, LayerInput, LendAt, MapMode, PointI16, ProjectedPoint, ProjectionUbo, ProjectionVariant, RenderBackend,
    RenderPasses, SamplerState, ScreenPoint, TerrainMode, TextureChannelType, TextureFormat, TileChanges, TileId,
    TileOrder, TileTransform, Vec2, ViewInfo,
};

// ---------------------------------------------------------------------------
// Schema descriptors
// ---------------------------------------------------------------------------

/// Whether a custom property belongs to paint or layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PropertyScope {
    Paint,
    Layout,
}

impl PropertyScope {
    #[must_use]
    const fn to_raw(self) -> sys::mln_plugin_property_scope {
        match self {
            Self::Paint => sys::MLN_PLUGIN_PROPERTY_SCOPE_PAINT,
            Self::Layout => sys::MLN_PLUGIN_PROPERTY_SCOPE_LAYOUT,
        }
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
    Enum { variants: &'a [&'a str], default_index: u32 },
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
}

impl<'a> PropertyDesc<'a> {
    /// Constant (non-data-driven) paint property.
    #[must_use]
    pub const fn paint(name: &'a str, default: PropertyDefault<'a>) -> Self {
        Self {
            name,
            scope: PropertyScope::Paint,
            data_driven: false,
            paint_lays_out: false,
            attribute_name: "",
            default,
        }
    }

    /// Data-driven paint property backed by a vertex attribute.
    #[must_use]
    pub const fn paint_data_driven(name: &'a str, attribute_name: &'a str, default: PropertyDefault<'a>) -> Self {
        Self { name, scope: PropertyScope::Paint, data_driven: true, paint_lays_out: false, attribute_name, default }
    }

    /// Layout property.
    #[must_use]
    pub const fn layout(name: &'a str, default: PropertyDefault<'a>) -> Self {
        Self {
            name,
            scope: PropertyScope::Layout,
            data_driven: false,
            paint_lays_out: false,
            attribute_name: "",
            default,
        }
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
        }
    }

    fn to_raw(self) -> sys::mln_plugin_evaluation_result {
        sys::mln_plugin_evaluation_result {
            size: size_of::<sys::mln_plugin_evaluation_result>() as u32,
            passes: self.passes.bits(),
            has_solid_color: self.solid_color.is_some(),
            solid_color: self.solid_color.unwrap_or(Color::TRANSPARENT).into(),
            drapes_by_bearing: self.drapes_by_bearing,
            drapes_by_zoom: self.drapes_by_zoom,
            needs_repaint: self.needs_repaint,
            has_repaint_after: self.repaint_after_ns.is_some(),
            repaint_after_ns: self.repaint_after_ns.unwrap_or(0),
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

/// Compositing blend mode for an offscreen target draw group.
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

impl LayerBlend {
    #[must_use]
    const fn to_raw(self) -> sys::mln_plugin_layer_blend {
        match self {
            Self::Normal => sys::MLN_PLUGIN_LAYER_BLEND_NORMAL,
            Self::Multiply => sys::MLN_PLUGIN_LAYER_BLEND_MULTIPLY,
            Self::Screen => sys::MLN_PLUGIN_LAYER_BLEND_SCREEN,
            Self::Overlay => sys::MLN_PLUGIN_LAYER_BLEND_OVERLAY,
            Self::Darken => sys::MLN_PLUGIN_LAYER_BLEND_DARKEN,
            Self::Lighten => sys::MLN_PLUGIN_LAYER_BLEND_LIGHTEN,
            Self::ColorDodge => sys::MLN_PLUGIN_LAYER_BLEND_COLOR_DODGE,
            Self::ColorBurn => sys::MLN_PLUGIN_LAYER_BLEND_COLOR_BURN,
            Self::HardLight => sys::MLN_PLUGIN_LAYER_BLEND_HARD_LIGHT,
            Self::SoftLight => sys::MLN_PLUGIN_LAYER_BLEND_SOFT_LIGHT,
            Self::Difference => sys::MLN_PLUGIN_LAYER_BLEND_DIFFERENCE,
            Self::Exclusion => sys::MLN_PLUGIN_LAYER_BLEND_EXCLUSION,
            Self::Hue => sys::MLN_PLUGIN_LAYER_BLEND_HUE,
            Self::Saturation => sys::MLN_PLUGIN_LAYER_BLEND_SATURATION,
            Self::Color => sys::MLN_PLUGIN_LAYER_BLEND_COLOR,
            Self::Luminosity => sys::MLN_PLUGIN_LAYER_BLEND_LUMINOSITY,
            Self::PlusLighter => sys::MLN_PLUGIN_LAYER_BLEND_PLUS_LIGHTER,
        }
    }
}

/// Compositing configuration for a [`DrawGroup`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Composite {
    pub opacity: f32,
    pub blend: LayerBlend,
    pub frame_depth: bool,
}

impl Composite {
    #[must_use]
    const fn to_raw(self) -> sys::mln_plugin_composite {
        sys::mln_plugin_composite {
            size: size_of::<sys::mln_plugin_composite>() as u32,
            opacity: self.opacity,
            blend: self.blend.to_raw(),
            frame_depth: self.frame_depth,
        }
    }
}

// ---------------------------------------------------------------------------
// RAII GPU handles
// ---------------------------------------------------------------------------

/// Owned GPU vertex buffer handle.
#[derive(Debug)]
pub struct VertexBuffer {
    raw: *mut sys::mln_plugin_vertex_buffer,
}

impl VertexBuffer {
    #[must_use]
    pub(crate) fn as_raw(&self) -> *const sys::mln_plugin_vertex_buffer {
        self.raw.cast_const()
    }
}

impl Drop for VertexBuffer {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: Exclusively owned handle returned by host.
            unsafe { sys::mln_plugin_vertex_buffer_release(self.raw) };
        }
    }
}

/// Owned GPU index buffer handle.
#[derive(Debug)]
pub struct IndexBuffer {
    raw: *mut sys::mln_plugin_index_buffer,
}

impl IndexBuffer {
    #[must_use]
    pub(crate) fn as_raw(&self) -> *const sys::mln_plugin_index_buffer {
        self.raw.cast_const()
    }
}

impl Drop for IndexBuffer {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: Exclusively owned handle returned by host.
            unsafe { sys::mln_plugin_index_buffer_release(self.raw) };
        }
    }
}

/// Owned GPU texture handle.
#[derive(Debug)]
pub struct Texture {
    raw: *mut sys::mln_plugin_texture,
}

impl Texture {
    #[must_use]
    pub(crate) fn as_raw(&self) -> *const sys::mln_plugin_texture {
        self.raw.cast_const()
    }
}

impl Drop for Texture {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: Exclusively owned handle returned by host.
            unsafe { sys::mln_plugin_texture_release(self.raw) };
        }
    }
}

/// Owned offscreen render target handle.
#[derive(Debug)]
pub struct Target {
    raw: *mut sys::mln_plugin_target,
}

impl Target {
    /// Returns a handle to the color texture backed by this render target.
    #[must_use]
    pub fn texture(&self) -> Option<Texture> {
        // SAFETY: `self.raw` is a valid target handle.
        let ptr = unsafe { sys::mln_plugin_target_texture(self.raw) };
        if ptr.is_null() { None } else { Some(Texture { raw: ptr }) }
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: Exclusively owned handle returned by host.
            unsafe { sys::mln_plugin_target_release(self.raw) };
        }
    }
}

/// Owned paint-attribute binder snapshot for a tile/layer.
#[derive(Debug)]
pub struct PaintAttributes {
    raw: *mut sys::mln_plugin_paint_attributes,
}

impl PaintAttributes {
    #[must_use]
    pub(crate) fn as_raw(&self) -> *const sys::mln_plugin_paint_attributes {
        self.raw.cast_const()
    }
}

impl Drop for PaintAttributes {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: Exclusively owned handle returned by host.
            unsafe { sys::mln_plugin_paint_attributes_release(self.raw) };
        }
    }
}

/// Owned GPU mesh handle.
#[derive(Debug)]
pub struct Mesh {
    raw: *mut sys::mln_plugin_mesh,
}

impl Mesh {
    /// Monotonic creation sequence number used for default draw ordering.
    #[must_use]
    pub fn seq(&self) -> i64 {
        // SAFETY: `self.raw` is a valid mesh handle.
        unsafe { sys::mln_plugin_mesh_seq(self.raw) }
    }

    /// Binds `texture` (or unbinds when `None`) to `slot`.
    pub fn set_texture(&self, res: &mut Resources<'_>, slot: u32, texture: Option<&Texture>) -> Result<()> {
        let tex_ptr = texture.map_or(core::ptr::null(), Texture::as_raw);
        // SAFETY: `self.raw` and `res.ptr` are valid handles.
        check_status(unsafe { sys::mln_plugin_mesh_set_texture(self.raw, res.ptr, slot, tex_ptr) })
    }

    /// Updates the sampler state for `slot`.
    pub fn set_sampler(&self, res: &mut Resources<'_>, slot: u32, sampler: SamplerState) -> Result<()> {
        let raw = sampler.to_raw();
        // SAFETY: `self.raw` and `res.ptr` are valid handles.
        check_status(unsafe { sys::mln_plugin_mesh_set_sampler(self.raw, res.ptr, slot, &raw const raw) })
    }

    /// Updates data-driven paint attributes bound to this mesh.
    pub fn set_paint(&self, res: &mut Resources<'_>, paint: &PaintAttributes) -> Result<()> {
        // SAFETY: `self.raw`, `res.ptr`, and `paint.raw` are valid handles.
        check_status(unsafe { sys::mln_plugin_mesh_set_paint(self.raw, res.ptr, paint.as_raw()) })
    }

    /// Rebinds a vertex attribute stream on this mesh.
    pub fn bind_vertices(&self, res: &mut Resources<'_>, binding: &VertexBinding<'_>) -> Result<()> {
        let raw_attrs: Vec<sys::mln_plugin_vertex_attribute> = binding
            .attributes
            .iter()
            .map(|a| sys::mln_plugin_vertex_attribute {
                name: sys::mln_buffer_view::from_str(a.name),
                format: a.format.to_raw(),
                offset: a.offset,
            })
            .collect();
        let raw = sys::mln_plugin_vertex_binding {
            buffer: binding.buffer.as_raw(),
            stride: binding.stride,
            first_vertex: binding.first_vertex,
            attributes: if raw_attrs.is_empty() { core::ptr::null() } else { raw_attrs.as_ptr() },
            attribute_count: raw_attrs.len(),
        };
        // SAFETY: All pointers live for the duration of the call.
        check_status(unsafe { sys::mln_plugin_mesh_bind_vertices(self.raw, res.ptr, &raw const raw) })
    }
}

impl Drop for Mesh {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: Exclusively owned handle returned by host.
            unsafe { sys::mln_plugin_mesh_release(self.raw) };
        }
    }
}

/// Helper that maintains and uploads per-vertex terrain ground heights on a mesh.
#[derive(Debug)]
pub struct GroundHeights {
    raw: *mut sys::mln_plugin_ground_heights,
}

impl GroundHeights {
    /// Creates an empty ground-heights cache.
    #[must_use]
    pub fn new() -> Self {
        // SAFETY: Always returns a freshly allocated handle.
        let raw = unsafe { sys::mln_plugin_ground_heights_create() };
        Self { raw }
    }

    /// Samples terrain elevations at `centers` and binds the resulting buffer
    /// to `attribute_name` on `mesh` when terrain state changed.
    pub fn apply(
        &mut self,
        mesh: &Mesh,
        res: &mut Resources<'_>,
        frame: Frame<'_>,
        tile_id: TileId,
        attribute_name: &str,
        centers: &[PointI16],
    ) -> Result<()> {
        // SAFETY: `PointI16` is `#[repr(C)]` with identical layout to `mln_plugin_point_i16`.
        let ptr = if centers.is_empty() { core::ptr::null() } else { centers.as_ptr().cast() };
        check_status(unsafe {
            sys::mln_plugin_ground_heights_apply(
                self.raw,
                mesh.raw,
                res.ptr,
                frame.ptr,
                tile_id.into(),
                sys::mln_buffer_view::from_str(attribute_name),
                ptr,
                centers.len(),
            )
        })
    }
}

impl Default for GroundHeights {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for GroundHeights {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: Exclusively owned handle returned by host.
            unsafe { sys::mln_plugin_ground_heights_release(self.raw) };
        }
    }
}

/// One attribute within a [`VertexBinding`].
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

/// Binding of a [`VertexBuffer`] to one or more shader attributes.
#[derive(Clone, Copy, Debug)]
pub struct VertexBinding<'a> {
    pub buffer: &'a VertexBuffer,
    pub stride: u32,
    pub first_vertex: u32,
    pub attributes: &'a [VertexAttribute<'a>],
}

/// Descriptor for creating a [`Mesh`] via [`Resources::create_mesh`].
#[derive(Clone, Copy, Debug)]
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
    pub indexes: Option<&'a IndexBuffer>,
    pub ranges: &'a [DrawRange],
    pub textures: &'a [Option<&'a Texture>],
}

// ---------------------------------------------------------------------------
// Borrowed host contexts
// ---------------------------------------------------------------------------

/// Borrowed view of an evaluated custom style layer.
#[derive(Clone, Copy)]
pub struct EvaluatedLayer<'a> {
    ptr: *const sys::mln_plugin_evaluated_layer,
    _marker: PhantomData<&'a ()>,
}

impl<'a> EvaluatedLayer<'a> {
    fn from_raw(ptr: *const sys::mln_plugin_evaluated_layer) -> Self {
        Self { ptr, _marker: PhantomData }
    }

    /// Layer ID from the style.
    #[must_use]
    pub fn id(&self) -> &'a str {
        let mut view = sys::mln_buffer_view::empty();
        // SAFETY: `self.ptr` is valid for `'a`.
        let status = unsafe { sys::mln_plugin_evaluated_layer_id(self.ptr, &raw mut view) };
        if status != sys::MLN_STATUS_OK || view.data.is_null() || view.size == 0 {
            return "";
        }
        // SAFETY: Host guarantees valid UTF-8 for `'a`.
        let bytes = unsafe { slice::from_raw_parts(view.data.cast::<u8>(), view.size) };
        core::str::from_utf8(bytes).unwrap_or("")
    }

    /// Returns true if paint property `slot` has a constant (non-data-driven) value.
    #[must_use]
    pub fn paint_is_constant(&self, slot: u32) -> bool {
        // SAFETY: `self.ptr` is valid for `'a`.
        unsafe { sys::mln_plugin_evaluated_layer_paint_is_constant(self.ptr, slot) }
    }

    /// Reads a constant float paint property.
    pub fn paint_f32(&self, slot: u32) -> Result<f32> {
        let mut out = 0.0f32;
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe { sys::mln_plugin_evaluated_layer_paint_f32(self.ptr, slot, &raw mut out) })?;
        Ok(out)
    }

    /// Reads a float paint property if constant, or returns `fallback` when data-driven.
    pub fn paint_f32_constant_or(&self, slot: u32, fallback: f32) -> Result<f32> {
        let mut out = fallback;
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe {
            sys::mln_plugin_evaluated_layer_paint_f32_constant_or(self.ptr, slot, fallback, &raw mut out)
        })?;
        Ok(out)
    }

    /// Reads a constant bool paint property.
    pub fn paint_bool(&self, slot: u32) -> Result<bool> {
        let mut out = false;
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe { sys::mln_plugin_evaluated_layer_paint_bool(self.ptr, slot, &raw mut out) })?;
        Ok(out)
    }

    /// Reads a constant color paint property.
    pub fn paint_color(&self, slot: u32) -> Result<Color> {
        let mut out = sys::mln_plugin_color { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe { sys::mln_plugin_evaluated_layer_paint_color(self.ptr, slot, &raw mut out) })?;
        Ok(out.into())
    }

    /// Reads a color paint property if constant, or returns `fallback` when data-driven.
    pub fn paint_color_constant_or(&self, slot: u32, fallback: Color) -> Result<Color> {
        let mut out = fallback.into();
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe {
            sys::mln_plugin_evaluated_layer_paint_color_constant_or(self.ptr, slot, fallback.into(), &raw mut out)
        })?;
        Ok(out.into())
    }

    /// Reads a constant 2-vector paint property.
    pub fn paint_vec2(&self, slot: u32) -> Result<Vec2> {
        let mut out = sys::mln_plugin_vec2 { x: 0.0, y: 0.0 };
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe { sys::mln_plugin_evaluated_layer_paint_vec2(self.ptr, slot, &raw mut out) })?;
        Ok(out.into())
    }

    /// Reads a constant geographic position paint property.
    pub fn paint_lat_lng(&self, slot: u32) -> Result<LatLng> {
        let mut out = sys::mln_lat_lng { latitude: 0.0, longitude: 0.0 };
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe { sys::mln_plugin_evaluated_layer_paint_lat_lng(self.ptr, slot, &raw mut out) })?;
        Ok(out.into())
    }

    /// Reads a constant rotation paint property in degrees.
    pub fn paint_rotation_degrees(&self, slot: u32) -> Result<f32> {
        let mut out = 0.0f32;
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe { sys::mln_plugin_evaluated_layer_paint_rotation(self.ptr, slot, &raw mut out) })?;
        Ok(out)
    }

    /// Reads a constant string (or enum label) paint property.
    pub fn paint_str(&self, slot: u32) -> Result<&'a str> {
        let mut view = sys::mln_buffer_view::empty();
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe { sys::mln_plugin_evaluated_layer_paint_string(self.ptr, slot, &raw mut view) })?;
        if view.data.is_null() || view.size == 0 {
            return Ok("");
        }
        // SAFETY: Host guarantees valid UTF-8 for `'a`.
        let bytes = unsafe { slice::from_raw_parts(view.data.cast::<u8>(), view.size) };
        core::str::from_utf8(bytes).map_err(|_| Error::native("non-UTF-8 paint string"))
    }

    /// Reads a constant enum paint property as its 0-based variant index.
    pub fn paint_enum(&self, slot: u32) -> Result<u32> {
        let mut out = 0u32;
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe { sys::mln_plugin_evaluated_layer_paint_enum(self.ptr, slot, &raw mut out) })?;
        Ok(out)
    }
}

/// Borrowed context for [`LayerInstance::evaluate`].
#[derive(Clone, Copy)]
pub struct EvaluateCx<'a> {
    ptr: *const sys::mln_plugin_evaluate_cx,
    _marker: PhantomData<&'a ()>,
}

impl<'a> EvaluateCx<'a> {
    #[must_use]
    pub fn evaluated(&self) -> EvaluatedLayer<'a> {
        // SAFETY: `self.ptr` is valid for `'a`.
        EvaluatedLayer::from_raw(unsafe { sys::mln_plugin_evaluate_cx_evaluated(self.ptr) })
    }

    /// Current frame clock offset in signed nanoseconds relative to the host's
    /// process epoch, if a frame clock is active.
    #[must_use]
    pub fn time_point_ns(&self) -> Option<i64> {
        let mut has = false;
        let mut ns = 0i64;
        // SAFETY: `self.ptr` is valid for `'a`.
        let status = unsafe { sys::mln_plugin_evaluate_cx_time_point_ns(self.ptr, &raw mut has, &raw mut ns) };
        if status == sys::MLN_STATUS_OK && has { Some(ns) } else { None }
    }
}

/// Borrowed context for [`LayerInstance::update`].
pub struct UpdateCx<'a> {
    ptr: *mut sys::mln_plugin_update_cx,
    _marker: PhantomData<&'a mut ()>,
}

impl<'a> UpdateCx<'a> {
    #[must_use]
    pub fn evaluated(&self) -> EvaluatedLayer<'a> {
        // SAFETY: `self.ptr` is valid for `'a`.
        EvaluatedLayer::from_raw(unsafe { sys::mln_plugin_update_cx_evaluated(self.ptr) })
    }

    #[must_use]
    pub fn source_max_zoom(&self) -> Option<u8> {
        let mut has = false;
        let mut z = 0u8;
        // SAFETY: `self.ptr` is valid for `'a`.
        let status = unsafe { sys::mln_plugin_update_cx_source_max_zoom(self.ptr, &raw mut has, &raw mut z) };
        if status == sys::MLN_STATUS_OK && has { Some(z) } else { None }
    }

    #[must_use]
    pub fn tile_count(&self) -> usize {
        // SAFETY: `self.ptr` is valid for `'a`.
        unsafe { sys::mln_plugin_update_cx_tile_count(self.ptr) }
    }

    #[must_use]
    pub fn tile(&self, index: usize) -> Option<Tile<'a>> {
        // SAFETY: `self.ptr` is valid for `'a`.
        let ptr = unsafe { sys::mln_plugin_update_cx_tile(self.ptr, index) };
        if ptr.is_null() { None } else { Some(Tile::from_raw(ptr)) }
    }

    pub fn pick_tiles(&mut self, tiles: &[TileId]) -> Result<()> {
        let raw: Vec<sys::mln_tile_id> = tiles.iter().copied().map(Into::into).collect();
        let ptr = if raw.is_empty() { core::ptr::null() } else { raw.as_ptr() };
        // SAFETY: `self.ptr` is valid for `'a` and `raw` lives through this call.
        check_status(unsafe { sys::mln_plugin_update_cx_pick_tiles(self.ptr, ptr, raw.len()) })
    }
}

/// Borrowed context for [`LayerInstance::create_tile_resources`].
pub struct TileCx<'a> {
    ptr: *mut sys::mln_plugin_tile_cx,
    _marker: PhantomData<&'a mut ()>,
}

impl<'a> TileCx<'a> {
    #[must_use]
    pub fn evaluated(&self) -> EvaluatedLayer<'a> {
        // SAFETY: Immutable host sub-handle valid for `'a`.
        EvaluatedLayer::from_raw(unsafe { sys::mln_plugin_tile_cx_evaluated(self.ptr) })
    }

    #[must_use]
    pub fn projection_variant(&self) -> ProjectionVariant {
        // SAFETY: `self.ptr` is valid for `'a`.
        ProjectionVariant::from_raw(unsafe { sys::mln_plugin_tile_cx_projection_variant(self.ptr) })
    }

    #[must_use]
    pub fn frame(&self) -> Frame<'a> {
        // SAFETY: Immutable host sub-handle valid for `'a`.
        Frame::from_raw(unsafe { sys::mln_plugin_tile_cx_frame(self.ptr) })
    }

    #[must_use]
    pub fn tile(&self) -> Tile<'a> {
        // SAFETY: Immutable host sub-handle valid for `'a`.
        Tile::from_raw(unsafe { sys::mln_plugin_tile_cx_tile(self.ptr) })
    }

    #[must_use]
    pub fn resources(&mut self) -> Resources<'_> {
        // SAFETY: Exclusive borrow of `self` prevents aliasing `Resources`.
        Resources::from_raw(unsafe { sys::mln_plugin_tile_cx_resources(self.ptr) })
    }
}

/// Borrowed context for [`LayerInstance::prepare`].
pub struct PrepareCx<'a, T: 'static> {
    ptr: *mut sys::mln_plugin_prepare_cx,
    _marker: PhantomData<(&'a mut (), *mut T)>,
}

impl<'a, T: 'static> PrepareCx<'a, T> {
    #[must_use]
    pub fn evaluated(&self) -> EvaluatedLayer<'a> {
        // SAFETY: Immutable host sub-handle valid for `'a`.
        EvaluatedLayer::from_raw(unsafe { sys::mln_plugin_prepare_cx_evaluated(self.ptr) })
    }

    #[must_use]
    pub fn frame(&self) -> Frame<'a> {
        // SAFETY: Immutable host sub-handle valid for `'a`.
        Frame::from_raw(unsafe { sys::mln_plugin_prepare_cx_frame(self.ptr) })
    }

    #[must_use]
    pub fn projection_variant(&self) -> ProjectionVariant {
        // SAFETY: `self.ptr` is valid for `'a`.
        ProjectionVariant::from_raw(unsafe { sys::mln_plugin_prepare_cx_projection_variant(self.ptr) })
    }

    #[must_use]
    pub fn tile_count(&self) -> usize {
        // SAFETY: `self.ptr` is valid for `'a`.
        unsafe { sys::mln_plugin_prepare_cx_tile_count(self.ptr) }
    }

    #[must_use]
    pub fn tile(&self, index: usize) -> Option<Tile<'a>> {
        // SAFETY: Immutable host sub-handle valid for `'a`.
        let ptr = unsafe { sys::mln_plugin_prepare_cx_tile(self.ptr, index) };
        if ptr.is_null() { None } else { Some(Tile::from_raw(ptr)) }
    }

    pub fn tiles(&self) -> impl Iterator<Item = Tile<'a>> + '_ {
        (0..self.tile_count()).filter_map(|i| self.tile(i))
    }

    #[must_use]
    pub fn resources(&mut self) -> Resources<'_> {
        // SAFETY: Exclusive borrow of `self` prevents aliasing `Resources`.
        Resources::from_raw(unsafe { sys::mln_plugin_prepare_cx_resources(self.ptr) })
    }

    /// Mutably borrows the tile resources for `tile_id` together with [`Resources`].
    ///
    /// Both borrows are tied to `&mut self` and point to disjoint host allocations.
    #[must_use]
    pub fn tile_resources_and_allocator(&mut self, tile_id: TileId) -> (Option<&mut T>, Resources<'_>) {
        // SAFETY: `tile_resources` points to a `Box<T>` created by our own `create_tile_resources`
        // trampoline, disjoint from `Resources`. Both borrows end when `&mut self` ends.
        let res_ptr = unsafe { sys::mln_plugin_prepare_cx_tile_resources(self.ptr, tile_id.into()) };
        let alloc_ptr = unsafe { sys::mln_plugin_prepare_cx_resources(self.ptr) };
        let tile_res = if res_ptr.is_null() { None } else { Some(unsafe { &mut *res_ptr.cast::<T>() }) };
        (tile_res, Resources::from_raw(alloc_ptr))
    }

    #[must_use]
    pub fn tile_resources_mut(&mut self, tile_id: TileId) -> Option<&mut T> {
        // SAFETY: `tile_resources` points to a `Box<T>` created by our own `create_tile_resources` trampoline.
        let res_ptr = unsafe { sys::mln_plugin_prepare_cx_tile_resources(self.ptr, tile_id.into()) };
        if res_ptr.is_null() { None } else { Some(unsafe { &mut *res_ptr.cast::<T>() }) }
    }

    #[must_use]
    pub fn take_tile_changes(&mut self, tile_id: TileId) -> TileChanges {
        // SAFETY: `self.ptr` is valid for `'a`.
        TileChanges::from_bits(unsafe { sys::mln_plugin_prepare_cx_take_tile_changes(self.ptr, tile_id.into()) })
    }

    #[must_use]
    pub fn picked_tiles(&self) -> Vec<TileId> {
        // SAFETY: `self.ptr` is valid for `'a`.
        let count = unsafe { sys::mln_plugin_prepare_cx_picked_tile_count(self.ptr) };
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let mut raw = sys::mln_tile_id { overscaled_z: 0, wrap: 0, canonical_z: 0, canonical_x: 0, canonical_y: 0 };
            if unsafe { sys::mln_plugin_prepare_cx_picked_tile(self.ptr, i, &raw mut raw) } == sys::MLN_STATUS_OK {
                out.push(raw.into());
            }
        }
        out
    }

    #[must_use]
    pub fn read_shared_target(&mut self, name: &str) -> Option<Texture> {
        // SAFETY: `self.ptr` is valid for `'a`.
        let ptr =
            unsafe { sys::mln_plugin_prepare_cx_read_shared_target(self.ptr, sys::mln_buffer_view::from_str(name)) };
        if ptr.is_null() { None } else { Some(Texture { raw: ptr }) }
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
    ptr: *const sys::mln_plugin_tile,
    _marker: PhantomData<&'a ()>,
}

impl<'a> Tile<'a> {
    fn from_raw(ptr: *const sys::mln_plugin_tile) -> Self {
        Self { ptr, _marker: PhantomData }
    }

    #[must_use]
    pub fn id(&self) -> TileId {
        let mut raw = sys::mln_tile_id { overscaled_z: 0, wrap: 0, canonical_z: 0, canonical_x: 0, canonical_y: 0 };
        // SAFETY: `self.ptr` is valid for `'a`.
        let _ = unsafe { sys::mln_plugin_tile_id(self.ptr, &raw mut raw) };
        raw.into()
    }

    #[must_use]
    pub fn draw_id(&self) -> TileId {
        let mut raw = sys::mln_tile_id { overscaled_z: 0, wrap: 0, canonical_z: 0, canonical_x: 0, canonical_y: 0 };
        // SAFETY: `self.ptr` is valid for `'a`.
        let _ = unsafe { sys::mln_plugin_tile_draw_id(self.ptr, &raw mut raw) };
        raw.into()
    }

    #[must_use]
    pub fn render_passes(&self) -> RenderPasses {
        // SAFETY: `self.ptr` is valid for `'a`.
        RenderPasses::from_bits(unsafe { sys::mln_plugin_tile_render_passes(self.ptr) })
    }

    #[must_use]
    pub fn has_data_for_pass(&self, pass: RenderPasses) -> bool {
        // SAFETY: `self.ptr` is valid for `'a`.
        unsafe { sys::mln_plugin_tile_has_data_for_pass(self.ptr, pass.bits()) }
    }

    #[must_use]
    pub fn geometry(&self) -> Option<TileGeometry<'a>> {
        // SAFETY: `self.ptr` is valid for `'a`.
        let ptr = unsafe { sys::mln_plugin_tile_geometry_data(self.ptr) };
        if ptr.is_null() { None } else { Some(TileGeometry::from_raw(ptr)) }
    }

    #[must_use]
    pub fn geometry_vertices(&self, stream_index: usize) -> Option<VertexBuffer> {
        // SAFETY: `self.ptr` is valid for `'a`.
        let ptr = unsafe { sys::mln_plugin_tile_geometry_vertices(self.ptr, stream_index) };
        if ptr.is_null() { None } else { Some(VertexBuffer { raw: ptr }) }
    }

    #[must_use]
    pub fn geometry_indexes(&self, stream_index: usize) -> Option<IndexBuffer> {
        // SAFETY: `self.ptr` is valid for `'a`.
        let ptr = unsafe { sys::mln_plugin_tile_geometry_indexes(self.ptr, stream_index) };
        if ptr.is_null() { None } else { Some(IndexBuffer { raw: ptr }) }
    }

    #[must_use]
    pub fn paint_attributes(&self, res: &mut Resources<'_>, evaluated: EvaluatedLayer<'_>) -> Option<PaintAttributes> {
        // SAFETY: All pointers are valid for the call.
        let ptr = unsafe { sys::mln_plugin_tile_paint_attributes(self.ptr, res.ptr, evaluated.ptr) };
        if ptr.is_null() { None } else { Some(PaintAttributes { raw: ptr }) }
    }

    #[must_use]
    pub fn raster_info(&self) -> Option<RasterTileInfo<'a>> {
        let mut raw = sys::mln_plugin_raster_tile_info {
            size: size_of::<sys::mln_plugin_raster_tile_info>() as u32,
            image_id: 0,
            width: 0,
            height: 0,
            pixels: sys::mln_buffer_view::empty(),
        };
        // SAFETY: `self.ptr` is valid for `'a`.
        let status = unsafe { sys::mln_plugin_tile_raster_info(self.ptr, &raw mut raw) };
        if status != sys::MLN_STATUS_OK {
            return None;
        }
        let pixels = if raw.pixels.data.is_null() || raw.pixels.size == 0 {
            &[]
        } else {
            // SAFETY: Host keeps raster pixels alive for `'a`.
            unsafe { slice::from_raw_parts(raw.pixels.data.cast::<u8>(), raw.pixels.size) }
        };
        Some(RasterTileInfo { image_id: raw.image_id, width: raw.width, height: raw.height, pixels })
    }
}

/// Borrowed worker-built tile geometry handle.
#[derive(Clone, Copy)]
pub struct TileGeometry<'a> {
    ptr: *const sys::mln_plugin_tile_geometry,
    _marker: PhantomData<&'a ()>,
}

impl<'a> TileGeometry<'a> {
    fn from_raw(ptr: *const sys::mln_plugin_tile_geometry) -> Self {
        Self { ptr, _marker: PhantomData }
    }

    #[must_use]
    pub fn vertex_stream_count(&self) -> usize {
        // SAFETY: `self.ptr` is valid for `'a`.
        unsafe { sys::mln_plugin_tile_geometry_vertex_stream_count(self.ptr) }
    }

    #[must_use]
    pub fn vertex_count(&self, stream_index: usize) -> usize {
        // SAFETY: `self.ptr` is valid for `'a`.
        unsafe { sys::mln_plugin_tile_geometry_vertex_count(self.ptr, stream_index) }
    }

    #[must_use]
    pub fn vertex_stride(&self, stream_index: usize) -> u32 {
        // SAFETY: `self.ptr` is valid for `'a`.
        unsafe { sys::mln_plugin_tile_geometry_vertex_stride(self.ptr, stream_index) }
    }

    #[must_use]
    pub fn index_stream_count(&self) -> usize {
        // SAFETY: `self.ptr` is valid for `'a`.
        unsafe { sys::mln_plugin_tile_geometry_index_stream_count(self.ptr) }
    }

    #[must_use]
    pub fn index_count(&self, stream_index: usize) -> usize {
        // SAFETY: `self.ptr` is valid for `'a`.
        unsafe { sys::mln_plugin_tile_geometry_index_count(self.ptr, stream_index) }
    }

    #[must_use]
    pub fn draw_ranges(&self) -> &'a [DrawRange] {
        let mut ptr: *const sys::mln_plugin_draw_range = core::ptr::null();
        let mut count = 0usize;
        // SAFETY: `self.ptr` is valid for `'a`; `DrawRange` is `#[repr(C)]` matching `mln_plugin_draw_range`.
        let status = unsafe { sys::mln_plugin_tile_geometry_draw_ranges(self.ptr, &raw mut ptr, &raw mut count) };
        if status != sys::MLN_STATUS_OK || ptr.is_null() || count == 0 {
            return &[];
        }
        unsafe { slice::from_raw_parts(ptr.cast::<DrawRange>(), count) }
    }

    #[must_use]
    pub fn metadata(&self) -> &'a [u8] {
        let mut view = sys::mln_buffer_view::empty();
        // SAFETY: `self.ptr` is valid for `'a`.
        let status = unsafe { sys::mln_plugin_tile_geometry_metadata(self.ptr, &raw mut view) };
        if status != sys::MLN_STATUS_OK || view.data.is_null() || view.size == 0 {
            return &[];
        }
        unsafe { slice::from_raw_parts(view.data.cast::<u8>(), view.size) }
    }

    #[must_use]
    pub fn max_elevation(&self) -> f32 {
        // SAFETY: `self.ptr` is valid for `'a`.
        unsafe { sys::mln_plugin_tile_geometry_max_elevation(self.ptr) }
    }

    #[must_use]
    pub fn binder_interpolation_factor(&self, layer_id: &str, paint_slot: u32, zoom: f32) -> f32 {
        // SAFETY: `self.ptr` is valid for `'a`.
        unsafe {
            sys::mln_plugin_tile_geometry_binder_interpolation_factor(
                self.ptr,
                sys::mln_buffer_view::from_str(layer_id),
                paint_slot,
                zoom,
            )
        }
    }

    #[must_use]
    pub fn binder_statistics_max_f32(&self, layer_id: &str, paint_slot: u32) -> Option<f32> {
        let mut has = false;
        let mut max = 0.0f32;
        // SAFETY: `self.ptr` is valid for `'a`.
        let status = unsafe {
            sys::mln_plugin_tile_geometry_binder_statistics_max_f32(
                self.ptr,
                sys::mln_buffer_view::from_str(layer_id),
                paint_slot,
                &raw mut has,
                &raw mut max,
            )
        };
        if status == sys::MLN_STATUS_OK && has { Some(max) } else { None }
    }
}

/// Information about the currently loaded feature inside [`TileBuildCx`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadedFeatureInfo {
    pub feature_index: usize,
    pub feature_type: FeatureType,
    pub ring_count: usize,
}

/// Tile-worker layout context passed to [`LayerPlugin::build_tile_geometry`].
pub struct TileBuildCx<'a> {
    ptr: *mut sys::mln_plugin_tile_build_cx,
    _marker: PhantomData<&'a mut ()>,
}

impl<'a> TileBuildCx<'a> {
    #[must_use]
    pub fn tile_id(&self) -> TileId {
        let mut raw = sys::mln_tile_id { overscaled_z: 0, wrap: 0, canonical_z: 0, canonical_x: 0, canonical_y: 0 };
        // SAFETY: `self.ptr` is valid for `'a`.
        let _ = unsafe { sys::mln_plugin_tile_build_cx_tile_id(self.ptr, &raw mut raw) };
        raw.into()
    }

    /// Tile layout zoom level (`tile_id().overscaled_z as f64`).
    #[must_use]
    pub fn zoom(&self) -> f64 {
        // SAFETY: `self.ptr` is valid for `'a`.
        unsafe { sys::mln_plugin_tile_build_cx_zoom(self.ptr) }
    }

    #[must_use]
    pub fn mode(&self) -> MapMode {
        // SAFETY: `self.ptr` is valid for `'a`.
        MapMode::from_raw(unsafe { sys::mln_plugin_tile_build_cx_mode(self.ptr) })
    }

    #[must_use]
    pub fn pixel_ratio(&self) -> f32 {
        // SAFETY: `self.ptr` is valid for `'a`.
        unsafe { sys::mln_plugin_tile_build_cx_pixel_ratio(self.ptr) }
    }

    #[must_use]
    pub fn first_load(&self) -> bool {
        // SAFETY: `self.ptr` is valid for `'a`.
        unsafe { sys::mln_plugin_tile_build_cx_first_load(self.ptr) }
    }

    #[must_use]
    pub fn layer_count(&self) -> usize {
        // SAFETY: `self.ptr` is valid for `'a`.
        unsafe { sys::mln_plugin_tile_build_cx_layer_count(self.ptr) }
    }

    #[must_use]
    pub fn layer(&self, index: usize) -> Option<EvaluatedLayer<'a>> {
        // SAFETY: `self.ptr` is valid for `'a`.
        let ptr = unsafe { sys::mln_plugin_tile_build_cx_layer(self.ptr, index) };
        if ptr.is_null() { None } else { Some(EvaluatedLayer::from_raw(ptr)) }
    }

    /// Evaluates float layout property `layout_slot` of layer `layer_index`.
    pub fn eval_layout_f32(&self, layer_index: usize, layout_slot: u32, for_current_feature: bool) -> Result<f32> {
        let mut out = 0.0f32;
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe {
            sys::mln_plugin_tile_build_cx_eval_layout_f32(
                self.ptr,
                layer_index,
                layout_slot,
                for_current_feature,
                &raw mut out,
            )
        })?;
        Ok(out)
    }

    /// Evaluates bool layout property `layout_slot` of layer `layer_index`.
    pub fn eval_layout_bool(&self, layer_index: usize, layout_slot: u32, for_current_feature: bool) -> Result<bool> {
        let mut out = false;
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe {
            sys::mln_plugin_tile_build_cx_eval_layout_bool(
                self.ptr,
                layer_index,
                layout_slot,
                for_current_feature,
                &raw mut out,
            )
        })?;
        Ok(out)
    }

    /// Evaluates color layout property `layout_slot` of layer `layer_index`.
    pub fn eval_layout_color(&self, layer_index: usize, layout_slot: u32, for_current_feature: bool) -> Result<Color> {
        let mut out = sys::mln_plugin_color { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe {
            sys::mln_plugin_tile_build_cx_eval_layout_color(
                self.ptr,
                layer_index,
                layout_slot,
                for_current_feature,
                &raw mut out,
            )
        })?;
        Ok(out.into())
    }

    /// Evaluates 2-vector layout property `layout_slot` of layer `layer_index`.
    pub fn eval_layout_vec2(&self, layer_index: usize, layout_slot: u32, for_current_feature: bool) -> Result<Vec2> {
        let mut out = sys::mln_plugin_vec2 { x: 0.0, y: 0.0 };
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe {
            sys::mln_plugin_tile_build_cx_eval_layout_vec2(
                self.ptr,
                layer_index,
                layout_slot,
                for_current_feature,
                &raw mut out,
            )
        })?;
        Ok(out.into())
    }

    /// Evaluates geographic coordinate layout property `layout_slot` of layer `layer_index`.
    pub fn eval_layout_lat_lng(
        &self,
        layer_index: usize,
        layout_slot: u32,
        for_current_feature: bool,
    ) -> Result<LatLng> {
        let mut out = sys::mln_lat_lng { latitude: 0.0, longitude: 0.0 };
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe {
            sys::mln_plugin_tile_build_cx_eval_layout_lat_lng(
                self.ptr,
                layer_index,
                layout_slot,
                for_current_feature,
                &raw mut out,
            )
        })?;
        Ok(out.into())
    }

    /// Evaluates rotation layout property `layout_slot` of layer `layer_index` in degrees.
    pub fn eval_layout_rotation_degrees(
        &self,
        layer_index: usize,
        layout_slot: u32,
        for_current_feature: bool,
    ) -> Result<f32> {
        let mut out = 0.0f32;
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe {
            sys::mln_plugin_tile_build_cx_eval_layout_rotation(
                self.ptr,
                layer_index,
                layout_slot,
                for_current_feature,
                &raw mut out,
            )
        })?;
        Ok(out)
    }

    /// Evaluates string layout property `layout_slot` of layer `layer_index`.
    ///
    /// Takes `&mut self` so the returned slice cannot outlive the next call
    /// that overwrites the host's per-context scratch buffer.
    pub fn eval_layout_str(&mut self, layer_index: usize, layout_slot: u32, for_current_feature: bool) -> Result<&str> {
        let mut view = sys::mln_buffer_view::empty();
        // SAFETY: Exclusive `&mut self` borrow prevents aliasing the host scratch buffer.
        check_status(unsafe {
            sys::mln_plugin_tile_build_cx_eval_layout_string(
                self.ptr,
                layer_index,
                layout_slot,
                for_current_feature,
                &raw mut view,
            )
        })?;
        if view.data.is_null() || view.size == 0 {
            return Ok("");
        }
        // SAFETY: Host guarantees valid UTF-8 until the next `eval_layout_str` call.
        let bytes = unsafe { slice::from_raw_parts(view.data.cast::<u8>(), view.size) };
        core::str::from_utf8(bytes).map_err(|_| Error::native("non-UTF-8 layout string"))
    }

    /// Evaluates enum layout property `layout_slot` of layer `layer_index` as a 0-based variant index.
    pub fn eval_layout_enum(&self, layer_index: usize, layout_slot: u32, for_current_feature: bool) -> Result<u32> {
        let mut out = 0u32;
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe {
            sys::mln_plugin_tile_build_cx_eval_layout_enum(
                self.ptr,
                layer_index,
                layout_slot,
                for_current_feature,
                &raw mut out,
            )
        })?;
        Ok(out)
    }

    #[must_use]
    pub fn feature_count(&self) -> usize {
        // SAFETY: `self.ptr` is valid for `'a`.
        unsafe { sys::mln_plugin_tile_build_cx_feature_count(self.ptr) }
    }

    /// Loads `selected_index` as the active feature for ring inspection,
    /// binder population, layout evaluation, and query indexing.
    pub fn load_feature(&mut self, selected_index: usize) -> Result<LoadedFeatureInfo> {
        let mut feature_index = 0usize;
        let mut feature_type = sys::MLN_PLUGIN_FEATURE_TYPE_UNKNOWN;
        let mut ring_count = 0usize;
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe {
            sys::mln_plugin_tile_build_cx_load_feature(
                self.ptr,
                selected_index,
                &raw mut feature_index,
                &raw mut feature_type,
                &raw mut ring_count,
            )
        })?;
        Ok(LoadedFeatureInfo { feature_index, feature_type: FeatureType::from_raw(feature_type), ring_count })
    }

    /// Returns the tile-space points of `ring_index` in the currently loaded feature.
    ///
    /// Borrowed from `&self` so a subsequent `load_feature(&mut self)` cannot
    /// invalidate the returned slice.
    #[must_use]
    pub fn feature_ring(&self, ring_index: usize) -> Option<&[PointI16]> {
        let mut ptr: *const sys::mln_plugin_point_i16 = core::ptr::null();
        let mut count = 0usize;
        // SAFETY: `self.ptr` is valid and `PointI16` matches `mln_plugin_point_i16`.
        let status =
            unsafe { sys::mln_plugin_tile_build_cx_feature_ring(self.ptr, ring_index, &raw mut ptr, &raw mut count) };
        if status != sys::MLN_STATUS_OK {
            return None;
        }
        if ptr.is_null() || count == 0 {
            return Some(&[]);
        }
        Some(unsafe { slice::from_raw_parts(ptr.cast::<PointI16>(), count) })
    }

    /// Populates all layer paint property binders for the currently loaded feature.
    pub fn populate_binders(&mut self, vertex_count: usize) -> Result<()> {
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe { sys::mln_plugin_tile_build_cx_populate_binders(self.ptr, vertex_count) })
    }

    /// Inserts the currently loaded feature into the tile's query index.
    pub fn index_current_feature(&mut self) -> Result<()> {
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe { sys::mln_plugin_tile_build_cx_index_current_feature(self.ptr) })
    }
}

/// Output builder passed to [`LayerPlugin::build_tile_geometry`].
pub struct TileGeometryBuilder<'a> {
    ptr: *mut sys::mln_plugin_tile_geometry_builder,
    _marker: PhantomData<&'a mut ()>,
}

impl TileGeometryBuilder<'_> {
    pub fn add_vertices(&mut self, bytes: &[u8], vertex_count: usize, stride: u32) -> Result<usize> {
        let mut stream_index = 0usize;
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe {
            sys::mln_plugin_tile_geometry_builder_add_vertices(
                self.ptr,
                sys::mln_buffer_view::from_bytes(bytes),
                vertex_count,
                stride,
                &raw mut stream_index,
            )
        })?;
        Ok(stream_index)
    }

    pub fn add_indexes(&mut self, indexes: &[u16]) -> Result<usize> {
        let mut stream_index = 0usize;
        let ptr = if indexes.is_empty() { core::ptr::null() } else { indexes.as_ptr() };
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe {
            sys::mln_plugin_tile_geometry_builder_add_indexes(self.ptr, ptr, indexes.len(), &raw mut stream_index)
        })?;
        Ok(stream_index)
    }

    pub fn add_draw_range(&mut self, range: DrawRange) -> Result<()> {
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe { sys::mln_plugin_tile_geometry_builder_add_draw_range(self.ptr, range.into()) })
    }

    pub fn set_metadata(&mut self, bytes: &[u8]) -> Result<()> {
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe {
            sys::mln_plugin_tile_geometry_builder_set_metadata(self.ptr, sys::mln_buffer_view::from_bytes(bytes))
        })
    }

    pub fn set_max_elevation(&mut self, max_elevation: f32) -> Result<()> {
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe { sys::mln_plugin_tile_geometry_builder_set_max_elevation(self.ptr, max_elevation) })
    }
}

/// Borrowed per-frame read-only state (viewport, ground, tile projection).
#[derive(Clone, Copy)]
pub struct Frame<'a> {
    ptr: *const sys::mln_plugin_frame,
    _marker: PhantomData<&'a ()>,
}

impl<'a> Frame<'a> {
    fn from_raw(ptr: *const sys::mln_plugin_frame) -> Self {
        Self { ptr, _marker: PhantomData }
    }

    #[must_use]
    pub fn info(&self) -> FrameInfo {
        let mut raw = sys::mln_plugin_frame_info {
            size: size_of::<sys::mln_plugin_frame_info>() as u32,
            width: 0,
            height: 0,
            pixel_ratio: 1.0,
            pixel_scale: 1.0,
            pixels_to_gl_units: [0.0; 2],
            camera_moving: false,
            terrain: false,
            composites_with_frame_depth: false,
            drape_lit: false,
            has_ground: false,
            has_time_point: false,
            time_point_ns: 0,
        };
        // SAFETY: `self.ptr` is valid for `'a`.
        let _ = unsafe { sys::mln_plugin_frame_info_get(self.ptr, &raw mut raw) };
        FrameInfo::from(raw)
    }

    #[must_use]
    pub fn view(&self) -> View<'a> {
        // SAFETY: `self.ptr` is valid for `'a`.
        View::from_raw(unsafe { sys::mln_plugin_frame_view(self.ptr) })
    }

    pub fn tile_projection(&self, tile_id: TileId, transform: TileTransform) -> Result<ProjectionUbo> {
        let raw_tf = transform.to_raw();
        let mut ubo = sys::mln_plugin_projection_ubo {
            matrix: [0.0; 16],
            fallback_matrix: [0.0; 16],
            tile_mercator_coords: [0.0; 4],
            clipping_plane: [0.0; 4],
            projection_transition: 0.0,
            depth_offset: 0.0,
            translate: [0.0; 2],
            anchor: [0.0; 4],
            anchor_angles: [0.0; 4],
        };
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe {
            sys::mln_plugin_frame_tile_projection(self.ptr, tile_id.into(), &raw const raw_tf, &raw mut ubo)
        })?;
        Ok(ubo)
    }

    #[must_use]
    pub fn ground_height(&self, tile_id: TileId, x: f32, y: f32) -> f32 {
        // SAFETY: `self.ptr` is valid for `'a`.
        unsafe { sys::mln_plugin_frame_ground_height(self.ptr, tile_id.into(), x, y) }
    }

    #[must_use]
    pub fn ground_depth_texture(&self) -> Option<Texture> {
        // SAFETY: `self.ptr` is valid for `'a`.
        let ptr = unsafe { sys::mln_plugin_frame_ground_depth_texture(self.ptr) };
        if ptr.is_null() { None } else { Some(Texture { raw: ptr }) }
    }
}

/// Borrowed camera/projection view handle.
#[derive(Clone, Copy)]
pub struct View<'a> {
    ptr: *const sys::mln_plugin_view,
    _marker: PhantomData<&'a ()>,
}

impl View<'_> {
    fn from_raw(ptr: *const sys::mln_plugin_view) -> Self {
        Self { ptr, _marker: PhantomData }
    }

    #[must_use]
    pub fn info(&self) -> ViewInfo {
        let mut raw = sys::mln_plugin_view_info {
            size: size_of::<sys::mln_plugin_view_info>() as u32,
            width: 0,
            height: 0,
            zoom: 0.0,
            integer_zoom: 0,
            angle_rad: 0.0,
            pitch_rad: 0.0,
            camera_to_center_distance: 0.0,
            is_globe: false,
            world_wraps: false,
        };
        // SAFETY: `self.ptr` is valid for `'a`.
        let _ = unsafe { sys::mln_plugin_view_info_get(self.ptr, &raw mut raw) };
        ViewInfo::from(raw)
    }

    pub fn world_from_lat_lng(&self, lat_lng: LatLng) -> Result<(f64, f64)> {
        let mut x = 0.0f64;
        let mut y = 0.0f64;
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe {
            sys::mln_plugin_view_world_from_lat_lng(self.ptr, lat_lng.into(), &raw mut x, &raw mut y)
        })?;
        Ok((x, y))
    }

    pub fn lat_lng_near_center(&self, lat_lng: LatLng) -> Result<LatLng> {
        let mut out = sys::mln_lat_lng { latitude: 0.0, longitude: 0.0 };
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe { sys::mln_plugin_view_lat_lng_near_center(self.ptr, lat_lng.into(), &raw mut out) })?;
        Ok(out.into())
    }

    #[must_use]
    pub fn ground_meters_per_world_unit_at(&self, lat_lng: LatLng) -> f64 {
        // SAFETY: `self.ptr` is valid for `'a`.
        unsafe { sys::mln_plugin_view_ground_meters_per_world_unit_at(self.ptr, lat_lng.into()) }
    }

    pub fn world_copies(&self) -> Result<Vec<i16>> {
        let mut stack = [0i16; 16];
        let mut count = 0usize;
        // SAFETY: `self.ptr` is valid for `'a` and `stack` holds 16 elements.
        check_status(unsafe {
            sys::mln_plugin_view_world_copies(self.ptr, stack.as_mut_ptr(), stack.len(), &raw mut count)
        })?;
        if count <= stack.len() {
            return Ok(stack[..count].to_vec());
        }
        let mut buf = vec![0i16; count];
        check_status(unsafe {
            sys::mln_plugin_view_world_copies(self.ptr, buf.as_mut_ptr(), buf.len(), &raw mut count)
        })?;
        buf.truncate(count);
        Ok(buf)
    }

    pub fn project_tile_point(&self, tile_id: TileId, x: f64, y: f64, elevation_m: f64) -> Result<ProjectedPoint> {
        let mut out = sys::mln_plugin_projected_point {
            clip_x: 0.0,
            clip_y: 0.0,
            signed_distance_from_camera: 0.0,
            occluded: false,
        };
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe {
            sys::mln_plugin_view_project_tile_point(self.ptr, tile_id.into(), x, y, elevation_m, &raw mut out)
        })?;
        Ok(out.into())
    }

    #[must_use]
    pub fn map_aligned_scale_at(&self, tile_id: TileId, x: f64, y: f64) -> f64 {
        // SAFETY: `self.ptr` is valid for `'a`.
        unsafe { sys::mln_plugin_view_map_aligned_scale_at(self.ptr, tile_id.into(), x, y) }
    }

    #[must_use]
    pub fn globe_extrude_scale(&self, tile_id: TileId) -> f32 {
        // SAFETY: `self.ptr` is valid for `'a`.
        unsafe { sys::mln_plugin_view_globe_extrude_scale(self.ptr, tile_id.into()) }
    }

    pub fn tile_unit_translation(&self, tile_id: TileId, translate: Vec2, anchor: Alignment) -> Result<Vec2> {
        let mut x = 0.0f32;
        let mut y = 0.0f32;
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe {
            sys::mln_plugin_view_tile_unit_translation(
                self.ptr,
                tile_id.into(),
                translate.x,
                translate.y,
                anchor.to_raw(),
                &raw mut x,
                &raw mut y,
            )
        })?;
        Ok(Vec2::new(x, y))
    }
}

/// Borrowed GPU resource allocator valid during `create_tile_resources` and `prepare`.
pub struct Resources<'a> {
    ptr: *mut sys::mln_plugin_resources,
    _marker: PhantomData<&'a mut ()>,
}

impl Resources<'_> {
    fn from_raw(ptr: *mut sys::mln_plugin_resources) -> Self {
        Self { ptr, _marker: PhantomData }
    }

    pub fn create_vertices(&mut self, bytes: &[u8], vertex_count: usize, stride: u32) -> Result<VertexBuffer> {
        let mut raw: *mut sys::mln_plugin_vertex_buffer = core::ptr::null_mut();
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe {
            sys::mln_plugin_resources_create_vertices(
                self.ptr,
                sys::mln_buffer_view::from_bytes(bytes),
                vertex_count,
                stride,
                &raw mut raw,
            )
        })?;
        Ok(VertexBuffer { raw })
    }

    pub fn create_dynamic_vertices(&mut self, bytes: &[u8], vertex_count: usize, stride: u32) -> Result<VertexBuffer> {
        let mut raw: *mut sys::mln_plugin_vertex_buffer = core::ptr::null_mut();
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe {
            sys::mln_plugin_resources_create_dynamic_vertices(
                self.ptr,
                sys::mln_buffer_view::from_bytes(bytes),
                vertex_count,
                stride,
                &raw mut raw,
            )
        })?;
        Ok(VertexBuffer { raw })
    }

    #[must_use]
    pub fn update_vertices(&mut self, buffer: &VertexBuffer, bytes: &[u8]) -> bool {
        // SAFETY: `self.ptr` and `buffer.raw` are valid handles.
        unsafe {
            sys::mln_plugin_resources_update_vertices(
                self.ptr,
                buffer.as_raw(),
                sys::mln_buffer_view::from_bytes(bytes),
            )
        }
    }

    pub fn create_indexes(&mut self, indexes: &[u16]) -> Result<IndexBuffer> {
        let mut raw: *mut sys::mln_plugin_index_buffer = core::ptr::null_mut();
        let ptr = if indexes.is_empty() { core::ptr::null() } else { indexes.as_ptr() };
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe { sys::mln_plugin_resources_create_indexes(self.ptr, ptr, indexes.len(), &raw mut raw) })?;
        Ok(IndexBuffer { raw })
    }

    pub fn quad_indexes(&mut self) -> Result<IndexBuffer> {
        let mut raw: *mut sys::mln_plugin_index_buffer = core::ptr::null_mut();
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe { sys::mln_plugin_resources_quad_indexes(self.ptr, &raw mut raw) })?;
        Ok(IndexBuffer { raw })
    }

    pub fn create_texture(&mut self, format: TextureFormat, sampler: SamplerState) -> Result<Texture> {
        let mut raw: *mut sys::mln_plugin_texture = core::ptr::null_mut();
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe {
            sys::mln_plugin_resources_create_texture(self.ptr, format.to_raw(), sampler.to_raw(), &raw mut raw)
        })?;
        Ok(Texture { raw })
    }

    pub fn write_texture(&mut self, texture: &Texture, data: &[u8], width: u32, height: u32) -> Result<()> {
        // SAFETY: `self.ptr` and `texture.raw` are valid handles.
        check_status(unsafe {
            sys::mln_plugin_resources_write_texture(
                self.ptr,
                texture.as_raw(),
                sys::mln_buffer_view::from_bytes(data),
                width,
                height,
            )
        })
    }

    pub fn create_target(
        &mut self,
        width: u32,
        height: u32,
        channel_type: TextureChannelType,
        clear_color: Color,
    ) -> Result<Target> {
        let mut raw: *mut sys::mln_plugin_target = core::ptr::null_mut();
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe {
            sys::mln_plugin_resources_create_target(
                self.ptr,
                width,
                height,
                channel_type.to_raw(),
                clear_color.into(),
                &raw mut raw,
            )
        })?;
        Ok(Target { raw })
    }

    pub fn create_mesh(&mut self, desc: &MeshDesc<'_>) -> Result<Mesh> {
        let extra_defines: Vec<sys::mln_buffer_view> =
            desc.extra_defines.iter().map(|s| sys::mln_buffer_view::from_str(s)).collect();

        let mut vb_attrs: Vec<Vec<sys::mln_plugin_vertex_attribute>> = Vec::with_capacity(desc.vertex_bindings.len());
        let mut vb_raw: Vec<sys::mln_plugin_vertex_binding> = Vec::with_capacity(desc.vertex_bindings.len());
        for b in desc.vertex_bindings {
            let attrs: Vec<sys::mln_plugin_vertex_attribute> = b
                .attributes
                .iter()
                .map(|a| sys::mln_plugin_vertex_attribute {
                    name: sys::mln_buffer_view::from_str(a.name),
                    format: a.format.to_raw(),
                    offset: a.offset,
                })
                .collect();
            vb_attrs.push(attrs);
        }
        for (b, attrs) in desc.vertex_bindings.iter().zip(vb_attrs.iter()) {
            vb_raw.push(sys::mln_plugin_vertex_binding {
                buffer: b.buffer.as_raw(),
                stride: b.stride,
                first_vertex: b.first_vertex,
                attributes: if attrs.is_empty() { core::ptr::null() } else { attrs.as_ptr() },
                attribute_count: attrs.len(),
            });
        }

        let mut ib_attrs: Vec<Vec<sys::mln_plugin_vertex_attribute>> = Vec::with_capacity(desc.instance_bindings.len());
        let mut ib_raw: Vec<sys::mln_plugin_vertex_binding> = Vec::with_capacity(desc.instance_bindings.len());
        for b in desc.instance_bindings {
            let attrs: Vec<sys::mln_plugin_vertex_attribute> = b
                .attributes
                .iter()
                .map(|a| sys::mln_plugin_vertex_attribute {
                    name: sys::mln_buffer_view::from_str(a.name),
                    format: a.format.to_raw(),
                    offset: a.offset,
                })
                .collect();
            ib_attrs.push(attrs);
        }
        for (b, attrs) in desc.instance_bindings.iter().zip(ib_attrs.iter()) {
            ib_raw.push(sys::mln_plugin_vertex_binding {
                buffer: b.buffer.as_raw(),
                stride: b.stride,
                first_vertex: b.first_vertex,
                attributes: if attrs.is_empty() { core::ptr::null() } else { attrs.as_ptr() },
                attribute_count: attrs.len(),
            });
        }

        let textures: Vec<*const sys::mln_plugin_texture> =
            desc.textures.iter().map(|t| t.map_or(core::ptr::null(), Texture::as_raw)).collect();

        let (draw_mode_type, draw_mode_size) = desc.draw_mode.to_raw();
        let raw_desc = sys::mln_plugin_mesh_desc {
            size: size_of::<sys::mln_plugin_mesh_desc>() as u32,
            program: desc.program.raw(),
            projection_variant: desc.projection_variant.to_raw(),
            extra_defines: if extra_defines.is_empty() { core::ptr::null() } else { extra_defines.as_ptr() },
            extra_define_count: extra_defines.len(),
            paint_attributes: desc.paint_attributes.map_or(core::ptr::null(), PaintAttributes::as_raw),
            color_mode: desc.color_mode.to_raw(),
            cull_face_mode: desc.cull_face_mode.to_raw(),
            draw_mode_type,
            draw_mode_size,
            vertex_bindings: if vb_raw.is_empty() { core::ptr::null() } else { vb_raw.as_ptr() },
            vertex_binding_count: vb_raw.len(),
            vertex_count: desc.vertex_count,
            instance_bindings: if ib_raw.is_empty() { core::ptr::null() } else { ib_raw.as_ptr() },
            instance_binding_count: ib_raw.len(),
            indexes: desc.indexes.map_or(core::ptr::null(), IndexBuffer::as_raw),
            // SAFETY: `DrawRange` is `#[repr(C)]` matching `mln_plugin_draw_range`.
            ranges: if desc.ranges.is_empty() { core::ptr::null() } else { desc.ranges.as_ptr().cast() },
            range_count: desc.ranges.len(),
            textures: if textures.is_empty() { core::ptr::null() } else { textures.as_ptr() },
            texture_count: textures.len(),
        };
        let mut raw_mesh: *mut sys::mln_plugin_mesh = core::ptr::null_mut();
        // SAFETY: All temporary buffers live through this call.
        check_status(unsafe {
            sys::mln_plugin_resources_create_mesh(self.ptr, &raw const raw_desc, &raw mut raw_mesh)
        })?;
        Ok(Mesh { raw: raw_mesh })
    }
}

/// Borrowed draw collector passed to [`LayerInstance::prepare`].
pub struct Draws<'a> {
    ptr: *mut sys::mln_plugin_draws,
    _marker: PhantomData<&'a mut ()>,
}

impl Draws<'_> {
    /// Returns the main framebuffer draw group.
    #[must_use]
    pub fn main(&mut self) -> DrawGroup<'_> {
        // SAFETY: Exclusive borrow of `self`.
        DrawGroup { ptr: unsafe { sys::mln_plugin_draws_main(self.ptr) }, _marker: PhantomData }
    }

    /// Returns a draw group rendering into offscreen `target`.
    #[must_use]
    pub fn target(&mut self, target: &Target) -> DrawGroup<'_> {
        // SAFETY: Exclusive borrow of `self` and valid `target`.
        DrawGroup { ptr: unsafe { sys::mln_plugin_draws_target(self.ptr, target.raw) }, _marker: PhantomData }
    }

    /// Requests raw backend GPU commands at `at` during the current frame,
    /// delivered to [`LayerInstance::lend`].
    pub fn lend(&mut self, at: LendAt) -> Result<()> {
        // SAFETY: Exclusive borrow of `self`.
        check_status(unsafe { sys::mln_plugin_draws_lend(self.ptr, at.to_raw()) })
    }
}

// ---------------------------------------------------------------------------
// Raw backend GPU command lending (`Draws::lend` + `AfterGpu`)
// ---------------------------------------------------------------------------

/// Owned renderer-thread handle for scheduling callbacks once the GPU finishes
/// the renderer's work or loses its graphics objects.
///
/// Clone an [`AfterGpuRef`] inside [`LayerInstance::lend`] to retain it (for
/// example, to destroy raw backend GPU resources inside `Drop` of a
/// [`LayerInstance`]).
#[derive(Debug)]
pub struct AfterGpu {
    raw: *mut sys::mln_plugin_after_gpu,
}

impl AfterGpu {
    /// Schedules `callback` to run on the session's graphics thread once the
    /// GPU finishes the renderer's work so far (`GpuEnd::Completed`), or once
    /// the renderer's graphics objects are lost (`GpuEnd::ContextLost`).
    pub fn push<F>(&self, callback: F) -> Result<()>
    where
        F: FnOnce(GpuEnd) + Send + 'static,
    {
        push_after_gpu(self.raw.cast_const(), callback)
    }

    /// Returns the underlying raw pointer.
    #[must_use]
    pub const fn as_raw(&self) -> *const sys::mln_plugin_after_gpu {
        self.raw.cast_const()
    }
}

impl Clone for AfterGpu {
    fn clone(&self) -> Self {
        if self.raw.is_null() {
            return Self { raw: core::ptr::null_mut() };
        }
        // SAFETY: `self.raw` is a valid owned `mln_plugin_after_gpu*`.
        let cloned = unsafe { sys::mln_plugin_after_gpu_clone(self.raw.cast_const()) };
        Self { raw: cloned }
    }
}

impl Drop for AfterGpu {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: Exclusively owned handle returned by `mln_plugin_after_gpu_clone`.
            unsafe { sys::mln_plugin_after_gpu_release(self.raw) };
        }
    }
}

/// Borrowed after-GPU queue passed inside [`LendParameters`].
#[derive(Clone, Copy, Debug)]
pub struct AfterGpuRef<'a> {
    ptr: *const sys::mln_plugin_after_gpu,
    _marker: PhantomData<&'a ()>,
}

impl AfterGpuRef<'_> {
    /// Clones this queue into an owned [`AfterGpu`] handle for renderer-thread retention.
    pub fn clone_handle(self) -> Result<AfterGpu> {
        if self.ptr.is_null() {
            return Err(Error::invalid_argument("after_gpu pointer is null"));
        }
        // SAFETY: `self.ptr` is valid for `'a`.
        let raw = unsafe { sys::mln_plugin_after_gpu_clone(self.ptr) };
        if raw.is_null() {
            return Err(Error::native("mln_plugin_after_gpu_clone returned null"));
        }
        Ok(AfterGpu { raw })
    }

    /// Schedules `callback` to run once the GPU finishes the renderer's work or
    /// loses its graphics objects.
    pub fn push<F>(self, callback: F) -> Result<()>
    where
        F: FnOnce(GpuEnd) + Send + 'static,
    {
        push_after_gpu(self.ptr, callback)
    }

    /// Returns the underlying borrowed raw pointer.
    #[must_use]
    pub const fn as_raw(self) -> *const sys::mln_plugin_after_gpu {
        self.ptr
    }
}

fn push_after_gpu<F>(raw: *const sys::mln_plugin_after_gpu, callback: F) -> Result<()>
where
    F: FnOnce(GpuEnd) + Send + 'static,
{
    if raw.is_null() {
        return Err(Error::invalid_argument("after_gpu pointer is null"));
    }
    let boxed = Box::into_raw(Box::new(Some(callback))).cast::<c_void>();
    let handler = sys::mln_plugin_gpu_end_handler {
        size: size_of::<sys::mln_plugin_gpu_end_handler>() as u32,
        callback: Some(trampoline_gpu_end::<F>),
        user_data: boxed,
        release_user_data: Some(trampoline_release_gpu_end::<F>),
    };
    // SAFETY: `raw` is a valid `mln_plugin_after_gpu*` and `handler` lives through this call.
    let status = unsafe { sys::mln_plugin_after_gpu_push(raw, &raw const handler) };
    if status != sys::MLN_STATUS_OK {
        // SAFETY: On error, neither callback runs and the caller retains ownership of `boxed`.
        drop(unsafe { Box::from_raw(boxed.cast::<Option<F>>()) });
        return check_status(status);
    }
    Ok(())
}

unsafe extern "C" fn trampoline_gpu_end<F>(user_data: *mut c_void, end: sys::mln_plugin_gpu_end)
where
    F: FnOnce(GpuEnd) + Send + 'static,
{
    if user_data.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `user_data` points to the `Option<F>` boxed in `push_after_gpu`.
        let slot = unsafe { &mut *user_data.cast::<Option<F>>() };
        if let Some(cb) = slot.take() {
            cb(GpuEnd::from_raw(end));
        }
    }));
}

unsafe extern "C" fn trampoline_release_gpu_end<F>(user_data: *mut c_void)
where
    F: FnOnce(GpuEnd) + Send + 'static,
{
    if user_data.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `user_data` was created by `Box::into_raw` in `push_after_gpu` and released once.
        drop(unsafe { Box::from_raw(user_data.cast::<Option<F>>()) });
    }));
}

/// Raw backend GPU encoder lent outside the map's render pass ([`LendAt::BeforePasses`]).
#[derive(Clone, Copy, Debug)]
pub enum LendEncoder {
    Metal(sys::mln_plugin_metal_encoder),
    Vulkan(sys::mln_plugin_vulkan_encoder),
    OpenGl,
    WebGpu(sys::mln_plugin_web_gpu_encoder),
    D3d12(sys::mln_plugin_d3d12_encoder),
}

/// Raw backend GPU render pass lent at the layer's place ([`LendAt::Pass`]).
#[derive(Clone, Copy, Debug)]
pub enum LendPass<'a> {
    Metal(sys::mln_plugin_metal_pass),
    Vulkan(sys::mln_plugin_vulkan_pass),
    OpenGl(sys::mln_plugin_open_gl_pass),
    WebGpu {
        device: sys::mln_web_object,
        encoder: sys::mln_web_object,
        color_format: &'a str,
        depth_stencil_format: &'a str,
        sample_count: u32,
    },
    D3d12(sys::mln_plugin_d3d12_pass),
}

/// Stage-specific payload inside [`LendParameters`].
#[derive(Clone, Copy, Debug)]
pub enum LendStage<'a> {
    BeforePasses { backend: RenderBackend, encoder: LendEncoder },
    Pass { backend: RenderBackend, pass: LendPass<'a>, layer_depth: f64 },
}

/// Borrowed parameters passed to [`LayerInstance::lend`].
#[derive(Clone, Copy)]
pub struct LendParameters<'a> {
    raw: &'a sys::mln_plugin_lend_parameters,
}

impl<'a> LendParameters<'a> {
    /// Returns whether this lend callback runs before passes or inside the pass.
    #[must_use]
    pub const fn at(self) -> Option<LendAt> {
        LendAt::from_raw(self.raw.at)
    }

    /// Returns the frame view, projection, and attachment dimensions.
    #[must_use]
    pub const fn frame(self) -> &'a sys::mln_plugin_lend_frame {
        &self.raw.frame
    }

    /// Decodes the active stage and backend-specific encoder or pass handles.
    pub fn stage(self) -> Result<LendStage<'a>> {
        let at = LendAt::from_raw(self.raw.at).ok_or_else(|| Error::invalid_argument("unknown lend stage"))?;
        match at {
            LendAt::BeforePasses => {
                // SAFETY: `self.raw.at == MLN_PLUGIN_LEND_AT_BEFORE_PASSES` selects `before_passes`.
                let bp = unsafe { self.raw.data.before_passes };
                let backend = RenderBackend::from_raw(bp.backend)
                    .ok_or_else(|| Error::invalid_argument("unknown render backend"))?;
                // SAFETY: `bp.backend` tags the active union variant of `bp.encoder`.
                let encoder = match backend {
                    RenderBackend::Metal => LendEncoder::Metal(unsafe { bp.encoder.metal }),
                    RenderBackend::Vulkan => LendEncoder::Vulkan(unsafe { bp.encoder.vulkan }),
                    RenderBackend::OpenGl => LendEncoder::OpenGl,
                    RenderBackend::WebGpu => LendEncoder::WebGpu(unsafe { bp.encoder.web_gpu }),
                    RenderBackend::D3d12 => LendEncoder::D3d12(unsafe { bp.encoder.d3d12 }),
                };
                Ok(LendStage::BeforePasses { backend, encoder })
            }
            LendAt::Pass => {
                // SAFETY: `self.raw.at == MLN_PLUGIN_LEND_AT_PASS` selects `pass`.
                let lp = unsafe { self.raw.data.pass };
                let backend = RenderBackend::from_raw(lp.backend)
                    .ok_or_else(|| Error::invalid_argument("unknown render backend"))?;
                // SAFETY: `lp.backend` tags the active union variant of `lp.pass`.
                let pass = match backend {
                    RenderBackend::Metal => LendPass::Metal(unsafe { lp.pass.metal }),
                    RenderBackend::Vulkan => LendPass::Vulkan(unsafe { lp.pass.vulkan }),
                    RenderBackend::OpenGl => LendPass::OpenGl(unsafe { lp.pass.open_gl }),
                    RenderBackend::WebGpu => {
                        let wg = unsafe { lp.pass.web_gpu };
                        LendPass::WebGpu {
                            device: wg.device,
                            encoder: wg.encoder,
                            color_format: buffer_view_to_str(wg.color_format),
                            depth_stencil_format: buffer_view_to_str(wg.depth_stencil_format),
                            sample_count: wg.sample_count,
                        }
                    }
                    RenderBackend::D3d12 => LendPass::D3d12(unsafe { lp.pass.d3d12 }),
                };
                Ok(LendStage::Pass { backend, pass, layer_depth: lp.layer_depth })
            }
        }
    }

    /// Returns the borrowed after-GPU cleanup queue for this session, if present.
    #[must_use]
    pub const fn after_gpu(self) -> Option<AfterGpuRef<'a>> {
        if self.raw.after_gpu.is_null() {
            None
        } else {
            Some(AfterGpuRef { ptr: self.raw.after_gpu, _marker: PhantomData })
        }
    }

    /// Returns the underlying raw C ABI parameter struct.
    #[must_use]
    pub const fn raw(self) -> &'a sys::mln_plugin_lend_parameters {
        self.raw
    }
}

fn buffer_view_to_str<'a>(view: sys::mln_buffer_view) -> &'a str {
    if view.data.is_null() || view.size == 0 {
        return "";
    }
    // SAFETY: Caller guarantees the borrowed `mln_buffer_view` stays valid for `'a`.
    let bytes = unsafe { slice::from_raw_parts(view.data.cast::<u8>(), view.size) };
    core::str::from_utf8(bytes).unwrap_or("")
}

/// Borrowed draw group handle for recording meshes and uniform blocks.
pub struct DrawGroup<'a> {
    ptr: *mut sys::mln_plugin_draw_group,
    _marker: PhantomData<&'a mut ()>,
}

impl DrawGroup<'_> {
    pub fn push(&mut self, mesh: &Mesh, options: DrawOptions, blocks: &[&[u8]]) -> Result<()> {
        let raw_opts = options.to_raw();
        let views: Vec<sys::mln_buffer_view> = blocks.iter().map(|b| sys::mln_buffer_view::from_bytes(b)).collect();
        let ptr = if views.is_empty() { core::ptr::null() } else { views.as_ptr() };
        // SAFETY: All pointers live for the duration of the call.
        check_status(unsafe {
            sys::mln_plugin_draw_group_push(self.ptr, mesh.raw, &raw const raw_opts, ptr, views.len())
        })
    }

    pub fn push_at(
        &mut self,
        mesh: &Mesh,
        tile_id: TileId,
        projection: &ProjectionUbo,
        options: DrawOptions,
        blocks: &[&[u8]],
    ) -> Result<()> {
        let raw_proj: sys::mln_plugin_projection_ubo = *projection;
        let raw_opts = options.to_raw();
        let views: Vec<sys::mln_buffer_view> = blocks.iter().map(|b| sys::mln_buffer_view::from_bytes(b)).collect();
        let ptr = if views.is_empty() { core::ptr::null() } else { views.as_ptr() };
        // SAFETY: All pointers live for the duration of the call.
        check_status(unsafe {
            sys::mln_plugin_draw_group_push_at(
                self.ptr,
                mesh.raw,
                tile_id.into(),
                &raw const raw_proj,
                &raw const raw_opts,
                ptr,
                views.len(),
            )
        })
    }

    pub fn set_block(&mut self, program: &Program, buffer_name: &str, bytes: &[u8]) -> Result<()> {
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe {
            sys::mln_plugin_draw_group_set_block(
                self.ptr,
                program.raw(),
                sys::mln_buffer_view::from_str(buffer_name),
                sys::mln_buffer_view::from_bytes(bytes),
            )
        })
    }

    pub fn set_composite(&mut self, composite: Composite) -> Result<()> {
        let raw = composite.to_raw();
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe { sys::mln_plugin_draw_group_set_composite(self.ptr, &raw const raw) })
    }
}

/// Snapshot of tile-feature hit-testing metadata.
#[derive(Clone, Copy, Debug)]
pub struct HitInfo<'a> {
    pub tile_id: TileId,
    pub pixels_to_tile_units: f32,
    pub has_ground: bool,
    pub query_geometry: &'a [PointI16],
    pub screen_geometry: &'a [ScreenPoint],
    pub feature_ring_count: usize,
}

/// Borrowed context for [`LayerInstance::hit`].
#[derive(Clone, Copy)]
pub struct HitCx<'a> {
    ptr: *const sys::mln_plugin_hit_cx,
    _marker: PhantomData<&'a ()>,
}

impl<'a> HitCx<'a> {
    #[must_use]
    pub fn info(&self) -> HitInfo<'a> {
        let mut raw = sys::mln_plugin_hit_info {
            size: size_of::<sys::mln_plugin_hit_info>() as u32,
            tile_id: sys::mln_tile_id { overscaled_z: 0, wrap: 0, canonical_z: 0, canonical_x: 0, canonical_y: 0 },
            pixels_to_tile_units: 1.0,
            has_ground: false,
            query_geometry: core::ptr::null(),
            query_geometry_count: 0,
            screen_geometry: core::ptr::null(),
            screen_geometry_count: 0,
            feature_ring_count: 0,
        };
        // SAFETY: `self.ptr` is valid for `'a`.
        let _ = unsafe { sys::mln_plugin_hit_cx_info(self.ptr, &raw mut raw) };
        let query_geometry = if raw.query_geometry.is_null() || raw.query_geometry_count == 0 {
            &[]
        } else {
            // SAFETY: `PointI16` matches `mln_plugin_point_i16`; host keeps slice alive for `'a`.
            unsafe { slice::from_raw_parts(raw.query_geometry.cast::<PointI16>(), raw.query_geometry_count) }
        };
        let screen_geometry = if raw.screen_geometry.is_null() || raw.screen_geometry_count == 0 {
            &[]
        } else {
            // SAFETY: `ScreenPoint` matches `mln_screen_point` (`{ x: f64, y: f64 }`).
            unsafe { slice::from_raw_parts(raw.screen_geometry.cast::<ScreenPoint>(), raw.screen_geometry_count) }
        };
        HitInfo {
            tile_id: raw.tile_id.into(),
            pixels_to_tile_units: raw.pixels_to_tile_units,
            has_ground: raw.has_ground,
            query_geometry,
            screen_geometry,
            feature_ring_count: raw.feature_ring_count,
        }
    }

    #[must_use]
    pub fn evaluated(&self) -> EvaluatedLayer<'a> {
        // SAFETY: `self.ptr` is valid for `'a`.
        EvaluatedLayer::from_raw(unsafe { sys::mln_plugin_hit_cx_evaluated(self.ptr) })
    }

    #[must_use]
    pub fn view(&self) -> View<'a> {
        // SAFETY: `self.ptr` is valid for `'a`.
        View::from_raw(unsafe { sys::mln_plugin_hit_cx_view(self.ptr) })
    }

    #[must_use]
    pub fn feature_ring(&self, index: usize) -> Option<&'a [PointI16]> {
        let mut ptr: *const sys::mln_plugin_point_i16 = core::ptr::null();
        let mut count = 0usize;
        // SAFETY: `self.ptr` is valid for `'a`.
        let status = unsafe { sys::mln_plugin_hit_cx_feature_ring(self.ptr, index, &raw mut ptr, &raw mut count) };
        if status != sys::MLN_STATUS_OK {
            return None;
        }
        if ptr.is_null() || count == 0 {
            return Some(&[]);
        }
        Some(unsafe { slice::from_raw_parts(ptr.cast::<PointI16>(), count) })
    }

    pub fn eval_paint_f32(&self, slot: u32) -> Result<f32> {
        let mut out = 0.0f32;
        check_status(unsafe { sys::mln_plugin_hit_cx_eval_paint_f32(self.ptr, slot, &raw mut out) })?;
        Ok(out)
    }

    pub fn eval_paint_bool(&self, slot: u32) -> Result<bool> {
        let mut out = false;
        check_status(unsafe { sys::mln_plugin_hit_cx_eval_paint_bool(self.ptr, slot, &raw mut out) })?;
        Ok(out)
    }

    pub fn eval_paint_color(&self, slot: u32) -> Result<Color> {
        let mut out = sys::mln_plugin_color { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
        check_status(unsafe { sys::mln_plugin_hit_cx_eval_paint_color(self.ptr, slot, &raw mut out) })?;
        Ok(out.into())
    }

    pub fn eval_paint_vec2(&self, slot: u32) -> Result<Vec2> {
        let mut out = sys::mln_plugin_vec2 { x: 0.0, y: 0.0 };
        check_status(unsafe { sys::mln_plugin_hit_cx_eval_paint_vec2(self.ptr, slot, &raw mut out) })?;
        Ok(out.into())
    }

    pub fn eval_paint_enum(&self, slot: u32) -> Result<u32> {
        let mut out = 0u32;
        check_status(unsafe { sys::mln_plugin_hit_cx_eval_paint_enum(self.ptr, slot, &raw mut out) })?;
        Ok(out)
    }

    pub fn eval_paint_string(&self, slot: u32) -> Result<String> {
        let mut len = 0usize;
        check_status(unsafe {
            sys::mln_plugin_hit_cx_eval_paint_string(self.ptr, slot, core::ptr::null_mut(), 0, &raw mut len)
        })?;
        let mut buf = vec![0u8; len + 1];
        check_status(unsafe {
            sys::mln_plugin_hit_cx_eval_paint_string(
                self.ptr,
                slot,
                buf.as_mut_ptr().cast::<c_char>(),
                buf.len(),
                &raw mut len,
            )
        })?;
        buf.truncate(len);
        String::from_utf8(buf).map_err(|_| Error::native("non-UTF-8 paint string"))
    }

    #[must_use]
    pub fn ground_height(&self, point: PointI16) -> f64 {
        // SAFETY: `self.ptr` is valid for `'a`.
        unsafe { sys::mln_plugin_hit_cx_ground_height(self.ptr, point.into()) }
    }

    pub fn translated_query_geometry(&self, translate: Vec2, anchor: Alignment) -> Result<Vec<PointI16>> {
        let mut stack = [PointI16::new(0, 0); 16];
        let mut count = 0usize;
        check_status(unsafe {
            sys::mln_plugin_hit_cx_translated_query_geometry(
                self.ptr,
                translate.x,
                translate.y,
                anchor.to_raw(),
                stack.as_mut_ptr().cast(),
                stack.len(),
                &raw mut count,
            )
        })?;
        if count <= stack.len() {
            return Ok(stack[..count].to_vec());
        }
        let mut buf = vec![PointI16::new(0, 0); count];
        check_status(unsafe {
            sys::mln_plugin_hit_cx_translated_query_geometry(
                self.ptr,
                translate.x,
                translate.y,
                anchor.to_raw(),
                buf.as_mut_ptr().cast(),
                buf.len(),
                &raw mut count,
            )
        })?;
        buf.truncate(count);
        Ok(buf)
    }

    pub fn plane_geometry(&self, elevation_m: f64, translate: Vec2, anchor: Alignment) -> Result<Vec<PointI16>> {
        let mut stack = [PointI16::new(0, 0); 16];
        let mut count = 0usize;
        check_status(unsafe {
            sys::mln_plugin_hit_cx_plane_geometry(
                self.ptr,
                elevation_m,
                translate.x,
                translate.y,
                anchor.to_raw(),
                stack.as_mut_ptr().cast(),
                stack.len(),
                &raw mut count,
            )
        })?;
        if count <= stack.len() {
            return Ok(stack[..count].to_vec());
        }
        let mut buf = vec![PointI16::new(0, 0); count];
        check_status(unsafe {
            sys::mln_plugin_hit_cx_plane_geometry(
                self.ptr,
                elevation_m,
                translate.x,
                translate.y,
                anchor.to_raw(),
                buf.as_mut_ptr().cast(),
                buf.len(),
                &raw mut count,
            )
        })?;
        buf.truncate(count);
        Ok(buf)
    }

    #[must_use]
    pub fn viewport_point(&self, x: f64, y: f64, elevation_m: f64) -> Option<Vec2> {
        let mut out_x = 0.0f32;
        let mut out_y = 0.0f32;
        // SAFETY: `self.ptr` is valid for `'a`.
        let status = unsafe {
            sys::mln_plugin_hit_cx_viewport_point(self.ptr, x, y, elevation_m, &raw mut out_x, &raw mut out_y)
        };
        if status == sys::MLN_STATUS_OK { Some(Vec2::new(out_x, out_y)) } else { None }
    }

    #[must_use]
    pub fn map_aligned_scale_at(&self, x: f64, y: f64) -> f64 {
        // SAFETY: `self.ptr` is valid for `'a`.
        unsafe { sys::mln_plugin_hit_cx_map_aligned_scale_at(self.ptr, x, y) }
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
        // SAFETY: `self.ptr` is valid for `'a`.
        unsafe {
            sys::mln_plugin_hit_cx_pitch_scaled_size(
                self.ptr,
                size,
                point.into(),
                elevation_m,
                pitch_scale.to_raw(),
                pitch_alignment.to_raw(),
            )
        }
    }

    #[must_use]
    pub fn shows(&self, x: f64, y: f64, elevation_m: f64) -> bool {
        // SAFETY: `self.ptr` is valid for `'a`.
        unsafe { sys::mln_plugin_hit_cx_shows(self.ptr, x, y, elevation_m) }
    }
}

/// Borrowed context for [`LayerInstance::hit_frame`].
pub struct FrameQueryCx<'a> {
    ptr: *mut sys::mln_plugin_frame_query_cx,
    _marker: PhantomData<&'a mut ()>,
}

impl<'a> FrameQueryCx<'a> {
    #[must_use]
    pub fn evaluated(&self) -> EvaluatedLayer<'a> {
        // SAFETY: `self.ptr` is valid for `'a`.
        EvaluatedLayer::from_raw(unsafe { sys::mln_plugin_frame_query_cx_evaluated(self.ptr) })
    }

    #[must_use]
    pub fn view(&self) -> View<'a> {
        // SAFETY: `self.ptr` is valid for `'a`.
        View::from_raw(unsafe { sys::mln_plugin_frame_query_cx_view(self.ptr) })
    }

    #[must_use]
    pub fn geometry(&self) -> &'a [ScreenPoint] {
        let mut ptr: *const sys::mln_screen_point = core::ptr::null();
        let mut count = 0usize;
        // SAFETY: `self.ptr` is valid for `'a`; `ScreenPoint` matches `mln_screen_point`.
        let status = unsafe { sys::mln_plugin_frame_query_cx_geometry(self.ptr, &raw mut ptr, &raw mut count) };
        if status != sys::MLN_STATUS_OK || ptr.is_null() || count == 0 {
            return &[];
        }
        unsafe { slice::from_raw_parts(ptr.cast::<ScreenPoint>(), count) }
    }

    #[must_use]
    pub fn has_ground(&self) -> bool {
        // SAFETY: `self.ptr` is valid for `'a`.
        unsafe { sys::mln_plugin_frame_query_cx_has_ground(self.ptr) }
    }

    #[must_use]
    pub fn ground_height(&self, tile_id: TileId, x: f32, y: f32) -> f32 {
        // SAFETY: `self.ptr` is valid for `'a`.
        unsafe { sys::mln_plugin_frame_query_cx_ground_height(self.ptr, tile_id.into(), x, y) }
    }

    #[must_use]
    pub fn ground_visibility(&self, tile_id: TileId, x: f64, y: f64, elevation_m: f64) -> f64 {
        // SAFETY: `self.ptr` is valid for `'a`.
        unsafe { sys::mln_plugin_frame_query_cx_ground_visibility(self.ptr, tile_id.into(), x, y, elevation_m) }
    }

    pub fn push_feature_json(&mut self, geojson_feature: &str) -> Result<()> {
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe {
            sys::mln_plugin_frame_query_cx_push_feature_json(self.ptr, sys::mln_buffer_view::from_str(geojson_feature))
        })
    }

    pub fn push_point_feature(&mut self, position: LatLng) -> Result<()> {
        // SAFETY: `self.ptr` is valid for `'a`.
        check_status(unsafe { sys::mln_plugin_frame_query_cx_push_point_feature(self.ptr, position.into()) })
    }
}

// ---------------------------------------------------------------------------
// Plugin traits
// ---------------------------------------------------------------------------

/// Custom style layer type implemented over the C Plugin ABI.
///
/// One `LayerPlugin` value is registered once per registry builder and lives
/// for the lifetime of the registered type.
pub trait LayerPlugin: Send + Sync + 'static {
    /// Per-style-layer instance state owned on the render thread.
    type Instance: LayerInstance;

    /// Returns the static layer descriptor (name, input, properties, terrain mode).
    fn desc(&self) -> LayerDesc<'_>;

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
    fn lend(&mut self, _params: LendParameters<'_>) {}
}

// ---------------------------------------------------------------------------
// Registration & FFI trampolines
// ---------------------------------------------------------------------------

pub(crate) fn register_layer_type<P: LayerPlugin>(builder: sys::mln_registry_builder, plugin: P) -> Result<()> {
    let plugin_box = Box::new(plugin);
    let desc = plugin_box.desc();

    let mut enum_views: Vec<Vec<sys::mln_buffer_view>> = Vec::new();
    let mut prop_descs: Vec<sys::mln_plugin_property_desc> = Vec::with_capacity(desc.properties.len());

    // First pass: collect enum variant arrays so their pointers stay stable.
    for prop in desc.properties {
        if let PropertyDefault::Enum { variants, .. } = prop.default {
            enum_views.push(variants.iter().map(|s| sys::mln_buffer_view::from_str(s)).collect());
        }
    }

    let mut enum_idx = 0usize;
    for prop in desc.properties {
        let mut flags = 0u32;
        if prop.data_driven {
            flags |= sys::MLN_PLUGIN_PROPERTY_FLAG_DATA_DRIVEN;
        }
        if prop.paint_lays_out {
            flags |= sys::MLN_PLUGIN_PROPERTY_FLAG_PAINT_LAYS_OUT;
        }
        let (type_, default_value) = match prop.default {
            PropertyDefault::Float(v) => {
                (sys::MLN_PLUGIN_PROPERTY_TYPE_FLOAT, sys::mln_plugin_property_default { float_value: v })
            }
            PropertyDefault::Bool(v) => {
                (sys::MLN_PLUGIN_PROPERTY_TYPE_BOOL, sys::mln_plugin_property_default { bool_value: v })
            }
            PropertyDefault::Color(v) => {
                (sys::MLN_PLUGIN_PROPERTY_TYPE_COLOR, sys::mln_plugin_property_default { color_value: v.into() })
            }
            PropertyDefault::Vec2(v) => {
                (sys::MLN_PLUGIN_PROPERTY_TYPE_VEC2, sys::mln_plugin_property_default { vec2_value: v.into() })
            }
            PropertyDefault::LatLng(v) => {
                (sys::MLN_PLUGIN_PROPERTY_TYPE_LAT_LNG, sys::mln_plugin_property_default { lat_lng_value: v.into() })
            }
            PropertyDefault::RotationDegrees(v) => {
                (sys::MLN_PLUGIN_PROPERTY_TYPE_ROTATION, sys::mln_plugin_property_default { rotation_degrees: v })
            }
            PropertyDefault::String(v) => (
                sys::MLN_PLUGIN_PROPERTY_TYPE_STRING,
                sys::mln_plugin_property_default { string_value: sys::mln_buffer_view::from_str(v) },
            ),
            PropertyDefault::Enum { default_index, .. } => {
                let (variants, variant_count) = enum_views.get(enum_idx).map_or((core::ptr::null(), 0), |v| {
                    (if v.is_empty() { core::ptr::null() } else { v.as_ptr() }, v.len())
                });
                enum_idx += 1;
                (
                    sys::MLN_PLUGIN_PROPERTY_TYPE_ENUM,
                    sys::mln_plugin_property_default {
                        enum_value: sys::mln_plugin_enum_default { variants, variant_count, default_index },
                    },
                )
            }
        };
        prop_descs.push(sys::mln_plugin_property_desc {
            size: size_of::<sys::mln_plugin_property_desc>() as u32,
            name: sys::mln_buffer_view::from_str(prop.name),
            scope: prop.scope.to_raw(),
            type_,
            flags,
            attribute_name: sys::mln_buffer_view::from_str(prop.attribute_name),
            default_value,
        });
    }

    let vtable = sys::mln_plugin_layer_vtable {
        size: size_of::<sys::mln_plugin_layer_vtable>() as u32,
        create_instance: Some(trampoline_create_instance::<P>),
        destroy_instance: Some(trampoline_destroy_instance::<P>),
        evaluate: Some(trampoline_evaluate::<P>),
        tile_fade_ns: Some(trampoline_tile_fade_ns::<P>),
        update: Some(trampoline_update::<P>),
        create_tile_resources: Some(trampoline_create_tile_resources::<P>),
        destroy_tile_resources: Some(trampoline_destroy_tile_resources::<P>),
        prepare: Some(trampoline_prepare::<P>),
        build_tile_geometry: Some(trampoline_build_tile_geometry::<P>),
        query_radius: Some(trampoline_query_radius::<P>),
        hit: Some(trampoline_hit::<P>),
        hit_frame: Some(trampoline_hit_frame::<P>),
        lend: Some(trampoline_lend::<P>),
    };

    let plugin_ptr = core::ptr::from_ref(&*plugin_box) as *mut c_void;
    let raw_desc = sys::mln_plugin_layer_type_desc {
        size: size_of::<sys::mln_plugin_layer_type_desc>() as u32,
        name: sys::mln_buffer_view::from_str(desc.name),
        input: desc.input.to_raw(),
        tile_order: desc.tile_order.to_raw(),
        terrain_mode: desc.terrain_mode.to_raw(),
        is_volume: desc.is_volume,
        properties: if prop_descs.is_empty() { core::ptr::null() } else { prop_descs.as_ptr() },
        property_count: prop_descs.len(),
        vtable: &raw const vtable,
        user_data: plugin_ptr,
    };

    let mut diag = new_diagnostic();
    // SAFETY: All temporary buffers and `plugin_box` live through registration.
    let status = unsafe { sys::mln_registry_builder_register_layer_type(builder, &raw const raw_desc, &raw mut diag) };
    check_diagnostic(status, &diag)?;

    // Registration succeeded: the host retains `plugin_ptr` for the process lifetime.
    let _ = Box::into_raw(plugin_box);
    Ok(())
}

unsafe extern "C" fn trampoline_create_instance<P: LayerPlugin>(
    type_user_data: *mut c_void,
    evaluated: *const sys::mln_plugin_evaluated_layer,
    out_instance: *mut *mut c_void,
) -> sys::mln_status {
    if type_user_data.is_null() || evaluated.is_null() || out_instance.is_null() {
        return sys::MLN_STATUS_INVALID_ARGUMENT;
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `type_user_data` points to the leaked `P`.
        let plugin = unsafe { &*type_user_data.cast::<P>() };
        plugin.create_instance(EvaluatedLayer::from_raw(evaluated))
    }));
    match result {
        Ok(Ok(instance)) => {
            let boxed = Box::into_raw(Box::new(instance)).cast::<c_void>();
            // SAFETY: `out_instance` is non-null.
            unsafe { out_instance.write(boxed) };
            sys::MLN_STATUS_OK
        }
        Ok(Err(err)) => err.status.to_raw(),
        Err(_) => Status::NativeError.to_raw(),
    }
}

unsafe extern "C" fn trampoline_destroy_instance<P: LayerPlugin>(_type_user_data: *mut c_void, instance: *mut c_void) {
    if instance.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `instance` was created by `Box::into_raw` in `trampoline_create_instance`.
        drop(unsafe { Box::from_raw(instance.cast::<P::Instance>()) });
    }));
}

unsafe extern "C" fn trampoline_evaluate<P: LayerPlugin>(
    _type_user_data: *mut c_void,
    instance: *mut c_void,
    cx: *const sys::mln_plugin_evaluate_cx,
    out_eval: *mut sys::mln_plugin_evaluation_result,
) {
    if instance.is_null() || cx.is_null() || out_eval.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `instance` is owned by the host on this thread.
        let inst = unsafe { &mut *instance.cast::<P::Instance>() };
        let eval = inst.evaluate(EvaluateCx { ptr: cx, _marker: PhantomData });
        // SAFETY: `out_eval` is non-null and initialized by host.
        unsafe { out_eval.write(eval.to_raw()) };
    }));
}

unsafe extern "C" fn trampoline_tile_fade_ns<P: LayerPlugin>(
    type_user_data: *mut c_void,
    evaluated: *const sys::mln_plugin_evaluated_layer,
) -> u64 {
    if type_user_data.is_null() || evaluated.is_null() {
        return 0;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `type_user_data` points to the leaked `P`.
        let plugin = unsafe { &*type_user_data.cast::<P>() };
        plugin.tile_fade_ns(EvaluatedLayer::from_raw(evaluated))
    }))
    .unwrap_or(0)
}

unsafe extern "C" fn trampoline_update<P: LayerPlugin>(
    _type_user_data: *mut c_void,
    instance: *mut c_void,
    cx: *mut sys::mln_plugin_update_cx,
) {
    if instance.is_null() || cx.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let inst = unsafe { &mut *instance.cast::<P::Instance>() };
        let mut update_cx = UpdateCx { ptr: cx, _marker: PhantomData };
        inst.update(&mut update_cx);
    }));
}

unsafe extern "C" fn trampoline_create_tile_resources<P: LayerPlugin>(
    _type_user_data: *mut c_void,
    instance: *mut c_void,
    cx: *mut sys::mln_plugin_tile_cx,
    previous_tile_resources: *mut c_void,
    out_tile_resources: *mut *mut c_void,
) -> sys::mln_status {
    if instance.is_null() || cx.is_null() || out_tile_resources.is_null() {
        return sys::MLN_STATUS_INVALID_ARGUMENT;
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        let inst = unsafe { &mut *instance.cast::<P::Instance>() };
        let mut tile_cx = TileCx { ptr: cx, _marker: PhantomData };
        let prev = if previous_tile_resources.is_null() {
            None
        } else {
            Some(unsafe { &mut *previous_tile_resources.cast::<<P::Instance as LayerInstance>::TileResources>() })
        };
        inst.create_tile_resources(&mut tile_cx, prev)
    }));
    match result {
        Ok(Ok(Some(resources))) => {
            let raw = Box::into_raw(Box::new(resources)).cast::<c_void>();
            unsafe { out_tile_resources.write(raw) };
            sys::MLN_STATUS_OK
        }
        Ok(Ok(None)) => {
            unsafe { out_tile_resources.write(core::ptr::null_mut()) };
            sys::MLN_STATUS_OK
        }
        Ok(Err(err)) => err.status.to_raw(),
        Err(_) => Status::NativeError.to_raw(),
    }
}

unsafe extern "C" fn trampoline_destroy_tile_resources<P: LayerPlugin>(
    _type_user_data: *mut c_void,
    tile_resources: *mut c_void,
) {
    if tile_resources.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        drop(unsafe { Box::from_raw(tile_resources.cast::<<P::Instance as LayerInstance>::TileResources>()) });
    }));
}

unsafe extern "C" fn trampoline_prepare<P: LayerPlugin>(
    _type_user_data: *mut c_void,
    instance: *mut c_void,
    cx: *mut sys::mln_plugin_prepare_cx,
    out_draws: *mut sys::mln_plugin_draws,
) {
    if instance.is_null() || cx.is_null() || out_draws.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let inst = unsafe { &mut *instance.cast::<P::Instance>() };
        let mut prepare_cx = PrepareCx { ptr: cx, _marker: PhantomData };
        let mut draws = Draws { ptr: out_draws, _marker: PhantomData };
        inst.prepare(&mut prepare_cx, &mut draws);
    }));
}

unsafe extern "C" fn trampoline_build_tile_geometry<P: LayerPlugin>(
    type_user_data: *mut c_void,
    cx: *mut sys::mln_plugin_tile_build_cx,
    out_geometry: *mut sys::mln_plugin_tile_geometry_builder,
) -> sys::mln_status {
    if type_user_data.is_null() || cx.is_null() || out_geometry.is_null() {
        return sys::MLN_STATUS_INVALID_ARGUMENT;
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        let plugin = unsafe { &*type_user_data.cast::<P>() };
        let mut build_cx = TileBuildCx { ptr: cx, _marker: PhantomData };
        let mut builder = TileGeometryBuilder { ptr: out_geometry, _marker: PhantomData };
        plugin.build_tile_geometry(&mut build_cx, &mut builder)
    }));
    match result {
        Ok(Ok(())) => sys::MLN_STATUS_OK,
        Ok(Err(err)) => err.status.to_raw(),
        Err(_) => Status::NativeError.to_raw(),
    }
}

unsafe extern "C" fn trampoline_query_radius<P: LayerPlugin>(
    type_user_data: *mut c_void,
    geometry: *const sys::mln_plugin_tile_geometry,
    evaluated: *const sys::mln_plugin_evaluated_layer,
) -> f32 {
    if type_user_data.is_null() || geometry.is_null() || evaluated.is_null() {
        return 0.0;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let plugin = unsafe { &*type_user_data.cast::<P>() };
        plugin.query_radius(TileGeometry::from_raw(geometry), EvaluatedLayer::from_raw(evaluated))
    }))
    .unwrap_or(0.0)
}

unsafe extern "C" fn trampoline_hit<P: LayerPlugin>(
    _type_user_data: *mut c_void,
    instance: *mut c_void,
    cx: *const sys::mln_plugin_hit_cx,
    out_distance: *mut f64,
) -> sys::mln_plugin_hit {
    if instance.is_null() || cx.is_null() {
        return sys::MLN_PLUGIN_HIT_MISS;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let inst = unsafe { &*instance.cast::<P::Instance>() };
        match inst.hit(HitCx { ptr: cx, _marker: PhantomData }) {
            Hit::Miss => sys::MLN_PLUGIN_HIT_MISS,
            Hit::InPlace => sys::MLN_PLUGIN_HIT_IN_PLACE,
            Hit::AtDistance(dist) => {
                if !out_distance.is_null() {
                    unsafe { out_distance.write(dist) };
                }
                sys::MLN_PLUGIN_HIT_AT_DISTANCE
            }
        }
    }))
    .unwrap_or(sys::MLN_PLUGIN_HIT_MISS)
}

unsafe extern "C" fn trampoline_hit_frame<P: LayerPlugin>(
    _type_user_data: *mut c_void,
    instance: *mut c_void,
    cx: *mut sys::mln_plugin_frame_query_cx,
) {
    if instance.is_null() || cx.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let inst = unsafe { &*instance.cast::<P::Instance>() };
        let mut query_cx = FrameQueryCx { ptr: cx, _marker: PhantomData };
        inst.hit_frame(&mut query_cx);
    }));
}

unsafe extern "C" fn trampoline_lend<P: LayerPlugin>(
    _type_user_data: *mut c_void,
    instance: *mut c_void,
    parameters: *const sys::mln_plugin_lend_parameters,
) {
    if instance.is_null() || parameters.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `instance` is owned by the host on this thread and `parameters` lives for this call.
        let inst = unsafe { &mut *instance.cast::<P::Instance>() };
        let params = LendParameters { raw: unsafe { &*parameters } };
        inst.lend(params);
    }));
}
