//! Opaque context wrappers and host-call functions for evaluated layers,
//! frames, views, tiles, buckets, and tile-worker bucket building.

use core::cell::UnsafeCell;
use core::ffi::c_void;
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use glam::Vec2;
use mln_engine::MapMode;
use mln_engine::camera::{TileProjector, View};
use mln_engine::draw::projection::{
    TileTransform, apply_volume_depth, camera_relative_projection, globe_extrude_scale, tile_projection,
};
use mln_engine::draw::{DrawRange, LayerFrame, RenderPass, RenderTile};
use mln_engine::image::ImageStore;
use mln_engine::layer::binders::PaintBinders as _;
use mln_engine::layer::dynamic::{
    DynamicBucket, DynamicBuildCx, DynamicCollisionItem, DynamicEvaluatedLayer, DynamicFrameTile,
    DynamicPlacementState, DynamicPrepareCx, DynamicTileCx, DynamicTileData, DynamicUpdateCx,
};
use mln_engine::layer::layer_resource::{DecodedResource, DrawResourceRef, PaintResources, ResourceDecodeBuilder};
use mln_engine::layer::{GeometryVec, bucket_indexes, bucket_vertices, paint_vertices};
use mln_engine::placement::Shape;
use mln_engine::tile::{OverscaledTileID, TileLayer};
use mln_engine::tile_store::TileLodMode;
use mln_engine::tile_store::tile_cover::{TileCoverParameters, tile_cover};
use mln_gfx::projection_variant::ProjectionVariant;
use mln_gfx::shaders::layer_ubo::ProjectionUBO;
use mln_style::PropertyEvaluationParameters;
use mln_style::collections::VecSet;
use mln_style::crs::WorldMapping;
use mln_style::error::{Error as StyleError, ErrorKind};
use mln_style::expression::{EvaluationContext, UnavailableImages, ValueConverter};
use mln_style::feature::{GeometryCollection, GeometryTileFeature, Identifier};
use mln_style::geo::WrapMode;
use mln_style::geometry::{FeatureType, Point};
use mln_style::layer::dynamic::{DynamicDefault, DynamicEvaluated, DynamicPropertyValue};
use mln_style::property::evaluated::Evaluated;
use mln_style::property::value::PropertyValue;
use mln_style::range::Range;
use mln_style::tile_id::CanonicalTileID;
use mln_style::time::Instant;
use mln_style::types::LightAnchorType;

use crate::abi::{read_sized, write_sized};
use crate::error::Error;
use crate::generated::types::{
    MLN_PLUGIN_COLLISION_SHAPE_BOX, MLN_PLUGIN_COLLISION_SHAPE_CIRCLE, MLN_PLUGIN_FEATURE_ID_I64,
    MLN_PLUGIN_FEATURE_ID_NONE, MLN_PLUGIN_FEATURE_ID_STRING, MLN_PLUGIN_FEATURE_ID_U64,
    MLN_PLUGIN_FEATURE_TYPE_LINE_STRING, MLN_PLUGIN_FEATURE_TYPE_POINT, MLN_PLUGIN_FEATURE_TYPE_POLYGON,
    MLN_PLUGIN_FEATURE_TYPE_UNKNOWN, MLN_PLUGIN_IMAGE_ALPHA_PREMULTIPLIED, MLN_PLUGIN_IMAGE_ALPHA_STRAIGHT,
    MLN_PLUGIN_LIGHT_ANCHOR_MAP, MLN_PLUGIN_LIGHT_ANCHOR_VIEWPORT, MLN_PLUGIN_PROJECTION_VARIANT_MERCATOR,
    MLN_PLUGIN_RENDER_PASS_OPAQUE, MLN_PLUGIN_RENDER_PASS_TRANSLUCENT, MLN_PLUGIN_TILE_CHANGE_DYNAMIC,
    MLN_PLUGIN_TILE_CHANGE_OPACITY, MLN_PLUGIN_TILE_CHANGE_PAINT, MLN_PLUGIN_TILE_CHANGE_SORT, mln_buffer_view,
    mln_lat_lng, mln_map_mode, mln_plugin_alignment, mln_plugin_collision_item, mln_plugin_collision_shape,
    mln_plugin_color, mln_plugin_decoded_image, mln_plugin_draw_range, mln_plugin_evaluate_cx,
    mln_plugin_evaluated_layer, mln_plugin_feature_id, mln_plugin_feature_type, mln_plugin_frame,
    mln_plugin_frame_info, mln_plugin_image_alpha, mln_plugin_index_buffer, mln_plugin_layout_resource,
    mln_plugin_light_info, mln_plugin_loaded_resource, mln_plugin_paint_attributes, mln_plugin_placement_item_state,
    mln_plugin_point_i16, mln_plugin_prepare_cx, mln_plugin_projected_point, mln_plugin_projection_ubo,
    mln_plugin_projection_variant, mln_plugin_raster_tile_info, mln_plugin_render_pass_flag,
    mln_plugin_render_pass_flags, mln_plugin_resource_builder, mln_plugin_resource_decode_cx, mln_plugin_resources,
    mln_plugin_shared_target_info, mln_plugin_style_image_info, mln_plugin_texture, mln_plugin_tile,
    mln_plugin_tile_build_cx, mln_plugin_tile_change_flags, mln_plugin_tile_cx, mln_plugin_tile_geometry,
    mln_plugin_tile_geometry_builder, mln_plugin_tile_transform, mln_plugin_update_cx, mln_plugin_vec2,
    mln_plugin_vertex_buffer, mln_plugin_view, mln_plugin_view_info, mln_plugin_weak_resource, mln_status, mln_tile_id,
};
use crate::plugin_layer::layer::CTileState;
use crate::plugin_layer::resources::{
    CIndexBuffer, CPaintAttributes, CResources, CTexture, CVertexBuffer, from_channel_type,
};
use crate::plugin_layer::{
    arg, arg_mut, from_color, from_map_mode, from_overscaled_tile_id, from_projection_variant, instant_to_ns, out,
    overscaled_tile_id, status_call, to_translate_anchor, unwrapped_tile_id, value_call,
};
use crate::{buffer, geo};

// ---------------------------------------------------------------------------
// Wrapper types behind opaque C pointers
// ---------------------------------------------------------------------------

pub(crate) struct CEvaluatedLayer<'a> {
    pub(crate) inner: &'a DynamicEvaluatedLayer,
}

impl CEvaluatedLayer<'_> {
    /// Reads the paint property in `slot` with `get`, failing unless it holds
    /// a value of `kind`.
    pub(crate) fn paint<'s, V>(
        &'s self,
        slot: u32,
        kind: &str,
        get: impl FnOnce(&'s DynamicEvaluated) -> Option<V>,
    ) -> Result<V, Error> {
        self.inner
            .paint
            .get(slot as usize)
            .and_then(get)
            .ok_or_else(|| Error::invalid_argument(format!("paint slot {slot} is not a {kind} property")))
    }
}

pub(crate) struct CEvaluateCx<'a> {
    pub(crate) evaluated: &'a CEvaluatedLayer<'a>,
    pub(crate) parameters: &'a PropertyEvaluationParameters,
    pub(crate) time_point: Option<Instant>,
}

pub(crate) struct CBucket<'a> {
    pub(crate) inner: &'a DynamicBucket,
    ranges: OnceLock<Vec<mln_plugin_draw_range>>,
}

impl<'a> CBucket<'a> {
    pub(crate) fn new(inner: &'a DynamicBucket) -> Self {
        Self { inner, ranges: OnceLock::new() }
    }

    fn ranges(&self) -> &[mln_plugin_draw_range] {
        self.ranges.get_or_init(|| {
            self.inner
                .ranges
                .iter()
                .map(|r| mln_plugin_draw_range {
                    first_index: r.first_index,
                    index_count: r.index_count,
                    base_vertex: r.base_vertex,
                    first_instance: r.first_instance,
                    instance_count: r.instance_count,
                })
                .collect()
        })
    }
}

pub(crate) struct CTile<'a> {
    pub(crate) inner: DynamicFrameTile<'a>,
    bucket: Option<CBucket<'a>>,
}

impl<'a> CTile<'a> {
    pub(crate) fn new(inner: DynamicFrameTile<'a>) -> Self {
        let bucket = match inner.data() {
            DynamicTileData::Geometry { bucket, .. } => Some(CBucket::new(bucket)),
            _ => None,
        };
        Self { inner, bucket }
    }
}

pub(crate) struct CFrame<'a, 'f> {
    pub(crate) inner: &'a LayerFrame<'f>,
    pub(crate) view: CView<'f>,
}

impl<'a, 'f> CFrame<'a, 'f> {
    pub(crate) fn new(inner: &'a LayerFrame<'f>) -> Self {
        Self { inner, view: CView { inner: inner.view } }
    }
}

pub(crate) struct CView<'a> {
    pub(crate) inner: &'a View,
}

pub(crate) struct CUpdateCx<'a, 'p, 't> {
    pub(crate) evaluated: CEvaluatedLayer<'a>,
    pub(crate) source_max_zoom: Option<u8>,
    pub(crate) tiles: Vec<CTile<'t>>,
    /// Raw `SharedReadWrite` pointer derived once from `&mut DynamicUpdateCx`
    /// so `pick_tiles` mutates only the engine context without creating `&mut CUpdateCx`.
    raw_cx: *mut DynamicUpdateCx<'a, 'p>,
}

impl<'a, 'p, 't> CUpdateCx<'a, 'p, 't> {
    pub(crate) fn new(cx: &mut DynamicUpdateCx<'a, 'p>, tiles: &[DynamicFrameTile<'t>]) -> Self {
        let evaluated_ref: &'a DynamicEvaluatedLayer = cx.values.evaluated.as_ref();
        let source_max_zoom = cx.source_max_zoom();
        let tiles = tiles.iter().copied().map(CTile::new).collect();
        let raw_cx = core::ptr::from_mut(cx);
        Self { evaluated: CEvaluatedLayer { inner: evaluated_ref }, source_max_zoom, tiles, raw_cx }
    }
}

pub(crate) struct CTileCx<'a, 'f, 't> {
    pub(crate) evaluated: CEvaluatedLayer<'a>,
    pub(crate) frame: CFrame<'a, 'f>,
    pub(crate) tile: CTile<'t>,
    pub(crate) projection_variant: ProjectionVariant,
    pub(crate) res: CResources,
    pub(crate) paint_resources: &'a PaintResources,
}

impl<'a, 'f, 't> CTileCx<'a, 'f, 't> {
    pub(crate) fn new(cx: &mut DynamicTileCx<'a, 'f>, tile: &DynamicFrameTile<'t>) -> Self {
        let evaluated_ref: &'a DynamicEvaluatedLayer = cx.values.evaluated.as_ref();
        let frame = CFrame::new(cx.frame);
        let projection_variant = cx.projection_variant();
        let paint_resources = cx.paint_resources;
        let res = CResources::from_tile_cx(core::ptr::from_mut(cx));
        Self {
            evaluated: CEvaluatedLayer { inner: evaluated_ref },
            frame,
            tile: CTile::new(*tile),
            projection_variant,
            res,
            paint_resources,
        }
    }
}

pub(crate) struct CPrepareCx<'a, 'f, 't> {
    pub(crate) evaluated: CEvaluatedLayer<'a>,
    pub(crate) frame: CFrame<'a, 'f>,
    pub(crate) tiles: Vec<CTile<'t>>,
    pub(crate) projection_variant: ProjectionVariant,
    pub(crate) picked: &'a [OverscaledTileID],
    pub(crate) images: &'a ImageStore,
    pub(crate) res: CResources,
    pub(crate) paint_resources: &'a PaintResources,
    /// Raw `SharedReadWrite` pointer derived once from `&mut DynamicPrepareCx`
    /// and shared with `res`. Every host call accesses `CPrepareCx` only via
    /// `&Self` so cached `res`/`frame`/`evaluated`/`tile` pointers stay valid.
    raw_cx: *mut DynamicPrepareCx<'a, 'f>,
}

impl<'a, 'f, 't> CPrepareCx<'a, 'f, 't> {
    pub(crate) fn new(cx: &mut DynamicPrepareCx<'a, 'f>, tiles: &[DynamicFrameTile<'t>]) -> Self {
        let evaluated_ref: &'a DynamicEvaluatedLayer = cx.values.evaluated.as_ref();
        let frame = CFrame::new(cx.frame);
        let projection_variant = cx.projection_variant();
        let picked = cx.picked;
        let paint_resources = cx.paint_resources;
        let images = cx.images;
        let tiles = tiles.iter().copied().map(CTile::new).collect();
        let raw_cx = core::ptr::from_mut(cx);
        let res = CResources::from_prepare_cx(raw_cx);
        Self {
            evaluated: CEvaluatedLayer { inner: evaluated_ref },
            frame,
            tiles,
            projection_variant,
            picked,
            images,
            res,
            paint_resources,
            raw_cx,
        }
    }
}

enum LoadedFeatureId {
    None,
    U64(u64),
    I64(i64),
    String(String),
}

impl LoadedFeatureId {
    fn from_identifier(id: Identifier) -> Self {
        match id {
            Identifier::Null => Self::None,
            Identifier::Uint(u) => Self::U64(u),
            Identifier::Int(i) => Self::I64(i),
            Identifier::Double(d) => {
                const MAX_SAFE_INT: f64 = 9_007_199_254_740_991.0;
                if d.is_finite() && d.fract() == 0.0 && (-MAX_SAFE_INT..=MAX_SAFE_INT).contains(&d) {
                    if d >= 0.0 { Self::U64(d as u64) } else { Self::I64(d as i64) }
                } else {
                    Self::String(d.to_string())
                }
            }
            Identifier::String(s) => Self::String(s),
        }
    }
}

struct LoadedFeature<'a> {
    feature_index: usize,
    feature: mln_engine::tile::Feature<'a>,
    id: LoadedFeatureId,
    geometry: GeometryCollection,
    rings: Vec<Vec<mln_plugin_point_i16>>,
}

pub(crate) struct CBuildCx<'a> {
    tile: OverscaledTileID,
    canonical: CanonicalTileID,
    world: &'a WorldMapping,
    zoom: f64,
    params: PropertyEvaluationParameters,
    mode: MapMode,
    pixel_ratio: f32,
    first_load: bool,
    selected_features: &'a [usize],
    available_images: Option<&'a VecSet<String>>,
    unavailable_images: Option<&'a UnavailableImages>,
    source_layer: TileLayer<'a>,
    layers: Vec<CEvaluatedLayer<'a>>,
    /// Raw `SharedReadWrite` pointer derived once from `&mut DynamicBuildCx`.
    raw_cx: *mut DynamicBuildCx<'a>,
    /// Interior-mutable active feature slot so `load_feature` does not create
    /// `&mut CBuildCx` and invalidate cached `tile_build_cx_layer` pointers.
    current: UnsafeCell<Option<LoadedFeature<'a>>>,
    /// Scratch buffer for string layout evaluations.
    layout_text: UnsafeCell<String>,
    /// The files the features draw with, for the bucket.
    draw_resources: UnsafeCell<DynamicBucket>,
}

