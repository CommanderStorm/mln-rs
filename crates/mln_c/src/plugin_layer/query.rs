//! Rendered-feature query host calls (`hit` and `hit_frame`) for plugin layers.

use core::ffi::c_char;

use geojson::GeoJson;
use glam::Vec2;
use mln_engine::layer::QueryRegion;
use mln_engine::layer::dynamic::{DynamicFrameQuery, DynamicLayerValues};
use mln_engine::query::translate_query_geometry;
use mln_engine::tile::feature::Feature;
use mln_style::error::ErrorKind;
use mln_style::expression::EvaluationContext;
use mln_style::feature::{FeatureState, GeometryCollection, GeometryCoordinate, GeometryTileFeature};
use mln_style::geometry::Point;
use mln_style::layer::dynamic::DynamicDefault;
use mln_style::types::{AlignmentType, CirclePitchScaleType};

use crate::abi::write_sized;
use crate::error::Error;
use crate::generated::types::{
    MLN_PLUGIN_ALIGNMENT_MAP, MLN_PLUGIN_ALIGNMENT_VIEWPORT, mln_buffer_view, mln_lat_lng, mln_plugin_alignment,
    mln_plugin_color, mln_plugin_evaluated_layer, mln_plugin_frame_query_cx, mln_plugin_hit_cx, mln_plugin_hit_info,
    mln_plugin_point_i16, mln_plugin_vec2, mln_plugin_view, mln_screen_point, mln_status, mln_tile_id,
};
use crate::plugin_layer::context::{CEvaluatedLayer, CView};
use crate::plugin_layer::{
    from_color, from_unwrapped_tile_id, status_call, to_translate_anchor, unwrapped_tile_id, value_call,
};
use crate::{buffer, geo};

// ---------------------------------------------------------------------------
// Opaque wrapper types
// ---------------------------------------------------------------------------

pub(crate) struct CHitCx<'a> {
    evaluated: CEvaluatedLayer<'a>,
    view: CView<'a>,
    region: &'a QueryRegion<'a>,
    feature: &'a dyn GeometryTileFeature,
    feature_state: &'a FeatureState,
    query_geometry: Vec<mln_plugin_point_i16>,
    screen_geometry: Vec<mln_screen_point>,
    feature_rings: Vec<Vec<mln_plugin_point_i16>>,
}

impl<'a> CHitCx<'a> {
    pub(crate) fn new(
        values: &'a DynamicLayerValues,
        region: &'a QueryRegion<'a>,
        feature: &'a dyn GeometryTileFeature,
        geometry: &'a GeometryCollection,
        feature_state: &'a FeatureState,
    ) -> Self {
        let query_geometry = region.geometry.iter().map(|p| mln_plugin_point_i16 { x: p.x, y: p.y }).collect();
        let screen_geometry = region.screen.iter().map(|p| mln_screen_point { x: p.x, y: p.y }).collect();
        let feature_rings = geometry
            .iter()
            .map(|ring| ring.iter().map(|p| mln_plugin_point_i16 { x: p.x, y: p.y }).collect())
            .collect();
        Self {
            evaluated: CEvaluatedLayer { inner: values.evaluated.as_ref() },
            view: CView { inner: region.view },
            region,
            feature,
            feature_state,
            query_geometry,
            screen_geometry,
            feature_rings,
        }
    }

    fn eval_context(&self) -> EvaluationContext<'_> {
        EvaluationContext::with_zoom_feature_state(
            self.region.view.zoom(),
            Some(self.feature),
            Some(self.feature_state),
        )
    }
}

pub(crate) struct CFrameQueryCx<'a> {
    evaluated: CEvaluatedLayer<'a>,
    view: CView<'a>,
    query: &'a DynamicFrameQuery<'a>,
    screen_geometry: Vec<mln_screen_point>,
    hits: &'a mut Vec<Feature>,
}

