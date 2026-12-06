//! Rendered-feature query context backends (`HitCx`, `FrameQueryCx`) over the
//! memory-isolated Plugin ABI.

use std::borrow::Cow;

use mln_plugin::backend::{FrameQueryCxMutBackend, FrameQueryCxReadBackend, HitCxBackend};
use mln_plugin::{
    Alignment, Color, Error, EvaluatedLayer, HitInfo, LatLng, PointI16, Result, ScreenPoint, TileId, Vec2, View,
};
use mln_plugin_abi::wire::{
    BoolReply, FrameQueryCxInfoReply, GroundHeightF32Req, GroundVisibilityReq, HitCxInfoReply, HitEvalPropertyReq,
    HitPitchScaledSizeReq, HitPlaneGeometryReq, HitPoint3Req, HitTranslatedGeometryReq, HitValueKind,
    PropertyValueReply, U32Req, WirePropertyScope, WireVec2,
};
use mln_plugin_abi::{HostOp, pod};

use crate::convert::{
    abi_err, alignment_to_wire, color_from_wire, lat_lng_to_wire, point_i16_from_wire, point_i16_to_wire,
    screen_point_from_wire, tile_id_from_wire, tile_id_to_wire, vec2_from_wire, vec2_to_wire,
};
use crate::layer::context::{AbiEvaluatedLayer, AbiView};
use crate::transport::HostClient;

// ---------------------------------------------------------------------------
// HitCx
// ---------------------------------------------------------------------------

pub(crate) struct AbiHitCx {
    host: HostClient,
    handle: u64,
    evaluated: AbiEvaluatedLayer,
    view: AbiView,
    tile_id: TileId,
    pixels_to_tile_units: f32,
    has_ground: bool,
    query_geometry: Vec<PointI16>,
    screen_geometry: Vec<ScreenPoint>,
    feature_ring_count: usize,
}

impl AbiHitCx {
    pub(crate) fn new(host: HostClient, handle: u64) -> Self {
        let info = host.call_wire_no_req::<HitCxInfoReply>(HostOp::HitCxInfo, handle).map_or(
            HitCxInfoReply {
                evaluated_handle: 0,
                view_handle: 0,
                tile_id: mln_plugin_abi::wire::WireTileId::default(),
                pixels_to_tile_units: 1.0,
                has_ground: false,
                query_geometry: Vec::new(),
                screen_geometry: Vec::new(),
                feature_ring_count: 0,
            },
            |(i, _)| i,
        );
        Self {
            host,
            handle,
            evaluated: AbiEvaluatedLayer::new(host, info.evaluated_handle),
            view: AbiView::new(host, info.view_handle),
            tile_id: tile_id_from_wire(info.tile_id),
            pixels_to_tile_units: info.pixels_to_tile_units,
            has_ground: info.has_ground,
            query_geometry: info.query_geometry.into_iter().map(point_i16_from_wire).collect(),
            screen_geometry: info.screen_geometry.into_iter().map(screen_point_from_wire).collect(),
            feature_ring_count: info.feature_ring_count as usize,
        }
    }

    fn eval_prop(&self, scope: WirePropertyScope, slot: u32, kind: HitValueKind) -> Result<PropertyValueReply> {
        let req = HitEvalPropertyReq { scope, slot, kind };
        let (reply, _): (PropertyValueReply, _) =
            self.host.call_wire(HostOp::HitCxEvalProperty, self.handle, &req, &[])?;
        Ok(reply)
    }
}

