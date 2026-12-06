//! Borrowed context, tile, resource allocator, and draw-submission backends
//! over the memory-isolated Plugin ABI.

use core::any::Any;
use core::cell::{OnceCell, UnsafeCell};
use std::borrow::Cow;
#[expect(clippy::disallowed_types, reason = "mln-rs-plugin-c intentionally avoids mln-rs-style dependency")]
use std::collections::HashMap;
use std::sync::Arc;

use mln_plugin::backend::{
    DrawGroupBackend, DrawsBackend, EvaluateCxBackend, EvaluatedLayerBackend, FrameBackend, PaintResourcesBackend,
    PrepareCxMutBackend, PrepareCxReadBackend, ResourcesBackend, TileBackend, TileBuildCxBackend, TileGeometryBackend,
    TileGeometryBuilderBackend, UpdateCxMutBackend, UpdateCxReadBackend, ViewBackend,
};
use mln_plugin::{
    Alignment, CollisionItem, CollisionShape, Color, CompiledExpr, Composite, DrawGroup, DrawOptions, DrawRange, Error,
    EvaluatedLayer, Frame, FrameInfo, GroundHeights, IndexBuffer, LatLng, LayoutResource, LendAt, LightInfo,
    LoadedFeatureInfo, LoadedResource, MapMode, Mesh, MeshDesc, PaintAttributes, PlacementItemState, PointI16, Program,
    ProgramDesc, ProjectedPoint, ProjectionUbo, RasterTileInfo, RenderPasses, ResourceId, Resources, Result,
    SamplerState, SharedTargetInfo, StyleImageInfo, Target, Texture, TextureChannelType, TextureFormat, Tile,
    TileChanges, TileGeometry, TileId, TileTransform, Vec2, VertexBinding, VertexBuffer, View, ViewInfo,
};
use mln_plugin_abi::wire::{
    AddVerticesReq, BinderStatsReq, BoolReply, CameraRelativeProjectionReq, CompiledExprValue, CreateTargetReq,
    CreateTextureReq, CreateVerticesReq, DrawsSetCompositeReq, EvalCompiledExprReq, EvaluatedPaintQuery,
    EvaluatedPaintReq, FrameMetaReply, GroundHeightF32Req, GroundHeightsApplyReq, HandleReq, LayoutValueKind,
    LoadedResourceMeta, MeshBindVerticesReq, MeshInfoReply, MeshSetPaintReq, MeshSetSamplerReq, MeshSetTextureReq,
    NameReq, OptionalMemberValueReply, PrepareCxInfoReply, ProjectTilePointReq, PropertyValueReply, RasterTileMeta,
    StringReply, StyleImageReq, TargetSetSizeReq, TextureInfoReply, TileBuildCxInfoReply, TileBuildEvalLayoutReq,
    TileBuildResourceReq, TileDrawAt, TileGeometryInfoReply, TileInfoReply, TilePaintAttributesReq, TilePointF64Req,
    TileProjectionReq, TileUnitTranslationReq, U32Reply, U32Req, UpdateCxInfoReply, WireCollisionShape, WireFrameInfo,
    WireLoadedFeatureInfo, WireMeshDesc, WirePlacementItemState, WireProjectedPoint, WireProjectionUbo,
    WireSharedTargetInfo, WireStyleImageInfo, WireTileId, WireVec2, WireVertexAttribute, WireVertexBinding,
    WireViewInfo, WriteTextureReq, encode_binder_interp_req_into, encode_draws_push_req_into,
    encode_draws_set_block_req_into,
};
use mln_plugin_abi::{HostOp, pod};

use crate::convert::{
    abi_err, alignment_to_wire, attribute_format_to_wire, collision_item_to_wire, collision_shape_from_wire,
    color_from_wire, color_mode_to_wire, color_to_wire, composite_to_wire, cull_face_mode_to_wire, draw_mode_to_wire,
    draw_options_to_wire, draw_range_from_wire, draw_range_to_wire, feature_id_from_wire, feature_type_from_wire,
    frame_info_from_wire, lat_lng_from_wire, lat_lng_to_wire, lend_at_to_pod, light_info_from_wire, map_mode_from_wire,
    placement_item_state_from_wire, projected_point_from_wire, projection_ubo_from_wire, projection_ubo_to_wire,
    projection_variant_to_wire, sampler_state_to_wire, shared_target_info_from_wire, style_image_info_from_wire,
    texture_channel_type_to_wire, texture_format_to_wire, tile_id_from_wire, tile_id_to_wire, tile_transform_to_wire,
    vec2_from_wire, vec2_to_wire, view_info_from_wire,
};
use crate::extension::{MemberBorrowCache, downcast_compiled_expr, lookup_member_value};
use crate::layer::handles::{
    AbiIndexBuffer, AbiLoadedResource, AbiMesh, AbiPaintAttributes, AbiTarget, AbiTexture, AbiVertexBuffer,
    create_ground_heights, downcast_ground_heights_mut, downcast_index_buffer, downcast_mesh,
    downcast_paint_attributes, downcast_program, downcast_target, downcast_texture, downcast_vertex_buffer,
};
use crate::program::create_program;
use crate::transport::{HostClient, ScratchBuf};

// ---------------------------------------------------------------------------
// Append-only single-threaded borrow caches (shared-provenance `Arc` backing)
// ---------------------------------------------------------------------------

struct StrBorrowCache {
    entries: UnsafeCell<Vec<(u32, Arc<str>)>>,
}

impl StrBorrowCache {
    const fn new() -> Self {
        Self { entries: UnsafeCell::new(Vec::new()) }
    }

    fn get_or_try_insert(&self, slot: u32, fetch: impl FnOnce() -> Result<String>) -> Result<&str> {
        // SAFETY: `StrBorrowCache` is `!Sync`; no `&mut Vec` is held across `fetch`
        // or returned to callers, and entries are only appended until `Drop`.
        let existing: Option<*const str> = unsafe {
            (*self.entries.get()).iter().find(|(s, _)| *s == slot).map(|(_, v)| core::ptr::from_ref::<str>(&**v))
        };
        if let Some(ptr) = existing {
            // SAFETY: Allocation lives inside an `Arc<str>` kept in `self.entries` until `Drop`.
            return Ok(unsafe { &*ptr });
        }
        let fetched: Arc<str> = Arc::from(fetch()?);
        let ptr: *const str = &raw const *fetched;
        // SAFETY: Same invariant as above; moving `Arc<str>` on `Vec` growth preserves shared provenance.
        unsafe {
            (*self.entries.get()).push((slot, fetched));
            Ok(&*ptr)
        }
    }
}

struct BytesBorrowCache {
    entries: UnsafeCell<Vec<Arc<[u8]>>>,
}

impl BytesBorrowCache {
    const fn new() -> Self {
        Self { entries: UnsafeCell::new(Vec::new()) }
    }

    fn pin_and_borrow(&self, bytes: Vec<u8>) -> &[u8] {
        let arc: Arc<[u8]> = Arc::from(bytes);
        let ptr: *const [u8] = &raw const *arc;
        // SAFETY: `BytesBorrowCache` is `!Sync`; entries are only ever pushed until `Drop`,
        // and moving `Arc<[u8]>` on `Vec` growth preserves shared provenance.
        unsafe {
            (*self.entries.get()).push(arc);
            &*ptr
        }
    }
}

// ---------------------------------------------------------------------------
// EvaluatedLayer & EvaluateCx
// ---------------------------------------------------------------------------

pub(crate) struct AbiEvaluatedLayer {
    host: HostClient,
    handle: u64,
    id: OnceCell<String>,
    paint_strings: StrBorrowCache,
    members: MemberBorrowCache,
}

impl AbiEvaluatedLayer {
    #[must_use]
    pub(crate) const fn new(host: HostClient, handle: u64) -> Self {
        Self {
            host,
            handle,
            id: OnceCell::new(),
            paint_strings: StrBorrowCache::new(),
            members: MemberBorrowCache::new(),
        }
    }

    #[must_use]
    pub(crate) const fn handle(&self) -> u64 {
        self.handle
    }

    fn query_paint(&self, slot: u32, query: EvaluatedPaintQuery) -> Result<PropertyValueReply> {
        let req = EvaluatedPaintReq { slot, query };
        let (reply, _): (PropertyValueReply, _) =
            self.host.call_wire(HostOp::EvaluatedLayerPaint, self.handle, &req, &[])?;
        Ok(reply)
    }
}

impl EvaluatedLayerBackend for AbiEvaluatedLayer {
    fn id(&self) -> &str {
        self.id.get_or_init(|| {
            self.host
                .call_wire_no_req::<StringReply>(HostOp::EvaluatedLayerId, self.handle)
                .map(|(reply, _)| reply.value)
                .unwrap_or_default()
        })
    }