impl<'a> CFrameQueryCx<'a> {
    pub(crate) fn new(query: &'a DynamicFrameQuery<'a>, hits: &'a mut Vec<Feature>) -> Self {
        let screen_geometry = query.geometry().iter().map(|p| mln_screen_point { x: p.x, y: p.y }).collect();
        Self {
            evaluated: CEvaluatedLayer { inner: query.values().evaluated.as_ref() },
            view: CView { inner: query.view() },
            query,
            screen_geometry,
            hits,
        }
    }
}

fn to_alignment_type(a: mln_plugin_alignment) -> Result<AlignmentType, Error> {
    match a {
        MLN_PLUGIN_ALIGNMENT_MAP => Ok(AlignmentType::Map),
        MLN_PLUGIN_ALIGNMENT_VIEWPORT => Ok(AlignmentType::Viewport),
        other => Err(Error::invalid_argument(format!("unknown mln_plugin_alignment {other}"))),
    }
}

fn to_pitch_scale_type(a: mln_plugin_alignment) -> Result<CirclePitchScaleType, Error> {
    match a {
        MLN_PLUGIN_ALIGNMENT_MAP => Ok(CirclePitchScaleType::Map),
        MLN_PLUGIN_ALIGNMENT_VIEWPORT => Ok(CirclePitchScaleType::Viewport),
        other => Err(Error::invalid_argument(format!("unknown mln_plugin_alignment {other}"))),
    }
}

// ---------------------------------------------------------------------------
// Tiled hit context host calls
// ---------------------------------------------------------------------------

/// `mln_plugin_hit_cx_info()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_hit_cx_info(
    cx: *const mln_plugin_hit_cx,
    out_info: *mut mln_plugin_hit_info,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { cx.cast::<CHitCx<'_>>().as_ref() }
            .ok_or_else(|| Error::invalid_argument("cx must not be null"))?;
        let info = mln_plugin_hit_info {
            size: size_of::<mln_plugin_hit_info>() as u32,
            tile_id: from_unwrapped_tile_id(*cx.region.projector.tile_id()),
            pixels_to_tile_units: cx.region.pixels_to_tile_units,
            has_ground: cx.region.ground.is_some(),
            query_geometry: if cx.query_geometry.is_empty() { core::ptr::null() } else { cx.query_geometry.as_ptr() },
            query_geometry_count: cx.query_geometry.len(),
            screen_geometry: if cx.screen_geometry.is_empty() {
                core::ptr::null()
            } else {
                cx.screen_geometry.as_ptr()
            },
            screen_geometry_count: cx.screen_geometry.len(),
            feature_ring_count: cx.feature_rings.len(),
        };
        // SAFETY: caller's contract.
        unsafe { write_sized(out_info, &info) }
    })
}

/// `mln_plugin_hit_cx_evaluated()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_hit_cx_evaluated(
    cx: *const mln_plugin_hit_cx,
) -> *const mln_plugin_evaluated_layer {
    value_call(core::ptr::null(), || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CHitCx<'_>>().as_ref() }) else {
            return core::ptr::null();
        };
        (&raw const cx.evaluated).cast()
    })
}

/// `mln_plugin_hit_cx_view()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_hit_cx_view(cx: *const mln_plugin_hit_cx) -> *const mln_plugin_view {
    value_call(core::ptr::null(), || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CHitCx<'_>>().as_ref() }) else {
            return core::ptr::null();
        };
        (&raw const cx.view).cast()
    })
}

/// `mln_plugin_hit_cx_feature_ring()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_hit_cx_feature_ring(
    cx: *const mln_plugin_hit_cx,
    ring_index: usize,
    out_points: *mut *const mln_plugin_point_i16,
    out_point_count: *mut usize,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { cx.cast::<CHitCx<'_>>().as_ref() }
            .ok_or_else(|| Error::invalid_argument("cx must not be null"))?;
        if out_points.is_null() || out_point_count.is_null() {
            return Err(Error::invalid_argument("out_points and out_point_count must not be null"));
        }
        let ring = cx
            .feature_rings
            .get(ring_index)
            .ok_or_else(|| Error::new(ErrorKind::NotFound, "ring_index out of range"))?;
        // SAFETY: non-null and caller's contract.
        unsafe {
            out_points.write(if ring.is_empty() { core::ptr::null() } else { ring.as_ptr() });
            out_point_count.write(ring.len());
        }
        Ok(())
    })
}