impl<'a> CBuildCx<'a> {
    pub(crate) fn new(cx: &mut DynamicBuildCx<'a>) -> Result<Self, StyleError> {
        let tile = cx.tile();
        let canonical = *cx.canonical();
        let world = cx.world();
        let zoom = cx.zoom();
        let params = cx.parameters();
        let mode = cx.mode();
        let pixel_ratio = cx.pixel_ratio();
        let first_load = cx.first_load();
        let selected_features = cx.selected_features();
        let available_images = cx.available_images();
        let unavailable_images = cx.unavailable_images();
        let source_layer = cx.source_layer()?;
        let layers = cx.layers().iter().map(|l| CEvaluatedLayer { inner: l.as_ref() }).collect();
        let raw_cx = core::ptr::from_mut(cx);
        Ok(Self {
            tile,
            canonical,
            world,
            zoom,
            params,
            mode,
            pixel_ratio,
            first_load,
            selected_features,
            available_images,
            unavailable_images,
            source_layer,
            layers,
            raw_cx,
            current: UnsafeCell::new(None),
            layout_text: UnsafeCell::new(String::new()),
            draw_resources: UnsafeCell::new(DynamicBucket::default()),
        })
    }

    /// The files that `eval_draw_resource` added, for the bucket.
    pub(crate) fn take_draw_resources(&mut self) -> Vec<DrawResourceRef> {
        std::mem::take(&mut self.draw_resources.get_mut().draw_resources)
    }
}

pub(crate) struct CLoadedResource {
    pub(crate) id: u64,
    pub(crate) inner: Arc<DecodedResource>,
}

pub(crate) struct CWeakResource {
    pub(crate) weak: Weak<DecodedResource>,
}

pub(crate) struct CResourceDecodeCx<'a> {
    pub(crate) kind: u32,
    pub(crate) url: &'a str,
    pub(crate) bytes: &'a [u8],
}

pub(crate) struct CResourceBuilder<'a> {
    pub(crate) out: &'a mut ResourceDecodeBuilder,
}

fn slice_to_buffer_view(bytes: &[u8]) -> mln_buffer_view {
    mln_buffer_view {
        data: if bytes.is_empty() { core::ptr::null() } else { bytes.as_ptr().cast() },
        size: bytes.len(),
    }
}

pub(crate) struct CBucketBuilder {
    pub(crate) bucket: DynamicBucket,
}

impl CBucketBuilder {
    pub(crate) fn new() -> Self {
        Self { bucket: DynamicBucket::default() }
    }
}

pub(crate) fn projection_ubo_to_c(ubo: ProjectionUBO) -> mln_plugin_projection_ubo {
    mln_plugin_projection_ubo {
        matrix: ubo.matrix,
        fallback_matrix: ubo.fallback_matrix,
        tile_mercator_coords: ubo.tile_mercator_coords,
        clipping_plane: ubo.clipping_plane,
        projection_transition: ubo.projection_transition,
        depth_offset: ubo.depth_offset,
        translate: ubo.translate,
        anchor: ubo.anchor,
        anchor_angles: ubo.anchor_angles,
    }
}

pub(crate) fn projection_ubo_from_c(ubo: &mln_plugin_projection_ubo) -> ProjectionUBO {
    ProjectionUBO {
        matrix: ubo.matrix,
        fallback_matrix: ubo.fallback_matrix,
        tile_mercator_coords: ubo.tile_mercator_coords,
        clipping_plane: ubo.clipping_plane,
        projection_transition: ubo.projection_transition,
        depth_offset: ubo.depth_offset,
        translate: ubo.translate,
        anchor: ubo.anchor,
        anchor_angles: ubo.anchor_angles,
    }
}

fn render_pass_to_flags(pass: RenderPass) -> mln_plugin_render_pass_flags {
    let mut flags = 0;
    if pass & RenderPass::OPAQUE != RenderPass::NONE {
        flags |= MLN_PLUGIN_RENDER_PASS_OPAQUE;
    }
    if pass & RenderPass::TRANSLUCENT != RenderPass::NONE {
        flags |= MLN_PLUGIN_RENDER_PASS_TRANSLUCENT;
    }
    flags
}

fn flag_to_render_pass(flag: mln_plugin_render_pass_flag) -> RenderPass {
    match flag {
        MLN_PLUGIN_RENDER_PASS_OPAQUE => RenderPass::OPAQUE,
        MLN_PLUGIN_RENDER_PASS_TRANSLUCENT => RenderPass::TRANSLUCENT,
        _ => RenderPass::NONE,
    }
}

// ---------------------------------------------------------------------------
// Evaluated layer property accessors
// ---------------------------------------------------------------------------

/// `mln_plugin_evaluated_layer_id()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_evaluated_layer_id(
    layer: *const mln_plugin_evaluated_layer,
    out_id: *mut mln_buffer_view,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let layer = unsafe { arg::<CEvaluatedLayer<'_>>(layer, "layer must not be null") }?;
        // SAFETY: caller's contract.
        let out_id = unsafe { out(out_id, "out_id must not be null") }?;
        let id = layer.inner.style.id.as_bytes();
        out_id.write(mln_buffer_view { data: id.as_ptr().cast(), size: id.len() });
        Ok(())
    })
}

/// `mln_plugin_evaluated_layer_paint_is_constant()`.
///
/// # Safety
///
/// `layer` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_evaluated_layer_paint_is_constant(
    layer: *const mln_plugin_evaluated_layer,
    paint_slot: u32,
) -> bool {
    value_call(false, || {
        // SAFETY: caller's contract.
        let Some(layer) = (unsafe { layer.cast::<CEvaluatedLayer<'_>>().as_ref() }) else {
            return false;
        };
        layer.inner.paint.get(paint_slot as usize).is_some_and(DynamicEvaluated::is_constant)
    })
}

/// `mln_plugin_evaluated_layer_paint_f32()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_evaluated_layer_paint_f32(
    layer: *const mln_plugin_evaluated_layer,
    paint_slot: u32,
    out_value: *mut f32,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let layer = unsafe { arg::<CEvaluatedLayer<'_>>(layer, "layer must not be null") }?;
        // SAFETY: caller's contract.
        let out_value = unsafe { out(out_value, "out_value must not be null") }?;
        out_value.write(layer.paint(paint_slot, "float", DynamicEvaluated::uniform_float)?);
        Ok(())
    })
}

/// `mln_plugin_evaluated_layer_paint_f32_constant_or()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_evaluated_layer_paint_f32_constant_or(
    layer: *const mln_plugin_evaluated_layer,
    paint_slot: u32,
    fallback: f32,
    out_value: *mut f32,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let layer = unsafe { arg::<CEvaluatedLayer<'_>>(layer, "layer must not be null") }?;
        // SAFETY: caller's contract.
        let out_value = unsafe { out(out_value, "out_value must not be null") }?;
        let prop = layer
            .inner
            .paint
            .get(paint_slot as usize)
            .ok_or_else(|| Error::invalid_argument(format!("paint slot {paint_slot} out of range")))?;
        if prop.as_float().is_none() {
            return Err(Error::invalid_argument(format!("paint slot {paint_slot} is not a float property")));
        }
        out_value.write(prop.constant_or_float(fallback));
        Ok(())
    })
}

/// `mln_plugin_evaluated_layer_paint_bool()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_evaluated_layer_paint_bool(
    layer: *const mln_plugin_evaluated_layer,
    paint_slot: u32,
    out_value: *mut bool,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let layer = unsafe { arg::<CEvaluatedLayer<'_>>(layer, "layer must not be null") }?;
        // SAFETY: caller's contract.
        let out_value = unsafe { out(out_value, "out_value must not be null") }?;
        out_value.write(layer.paint(paint_slot, "bool", DynamicEvaluated::uniform_bool)?);
        Ok(())
    })
}

/// `mln_plugin_evaluated_layer_paint_color()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_evaluated_layer_paint_color(
    layer: *const mln_plugin_evaluated_layer,
    paint_slot: u32,
    out_value: *mut mln_plugin_color,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let layer = unsafe { arg::<CEvaluatedLayer<'_>>(layer, "layer must not be null") }?;
        // SAFETY: caller's contract.
        let out_value = unsafe { out(out_value, "out_value must not be null") }?;
        out_value.write(from_color(layer.paint(paint_slot, "color", DynamicEvaluated::uniform_color)?));
        Ok(())
    })
}

/// `mln_plugin_evaluated_layer_paint_color_constant_or()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_evaluated_layer_paint_color_constant_or(
    layer: *const mln_plugin_evaluated_layer,
    paint_slot: u32,
    fallback: mln_plugin_color,
    out_value: *mut mln_plugin_color,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let layer = unsafe { arg::<CEvaluatedLayer<'_>>(layer, "layer must not be null") }?;
        // SAFETY: caller's contract.
        let out_value = unsafe { out(out_value, "out_value must not be null") }?;
        let prop = layer
            .inner
            .paint
            .get(paint_slot as usize)
            .ok_or_else(|| Error::invalid_argument(format!("paint slot {paint_slot} out of range")))?;
        if prop.as_color().is_none() {
            return Err(Error::invalid_argument(format!("paint slot {paint_slot} is not a color property")));
        }
        let val = prop.constant_or_color(crate::plugin_layer::to_color(fallback));
        out_value.write(from_color(val));
        Ok(())
    })
}

/// `mln_plugin_evaluated_layer_paint_vec2()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_evaluated_layer_paint_vec2(
    layer: *const mln_plugin_evaluated_layer,
    paint_slot: u32,
    out_value: *mut mln_plugin_vec2,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let layer = unsafe { arg::<CEvaluatedLayer<'_>>(layer, "layer must not be null") }?;
        // SAFETY: caller's contract.
        let out_value = unsafe { out(out_value, "out_value must not be null") }?;
        let [x, y] = layer.paint(paint_slot, "vec2", DynamicEvaluated::uniform_vec2)?;
        out_value.write(mln_plugin_vec2 { x, y });
        Ok(())
    })
}

/// `mln_plugin_evaluated_layer_paint_lat_lng()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_evaluated_layer_paint_lat_lng(
    layer: *const mln_plugin_evaluated_layer,
    paint_slot: u32,
    out_value: *mut mln_lat_lng,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let layer = unsafe { arg::<CEvaluatedLayer<'_>>(layer, "layer must not be null") }?;
        // SAFETY: caller's contract.
        let out_value = unsafe { out(out_value, "out_value must not be null") }?;
        out_value.write(geo::from_lat_lng(layer.paint(paint_slot, "lat_lng", DynamicEvaluated::uniform_lat_lng)?));
        Ok(())
    })
}

/// `mln_plugin_evaluated_layer_paint_rotation()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_evaluated_layer_paint_rotation(
    layer: *const mln_plugin_evaluated_layer,
    paint_slot: u32,
    out_degrees: *mut f32,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let layer = unsafe { arg::<CEvaluatedLayer<'_>>(layer, "layer must not be null") }?;
        // SAFETY: caller's contract.
        let out_degrees = unsafe { out(out_degrees, "out_degrees must not be null") }?;
        out_degrees.write(layer.paint(paint_slot, "rotation", DynamicEvaluated::uniform_rotation)?.angle() as f32);
        Ok(())
    })
}

/// `mln_plugin_evaluated_layer_paint_string()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_evaluated_layer_paint_string(
    layer: *const mln_plugin_evaluated_layer,
    paint_slot: u32,
    out_value: *mut mln_buffer_view,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let layer = unsafe { arg::<CEvaluatedLayer<'_>>(layer, "layer must not be null") }?;
        // SAFETY: caller's contract.
        let out_value = unsafe { out(out_value, "out_value must not be null") }?;
        let text = layer.paint(paint_slot, "string/enum", |v| v.uniform_str())?;
        out_value.write(mln_buffer_view { data: text.as_ptr().cast(), size: text.len() });
        Ok(())
    })
}

/// `mln_plugin_evaluated_layer_paint_enum()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_evaluated_layer_paint_enum(
    layer: *const mln_plugin_evaluated_layer,
    paint_slot: u32,
    out_index: *mut u32,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let layer = unsafe { arg::<CEvaluatedLayer<'_>>(layer, "layer must not be null") }?;
        // SAFETY: caller's contract.
        let out_index = unsafe { out(out_index, "out_index must not be null") }?;
        let slot = paint_slot as usize;
        let desc = layer
            .inner
            .style
            .dynamic_type()
            .paint_property(slot)
            .ok_or_else(|| Error::invalid_argument(format!("paint slot {paint_slot} out of range")))?;
        let DynamicDefault::Enum { variants, default } = &desc.default else {
            return Err(Error::invalid_argument(format!("paint slot {paint_slot} is not an enum property")));
        };
        let index = layer
            .inner
            .paint
            .get(slot)
            .and_then(|v| v.enum_index(variants, *default))
            .ok_or_else(|| Error::invalid_argument(format!("paint slot {paint_slot} is not an enum property")))?;
        out_index.write(index);
        Ok(())
    })
}

// ---------------------------------------------------------------------------
// Evaluate, Update, Tile, and Prepare contexts
// ---------------------------------------------------------------------------

/// `mln_plugin_evaluate_cx_evaluated()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_evaluate_cx_evaluated(
    cx: *const mln_plugin_evaluate_cx,
) -> *const mln_plugin_evaluated_layer {
    value_call(core::ptr::null(), || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CEvaluateCx<'_>>().as_ref() }) else {
            return core::ptr::null();
        };
        core::ptr::from_ref(cx.evaluated).cast()
    })
}

/// `mln_plugin_get_time_point_ns()`.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn mln_plugin_get_time_point_ns() -> i64 {
    mln_style::time::clock_now_ns()
}

/// `mln_plugin_evaluate_cx_time_point_ns()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_evaluate_cx_time_point_ns(
    cx: *const mln_plugin_evaluate_cx,
    out_has_time: *mut bool,
    out_time_ns: *mut i64,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { arg::<CEvaluateCx<'_>>(cx, "cx must not be null") }?;
        if out_has_time.is_null() || out_time_ns.is_null() {
            return Err(Error::invalid_argument("out_has_time and out_time_ns must not be null"));
        }
        match cx.time_point {
            Some(t) => {
                // SAFETY: non-null and caller's contract.
                unsafe {
                    out_has_time.write(true);
                    out_time_ns.write(instant_to_ns(t));
                }
            }
            None => {
                // SAFETY: non-null and caller's contract.
                unsafe {
                    out_has_time.write(false);
                    out_time_ns.write(0);
                }
            }
        }
        Ok(())
    })
}