    fn paint_is_constant(&self, slot: u32) -> bool {
        matches!(self.query_paint(slot, EvaluatedPaintQuery::IsConstant), Ok(PropertyValueReply::Bool(true)))
    }

    fn paint_f32(&self, slot: u32) -> Result<f32> {
        match self.query_paint(slot, EvaluatedPaintQuery::F32)? {
            PropertyValueReply::F32(v) => Ok(v),
            _ => Err(Error::native("unexpected reply type for paint_f32")),
        }
    }

    fn paint_f32_constant_or(&self, slot: u32, fallback: f32) -> Result<f32> {
        match self.query_paint(slot, EvaluatedPaintQuery::F32ConstantOr(fallback))? {
            PropertyValueReply::F32(v) => Ok(v),
            _ => Err(Error::native("unexpected reply type for paint_f32_constant_or")),
        }
    }

    fn paint_bool(&self, slot: u32) -> Result<bool> {
        match self.query_paint(slot, EvaluatedPaintQuery::Bool)? {
            PropertyValueReply::Bool(v) => Ok(v),
            _ => Err(Error::native("unexpected reply type for paint_bool")),
        }
    }

    fn paint_color(&self, slot: u32) -> Result<Color> {
        match self.query_paint(slot, EvaluatedPaintQuery::Color)? {
            PropertyValueReply::Color(c) => Ok(color_from_wire(c)),
            _ => Err(Error::native("unexpected reply type for paint_color")),
        }
    }

    fn paint_color_constant_or(&self, slot: u32, fallback: Color) -> Result<Color> {
        match self.query_paint(slot, EvaluatedPaintQuery::ColorConstantOr(color_to_wire(fallback)))? {
            PropertyValueReply::Color(c) => Ok(color_from_wire(c)),
            _ => Err(Error::native("unexpected reply type for paint_color_constant_or")),
        }
    }

    fn paint_vec2(&self, slot: u32) -> Result<Vec2> {
        match self.query_paint(slot, EvaluatedPaintQuery::Vec2)? {
            PropertyValueReply::Vec2(v) => Ok(vec2_from_wire(v)),
            _ => Err(Error::native("unexpected reply type for paint_vec2")),
        }
    }

    fn paint_lat_lng(&self, slot: u32) -> Result<LatLng> {
        match self.query_paint(slot, EvaluatedPaintQuery::LatLng)? {
            PropertyValueReply::LatLng(ll) => Ok(lat_lng_from_wire(ll)),
            _ => Err(Error::native("unexpected reply type for paint_lat_lng")),
        }
    }

    fn paint_rotation_degrees(&self, slot: u32) -> Result<f32> {
        match self.query_paint(slot, EvaluatedPaintQuery::RotationDegrees)? {
            PropertyValueReply::F32(v) => Ok(v),
            _ => Err(Error::native("unexpected reply type for paint_rotation_degrees")),
        }
    }

    fn paint_str(&self, slot: u32) -> Result<&str> {
        self.paint_strings.get_or_try_insert(slot, || match self.query_paint(slot, EvaluatedPaintQuery::String)? {
            PropertyValueReply::String(s) => Ok(s),
            _ => Err(Error::native("unexpected reply type for paint_str")),
        })
    }

    fn paint_enum(&self, slot: u32) -> Result<u32> {
        match self.query_paint(slot, EvaluatedPaintQuery::Enum)? {
            PropertyValueReply::Enum(v) => Ok(v),
            _ => Err(Error::native("unexpected reply type for paint_enum")),
        }
    }

    fn member_any(&self, name: &str) -> Option<&(dyn Any + Send + Sync)> {
        let req = NameReq { name: name.to_owned() };
        let (reply, _): (OptionalMemberValueReply, _) =
            self.host.call_wire(HostOp::EvaluatedLayerMember, self.handle, &req, &[]).ok()?;
        let val = lookup_member_value(reply.value?)?;
        Some(self.members.pin_and_borrow(val))
    }

    fn as_any(&self) -> Option<&dyn Any> {
        Some(self)
    }
}

pub(crate) struct AbiEvaluateCx {
    host: HostClient,
    handle: u64,
    evaluated: AbiEvaluatedLayer,
    time_point_ns: Option<i64>,
}

impl AbiEvaluateCx {
    #[must_use]
    pub(crate) const fn new(host: HostClient, handle: u64, evaluated_handle: u64, time_point_ns: Option<i64>) -> Self {
        Self { host, handle, evaluated: AbiEvaluatedLayer::new(host, evaluated_handle), time_point_ns }
    }
}

impl EvaluateCxBackend for AbiEvaluateCx {
    fn evaluated(&self) -> EvaluatedLayer<'_> {
        EvaluatedLayer::from_backend(&self.evaluated)
    }

    fn time_point_ns(&self) -> Option<i64> {
        self.time_point_ns
    }

    fn eval_expr_f32(&self, expr: &CompiledExpr<f32>, fallback: f32) -> f32 {
        let expr_handle = downcast_compiled_expr(expr);
        if expr_handle == 0 {
            return fallback;
        }
        let req = EvalCompiledExprReq { expr_handle, fallback: CompiledExprValue::F32(fallback) };
        match self.host.call_wire::<_, CompiledExprValue>(HostOp::EvaluateCxEvalExpr, self.handle, &req, &[]) {
            Ok((CompiledExprValue::F32(v), _)) => v,
            _ => fallback,
        }
    }

    fn eval_expr_color(&self, expr: &CompiledExpr<Color>, fallback: Color) -> Color {
        let expr_handle = downcast_compiled_expr(expr);
        if expr_handle == 0 {
            return fallback;
        }
        let req = EvalCompiledExprReq { expr_handle, fallback: CompiledExprValue::Color(color_to_wire(fallback)) };
        match self.host.call_wire::<_, CompiledExprValue>(HostOp::EvaluateCxEvalExpr, self.handle, &req, &[]) {
            Ok((CompiledExprValue::Color(c), _)) => color_from_wire(c),
            _ => fallback,
        }
    }

    fn eval_expr_vec2(&self, expr: &CompiledExpr<Vec2>, fallback: Vec2) -> Vec2 {
        let expr_handle = downcast_compiled_expr(expr);
        if expr_handle == 0 {
            return fallback;
        }
        let req = EvalCompiledExprReq { expr_handle, fallback: CompiledExprValue::Vec2(vec2_to_wire(fallback)) };
        match self.host.call_wire::<_, CompiledExprValue>(HostOp::EvaluateCxEvalExpr, self.handle, &req, &[]) {
            Ok((CompiledExprValue::Vec2(v), _)) => vec2_from_wire(v),
            _ => fallback,
        }
    }
}

// ---------------------------------------------------------------------------
// View & Frame
// ---------------------------------------------------------------------------

pub(crate) struct AbiView {
    host: HostClient,
    handle: u64,
    info: OnceCell<ViewInfo>,
}

impl AbiView {
    #[must_use]
    pub(crate) const fn new(host: HostClient, handle: u64) -> Self {
        Self { host, handle, info: OnceCell::new() }
    }
}

impl ViewBackend for AbiView {
    fn info(&self) -> ViewInfo {
        *self.info.get_or_init(|| {
            self.host.call_wire_no_req::<WireViewInfo>(HostOp::ViewInfo, self.handle).map_or(
                ViewInfo {
                    width: 0,
                    height: 0,
                    zoom: 0.0,
                    integer_zoom: 0,
                    angle_rad: 0.0,
                    pitch_rad: 0.0,
                    camera_to_center_distance: 0.0,
                    is_globe: false,
                    world_wraps: false,
                    center: LatLng::default(),
                    roll_rad: 0.0,
                    fov_rad: 0.0,
                },
                |(v, _)| view_info_from_wire(v),
            )
        })
    }

    fn eye_world(&self) -> [f64; 3] {
        self.host.call_wire_no_req::<[f64; 3]>(HostOp::ViewEyeWorld, self.handle).map_or([0.0; 3], |(v, _)| v)
    }

    fn world_from_lat_lng(&self, lat_lng: LatLng) -> Result<(f64, f64)> {
        let req = lat_lng_to_wire(lat_lng);
        let (pt, _): ((f64, f64), _) = self.host.call_wire(HostOp::ViewWorldFromLatLng, self.handle, &req, &[])?;
        Ok(pt)
    }

    fn lat_lng_near_center(&self, lat_lng: LatLng) -> Result<LatLng> {
        let req = lat_lng_to_wire(lat_lng);
        let (ll, _): (mln_plugin_abi::wire::WireLatLng, _) =
            self.host.call_wire(HostOp::ViewLatLngNearCenter, self.handle, &req, &[])?;
        Ok(lat_lng_from_wire(ll))
    }

    fn ground_meters_per_world_unit_at(&self, lat_lng: LatLng) -> f64 {
        let req = lat_lng_to_wire(lat_lng);
        self.host
            .call_wire::<_, f64>(HostOp::ViewGroundMetersPerWorldUnit, self.handle, &req, &[])
            .map_or(0.0, |(v, _)| v)
    }