impl HitCxBackend for AbiHitCx {
    fn info(&self) -> HitInfo<'_> {
        HitInfo {
            tile_id: self.tile_id,
            pixels_to_tile_units: self.pixels_to_tile_units,
            has_ground: self.has_ground,
            query_geometry: Cow::Borrowed(&self.query_geometry),
            screen_geometry: Cow::Borrowed(&self.screen_geometry),
            feature_ring_count: self.feature_ring_count,
        }
    }

    fn evaluated(&self) -> EvaluatedLayer<'_> {
        EvaluatedLayer::from_backend(&self.evaluated)
    }

    fn view(&self) -> View<'_> {
        View::from_backend(&self.view)
    }

    fn feature_ring(&self, index: usize) -> Option<Cow<'_, [PointI16]>> {
        let idx = u32::try_from(index).ok()?;
        let (present, payload): (BoolReply, _) =
            self.host.call_wire(HostOp::HitCxFeatureRing, self.handle, &U32Req { value: idx }, &[]).ok()?;
        if !present.value {
            return None;
        }
        let pairs = pod::decode_i16_pairs(&payload).ok()?;
        Some(Cow::Owned(pairs.into_iter().map(|[x, y]| PointI16::new(x, y)).collect()))
    }

    fn eval_paint_f32(&self, slot: u32) -> Result<f32> {
        match self.eval_prop(WirePropertyScope::Paint, slot, HitValueKind::F32)? {
            PropertyValueReply::F32(v) => Ok(v),
            _ => Err(Error::native("unexpected reply type for eval_paint_f32")),
        }
    }

    fn eval_paint_bool(&self, slot: u32) -> Result<bool> {
        match self.eval_prop(WirePropertyScope::Paint, slot, HitValueKind::Bool)? {
            PropertyValueReply::Bool(v) => Ok(v),
            _ => Err(Error::native("unexpected reply type for eval_paint_bool")),
        }
    }

    fn eval_paint_color(&self, slot: u32) -> Result<Color> {
        match self.eval_prop(WirePropertyScope::Paint, slot, HitValueKind::Color)? {
            PropertyValueReply::Color(c) => Ok(color_from_wire(c)),
            _ => Err(Error::native("unexpected reply type for eval_paint_color")),
        }
    }

    fn eval_paint_vec2(&self, slot: u32) -> Result<Vec2> {
        match self.eval_prop(WirePropertyScope::Paint, slot, HitValueKind::Vec2)? {
            PropertyValueReply::Vec2(v) => Ok(vec2_from_wire(v)),
            _ => Err(Error::native("unexpected reply type for eval_paint_vec2")),
        }
    }

    fn eval_paint_rotation_degrees(&self, slot: u32) -> Result<f32> {
        match self.eval_prop(WirePropertyScope::Paint, slot, HitValueKind::RotationDegrees)? {
            PropertyValueReply::F32(v) => Ok(v),
            _ => Err(Error::native("unexpected reply type for eval_paint_rotation_degrees")),
        }
    }

    fn eval_paint_enum(&self, slot: u32) -> Result<u32> {
        match self.eval_prop(WirePropertyScope::Paint, slot, HitValueKind::Enum)? {
            PropertyValueReply::Enum(v) => Ok(v),
            _ => Err(Error::native("unexpected reply type for eval_paint_enum")),
        }
    }

    fn eval_paint_string(&self, slot: u32) -> Result<String> {
        match self.eval_prop(WirePropertyScope::Paint, slot, HitValueKind::String)? {
            PropertyValueReply::String(s) => Ok(s),
            _ => Err(Error::native("unexpected reply type for eval_paint_string")),
        }
    }

    fn eval_layout_f32(&self, slot: u32) -> Result<f32> {
        match self.eval_prop(WirePropertyScope::Layout, slot, HitValueKind::F32)? {
            PropertyValueReply::F32(v) => Ok(v),
            _ => Err(Error::native("unexpected reply type for eval_layout_f32")),
        }
    }

    fn eval_layout_bool(&self, slot: u32) -> Result<bool> {
        match self.eval_prop(WirePropertyScope::Layout, slot, HitValueKind::Bool)? {
            PropertyValueReply::Bool(v) => Ok(v),
            _ => Err(Error::native("unexpected reply type for eval_layout_bool")),
        }
    }

    fn eval_layout_color(&self, slot: u32) -> Result<Color> {
        match self.eval_prop(WirePropertyScope::Layout, slot, HitValueKind::Color)? {
            PropertyValueReply::Color(c) => Ok(color_from_wire(c)),
            _ => Err(Error::native("unexpected reply type for eval_layout_color")),
        }
    }

    fn eval_layout_vec2(&self, slot: u32) -> Result<Vec2> {
        match self.eval_prop(WirePropertyScope::Layout, slot, HitValueKind::Vec2)? {
            PropertyValueReply::Vec2(v) => Ok(vec2_from_wire(v)),
            _ => Err(Error::native("unexpected reply type for eval_layout_vec2")),
        }
    }

    fn eval_layout_rotation_degrees(&self, slot: u32) -> Result<f32> {
        match self.eval_prop(WirePropertyScope::Layout, slot, HitValueKind::RotationDegrees)? {
            PropertyValueReply::F32(v) => Ok(v),
            _ => Err(Error::native("unexpected reply type for eval_layout_rotation_degrees")),
        }
    }

    fn eval_layout_enum(&self, slot: u32) -> Result<u32> {
        match self.eval_prop(WirePropertyScope::Layout, slot, HitValueKind::Enum)? {
            PropertyValueReply::Enum(v) => Ok(v),
            _ => Err(Error::native("unexpected reply type for eval_layout_enum")),
        }
    }

    fn eval_layout_string(&self, slot: u32) -> Result<String> {
        match self.eval_prop(WirePropertyScope::Layout, slot, HitValueKind::String)? {
            PropertyValueReply::String(s) => Ok(s),
            _ => Err(Error::native("unexpected reply type for eval_layout_string")),
        }
    }

    fn ground_height(&self, point: PointI16) -> f64 {
        let req = point_i16_to_wire(point);
        self.host.call_wire::<_, f64>(HostOp::HitCxGroundHeight, self.handle, &req, &[]).map_or(0.0, |(v, _)| v)
    }

    fn translated_query_geometry(&self, translate: Vec2, anchor: Alignment) -> Result<Vec<PointI16>> {
        let req = HitTranslatedGeometryReq { translate: vec2_to_wire(translate), anchor: alignment_to_wire(anchor) };
        let payload = self.host.call_wire_no_reply(HostOp::HitCxTranslatedQueryGeometry, self.handle, &req, &[])?;
        let pairs = pod::decode_i16_pairs(&payload).map_err(abi_err)?;
        Ok(pairs.into_iter().map(|[x, y]| PointI16::new(x, y)).collect())
    }

    fn plane_geometry(&self, elevation_m: f64, translate: Vec2, anchor: Alignment) -> Result<Vec<PointI16>> {
        let req =
            HitPlaneGeometryReq { elevation_m, translate: vec2_to_wire(translate), anchor: alignment_to_wire(anchor) };
        let payload = self.host.call_wire_no_reply(HostOp::HitCxPlaneGeometry, self.handle, &req, &[])?;
        let pairs = pod::decode_i16_pairs(&payload).map_err(abi_err)?;
        Ok(pairs.into_iter().map(|[x, y]| PointI16::new(x, y)).collect())
    }

    fn viewport_point(&self, x: f64, y: f64, elevation_m: f64) -> Option<Vec2> {
        let req = HitPoint3Req { x, y, elevation_m };
        let (pt_opt, _): (Option<WireVec2>, _) =
            self.host.call_wire(HostOp::HitCxViewportPoint, self.handle, &req, &[]).ok()?;
        pt_opt.map(vec2_from_wire)
    }

    fn map_aligned_scale_at(&self, x: f64, y: f64) -> f64 {
        self.host.call_wire::<_, f64>(HostOp::HitCxMapAlignedScaleAt, self.handle, &(x, y), &[]).map_or(1.0, |(v, _)| v)
    }

    fn pitch_scaled_size(
        &self,
        size: f32,
        point: PointI16,
        elevation_m: f64,
        pitch_scale: Alignment,
        pitch_alignment: Alignment,
    ) -> f32 {
        let req = HitPitchScaledSizeReq {
            size,
            point: point_i16_to_wire(point),
            elevation_m,
            pitch_scale: alignment_to_wire(pitch_scale),
            pitch_alignment: alignment_to_wire(pitch_alignment),
        };
        self.host.call_wire::<_, f32>(HostOp::HitCxPitchScaledSize, self.handle, &req, &[]).map_or(size, |(v, _)| v)
    }

    fn shows(&self, x: f64, y: f64, elevation_m: f64) -> bool {
        let req = HitPoint3Req { x, y, elevation_m };
        self.host.call_wire::<_, BoolReply>(HostOp::HitCxShows, self.handle, &req, &[]).is_ok_and(|(r, _)| r.value)
    }
}