/// `mln_plugin_hit_cx_eval_paint_f32()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_hit_cx_eval_paint_f32(
    cx: *const mln_plugin_hit_cx,
    paint_slot: u32,
    out_value: *mut f32,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { cx.cast::<CHitCx<'_>>().as_ref() }
            .ok_or_else(|| Error::invalid_argument("cx must not be null"))?;
        if out_value.is_null() {
            return Err(Error::invalid_argument("out_value must not be null"));
        }
        let eval_cx = cx.eval_context();
        let val = cx
            .evaluated
            .inner
            .paint
            .get(paint_slot as usize)
            .and_then(|v| v.evaluate_float(&eval_cx))
            .ok_or_else(|| Error::invalid_argument(format!("paint slot {paint_slot} is not a float property")))?;
        // SAFETY: non-null and caller's contract.
        unsafe { out_value.write(val) };
        Ok(())
    })
}

/// `mln_plugin_hit_cx_eval_paint_bool()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_hit_cx_eval_paint_bool(
    cx: *const mln_plugin_hit_cx,
    paint_slot: u32,
    out_value: *mut bool,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { cx.cast::<CHitCx<'_>>().as_ref() }
            .ok_or_else(|| Error::invalid_argument("cx must not be null"))?;
        if out_value.is_null() {
            return Err(Error::invalid_argument("out_value must not be null"));
        }
        let eval_cx = cx.eval_context();
        let val = cx
            .evaluated
            .inner
            .paint
            .get(paint_slot as usize)
            .and_then(|v| v.evaluate_bool(&eval_cx))
            .ok_or_else(|| Error::invalid_argument(format!("paint slot {paint_slot} is not a bool property")))?;
        // SAFETY: non-null and caller's contract.
        unsafe { out_value.write(val) };
        Ok(())
    })
}

/// `mln_plugin_hit_cx_eval_paint_color()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_hit_cx_eval_paint_color(
    cx: *const mln_plugin_hit_cx,
    paint_slot: u32,
    out_value: *mut mln_plugin_color,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { cx.cast::<CHitCx<'_>>().as_ref() }
            .ok_or_else(|| Error::invalid_argument("cx must not be null"))?;
        if out_value.is_null() {
            return Err(Error::invalid_argument("out_value must not be null"));
        }
        let eval_cx = cx.eval_context();
        let val = cx
            .evaluated
            .inner
            .paint
            .get(paint_slot as usize)
            .and_then(|v| v.evaluate_color(&eval_cx))
            .ok_or_else(|| Error::invalid_argument(format!("paint slot {paint_slot} is not a color property")))?;
        // SAFETY: non-null and caller's contract.
        unsafe { out_value.write(from_color(val)) };
        Ok(())
    })
}

/// `mln_plugin_hit_cx_eval_paint_vec2()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_hit_cx_eval_paint_vec2(
    cx: *const mln_plugin_hit_cx,
    paint_slot: u32,
    out_value: *mut mln_plugin_vec2,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { cx.cast::<CHitCx<'_>>().as_ref() }
            .ok_or_else(|| Error::invalid_argument("cx must not be null"))?;
        if out_value.is_null() {
            return Err(Error::invalid_argument("out_value must not be null"));
        }
        let eval_cx = cx.eval_context();
        let [x, y] = cx
            .evaluated
            .inner
            .paint
            .get(paint_slot as usize)
            .and_then(|v| v.evaluate_vec2(&eval_cx))
            .ok_or_else(|| Error::invalid_argument(format!("paint slot {paint_slot} is not a vec2 property")))?;
        // SAFETY: non-null and caller's contract.
        unsafe { out_value.write(mln_plugin_vec2 { x, y }) };
        Ok(())
    })
}