    fn world_copies(&self) -> Result<Vec<i16>> {
        let (copies, _): (Vec<i16>, _) = self.host.call_wire_no_req(HostOp::ViewWorldCopies, self.handle)?;
        Ok(copies)
    }

    fn project_tile_point(&self, tile_id: TileId, x: f64, y: f64, elevation_m: f64) -> Result<ProjectedPoint> {
        let req = ProjectTilePointReq { tile_id: tile_id_to_wire(tile_id), x, y, elevation_m };
        let (pt, _): (WireProjectedPoint, _) =
            self.host.call_wire(HostOp::ViewProjectTilePoint, self.handle, &req, &[])?;
        Ok(projected_point_from_wire(pt))
    }

    fn map_aligned_scale_at(&self, tile_id: TileId, x: f64, y: f64) -> f64 {
        let req = TilePointF64Req { tile_id: tile_id_to_wire(tile_id), x, y };
        self.host.call_wire::<_, f64>(HostOp::ViewMapAlignedScaleAt, self.handle, &req, &[]).map_or(1.0, |(v, _)| v)
    }

    fn globe_extrude_scale(&self, tile_id: TileId) -> f32 {
        let req = tile_id_to_wire(tile_id);
        self.host.call_wire::<_, f32>(HostOp::ViewGlobeExtrudeScale, self.handle, &req, &[]).map_or(1.0, |(v, _)| v)
    }

    fn tile_unit_translation(&self, tile_id: TileId, translate: Vec2, anchor: Alignment) -> Result<Vec2> {
        let req = TileUnitTranslationReq {
            tile_id: tile_id_to_wire(tile_id),
            translate: vec2_to_wire(translate),
            anchor: alignment_to_wire(anchor),
        };
        let (out, _): (WireVec2, _) = self.host.call_wire(HostOp::ViewTileUnitTranslation, self.handle, &req, &[])?;
        Ok(vec2_from_wire(out))
    }
}

pub(crate) struct AbiFrame {
    host: HostClient,
    handle: u64,
    info: FrameInfo,
    view: AbiView,
    light: LightInfo,
    collision_shapes: OnceCell<Vec<CollisionShape>>,
}

impl AbiFrame {
    pub(crate) fn new(host: HostClient, handle: u64) -> Self {
        let meta = host.call_wire_no_req::<FrameMetaReply>(HostOp::FrameInfo, handle).map_or(
            FrameMetaReply {
                info: WireFrameInfo {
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
                    time_point_ns: None,
                    placement_fade: 1.0,
                },
                view_handle: 0,
                light: mln_plugin_abi::wire::WireLightInfo {
                    anchor: mln_plugin_abi::wire::WireLightAnchor::Viewport,
                    position: [0.0, 0.0, 1.0],
                    color: mln_plugin_abi::wire::WireColor { r: 1.0, g: 1.0, b: 1.0, a: 1.0 },
                    intensity: 0.5,
                },
            },
            |(m, _)| m,
        );
        Self {
            host,
            handle,
            info: frame_info_from_wire(meta.info),
            view: AbiView::new(host, meta.view_handle),
            light: light_info_from_wire(meta.light),
            collision_shapes: OnceCell::new(),
        }
    }

    #[must_use]
    pub(crate) const fn handle(&self) -> u64 {
        self.handle
    }

    fn shapes(&self) -> &[CollisionShape] {
        self.collision_shapes.get_or_init(|| {
            self.host
                .call_wire_no_req::<Vec<WireCollisionShape>>(HostOp::FrameCollisionShapes, self.handle)
                .map(|(list, _)| list.into_iter().map(collision_shape_from_wire).collect())
                .unwrap_or_default()
        })
    }
}

impl FrameBackend for AbiFrame {
    fn info(&self) -> FrameInfo {
        self.info
    }

    fn view(&self) -> View<'_> {
        View::from_backend(&self.view)
    }

    fn light(&self) -> LightInfo {
        self.light
    }

    fn tile_projection(&self, tile_id: TileId, transform: TileTransform) -> Result<ProjectionUbo> {
        let req = TileProjectionReq { tile_id: tile_id_to_wire(tile_id), transform: tile_transform_to_wire(transform) };
        let (ubo, _): (WireProjectionUbo, _) =
            self.host.call_wire(HostOp::FrameTileProjection, self.handle, &req, &[])?;
        Ok(projection_ubo_from_wire(ubo))
    }

    fn camera_relative_projection(&self, origin_world: [f64; 3], volume_depth: bool) -> [f32; 16] {
        let req = CameraRelativeProjectionReq { origin_world, volume_depth };
        self.host
            .call_wire::<_, [f32; 16]>(HostOp::FrameCameraRelativeProjection, self.handle, &req, &[])
            .map_or([0.0; 16], |(m, _)| m)
    }

    fn ground_height(&self, tile_id: TileId, x: f32, y: f32) -> f32 {
        let req = GroundHeightF32Req { tile_id: tile_id_to_wire(tile_id), x, y };
        self.host.call_wire::<_, f32>(HostOp::FrameGroundHeight, self.handle, &req, &[]).map_or(0.0, |(v, _)| v)
    }

    fn ground_depth_texture(&self) -> Option<Texture> {
        let (info, _): (Option<TextureInfoReply>, _) =
            self.host.call_wire_no_req(HostOp::FrameGroundDepthTexture, self.handle).ok()?;
        info.map(|meta| AbiTexture::from_info(self.host, meta))
    }

    fn collision_shape_count(&self) -> usize {
        self.shapes().len()
    }

    fn collision_shape(&self, index: usize) -> Option<CollisionShape> {
        self.shapes().get(index).copied()
    }

    fn as_any(&self) -> Option<&dyn Any> {
        Some(self)
    }
}

// ---------------------------------------------------------------------------
// TileGeometry & Tile
// ---------------------------------------------------------------------------

struct CachedTileGeometryInfo {
    info: TileGeometryInfoReply,
    draw_ranges: Vec<DrawRange>,
    metadata: Vec<u8>,
}

pub(crate) struct AbiTileGeometry {
    host: HostClient,
    handle: u64,
    cached: OnceCell<CachedTileGeometryInfo>,
}

impl AbiTileGeometry {
    #[must_use]
    pub(crate) const fn new(host: HostClient, handle: u64) -> Self {
        Self { host, handle, cached: OnceCell::new() }
    }

    fn cached(&self) -> &CachedTileGeometryInfo {
        self.cached.get_or_init(|| {
            match self.host.call_wire_no_req::<TileGeometryInfoReply>(HostOp::TileGeometryInfo, self.handle) {
                Ok((info, metadata)) => {
                    let draw_ranges = info.draw_ranges.iter().copied().map(draw_range_from_wire).collect();
                    CachedTileGeometryInfo { info, draw_ranges, metadata }
                }
                Err(_) => CachedTileGeometryInfo {
                    info: TileGeometryInfoReply {
                        vertex_streams: Vec::new(),
                        index_counts: Vec::new(),
                        draw_ranges: Vec::new(),
                        max_elevation: 0.0,
                    },
                    draw_ranges: Vec::new(),
                    metadata: Vec::new(),
                },
            }
        })
    }
}

impl TileGeometryBackend for AbiTileGeometry {
    fn vertex_stream_count(&self) -> usize {
        self.cached().info.vertex_streams.len()
    }

    fn vertex_count(&self, stream_index: usize) -> usize {
        self.cached().info.vertex_streams.get(stream_index).map_or(0, |s| s.count as usize)
    }

    fn vertex_stride(&self, stream_index: usize) -> u32 {
        self.cached().info.vertex_streams.get(stream_index).map_or(0, |s| s.stride)
    }

    fn index_stream_count(&self) -> usize {
        self.cached().info.index_counts.len()
    }

    fn index_count(&self, stream_index: usize) -> usize {
        self.cached().info.index_counts.get(stream_index).map_or(0, |&c| c as usize)
    }

    fn draw_ranges(&self) -> Cow<'_, [DrawRange]> {
        Cow::Borrowed(&self.cached().draw_ranges)
    }

    fn metadata(&self) -> &[u8] {
        &self.cached().metadata
    }

    fn max_elevation(&self) -> f32 {
        self.cached().info.max_elevation
    }

    fn binder_interpolation_factor(&self, layer_id: &str, paint_slot: u32, zoom: f32) -> f32 {
        let mut req_buf = ScratchBuf::take();
        if encode_binder_interp_req_into(req_buf.vec_mut(), layer_id, paint_slot, zoom).is_err() {
            return 0.0;
        }
        self.host
            .call_with(HostOp::TileGeometryBinderInterpolationFactor, self.handle, &req_buf, &[], |reply, _| {
                mln_plugin_abi::decode_wire::<f32>(reply).map_err(abi_err)
            })
            .unwrap_or(0.0)
    }

    fn binder_statistics_max_f32(&self, layer_id: &str, paint_slot: u32) -> Option<f32> {
        let req = BinderStatsReq { layer_id: layer_id.to_owned(), paint_slot };
        let (v, _) = self
            .host
            .call_wire::<_, Option<f32>>(HostOp::TileGeometryBinderStatisticsMaxF32, self.handle, &req, &[])
            .ok()?;
        v
    }
}

