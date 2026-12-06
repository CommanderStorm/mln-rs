//! Host context wrappers and RPC handlers for evaluated layers, views, frames,
//! tiles, buckets, tile-worker geometry building, and decoded resources.

use core::cell::UnsafeCell;
use std::sync::Arc;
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
    DynamicBucket, DynamicBuildCx, DynamicCollisionItem, DynamicEvaluatedLayer, DynamicFrameTile, DynamicPrepareCx,
    DynamicTileCx, DynamicTileData, DynamicUpdateCx,
};
use mln_engine::layer::layer_resource::{DecodedResource, DrawResourceRef, PaintResources, ResourceDecodeBuilder};
use mln_engine::layer::{GeometryVec, bucket_indexes, bucket_vertices, paint_vertices};
use mln_engine::placement::Shape;
use mln_engine::tile::{OverscaledTileID, TileLayer};
use mln_engine::tile_store::TileLodMode;
use mln_engine::tile_store::tile_cover::{TileCoverParameters, tile_cover};
use mln_gfx::shaders::layer_ubo::ProjectionUBO;
use mln_plugin_abi::wire::{
    AddVerticesReq, BinderStatsReq, BoolReply, CameraRelativeProjectionReq, DecodedImageMeta, EvaluatedPaintQuery,
    EvaluatedPaintReq, FrameMetaReply, GroundHeightF32Req, LayoutValueKind, LoadedResourceMeta, NameReq,
    PrepareCxInfoReply, ProjectTilePointReq, PropertyValueReply, RasterTileMeta, StringReply, StyleImageReq,
    TextureInfoReply, TileBuildCxInfoReply, TileBuildEvalLayoutReq, TileBuildResourceReq, TileGeometryInfoReply,
    TileInfoReply, TilePaintAttributesReq, TilePointF64Req, TileProjectionReq, TileUnitTranslationReq, U32Reply,
    U32Req, UpdateCxInfoReply, VertexStreamInfo, WireCollisionItem, WireCollisionShape, WireCollisionShapeKind,
    WireDrawRange, WireFeatureId, WireFeatureType, WireFrameInfo, WireImageAlpha, WireLatLng, WireLightAnchor,
    WireLightInfo, WireLoadedFeatureInfo, WirePlacementItemState, WireProjectedPoint, WireProjectionUbo,
    WireStyleImageInfo, WireTileId, WireVec2, WireViewInfo, decode_binder_interp_req_borrowed,
};
use mln_plugin_abi::{decode_wire, pod};
use mln_style::PropertyEvaluationParameters;
use mln_style::collections::VecSet;
use mln_style::crs::WorldMapping;
use mln_style::error::{Error as StyleError, ErrorKind};
use mln_style::expression::{EvaluationContext, UnavailableImages, ValueConverter};
use mln_style::feature::{GeometryCollection, GeometryTileFeature, Identifier};
use mln_style::geo::{LatLng, WrapMode};
use mln_style::geometry::{FeatureType, Point};
use mln_style::layer::dynamic::{DynamicDefault, DynamicEvaluated, DynamicPropertyValue};
use mln_style::property::evaluated::Evaluated;
use mln_style::property::value::PropertyValue;
use mln_style::range::Range;
use mln_style::tile_id::CanonicalTileID;
use mln_style::time::Instant;
use mln_style::types::LightAnchorType;

use crate::error::Error;
use crate::plugin_host::layer::PluginTileState;
use crate::plugin_host::resources::{HostResources, from_channel_type};
use crate::plugin_host::{
    BorrowedEntry, GLOBAL_HANDLES, HandleOwner, HostReply, ScratchBuf, abi_error, from_color, from_map_mode,
    from_overscaled_tile_id, instant_to_ns, lookup_borrowed, next_handle, overscaled_tile_id, push_borrowed,
    render_pass_to_flags, to_color, to_translate_anchor_wire, unwrapped_tile_id, with_render_handles,
};

// ---------------------------------------------------------------------------
// Host wrapper types stored as borrowed entries during synchronous callbacks
// ---------------------------------------------------------------------------

pub(crate) struct HostEvaluateCx<'a> {
    #[expect(dead_code, reason = "carried alongside parameters for evaluate scope clarity")]
    pub(crate) evaluated: &'a DynamicEvaluatedLayer,
    pub(crate) parameters: &'a PropertyEvaluationParameters,
    #[expect(dead_code, reason = "time_point is passed directly in LayerEvaluateReqPod")]
    pub(crate) time_point: Option<Instant>,
}

pub(crate) struct HostTile<'a> {
    pub(crate) inner: DynamicFrameTile<'a>,
}

impl<'a> HostTile<'a> {
    pub(crate) fn new(inner: DynamicFrameTile<'a>) -> Self {
        Self { inner }
    }
}

pub(crate) struct HostFrame<'a, 'f> {
    pub(crate) inner: &'a LayerFrame<'f>,
}

impl<'a, 'f> HostFrame<'a, 'f> {
    pub(crate) fn new(inner: &'a LayerFrame<'f>) -> Self {
        Self { inner }
    }
}

pub(crate) struct HostUpdateCx<'a, 'p, 't> {
    pub(crate) evaluated: &'a DynamicEvaluatedLayer,
    pub(crate) source_max_zoom: Option<u8>,
    pub(crate) tiles: Vec<HostTile<'t>>,
    raw_cx: *mut DynamicUpdateCx<'a, 'p>,
}

impl<'a, 'p, 't> HostUpdateCx<'a, 'p, 't> {
    pub(crate) fn new(cx: &mut DynamicUpdateCx<'a, 'p>, tiles: &[DynamicFrameTile<'t>]) -> Self {
        let evaluated: &'a DynamicEvaluatedLayer = cx.values.evaluated.as_ref();
        let source_max_zoom = cx.source_max_zoom();
        let tiles = tiles.iter().copied().map(HostTile::new).collect();
        let raw_cx = core::ptr::from_mut(cx);
        Self { evaluated, source_max_zoom, tiles, raw_cx }
    }
}

pub(crate) struct HostTileCx<'a, 'f, 't> {
    pub(crate) evaluated: &'a DynamicEvaluatedLayer,
    pub(crate) frame: HostFrame<'a, 'f>,
    pub(crate) tile: HostTile<'t>,
    pub(crate) res: HostResources,
    pub(crate) paint_resources: &'a PaintResources,
}

impl<'a, 'f, 't> HostTileCx<'a, 'f, 't> {
    pub(crate) fn new(cx: &mut DynamicTileCx<'a, 'f>, tile: &DynamicFrameTile<'t>) -> Self {
        let evaluated: &'a DynamicEvaluatedLayer = cx.values.evaluated.as_ref();
        let frame = HostFrame::new(cx.frame);
        let paint_resources = cx.paint_resources;
        let res = HostResources::from_tile_cx(core::ptr::from_mut(cx));
        Self { evaluated, frame, tile: HostTile::new(*tile), res, paint_resources }
    }
}

pub(crate) struct HostPrepareCx<'a, 'f, 't> {
    pub(crate) evaluated: &'a DynamicEvaluatedLayer,
    pub(crate) frame: HostFrame<'a, 'f>,
    pub(crate) tiles: Vec<HostTile<'t>>,
    pub(crate) picked: &'a [OverscaledTileID],
    pub(crate) images: &'a ImageStore,
    pub(crate) res: HostResources,
    pub(crate) paint_resources: &'a PaintResources,
    raw_cx: *mut DynamicPrepareCx<'a, 'f>,
}

impl<'a, 'f, 't> HostPrepareCx<'a, 'f, 't> {
    pub(crate) fn new(cx: &mut DynamicPrepareCx<'a, 'f>, tiles: &[DynamicFrameTile<'t>]) -> Self {
        let evaluated: &'a DynamicEvaluatedLayer = cx.values.evaluated.as_ref();
        let frame = HostFrame::new(cx.frame);
        let picked = cx.picked;
        let paint_resources = cx.paint_resources;
        let images = cx.images;
        let tiles = tiles.iter().copied().map(HostTile::new).collect();
        let raw_cx = core::ptr::from_mut(cx);
        let res = HostResources::from_prepare_cx(raw_cx);
        Self { evaluated, frame, tiles, picked, images, res, paint_resources, raw_cx }
    }
}

struct LoadedFeature<'a> {
    feature_index: usize,
    feature: mln_engine::tile::Feature<'a>,
    geometry: GeometryCollection,
}