// ---------------------------------------------------------------------------
// FrameQueryCx
// ---------------------------------------------------------------------------

pub(crate) struct AbiFrameQueryCxRead {
    host: HostClient,
    handle: u64,
    evaluated: AbiEvaluatedLayer,
    view: AbiView,
    has_ground: bool,
    geometry: Vec<ScreenPoint>,
}

impl AbiFrameQueryCxRead {
    pub(crate) fn new(host: HostClient, handle: u64) -> Self {
        let info = host.call_wire_no_req::<FrameQueryCxInfoReply>(HostOp::FrameQueryCxInfo, handle).map_or(
            FrameQueryCxInfoReply { evaluated_handle: 0, view_handle: 0, has_ground: false, geometry: Vec::new() },
            |(i, _)| i,
        );
        Self {
            host,
            handle,
            evaluated: AbiEvaluatedLayer::new(host, info.evaluated_handle),
            view: AbiView::new(host, info.view_handle),
            has_ground: info.has_ground,
            geometry: info.geometry.into_iter().map(screen_point_from_wire).collect(),
        }
    }
}

impl FrameQueryCxReadBackend for AbiFrameQueryCxRead {
    fn evaluated(&self) -> EvaluatedLayer<'_> {
        EvaluatedLayer::from_backend(&self.evaluated)
    }

    fn view(&self) -> View<'_> {
        View::from_backend(&self.view)
    }

    fn geometry(&self) -> Cow<'_, [ScreenPoint]> {
        Cow::Borrowed(&self.geometry)
    }

    fn has_ground(&self) -> bool {
        self.has_ground
    }

    fn ground_height(&self, tile_id: TileId, x: f32, y: f32) -> f32 {
        let req = GroundHeightF32Req { tile_id: tile_id_to_wire(tile_id), x, y };
        self.host.call_wire::<_, f32>(HostOp::FrameQueryCxGroundHeight, self.handle, &req, &[]).map_or(0.0, |(v, _)| v)
    }

    fn ground_visibility(&self, tile_id: TileId, x: f64, y: f64, elevation_m: f64) -> f64 {
        let req = GroundVisibilityReq { tile_id: tile_id_to_wire(tile_id), x, y, elevation_m };
        self.host
            .call_wire::<_, f64>(HostOp::FrameQueryCxGroundVisibility, self.handle, &req, &[])
            .map_or(1.0, |(v, _)| v)
    }
}

pub(crate) struct AbiFrameQueryCxMut {
    pub(crate) host: HostClient,
    pub(crate) handle: u64,
}

impl FrameQueryCxMutBackend for AbiFrameQueryCxMut {
    fn push_feature_json(&mut self, geojson_feature: &str) -> Result<()> {
        let _ =
            self.host.call_raw(HostOp::FrameQueryCxPushFeatureJson, self.handle, &[], geojson_feature.as_bytes())?;
        Ok(())
    }

    fn push_point_feature(&mut self, position: LatLng) -> Result<()> {
        let req = lat_lng_to_wire(position);
        let _ = self.host.call_wire_no_reply(HostOp::FrameQueryCxPushPointFeature, self.handle, &req, &[])?;
        Ok(())
    }
}