pub(crate) struct AbiTile {
    host: HostClient,
    handle: u64,
    info: TileInfoReply,
    geometry: Option<AbiTileGeometry>,
    raster_info: OnceCell<Option<(RasterTileMeta, Vec<u8>)>>,
}

impl AbiTile {
    pub(crate) fn new(host: HostClient, handle: u64) -> Self {
        let info = host.call_wire_no_req::<TileInfoReply>(HostOp::TileInfo, handle).map_or(
            TileInfoReply {
                id: WireTileId::default(),
                draw_id: WireTileId::default(),
                render_passes: 0,
                data_passes: 0,
                geometry_handle: 0,
                placement_version: 0,
            },
            |(info, _)| info,
        );
        let geometry = (info.geometry_handle != 0).then(|| AbiTileGeometry::new(host, info.geometry_handle));
        Self { host, handle, info, geometry, raster_info: OnceCell::new() }
    }
}

impl TileBackend for AbiTile {
    fn id(&self) -> TileId {
        tile_id_from_wire(self.info.id)
    }

    fn draw_id(&self) -> TileId {
        tile_id_from_wire(self.info.draw_id)
    }

    fn render_passes(&self) -> RenderPasses {
        RenderPasses::from_bits(self.info.render_passes)
    }

    fn has_data_for_pass(&self, pass: RenderPasses) -> bool {
        (self.info.data_passes & pass.bits()) == pass.bits()
    }

    fn geometry(&self) -> Option<TileGeometry<'_>> {
        self.geometry.as_ref().map(|g| TileGeometry::from_backend(g))
    }

    fn geometry_vertices(&self, stream_index: usize) -> Option<VertexBuffer> {
        let idx = u32::try_from(stream_index).ok()?;
        let (handle_opt, _): (Option<u64>, _) =
            self.host.call_wire(HostOp::TileGeometryVertices, self.handle, &U32Req { value: idx }, &[]).ok()?;
        let handle = handle_opt.filter(|&h| h != 0)?;
        Some(VertexBuffer::from_handle(Box::new(AbiVertexBuffer { host: self.host, handle })))
    }

    fn geometry_indexes(&self, stream_index: usize) -> Option<IndexBuffer> {
        let idx = u32::try_from(stream_index).ok()?;
        let (handle_opt, _): (Option<u64>, _) =
            self.host.call_wire(HostOp::TileGeometryIndexes, self.handle, &U32Req { value: idx }, &[]).ok()?;
        let handle = handle_opt.filter(|&h| h != 0)?;
        Some(IndexBuffer::from_handle(Box::new(AbiIndexBuffer { host: self.host, handle })))
    }

    fn paint_attributes(&self, res: &mut Resources<'_>, evaluated: EvaluatedLayer<'_>) -> Option<PaintAttributes> {
        let resources_handle = downcast_resources(res).ok()?;
        let evaluated_handle = downcast_evaluated(evaluated).ok()?;
        let req = TilePaintAttributesReq { resources_handle, evaluated_handle };
        let (handle_opt, _): (Option<u64>, _) =
            self.host.call_wire(HostOp::TilePaintAttributes, self.handle, &req, &[]).ok()?;
        let handle = handle_opt.filter(|&h| h != 0)?;
        Some(PaintAttributes::from_handle(Box::new(AbiPaintAttributes { host: self.host, handle })))
    }

    fn raster_info(&self) -> Option<RasterTileInfo<'_>> {
        let cached = self.raster_info.get_or_init(|| {
            let (meta_opt, payload): (Option<RasterTileMeta>, _) =
                self.host.call_wire_no_req(HostOp::TileRasterInfo, self.handle).ok()?;
            meta_opt.map(|meta| (meta, payload))
        });
        let (meta, pixels) = cached.as_ref()?;
        Some(RasterTileInfo { image_id: meta.image_id, width: meta.width, height: meta.height, pixels })
    }

    fn resource(&self, index: usize) -> Option<LoadedResource> {
        let idx = u32::try_from(index).ok()?;
        let (meta_opt, _): (Option<LoadedResourceMeta>, _) =
            self.host.call_wire(HostOp::TileResource, self.handle, &U32Req { value: idx }, &[]).ok()?;
        meta_opt.map(|meta| AbiLoadedResource::from_meta(self.host, meta))
    }

    fn placement_version(&self) -> u64 {
        self.info.placement_version
    }

    fn placement_states(&self) -> Cow<'_, [PlacementItemState]> {
        let states = self
            .host
            .call_wire_no_req::<Vec<WirePlacementItemState>>(HostOp::TilePlacementStates, self.handle)
            .map(|(list, _)| list.into_iter().map(placement_item_state_from_wire).collect())
            .unwrap_or_default();
        Cow::Owned(states)
    }
}

// ---------------------------------------------------------------------------
// UpdateCx, PaintResources & PrepareCx
// ---------------------------------------------------------------------------

struct UpdateCxCached {
    source_max_zoom: Option<u8>,
    tiles: Vec<AbiTile>,
}

pub(crate) struct AbiUpdateCxRead {
    host: HostClient,
    handle: u64,
    evaluated: AbiEvaluatedLayer,
    info: OnceCell<UpdateCxCached>,
}

impl AbiUpdateCxRead {
    pub(crate) const fn new(host: HostClient, update_cx_handle: u64, evaluated_handle: u64) -> Self {
        Self {
            host,
            handle: update_cx_handle,
            evaluated: AbiEvaluatedLayer::new(host, evaluated_handle),
            info: OnceCell::new(),
        }
    }

    fn info(&self) -> &UpdateCxCached {
        self.info.get_or_init(|| {
            let info = self
                .host
                .call_wire_no_req::<UpdateCxInfoReply>(HostOp::UpdateCxInfo, self.handle)
                .map_or(UpdateCxInfoReply { source_max_zoom: None, tile_handles: Vec::new() }, |(i, _)| i);
            let tiles = info.tile_handles.into_iter().map(|h| AbiTile::new(self.host, h)).collect();
            UpdateCxCached { source_max_zoom: info.source_max_zoom, tiles }
        })
    }
}

impl UpdateCxReadBackend for AbiUpdateCxRead {
    fn evaluated(&self) -> EvaluatedLayer<'_> {
        EvaluatedLayer::from_backend(&self.evaluated)
    }

    fn source_max_zoom(&self) -> Option<u8> {
        self.info().source_max_zoom
    }

    fn tile_count(&self) -> usize {
        self.info().tiles.len()
    }

    fn tile(&self, index: usize) -> Option<Tile<'_>> {
        self.info().tiles.get(index).map(|t| Tile::from_backend(t))
    }
}

pub(crate) struct AbiUpdateCxMut {
    pub(crate) host: HostClient,
    pub(crate) handle: u64,
}

impl UpdateCxMutBackend for AbiUpdateCxMut {
    fn pick_tiles(&mut self, tiles: &[TileId]) -> Result<()> {
        let wire: Vec<WireTileId> = tiles.iter().copied().map(tile_id_to_wire).collect();
        let _ = self.host.call_wire_no_reply(HostOp::UpdateCxPickTiles, self.handle, &wire, &[])?;
        Ok(())
    }
}

pub(crate) struct AbiPaintResources {
    pub(crate) host: HostClient,
    pub(crate) handle: u64,
}

impl PaintResourcesBackend for AbiPaintResources {
    fn paint_resource(&self, paint_slot: u32) -> Option<LoadedResource> {
        let (meta_opt, _): (Option<LoadedResourceMeta>, _) =
            self.host.call_wire(HostOp::PaintResource, self.handle, &U32Req { value: paint_slot }, &[]).ok()?;
        meta_opt.map(|meta| AbiLoadedResource::from_meta(self.host, meta))
    }
}

pub(crate) struct AbiPrepareCxRead {
    host: HostClient,
    handle: u64,
    tiles: Vec<AbiTile>,
    picked_tiles: Vec<TileId>,
    destination_size: (u32, u32),
    style_image_version: u64,
    image_pixels: BytesBorrowCache,
}