fn wire_feature_id(id: Identifier) -> Option<WireFeatureId> {
    match id {
        Identifier::Null => None,
        Identifier::Uint(u) => Some(WireFeatureId::U64(u)),
        Identifier::Int(i) => Some(WireFeatureId::I64(i)),
        Identifier::Double(d) => {
            const MAX_SAFE_INT: f64 = 9_007_199_254_740_991.0;
            if d.is_finite() && d.fract() == 0.0 && (-MAX_SAFE_INT..=MAX_SAFE_INT).contains(&d) {
                if d >= 0.0 { Some(WireFeatureId::U64(d as u64)) } else { Some(WireFeatureId::I64(d as i64)) }
            } else {
                Some(WireFeatureId::String(d.to_string()))
            }
        }
        Identifier::String(s) => Some(WireFeatureId::String(s)),
    }
}

pub(crate) struct HostBuildCx<'a> {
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
    layers: Vec<&'a DynamicEvaluatedLayer>,
    raw_cx: *mut DynamicBuildCx<'a>,
    current: UnsafeCell<Option<LoadedFeature<'a>>>,
    draw_resources: UnsafeCell<DynamicBucket>,
}

impl<'a> HostBuildCx<'a> {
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
        let layers = cx.layers().iter().map(AsRef::as_ref).collect();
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
            draw_resources: UnsafeCell::new(DynamicBucket::default()),
        })
    }

    pub(crate) fn take_draw_resources(&mut self) -> Vec<DrawResourceRef> {
        core::mem::take(&mut self.draw_resources.get_mut().draw_resources)
    }
}

pub(crate) struct HostLoadedResource {
    pub(crate) inner: Arc<DecodedResource>,
}

fn reply_loaded_resource(owner: HandleOwner, id: u64, inner: Arc<DecodedResource>) -> Result<HostReply, Error> {
    let buffer_count = inner.buffers.len() as u32;
    let image_count = inner.images.len() as u32;
    let handle = next_handle();
    GLOBAL_HANDLES.lock().loaded_resources.insert(owner, handle, Arc::new(HostLoadedResource { inner }));
    HostReply::wire(&Some(LoadedResourceMeta { handle, id, buffer_count, image_count }))
}

// ---------------------------------------------------------------------------
// Borrowed handle lookup helpers
// ---------------------------------------------------------------------------

pub(crate) fn borrow_evaluated_layer<'a>(handle: u64) -> Result<&'a DynamicEvaluatedLayer, Error> {
    match lookup_borrowed(handle) {
        // SAFETY: borrowed handle is valid for the enclosing synchronous callback.
        Some(BorrowedEntry::EvaluatedLayer(ptr)) => Ok(unsafe { &*ptr }),
        _ => Err(Error::invalid_argument(format!("invalid evaluated_layer handle {handle}"))),
    }
}