/// `mln_plugin_update_cx_evaluated()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_update_cx_evaluated(
    cx: *const mln_plugin_update_cx,
) -> *const mln_plugin_evaluated_layer {
    value_call(core::ptr::null(), || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CUpdateCx<'_, '_, '_>>().as_ref() }) else {
            return core::ptr::null();
        };
        (&raw const cx.evaluated).cast()
    })
}

/// `mln_plugin_update_cx_source_max_zoom()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_update_cx_source_max_zoom(
    cx: *const mln_plugin_update_cx,
    out_has_max_zoom: *mut bool,
    out_max_zoom: *mut u8,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { arg::<CUpdateCx<'_, '_, '_>>(cx, "cx must not be null") }?;
        if out_has_max_zoom.is_null() || out_max_zoom.is_null() {
            return Err(Error::invalid_argument("out_has_max_zoom and out_max_zoom must not be null"));
        }
        match cx.source_max_zoom {
            Some(z) => {
                // SAFETY: non-null and caller's contract.
                unsafe {
                    out_has_max_zoom.write(true);
                    out_max_zoom.write(z);
                }
            }
            None => {
                // SAFETY: non-null and caller's contract.
                unsafe {
                    out_has_max_zoom.write(false);
                    out_max_zoom.write(0);
                }
            }
        }
        Ok(())
    })
}

/// `mln_plugin_update_cx_tile_count()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_update_cx_tile_count(cx: *const mln_plugin_update_cx) -> usize {
    value_call(0, || {
        // SAFETY: caller's contract.
        unsafe { cx.cast::<CUpdateCx<'_, '_, '_>>().as_ref() }.map_or(0, |cx| cx.tiles.len())
    })
}

/// `mln_plugin_update_cx_tile()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_update_cx_tile(
    cx: *const mln_plugin_update_cx,
    index: usize,
) -> *const mln_plugin_tile {
    value_call(core::ptr::null(), || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CUpdateCx<'_, '_, '_>>().as_ref() }) else {
            return core::ptr::null();
        };
        cx.tiles.get(index).map_or(core::ptr::null(), |t| core::ptr::from_ref(t).cast())
    })
}

/// `mln_plugin_update_cx_pick_tiles()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_update_cx_pick_tiles(
    cx: *mut mln_plugin_update_cx,
    tiles: *const mln_tile_id,
    tile_count: usize,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { arg::<CUpdateCx<'_, '_, '_>>(cx, "cx must not be null") }?;
        if tile_count > 0 && tiles.is_null() {
            return Err(Error::invalid_argument("tiles is null with a nonzero tile_count"));
        }
        // SAFETY: non-null when tile_count > 0, and caller's contract.
        let raw = if tile_count == 0 { &[] } else { unsafe { core::slice::from_raw_parts(tiles, tile_count) } };
        let parsed: Result<Vec<OverscaledTileID>, Error> = raw.iter().copied().map(overscaled_tile_id).collect();
        // SAFETY: `cx.raw_cx` lives for the enclosing synchronous `update` call.
        unsafe { (*cx.raw_cx).pick_tiles(parsed?) };
        Ok(())
    })
}

/// `mln_plugin_tile_cx_evaluated()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_cx_evaluated(
    cx: *const mln_plugin_tile_cx,
) -> *const mln_plugin_evaluated_layer {
    value_call(core::ptr::null(), || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CTileCx<'_, '_, '_>>().as_ref() }) else {
            return core::ptr::null();
        };
        (&raw const cx.evaluated).cast()
    })
}

/// `mln_plugin_tile_cx_resources()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_cx_resources(cx: *mut mln_plugin_tile_cx) -> *mut mln_plugin_resources {
    value_call(core::ptr::null_mut(), || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CTileCx<'_, '_, '_>>().as_ref() }) else {
            return core::ptr::null_mut();
        };
        (&raw const cx.res).cast_mut().cast()
    })
}

/// `mln_plugin_tile_cx_projection_variant()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_cx_projection_variant(
    cx: *const mln_plugin_tile_cx,
) -> mln_plugin_projection_variant {
    value_call(MLN_PLUGIN_PROJECTION_VARIANT_MERCATOR, || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CTileCx<'_, '_, '_>>().as_ref() }) else {
            return MLN_PLUGIN_PROJECTION_VARIANT_MERCATOR;
        };
        from_projection_variant(cx.projection_variant)
    })
}

/// `mln_plugin_tile_cx_frame()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_cx_frame(cx: *const mln_plugin_tile_cx) -> *const mln_plugin_frame {
    value_call(core::ptr::null(), || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CTileCx<'_, '_, '_>>().as_ref() }) else {
            return core::ptr::null();
        };
        (&raw const cx.frame).cast()
    })
}

/// `mln_plugin_tile_cx_tile()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_cx_tile(cx: *const mln_plugin_tile_cx) -> *const mln_plugin_tile {
    value_call(core::ptr::null(), || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CTileCx<'_, '_, '_>>().as_ref() }) else {
            return core::ptr::null();
        };
        (&raw const cx.tile).cast()
    })
}

/// `mln_plugin_tile_cx_get_paint_resource()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_cx_get_paint_resource(
    cx: *const mln_plugin_tile_cx,
    paint_slot: u32,
) -> *mut mln_plugin_loaded_resource {
    value_call(core::ptr::null_mut(), || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CTileCx<'_, '_, '_>>().as_ref() }) else {
            return core::ptr::null_mut();
        };
        let Some((id, inner)) = cx.paint_resources.get(paint_slot).and_then(|r| r.loaded()) else {
            return core::ptr::null_mut();
        };
        Box::into_raw(Box::new(CLoadedResource { id, inner })).cast()
    })
}

/// `mln_plugin_prepare_cx_evaluated()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_prepare_cx_evaluated(
    cx: *const mln_plugin_prepare_cx,
) -> *const mln_plugin_evaluated_layer {
    value_call(core::ptr::null(), || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CPrepareCx<'_, '_, '_>>().as_ref() }) else {
            return core::ptr::null();
        };
        (&raw const cx.evaluated).cast()
    })
}

/// `mln_plugin_prepare_cx_frame()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_prepare_cx_frame(
    cx: *const mln_plugin_prepare_cx,
) -> *const mln_plugin_frame {
    value_call(core::ptr::null(), || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CPrepareCx<'_, '_, '_>>().as_ref() }) else {
            return core::ptr::null();
        };
        (&raw const cx.frame).cast()
    })
}

/// `mln_plugin_prepare_cx_resources()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_prepare_cx_resources(
    cx: *mut mln_plugin_prepare_cx,
) -> *mut mln_plugin_resources {
    value_call(core::ptr::null_mut(), || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CPrepareCx<'_, '_, '_>>().as_ref() }) else {
            return core::ptr::null_mut();
        };
        (&raw const cx.res).cast_mut().cast()
    })
}

/// `mln_plugin_prepare_cx_projection_variant()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_prepare_cx_projection_variant(
    cx: *const mln_plugin_prepare_cx,
) -> mln_plugin_projection_variant {
    value_call(MLN_PLUGIN_PROJECTION_VARIANT_MERCATOR, || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CPrepareCx<'_, '_, '_>>().as_ref() }) else {
            return MLN_PLUGIN_PROJECTION_VARIANT_MERCATOR;
        };
        from_projection_variant(cx.projection_variant)
    })
}

/// `mln_plugin_prepare_cx_tile_count()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_prepare_cx_tile_count(cx: *const mln_plugin_prepare_cx) -> usize {
    value_call(0, || {
        // SAFETY: caller's contract.
        unsafe { cx.cast::<CPrepareCx<'_, '_, '_>>().as_ref() }.map_or(0, |cx| cx.tiles.len())
    })
}

/// `mln_plugin_prepare_cx_tile()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_prepare_cx_tile(
    cx: *const mln_plugin_prepare_cx,
    index: usize,
) -> *const mln_plugin_tile {
    value_call(core::ptr::null(), || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CPrepareCx<'_, '_, '_>>().as_ref() }) else {
            return core::ptr::null();
        };
        cx.tiles.get(index).map_or(core::ptr::null(), |t| core::ptr::from_ref(t).cast())
    })
}

/// `mln_plugin_prepare_cx_get_paint_resource()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_prepare_cx_get_paint_resource(
    cx: *const mln_plugin_prepare_cx,
    paint_slot: u32,
) -> *mut mln_plugin_loaded_resource {
    value_call(core::ptr::null_mut(), || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CPrepareCx<'_, '_, '_>>().as_ref() }) else {
            return core::ptr::null_mut();
        };
        let Some((id, inner)) = cx.paint_resources.get(paint_slot).and_then(|r| r.loaded()) else {
            return core::ptr::null_mut();
        };
        Box::into_raw(Box::new(CLoadedResource { id, inner })).cast()
    })
}

/// `mln_plugin_prepare_cx_tile_resources()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_prepare_cx_tile_resources(
    cx: *const mln_plugin_prepare_cx,
    tile_id: mln_tile_id,
) -> *mut c_void {
    value_call(core::ptr::null_mut(), || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CPrepareCx<'_, '_, '_>>().as_ref() }) else {
            return core::ptr::null_mut();
        };
        let Ok(id) = overscaled_tile_id(tile_id) else {
            return core::ptr::null_mut();
        };
        // SAFETY: `cx.raw_cx` lives for the enclosing synchronous `prepare` call.
        unsafe { (*cx.raw_cx).tile_state(&id) }
            .and_then(|any| any.downcast_ref::<CTileState>())
            .map_or(core::ptr::null_mut(), |state| state.ptr)
    })
}

/// `mln_plugin_prepare_cx_take_tile_changes()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_prepare_cx_take_tile_changes(
    cx: *mut mln_plugin_prepare_cx,
    tile_id: mln_tile_id,
) -> mln_plugin_tile_change_flags {
    value_call(0, || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CPrepareCx<'_, '_, '_>>().as_ref() }) else {
            return 0;
        };
        let Ok(id) = overscaled_tile_id(tile_id) else {
            return 0;
        };
        // SAFETY: `cx.raw_cx` lives for the enclosing synchronous `prepare` call.
        let changes = unsafe { (*cx.raw_cx).take_tile_changes(&id) };
        let mut flags = 0;
        if changes.paint {
            flags |= MLN_PLUGIN_TILE_CHANGE_PAINT;
        }
        if changes.opacity {
            flags |= MLN_PLUGIN_TILE_CHANGE_OPACITY;
        }
        if changes.dynamic {
            flags |= MLN_PLUGIN_TILE_CHANGE_DYNAMIC;
        }
        if changes.sort {
            flags |= MLN_PLUGIN_TILE_CHANGE_SORT;
        }
        flags
    })
}

/// `mln_plugin_prepare_cx_picked_tile_count()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_prepare_cx_picked_tile_count(cx: *const mln_plugin_prepare_cx) -> usize {
    value_call(0, || {
        // SAFETY: caller's contract.
        unsafe { cx.cast::<CPrepareCx<'_, '_, '_>>().as_ref() }.map_or(0, |cx| cx.picked.len())
    })
}

/// `mln_plugin_prepare_cx_picked_tile()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_prepare_cx_picked_tile(
    cx: *const mln_plugin_prepare_cx,
    index: usize,
    out_tile_id: *mut mln_tile_id,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { arg::<CPrepareCx<'_, '_, '_>>(cx, "cx must not be null") }?;
        // SAFETY: caller's contract.
        let out_tile_id = unsafe { out(out_tile_id, "out_tile_id must not be null") }?;
        let tile = cx
            .picked
            .get(index)
            .copied()
            .ok_or_else(|| Error::new(ErrorKind::NotFound, "picked tile index out of range"))?;
        out_tile_id.write(from_overscaled_tile_id(tile));
        Ok(())
    })
}

/// `mln_plugin_prepare_cx_read_shared_target()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_prepare_cx_read_shared_target(
    cx: *mut mln_plugin_prepare_cx,
    name: mln_buffer_view,
) -> *mut mln_plugin_texture {
    value_call(core::ptr::null_mut(), || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CPrepareCx<'_, '_, '_>>().as_ref() }) else {
            return core::ptr::null_mut();
        };
        // SAFETY: caller's contract.
        let Ok(name) = (unsafe { buffer::text(name, "name") }) else {
            return core::ptr::null_mut();
        };
        // SAFETY: `cx.raw_cx` lives for the enclosing synchronous `prepare` call.
        let Some(tex) = (unsafe { (*cx.raw_cx).read_target(name) }) else {
            return core::ptr::null_mut();
        };
        Box::into_raw(Box::new(CTexture { inner: tex })).cast()
    })
}

/// `mln_plugin_prepare_cx_destination_size()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_prepare_cx_destination_size(
    cx: *const mln_plugin_prepare_cx,
    out_width: *mut u32,
    out_height: *mut u32,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { arg::<CPrepareCx<'_, '_, '_>>(cx, "cx must not be null") }?;
        // SAFETY: caller's contract.
        let out_width = unsafe { out(out_width, "out_width must not be null") }?;
        // SAFETY: caller's contract.
        let out_height = unsafe { out(out_height, "out_height must not be null") }?;
        // SAFETY: `cx.raw_cx` lives for the enclosing synchronous `prepare` call.
        let size = unsafe { (*cx.raw_cx).destination_size() };
        out_width.write(size.width);
        out_height.write(size.height);
        Ok(())
    })
}

/// `mln_plugin_prepare_cx_shared_target_info()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_prepare_cx_shared_target_info(
    cx: *const mln_plugin_prepare_cx,
    name: mln_buffer_view,
    out_info: *mut mln_plugin_shared_target_info,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { arg::<CPrepareCx<'_, '_, '_>>(cx, "cx must not be null") }?;
        // SAFETY: caller's contract.
        let name = unsafe { buffer::text(name, "name") }?;
        // SAFETY: `cx.raw_cx` lives for the enclosing synchronous `prepare` call.
        let (size, kind) = unsafe { (*cx.raw_cx).target_info(name) }
            .ok_or_else(|| Error::new(ErrorKind::NotFound, format!("shared target '{name}' not found")))?;
        let info = mln_plugin_shared_target_info {
            size: 0,
            width: size.width,
            height: size.height,
            channel_type: from_channel_type(kind),
        };
        // SAFETY: caller's contract.
        unsafe { write_sized(out_info, &info) }
    })
}