impl AbiPrepareCxRead {
    pub(crate) fn new(host: HostClient, handle: u64) -> (Self, u64) {
        let info = host.call_wire_no_req::<PrepareCxInfoReply>(HostOp::PrepareCxInfo, handle).map_or(
            PrepareCxInfoReply {
                resources_handle: 0,
                tile_handles: Vec::new(),
                picked_tiles: Vec::new(),
                destination_size: (0, 0),
                style_image_version: 0,
            },
            |(i, _)| i,
        );
        let resources_handle = info.resources_handle;
        let tiles = info.tile_handles.into_iter().map(|h| AbiTile::new(host, h)).collect();
        let picked_tiles = info.picked_tiles.into_iter().map(tile_id_from_wire).collect();
        (
            Self {
                host,
                handle,
                tiles,
                picked_tiles,
                destination_size: info.destination_size,
                style_image_version: info.style_image_version,
                image_pixels: BytesBorrowCache::new(),
            },
            resources_handle,
        )
    }
}

impl PaintResourcesBackend for AbiPrepareCxRead {
    fn paint_resource(&self, paint_slot: u32) -> Option<LoadedResource> {
        let (meta_opt, _): (Option<LoadedResourceMeta>, _) =
            self.host.call_wire(HostOp::PaintResource, self.handle, &U32Req { value: paint_slot }, &[]).ok()?;
        meta_opt.map(|meta| AbiLoadedResource::from_meta(self.host, meta))
    }
}

impl PrepareCxReadBackend for AbiPrepareCxRead {
    fn tile_count(&self) -> usize {
        self.tiles.len()
    }

    fn tile(&self, index: usize) -> Option<Tile<'_>> {
        self.tiles.get(index).map(|t| Tile::from_backend(t))
    }

    fn picked_tiles(&self) -> Vec<TileId> {
        self.picked_tiles.clone()
    }

    fn destination_size(&self) -> (u32, u32) {
        self.destination_size
    }

    fn style_image_version(&self) -> u64 {
        self.style_image_version
    }

    fn style_image_info(&self, name: &str) -> Option<StyleImageInfo> {
        let req = StyleImageReq { name: name.to_owned(), include_pixels: false };
        let (info_opt, _): (Option<WireStyleImageInfo>, _) =
            self.host.call_wire(HostOp::PrepareCxStyleImage, self.handle, &req, &[]).ok()?;
        info_opt.map(style_image_info_from_wire)
    }

    fn style_image_pixels(&self, name: &str) -> Option<&[u8]> {
        let req = StyleImageReq { name: name.to_owned(), include_pixels: true };
        let (info_opt, payload): (Option<WireStyleImageInfo>, _) =
            self.host.call_wire(HostOp::PrepareCxStyleImage, self.handle, &req, &[]).ok()?;
        let _ = info_opt?;
        Some(self.image_pixels.pin_and_borrow(payload))
    }
}

pub(crate) struct AbiPrepareCxMut<'a, T: 'static> {
    host: HostClient,
    handle: u64,
    resources: AbiResources,
    #[expect(clippy::disallowed_types, reason = "mln-rs-plugin-c intentionally avoids mln-rs-style dependency")]
    tile_resources: &'a mut HashMap<u64, T>,
}

impl<'a, T: 'static> AbiPrepareCxMut<'a, T> {
    #[expect(clippy::disallowed_types, reason = "mln-rs-plugin-c intentionally avoids mln-rs-style dependency")]
    pub(crate) const fn new(
        host: HostClient,
        handle: u64,
        resources_handle: u64,
        tile_resources: &'a mut HashMap<u64, T>,
    ) -> Self {
        Self { host, handle, resources: AbiResources { host, handle: resources_handle }, tile_resources }
    }

    fn lookup_tile_resources_handle(&self, tile_id: TileId) -> u64 {
        let req = tile_id_to_wire(tile_id);
        self.host.call_wire_u64(HostOp::PrepareCxTileResources, self.handle, &req, &[]).unwrap_or(0)
    }
}

impl<T: 'static> PrepareCxMutBackend for AbiPrepareCxMut<'_, T> {
    fn resources(&mut self) -> Resources<'_> {
        Resources::from_backend(&mut self.resources)
    }

    fn tile_resources_mut(&mut self, tile_id: TileId) -> Option<&mut dyn Any> {
        let res_handle = self.lookup_tile_resources_handle(tile_id);
        if res_handle == 0 {
            return None;
        }
        let slot: &mut dyn Any = self.tile_resources.get_mut(&res_handle)?;
        Some(slot)
    }

    fn tile_resources_and_allocator(&mut self, tile_id: TileId) -> (Option<&mut dyn Any>, Resources<'_>) {
        let res_handle = self.lookup_tile_resources_handle(tile_id);
        let slot: Option<&mut dyn Any> = if res_handle == 0 {
            None
        } else {
            self.tile_resources.get_mut(&res_handle).map(|v| {
                let any: &mut dyn Any = v;
                any
            })
        };
        (slot, Resources::from_backend(&mut self.resources))
    }

    fn take_tile_changes(&mut self, tile_id: TileId) -> TileChanges {
        let req = tile_id_to_wire(tile_id);
        let bits = self
            .host
            .call_wire::<_, U32Reply>(HostOp::PrepareCxTakeTileChanges, self.handle, &req, &[])
            .map_or(0, |(reply, _)| reply.value);
        TileChanges::from_bits(bits)
    }

    fn read_shared_target(&mut self, name: &str) -> Option<Texture> {
        let req = NameReq { name: name.to_owned() };
        let (info_opt, _): (Option<TextureInfoReply>, _) =
            self.host.call_wire(HostOp::PrepareCxReadSharedTarget, self.handle, &req, &[]).ok()?;
        info_opt.map(|meta| AbiTexture::from_info(self.host, meta))
    }

    fn shared_target_info(&self, name: &str) -> Option<SharedTargetInfo> {
        let req = NameReq { name: name.to_owned() };
        let (info_opt, _): (Option<WireSharedTargetInfo>, _) =
            self.host.call_wire(HostOp::PrepareCxSharedTargetInfo, self.handle, &req, &[]).ok()?;
        info_opt.map(shared_target_info_from_wire)
    }

    fn request_repaint(&mut self) {
        let req: Option<u64> = None;
        let _ = self.host.call_wire_no_reply(HostOp::PrepareCxRequestRepaint, self.handle, &req, &[]);
    }

    fn request_repaint_after_ns(&mut self, delay_ns: u64) {
        let req: Option<u64> = Some(delay_ns);
        let _ = self.host.call_wire_no_reply(HostOp::PrepareCxRequestRepaint, self.handle, &req, &[]);
    }
}

// ---------------------------------------------------------------------------
// TileBuildCx & TileGeometryBuilder
// ---------------------------------------------------------------------------

pub(crate) struct AbiTileBuildCx {
    host: HostClient,
    handle: u64,
    tile_id: TileId,
    zoom: f64,
    mode: MapMode,
    pixel_ratio: f32,
    first_load: bool,
    feature_count: usize,
    layers: Vec<AbiEvaluatedLayer>,
    last_layout_str: String,
    last_layout_resource: Vec<u8>,
}

impl AbiTileBuildCx {
    pub(crate) fn new(host: HostClient, handle: u64) -> Self {
        let info = host.call_wire_no_req::<TileBuildCxInfoReply>(HostOp::TileBuildCxInfo, handle).map_or(
            TileBuildCxInfoReply {
                tile_id: WireTileId::default(),
                zoom: 0.0,
                mode: mln_plugin_abi::wire::WireMapMode::Continuous,
                pixel_ratio: 1.0,
                first_load: false,
                feature_count: 0,
                layer_handles: Vec::new(),
            },
            |(i, _)| i,
        );
        let layers = info.layer_handles.into_iter().map(|h| AbiEvaluatedLayer::new(host, h)).collect();
        Self {
            host,
            handle,
            tile_id: tile_id_from_wire(info.tile_id),
            zoom: info.zoom,
            mode: map_mode_from_wire(info.mode),
            pixel_ratio: info.pixel_ratio,
            first_load: info.first_load,
            feature_count: info.feature_count as usize,
            layers,
            last_layout_str: String::new(),
            last_layout_resource: Vec::new(),
        }
    }

    fn eval_layout(
        &self,
        layer_index: usize,
        layout_slot: u32,
        for_current_feature: bool,
        kind: LayoutValueKind,
    ) -> Result<PropertyValueReply> {
        let layer_index =
            u32::try_from(layer_index).map_err(|_| Error::invalid_argument("layer_index exceeds u32::MAX"))?;
        let req = TileBuildEvalLayoutReq { layer_index, layout_slot, for_current_feature, kind };
        let (reply, _): (PropertyValueReply, _) =
            self.host.call_wire(HostOp::TileBuildCxEvalLayout, self.handle, &req, &[])?;
        Ok(reply)
    }
}

impl TileBuildCxBackend for AbiTileBuildCx {
    fn tile_id(&self) -> TileId {
        self.tile_id
    }

    fn zoom(&self) -> f64 {
        self.zoom
    }

    fn mode(&self) -> MapMode {
        self.mode
    }