pub(crate) fn borrow_evaluate_cx<'a>(handle: u64) -> Result<&'a HostEvaluateCx<'a>, Error> {
    match lookup_borrowed(handle) {
        // SAFETY: borrowed handle is valid for the enclosing synchronous callback.
        Some(BorrowedEntry::EvaluateCx(ptr)) => Ok(unsafe { &*ptr.cast::<HostEvaluateCx<'a>>() }),
        _ => Err(Error::invalid_argument(format!("invalid evaluate_cx handle {handle}"))),
    }
}

pub(crate) fn borrow_frame<'a>(handle: u64) -> Result<&'a HostFrame<'a, 'a>, Error> {
    match lookup_borrowed(handle) {
        // SAFETY: borrowed handle is valid for the enclosing synchronous callback.
        Some(BorrowedEntry::Frame(ptr)) => Ok(unsafe { &*ptr.cast::<HostFrame<'a, 'a>>() }),
        _ => Err(Error::invalid_argument(format!("invalid frame handle {handle}"))),
    }
}

fn borrow_view<'a>(handle: u64) -> Result<&'a View, Error> {
    match lookup_borrowed(handle) {
        // SAFETY: borrowed handle is valid for the enclosing synchronous callback.
        Some(BorrowedEntry::View(ptr)) => Ok(unsafe { &*ptr }),
        _ => Err(Error::invalid_argument(format!("invalid view handle {handle}"))),
    }
}

fn borrow_tile<'a>(handle: u64) -> Result<&'a HostTile<'a>, Error> {
    match lookup_borrowed(handle) {
        // SAFETY: borrowed handle is valid for the enclosing synchronous callback.
        Some(BorrowedEntry::Tile(ptr)) => Ok(unsafe { &*ptr.cast::<HostTile<'a>>() }),
        _ => Err(Error::invalid_argument(format!("invalid tile handle {handle}"))),
    }
}

fn borrow_bucket<'a>(handle: u64) -> Result<&'a DynamicBucket, Error> {
    match lookup_borrowed(handle) {
        // SAFETY: borrowed handle is valid for the enclosing synchronous callback.
        Some(BorrowedEntry::TileGeometry(ptr)) => Ok(unsafe { &*ptr }),
        _ => Err(Error::invalid_argument(format!("invalid tile_geometry handle {handle}"))),
    }
}

fn borrow_update_cx<'a>(handle: u64) -> Result<&'a HostUpdateCx<'a, 'a, 'a>, Error> {
    match lookup_borrowed(handle) {
        // SAFETY: borrowed handle is valid for the enclosing synchronous callback.
        Some(BorrowedEntry::UpdateCx(ptr)) => Ok(unsafe { &*ptr.cast::<HostUpdateCx<'a, 'a, 'a>>() }),
        _ => Err(Error::invalid_argument(format!("invalid update_cx handle {handle}"))),
    }
}

fn borrow_prepare_cx<'a>(handle: u64) -> Result<&'a HostPrepareCx<'a, 'a, 'a>, Error> {
    match lookup_borrowed(handle) {
        // SAFETY: borrowed handle is valid for the enclosing synchronous callback.
        Some(BorrowedEntry::PrepareCx(ptr)) => Ok(unsafe { &*ptr.cast::<HostPrepareCx<'a, 'a, 'a>>() }),
        _ => Err(Error::invalid_argument(format!("invalid prepare_cx handle {handle}"))),
    }
}

fn borrow_build_cx<'a>(handle: u64) -> Result<&'a HostBuildCx<'a>, Error> {
    match lookup_borrowed(handle) {
        // SAFETY: borrowed handle is valid for the enclosing synchronous callback.
        Some(BorrowedEntry::TileBuildCx(ptr)) => Ok(unsafe { &*ptr.cast::<HostBuildCx<'a>>() }),
        _ => Err(Error::invalid_argument(format!("invalid tile_build_cx handle {handle}"))),
    }
}

fn borrow_bucket_builder<'a>(handle: u64) -> Result<&'a mut DynamicBucket, Error> {
    match lookup_borrowed(handle) {
        // SAFETY: borrowed handle is valid for the enclosing synchronous callback.
        Some(BorrowedEntry::TileGeometryBuilder(ptr)) => Ok(unsafe { &mut *ptr }),
        _ => Err(Error::invalid_argument(format!("invalid tile_geometry_builder handle {handle}"))),
    }
}

fn borrow_resource_builder<'a>(handle: u64) -> Result<&'a mut ResourceDecodeBuilder, Error> {
    match lookup_borrowed(handle) {
        // SAFETY: borrowed handle is valid for the enclosing synchronous callback.
        Some(BorrowedEntry::ResourceBuilder(ptr)) => Ok(unsafe { &mut *ptr }),
        _ => Err(Error::invalid_argument(format!("invalid resource_builder handle {handle}"))),
    }
}

pub(crate) fn projection_ubo_to_wire(ubo: ProjectionUBO) -> WireProjectionUbo {
    WireProjectionUbo {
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

pub(crate) fn projection_ubo_from_wire(ubo: WireProjectionUbo) -> ProjectionUBO {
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

fn wire_lat_lng(ll: WireLatLng) -> Result<LatLng, Error> {
    LatLng::new(ll.latitude, ll.longitude).map_err(|err| Error::invalid_argument(err.to_string()))
}

fn from_lat_lng(ll: LatLng) -> WireLatLng {
    WireLatLng { latitude: ll.latitude(), longitude: ll.longitude() }
}

// ---------------------------------------------------------------------------
// 0x0200: EvaluatedLayer
// ---------------------------------------------------------------------------

pub(crate) fn evaluated_layer_id(handle: u64) -> Result<HostReply, Error> {
    let layer = borrow_evaluated_layer(handle)?;
    HostReply::wire(&StringReply { value: layer.style.id.clone() })
}

pub(crate) fn evaluated_layer_paint(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let layer = borrow_evaluated_layer(handle)?;
    let EvaluatedPaintReq { slot, query } = decode_wire(req).map_err(abi_error)?;
    let idx = slot as usize;

    let reply =
        match query {
            EvaluatedPaintQuery::IsConstant => {
                PropertyValueReply::Bool(layer.paint.get(idx).is_some_and(DynamicEvaluated::is_constant))
            }
            EvaluatedPaintQuery::F32 => {
                let v = layer
                    .paint
                    .get(idx)
                    .and_then(DynamicEvaluated::uniform_float)
                    .ok_or_else(|| Error::invalid_argument(format!("paint slot {slot} is not a float property")))?;
                PropertyValueReply::F32(v)
            }
            EvaluatedPaintQuery::F32ConstantOr(fallback) => {
                let prop = layer
                    .paint
                    .get(idx)
                    .ok_or_else(|| Error::invalid_argument(format!("paint slot {slot} out of range")))?;
                if prop.as_float().is_none() {
                    return Err(Error::invalid_argument(format!("paint slot {slot} is not a float property")));
                }
                PropertyValueReply::F32(prop.constant_or_float(fallback))
            }
            EvaluatedPaintQuery::Bool => {
                let v = layer
                    .paint
                    .get(idx)
                    .and_then(DynamicEvaluated::uniform_bool)
                    .ok_or_else(|| Error::invalid_argument(format!("paint slot {slot} is not a bool property")))?;
                PropertyValueReply::Bool(v)
            }
            EvaluatedPaintQuery::Color => {
                let v = layer
                    .paint
                    .get(idx)
                    .and_then(DynamicEvaluated::uniform_color)
                    .ok_or_else(|| Error::invalid_argument(format!("paint slot {slot} is not a color property")))?;
                PropertyValueReply::Color(from_color(v))
            }
            EvaluatedPaintQuery::ColorConstantOr(fallback) => {
                let prop = layer
                    .paint
                    .get(idx)
                    .ok_or_else(|| Error::invalid_argument(format!("paint slot {slot} out of range")))?;
                if prop.as_color().is_none() {
                    return Err(Error::invalid_argument(format!("paint slot {slot} is not a color property")));
                }
                PropertyValueReply::Color(from_color(prop.constant_or_color(to_color(fallback)?)))
            }
            EvaluatedPaintQuery::Vec2 => {
                let [x, y] = layer
                    .paint
                    .get(idx)
                    .and_then(DynamicEvaluated::uniform_vec2)
                    .ok_or_else(|| Error::invalid_argument(format!("paint slot {slot} is not a vec2 property")))?;
                PropertyValueReply::Vec2(WireVec2 { x, y })
            }
            EvaluatedPaintQuery::LatLng => {
                let v =
                    layer.paint.get(idx).and_then(DynamicEvaluated::uniform_lat_lng).ok_or_else(|| {
                        Error::invalid_argument(format!("paint slot {slot} is not a lat_lng property"))
                    })?;
                PropertyValueReply::LatLng(from_lat_lng(v))
            }
            EvaluatedPaintQuery::RotationDegrees => {
                let v =
                    layer.paint.get(idx).and_then(DynamicEvaluated::uniform_rotation).ok_or_else(|| {
                        Error::invalid_argument(format!("paint slot {slot} is not a rotation property"))
                    })?;
                PropertyValueReply::F32(v.angle() as f32)
            }
            EvaluatedPaintQuery::String => {
                let v = layer.paint.get(idx).and_then(DynamicEvaluated::uniform_str).ok_or_else(|| {
                    Error::invalid_argument(format!("paint slot {slot} is not a string/enum property"))
                })?;
                PropertyValueReply::String(v.to_owned())
            }
            EvaluatedPaintQuery::Enum => {
                let desc = layer
                    .style
                    .dynamic_type()
                    .paint_property(idx)
                    .ok_or_else(|| Error::invalid_argument(format!("paint slot {slot} out of range")))?;
                let DynamicDefault::Enum { variants, default } = &desc.default else {
                    return Err(Error::invalid_argument(format!("paint slot {slot} is not an enum property")));
                };
                let index = layer
                    .paint
                    .get(idx)
                    .and_then(|v| v.enum_index(variants, *default))
                    .ok_or_else(|| Error::invalid_argument(format!("paint slot {slot} is not an enum property")))?;
                PropertyValueReply::Enum(index)
            }
        };
    HostReply::wire(&reply)
}

// ---------------------------------------------------------------------------
// 0x0300: View & Frame
// ---------------------------------------------------------------------------

pub(crate) fn view_info(handle: u64) -> Result<HostReply, Error> {
    let v = borrow_view(handle)?;
    let size = v.size();
    let info = WireViewInfo {
        width: size.width,
        height: size.height,
        zoom: v.zoom(),
        integer_zoom: v.integer_zoom(),
        angle_rad: v.angle(),
        pitch_rad: v.pitch(),
        camera_to_center_distance: v.camera_to_center_distance(),
        is_globe: v.is_globe(),
        world_wraps: v.world().wraps(),
        center: from_lat_lng(v.center(WrapMode::Unwrapped)),
        roll_rad: v.roll(),
        fov_rad: v.fov(),
    };
    HostReply::wire(&info)
}

pub(crate) fn view_eye_world(handle: u64) -> Result<HostReply, Error> {
    let v = borrow_view(handle)?;
    HostReply::wire(&v.eye_position().to_array())
}

pub(crate) fn view_world_from_lat_lng(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let v = borrow_view(handle)?;
    let ll: WireLatLng = decode_wire(req).map_err(abi_error)?;
    let p = v.world().world_from_lat_lng(&wire_lat_lng(ll)?);
    HostReply::wire(&(p.x, p.y))
}

pub(crate) fn view_lat_lng_near_center(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let v = borrow_view(handle)?;
    let ll: WireLatLng = decode_wire(req).map_err(abi_error)?;
    let near = v.lat_lng_near_center(&wire_lat_lng(ll)?);
    HostReply::wire(&from_lat_lng(near))
}

pub(crate) fn view_ground_meters_per_world_unit(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let v = borrow_view(handle)?;
    let ll: WireLatLng = decode_wire(req).map_err(abi_error)?;
    let m = v.ground_meters_per_world_unit_at(&wire_lat_lng(ll)?);
    HostReply::wire(&m)
}

pub(crate) fn view_world_copies(handle: u64) -> Result<HostReply, Error> {
    let v = borrow_view(handle)?;
    let parameters = TileCoverParameters {
        view: v.clone(),
        tile_lod_min_radius: 3.0,
        tile_lod_scale: 1.0,
        tile_lod_pitch_threshold: core::f64::consts::FRAC_PI_3,
        tile_lod_mode: TileLodMode::Default,
        requested_zoom: None,
        round_zoom: false,
        max_content_elevation: 0.0,
        content_overflows: false,
    };
    let wraps: Vec<i16> = tile_cover(&parameters, 0, Range::new(0, 0), None).iter().map(|t| t.wrap).collect();
    HostReply::wire(&wraps)
}

pub(crate) fn view_project_tile_point(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let v = borrow_view(handle)?;
    let ProjectTilePointReq { tile_id, x, y, elevation_m } = decode_wire(req).map_err(abi_error)?;
    let tile = unwrapped_tile_id(tile_id)?;
    let projected = TileProjector::new(v, &tile).project_as_drawn(&Point::new(x, y), elevation_m);
    HostReply::wire(&WireProjectedPoint {
        clip_x: projected.point.x,
        clip_y: projected.point.y,
        signed_distance_from_camera: projected.signed_distance_from_camera,
        occluded: projected.occluded,
    })
}

pub(crate) fn view_map_aligned_scale_at(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let v = borrow_view(handle)?;
    let TilePointF64Req { tile_id, x, y } = decode_wire(req).map_err(abi_error)?;
    let tile = unwrapped_tile_id(tile_id)?;
    let scale = TileProjector::new(v, &tile).map_aligned_scale_at(&Point::new(x, y));
    HostReply::wire(&scale)
}

pub(crate) fn view_globe_extrude_scale(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let v = borrow_view(handle)?;
    let tile_id: WireTileId = decode_wire(req).map_err(abi_error)?;
    let tile = unwrapped_tile_id(tile_id)?;
    HostReply::wire(&globe_extrude_scale(v, &tile))
}

pub(crate) fn view_tile_unit_translation(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let v = borrow_view(handle)?;
    let TileUnitTranslationReq { tile_id, translate, anchor } = decode_wire(req).map_err(abi_error)?;
    let tile = unwrapped_tile_id(tile_id)?;
    let anchor = to_translate_anchor_wire(anchor);
    let [tx, ty] = RenderTile::tile_unit_translation(&tile, [translate.x, translate.y], anchor, v);
    HostReply::wire(&WireVec2 { x: tx, y: ty })
}

pub(crate) fn frame_info(handle: u64) -> Result<HostReply, Error> {
    let frame = borrow_frame(handle)?;
    let f = frame.inner;
    let size = f.size();
    let info = WireFrameInfo {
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
        time_point_ns: f.time_point().map(instant_to_ns),
        placement_fade: f.placement_fade,
    };
    let light = f.light;
    let anchor = match *light.light_anchor.uniform() {
        LightAnchorType::Map => WireLightAnchor::Map,
        LightAnchorType::Viewport => WireLightAnchor::Viewport,
    };
    let light_info = WireLightInfo {
        anchor,
        position: light.light_position.uniform().cartesian(),
        color: from_color(*light.light_color.uniform()),
        intensity: *light.light_intensity.uniform(),
    };
    let view_handle = push_borrowed(BorrowedEntry::View(core::ptr::from_ref(f.view)))?;
    HostReply::wire(&FrameMetaReply { info, view_handle, light: light_info })
}

pub(crate) fn frame_tile_projection(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let frame = borrow_frame(handle)?;
    let TileProjectionReq { tile_id, transform: t } = decode_wire(req).map_err(abi_error)?;
    let tile = unwrapped_tile_id(tile_id)?;
    let tile_transform = TileTransform {
        translate: t.translate,
        anchor: to_translate_anchor_wire(t.translate_anchor),
        near_clipped: t.near_clipped,
        pixel_aligned: t.pixel_aligned,
    };
    let mut proj = tile_projection(&tile, frame.inner, tile_transform);
    apply_volume_depth(&mut proj, frame.inner, t.volume_depth, t.depth_setback);
    HostReply::wire(&projection_ubo_to_wire(proj.ubo()))
}

pub(crate) fn frame_camera_relative_projection(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let frame = borrow_frame(handle)?;
    let CameraRelativeProjectionReq { origin_world, volume_depth } = decode_wire(req).map_err(abi_error)?;
    let matrix = camera_relative_projection(frame.inner, origin_world, volume_depth);
    HostReply::wire(&matrix)
}

pub(crate) fn frame_ground_height(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let frame = borrow_frame(handle)?;
    let GroundHeightF32Req { tile_id, x, y } = decode_wire(req).map_err(abi_error)?;
    let height = match frame.inner.ground.as_deref() {
        Some(ground) => {
            let tile = unwrapped_tile_id(tile_id)?;
            ground.tile(tile).height(Vec2::new(x, y))
        }
        None => 0.0,
    };
    HostReply::wire(&height)
}

pub(crate) fn frame_ground_depth_texture(owner: HandleOwner, handle: u64) -> Result<HostReply, Error> {
    let frame = borrow_frame(handle)?;
    let Some(tex) = frame.inner.ground.as_deref().and_then(|g| g.depth()).cloned() else {
        return HostReply::wire(&Option::<TextureInfoReply>::None);
    };
    let id = tex.id();
    let tex_handle = next_handle();
    with_render_handles(|tables| {
        tables.textures.insert(owner, tex_handle, tex);
    });
    HostReply::wire(&Some(TextureInfoReply { handle: tex_handle, id }))
}

pub(crate) fn frame_collision_shapes(handle: u64) -> Result<HostReply, Error> {
    let frame = borrow_frame(handle)?;
    let shapes: Vec<WireCollisionShape> = frame
        .inner
        .collision_shapes
        .iter()
        .map(|tested| {
            let kind = match tested.shape {
                Shape::Box(aabb) => WireCollisionShapeKind::Box {
                    min: WireVec2 { x: aabb.min.x, y: aabb.min.y },
                    max: WireVec2 { x: aabb.max.x, y: aabb.max.y },
                },
                Shape::Circle { center, radius } => {
                    WireCollisionShapeKind::Circle { center: WireVec2 { x: center.x, y: center.y }, radius }
                }
            };
            WireCollisionShape { kind, placed: tested.placed }
        })
        .collect();
    HostReply::wire(&shapes)
}

// ---------------------------------------------------------------------------
// 0x0400: Tile & TileGeometry
// ---------------------------------------------------------------------------

pub(crate) fn tile_info(handle: u64) -> Result<HostReply, Error> {
    let tile = borrow_tile(handle)?;
    let mut data_passes = 0u32;
    if tile.inner.has_data_for_pass(RenderPass::OPAQUE) {
        data_passes |= pod::RENDER_PASS_OPAQUE;
    }
    if tile.inner.has_data_for_pass(RenderPass::TRANSLUCENT) {
        data_passes |= pod::RENDER_PASS_TRANSLUCENT;
    }
    let (geometry_handle, placement_version) = match tile.inner.data() {
        DynamicTileData::Geometry { bucket, .. } => {
            let h = push_borrowed(BorrowedEntry::TileGeometry(core::ptr::from_ref(bucket)))?;
            (h, bucket.placement_version)
        }
        _ => (0, 0),
    };
    HostReply::wire(&TileInfoReply {
        id: from_overscaled_tile_id(tile.inner.id()),
        draw_id: from_overscaled_tile_id(tile.inner.draw_id()),
        render_passes: render_pass_to_flags(tile.inner.render_passes()),
        data_passes,
        geometry_handle,
        placement_version,
    })
}

pub(crate) fn tile_geometry_vertices(owner: HandleOwner, handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let tile = borrow_tile(handle)?;
    let U32Req { value: stream_index } = decode_wire(req).map_err(abi_error)?;
    let DynamicTileData::Geometry { bucket, geometry, .. } = tile.inner.data() else {
        return HostReply::wire(&Option::<u64>::None);
    };
    let Some(stream) = bucket.vertices.get(stream_index as usize) else {
        return HostReply::wire(&Option::<u64>::None);
    };
    let Some(buf) = bucket_vertices(geometry, &stream.bytes) else {
        return HostReply::wire(&Option::<u64>::None);
    };
    let buf_handle = next_handle();
    with_render_handles(|tables| {
        tables.vertex_buffers.insert(owner, buf_handle, buf);
    });
    HostReply::wire(&Some(buf_handle))
}

pub(crate) fn tile_geometry_indexes(owner: HandleOwner, handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let tile = borrow_tile(handle)?;
    let U32Req { value: stream_index } = decode_wire(req).map_err(abi_error)?;
    let DynamicTileData::Geometry { bucket, geometry, .. } = tile.inner.data() else {
        return HostReply::wire(&Option::<u64>::None);
    };
    let Some(indexes) = bucket.indexes.get(stream_index as usize) else {
        return HostReply::wire(&Option::<u64>::None);
    };
    let Some(buf) = bucket_indexes(geometry, indexes) else {
        return HostReply::wire(&Option::<u64>::None);
    };
    let buf_handle = next_handle();
    with_render_handles(|tables| {
        tables.index_buffers.insert(owner, buf_handle, buf);
    });
    HostReply::wire(&Some(buf_handle))
}

pub(crate) fn tile_paint_attributes(owner: HandleOwner, handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let tile = borrow_tile(handle)?;
    let TilePaintAttributesReq { resources_handle, evaluated_handle } = decode_wire(req).map_err(abi_error)?;
    let res = crate::plugin_host::resources::borrow_resources(resources_handle)?;
    let evaluated = borrow_evaluated_layer(evaluated_handle)?;
    let DynamicTileData::Geometry { bucket, geometry, .. } = tile.inner.data() else {
        return HostReply::wire(&Option::<u64>::None);
    };
    let Some(binders) = bucket.binders.get(&evaluated.style.id) else {
        return HostReply::wire(&Option::<u64>::None);
    };
    let vertices = res.with_result(|r| {
        Ok(paint_vertices(r, geometry, &binders.interleaved_vertex_buffer, binders.depends_on_feature_state()))
    })?;
    let paint = binders.paint(evaluated.style.dynamic_type(), &evaluated.paint, vertices.as_ref());
    let paint_handle = next_handle();
    with_render_handles(|tables| {
        tables.paint_attributes.insert(owner, paint_handle, paint);
    });
    HostReply::wire(&Some(paint_handle))
}

pub(crate) fn tile_raster_info(handle: u64) -> Result<HostReply, Error> {
    let tile = borrow_tile(handle)?;
    let DynamicTileData::Raster(raster) = tile.inner.data() else {
        return HostReply::wire(&Option::<RasterTileMeta>::None);
    };
    // A plugin layer's source decodes its tiles to texels.
    let img = raster.pixels().ok_or_else(|| Error::new(ErrorKind::NotFound, "tile's texels are not in memory"))?;
    let image_id = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        raster.id().hash(&mut h);
        h.finish()
    };
    let meta = RasterTileMeta { image_id, width: img.size.width, height: img.size.height };
    HostReply::wire_with_payload(&Some(meta), img.data.clone())
}

pub(crate) fn tile_resource(owner: HandleOwner, handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let tile = borrow_tile(handle)?;
    let U32Req { value: index } = decode_wire(req).map_err(abi_error)?;
    let DynamicTileData::Geometry { bucket, .. } = tile.inner.data() else {
        return HostReply::wire(&Option::<LoadedResourceMeta>::None);
    };
    let Some((id, inner)) = bucket.held.get(index as usize).and_then(|r| r.loaded()) else {
        return HostReply::wire(&Option::<LoadedResourceMeta>::None);
    };
    reply_loaded_resource(owner, id, inner)
}

pub(crate) fn tile_placement_states(handle: u64) -> Result<HostReply, Error> {
    let tile = borrow_tile(handle)?;
    let states: Vec<WirePlacementItemState> = match tile.inner.data() {
        DynamicTileData::Geometry { bucket, .. } => bucket
            .placement_states
            .iter()
            .map(|s| WirePlacementItemState { opacity: s.opacity, placed: s.placed })
            .collect(),
        _ => Vec::new(),
    };
    HostReply::wire(&states)
}

pub(crate) fn tile_geometry_info(handle: u64) -> Result<HostReply, Error> {
    let bucket = borrow_bucket(handle)?;
    let vertex_streams: Vec<VertexStreamInfo> =
        bucket.vertices.iter().map(|s| VertexStreamInfo { count: s.vertex_count as u32, stride: s.stride }).collect();
    let index_counts: Vec<u32> = bucket.indexes.iter().map(|i| GeometryVec::len(i) as u32).collect();
    let draw_ranges: Vec<WireDrawRange> = bucket
        .ranges
        .iter()
        .map(|r| WireDrawRange {
            first_index: r.first_index,
            index_count: r.index_count,
            base_vertex: r.base_vertex,
            first_instance: r.first_instance,
            instance_count: r.instance_count,
        })
        .collect();
    let reply =
        TileGeometryInfoReply { vertex_streams, index_counts, draw_ranges, max_elevation: bucket.max_elevation };
    HostReply::wire_with_payload(&reply, bucket.metadata.clone())
}

pub(crate) fn tile_geometry_binder_interpolation_factor(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let bucket = borrow_bucket(handle)?;
    let (layer_id, paint_slot, zoom) = decode_binder_interp_req_borrowed(req).map_err(abi_error)?;
    let factor = u16::try_from(paint_slot)
        .ok()
        .and_then(|slot| bucket.binders.get(layer_id).map(|b| b.interpolation_factor(slot, zoom)))
        .unwrap_or(0.0);
    HostReply::wire(&factor)
}

pub(crate) fn tile_geometry_binder_statistics_max_f32(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let bucket = borrow_bucket(handle)?;
    let BinderStatsReq { layer_id, paint_slot } = decode_wire(req).map_err(abi_error)?;
    let slot = u16::try_from(paint_slot).map_err(|_| Error::invalid_argument("paint_slot out of range"))?;
    let max = bucket.binders.get(&layer_id).and_then(|b| b.statistics_max_f32(slot));
    HostReply::wire(&max)
}

// ---------------------------------------------------------------------------
// 0x0500: UpdateCx, PrepareCx & PaintResources
// ---------------------------------------------------------------------------

pub(crate) fn update_cx_info(handle: u64) -> Result<HostReply, Error> {
    let cx = borrow_update_cx(handle)?;
    let mut tile_handles = Vec::with_capacity(cx.tiles.len());
    for tile in &cx.tiles {
        tile_handles.push(push_borrowed(BorrowedEntry::Tile(core::ptr::from_ref(tile).cast()))?);
    }
    HostReply::wire(&UpdateCxInfoReply { source_max_zoom: cx.source_max_zoom, tile_handles })
}

pub(crate) fn update_cx_pick_tiles(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let cx = borrow_update_cx(handle)?;
    let raw_tiles: Vec<WireTileId> = decode_wire(req).map_err(abi_error)?;
    let parsed: Result<Vec<OverscaledTileID>, Error> = raw_tiles.into_iter().map(overscaled_tile_id).collect();
    // SAFETY: `cx.raw_cx` lives for the enclosing synchronous `update` call.
    unsafe { (*cx.raw_cx).pick_tiles(parsed?) };
    Ok(HostReply::empty())
}

pub(crate) fn prepare_cx_info(handle: u64) -> Result<HostReply, Error> {
    let cx = borrow_prepare_cx(handle)?;
    let resources_handle = push_borrowed(BorrowedEntry::Resources(core::ptr::from_ref(&cx.res)))?;
    let mut tile_handles = Vec::with_capacity(cx.tiles.len());
    for tile in &cx.tiles {
        tile_handles.push(push_borrowed(BorrowedEntry::Tile(core::ptr::from_ref(tile).cast()))?);
    }
    let picked_tiles: Vec<WireTileId> = cx.picked.iter().copied().map(from_overscaled_tile_id).collect();
    // SAFETY: `cx.raw_cx` lives for the enclosing synchronous `prepare` call.
    let size = unsafe { (*cx.raw_cx).destination_size() };
    let style_image_version = cx.images.images_version();
    HostReply::wire(&PrepareCxInfoReply {
        resources_handle,
        tile_handles,
        picked_tiles,
        destination_size: (size.width, size.height),
        style_image_version,
    })
}

pub(crate) fn prepare_cx_tile_resources(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let cx = borrow_prepare_cx(handle)?;
    let tile_id: WireTileId = decode_wire(req).map_err(abi_error)?;
    let id = overscaled_tile_id(tile_id)?;
    // SAFETY: `cx.raw_cx` lives for the enclosing synchronous `prepare` call.
    let tile_res = unsafe { (*cx.raw_cx).tile_state(&id) }
        .and_then(|any| any.downcast_ref::<PluginTileState>())
        .map_or(0, |state| state.handle);
    Ok(HostReply::reply(pod::encode_u64(tile_res).to_vec()))
}

pub(crate) fn prepare_cx_take_tile_changes(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let cx = borrow_prepare_cx(handle)?;
    let tile_id: WireTileId = decode_wire(req).map_err(abi_error)?;
    let id = overscaled_tile_id(tile_id)?;
    // SAFETY: `cx.raw_cx` lives for the enclosing synchronous `prepare` call.
    let changes = unsafe { (*cx.raw_cx).take_tile_changes(&id) };
    let mut flags = 0u32;
    if changes.paint {
        flags |= 1 << 0;
    }
    if changes.opacity {
        flags |= 1 << 1;
    }
    if changes.dynamic {
        flags |= 1 << 2;
    }
    if changes.sort {
        flags |= 1 << 3;
    }
    HostReply::wire(&U32Reply { value: flags })
}

pub(crate) fn prepare_cx_style_image(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let cx = borrow_prepare_cx(handle)?;
    let StyleImageReq { name, include_pixels } = decode_wire(req).map_err(abi_error)?;
    let Some(img) = cx.images.image(&name) else {
        return HostReply::wire(&Option::<WireStyleImageInfo>::None);
    };
    let info = WireStyleImageInfo {
        width: img.image.size.width,
        height: img.image.size.height,
        pixel_ratio: img.pixel_ratio,
        sdf: img.sdf,
    };
    let pixels = if include_pixels { img.image.data.clone() } else { Vec::new() };
    HostReply::wire_with_payload(&Some(info), pixels)
}

pub(crate) fn prepare_cx_read_shared_target(owner: HandleOwner, handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let cx = borrow_prepare_cx(handle)?;
    let NameReq { name } = decode_wire(req).map_err(abi_error)?;
    // SAFETY: `cx.raw_cx` lives for the enclosing synchronous `prepare` call.
    let Some(tex) = (unsafe { (*cx.raw_cx).read_target(&name) }) else {
        return HostReply::wire(&Option::<TextureInfoReply>::None);
    };
    let id = tex.id();
    let tex_handle = next_handle();
    with_render_handles(|tables| {
        tables.textures.insert(owner, tex_handle, tex);
    });
    HostReply::wire(&Some(TextureInfoReply { handle: tex_handle, id }))
}

pub(crate) fn prepare_cx_shared_target_info(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let cx = borrow_prepare_cx(handle)?;
    let NameReq { name } = decode_wire(req).map_err(abi_error)?;
    // SAFETY: `cx.raw_cx` lives for the enclosing synchronous `prepare` call.
    let info =
        unsafe { (*cx.raw_cx).target_info(&name) }.map(|(size, kind)| mln_plugin_abi::wire::WireSharedTargetInfo {
            width: size.width,
            height: size.height,
            channel_type: from_channel_type(kind),
        });
    HostReply::wire(&info)
}

pub(crate) fn prepare_cx_request_repaint(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let cx = borrow_prepare_cx(handle)?;
    let delay_ns: Option<u64> = decode_wire(req).map_err(abi_error)?;
    match delay_ns {
        None => {
            // SAFETY: `cx.raw_cx` lives for the enclosing synchronous `prepare` call.
            unsafe { (*cx.raw_cx).request_repaint() };
        }
        Some(ns) => {
            // SAFETY: `cx.raw_cx` lives for the enclosing synchronous `prepare` call.
            unsafe { (*cx.raw_cx).request_repaint_after(Duration::from_nanos(ns)) };
        }
    }
    Ok(HostReply::empty())
}

pub(crate) fn paint_resource(owner: HandleOwner, handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let U32Req { value: paint_slot } = decode_wire(req).map_err(abi_error)?;
    let paint_resources: &PaintResources = match lookup_borrowed(handle) {
        // SAFETY: borrowed handle is valid for the enclosing synchronous callback.
        Some(BorrowedEntry::TileCx(ptr)) => unsafe { (*ptr.cast::<HostTileCx<'_, '_, '_>>()).paint_resources },
        // SAFETY: borrowed handle is valid for the enclosing synchronous callback.
        Some(BorrowedEntry::PrepareCx(ptr)) => unsafe { (*ptr.cast::<HostPrepareCx<'_, '_, '_>>()).paint_resources },
        _ => return Err(Error::invalid_argument(format!("invalid tile_cx/prepare_cx handle {handle}"))),
    };
    let Some((id, inner)) = paint_resources.get(paint_slot).and_then(|r| r.loaded()) else {
        return HostReply::wire(&Option::<LoadedResourceMeta>::None);
    };
    reply_loaded_resource(owner, id, inner)
}

// ---------------------------------------------------------------------------
// 0x0600: TileBuildCx & TileGeometryBuilder
// ---------------------------------------------------------------------------

fn eval_layout_value<T>(
    cx: &HostBuildCx<'_>,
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
    let style = &layer.style;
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
        let loaded = unsafe { &*cx.current.get() }
            .as_ref()
            .ok_or_else(|| Error::invalid_state("no feature loaded; call TileBuildCxLoadFeature first"))?;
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

pub(crate) fn tile_build_cx_info(handle: u64) -> Result<HostReply, Error> {
    let cx = borrow_build_cx(handle)?;
    let mut layer_handles = Vec::with_capacity(cx.layers.len());
    for &layer in &cx.layers {
        layer_handles.push(push_borrowed(BorrowedEntry::EvaluatedLayer(core::ptr::from_ref(layer)))?);
    }
    HostReply::wire(&TileBuildCxInfoReply {
        tile_id: from_overscaled_tile_id(cx.tile),
        zoom: cx.zoom,
        mode: from_map_mode(cx.mode),
        pixel_ratio: cx.pixel_ratio,
        first_load: cx.first_load,
        feature_count: cx.selected_features.len() as u32,
        layer_handles,
    })
}

pub(crate) fn tile_build_cx_eval_layout(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let cx = borrow_build_cx(handle)?;
    let TileBuildEvalLayoutReq { layer_index, layout_slot, for_current_feature, kind } =
        decode_wire(req).map_err(abi_error)?;
    let layer_index = layer_index as usize;
    let reply = match kind {
        LayoutValueKind::F32 => {
            let v =
                eval_layout_value(cx, layer_index, layout_slot, for_current_feature, |prop, def| match (prop, def) {
                    (DynamicPropertyValue::Float(pv), DynamicDefault::Float(d)) => Some((pv, *d)),
                    _ => None,
                })?;
            PropertyValueReply::F32(v)
        }
        LayoutValueKind::Bool => {
            let v =
                eval_layout_value(cx, layer_index, layout_slot, for_current_feature, |prop, def| match (prop, def) {
                    (DynamicPropertyValue::Bool(pv), DynamicDefault::Bool(d)) => Some((pv, *d)),
                    _ => None,
                })?;
            PropertyValueReply::Bool(v)
        }
        LayoutValueKind::Color => {
            let v =
                eval_layout_value(cx, layer_index, layout_slot, for_current_feature, |prop, def| match (prop, def) {
                    (DynamicPropertyValue::Color(pv), DynamicDefault::Color(d)) => Some((pv, *d)),
                    _ => None,
                })?;
            PropertyValueReply::Color(from_color(v))
        }
        LayoutValueKind::Vec2 => {
            let [x, y] =
                eval_layout_value(cx, layer_index, layout_slot, for_current_feature, |prop, def| match (prop, def) {
                    (DynamicPropertyValue::Vec2(pv), DynamicDefault::Vec2(d)) => Some((pv, *d)),
                    _ => None,
                })?;
            PropertyValueReply::Vec2(WireVec2 { x, y })
        }
        LayoutValueKind::LatLng => {
            let v =
                eval_layout_value(cx, layer_index, layout_slot, for_current_feature, |prop, def| match (prop, def) {
                    (DynamicPropertyValue::LatLng(pv), DynamicDefault::LatLng(d)) => Some((pv, *d)),
                    _ => None,
                })?;
            PropertyValueReply::LatLng(from_lat_lng(v))
        }
        LayoutValueKind::RotationDegrees => {
            let v =
                eval_layout_value(cx, layer_index, layout_slot, for_current_feature, |prop, def| match (prop, def) {
                    (DynamicPropertyValue::Rotation(pv), DynamicDefault::Rotation(d)) => Some((pv, *d)),
                    _ => None,
                })?;
            PropertyValueReply::F32(v.angle() as f32)
        }
        LayoutValueKind::String => {
            let v =
                eval_layout_value(cx, layer_index, layout_slot, for_current_feature, |prop, def| match (prop, def) {
                    (DynamicPropertyValue::String(pv), DynamicDefault::String(d)) => Some((pv, (*d).to_owned())),
                    _ => None,
                })?;
            PropertyValueReply::String(v)
        }
        LayoutValueKind::Enum => {
            let layer = cx
                .layers
                .get(layer_index)
                .ok_or_else(|| Error::new(ErrorKind::NotFound, format!("layer_index {layer_index} out of range")))?;
            let desc = layer
                .style
                .dynamic_type()
                .layout_property(layout_slot as usize)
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
            PropertyValueReply::Enum(idx)
        }
    };
    HostReply::wire(&reply)
}

pub(crate) fn tile_build_cx_eval_draw_resource(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let cx = borrow_build_cx(handle)?;
    let TileBuildResourceReq { layer_index, layout_slot, for_current_feature } = decode_wire(req).map_err(abi_error)?;
    let layer_index = layer_index as usize;
    let layer = cx
        .layers
        .get(layer_index)
        .ok_or_else(|| Error::new(ErrorKind::NotFound, format!("layer_index {layer_index} out of range")))?;
    let slot = layout_slot as usize;
    let style = &layer.style;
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
    let url = eval_layout_value(cx, layer_index, layout_slot, for_current_feature, |prop, def| match (prop, def) {
        (DynamicPropertyValue::String(pv), DynamicDefault::String(d)) => Some((pv, (*d).to_owned())),
        _ => None,
    })?;
    if url.is_empty() {
        return HostReply::wire(&Option::<u32>::None);
    }
    // SAFETY: `build_tile_geometry` is synchronous on one tile worker thread.
    let resources = unsafe { &mut *cx.draw_resources.get() };
    let index = u32::try_from(resources.add_draw_resource(kind, &url, from_tile_data))
        .map_err(|_| Error::invalid_argument("too many draw resources"))?;
    HostReply::wire(&Some(index))
}

pub(crate) fn tile_build_cx_eval_layout_resource(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let cx = borrow_build_cx(handle)?;
    let TileBuildResourceReq { layer_index, layout_slot, for_current_feature } = decode_wire(req).map_err(abi_error)?;
    let layer_index = layer_index as usize;
    let layer = cx
        .layers
        .get(layer_index)
        .ok_or_else(|| Error::new(ErrorKind::NotFound, format!("layer_index {layer_index} out of range")))?;
    let slot = layout_slot as usize;
    let style = &layer.style;
    let (Some(prop), Some(desc)) = (style.layout.get(slot), style.dynamic_type().layout_property(slot)) else {
        return Err(Error::invalid_argument(format!("layout slot {layout_slot} is not a resource property")));
    };
    let Some(spec) = desc.resource else {
        return Err(Error::invalid_argument(format!("layout slot {layout_slot} is not a layout resource property")));
    };
    if !spec.usage.lays_out() {
        return Err(Error::invalid_argument(format!("layout slot {layout_slot} is not a layout resource property")));
    }
    if !for_current_feature
        && matches!(prop, DynamicPropertyValue::String(PropertyValue::Expression(expr)) if !expr.is_feature_constant())
    {
        return Err(Error::invalid_state("feature-dependent layout resource requires for_current_feature = true"));
    }
    let from_tile_data = prop.url_from_tile_data();
    let url = eval_layout_value(cx, layer_index, layout_slot, for_current_feature, |prop, def| match (prop, def) {
        (DynamicPropertyValue::String(pv), DynamicDefault::String(d)) => Some((pv, (*d).to_owned())),
        _ => None,
    })?;
    if url.is_empty() {
        return HostReply::wire(&Option::<u64>::None);
    }
    // SAFETY: `cx.raw_cx` lives for the enclosing synchronous callback.
    let Some(resource) = (unsafe { (*cx.raw_cx).layer_resource(spec.kind, &url, from_tile_data) }) else {
        return HostReply::wire(&Option::<u64>::None);
    };
    HostReply::wire_with_payload(&Some(resource.id), resource.bytes.clone())
}

pub(crate) fn tile_build_cx_load_feature(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let cx = borrow_build_cx(handle)?;
    let U32Req { value: selected_index } = decode_wire(req).map_err(abi_error)?;
    let &feature_index = cx
        .selected_features
        .get(selected_index as usize)
        .ok_or_else(|| Error::new(ErrorKind::NotFound, "selected_index out of range"))?;
    let feature = cx
        .source_layer
        .feature(feature_index)
        .map_err(|e| Error::failed(format!("failed to decode feature {feature_index}: {e}")))?;
    let feature_type = match feature.feature_type() {
        FeatureType::Unknown => WireFeatureType::Unknown,
        FeatureType::Point => WireFeatureType::Point,
        FeatureType::LineString => WireFeatureType::LineString,
        FeatureType::Polygon => WireFeatureType::Polygon,
    };
    let id = wire_feature_id(feature.id());
    let geometry = feature
        .geometry()
        .map_err(|e| Error::failed(format!("failed to decode feature {feature_index} geometry: {e}")))?
        .into_owned();
    let ring_count = geometry.len() as u32;
    // SAFETY: `build_tile_geometry` is synchronous on one tile worker thread.
    unsafe { *cx.current.get() = Some(LoadedFeature { feature_index, feature, geometry }) };
    HostReply::wire(&WireLoadedFeatureInfo { feature_index: feature_index as u32, feature_type, ring_count, id })
}

pub(crate) fn tile_build_cx_feature_ring(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let cx = borrow_build_cx(handle)?;
    let U32Req { value: ring_index } = decode_wire(req).map_err(abi_error)?;
    // SAFETY: no mutable borrow of `cx.current` is active during this call.
    let loaded = unsafe { &*cx.current.get() }
        .as_ref()
        .ok_or_else(|| Error::invalid_state("no feature loaded; call TileBuildCxLoadFeature first"))?;
    let Some(ring) = loaded.geometry.get(ring_index as usize) else {
        return HostReply::wire(&BoolReply { value: false });
    };
    let mut payload = ScratchBuf::take();
    let buf = payload.vec_mut();
    buf.reserve(ring.len() * 4);
    for p in ring {
        buf.extend_from_slice(&p.x.to_le_bytes());
        buf.extend_from_slice(&p.y.to_le_bytes());
    }
    HostReply::wire_with_payload_scratch(&BoolReply { value: true }, payload)
}

pub(crate) fn tile_build_cx_populate_binders(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let cx = borrow_build_cx(handle)?;
    let U32Req { value: vertex_count } = decode_wire(req).map_err(abi_error)?;
    // SAFETY: no mutable borrow of `cx.current` is active; `cx.raw_cx` is disjoint.
    let loaded = unsafe { &*cx.current.get() }
        .as_ref()
        .ok_or_else(|| Error::invalid_state("no feature loaded; call TileBuildCxLoadFeature first"))?;
    // SAFETY: `cx.raw_cx` lives for the enclosing synchronous `build_tile_geometry` call.
    unsafe { (*cx.raw_cx).populate_binders(loaded.feature_index, &loaded.feature, vertex_count as usize) };
    Ok(HostReply::empty())
}

pub(crate) fn tile_build_cx_index_current_feature(handle: u64) -> Result<HostReply, Error> {
    let cx = borrow_build_cx(handle)?;
    // SAFETY: no mutable borrow of `cx.current` is active; `cx.raw_cx` is disjoint.
    let loaded = unsafe { &*cx.current.get() }
        .as_ref()
        .ok_or_else(|| Error::invalid_state("no feature loaded; call TileBuildCxLoadFeature first"))?;
    // SAFETY: `cx.raw_cx` lives for the enclosing synchronous `build_tile_geometry` call.
    unsafe { (*cx.raw_cx).index_feature(loaded.feature_index, &loaded.geometry) };
    Ok(HostReply::empty())
}

pub(crate) fn tile_build_cx_depend_on_image(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let cx = borrow_build_cx(handle)?;
    let NameReq { name } = decode_wire(req).map_err(abi_error)?;
    // SAFETY: `cx.raw_cx` lives for the enclosing synchronous `build_tile_geometry` call.
    unsafe { (*cx.raw_cx).depend_on_image(&name) };
    Ok(HostReply::empty())
}

pub(crate) fn tile_geom_builder_add_vertices(handle: u64, req: &[u8], payload: &[u8]) -> Result<HostReply, Error> {
    let bucket = borrow_bucket_builder(handle)?;
    let AddVerticesReq { vertex_count, stride } = decode_wire(req).map_err(abi_error)?;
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
    let idx = bucket.add_vertices(payload.to_vec(), vertex_count as usize, stride);
    HostReply::wire(&U32Reply { value: idx as u32 })
}

pub(crate) fn tile_geom_builder_add_indexes(handle: u64, payload: &[u8]) -> Result<HostReply, Error> {
    let bucket = borrow_bucket_builder(handle)?;
    let indexes = pod::decode_u16_slice(payload).map_err(abi_error)?;
    let idx = bucket.add_indexes(indexes);
    HostReply::wire(&U32Reply { value: idx as u32 })
}

pub(crate) fn tile_geom_builder_add_draw_range(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let bucket = borrow_bucket_builder(handle)?;
    let range: WireDrawRange = decode_wire(req).map_err(abi_error)?;
    bucket.ranges.push(DrawRange {
        first_index: range.first_index,
        index_count: range.index_count,
        base_vertex: range.base_vertex,
        first_instance: range.first_instance,
        instance_count: range.instance_count,
    });
    Ok(HostReply::empty())
}

pub(crate) fn tile_geom_builder_set_metadata(handle: u64, payload: &[u8]) -> Result<HostReply, Error> {
    let bucket = borrow_bucket_builder(handle)?;
    bucket.metadata = payload.to_vec();
    Ok(HostReply::empty())
}

pub(crate) fn tile_geom_builder_set_max_elevation(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let bucket = borrow_bucket_builder(handle)?;
    let max_elevation = pod::decode_f32(req).map_err(abi_error)?;
    bucket.max_elevation = max_elevation;
    Ok(HostReply::empty())
}

pub(crate) fn tile_geom_builder_add_collision_item(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let bucket = borrow_bucket_builder(handle)?;
    let raw: WireCollisionItem = decode_wire(req).map_err(abi_error)?;
    let idx = bucket.collision_items.len();
    bucket.collision_items.push(DynamicCollisionItem {
        anchor: raw.anchor,
        elevation: raw.elevation,
        base_box_px: raw.base_box_px,
        sort_key: raw.sort_key,
        cross_tile_key: raw.cross_tile_key,
        feature_index: raw.feature_index,
    });
    HostReply::wire(&U32Reply { value: idx as u32 })
}

// ---------------------------------------------------------------------------
// 0x0900: Decoded resources (ResourceBuilder, LoadedResource, WeakResource)
// ---------------------------------------------------------------------------

pub(crate) fn resource_builder_set_layout(handle: u64, payload: &[u8]) -> Result<HostReply, Error> {
    let builder = borrow_resource_builder(handle)?;
    builder.set_layout(payload);
    Ok(HostReply::empty())
}

pub(crate) fn resource_builder_add_buffer(handle: u64, payload: &[u8]) -> Result<HostReply, Error> {
    let builder = borrow_resource_builder(handle)?;
    let idx = builder.add_buffer(payload);
    HostReply::wire(&U32Reply { value: idx as u32 })
}

pub(crate) fn resource_builder_add_encoded_image(handle: u64, req: &[u8], payload: &[u8]) -> Result<HostReply, Error> {
    let builder = borrow_resource_builder(handle)?;
    let alpha: WireImageAlpha = decode_wire(req).map_err(abi_error)?;
    let premultiplied = matches!(alpha, WireImageAlpha::Premultiplied);
    let idx = builder.add_encoded_image(payload, premultiplied);
    HostReply::wire(&U32Reply { value: idx as u32 })
}

pub(crate) fn loaded_resource_buffer(owner: HandleOwner, handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let U32Req { value: index } = decode_wire(req).map_err(abi_error)?;
    let res = GLOBAL_HANDLES
        .lock()
        .loaded_resources
        .get(owner, handle)
        .cloned()
        .ok_or_else(|| Error::invalid_argument(format!("unknown loaded_resource handle {handle}")))?;
    let Some(buf) = res.inner.buffers.get(index as usize) else {
        return HostReply::wire(&BoolReply { value: false });
    };
    HostReply::wire_with_payload(&BoolReply { value: true }, buf.bytes.clone())
}

pub(crate) fn loaded_resource_image(owner: HandleOwner, handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let U32Req { value: index } = decode_wire(req).map_err(abi_error)?;
    let res = GLOBAL_HANDLES
        .lock()
        .loaded_resources
        .get(owner, handle)
        .cloned()
        .ok_or_else(|| Error::invalid_argument(format!("unknown loaded_resource handle {handle}")))?;
    let Some(img) = res.inner.images.get(index as usize) else {
        return HostReply::wire(&Option::<DecodedImageMeta>::None);
    };
    let meta = DecodedImageMeta {
        width: img.width,
        height: img.height,
        alpha: if img.premultiplied { WireImageAlpha::Premultiplied } else { WireImageAlpha::Straight },
    };
    HostReply::wire_with_payload(&Some(meta), img.pixels.clone())
}

pub(crate) fn loaded_resource_downgrade(owner: HandleOwner, handle: u64) -> Result<HostReply, Error> {
    let res = GLOBAL_HANDLES
        .lock()
        .loaded_resources
        .get(owner, handle)
        .cloned()
        .ok_or_else(|| Error::invalid_argument(format!("unknown loaded_resource handle {handle}")))?;
    let weak_handle = next_handle();
    GLOBAL_HANDLES.lock().weak_resources.insert(owner, weak_handle, Arc::downgrade(&res.inner));
    Ok(HostReply::reply(pod::encode_u64(weak_handle).to_vec()))
}

pub(crate) fn loaded_resource_release(owner: HandleOwner, handle: u64) -> HostReply {
    if handle != 0 {
        let removed = GLOBAL_HANDLES.lock().loaded_resources.remove(owner, handle);
        drop(removed);
    }
    HostReply::empty()
}

pub(crate) fn weak_resource_is_alive(owner: HandleOwner, handle: u64) -> Result<HostReply, Error> {
    let alive = GLOBAL_HANDLES.lock().weak_resources.get(owner, handle).is_some_and(|weak| weak.strong_count() > 0);
    HostReply::wire(&BoolReply { value: alive })
}

pub(crate) fn weak_resource_release(owner: HandleOwner, handle: u64) -> HostReply {
    if handle != 0 {
        let removed = GLOBAL_HANDLES.lock().weak_resources.remove(owner, handle);
        drop(removed);
    }
    HostReply::empty()
}