/// `mln_plugin_prepare_cx_style_image_version()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_prepare_cx_style_image_version(cx: *const mln_plugin_prepare_cx) -> u64 {
    value_call(0, || {
        // SAFETY: caller's contract.
        unsafe { cx.cast::<CPrepareCx<'_, '_, '_>>().as_ref() }.map_or(0, |cx| cx.images.images_version())
    })
}

/// `mln_plugin_prepare_cx_style_image_info()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_prepare_cx_style_image_info(
    cx: *const mln_plugin_prepare_cx,
    name: mln_buffer_view,
    out_info: *mut mln_plugin_style_image_info,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { arg::<CPrepareCx<'_, '_, '_>>(cx, "cx must not be null") }?;
        // SAFETY: caller's contract.
        let name = unsafe { buffer::text(name, "name") }?;
        let img = cx
            .images
            .image(name)
            .ok_or_else(|| Error::new(ErrorKind::NotFound, format!("style image '{name}' not found")))?;
        let info = mln_plugin_style_image_info {
            size: 0,
            width: img.image.size.width,
            height: img.image.size.height,
            pixel_ratio: img.pixel_ratio,
            sdf: img.sdf,
        };
        // SAFETY: caller's contract.
        unsafe { write_sized(out_info, &info) }
    })
}

/// `mln_plugin_prepare_cx_style_image_pixels()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_prepare_cx_style_image_pixels(
    cx: *const mln_plugin_prepare_cx,
    name: mln_buffer_view,
    out_pixels: *mut mln_buffer_view,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { arg::<CPrepareCx<'_, '_, '_>>(cx, "cx must not be null") }?;
        // SAFETY: caller's contract.
        let out_pixels = unsafe { out(out_pixels, "out_pixels must not be null") }?;
        // SAFETY: caller's contract.
        let name = unsafe { buffer::text(name, "name") }?;
        let img = cx
            .images
            .image(name)
            .ok_or_else(|| Error::new(ErrorKind::NotFound, format!("style image '{name}' not found")))?;
        let bytes = img.image.data.as_slice();
        out_pixels.write(mln_buffer_view {
            data: if bytes.is_empty() { core::ptr::null() } else { bytes.as_ptr().cast() },
            size: bytes.len(),
        });
        Ok(())
    })
}

/// `mln_plugin_prepare_cx_request_repaint()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_prepare_cx_request_repaint(cx: *mut mln_plugin_prepare_cx) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { arg::<CPrepareCx<'_, '_, '_>>(cx, "cx must not be null") }?;
        // SAFETY: `cx.raw_cx` lives for the enclosing synchronous `prepare` call.
        unsafe { (*cx.raw_cx).request_repaint() };
        Ok(())
    })
}

/// `mln_plugin_prepare_cx_request_repaint_after_ns()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_prepare_cx_request_repaint_after_ns(
    cx: *mut mln_plugin_prepare_cx,
    delay_ns: u64,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { arg::<CPrepareCx<'_, '_, '_>>(cx, "cx must not be null") }?;
        // SAFETY: `cx.raw_cx` lives for the enclosing synchronous `prepare` call.
        unsafe { (*cx.raw_cx).request_repaint_after(Duration::from_nanos(delay_ns)) };
        Ok(())
    })
}

// ---------------------------------------------------------------------------
// Tile and bucket accessors
// ---------------------------------------------------------------------------

/// `mln_plugin_tile_id()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_id(
    tile: *const mln_plugin_tile,
    out_tile_id: *mut mln_tile_id,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let tile = unsafe { arg::<CTile<'_>>(tile, "tile must not be null") }?;
        // SAFETY: caller's contract.
        let out_tile_id = unsafe { out(out_tile_id, "out_tile_id must not be null") }?;
        out_tile_id.write(from_overscaled_tile_id(tile.inner.id()));
        Ok(())
    })
}

/// `mln_plugin_tile_draw_id()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_draw_id(
    tile: *const mln_plugin_tile,
    out_tile_id: *mut mln_tile_id,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let tile = unsafe { arg::<CTile<'_>>(tile, "tile must not be null") }?;
        // SAFETY: caller's contract.
        let out_tile_id = unsafe { out(out_tile_id, "out_tile_id must not be null") }?;
        out_tile_id.write(from_overscaled_tile_id(tile.inner.draw_id()));
        Ok(())
    })
}

/// `mln_plugin_tile_render_passes()`.
///
/// # Safety
///
/// `tile` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_render_passes(
    tile: *const mln_plugin_tile,
) -> mln_plugin_render_pass_flags {
    value_call(0, || {
        // SAFETY: caller's contract.
        let Some(tile) = (unsafe { tile.cast::<CTile<'_>>().as_ref() }) else {
            return 0;
        };
        render_pass_to_flags(tile.inner.render_passes())
    })
}

/// `mln_plugin_tile_has_data_for_pass()`.
///
/// # Safety
///
/// `tile` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_has_data_for_pass(
    tile: *const mln_plugin_tile,
    pass: mln_plugin_render_pass_flag,
) -> bool {
    value_call(false, || {
        // SAFETY: caller's contract.
        let Some(tile) = (unsafe { tile.cast::<CTile<'_>>().as_ref() }) else {
            return false;
        };
        tile.inner.has_data_for_pass(flag_to_render_pass(pass))
    })
}

/// `mln_plugin_tile_geometry_data()`.
///
/// # Safety
///
/// `tile` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_geometry_data(
    tile: *const mln_plugin_tile,
) -> *const mln_plugin_tile_geometry {
    value_call(core::ptr::null(), || {
        // SAFETY: caller's contract.
        let Some(tile) = (unsafe { tile.cast::<CTile<'_>>().as_ref() }) else {
            return core::ptr::null();
        };
        tile.bucket.as_ref().map_or(core::ptr::null(), |b| core::ptr::from_ref(b).cast())
    })
}

/// `mln_plugin_tile_geometry_vertices()`.
///
/// # Safety
///
/// `tile` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_geometry_vertices(
    tile: *const mln_plugin_tile,
    stream_index: usize,
) -> *mut mln_plugin_vertex_buffer {
    value_call(core::ptr::null_mut(), || {
        // SAFETY: caller's contract.
        let Some(tile) = (unsafe { tile.cast::<CTile<'_>>().as_ref() }) else {
            return core::ptr::null_mut();
        };
        let DynamicTileData::Geometry { bucket, geometry, .. } = tile.inner.data() else {
            return core::ptr::null_mut();
        };
        let Some(stream) = bucket.vertices.get(stream_index) else {
            return core::ptr::null_mut();
        };
        let Some(buf) = bucket_vertices(geometry, &stream.bytes) else {
            return core::ptr::null_mut();
        };
        Box::into_raw(Box::new(CVertexBuffer { inner: buf })).cast()
    })
}

/// `mln_plugin_tile_geometry_indexes()`.
///
/// # Safety
///
/// `tile` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_geometry_indexes(
    tile: *const mln_plugin_tile,
    stream_index: usize,
) -> *mut mln_plugin_index_buffer {
    value_call(core::ptr::null_mut(), || {
        // SAFETY: caller's contract.
        let Some(tile) = (unsafe { tile.cast::<CTile<'_>>().as_ref() }) else {
            return core::ptr::null_mut();
        };
        let DynamicTileData::Geometry { bucket, geometry, .. } = tile.inner.data() else {
            return core::ptr::null_mut();
        };
        let Some(indexes) = bucket.indexes.get(stream_index) else {
            return core::ptr::null_mut();
        };
        let Some(buf) = bucket_indexes(geometry, indexes) else {
            return core::ptr::null_mut();
        };
        Box::into_raw(Box::new(CIndexBuffer { inner: buf })).cast()
    })
}

/// `mln_plugin_tile_paint_attributes()`.
///
/// # Safety
///
/// Each pointer is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_paint_attributes(
    tile: *const mln_plugin_tile,
    res: *mut mln_plugin_resources,
    evaluated: *const mln_plugin_evaluated_layer,
) -> *mut mln_plugin_paint_attributes {
    value_call(core::ptr::null_mut(), || {
        // SAFETY: caller's contract.
        let Some(tile) = (unsafe { tile.cast::<CTile<'_>>().as_ref() }) else {
            return core::ptr::null_mut();
        };
        // SAFETY: caller's contract.
        let Some(res) = (unsafe { res.cast::<CResources>().as_ref() }) else {
            return core::ptr::null_mut();
        };
        // SAFETY: caller's contract.
        let Some(evaluated) = (unsafe { evaluated.cast::<CEvaluatedLayer<'_>>().as_ref() }) else {
            return core::ptr::null_mut();
        };
        let DynamicTileData::Geometry { bucket, geometry, .. } = tile.inner.data() else {
            return core::ptr::null_mut();
        };
        let Some(binders) = bucket.binders.get(&evaluated.inner.style.id) else {
            return core::ptr::null_mut();
        };
        let vertices = res.with_default(None, |r| {
            paint_vertices(r, geometry, &binders.interleaved_vertex_buffer, binders.depends_on_feature_state())
        });
        let paint = binders.paint(evaluated.inner.style.dynamic_type(), &evaluated.inner.paint, vertices.as_ref());
        Box::into_raw(Box::new(CPaintAttributes { inner: paint })).cast()
    })
}

const _: () = {
    assert!(size_of::<DynamicPlacementState>() == size_of::<mln_plugin_placement_item_state>());
    assert!(align_of::<DynamicPlacementState>() == align_of::<mln_plugin_placement_item_state>());
    assert!(
        core::mem::offset_of!(DynamicPlacementState, opacity)
            == core::mem::offset_of!(mln_plugin_placement_item_state, opacity)
    );
    assert!(
        core::mem::offset_of!(DynamicPlacementState, placed)
            == core::mem::offset_of!(mln_plugin_placement_item_state, placed)
    );
};

/// `mln_plugin_tile_placement_version()`.
///
/// # Safety
///
/// `tile` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_placement_version(tile: *const mln_plugin_tile) -> u64 {
    value_call(0, || {
        // SAFETY: caller's contract.
        let Some(tile) = (unsafe { tile.cast::<CTile<'_>>().as_ref() }) else {
            return 0;
        };
        let DynamicTileData::Geometry { bucket, .. } = tile.inner.data() else {
            return 0;
        };
        bucket.placement_version
    })
}

/// `mln_plugin_tile_placement_states()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_placement_states(
    tile: *const mln_plugin_tile,
    out_states: *mut *const mln_plugin_placement_item_state,
    out_count: *mut usize,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let tile = unsafe { arg::<CTile<'_>>(tile, "tile must not be null") }?;
        if out_states.is_null() || out_count.is_null() {
            return Err(Error::invalid_argument("out_states and out_count must not be null"));
        }
        let states: &[DynamicPlacementState] = match tile.inner.data() {
            DynamicTileData::Geometry { bucket, .. } => &bucket.placement_states,
            _ => &[],
        };
        let ptr = if states.is_empty() {
            core::ptr::null()
        } else {
            states.as_ptr().cast::<mln_plugin_placement_item_state>()
        };
        // SAFETY: non-null, layout verified by const assertions above, and caller's contract.
        unsafe {
            out_states.write(ptr);
            out_count.write(states.len());
        }
        Ok(())
    })
}

/// `mln_plugin_tile_raster_info()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_raster_info(
    tile: *const mln_plugin_tile,
    out_info: *mut mln_plugin_raster_tile_info,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let tile = unsafe { arg::<CTile<'_>>(tile, "tile must not be null") }?;
        let DynamicTileData::Raster(raster) = tile.inner.data() else {
            return Err(Error::new(ErrorKind::NotFound, "tile does not hold raster data"));
        };
        let img = raster.image();
        let data = &img.data;
        let info = mln_plugin_raster_tile_info {
            size: size_of::<mln_plugin_raster_tile_info>() as u32,
            image_id: {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                raster.id().hash(&mut h);
                h.finish()
            },
            width: img.size.width,
            height: img.size.height,
            pixels: mln_buffer_view { data: data.as_ptr().cast(), size: data.len() },
        };
        // SAFETY: caller's contract.
        unsafe { write_sized(out_info, &info) }
    })
}

/// `mln_plugin_tile_get_resource()`.
///
/// # Safety
///
/// `tile` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_get_resource(
    tile: *const mln_plugin_tile,
    index: usize,
) -> *mut mln_plugin_loaded_resource {
    value_call(core::ptr::null_mut(), || {
        // SAFETY: caller's contract.
        let Some(tile) = (unsafe { tile.cast::<CTile<'_>>().as_ref() }) else {
            return core::ptr::null_mut();
        };
        let DynamicTileData::Geometry { bucket, .. } = tile.inner.data() else {
            return core::ptr::null_mut();
        };
        let Some(resource) = bucket.held.get(index) else {
            return core::ptr::null_mut();
        };
        let Some((id, inner)) = resource.loaded() else {
            return core::ptr::null_mut();
        };
        Box::into_raw(Box::new(CLoadedResource { id, inner })).cast()
    })
}

/// `mln_plugin_loaded_resource_id()`.
///
/// # Safety
///
/// `resource` is null or a valid handle.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_loaded_resource_id(resource: *const mln_plugin_loaded_resource) -> u64 {
    value_call(0, || {
        // SAFETY: caller's contract.
        unsafe { resource.cast::<CLoadedResource>().as_ref() }.map_or(0, |r| r.id)
    })
}

/// `mln_plugin_loaded_resource_buffer_count()`.
///
/// # Safety
///
/// `resource` is null or a valid handle.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_loaded_resource_buffer_count(
    resource: *const mln_plugin_loaded_resource,
) -> usize {
    value_call(0, || {
        // SAFETY: caller's contract.
        unsafe { resource.cast::<CLoadedResource>().as_ref() }.map_or(0, |r| r.inner.buffers.len())
    })
}

/// `mln_plugin_loaded_resource_buffer()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_loaded_resource_buffer(
    resource: *const mln_plugin_loaded_resource,
    index: usize,
    out_bytes: *mut mln_buffer_view,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let r = unsafe { arg::<CLoadedResource>(resource, "resource must not be null") }?;
        // SAFETY: caller's contract.
        let out_bytes = unsafe { out(out_bytes, "out_bytes must not be null") }?;
        let buf = r
            .inner
            .buffers
            .get(index)
            .ok_or_else(|| Error::new(ErrorKind::NotFound, format!("buffer index {index} out of range")))?;
        out_bytes.write(slice_to_buffer_view(&buf.bytes));
        Ok(())
    })
}

/// `mln_plugin_loaded_resource_image_count()`.
///
/// # Safety
///
/// `resource` is null or a valid handle.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_loaded_resource_image_count(
    resource: *const mln_plugin_loaded_resource,
) -> usize {
    value_call(0, || {
        // SAFETY: caller's contract.
        unsafe { resource.cast::<CLoadedResource>().as_ref() }.map_or(0, |r| r.inner.images.len())
    })
}