    fn pixel_ratio(&self) -> f32 {
        self.pixel_ratio
    }

    fn first_load(&self) -> bool {
        self.first_load
    }

    fn layer_count(&self) -> usize {
        self.layers.len()
    }

    fn layer(&self, index: usize) -> Option<EvaluatedLayer<'_>> {
        self.layers.get(index).map(|l| EvaluatedLayer::from_backend(l))
    }

    fn eval_layout_f32(&self, layer_index: usize, layout_slot: u32, for_current_feature: bool) -> Result<f32> {
        match self.eval_layout(layer_index, layout_slot, for_current_feature, LayoutValueKind::F32)? {
            PropertyValueReply::F32(v) => Ok(v),
            _ => Err(Error::native("unexpected reply type for eval_layout_f32")),
        }
    }

    fn eval_layout_bool(&self, layer_index: usize, layout_slot: u32, for_current_feature: bool) -> Result<bool> {
        match self.eval_layout(layer_index, layout_slot, for_current_feature, LayoutValueKind::Bool)? {
            PropertyValueReply::Bool(v) => Ok(v),
            _ => Err(Error::native("unexpected reply type for eval_layout_bool")),
        }
    }

    fn eval_layout_color(&self, layer_index: usize, layout_slot: u32, for_current_feature: bool) -> Result<Color> {
        match self.eval_layout(layer_index, layout_slot, for_current_feature, LayoutValueKind::Color)? {
            PropertyValueReply::Color(c) => Ok(color_from_wire(c)),
            _ => Err(Error::native("unexpected reply type for eval_layout_color")),
        }
    }

    fn eval_layout_vec2(&self, layer_index: usize, layout_slot: u32, for_current_feature: bool) -> Result<Vec2> {
        match self.eval_layout(layer_index, layout_slot, for_current_feature, LayoutValueKind::Vec2)? {
            PropertyValueReply::Vec2(v) => Ok(vec2_from_wire(v)),
            _ => Err(Error::native("unexpected reply type for eval_layout_vec2")),
        }
    }

    fn eval_layout_lat_lng(&self, layer_index: usize, layout_slot: u32, for_current_feature: bool) -> Result<LatLng> {
        match self.eval_layout(layer_index, layout_slot, for_current_feature, LayoutValueKind::LatLng)? {
            PropertyValueReply::LatLng(ll) => Ok(lat_lng_from_wire(ll)),
            _ => Err(Error::native("unexpected reply type for eval_layout_lat_lng")),
        }
    }

    fn eval_layout_rotation_degrees(
        &self,
        layer_index: usize,
        layout_slot: u32,
        for_current_feature: bool,
    ) -> Result<f32> {
        match self.eval_layout(layer_index, layout_slot, for_current_feature, LayoutValueKind::RotationDegrees)? {
            PropertyValueReply::F32(v) => Ok(v),
            _ => Err(Error::native("unexpected reply type for eval_layout_rotation_degrees")),
        }
    }

    fn eval_layout_str(&mut self, layer_index: usize, layout_slot: u32, for_current_feature: bool) -> Result<&str> {
        match self.eval_layout(layer_index, layout_slot, for_current_feature, LayoutValueKind::String)? {
            PropertyValueReply::String(s) => {
                self.last_layout_str = s;
                Ok(self.last_layout_str.as_str())
            }
            _ => Err(Error::native("unexpected reply type for eval_layout_str")),
        }
    }

    fn eval_layout_enum(&self, layer_index: usize, layout_slot: u32, for_current_feature: bool) -> Result<u32> {
        match self.eval_layout(layer_index, layout_slot, for_current_feature, LayoutValueKind::Enum)? {
            PropertyValueReply::Enum(v) => Ok(v),
            _ => Err(Error::native("unexpected reply type for eval_layout_enum")),
        }
    }

    fn eval_draw_resource(
        &mut self,
        layer_index: usize,
        layout_slot: u32,
        for_current_feature: bool,
    ) -> Result<Option<u32>> {
        let layer_index =
            u32::try_from(layer_index).map_err(|_| Error::invalid_argument("layer_index exceeds u32::MAX"))?;
        let req = TileBuildResourceReq { layer_index, layout_slot, for_current_feature };
        let (idx_opt, _): (Option<u32>, _) =
            self.host.call_wire(HostOp::TileBuildCxEvalDrawResource, self.handle, &req, &[])?;
        Ok(idx_opt)
    }

    fn eval_layout_resource(
        &mut self,
        layer_index: usize,
        layout_slot: u32,
        for_current_feature: bool,
    ) -> Result<Option<LayoutResource<'_>>> {
        let layer_index =
            u32::try_from(layer_index).map_err(|_| Error::invalid_argument("layer_index exceeds u32::MAX"))?;
        let req = TileBuildResourceReq { layer_index, layout_slot, for_current_feature };
        let (id_opt, payload): (Option<u64>, _) =
            self.host.call_wire(HostOp::TileBuildCxEvalLayoutResource, self.handle, &req, &[])?;
        let Some(id) = id_opt else {
            return Ok(None);
        };
        self.last_layout_resource = payload;
        Ok(Some(LayoutResource { id: ResourceId(id), bytes: &self.last_layout_resource }))
    }

    fn feature_count(&self) -> usize {
        self.feature_count
    }

    fn load_feature(&mut self, selected_index: usize) -> Result<LoadedFeatureInfo> {
        let idx =
            u32::try_from(selected_index).map_err(|_| Error::invalid_argument("selected_index exceeds u32::MAX"))?;
        let (info, _): (WireLoadedFeatureInfo, _) =
            self.host.call_wire(HostOp::TileBuildCxLoadFeature, self.handle, &U32Req { value: idx }, &[])?;
        Ok(LoadedFeatureInfo {
            feature_index: info.feature_index as usize,
            feature_type: feature_type_from_wire(info.feature_type),
            ring_count: info.ring_count as usize,
            id: info.id.map(feature_id_from_wire),
        })
    }

    fn feature_ring(&self, ring_index: usize) -> Option<Cow<'_, [PointI16]>> {
        let idx = u32::try_from(ring_index).ok()?;
        let mut req_buf = ScratchBuf::take();
        mln_plugin_abi::encode_wire_into(&U32Req { value: idx }, req_buf.vec_mut()).ok()?;
        self.host
            .call_with(HostOp::TileBuildCxFeatureRing, self.handle, &req_buf, &[], |reply, payload| {
                let present: BoolReply = mln_plugin_abi::decode_wire(reply).map_err(abi_err)?;
                if !present.value {
                    return Ok(None);
                }
                let (chunks, rem) = payload.as_chunks::<4>();
                if !rem.is_empty() {
                    return Err(Error::invalid_argument("invalid feature ring payload stride"));
                }
                let mut points = Vec::with_capacity(chunks.len());
                for c in chunks {
                    let x = i16::from_le_bytes([c[0], c[1]]);
                    let y = i16::from_le_bytes([c[2], c[3]]);
                    points.push(PointI16::new(x, y));
                }
                Ok(Some(Cow::Owned(points)))
            })
            .ok()
            .flatten()
    }

    fn populate_binders(&mut self, vertex_count: usize) -> Result<()> {
        let count =
            u32::try_from(vertex_count).map_err(|_| Error::invalid_argument("vertex_count exceeds u32::MAX"))?;
        let _ = self.host.call_wire_no_reply(
            HostOp::TileBuildCxPopulateBinders,
            self.handle,
            &U32Req { value: count },
            &[],
        )?;
        Ok(())
    }

    fn index_current_feature(&mut self) -> Result<()> {
        let _ = self.host.call_raw(HostOp::TileBuildCxIndexCurrentFeature, self.handle, &[], &[])?;
        Ok(())
    }

    fn depend_on_image(&mut self, name: &str) -> Result<()> {
        let req = NameReq { name: name.to_owned() };
        let _ = self.host.call_wire_no_reply(HostOp::TileBuildCxDependOnImage, self.handle, &req, &[])?;
        Ok(())
    }
}

pub(crate) struct AbiTileGeometryBuilder {
    pub(crate) host: HostClient,
    pub(crate) handle: u64,
}

impl TileGeometryBuilderBackend for AbiTileGeometryBuilder {
    fn add_vertices(&mut self, bytes: &[u8], vertex_count: usize, stride: u32) -> Result<usize> {
        let vertex_count =
            u32::try_from(vertex_count).map_err(|_| Error::invalid_argument("vertex_count exceeds u32::MAX"))?;
        let req = AddVerticesReq { vertex_count, stride };
        let (reply, _): (U32Reply, _) =
            self.host.call_wire(HostOp::TileGeomBuilderAddVertices, self.handle, &req, bytes)?;
        Ok(reply.value as usize)
    }

