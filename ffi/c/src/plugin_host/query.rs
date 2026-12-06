//! Rendered-feature query host calls (`HitCx` and `FrameQueryCx`, `0x0A00`).

use geojson::GeoJson;
use glam::Vec2;
use mln_engine::layer::QueryRegion;
use mln_engine::layer::dynamic::{DynamicEvaluatedLayer, DynamicFrameQuery, DynamicLayerValues};
use mln_engine::query::translate_query_geometry;
use mln_engine::tile::feature::Feature;
use mln_plugin_abi::wire::{
    BoolReply, FrameQueryCxInfoReply, GroundHeightF32Req, GroundVisibilityReq, HitCxInfoReply, HitEvalPropertyReq,
    HitPitchScaledSizeReq, HitPlaneGeometryReq, HitPoint3Req, HitTranslatedGeometryReq, HitValueKind,
    PropertyValueReply, U32Req, WireAlignment, WireLatLng, WirePointI16, WirePropertyScope, WireScreenPoint, WireVec2,
};
use mln_plugin_abi::{decode_wire, pod};
use mln_style::expression::{EvaluationContext, ValueConverter};
use mln_style::feature::{FeatureState, GeometryCollection, GeometryCoordinate, GeometryTileFeature};
use mln_style::geo::LatLng;
use mln_style::geometry::Point;
use mln_style::layer::dynamic::{DynamicDefault, DynamicPropertyValue};
use mln_style::property::value::PropertyValue;
use mln_style::types::{AlignmentType, CirclePitchScaleType};

use crate::error::Error;
use crate::plugin_host::{
    BorrowedEntry, HostReply, abi_error, from_color, from_unwrapped_tile_id, lookup_borrowed, push_borrowed,
    to_translate_anchor_wire, unwrapped_tile_id,
};

// ---------------------------------------------------------------------------
// Wrapper types
// ---------------------------------------------------------------------------

pub(crate) struct HostHitCx<'a> {
    evaluated: &'a DynamicEvaluatedLayer,
    region: &'a QueryRegion<'a>,
    feature: &'a dyn GeometryTileFeature,
    feature_state: &'a FeatureState,
    query_geometry: Vec<WirePointI16>,
    screen_geometry: Vec<WireScreenPoint>,
    feature_rings: Vec<Vec<[i16; 2]>>,
}

impl<'a> HostHitCx<'a> {
    pub(crate) fn new(
        values: &'a DynamicLayerValues,
        region: &'a QueryRegion<'a>,
        feature: &'a dyn GeometryTileFeature,
        geometry: &'a GeometryCollection,
        feature_state: &'a FeatureState,
    ) -> Self {
        let query_geometry = region.geometry.iter().map(|p| WirePointI16 { x: p.x, y: p.y }).collect();
        let screen_geometry = region.screen.iter().map(|p| WireScreenPoint { x: p.x, y: p.y }).collect();
        let feature_rings = geometry.iter().map(|ring| ring.iter().map(|p| [p.x, p.y]).collect()).collect();
        Self {
            evaluated: values.evaluated.as_ref(),
            region,
            feature,
            feature_state,
            query_geometry,
            screen_geometry,
            feature_rings,
        }
    }

    fn eval_context(&self) -> EvaluationContext<'_> {
        self.eval_context_at(self.region.view.zoom())
    }

    fn eval_context_at(&self, zoom: f64) -> EvaluationContext<'_> {
        EvaluationContext::with_zoom_feature_state(zoom, Some(self.feature), Some(self.feature_state))
            .with_global_state(self.region.global_state)
            .with_canonical_tile_id(Some(&self.region.projector.tile_id().canonical))
            .with_world(Some(self.region.view.world()))
    }

    fn eval_layout_value<T>(
        &self,
        slot: u32,
        extract: impl for<'p> FnOnce(&'p DynamicPropertyValue, &'p DynamicDefault) -> Option<(&'p PropertyValue<T>, T)>,
    ) -> Result<T, Error>
    where
        T: Clone + Default + std::fmt::Debug + ValueConverter + 'static,
    {
        let idx = slot as usize;
        let style = &self.evaluated.style;
        let prop =
            style.layout.get(idx).ok_or_else(|| Error::invalid_argument(format!("layout slot {slot} out of range")))?;
        let desc = style
            .dynamic_type()
            .layout_property(idx)
            .ok_or_else(|| Error::invalid_argument(format!("layout slot {slot} out of range")))?;
        let (pv, default) = extract(prop, &desc.default)
            .ok_or_else(|| Error::invalid_argument(format!("layout slot {slot} has mismatched property type")))?;
        match pv {
            PropertyValue::Undefined => Ok(default),
            PropertyValue::Constant(val) => Ok(val.clone()),
            PropertyValue::Expression(expr) => {
                let eval_cx = self.eval_context_at(f64::from(self.region.tile_id.overscaled_z));
                Ok(expr.evaluate(&eval_cx, default))
            }
        }
    }
}