/// `mln_plugin_loaded_resource_image()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_loaded_resource_image(
    resource: *const mln_plugin_loaded_resource,
    index: usize,
    out_image: *mut mln_plugin_decoded_image,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let r = unsafe { arg::<CLoadedResource>(resource, "resource must not be null") }?;
        let img = r
            .inner
            .images
            .get(index)
            .ok_or_else(|| Error::new(ErrorKind::NotFound, format!("image index {index} out of range")))?;
        let raw = mln_plugin_decoded_image {
            size: size_of::<mln_plugin_decoded_image>() as u32,
            width: img.width,
            height: img.height,
            alpha: if img.premultiplied {
                MLN_PLUGIN_IMAGE_ALPHA_PREMULTIPLIED
            } else {
                MLN_PLUGIN_IMAGE_ALPHA_STRAIGHT
            },
            pixels: slice_to_buffer_view(&img.pixels),
        };
        // SAFETY: caller's contract.
        unsafe { write_sized(out_image, &raw) }
    })
}

/// `mln_plugin_loaded_resource_downgrade()`.
///
/// # Safety
///
/// `resource` is null or a valid handle.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_loaded_resource_downgrade(
    resource: *const mln_plugin_loaded_resource,
) -> *mut mln_plugin_weak_resource {
    value_call(core::ptr::null_mut(), || {
        // SAFETY: caller's contract.
        let Some(r) = (unsafe { resource.cast::<CLoadedResource>().as_ref() }) else {
            return core::ptr::null_mut();
        };
        Box::into_raw(Box::new(CWeakResource { weak: Arc::downgrade(&r.inner) })).cast()
    })
}

/// `mln_plugin_loaded_resource_release()`.
///
/// # Safety
///
/// `resource` is null or a handle returned by `mln_plugin_tile_get_resource()`.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_loaded_resource_release(resource: *mut mln_plugin_loaded_resource) {
    value_call((), || {
        if !resource.is_null() {
            // SAFETY: caller transfers ownership back from Box::into_raw.
            drop(unsafe { Box::from_raw(resource.cast::<CLoadedResource>()) });
        }
    });
}

/// `mln_plugin_weak_resource_is_alive()`.
///
/// # Safety
///
/// `resource` is null or a valid weak resource handle.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_weak_resource_is_alive(resource: *const mln_plugin_weak_resource) -> bool {
    value_call(false, || {
        // SAFETY: caller's contract.
        unsafe { resource.cast::<CWeakResource>().as_ref() }.is_some_and(|r| r.weak.strong_count() > 0)
    })
}

/// `mln_plugin_weak_resource_release()`.
///
/// # Safety
///
/// `resource` is null or a valid weak resource handle.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_weak_resource_release(resource: *mut mln_plugin_weak_resource) {
    value_call((), || {
        if !resource.is_null() {
            // SAFETY: caller transfers ownership back from Box::into_raw.
            drop(unsafe { Box::from_raw(resource.cast::<CWeakResource>()) });
        }
    });
}

// ---------------------------------------------------------------------------
// Worker resource decode context & builder
// ---------------------------------------------------------------------------

/// `mln_plugin_resource_decode_cx_kind()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_resource_decode_cx_kind(cx: *const mln_plugin_resource_decode_cx) -> u32 {
    value_call(0, || {
        // SAFETY: caller's contract.
        unsafe { cx.cast::<CResourceDecodeCx<'_>>().as_ref() }.map_or(0, |cx| cx.kind)
    })
}

/// `mln_plugin_resource_decode_cx_url()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_resource_decode_cx_url(
    cx: *const mln_plugin_resource_decode_cx,
) -> mln_buffer_view {
    value_call(mln_buffer_view { data: core::ptr::null(), size: 0 }, || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CResourceDecodeCx<'_>>().as_ref() }) else {
            return mln_buffer_view { data: core::ptr::null(), size: 0 };
        };
        slice_to_buffer_view(cx.url.as_bytes())
    })
}

/// `mln_plugin_resource_decode_cx_bytes()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_resource_decode_cx_bytes(
    cx: *const mln_plugin_resource_decode_cx,
) -> mln_buffer_view {
    value_call(mln_buffer_view { data: core::ptr::null(), size: 0 }, || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CResourceDecodeCx<'_>>().as_ref() }) else {
            return mln_buffer_view { data: core::ptr::null(), size: 0 };
        };
        slice_to_buffer_view(cx.bytes)
    })
}

/// `mln_plugin_resource_builder_set_layout()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_resource_builder_set_layout(
    builder: *mut mln_plugin_resource_builder,
    bytes: mln_buffer_view,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let builder = unsafe { arg_mut::<CResourceBuilder<'_>>(builder, "builder must not be null") }?;
        // SAFETY: caller's contract.
        let bytes = unsafe { buffer::bytes(bytes, "bytes") }?;
        builder.out.set_layout(bytes);
        Ok(())
    })
}

/// `mln_plugin_resource_builder_add_buffer()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_resource_builder_add_buffer(
    builder: *mut mln_plugin_resource_builder,
    bytes: mln_buffer_view,
    out_index: *mut usize,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let builder = unsafe { arg_mut::<CResourceBuilder<'_>>(builder, "builder must not be null") }?;
        // SAFETY: caller's contract.
        let out_index = unsafe { out(out_index, "out_index must not be null") }?;
        // SAFETY: caller's contract.
        let bytes = unsafe { buffer::bytes(bytes, "bytes") }?;
        out_index.write(builder.out.add_buffer(bytes));
        Ok(())
    })
}

/// `mln_plugin_resource_builder_add_encoded_image()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_resource_builder_add_encoded_image(
    builder: *mut mln_plugin_resource_builder,
    bytes: mln_buffer_view,
    alpha: mln_plugin_image_alpha,
    out_index: *mut usize,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let builder = unsafe { arg_mut::<CResourceBuilder<'_>>(builder, "builder must not be null") }?;
        // SAFETY: caller's contract.
        let out_index = unsafe { out(out_index, "out_index must not be null") }?;
        // SAFETY: caller's contract.
        let bytes = unsafe { buffer::bytes(bytes, "bytes") }?;
        let premultiplied = match alpha {
            MLN_PLUGIN_IMAGE_ALPHA_PREMULTIPLIED => true,
            MLN_PLUGIN_IMAGE_ALPHA_STRAIGHT => false,
            other => {
                return Err(Error::invalid_argument(format!("unknown mln_plugin_image_alpha {other}")));
            }
        };
        out_index.write(builder.out.add_encoded_image(bytes, premultiplied));
        Ok(())
    })
}

/// `mln_plugin_tile_pixels_to_tile_units()`.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_pixels_to_tile_units(
    tile_id: mln_tile_id,
    pixels: f32,
    zoom: f32,
) -> f32 {
    value_call(0.0, || {
        let Ok(id) = unwrapped_tile_id(tile_id) else {
            return 0.0;
        };
        id.pixels_to_tile_units(pixels, zoom)
    })
}

/// `mln_plugin_tile_geometry_vertex_stream_count()`.
///
/// # Safety
///
/// `geometry` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_geometry_vertex_stream_count(
    geometry: *const mln_plugin_tile_geometry,
) -> usize {
    value_call(0, || {
        // SAFETY: caller's contract.
        unsafe { geometry.cast::<CBucket<'_>>().as_ref() }.map_or(0, |b| b.inner.vertices.len())
    })
}

/// `mln_plugin_tile_geometry_vertex_count()`.
///
/// # Safety
///
/// `geometry` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_geometry_vertex_count(
    geometry: *const mln_plugin_tile_geometry,
    stream_index: usize,
) -> usize {
    value_call(0, || {
        // SAFETY: caller's contract.
        unsafe { geometry.cast::<CBucket<'_>>().as_ref() }
            .and_then(|b| b.inner.vertices.get(stream_index))
            .map_or(0, |s| s.vertex_count)
    })
}

/// `mln_plugin_tile_geometry_vertex_stride()`.
///
/// # Safety
///
/// `geometry` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_geometry_vertex_stride(
    geometry: *const mln_plugin_tile_geometry,
    stream_index: usize,
) -> u32 {
    value_call(0, || {
        // SAFETY: caller's contract.
        unsafe { geometry.cast::<CBucket<'_>>().as_ref() }
            .and_then(|b| b.inner.vertices.get(stream_index))
            .map_or(0, |s| s.stride)
    })
}

/// `mln_plugin_tile_geometry_index_stream_count()`.
///
/// # Safety
///
/// `geometry` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_geometry_index_stream_count(
    geometry: *const mln_plugin_tile_geometry,
) -> usize {
    value_call(0, || {
        // SAFETY: caller's contract.
        unsafe { geometry.cast::<CBucket<'_>>().as_ref() }.map_or(0, |b| b.inner.indexes.len())
    })
}

/// `mln_plugin_tile_geometry_index_count()`.
///
/// # Safety
///
/// `geometry` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_geometry_index_count(
    geometry: *const mln_plugin_tile_geometry,
    stream_index: usize,
) -> usize {
    value_call(0, || {
        // SAFETY: caller's contract.
        unsafe { geometry.cast::<CBucket<'_>>().as_ref() }
            .and_then(|b| b.inner.indexes.get(stream_index))
            .map_or(0, GeometryVec::len)
    })
}

/// `mln_plugin_tile_geometry_draw_ranges()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_geometry_draw_ranges(
    geometry: *const mln_plugin_tile_geometry,
    out_ranges: *mut *const mln_plugin_draw_range,
    out_count: *mut usize,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let bucket = unsafe { arg::<CBucket<'_>>(geometry, "geometry must not be null") }?;
        if out_ranges.is_null() || out_count.is_null() {
            return Err(Error::invalid_argument("out_ranges and out_count must not be null"));
        }
        let ranges = bucket.ranges();
        // SAFETY: non-null and caller's contract.
        unsafe {
            out_ranges.write(if ranges.is_empty() { core::ptr::null() } else { ranges.as_ptr() });
            out_count.write(ranges.len());
        }
        Ok(())
    })
}

/// `mln_plugin_tile_geometry_metadata()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_geometry_metadata(
    geometry: *const mln_plugin_tile_geometry,
    out_bytes: *mut mln_buffer_view,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let bucket = unsafe { arg::<CBucket<'_>>(geometry, "geometry must not be null") }?;
        // SAFETY: caller's contract.
        let out_bytes = unsafe { out(out_bytes, "out_bytes must not be null") }?;
        let meta = &bucket.inner.metadata;
        out_bytes.write(mln_buffer_view {
            data: if meta.is_empty() { core::ptr::null() } else { meta.as_ptr().cast() },
            size: meta.len(),
        });
        Ok(())
    })
}

/// `mln_plugin_tile_geometry_max_elevation()`.
///
/// # Safety
///
/// `geometry` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_geometry_max_elevation(
    geometry: *const mln_plugin_tile_geometry,
) -> f32 {
    value_call(0.0, || {
        // SAFETY: caller's contract.
        unsafe { geometry.cast::<CBucket<'_>>().as_ref() }.map_or(0.0, |b| b.inner.max_elevation)
    })
}

/// `mln_plugin_tile_geometry_binder_interpolation_factor()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_geometry_binder_interpolation_factor(
    geometry: *const mln_plugin_tile_geometry,
    layer_id: mln_buffer_view,
    paint_slot: u32,
    zoom: f32,
) -> f32 {
    value_call(0.0, || {
        // SAFETY: caller's contract.
        let Some(bucket) = (unsafe { geometry.cast::<CBucket<'_>>().as_ref() }) else {
            return 0.0;
        };
        // SAFETY: caller's contract.
        let Ok(layer_id) = (unsafe { buffer::text(layer_id, "layer_id") }) else {
            return 0.0;
        };
        let Ok(slot) = u16::try_from(paint_slot) else {
            return 0.0;
        };
        bucket.inner.binders.get(layer_id).map_or(0.0, |b| b.interpolation_factor(slot, zoom))
    })
}

/// `mln_plugin_tile_geometry_binder_statistics_max_f32()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_geometry_binder_statistics_max_f32(
    geometry: *const mln_plugin_tile_geometry,
    layer_id: mln_buffer_view,
    paint_slot: u32,
    out_has_value: *mut bool,
    out_max: *mut f32,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let bucket = unsafe { arg::<CBucket<'_>>(geometry, "geometry must not be null") }?;
        if out_has_value.is_null() || out_max.is_null() {
            return Err(Error::invalid_argument("out_has_value and out_max must not be null"));
        }
        // SAFETY: caller's contract.
        let layer_id = unsafe { buffer::text(layer_id, "layer_id") }?;
        let slot = u16::try_from(paint_slot).map_err(|_| Error::invalid_argument("paint_slot out of range"))?;
        match bucket.inner.binders.get(layer_id).and_then(|b| b.statistics_max_f32(slot)) {
            Some(max) => {
                // SAFETY: non-null and caller's contract.
                unsafe {
                    out_has_value.write(true);
                    out_max.write(max);
                }
            }
            None => {
                // SAFETY: non-null and caller's contract.
                unsafe {
                    out_has_value.write(false);
                    out_max.write(0.0);
                }
            }
        }
        Ok(())
    })
}

// ---------------------------------------------------------------------------
// Tile-worker tile_build_cx & tile_geometry_builder
// ---------------------------------------------------------------------------

fn eval_layout_value<T>(
    cx: &CBuildCx<'_>,
    layer_index: usize,
    layout_slot: u32,
    for_current_feature: bool,
    extract: impl for<'a> FnOnce(&'a DynamicPropertyValue, &'a DynamicDefault) -> Option<(&'a PropertyValue<T>, T)>,
) -> Result<T, Error>
where
    T: Clone + Default + std::fmt::Debug + ValueConverter + 'static,
{
    let layer = cx
        .layers
        .get(layer_index)
        .ok_or_else(|| Error::new(ErrorKind::NotFound, format!("layer_index {layer_index} out of range")))?;
    let slot = layout_slot as usize;
    let style = &layer.inner.style;
    let prop = style
        .layout
        .get(slot)
        .ok_or_else(|| Error::invalid_argument(format!("layout slot {layout_slot} out of range")))?;
    let desc = style
        .dynamic_type()
        .layout_property(slot)
        .ok_or_else(|| Error::invalid_argument(format!("layout slot {layout_slot} out of range")))?;
    let (pv, default) = extract(prop, &desc.default)
        .ok_or_else(|| Error::invalid_argument(format!("layout slot {layout_slot} has mismatched property type")))?;
    let evaluated = Evaluated::plain(pv, &cx.params, default);
    if let Some(val) = evaluated.constant() {
        return Ok(val);
    }
    if for_current_feature {
        // SAFETY: no mutable borrow of `cx.current` is active during this call.
        let loaded = unsafe { &*cx.current.get() }.as_ref().ok_or_else(|| {
            Error::invalid_state("no feature loaded; call mln_plugin_tile_build_cx_load_feature first")
        })?;
        let ctx = EvaluationContext::with_zoom_feature(cx.zoom, Some(&loaded.feature))
            .with_global_state(cx.params.global_state.as_deref())
            .with_canonical_tile_id(Some(&cx.canonical))
            .with_world(Some(cx.world))
            .with_available_images(cx.available_images)
            .with_unavailable_images(cx.unavailable_images);
        Ok(evaluated.evaluate(&ctx))
    } else {
        let ctx = EvaluationContext::new(cx.zoom)
            .with_global_state(cx.params.global_state.as_deref())
            .with_canonical_tile_id(Some(&cx.canonical))
            .with_world(Some(cx.world))
            .with_available_images(cx.available_images)
            .with_unavailable_images(cx.unavailable_images);
        Ok(evaluated.evaluate(&ctx))
    }
}