/// `mln_plugin_hit_cx_eval_paint_enum()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_hit_cx_eval_paint_enum(
    cx: *const mln_plugin_hit_cx,
    paint_slot: u32,
    out_index: *mut u32,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { cx.cast::<CHitCx<'_>>().as_ref() }
            .ok_or_else(|| Error::invalid_argument("cx must not be null"))?;
        if out_index.is_null() {
            return Err(Error::invalid_argument("out_index must not be null"));
        }
        let slot = paint_slot as usize;
        let desc = cx
            .evaluated
            .inner
            .style
            .dynamic_type()
            .paint_property(slot)
            .ok_or_else(|| Error::invalid_argument(format!("paint slot {paint_slot} out of range")))?;
        let DynamicDefault::Enum { variants, default } = &desc.default else {
            return Err(Error::invalid_argument(format!("paint slot {paint_slot} is not an enum property")));
        };
        let eval_cx = cx.eval_context();
        let idx = cx
            .evaluated
            .inner
            .paint
            .get(slot)
            .and_then(|v| v.evaluate_enum_index(&eval_cx, variants, *default))
            .ok_or_else(|| Error::invalid_argument(format!("paint slot {paint_slot} is not an enum property")))?;
        // SAFETY: non-null and caller's contract.
        unsafe { out_index.write(idx) };
        Ok(())
    })
}

/// `mln_plugin_hit_cx_eval_paint_string()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_hit_cx_eval_paint_string(
    cx: *const mln_plugin_hit_cx,
    paint_slot: u32,
    out_text: *mut c_char,
    capacity: usize,
    out_length: *mut usize,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { cx.cast::<CHitCx<'_>>().as_ref() }
            .ok_or_else(|| Error::invalid_argument("cx must not be null"))?;
        let eval_cx = cx.eval_context();
        let text =
            cx.evaluated.inner.paint.get(paint_slot as usize).and_then(|v| v.evaluate_string(&eval_cx)).ok_or_else(
                || Error::invalid_argument(format!("paint slot {paint_slot} is not a string/enum property")),
            )?;
        // SAFETY: caller's contract.
        unsafe { buffer::write_text(&text, out_text, capacity, out_length, ("out_text", "out_length")) }
    })
}

/// `mln_plugin_hit_cx_ground_height()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_hit_cx_ground_height(
    cx: *const mln_plugin_hit_cx,
    point: mln_plugin_point_i16,
) -> f64 {
    value_call(0.0, || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CHitCx<'_>>().as_ref() }) else {
            return 0.0;
        };
        cx.region.ground_height(GeometryCoordinate::new(point.x, point.y))
    })
}

/// `mln_plugin_hit_cx_translated_query_geometry()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_hit_cx_translated_query_geometry(
    cx: *const mln_plugin_hit_cx,
    translate_x: f32,
    translate_y: f32,
    anchor: mln_plugin_alignment,
    out_points: *mut mln_plugin_point_i16,
    capacity: usize,
    out_count: *mut usize,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { cx.cast::<CHitCx<'_>>().as_ref() }
            .ok_or_else(|| Error::invalid_argument("cx must not be null"))?;
        if out_count.is_null() {
            return Err(Error::invalid_argument("out_count must not be null"));
        }
        if out_points.is_null() && capacity != 0 {
            return Err(Error::invalid_argument("out_points is null with a nonzero capacity"));
        }
        let anchor = to_translate_anchor(anchor)?;
        let bearing = cx.region.view.angle() as f32;
        let translated = translate_query_geometry(
            cx.region.geometry,
            [translate_x, translate_y],
            anchor,
            bearing,
            cx.region.pixels_to_tile_units,
        );
        let src = translated.as_deref().unwrap_or(cx.region.geometry);
        // SAFETY: non-null and caller's contract.
        unsafe { out_count.write(src.len()) };
        if !out_points.is_null() && capacity >= src.len() {
            for (i, p) in src.iter().enumerate() {
                // SAFETY: non-null and i < src.len() <= capacity.
                unsafe { out_points.add(i).write(mln_plugin_point_i16 { x: p.x, y: p.y }) };
            }
        }
        Ok(())
    })
}