    fn add_indexes(&mut self, indexes: &[u16]) -> Result<usize> {
        let payload = pod::encode_u16_slice(indexes);
        let res = self.host.call_raw(HostOp::TileGeomBuilderAddIndexes, self.handle, &[], &payload)?;
        let reply: U32Reply = mln_plugin_abi::decode_wire(&res.reply).map_err(abi_err)?;
        Ok(reply.value as usize)
    }

    fn add_draw_range(&mut self, range: DrawRange) -> Result<()> {
        let req = draw_range_to_wire(range);
        let _ = self.host.call_wire_no_reply(HostOp::TileGeomBuilderAddDrawRange, self.handle, &req, &[])?;
        Ok(())
    }

    fn set_metadata(&mut self, bytes: &[u8]) -> Result<()> {
        let _ = self.host.call_raw(HostOp::TileGeomBuilderSetMetadata, self.handle, &[], bytes)?;
        Ok(())
    }

    fn set_max_elevation(&mut self, max_elevation: f32) -> Result<()> {
        let req = pod::encode_f32(max_elevation);
        let _ = self.host.call_raw(HostOp::TileGeomBuilderSetMaxElevation, self.handle, &req, &[])?;
        Ok(())
    }

    fn add_collision_item(&mut self, item: CollisionItem) -> Result<()> {
        let req = collision_item_to_wire(item);
        let _ = self.host.call_wire_no_reply(HostOp::TileGeomBuilderAddCollisionItem, self.handle, &req, &[])?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Resources
// ---------------------------------------------------------------------------

pub(crate) struct AbiResources {
    pub(crate) host: HostClient,
    pub(crate) handle: u64,
}

fn vertex_binding_to_wire(b: &VertexBinding<'_>) -> Result<WireVertexBinding> {
    let buffer_handle = downcast_vertex_buffer(b.buffer)?;
    let attributes = b
        .attributes
        .iter()
        .map(|a| WireVertexAttribute {
            name: a.name.to_owned(),
            format: attribute_format_to_wire(a.format),
            offset: a.offset,
        })
        .collect();
    Ok(WireVertexBinding { buffer_handle, stride: b.stride, first_vertex: b.first_vertex, attributes })
}

impl ResourcesBackend for AbiResources {
    fn create_program(&mut self, desc: &ProgramDesc<'_>) -> Result<Program> {
        create_program(self.host, desc)
    }

    fn create_ground_heights(&mut self) -> Result<GroundHeights> {
        create_ground_heights(self.host)
    }

    fn create_vertices(&mut self, bytes: &[u8], vertex_count: usize, stride: u32) -> Result<VertexBuffer> {
        let vertex_count =
            u32::try_from(vertex_count).map_err(|_| Error::invalid_argument("vertex_count exceeds u32::MAX"))?;
        let req = CreateVerticesReq { vertex_count, stride, dynamic: false };
        let handle = self.host.call_wire_u64(HostOp::ResourcesCreateVertices, self.handle, &req, bytes)?;
        Ok(VertexBuffer::from_handle(Box::new(AbiVertexBuffer { host: self.host, handle })))
    }

    fn create_dynamic_vertices(&mut self, bytes: &[u8], vertex_count: usize, stride: u32) -> Result<VertexBuffer> {
        let vertex_count =
            u32::try_from(vertex_count).map_err(|_| Error::invalid_argument("vertex_count exceeds u32::MAX"))?;
        let req = CreateVerticesReq { vertex_count, stride, dynamic: true };
        let handle = self.host.call_wire_u64(HostOp::ResourcesCreateVertices, self.handle, &req, bytes)?;
        Ok(VertexBuffer::from_handle(Box::new(AbiVertexBuffer { host: self.host, handle })))
    }

    fn update_vertices(&mut self, buffer: &VertexBuffer, bytes: &[u8]) -> bool {
        let Ok(vb_handle) = downcast_vertex_buffer(buffer) else {
            return false;
        };
        let req = HandleReq { handle: vb_handle };
        self.host
            .call_wire::<_, BoolReply>(HostOp::ResourcesUpdateVertices, self.handle, &req, bytes)
            .is_ok_and(|(r, _)| r.value)
    }

    fn create_indexes(&mut self, indexes: &[u16]) -> Result<IndexBuffer> {
        let payload = pod::encode_u16_slice(indexes);
        let handle = self.host.call_u64(HostOp::ResourcesCreateIndexes, self.handle, &[], &payload)?;
        Ok(IndexBuffer::from_handle(Box::new(AbiIndexBuffer { host: self.host, handle })))
    }

    fn quad_indexes(&mut self) -> Result<IndexBuffer> {
        let handle = self.host.call_u64(HostOp::ResourcesQuadIndexes, self.handle, &[], &[])?;
        Ok(IndexBuffer::from_handle(Box::new(AbiIndexBuffer { host: self.host, handle })))
    }

    fn create_texture(&mut self, format: TextureFormat, sampler: SamplerState) -> Result<Texture> {
        let req = CreateTextureReq { format: texture_format_to_wire(format), sampler: sampler_state_to_wire(sampler) };
        let (info, _): (TextureInfoReply, _) =
            self.host.call_wire(HostOp::ResourcesCreateTexture, self.handle, &req, &[])?;
        Ok(AbiTexture::from_info(self.host, info))
    }

    fn write_texture(&mut self, texture: &Texture, data: &[u8], width: u32, height: u32) -> Result<()> {
        let texture_handle = downcast_texture(texture)?;
        let req = WriteTextureReq { texture_handle, x: 0, y: 0, width, height, is_region: false };
        let _ = self.host.call_wire_no_reply(HostOp::ResourcesWriteTexture, self.handle, &req, data)?;
        Ok(())
    }

    fn write_texture_region(
        &mut self,
        texture: &Texture,
        data: &[u8],
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    ) -> Result<()> {
        let texture_handle = downcast_texture(texture)?;
        let req = WriteTextureReq { texture_handle, x, y, width, height, is_region: true };
        let _ = self.host.call_wire_no_reply(HostOp::ResourcesWriteTexture, self.handle, &req, data)?;
        Ok(())
    }

    fn create_target(
        &mut self,
        width: u32,
        height: u32,
        channel_type: TextureChannelType,
        clear_color: Color,
    ) -> Result<Target> {
        let req = CreateTargetReq {
            width,
            height,
            channel_type: texture_channel_type_to_wire(channel_type),
            clear_color: color_to_wire(clear_color),
        };
        let handle = self.host.call_wire_u64(HostOp::ResourcesCreateTarget, self.handle, &req, &[])?;
        Ok(Target::from_handle(Box::new(AbiTarget { host: self.host, handle })))
    }

    fn target_set_size(&mut self, target: &Target, width: u32, height: u32) -> Result<()> {
        let target_handle = downcast_target(target)?;
        let req = TargetSetSizeReq { target_handle, width, height };
        let _ = self.host.call_wire_no_reply(HostOp::ResourcesTargetSetSize, self.handle, &req, &[])?;
        Ok(())
    }

    fn target_holds(&self, target: &Target) -> bool {
        let Ok(target_handle) = downcast_target(target) else {
            return false;
        };
        let req = HandleReq { handle: target_handle };
        self.host
            .call_wire::<_, BoolReply>(HostOp::ResourcesTargetHolds, self.handle, &req, &[])
            .is_ok_and(|(r, _)| r.value)
    }

    fn create_mesh(&mut self, desc: &MeshDesc<'_>) -> Result<Mesh> {
        let program_handle = downcast_program(desc.program)?;
        let paint_attributes_handle = desc.paint_attributes.map(downcast_paint_attributes).transpose()?;
        let vertex_bindings = desc.vertex_bindings.iter().map(vertex_binding_to_wire).collect::<Result<Vec<_>>>()?;
        let instance_bindings =
            desc.instance_bindings.iter().map(vertex_binding_to_wire).collect::<Result<Vec<_>>>()?;
        let indexes_handle = downcast_index_buffer(desc.indexes)?;
        let vertex_count =
            u32::try_from(desc.vertex_count).map_err(|_| Error::invalid_argument("vertex_count exceeds u32::MAX"))?;
        let texture_handles =
            desc.textures.iter().map(|slot| slot.map(downcast_texture).transpose()).collect::<Result<Vec<_>>>()?;
        let wire_desc = WireMeshDesc {
            program_handle,
            projection_variant: projection_variant_to_wire(desc.projection_variant),
            extra_defines: desc.extra_defines.iter().map(|s| (*s).to_owned()).collect(),
            paint_attributes_handle,
            color_mode: color_mode_to_wire(desc.color_mode),
            cull_face_mode: cull_face_mode_to_wire(desc.cull_face_mode),
            draw_mode: draw_mode_to_wire(desc.draw_mode),
            vertex_bindings,
            vertex_count,
            instance_bindings,
            indexes_handle,
            ranges: desc.ranges.iter().copied().map(draw_range_to_wire).collect(),
            texture_handles,
        };
        let (info, _): (MeshInfoReply, _) =
            self.host.call_wire(HostOp::ResourcesCreateMesh, self.handle, &wire_desc, &[])?;
        Ok(Mesh::from_handle(Box::new(AbiMesh { host: self.host, handle: info.handle, seq: info.seq })))
    }

    fn mesh_set_texture(&mut self, mesh: &Mesh, slot: u32, texture: Option<&Texture>) -> Result<()> {
        let mesh_handle = downcast_mesh(mesh)?;
        let texture_handle = texture.map(downcast_texture).transpose()?;
        let req = MeshSetTextureReq { mesh_handle, slot, texture_handle };
        let _ = self.host.call_wire_no_reply(HostOp::ResourcesMeshSetTexture, self.handle, &req, &[])?;
        Ok(())
    }

    fn mesh_set_sampler(&mut self, mesh: &Mesh, slot: u32, sampler: SamplerState) -> Result<()> {
        let mesh_handle = downcast_mesh(mesh)?;
        let req = MeshSetSamplerReq { mesh_handle, slot, sampler: sampler_state_to_wire(sampler) };
        let _ = self.host.call_wire_no_reply(HostOp::ResourcesMeshSetSampler, self.handle, &req, &[])?;
        Ok(())
    }

    fn mesh_set_paint(&mut self, mesh: &Mesh, paint: &PaintAttributes) -> Result<()> {
        let mesh_handle = downcast_mesh(mesh)?;
        let paint_handle = downcast_paint_attributes(paint)?;
        let req = MeshSetPaintReq { mesh_handle, paint_handle };
        let _ = self.host.call_wire_no_reply(HostOp::ResourcesMeshSetPaint, self.handle, &req, &[])?;
        Ok(())
    }

    fn mesh_bind_vertices(&mut self, mesh: &Mesh, binding: &VertexBinding<'_>) -> Result<()> {
        let mesh_handle = downcast_mesh(mesh)?;
        let req = MeshBindVerticesReq { mesh_handle, binding: vertex_binding_to_wire(binding)? };
        let _ = self.host.call_wire_no_reply(HostOp::ResourcesMeshBindVertices, self.handle, &req, &[])?;
        Ok(())
    }

    fn apply_ground_heights(
        &mut self,
        heights: &mut GroundHeights,
        mesh: &Mesh,
        frame: Frame<'_>,
        tile_id: TileId,
        attribute_name: &str,
        centers: &[PointI16],
    ) -> Result<()> {
        let gh_handle = downcast_ground_heights_mut(heights)?;
        let mesh_handle = downcast_mesh(mesh)?;
        let frame_handle = downcast_frame(frame)?;
        let req = GroundHeightsApplyReq {
            mesh_handle,
            resources_handle: self.handle,
            frame_handle,
            tile_id: tile_id_to_wire(tile_id),
            attribute_name: attribute_name.to_owned(),
        };
        if !frame.info().has_ground {
            let _ = self.host.call_wire_no_reply(HostOp::GroundHeightsApply, gh_handle, &req, &[])?;
            return Ok(());
        }
        let mut payload = ScratchBuf::take();
        let buf = payload.vec_mut();
        buf.reserve(centers.len() * 4);
        for pt in centers {
            buf.extend_from_slice(&pt.x.to_le_bytes());
            buf.extend_from_slice(&pt.y.to_le_bytes());
        }
        let _ = self.host.call_wire_no_reply(HostOp::GroundHeightsApply, gh_handle, &req, &payload)?;
        Ok(())
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn Any> {
        Some(self)
    }
}

// ---------------------------------------------------------------------------
// Draws & DrawGroup
// ---------------------------------------------------------------------------

pub(crate) struct AbiDrawGroup {
    host: HostClient,
    draws_handle: u64,
    target_handle: Option<u64>,
}

impl AbiDrawGroup {
    fn push_impl(
        &mut self,
        mesh: &Mesh,
        tile: Option<TileDrawAt>,
        options: DrawOptions,
        blocks: &[&[u8]],
    ) -> Result<()> {
        let mesh_handle = downcast_mesh(mesh)?;
        let mut req_buf = ScratchBuf::take();
        encode_draws_push_req_into(
            req_buf.vec_mut(),
            self.target_handle,
            mesh_handle,
            tile,
            draw_options_to_wire(options),
            blocks,
        )
        .map_err(abi_err)?;
        match blocks {
            [] => {
                self.host.call_with(HostOp::DrawsPush, self.draws_handle, &req_buf, &[], |_, _| Ok(()))?;
            }
            [single] => {
                self.host.call_with(HostOp::DrawsPush, self.draws_handle, &req_buf, single, |_, _| Ok(()))?;
            }
            many => {
                let total_len: usize = many.iter().map(|b| b.len()).sum();
                let mut payload = ScratchBuf::take();
                let buf = payload.vec_mut();
                buf.reserve(total_len);
                for block in many {
                    buf.extend_from_slice(block);
                }
                self.host.call_with(HostOp::DrawsPush, self.draws_handle, &req_buf, &payload, |_, _| Ok(()))?;
            }
        }
        Ok(())
    }
}

impl DrawGroupBackend for AbiDrawGroup {
    fn push(&mut self, mesh: &Mesh, options: DrawOptions, blocks: &[&[u8]]) -> Result<()> {
        self.push_impl(mesh, None, options, blocks)
    }

    fn push_at(
        &mut self,
        mesh: &Mesh,
        tile_id: TileId,
        projection: &ProjectionUbo,
        options: DrawOptions,
        blocks: &[&[u8]],
    ) -> Result<()> {
        let tile = TileDrawAt { tile_id: tile_id_to_wire(tile_id), projection: projection_ubo_to_wire(projection) };
        self.push_impl(mesh, Some(tile), options, blocks)
    }

    fn set_block(&mut self, program: &Program, buffer_name: &str, bytes: &[u8]) -> Result<()> {
        let program_handle = downcast_program(program)?;
        let mut req_buf = ScratchBuf::take();
        encode_draws_set_block_req_into(req_buf.vec_mut(), self.target_handle, program_handle, buffer_name)
            .map_err(abi_err)?;
        self.host.call_with(HostOp::DrawsSetBlock, self.draws_handle, &req_buf, bytes, |_, _| Ok(()))?;
        Ok(())
    }

    fn set_composite(&mut self, composite: Composite) -> Result<()> {
        let req =
            DrawsSetCompositeReq { target_handle: self.target_handle, composite: Some(composite_to_wire(composite)) };
        let _ = self.host.call_wire_no_reply(HostOp::DrawsSetComposite, self.draws_handle, &req, &[])?;
        Ok(())
    }
}

pub(crate) struct AbiDraws {
    host: HostClient,
    handle: u64,
    main_group: AbiDrawGroup,
    target_group: AbiDrawGroup,
}

impl AbiDraws {
    #[must_use]
    pub(crate) const fn new(host: HostClient, handle: u64) -> Self {
        Self {
            host,
            handle,
            main_group: AbiDrawGroup { host, draws_handle: handle, target_handle: None },
            target_group: AbiDrawGroup { host, draws_handle: handle, target_handle: None },
        }
    }
}

impl DrawsBackend for AbiDraws {
    fn main(&mut self) -> DrawGroup<'_> {
        DrawGroup::from_backend(&mut self.main_group)
    }

    fn target(&mut self, target: &Target) -> DrawGroup<'_> {
        self.target_group.target_handle = downcast_target(target).ok();
        DrawGroup::from_backend(&mut self.target_group)
    }

    fn lend(&mut self, at: LendAt) -> Result<()> {
        let req = lend_at_to_pod(at).to_bytes();
        let _ = self.host.call_raw(HostOp::DrawsLend, self.handle, &req, &[])?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Context downcasting helpers
// ---------------------------------------------------------------------------

fn downcast_resources(res: &mut Resources<'_>) -> Result<u64> {
    res.backend_mut()
        .as_any_mut()
        .and_then(<dyn Any>::downcast_mut::<AbiResources>)
        .map(|r| r.handle)
        .ok_or_else(|| Error::invalid_argument("resources handle does not belong to the Plugin ABI host"))
}

fn downcast_evaluated(layer: EvaluatedLayer<'_>) -> Result<u64> {
    layer
        .backend()
        .as_any()
        .and_then(<dyn Any>::downcast_ref::<AbiEvaluatedLayer>)
        .map(AbiEvaluatedLayer::handle)
        .ok_or_else(|| Error::invalid_argument("evaluated layer handle does not belong to the Plugin ABI host"))
}

fn downcast_frame(frame: Frame<'_>) -> Result<u64> {
    frame
        .backend()
        .as_any()
        .and_then(<dyn Any>::downcast_ref::<AbiFrame>)
        .map(AbiFrame::handle)
        .ok_or_else(|| Error::invalid_argument("frame handle does not belong to the Plugin ABI host"))
}