/// `mln_plugin_tile_build_cx_tile_id()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_build_cx_tile_id(
    cx: *const mln_plugin_tile_build_cx,
    out_tile_id: *mut mln_tile_id,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { arg::<CBuildCx<'_>>(cx, "cx must not be null") }?;
        // SAFETY: caller's contract.
        let out_tile_id = unsafe { out(out_tile_id, "out_tile_id must not be null") }?;
        out_tile_id.write(from_overscaled_tile_id(cx.tile));
        Ok(())
    })
}

/// `mln_plugin_tile_build_cx_zoom()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_build_cx_zoom(cx: *const mln_plugin_tile_build_cx) -> f64 {
    value_call(0.0, || {
        // SAFETY: caller's contract.
        unsafe { cx.cast::<CBuildCx<'_>>().as_ref() }.map_or(0.0, |cx| cx.zoom)
    })
}

/// `mln_plugin_tile_build_cx_mode()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_build_cx_mode(cx: *const mln_plugin_tile_build_cx) -> mln_map_mode {
    value_call(crate::generated::types::MLN_MAP_MODE_CONTINUOUS, || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CBuildCx<'_>>().as_ref() }) else {
            return crate::generated::types::MLN_MAP_MODE_CONTINUOUS;
        };
        from_map_mode(cx.mode)
    })
}

/// `mln_plugin_tile_build_cx_pixel_ratio()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_build_cx_pixel_ratio(cx: *const mln_plugin_tile_build_cx) -> f32 {
    value_call(1.0, || {
        // SAFETY: caller's contract.
        unsafe { cx.cast::<CBuildCx<'_>>().as_ref() }.map_or(1.0, |cx| cx.pixel_ratio)
    })
}

/// `mln_plugin_tile_build_cx_first_load()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_build_cx_first_load(cx: *const mln_plugin_tile_build_cx) -> bool {
    value_call(false, || {
        // SAFETY: caller's contract.
        unsafe { cx.cast::<CBuildCx<'_>>().as_ref() }.is_some_and(|cx| cx.first_load)
    })
}

/// `mln_plugin_tile_build_cx_layer_count()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_build_cx_layer_count(cx: *const mln_plugin_tile_build_cx) -> usize {
    value_call(0, || {
        // SAFETY: caller's contract.
        unsafe { cx.cast::<CBuildCx<'_>>().as_ref() }.map_or(0, |cx| cx.layers.len())
    })
}

/// `mln_plugin_tile_build_cx_layer()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_build_cx_layer(
    cx: *const mln_plugin_tile_build_cx,
    index: usize,
) -> *const mln_plugin_evaluated_layer {
    value_call(core::ptr::null(), || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CBuildCx<'_>>().as_ref() }) else {
            return core::ptr::null();
        };
        cx.layers.get(index).map_or(core::ptr::null(), |l| core::ptr::from_ref(l).cast())
    })
}

/// `mln_plugin_tile_build_cx_eval_layout_f32()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_build_cx_eval_layout_f32(
    cx: *const mln_plugin_tile_build_cx,
    layer_index: usize,
    layout_slot: u32,
    for_current_feature: bool,
    out_value: *mut f32,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { arg::<CBuildCx<'_>>(cx, "cx must not be null") }?;
        // SAFETY: caller's contract.
        let out_value = unsafe { out(out_value, "out_value must not be null") }?;
        let val =
            eval_layout_value(cx, layer_index, layout_slot, for_current_feature, |prop, def| match (prop, def) {
                (DynamicPropertyValue::Float(pv), DynamicDefault::Float(d)) => Some((pv, *d)),
                _ => None,
            })?;
        out_value.write(val);
        Ok(())
    })
}

/// `mln_plugin_tile_build_cx_eval_layout_bool()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_build_cx_eval_layout_bool(
    cx: *const mln_plugin_tile_build_cx,
    layer_index: usize,
    layout_slot: u32,
    for_current_feature: bool,
    out_value: *mut bool,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { arg::<CBuildCx<'_>>(cx, "cx must not be null") }?;
        // SAFETY: caller's contract.
        let out_value = unsafe { out(out_value, "out_value must not be null") }?;
        let val =
            eval_layout_value(cx, layer_index, layout_slot, for_current_feature, |prop, def| match (prop, def) {
                (DynamicPropertyValue::Bool(pv), DynamicDefault::Bool(d)) => Some((pv, *d)),
                _ => None,
            })?;
        out_value.write(val);
        Ok(())
    })
}

/// `mln_plugin_tile_build_cx_eval_layout_color()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_build_cx_eval_layout_color(
    cx: *const mln_plugin_tile_build_cx,
    layer_index: usize,
    layout_slot: u32,
    for_current_feature: bool,
    out_value: *mut mln_plugin_color,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { arg::<CBuildCx<'_>>(cx, "cx must not be null") }?;
        // SAFETY: caller's contract.
        let out_value = unsafe { out(out_value, "out_value must not be null") }?;
        let val =
            eval_layout_value(cx, layer_index, layout_slot, for_current_feature, |prop, def| match (prop, def) {
                (DynamicPropertyValue::Color(pv), DynamicDefault::Color(d)) => Some((pv, *d)),
                _ => None,
            })?;
        out_value.write(from_color(val));
        Ok(())
    })
}

/// `mln_plugin_tile_build_cx_eval_layout_vec2()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_build_cx_eval_layout_vec2(
    cx: *const mln_plugin_tile_build_cx,
    layer_index: usize,
    layout_slot: u32,
    for_current_feature: bool,
    out_value: *mut mln_plugin_vec2,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { arg::<CBuildCx<'_>>(cx, "cx must not be null") }?;
        // SAFETY: caller's contract.
        let out_value = unsafe { out(out_value, "out_value must not be null") }?;
        let val =
            eval_layout_value(cx, layer_index, layout_slot, for_current_feature, |prop, def| match (prop, def) {
                (DynamicPropertyValue::Vec2(pv), DynamicDefault::Vec2(d)) => Some((pv, *d)),
                _ => None,
            })?;
        out_value.write(mln_plugin_vec2 { x: val[0], y: val[1] });
        Ok(())
    })
}

/// `mln_plugin_tile_build_cx_eval_layout_lat_lng()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_build_cx_eval_layout_lat_lng(
    cx: *const mln_plugin_tile_build_cx,
    layer_index: usize,
    layout_slot: u32,
    for_current_feature: bool,
    out_value: *mut mln_lat_lng,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { arg::<CBuildCx<'_>>(cx, "cx must not be null") }?;
        // SAFETY: caller's contract.
        let out_value = unsafe { out(out_value, "out_value must not be null") }?;
        let val =
            eval_layout_value(cx, layer_index, layout_slot, for_current_feature, |prop, def| match (prop, def) {
                (DynamicPropertyValue::LatLng(pv), DynamicDefault::LatLng(d)) => Some((pv, *d)),
                _ => None,
            })?;
        out_value.write(geo::from_lat_lng(val));
        Ok(())
    })
}

/// `mln_plugin_tile_build_cx_eval_layout_rotation()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_build_cx_eval_layout_rotation(
    cx: *const mln_plugin_tile_build_cx,
    layer_index: usize,
    layout_slot: u32,
    for_current_feature: bool,
    out_degrees: *mut f32,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { arg::<CBuildCx<'_>>(cx, "cx must not be null") }?;
        // SAFETY: caller's contract.
        let out_degrees = unsafe { out(out_degrees, "out_degrees must not be null") }?;
        let val =
            eval_layout_value(cx, layer_index, layout_slot, for_current_feature, |prop, def| match (prop, def) {
                (DynamicPropertyValue::Rotation(pv), DynamicDefault::Rotation(d)) => Some((pv, *d)),
                _ => None,
            })?;
        out_degrees.write(val.angle() as f32);
        Ok(())
    })
}

/// `mln_plugin_tile_build_cx_eval_layout_string()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_build_cx_eval_layout_string(
    cx: *mut mln_plugin_tile_build_cx,
    layer_index: usize,
    layout_slot: u32,
    for_current_feature: bool,
    out_value: *mut mln_buffer_view,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { arg::<CBuildCx<'_>>(cx, "cx must not be null") }?;
        // SAFETY: caller's contract.
        let out_value = unsafe { out(out_value, "out_value must not be null") }?;
        let val =
            eval_layout_value(cx, layer_index, layout_slot, for_current_feature, |prop, def| match (prop, def) {
                (DynamicPropertyValue::String(pv), DynamicDefault::String(d)) => Some((pv, (*d).to_owned())),
                _ => None,
            })?;
        // SAFETY: `build_tile_geometry` is synchronous on one tile worker thread,
        // and previous string/enum layout views are documented as invalidated here.
        let scratch = unsafe { &mut *cx.layout_text.get() };
        *scratch = val;
        out_value.write(mln_buffer_view {
            data: if scratch.is_empty() { core::ptr::null() } else { scratch.as_ptr().cast() },
            size: scratch.len(),
        });
        Ok(())
    })
}

/// `mln_plugin_tile_build_cx_eval_draw_resource()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_build_cx_eval_draw_resource(
    cx: *mut mln_plugin_tile_build_cx,
    layer_index: usize,
    layout_slot: u32,
    for_current_feature: bool,
    out_has_resource: *mut bool,
    out_index: *mut u32,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { arg::<CBuildCx<'_>>(cx, "cx must not be null") }?;
        // SAFETY: caller's contract.
        let out_has_resource = unsafe { out(out_has_resource, "out_has_resource must not be null") }?;
        // SAFETY: caller's contract.
        let out_index = unsafe { out(out_index, "out_index must not be null") }?;
        let layer = cx
            .layers
            .get(layer_index)
            .ok_or_else(|| Error::new(ErrorKind::NotFound, format!("layer_index {layer_index} out of range")))?;
        let slot = layout_slot as usize;
        let style = &layer.inner.style;
        let (Some(prop), Some(desc)) = (style.layout.get(slot), style.dynamic_type().layout_property(slot)) else {
            return Err(Error::invalid_argument(format!("layout slot {layout_slot} is not a resource property")));
        };
        let Some(spec) = desc.resource else {
            return Err(Error::invalid_argument(format!("layout slot {layout_slot} is not a draw resource property")));
        };
        if !spec.usage.draws() {
            return Err(Error::invalid_argument(format!("layout slot {layout_slot} is not a draw resource property")));
        }
        let from_tile_data = prop.url_from_tile_data();
        let kind = spec.kind;
        let url =
            eval_layout_value(cx, layer_index, layout_slot, for_current_feature, |prop, def| match (prop, def) {
                (DynamicPropertyValue::String(pv), DynamicDefault::String(d)) => Some((pv, (*d).to_owned())),
                _ => None,
            })?;
        if url.is_empty() {
            out_has_resource.write(false);
            return Ok(());
        }
        // SAFETY: `build_tile_geometry` is synchronous on one tile worker
        // thread, and nothing else borrows `draw_resources`.
        let resources = unsafe { &mut *cx.draw_resources.get() };
        let index = u32::try_from(resources.add_draw_resource(kind, &url, from_tile_data))
            .map_err(|_| Error::invalid_argument("too many draw resources"))?;
        out_has_resource.write(true);
        out_index.write(index);
        Ok(())
    })
}

/// `mln_plugin_tile_build_cx_eval_layout_resource()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_build_cx_eval_layout_resource(
    cx: *mut mln_plugin_tile_build_cx,
    layer_index: usize,
    layout_slot: u32,
    for_current_feature: bool,
    out_resource: *mut mln_plugin_layout_resource,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { arg::<CBuildCx<'_>>(cx, "cx must not be null") }?;
        let layer = cx
            .layers
            .get(layer_index)
            .ok_or_else(|| Error::new(ErrorKind::NotFound, format!("layer_index {layer_index} out of range")))?;
        let slot = layout_slot as usize;
        let style = &layer.inner.style;
        let (Some(prop), Some(desc)) = (style.layout.get(slot), style.dynamic_type().layout_property(slot)) else {
            return Err(Error::invalid_argument(format!("layout slot {layout_slot} is not a resource property")));
        };
        let Some(spec) = desc.resource else {
            return Err(Error::invalid_argument(format!(
                "layout slot {layout_slot} is not a layout resource property"
            )));
        };
        if !spec.usage.lays_out() {
            return Err(Error::invalid_argument(format!(
                "layout slot {layout_slot} is not a layout resource property"
            )));
        }
        if !for_current_feature
            && matches!(prop, DynamicPropertyValue::String(PropertyValue::Expression(expr)) if !expr.is_feature_constant())
        {
            return Err(Error::invalid_state("feature-dependent layout resource requires for_current_feature = true"));
        }
        let from_tile_data = prop.url_from_tile_data();
        let url =
            eval_layout_value(cx, layer_index, layout_slot, for_current_feature, |prop, def| match (prop, def) {
                (DynamicPropertyValue::String(pv), DynamicDefault::String(d)) => Some((pv, (*d).to_owned())),
                _ => None,
            })?;
        let not_found = || Error::new(ErrorKind::NotFound, "layout resource is not available");
        if url.is_empty() {
            return Err(not_found());
        }
        // SAFETY: `cx.raw_cx` lives for the enclosing synchronous callback.
        let resource = unsafe { (*cx.raw_cx).layer_resource(spec.kind, &url, from_tile_data) }.ok_or_else(not_found)?;
        let raw = mln_plugin_layout_resource {
            size: size_of::<mln_plugin_layout_resource>() as u32,
            id: resource.id,
            bytes: slice_to_buffer_view(&resource.bytes),
        };
        // SAFETY: caller's contract.
        unsafe { write_sized(out_resource, &raw) }
    })
}