pub(crate) struct HostFrameQueryCx<'a> {
    evaluated: &'a DynamicEvaluatedLayer,
    query: &'a DynamicFrameQuery<'a>,
    screen_geometry: Vec<WireScreenPoint>,
    hits: &'a mut Vec<Feature>,
}

impl<'a> HostFrameQueryCx<'a> {
    pub(crate) fn new(query: &'a DynamicFrameQuery<'a>, hits: &'a mut Vec<Feature>) -> Self {
        let screen_geometry = query.geometry().iter().map(|p| WireScreenPoint { x: p.x, y: p.y }).collect();
        Self { evaluated: query.values().evaluated.as_ref(), query, screen_geometry, hits }
    }
}

fn borrow_hit_cx<'a>(handle: u64) -> Result<&'a HostHitCx<'a>, Error> {
    match lookup_borrowed(handle) {
        // SAFETY: borrowed handle is valid for the enclosing synchronous `LayerHit` call.
        Some(BorrowedEntry::HitCx(ptr)) => Ok(unsafe { &*ptr.cast::<HostHitCx<'a>>() }),
        _ => Err(Error::invalid_argument(format!("invalid hit_cx handle {handle}"))),
    }
}

fn borrow_frame_query_cx<'a>(handle: u64) -> Result<&'a mut HostFrameQueryCx<'a>, Error> {
    match lookup_borrowed(handle) {
        // SAFETY: borrowed handle is valid for the enclosing synchronous `LayerHitFrame` call.
        Some(BorrowedEntry::FrameQueryCx(ptr)) => Ok(unsafe { &mut *ptr.cast::<HostFrameQueryCx<'a>>() }),
        _ => Err(Error::invalid_argument(format!("invalid frame_query_cx handle {handle}"))),
    }
}

fn to_alignment_type(a: WireAlignment) -> AlignmentType {
    match a {
        WireAlignment::Map => AlignmentType::Map,
        WireAlignment::Viewport => AlignmentType::Viewport,
    }
}

fn to_pitch_scale_type(a: WireAlignment) -> CirclePitchScaleType {
    match a {
        WireAlignment::Map => CirclePitchScaleType::Map,
        WireAlignment::Viewport => CirclePitchScaleType::Viewport,
    }
}

// ---------------------------------------------------------------------------
// HitCx host calls
// ---------------------------------------------------------------------------

pub(crate) fn hit_cx_info(handle: u64) -> Result<HostReply, Error> {
    let cx = borrow_hit_cx(handle)?;
    let evaluated_handle = push_borrowed(BorrowedEntry::EvaluatedLayer(core::ptr::from_ref(cx.evaluated)))?;
    let view_handle = push_borrowed(BorrowedEntry::View(core::ptr::from_ref(cx.region.view)))?;
    HostReply::wire(&HitCxInfoReply {
        evaluated_handle,
        view_handle,
        tile_id: from_unwrapped_tile_id(*cx.region.projector.tile_id()),
        pixels_to_tile_units: cx.region.pixels_to_tile_units,
        has_ground: cx.region.ground.is_some(),
        query_geometry: cx.query_geometry.clone(),
        screen_geometry: cx.screen_geometry.clone(),
        feature_ring_count: cx.feature_rings.len() as u32,
    })
}

pub(crate) fn hit_cx_feature_ring(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let cx = borrow_hit_cx(handle)?;
    let U32Req { value: ring_index } = decode_wire(req).map_err(abi_error)?;
    let Some(ring) = cx.feature_rings.get(ring_index as usize) else {
        return HostReply::wire(&BoolReply { value: false });
    };
    HostReply::wire_with_payload(&BoolReply { value: true }, pod::encode_i16_pairs(ring))
}

pub(crate) fn hit_cx_eval_property(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let cx = borrow_hit_cx(handle)?;
    let HitEvalPropertyReq { scope, slot, kind } = decode_wire(req).map_err(abi_error)?;
    let idx = slot as usize;

    let reply = match scope {
        WirePropertyScope::Paint => {
            let eval_cx = cx.eval_context();
            let prop = cx
                .evaluated
                .paint
                .get(idx)
                .ok_or_else(|| Error::invalid_argument(format!("paint slot {slot} out of range")))?;
            match kind {
                HitValueKind::F32 => PropertyValueReply::F32(
                    prop.evaluate_float(&eval_cx)
                        .ok_or_else(|| Error::invalid_argument(format!("paint slot {slot} is not a float property")))?,
                ),
                HitValueKind::Bool => PropertyValueReply::Bool(
                    prop.evaluate_bool(&eval_cx)
                        .ok_or_else(|| Error::invalid_argument(format!("paint slot {slot} is not a bool property")))?,
                ),
                HitValueKind::Color => {
                    PropertyValueReply::Color(from_color(prop.evaluate_color(&eval_cx).ok_or_else(|| {
                        Error::invalid_argument(format!("paint slot {slot} is not a color property"))
                    })?))
                }
                HitValueKind::Vec2 => {
                    let [x, y] = prop
                        .evaluate_vec2(&eval_cx)
                        .ok_or_else(|| Error::invalid_argument(format!("paint slot {slot} is not a vec2 property")))?;
                    PropertyValueReply::Vec2(WireVec2 { x, y })
                }
                HitValueKind::RotationDegrees => {
                    let rot = prop.evaluate_rotation(&eval_cx).ok_or_else(|| {
                        Error::invalid_argument(format!("paint slot {slot} is not a rotation property"))
                    })?;
                    PropertyValueReply::F32(rot.angle() as f32)
                }
                HitValueKind::Enum => {
                    let desc = cx
                        .evaluated
                        .style
                        .dynamic_type()
                        .paint_property(idx)
                        .ok_or_else(|| Error::invalid_argument(format!("paint slot {slot} out of range")))?;
                    let DynamicDefault::Enum { variants, default } = &desc.default else {
                        return Err(Error::invalid_argument(format!("paint slot {slot} is not an enum property")));
                    };
                    let val = prop
                        .evaluate_enum_index(&eval_cx, variants, *default)
                        .ok_or_else(|| Error::invalid_argument(format!("paint slot {slot} is not an enum property")))?;
                    PropertyValueReply::Enum(val)
                }
                HitValueKind::String => {
                    PropertyValueReply::String(prop.evaluate_string(&eval_cx).ok_or_else(|| {
                        Error::invalid_argument(format!("paint slot {slot} is not a string/enum property"))
                    })?)
                }
            }
        }
        WirePropertyScope::Layout => match kind {
            HitValueKind::F32 => {
                PropertyValueReply::F32(cx.eval_layout_value(slot, |prop, def| match (prop, def) {
                    (DynamicPropertyValue::Float(pv), DynamicDefault::Float(d)) => Some((pv, *d)),
                    _ => None,
                })?)
            }
            HitValueKind::Bool => {
                PropertyValueReply::Bool(cx.eval_layout_value(slot, |prop, def| match (prop, def) {
                    (DynamicPropertyValue::Bool(pv), DynamicDefault::Bool(d)) => Some((pv, *d)),
                    _ => None,
                })?)
            }
            HitValueKind::Color => {
                let c = cx.eval_layout_value(slot, |prop, def| match (prop, def) {
                    (DynamicPropertyValue::Color(pv), DynamicDefault::Color(d)) => Some((pv, *d)),
                    _ => None,
                })?;
                PropertyValueReply::Color(from_color(c))
            }
            HitValueKind::Vec2 => {
                let [x, y] = cx.eval_layout_value(slot, |prop, def| match (prop, def) {
                    (DynamicPropertyValue::Vec2(pv), DynamicDefault::Vec2(d)) => Some((pv, *d)),
                    _ => None,
                })?;
                PropertyValueReply::Vec2(WireVec2 { x, y })
            }
            HitValueKind::RotationDegrees => {
                let rot = cx.eval_layout_value(slot, |prop, def| match (prop, def) {
                    (DynamicPropertyValue::Rotation(pv), DynamicDefault::Rotation(d)) => Some((pv, *d)),
                    _ => None,
                })?;
                PropertyValueReply::F32(rot.angle() as f32)
            }
            HitValueKind::Enum => {
                let desc = cx
                    .evaluated
                    .style
                    .dynamic_type()
                    .layout_property(idx)
                    .ok_or_else(|| Error::invalid_argument(format!("layout slot {slot} out of range")))?;
                let DynamicDefault::Enum { variants, default } = desc.default else {
                    return Err(Error::invalid_argument(format!("layout slot {slot} is not an enum property")));
                };
                let val = cx.eval_layout_value(slot, |prop, def| match (prop, def) {
                    (DynamicPropertyValue::Enum(pv), DynamicDefault::Enum { variants, default }) => {
                        let s = variants.get(*default as usize).copied().unwrap_or_default();
                        Some((pv, s.to_owned()))
                    }
                    _ => None,
                })?;
                let resolved = variants.iter().position(|v| *v == val.as_str()).map_or(default, |i| i as u32);
                PropertyValueReply::Enum(resolved)
            }
            HitValueKind::String => {
                PropertyValueReply::String(cx.eval_layout_value(slot, |prop, def| match (prop, def) {
                    (DynamicPropertyValue::String(pv), DynamicDefault::String(d)) => Some((pv, (*d).to_owned())),
                    _ => None,
                })?)
            }
        },
    };
    HostReply::wire(&reply)
}

pub(crate) fn hit_cx_ground_height(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let cx = borrow_hit_cx(handle)?;
    let p: WirePointI16 = decode_wire(req).map_err(abi_error)?;
    HostReply::wire(&cx.region.ground_height(GeometryCoordinate::new(p.x, p.y)))
}

pub(crate) fn hit_cx_translated_query_geometry(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let cx = borrow_hit_cx(handle)?;
    let HitTranslatedGeometryReq { translate, anchor } = decode_wire(req).map_err(abi_error)?;
    let anchor = to_translate_anchor_wire(anchor);
    let bearing = cx.region.view.angle() as f32;
    let translated = translate_query_geometry(
        cx.region.geometry,
        [translate.x, translate.y],
        anchor,
        bearing,
        cx.region.pixels_to_tile_units,
    );
    let src = translated.as_deref().unwrap_or(cx.region.geometry);
    let pairs: Vec<[i16; 2]> = src.iter().map(|p| [p.x, p.y]).collect();
    Ok(HostReply::payload(pod::encode_i16_pairs(&pairs)))
}

pub(crate) fn hit_cx_plane_geometry(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let cx = borrow_hit_cx(handle)?;
    let HitPlaneGeometryReq { elevation_m, translate, anchor } = decode_wire(req).map_err(abi_error)?;
    let anchor = to_translate_anchor_wire(anchor);
    let plane = cx.region.plane_geometry(elevation_m, [translate.x, translate.y], anchor);
    let pairs: Vec<[i16; 2]> = plane.iter().map(|p| [p.x, p.y]).collect();
    Ok(HostReply::payload(pod::encode_i16_pairs(&pairs)))
}

pub(crate) fn hit_cx_viewport_point(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let cx = borrow_hit_cx(handle)?;
    let HitPoint3Req { x, y, elevation_m } = decode_wire(req).map_err(abi_error)?;
    let p = cx.region.viewport_point(Point::new(x, y), elevation_m);
    HostReply::wire(&Some(WireVec2 { x: p.x, y: p.y }))
}

pub(crate) fn hit_cx_map_aligned_scale_at(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let cx = borrow_hit_cx(handle)?;
    let (x, y): (f64, f64) = decode_wire(req).map_err(abi_error)?;
    HostReply::wire(&cx.region.projector.map_aligned_scale_at(&Point::new(x, y)))
}

pub(crate) fn hit_cx_pitch_scaled_size(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let cx = borrow_hit_cx(handle)?;
    let HitPitchScaledSizeReq { size, point, elevation_m, pitch_scale, pitch_alignment } =
        decode_wire(req).map_err(abi_error)?;
    let val = cx.region.pitch_scaled_size(
        size,
        GeometryCoordinate::new(point.x, point.y),
        elevation_m,
        to_pitch_scale_type(pitch_scale),
        to_alignment_type(pitch_alignment),
    );
    HostReply::wire(&val)
}

pub(crate) fn hit_cx_shows(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let cx = borrow_hit_cx(handle)?;
    let HitPoint3Req { x, y, elevation_m } = decode_wire(req).map_err(abi_error)?;
    HostReply::wire(&BoolReply { value: cx.region.shows(Point::new(x, y), elevation_m) })
}

// ---------------------------------------------------------------------------
// FrameQueryCx host calls
// ---------------------------------------------------------------------------

pub(crate) fn frame_query_cx_info(handle: u64) -> Result<HostReply, Error> {
    let cx = borrow_frame_query_cx(handle)?;
    let evaluated_handle = push_borrowed(BorrowedEntry::EvaluatedLayer(core::ptr::from_ref(cx.evaluated)))?;
    let view_handle = push_borrowed(BorrowedEntry::View(core::ptr::from_ref(cx.query.view())))?;
    let has_ground = cx.query.ground(mln_engine::tile::UnwrappedTileID::new(0, 0, 0)).is_some();
    HostReply::wire(&FrameQueryCxInfoReply {
        evaluated_handle,
        view_handle,
        has_ground,
        geometry: cx.screen_geometry.clone(),
    })
}

pub(crate) fn frame_query_cx_ground_height(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let cx = borrow_frame_query_cx(handle)?;
    let GroundHeightF32Req { tile_id, x, y } = decode_wire(req).map_err(abi_error)?;
    let tile = unwrapped_tile_id(tile_id)?;
    let height = cx.query.ground(tile).map_or(0.0, |g| g.height(Vec2::new(x, y)));
    HostReply::wire(&height)
}

pub(crate) fn frame_query_cx_ground_visibility(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let cx = borrow_frame_query_cx(handle)?;
    let GroundVisibilityReq { tile_id, x, y, elevation_m } = decode_wire(req).map_err(abi_error)?;
    let tile = unwrapped_tile_id(tile_id)?;
    let vis = cx.query.ground(tile).map_or(1.0, |g| g.visibility(cx.query.view(), Point::new(x, y), elevation_m));
    HostReply::wire(&vis)
}

pub(crate) fn frame_query_cx_push_feature_json(handle: u64, payload: &[u8]) -> Result<HostReply, Error> {
    let cx = borrow_frame_query_cx(handle)?;
    let json =
        core::str::from_utf8(payload).map_err(|_| Error::invalid_argument("geojson_feature must be valid UTF-8"))?;
    let parsed: GeoJson =
        serde_json::from_str(json).map_err(|e| Error::invalid_argument(format!("invalid GeoJSON: {e}")))?;
    let GeoJson::Feature(feat) = parsed else {
        return Err(Error::invalid_argument("geojson_feature must be a GeoJSON Feature object"));
    };
    let mut features = mln_style::feature::geojson::features(GeoJson::Feature(feat))
        .map_err(|e| Error::invalid_argument(format!("invalid GeoJSON feature: {e}")))?;
    if let Some(converted) = features.pop() {
        cx.hits.push(Feature::from(converted));
    }
    Ok(HostReply::empty())
}

pub(crate) fn frame_query_cx_push_point_feature(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let cx = borrow_frame_query_cx(handle)?;
    let pos: WireLatLng = decode_wire(req).map_err(abi_error)?;
    let ll = LatLng::new(pos.latitude, pos.longitude).map_err(|e| Error::invalid_argument(e.to_string()))?;
    let point = geo_types::Point::new(ll.longitude(), ll.latitude());
    cx.hits.push(Feature { geometry: Some(point.into()), ..Feature::default() });
    Ok(HostReply::empty())
}