/// `mln_plugin_hit_cx_plane_geometry()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_hit_cx_plane_geometry(
    cx: *const mln_plugin_hit_cx,
    elevation_m: f64,
    translate_x: f32,
    translate_y: f32,
    anchor: mln_plugin_alignment,
    out_points: *mut mln_plugin_point_i16,
    capacity: usize,
    out_count: *mut usize,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { cx.cast::<CHitCx<'_>>().as_ref() }
            .ok_or_else(|| Error::invalid_argument("cx must not be null"))?;
        if out_count.is_null() {
            return Err(Error::invalid_argument("out_count must not be null"));
        }
        if out_points.is_null() && capacity != 0 {
            return Err(Error::invalid_argument("out_points is null with a nonzero capacity"));
        }
        let anchor = to_translate_anchor(anchor)?;
        let plane = cx.region.plane_geometry(elevation_m, [translate_x, translate_y], anchor);
        // SAFETY: non-null and caller's contract.
        unsafe { out_count.write(plane.len()) };
        if !out_points.is_null() && capacity >= plane.len() {
            for (i, p) in plane.iter().enumerate() {
                // SAFETY: non-null and i < plane.len() <= capacity.
                unsafe { out_points.add(i).write(mln_plugin_point_i16 { x: p.x, y: p.y }) };
            }
        }
        Ok(())
    })
}

/// `mln_plugin_hit_cx_viewport_point()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_hit_cx_viewport_point(
    cx: *const mln_plugin_hit_cx,
    x: f64,
    y: f64,
    elevation_m: f64,
    out_x: *mut f32,
    out_y: *mut f32,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { cx.cast::<CHitCx<'_>>().as_ref() }
            .ok_or_else(|| Error::invalid_argument("cx must not be null"))?;
        if out_x.is_null() || out_y.is_null() {
            return Err(Error::invalid_argument("out_x and out_y must not be null"));
        }
        let p = cx.region.viewport_point(Point::new(x, y), elevation_m);
        // SAFETY: non-null and caller's contract.
        unsafe {
            out_x.write(p.x);
            out_y.write(p.y);
        }
        Ok(())
    })
}

/// `mln_plugin_hit_cx_map_aligned_scale_at()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_hit_cx_map_aligned_scale_at(
    cx: *const mln_plugin_hit_cx,
    x: f64,
    y: f64,
) -> f64 {
    value_call(1.0, || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CHitCx<'_>>().as_ref() }) else {
            return 1.0;
        };
        cx.region.projector.map_aligned_scale_at(&Point::new(x, y))
    })
}

/// `mln_plugin_hit_cx_pitch_scaled_size()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_hit_cx_pitch_scaled_size(
    cx: *const mln_plugin_hit_cx,
    size: f32,
    point: mln_plugin_point_i16,
    elevation_m: f64,
    pitch_scale: mln_plugin_alignment,
    pitch_alignment: mln_plugin_alignment,
) -> f32 {
    value_call(size, || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CHitCx<'_>>().as_ref() }) else {
            return size;
        };
        let Ok(scale) = to_pitch_scale_type(pitch_scale) else {
            return size;
        };
        let Ok(align) = to_alignment_type(pitch_alignment) else {
            return size;
        };
        cx.region.pitch_scaled_size(size, GeometryCoordinate::new(point.x, point.y), elevation_m, scale, align)
    })
}

/// `mln_plugin_hit_cx_shows()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_hit_cx_shows(
    cx: *const mln_plugin_hit_cx,
    x: f64,
    y: f64,
    elevation_m: f64,
) -> bool {
    value_call(false, || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CHitCx<'_>>().as_ref() }) else {
            return false;
        };
        cx.region.shows(Point::new(x, y), elevation_m)
    })
}

// ---------------------------------------------------------------------------
// Frame query context host calls (hit_frame)
// ---------------------------------------------------------------------------

/// `mln_plugin_frame_query_cx_evaluated()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_frame_query_cx_evaluated(
    cx: *const mln_plugin_frame_query_cx,
) -> *const mln_plugin_evaluated_layer {
    value_call(core::ptr::null(), || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CFrameQueryCx<'_>>().as_ref() }) else {
            return core::ptr::null();
        };
        (&raw const cx.evaluated).cast()
    })
}