/// `mln_plugin_tile_build_cx_eval_layout_enum()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_build_cx_eval_layout_enum(
    cx: *const mln_plugin_tile_build_cx,
    layer_index: usize,
    layout_slot: u32,
    for_current_feature: bool,
    out_index: *mut u32,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { arg::<CBuildCx<'_>>(cx, "cx must not be null") }?;
        // SAFETY: caller's contract.
        let out_index = unsafe { out(out_index, "out_index must not be null") }?;
        let layer = cx
            .layers
            .get(layer_index)
            .ok_or_else(|| Error::new(ErrorKind::NotFound, format!("layer_index {layer_index} out of range")))?;
        let slot = layout_slot as usize;
        let desc = layer
            .inner
            .style
            .dynamic_type()
            .layout_property(slot)
            .ok_or_else(|| Error::invalid_argument(format!("layout slot {layout_slot} out of range")))?;
        let DynamicDefault::Enum { variants, default } = desc.default else {
            return Err(Error::invalid_argument(format!("layout slot {layout_slot} is not an enum property")));
        };
        let val =
            eval_layout_value(cx, layer_index, layout_slot, for_current_feature, |prop, def| match (prop, def) {
                (DynamicPropertyValue::Enum(pv), DynamicDefault::Enum { variants, default }) => {
                    let s = variants.get(*default as usize).copied().unwrap_or_default();
                    Some((pv, s.to_owned()))
                }
                _ => None,
            })?;
        let idx = variants.iter().position(|v| *v == val.as_str()).map_or(default, |i| i as u32);
        out_index.write(idx);
        Ok(())
    })
}

/// `mln_plugin_tile_build_cx_feature_count()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_build_cx_feature_count(cx: *const mln_plugin_tile_build_cx) -> usize {
    value_call(0, || {
        // SAFETY: caller's contract.
        unsafe { cx.cast::<CBuildCx<'_>>().as_ref() }.map_or(0, |cx| cx.selected_features.len())
    })
}

/// `mln_plugin_tile_build_cx_load_feature()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_build_cx_load_feature(
    cx: *mut mln_plugin_tile_build_cx,
    selected_index: usize,
    out_feature_index: *mut usize,
    out_type: *mut mln_plugin_feature_type,
    out_ring_count: *mut usize,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { arg::<CBuildCx<'_>>(cx, "cx must not be null") }?;
        if out_feature_index.is_null() || out_type.is_null() || out_ring_count.is_null() {
            return Err(Error::invalid_argument("out pointers must not be null"));
        }
        let &feature_index = cx
            .selected_features
            .get(selected_index)
            .ok_or_else(|| Error::new(ErrorKind::NotFound, "selected_index out of range"))?;
        let feature = cx
            .source_layer
            .feature(feature_index)
            .map_err(|e| Error::failed(format!("failed to decode feature {feature_index}: {e}")))?;
        let ftype = match feature.feature_type() {
            FeatureType::Unknown => MLN_PLUGIN_FEATURE_TYPE_UNKNOWN,
            FeatureType::Point => MLN_PLUGIN_FEATURE_TYPE_POINT,
            FeatureType::LineString => MLN_PLUGIN_FEATURE_TYPE_LINE_STRING,
            FeatureType::Polygon => MLN_PLUGIN_FEATURE_TYPE_POLYGON,
        };
        let id = LoadedFeatureId::from_identifier(feature.id());
        let geometry = feature
            .geometry()
            .map_err(|e| Error::failed(format!("failed to decode feature {feature_index} geometry: {e}")))?
            .into_owned();
        let rings: Vec<Vec<mln_plugin_point_i16>> = geometry
            .iter()
            .map(|ring| ring.iter().map(|p| mln_plugin_point_i16 { x: p.x, y: p.y }).collect())
            .collect();
        let ring_count = rings.len();
        // SAFETY: `build_tile_geometry` is synchronous on one tile worker thread, and
        // ring pointers from previous loads are documented as invalidated here.
        unsafe { *cx.current.get() = Some(LoadedFeature { feature_index, feature, id, geometry, rings }) };
        // SAFETY: non-null and caller's contract.
        unsafe {
            out_feature_index.write(feature_index);
            out_type.write(ftype);
            out_ring_count.write(ring_count);
        }
        Ok(())
    })
}

/// `mln_plugin_tile_build_cx_feature_ring()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_build_cx_feature_ring(
    cx: *const mln_plugin_tile_build_cx,
    ring_index: usize,
    out_points: *mut *const mln_plugin_point_i16,
    out_point_count: *mut usize,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { arg::<CBuildCx<'_>>(cx, "cx must not be null") }?;
        if out_points.is_null() || out_point_count.is_null() {
            return Err(Error::invalid_argument("out_points and out_point_count must not be null"));
        }
        // SAFETY: no mutable borrow of `cx.current` is active during this call.
        let loaded = unsafe { &*cx.current.get() }.as_ref().ok_or_else(|| {
            Error::invalid_state("no feature loaded; call mln_plugin_tile_build_cx_load_feature first")
        })?;
        let ring =
            loaded.rings.get(ring_index).ok_or_else(|| Error::new(ErrorKind::NotFound, "ring_index out of range"))?;
        // SAFETY: non-null and caller's contract.
        unsafe {
            out_points.write(if ring.is_empty() { core::ptr::null() } else { ring.as_ptr() });
            out_point_count.write(ring.len());
        }
        Ok(())
    })
}

/// `mln_plugin_tile_build_cx_populate_binders()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_build_cx_populate_binders(
    cx: *mut mln_plugin_tile_build_cx,
    vertex_count: usize,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { arg::<CBuildCx<'_>>(cx, "cx must not be null") }?;
        // SAFETY: no mutable borrow of `cx.current` is active; `cx.raw_cx` is disjoint from `cx.current`.
        let loaded = unsafe { &*cx.current.get() }.as_ref().ok_or_else(|| {
            Error::invalid_state("no feature loaded; call mln_plugin_tile_build_cx_load_feature first")
        })?;
        // SAFETY: `cx.raw_cx` lives for the enclosing synchronous `build_tile_geometry` call.
        unsafe { (*cx.raw_cx).populate_binders(loaded.feature_index, &loaded.feature, vertex_count) };
        Ok(())
    })
}

/// `mln_plugin_tile_build_cx_index_current_feature()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_build_cx_index_current_feature(
    cx: *mut mln_plugin_tile_build_cx,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { arg::<CBuildCx<'_>>(cx, "cx must not be null") }?;
        // SAFETY: no mutable borrow of `cx.current` is active; `cx.raw_cx` is disjoint from `cx.current`.
        let loaded = unsafe { &*cx.current.get() }.as_ref().ok_or_else(|| {
            Error::invalid_state("no feature loaded; call mln_plugin_tile_build_cx_load_feature first")
        })?;
        // SAFETY: `cx.raw_cx` lives for the enclosing synchronous `build_tile_geometry` call.
        unsafe { (*cx.raw_cx).index_feature(loaded.feature_index, &loaded.geometry) };
        Ok(())
    })
}

/// `mln_plugin_tile_build_cx_feature_id()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_build_cx_feature_id(
    cx: *const mln_plugin_tile_build_cx,
    out_id: *mut mln_plugin_feature_id,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { arg::<CBuildCx<'_>>(cx, "cx must not be null") }?;
        // SAFETY: no mutable borrow of `cx.current` is active during this call.
        let loaded = unsafe { &*cx.current.get() }.as_ref().ok_or_else(|| {
            Error::invalid_state("no feature loaded; call mln_plugin_tile_build_cx_load_feature first")
        })?;
        let mut id = mln_plugin_feature_id {
            size: 0,
            kind: MLN_PLUGIN_FEATURE_ID_NONE,
            u64_value: 0,
            i64_value: 0,
            string_value: mln_buffer_view { data: core::ptr::null(), size: 0 },
        };
        match &loaded.id {
            LoadedFeatureId::None => {}
            LoadedFeatureId::U64(v) => {
                id.kind = MLN_PLUGIN_FEATURE_ID_U64;
                id.u64_value = *v;
            }
            LoadedFeatureId::I64(v) => {
                id.kind = MLN_PLUGIN_FEATURE_ID_I64;
                id.i64_value = *v;
            }
            LoadedFeatureId::String(s) => {
                id.kind = MLN_PLUGIN_FEATURE_ID_STRING;
                id.string_value = mln_buffer_view {
                    data: if s.is_empty() { core::ptr::null() } else { s.as_ptr().cast() },
                    size: s.len(),
                };
            }
        }
        // SAFETY: caller's contract.
        unsafe { write_sized(out_id, &id) }
    })
}

/// `mln_plugin_tile_build_cx_depend_on_image()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_build_cx_depend_on_image(
    cx: *mut mln_plugin_tile_build_cx,
    name: mln_buffer_view,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { arg::<CBuildCx<'_>>(cx, "cx must not be null") }?;
        // SAFETY: caller's contract.
        let name = unsafe { buffer::text(name, "name") }?;
        // SAFETY: `cx.raw_cx` lives for the enclosing synchronous `build_tile_geometry` call.
        unsafe { (*cx.raw_cx).depend_on_image(name) };
        Ok(())
    })
}

/// `mln_plugin_tile_geometry_builder_add_vertices()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_geometry_builder_add_vertices(
    builder: *mut mln_plugin_tile_geometry_builder,
    bytes: mln_buffer_view,
    vertex_count: usize,
    stride: u32,
    out_stream_index: *mut usize,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let builder = unsafe { arg_mut::<CBucketBuilder>(builder, "builder must not be null") }?;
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
        let idx = builder.bucket.add_vertices(data.to_vec(), vertex_count, stride);
        if !out_stream_index.is_null() {
            // SAFETY: non-null and caller's contract.
            unsafe { out_stream_index.write(idx) };
        }
        Ok(())
    })
}

/// `mln_plugin_tile_geometry_builder_add_indexes()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_geometry_builder_add_indexes(
    builder: *mut mln_plugin_tile_geometry_builder,
    indexes: *const u16,
    index_count: usize,
    out_stream_index: *mut usize,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let builder = unsafe { arg_mut::<CBucketBuilder>(builder, "builder must not be null") }?;
        if index_count > 0 && indexes.is_null() {
            return Err(Error::invalid_argument("indexes is null with a nonzero index_count"));
        }
        // SAFETY: non-null when index_count > 0, and caller's contract.
        let slice = if index_count == 0 { &[] } else { unsafe { core::slice::from_raw_parts(indexes, index_count) } };
        let idx = builder.bucket.add_indexes(slice.to_vec());
        if !out_stream_index.is_null() {
            // SAFETY: non-null and caller's contract.
            unsafe { out_stream_index.write(idx) };
        }
        Ok(())
    })
}

/// `mln_plugin_tile_geometry_builder_add_draw_range()`.
///
/// # Safety
///
/// `builder` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_geometry_builder_add_draw_range(
    builder: *mut mln_plugin_tile_geometry_builder,
    range: mln_plugin_draw_range,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let builder = unsafe { arg_mut::<CBucketBuilder>(builder, "builder must not be null") }?;
        builder.bucket.ranges.push(DrawRange {
            first_index: range.first_index,
            index_count: range.index_count,
            base_vertex: range.base_vertex,
            first_instance: range.first_instance,
            instance_count: range.instance_count,
        });
        Ok(())
    })
}

/// `mln_plugin_tile_geometry_builder_set_metadata()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_geometry_builder_set_metadata(
    builder: *mut mln_plugin_tile_geometry_builder,
    bytes: mln_buffer_view,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let builder = unsafe { arg_mut::<CBucketBuilder>(builder, "builder must not be null") }?;
        // SAFETY: caller's contract.
        let data = unsafe { buffer::bytes(bytes, "bytes") }?;
        builder.bucket.metadata = data.to_vec();
        Ok(())
    })
}

/// `mln_plugin_tile_geometry_builder_set_max_elevation()`.
///
/// # Safety
///
/// `builder` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_geometry_builder_set_max_elevation(
    builder: *mut mln_plugin_tile_geometry_builder,
    max_elevation: f32,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let builder = unsafe { arg_mut::<CBucketBuilder>(builder, "builder must not be null") }?;
        builder.bucket.max_elevation = max_elevation;
        Ok(())
    })
}

/// `mln_plugin_tile_geometry_builder_add_collision_item()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_tile_geometry_builder_add_collision_item(
    builder: *mut mln_plugin_tile_geometry_builder,
    item: *const mln_plugin_collision_item,
    out_item_index: *mut usize,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let builder = unsafe { arg_mut::<CBucketBuilder>(builder, "builder must not be null") }?;
        // SAFETY: caller's contract.
        let raw = unsafe { read_sized(item) }?;
        let idx = builder.bucket.collision_items.len();
        builder.bucket.collision_items.push(DynamicCollisionItem {
            anchor: [raw.anchor_x, raw.anchor_y],
            elevation: raw.elevation,
            base_box_px: [raw.box_x1, raw.box_y1, raw.box_x2, raw.box_y2],
            sort_key: raw.sort_key,
            cross_tile_key: raw.cross_tile_key,
            feature_index: raw.feature_index,
        });
        if !out_item_index.is_null() {
            // SAFETY: non-null and caller's contract.
            unsafe { out_item_index.write(idx) };
        }
        Ok(())
    })
}

// ---------------------------------------------------------------------------
// Frame, View, Projection, and Terrain Ground helpers
// ---------------------------------------------------------------------------

/// `mln_plugin_frame_info_get()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_frame_info_get(
    frame: *const mln_plugin_frame,
    out_info: *mut mln_plugin_frame_info,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let frame = unsafe { arg::<CFrame<'_, '_>>(frame, "frame must not be null") }?;
        let f = frame.inner;
        let size = f.size();
        let (has_time_point, time_point_ns) = match f.time_point() {
            Some(t) => (true, instant_to_ns(t)),
            None => (false, 0),
        };
        let info = mln_plugin_frame_info {
            size: size_of::<mln_plugin_frame_info>() as u32,
            width: size.width,
            height: size.height,
            pixel_ratio: f.pixel_ratio(),
            pixel_scale: f.pixel_scale(),
            pixels_to_gl_units: f.pixels_to_gl_units,
            camera_moving: f.camera_moving,
            terrain: f.terrain,
            composites_with_frame_depth: f.composites_with_frame_depth,
            drape_lit: f.drape_lit(),
            has_ground: f.ground.is_some(),
            has_time_point,
            time_point_ns,
            placement_fade: f.placement_fade,
        };
        // SAFETY: caller's contract.
        unsafe { write_sized(out_info, &info) }
    })
}