/// `mln_plugin_frame_query_cx_view()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_frame_query_cx_view(
    cx: *const mln_plugin_frame_query_cx,
) -> *const mln_plugin_view {
    value_call(core::ptr::null(), || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CFrameQueryCx<'_>>().as_ref() }) else {
            return core::ptr::null();
        };
        (&raw const cx.view).cast()
    })
}

/// `mln_plugin_frame_query_cx_geometry()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_frame_query_cx_geometry(
    cx: *const mln_plugin_frame_query_cx,
    out_points: *mut *const mln_screen_point,
    out_count: *mut usize,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { cx.cast::<CFrameQueryCx<'_>>().as_ref() }
            .ok_or_else(|| Error::invalid_argument("cx must not be null"))?;
        if out_points.is_null() || out_count.is_null() {
            return Err(Error::invalid_argument("out_points and out_count must not be null"));
        }
        // SAFETY: non-null and caller's contract.
        unsafe {
            out_points.write(if cx.screen_geometry.is_empty() {
                core::ptr::null()
            } else {
                cx.screen_geometry.as_ptr()
            });
            out_count.write(cx.screen_geometry.len());
        }
        Ok(())
    })
}

/// `mln_plugin_frame_query_cx_has_ground()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_frame_query_cx_has_ground(cx: *const mln_plugin_frame_query_cx) -> bool {
    value_call(false, || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CFrameQueryCx<'_>>().as_ref() }) else {
            return false;
        };
        cx.query.ground(mln_engine::tile::UnwrappedTileID::new(0, 0, 0)).is_some()
    })
}

/// `mln_plugin_frame_query_cx_ground_height()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_frame_query_cx_ground_height(
    cx: *const mln_plugin_frame_query_cx,
    tile_id: mln_tile_id,
    x: f32,
    y: f32,
) -> f32 {
    value_call(0.0, || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CFrameQueryCx<'_>>().as_ref() }) else {
            return 0.0;
        };
        let Ok(tile) = unwrapped_tile_id(tile_id) else {
            return 0.0;
        };
        cx.query.ground(tile).map_or(0.0, |g| g.height(Vec2::new(x, y)))
    })
}

/// `mln_plugin_frame_query_cx_ground_visibility()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_frame_query_cx_ground_visibility(
    cx: *const mln_plugin_frame_query_cx,
    tile_id: mln_tile_id,
    x: f64,
    y: f64,
    elevation_m: f64,
) -> f64 {
    value_call(1.0, || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CFrameQueryCx<'_>>().as_ref() }) else {
            return 1.0;
        };
        let Ok(tile) = unwrapped_tile_id(tile_id) else {
            return 1.0;
        };
        cx.query.ground(tile).map_or(1.0, |g| g.visibility(cx.query.view(), Point::new(x, y), elevation_m))
    })
}

/// `mln_plugin_frame_query_cx_push_feature_json()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_frame_query_cx_push_feature_json(
    cx: *mut mln_plugin_frame_query_cx,
    geojson_feature: mln_buffer_view,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { cx.cast::<CFrameQueryCx<'_>>().as_mut() }
            .ok_or_else(|| Error::invalid_argument("cx must not be null"))?;
        // SAFETY: caller's contract.
        let json = unsafe { buffer::text(geojson_feature, "geojson_feature") }?;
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
        Ok(())
    })
}

/// `mln_plugin_frame_query_cx_push_point_feature()`.
///
/// # Safety
///
/// `cx` is null or a valid borrowed pointer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_frame_query_cx_push_point_feature(
    cx: *mut mln_plugin_frame_query_cx,
    position: mln_lat_lng,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let cx = unsafe { cx.cast::<CFrameQueryCx<'_>>().as_mut() }
            .ok_or_else(|| Error::invalid_argument("cx must not be null"))?;
        let ll = geo::lat_lng(position)?;
        let point = geo_types::Point::new(ll.longitude(), ll.latitude());
        cx.hits.push(Feature { geometry: Some(point.into()), ..Feature::default() });
        Ok(())
    })
}