/// `mln_plugin_frame_view()`.
///
/// # Safety
///
/// `frame` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_frame_view(frame: *const mln_plugin_frame) -> *const mln_plugin_view {
    value_call(core::ptr::null(), || {
        // SAFETY: caller's contract.
        let Some(frame) = (unsafe { frame.cast::<CFrame<'_, '_>>().as_ref() }) else {
            return core::ptr::null();
        };
        (&raw const frame.view).cast()
    })
}

/// `mln_plugin_frame_light()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_frame_light(
    frame: *const mln_plugin_frame,
    out_light: *mut mln_plugin_light_info,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let frame = unsafe { arg::<CFrame<'_, '_>>(frame, "frame must not be null") }?;
        let light = frame.inner.light;
        let anchor = match *light.light_anchor.uniform() {
            LightAnchorType::Map => MLN_PLUGIN_LIGHT_ANCHOR_MAP,
            LightAnchorType::Viewport => MLN_PLUGIN_LIGHT_ANCHOR_VIEWPORT,
        };
        let info = mln_plugin_light_info {
            size: size_of::<mln_plugin_light_info>() as u32,
            anchor,
            position: light.light_position.uniform().cartesian(),
            color: from_color(*light.light_color.uniform()),
            intensity: *light.light_intensity.uniform(),
        };
        // SAFETY: caller's contract.
        unsafe { write_sized(out_light, &info) }
    })
}

/// `mln_plugin_frame_tile_projection()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_frame_tile_projection(
    frame: *const mln_plugin_frame,
    tile_id: mln_tile_id,
    transform: *const mln_plugin_tile_transform,
    out_ubo: *mut mln_plugin_projection_ubo,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let frame = unsafe { arg::<CFrame<'_, '_>>(frame, "frame must not be null") }?;
        // SAFETY: caller's contract.
        let out_ubo = unsafe { out(out_ubo, "out_ubo must not be null") }?;
        let tile = unwrapped_tile_id(tile_id)?;
        let (tile_transform, volume_depth, depth_setback) = if transform.is_null() {
            (TileTransform::NONE, false, 0.0)
        } else {
            // SAFETY: caller's contract.
            let t = unsafe { read_sized(transform) }?;
            (
                TileTransform {
                    translate: t.translate,
                    anchor: to_translate_anchor(t.translate_anchor)?,
                    near_clipped: t.near_clipped,
                    pixel_aligned: t.pixel_aligned,
                },
                t.volume_depth,
                t.depth_setback,
            )
        };
        let mut proj = tile_projection(&tile, frame.inner, tile_transform);
        apply_volume_depth(&mut proj, frame.inner, volume_depth, depth_setback);
        out_ubo.write(projection_ubo_to_c(proj.ubo()));
        Ok(())
    })
}

/// `mln_plugin_frame_camera_relative_projection()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_frame_camera_relative_projection(
    frame: *const mln_plugin_frame,
    origin_world: *const f64,
    volume_depth: bool,
    out_matrix: *mut f32,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let frame = unsafe { arg::<CFrame<'_, '_>>(frame, "frame must not be null") }?;
        if origin_world.is_null() || out_matrix.is_null() {
            return Err(Error::invalid_argument("origin_world and out_matrix must not be null"));
        }
        // SAFETY: non-null and caller guarantees 3 doubles.
        let origin = unsafe { [origin_world.read(), origin_world.add(1).read(), origin_world.add(2).read()] };
        let matrix = camera_relative_projection(frame.inner, origin, volume_depth);
        // SAFETY: non-null and caller guarantees 16 floats.
        unsafe { core::ptr::copy_nonoverlapping(matrix.as_ptr(), out_matrix, 16) };
        Ok(())
    })
}

/// `mln_plugin_frame_ground_height()`.
///
/// # Safety
///
/// `frame` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_frame_ground_height(
    frame: *const mln_plugin_frame,
    tile_id: mln_tile_id,
    x: f32,
    y: f32,
) -> f32 {
    value_call(0.0, || {
        // SAFETY: caller's contract.
        let Some(frame) = (unsafe { frame.cast::<CFrame<'_, '_>>().as_ref() }) else {
            return 0.0;
        };
        let Some(ground) = frame.inner.ground.as_deref() else {
            return 0.0;
        };
        let Ok(tile) = unwrapped_tile_id(tile_id) else {
            return 0.0;
        };
        ground.tile(tile).height(Vec2::new(x, y))
    })
}

/// `mln_plugin_frame_ground_depth_texture()`.
///
/// # Safety
///
/// `frame` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_frame_ground_depth_texture(
    frame: *const mln_plugin_frame,
) -> *mut mln_plugin_texture {
    value_call(core::ptr::null_mut(), || {
        // SAFETY: caller's contract.
        let Some(frame) = (unsafe { frame.cast::<CFrame<'_, '_>>().as_ref() }) else {
            return core::ptr::null_mut();
        };
        let Some(tex) = frame.inner.ground.as_deref().and_then(|g| g.depth()).cloned() else {
            return core::ptr::null_mut();
        };
        Box::into_raw(Box::new(CTexture { inner: tex })).cast()
    })
}

/// `mln_plugin_frame_get_collision_shape_count()`.
///
/// # Safety
///
/// `frame` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_frame_get_collision_shape_count(frame: *const mln_plugin_frame) -> usize {
    value_call(0, || {
        // SAFETY: caller's contract.
        unsafe { frame.cast::<CFrame<'_, '_>>().as_ref() }.map_or(0, |frame| frame.inner.collision_shapes.len())
    })
}

/// `mln_plugin_frame_get_collision_shape()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_frame_get_collision_shape(
    frame: *const mln_plugin_frame,
    index: usize,
    out_shape: *mut mln_plugin_collision_shape,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let frame = unsafe { frame.cast::<CFrame<'_, '_>>().as_ref() }
            .ok_or_else(|| Error::invalid_argument("frame must not be null"))?;
        let tested = frame.inner.collision_shapes.get(index).ok_or_else(|| {
            Error::invalid_argument(format!(
                "index {index} is out of range of the frame's {} collision shapes",
                frame.inner.collision_shapes.len()
            ))
        })?;
        let (kind, min, max) = match tested.shape {
            Shape::Box(aabb) => (MLN_PLUGIN_COLLISION_SHAPE_BOX, aabb.min, aabb.max),
            Shape::Circle { center, radius } => {
                (MLN_PLUGIN_COLLISION_SHAPE_CIRCLE, center - Vec2::splat(radius), center + Vec2::splat(radius))
            }
        };
        let shape = mln_plugin_collision_shape {
            size: size_of::<mln_plugin_collision_shape>() as u32,
            kind,
            min: min.to_array(),
            max: max.to_array(),
            placed: tested.placed,
        };
        // SAFETY: caller's contract.
        unsafe { write_sized(out_shape, &shape) }
    })
}

/// `mln_plugin_view_info_get()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_view_info_get(
    view: *const mln_plugin_view,
    out_info: *mut mln_plugin_view_info,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let view = unsafe { arg::<CView<'_>>(view, "view must not be null") }?;
        let v = view.inner;
        let size = v.size();
        let info = mln_plugin_view_info {
            size: size_of::<mln_plugin_view_info>() as u32,
            width: size.width,
            height: size.height,
            zoom: v.zoom(),
            integer_zoom: v.integer_zoom(),
            angle_rad: v.angle(),
            pitch_rad: v.pitch(),
            camera_to_center_distance: v.camera_to_center_distance(),
            is_globe: v.is_globe(),
            world_wraps: v.world().wraps(),
            center: geo::from_lat_lng(v.center(WrapMode::Unwrapped)),
            roll_rad: v.roll(),
            fov_rad: v.fov(),
        };
        // SAFETY: caller's contract.
        unsafe { write_sized(out_info, &info) }
    })
}

/// `mln_plugin_view_eye_world()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_view_eye_world(
    view: *const mln_plugin_view,
    out_xyz: *mut f64,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let view = unsafe { arg::<CView<'_>>(view, "view must not be null") }?;
        if out_xyz.is_null() {
            return Err(Error::invalid_argument("out_xyz must not be null"));
        }
        let eye = view.inner.eye_position().to_array();
        // SAFETY: non-null and caller guarantees 3 doubles.
        unsafe { core::ptr::copy_nonoverlapping(eye.as_ptr(), out_xyz, 3) };
        Ok(())
    })
}

/// `mln_plugin_view_world_from_lat_lng()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_view_world_from_lat_lng(
    view: *const mln_plugin_view,
    lat_lng: mln_lat_lng,
    out_x: *mut f64,
    out_y: *mut f64,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let view = unsafe { arg::<CView<'_>>(view, "view must not be null") }?;
        if out_x.is_null() || out_y.is_null() {
            return Err(Error::invalid_argument("out_x and out_y must not be null"));
        }
        let ll = geo::lat_lng(lat_lng)?;
        let p = view.inner.world().world_from_lat_lng(&ll);
        // SAFETY: non-null and caller's contract.
        unsafe {
            out_x.write(p.x);
            out_y.write(p.y);
        }
        Ok(())
    })
}

/// `mln_plugin_view_lat_lng_near_center()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_view_lat_lng_near_center(
    view: *const mln_plugin_view,
    lat_lng: mln_lat_lng,
    out_lat_lng: *mut mln_lat_lng,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let view = unsafe { arg::<CView<'_>>(view, "view must not be null") }?;
        // SAFETY: caller's contract.
        let out_lat_lng = unsafe { out(out_lat_lng, "out_lat_lng must not be null") }?;
        let ll = geo::lat_lng(lat_lng)?;
        let near = view.inner.lat_lng_near_center(&ll);
        out_lat_lng.write(geo::from_lat_lng(near));
        Ok(())
    })
}

/// `mln_plugin_view_ground_meters_per_world_unit_at()`.
///
/// # Safety
///
/// `view` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_view_ground_meters_per_world_unit_at(
    view: *const mln_plugin_view,
    lat_lng: mln_lat_lng,
) -> f64 {
    value_call(0.0, || {
        // SAFETY: caller's contract.
        let Some(view) = (unsafe { view.cast::<CView<'_>>().as_ref() }) else {
            return 0.0;
        };
        let Ok(ll) = geo::lat_lng(lat_lng) else {
            return 0.0;
        };
        view.inner.ground_meters_per_world_unit_at(&ll)
    })
}

/// `mln_plugin_view_world_copies()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_view_world_copies(
    view: *const mln_plugin_view,
    out_wraps: *mut i16,
    capacity: usize,
    out_count: *mut usize,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let view = unsafe { arg::<CView<'_>>(view, "view must not be null") }?;
        // SAFETY: caller's contract.
        let out_count = unsafe { out(out_count, "out_count must not be null") }?;
        if out_wraps.is_null() && capacity != 0 {
            return Err(Error::invalid_argument("out_wraps is null with a nonzero capacity"));
        }
        let parameters = TileCoverParameters {
            view: view.inner.clone(),
            tile_lod_min_radius: 3.0,
            tile_lod_scale: 1.0,
            tile_lod_pitch_threshold: std::f64::consts::FRAC_PI_3,
            tile_lod_mode: TileLodMode::Default,
            requested_zoom: None,
            round_zoom: false,
            max_content_elevation: 0.0,
            // The copies the view shows: a plugin adds its own for what it
            // draws past them.
            content_overflows: false,
        };
        let wraps: Vec<i16> = tile_cover(&parameters, 0, Range::new(0, 0), None).iter().map(|t| t.wrap).collect();
        out_count.write(wraps.len());
        if !out_wraps.is_null() && capacity >= wraps.len() && !wraps.is_empty() {
            // SAFETY: non-null and capacity >= wraps.len().
            unsafe { core::ptr::copy_nonoverlapping(wraps.as_ptr(), out_wraps, wraps.len()) };
        }
        Ok(())
    })
}

/// `mln_plugin_view_project_tile_point()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_view_project_tile_point(
    view: *const mln_plugin_view,
    tile_id: mln_tile_id,
    x: f64,
    y: f64,
    elevation_m: f64,
    out_point: *mut mln_plugin_projected_point,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let view = unsafe { arg::<CView<'_>>(view, "view must not be null") }?;
        // SAFETY: caller's contract.
        let out_point = unsafe { out(out_point, "out_point must not be null") }?;
        let tile = unwrapped_tile_id(tile_id)?;
        let projected = TileProjector::new(view.inner, &tile).project_as_drawn(&Point::new(x, y), elevation_m);
        out_point.write(mln_plugin_projected_point {
            clip_x: projected.point.x,
            clip_y: projected.point.y,
            signed_distance_from_camera: projected.signed_distance_from_camera,
            occluded: projected.occluded,
        });
        Ok(())
    })
}

/// `mln_plugin_view_map_aligned_scale_at()`.
///
/// # Safety
///
/// `view` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_view_map_aligned_scale_at(
    view: *const mln_plugin_view,
    tile_id: mln_tile_id,
    x: f64,
    y: f64,
) -> f64 {
    value_call(1.0, || {
        // SAFETY: caller's contract.
        let Some(view) = (unsafe { view.cast::<CView<'_>>().as_ref() }) else {
            return 1.0;
        };
        let Ok(tile) = unwrapped_tile_id(tile_id) else {
            return 1.0;
        };
        TileProjector::new(view.inner, &tile).map_aligned_scale_at(&Point::new(x, y))
    })
}

/// `mln_plugin_view_globe_extrude_scale()`.
///
/// # Safety
///
/// `view` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_view_globe_extrude_scale(
    view: *const mln_plugin_view,
    tile_id: mln_tile_id,
) -> f32 {
    value_call(0.0, || {
        // SAFETY: caller's contract.
        let Some(view) = (unsafe { view.cast::<CView<'_>>().as_ref() }) else {
            return 0.0;
        };
        let Ok(tile) = unwrapped_tile_id(tile_id) else {
            return 0.0;
        };
        globe_extrude_scale(view.inner, &tile)
    })
}

/// `mln_plugin_view_tile_unit_translation()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_view_tile_unit_translation(
    view: *const mln_plugin_view,
    tile_id: mln_tile_id,
    translate_x: f32,
    translate_y: f32,
    anchor: mln_plugin_alignment,
    out_x: *mut f32,
    out_y: *mut f32,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let view = unsafe { arg::<CView<'_>>(view, "view must not be null") }?;
        if out_x.is_null() || out_y.is_null() {
            return Err(Error::invalid_argument("out_x and out_y must not be null"));
        }
        let tile = unwrapped_tile_id(tile_id)?;
        let anchor = to_translate_anchor(anchor)?;
        let [tx, ty] = RenderTile::tile_unit_translation(&tile, [translate_x, translate_y], anchor, view.inner);
        // SAFETY: non-null and caller's contract.
        unsafe {
            out_x.write(tx);
            out_y.write(ty);
        }
        Ok(())
    })
}
