//! `gesture.h`: a gesture recognizer that moves a map's camera.
//!
//! Each recognizer is an `mln_engine::gestures::GestureRecognizer` with the runtime
//! map it moves, behind a lock: calls run on the caller's thread, and the
//! camera moves they make go to the map as commands.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use ::mln_engine::camera::{MomentumDecay, MomentumDecayModel, MomentumEasing, MomentumSnap};
use mln_engine::geo::ScreenCoordinate;
use mln_engine::gestures::{
    AxisOptions, BoxZoomOptions, DeltaOptions, DragAction, DragOptions, Fling, GestureAnchor, GestureBehavior,
    GestureEvent, GestureMetrics, GestureOptions, GestureRecognizer, Input, Modes, NextTick, Notch, PinchOptions,
    PointerFlags, PointerKind, TapDragOptions, TapZoomOptions,
};
use parking_lot::Mutex;

use crate::abi::{self, Fields};
use crate::camera::{duration, is_duration_ms};
use crate::error::Error;
use crate::generated::types::{
    MLN_GESTURE_ANCHOR_CAMERA_CENTER, MLN_GESTURE_ANCHOR_FOCAL_POINT, MLN_GESTURE_AXIS_BEARING,
    MLN_GESTURE_AXIS_OPTION_ENABLED, MLN_GESTURE_AXIS_OPTION_GLIDES, MLN_GESTURE_AXIS_OPTION_MOMENTUM,
    MLN_GESTURE_AXIS_OPTION_NOTCHES, MLN_GESTURE_AXIS_OPTION_SNAP, MLN_GESTURE_AXIS_OPTION_SNAPS,
    MLN_GESTURE_AXIS_PITCH, MLN_GESTURE_AXIS_ZOOM, MLN_GESTURE_BOX_ZOOM_OPTION_DURATION_MS,
    MLN_GESTURE_BOX_ZOOM_OPTION_ENABLED, MLN_GESTURE_DELTA_OPTION_IDLE_MS, MLN_GESTURE_DELTA_OPTION_MAX_STEP_ZOOM,
    MLN_GESTURE_DELTA_OPTION_STEP_DURATION_MS, MLN_GESTURE_DRAG_BOX_ZOOM, MLN_GESTURE_DRAG_NONE,
    MLN_GESTURE_DRAG_OPTION_PAN, MLN_GESTURE_DRAG_OPTION_ROTATE_ANCHOR, MLN_GESTURE_DRAG_OPTION_ROTATE_BEARING_PER_PX,
    MLN_GESTURE_DRAG_OPTION_ROTATE_PITCH_PER_PX, MLN_GESTURE_DRAG_PAN, MLN_GESTURE_DRAG_ROTATE,
    MLN_GESTURE_EVENT_DOUBLE_TAP, MLN_GESTURE_EVENT_LONG_PRESS, MLN_GESTURE_EVENT_NOTCH, MLN_GESTURE_EVENT_SINGLE_TAP,
    MLN_GESTURE_EVENT_TAP, MLN_GESTURE_EVENT_TWO_FINGER_TAP, MLN_GESTURE_INPUT_DELTA, MLN_GESTURE_INPUT_DELTA_CANCEL,
    MLN_GESTURE_INPUT_DELTA_END, MLN_GESTURE_INPUT_MODES, MLN_GESTURE_INPUT_POINTER_CANCEL,
    MLN_GESTURE_INPUT_POINTER_DOWN, MLN_GESTURE_INPUT_POINTER_MOVE, MLN_GESTURE_INPUT_POINTER_UP,
    MLN_GESTURE_METRIC_DOUBLE_TAP_INTERVAL_MS, MLN_GESTURE_METRIC_DOUBLE_TAP_SLOP, MLN_GESTURE_METRIC_LONG_PRESS_MS,
    MLN_GESTURE_METRIC_PINCH_PITCH_SLOP, MLN_GESTURE_METRIC_PINCH_ROTATE_THRESHOLD,
    MLN_GESTURE_METRIC_PINCH_ZOOM_THRESHOLD, MLN_GESTURE_METRIC_POINTER_SLOP, MLN_GESTURE_METRIC_TOUCH_SLOP,
    MLN_GESTURE_MODE_BOX_ZOOM, MLN_GESTURE_MODE_ROTATE, MLN_GESTURE_MODE_ZOOM_OUT, MLN_GESTURE_NEXT_TICK_AT,
    MLN_GESTURE_NEXT_TICK_FRAME, MLN_GESTURE_NEXT_TICK_NONE, MLN_GESTURE_PAN_OPTION_ENABLED,
    MLN_GESTURE_PAN_OPTION_GLIDES, MLN_GESTURE_PAN_OPTION_MOMENTUM, MLN_GESTURE_PINCH_OPTION_PAN,
    MLN_GESTURE_PINCH_OPTION_PITCH, MLN_GESTURE_PINCH_OPTION_PITCH_PER_PX, MLN_GESTURE_PINCH_OPTION_ROTATE,
    MLN_GESTURE_PINCH_OPTION_ROTATE_ANCHOR, MLN_GESTURE_PINCH_OPTION_ROTATE_DURING_ZOOM, MLN_GESTURE_PINCH_OPTION_ZOOM,
    MLN_GESTURE_PINCH_OPTION_ZOOM_ANCHOR, MLN_GESTURE_POINTER_ALLOW_PINCH, MLN_GESTURE_POINTER_ALLOW_TAP_DRAG,
    MLN_GESTURE_POINTER_ZOOM_OUT, MLN_GESTURE_RESULT_EVENT_CAPACITY, MLN_GESTURE_TAP_DRAG_OPTION_ANCHOR,
    MLN_GESTURE_TAP_DRAG_OPTION_ENABLED, MLN_GESTURE_TAP_DRAG_OPTION_ZOOM_PER_PX, MLN_GESTURE_TAP_ZOOM_OPTION_ANCHOR,
    MLN_GESTURE_TAP_ZOOM_OPTION_ENABLED, MLN_GESTURE_TAP_ZOOM_OPTION_ZOOM_LEVELS, MLN_MOMENTUM_DECAY_DURATION_EXPONENT,
    MLN_MOMENTUM_DECAY_DURATION_MS, MLN_MOMENTUM_DECAY_EASING, MLN_MOMENTUM_DECAY_HALF_LIFE_MS,
    MLN_MOMENTUM_DECAY_MAX_DISTANCE, MLN_MOMENTUM_DECAY_MAX_SPEED, MLN_MOMENTUM_DECAY_MIN_SPEED,
    MLN_MOMENTUM_DECAY_MODEL, MLN_MOMENTUM_DECAY_MODEL_CURVE, MLN_MOMENTUM_DECAY_MODEL_FRICTION,
    MLN_MOMENTUM_DECAY_REFERENCE_SPEED, MLN_MOMENTUM_DECAY_STOP_SPEED, MLN_MOMENTUM_SNAP_DURATION_MS,
    MLN_MOMENTUM_SNAP_OFFSET, MLN_MOMENTUM_SNAP_SPACING, MLN_MOMENTUM_SNAP_TOLERANCE, MLN_POINTER_KIND_MOUSE,
    MLN_POINTER_KIND_PEN, MLN_POINTER_KIND_TOUCH, mln_diagnostic, mln_gesture_anchor, mln_gesture_axis_options,
    mln_gesture_behavior_options, mln_gesture_box_zoom_options, mln_gesture_delta_options, mln_gesture_drag_options,
    mln_gesture_event, mln_gesture_event_data, mln_gesture_input, mln_gesture_metrics, mln_gesture_notch,
    mln_gesture_notch_event, mln_gesture_options, mln_gesture_pan_options, mln_gesture_pinch_options,
    mln_gesture_recognizer, mln_gesture_result, mln_gesture_tap, mln_gesture_tap_drag_options,
    mln_gesture_tap_zoom_options, mln_map, mln_momentum_decay, mln_momentum_snap, mln_screen_box, mln_status,
};
use crate::handles::{self, HandleKind, HandleTable};
use crate::{geo, map};

abi::versioned!(mln_gesture_options, mln_gesture_input, mln_gesture_result);

/// A recognizer, the map it moves, and the events that a call couldn't fit
/// in its result, which the next one reports first.
struct Recognizer {
    gestures: GestureRecognizer<::mln_runtime::Map>,
    events: VecDeque<GestureEvent>,
}

static RECOGNIZERS: HandleTable<Mutex<Recognizer>> = HandleTable::new(HandleKind::GestureRecognizer);

// MARK: - Options

fn anchor(value: mln_gesture_anchor, name: &str) -> Result<GestureAnchor, Error> {
    let range = MLN_GESTURE_ANCHOR_FOCAL_POINT..=MLN_GESTURE_ANCHOR_CAMERA_CENTER;
    match abi::enum_value(value, range, name)? {
        MLN_GESTURE_ANCHOR_CAMERA_CENTER => Ok(GestureAnchor::CameraCenter),
        _ => Ok(GestureAnchor::FocalPoint),
    }
}

fn duration_field(ms: f64, name: &str) -> Result<Duration, Error> {
    if !is_duration_ms(ms) {
        return Err(Error::invalid_argument(format!("{name} needs a duration in the native range")));
    }
    Ok(duration(ms))
}

fn positive_duration_field(ms: f64, name: &str) -> Result<Duration, Error> {
    if !(ms.is_finite() && ms > 0.0 && is_duration_ms(ms)) {
        return Err(Error::invalid_argument(format!("{name} needs a positive duration in the native range")));
    }
    Ok(duration(ms))
}

/// `options` over `current`, checked.
///
/// # Safety
///
/// `options` points to a readable `mln_gesture_options` whose sub-struct
/// `fields` masks and each mask-selected member (including any axis `notches`
/// pointer and `notch_count`) are initialized.
unsafe fn options(options: *const mln_gesture_options, current: &GestureOptions) -> Result<GestureOptions, Error> {
    let mut next = current.clone();
    // SAFETY: `options` points to an initialized-by-mask `mln_gesture_options`.
    unsafe {
        let axes = &raw const (*options).axes;
        pan(&raw const (*axes).pan, &mut next)?;
        let parts = [
            (&raw const (*axes).zoom, &mut next.axes.zoom, MomentumDecay::ZOOM, MomentumSnap::ZOOM, "zoom"),
            (
                &raw const (*axes).bearing,
                &mut next.axes.bearing,
                MomentumDecay::BEARING,
                MomentumSnap::BEARING,
                "bearing",
            ),
            (&raw const (*axes).pitch, &mut next.axes.pitch, MomentumDecay::PITCH, MomentumSnap::PITCH, "pitch"),
        ];
        for (options, part, decay, snap, name) in parts {
            axis(options, part, decay, snap, name)?;
        }
        behavior(&raw const (*options).gestures, &mut next.gestures)?;
        metrics(&raw const (*options).metrics, &mut next.metrics)?;
    }
    next.validate().map_err(|error| Error::invalid_argument(error.to_string()))?;
    Ok(next)
}

/// # Safety
///
/// `options` points to a readable `mln_gesture_pan_options` whose `fields` and
/// every member selected by `fields` are initialized.
unsafe fn pan(options: *const mln_gesture_pan_options, next: &mut GestureOptions) -> Result<(), Error> {
    // SAFETY: `options.fields` is initialized.
    let raw_fields = unsafe { (*options).fields };
    let fields = Fields::new(
        raw_fields,
        MLN_GESTURE_PAN_OPTION_ENABLED | MLN_GESTURE_PAN_OPTION_GLIDES | MLN_GESTURE_PAN_OPTION_MOMENTUM,
        "mln_gesture_pan_options.fields",
    )?;
    // SAFETY: each read is guarded by its field bit.
    unsafe {
        if let Some(enabled) = fields.read(MLN_GESTURE_PAN_OPTION_ENABLED, &raw const (*options).enabled) {
            next.axes.pan.enabled = enabled;
        }
        next.axes.pan.momentum = glide(
            next.axes.pan.momentum,
            fields.read(MLN_GESTURE_PAN_OPTION_GLIDES, &raw const (*options).glides),
            fields.has(MLN_GESTURE_PAN_OPTION_MOMENTUM).then(|| &raw const (*options).momentum),
            MomentumDecay::PAN,
            "pan",
        )?;
    }
    Ok(())
}

/// # Safety
///
/// `options` points to a readable `mln_gesture_axis_options` whose `fields` and
/// every member selected by `fields` are initialized; when
/// `MLN_GESTURE_AXIS_OPTION_NOTCHES` is set, `notches` is null or points to
/// `notch_count` notches.
unsafe fn axis(
    options: *const mln_gesture_axis_options,
    part: &mut AxisOptions,
    default_decay: MomentumDecay,
    default_snap: MomentumSnap,
    name: &str,
) -> Result<(), Error> {
    // SAFETY: `options.fields` is initialized.
    let raw_fields = unsafe { (*options).fields };
    let fields = Fields::new(
        raw_fields,
        MLN_GESTURE_AXIS_OPTION_ENABLED
            | MLN_GESTURE_AXIS_OPTION_GLIDES
            | MLN_GESTURE_AXIS_OPTION_MOMENTUM
            | MLN_GESTURE_AXIS_OPTION_SNAPS
            | MLN_GESTURE_AXIS_OPTION_SNAP
            | MLN_GESTURE_AXIS_OPTION_NOTCHES,
        "mln_gesture_axis_options.fields",
    )?;
    // SAFETY: each read is guarded by its field bit.
    unsafe {
        if let Some(enabled) = fields.read(MLN_GESTURE_AXIS_OPTION_ENABLED, &raw const (*options).enabled) {
            part.enabled = enabled;
        }
        part.momentum = glide(
            part.momentum,
            fields.read(MLN_GESTURE_AXIS_OPTION_GLIDES, &raw const (*options).glides),
            fields.has(MLN_GESTURE_AXIS_OPTION_MOMENTUM).then(|| &raw const (*options).momentum),
            default_decay,
            name,
        )?;
        let snaps = fields.read(MLN_GESTURE_AXIS_OPTION_SNAPS, &raw const (*options).snaps);
        let snap = if fields.has(MLN_GESTURE_AXIS_OPTION_SNAP) {
            Some(snap(&raw const (*options).snap, part.snap.unwrap_or(default_snap)))
        } else {
            None
        };
        part.snap = match (snaps, snap) {
            (Some(false), _) => None,
            (_, Some(snap)) => Some(snap?),
            (Some(true), None) => Some(part.snap.unwrap_or(default_snap)),
            (None, None) => part.snap,
        };
        if fields.has(MLN_GESTURE_AXIS_OPTION_NOTCHES) {
            let notches_ptr = (*options).notches;
            let notch_count = (*options).notch_count;
            if notches_ptr.is_null() && notch_count != 0 {
                return Err(Error::invalid_argument(format!("the notches of {name} must not be null")));
            }
            let notches: &[mln_gesture_notch] =
                if notch_count == 0 { &[] } else { core::slice::from_raw_parts(notches_ptr, notch_count) };
            part.notches = notches
                .iter()
                .map(|notch| Notch { spacing: notch.spacing, offset: notch.offset, kind: notch.kind })
                .collect();
        }
    }
    Ok(())
}

/// # Safety
///
/// `options` points to a readable `mln_gesture_behavior_options` whose nested
/// `fields` and mask-selected members are initialized.
unsafe fn behavior(options: *const mln_gesture_behavior_options, next: &mut GestureBehavior) -> Result<(), Error> {
    // SAFETY: the caller's contract covers each nested sub-struct.
    unsafe {
        drag(&raw const (*options).drag, &mut next.drag)?;
        pinch(&raw const (*options).pinch, &mut next.pinch)?;
        tap_drag(&raw const (*options).tap_drag, &mut next.tap_drag)?;
        tap_zoom(&raw const (*options).double_tap, &mut next.double_tap, "double_tap")?;
        tap_zoom(&raw const (*options).two_finger_tap, &mut next.two_finger_tap, "two_finger_tap")?;
        box_zoom(&raw const (*options).box_zoom, &mut next.box_zoom)?;
        deltas(&raw const (*options).deltas, &mut next.deltas)?;
    }
    Ok(())
}

/// # Safety
///
/// `options` points to a readable `mln_gesture_drag_options` whose `fields` and
/// mask-selected members are initialized.
unsafe fn drag(options: *const mln_gesture_drag_options, next: &mut DragOptions) -> Result<(), Error> {
    // SAFETY: `options.fields` is initialized.
    let raw_fields = unsafe { (*options).fields };
    let fields = Fields::new(
        raw_fields,
        MLN_GESTURE_DRAG_OPTION_PAN
            | MLN_GESTURE_DRAG_OPTION_ROTATE_BEARING_PER_PX
            | MLN_GESTURE_DRAG_OPTION_ROTATE_PITCH_PER_PX
            | MLN_GESTURE_DRAG_OPTION_ROTATE_ANCHOR,
        "mln_gesture_drag_options.fields",
    )?;
    // SAFETY: each read is guarded by its field bit.
    unsafe {
        if let Some(pan) = fields.read(MLN_GESTURE_DRAG_OPTION_PAN, &raw const (*options).pan) {
            next.pan = pan;
        }
        if let Some(rate) =
            fields.read(MLN_GESTURE_DRAG_OPTION_ROTATE_BEARING_PER_PX, &raw const (*options).rotate_bearing_per_px)
        {
            next.rotate_bearing_per_px = rate;
        }
        if let Some(rate) =
            fields.read(MLN_GESTURE_DRAG_OPTION_ROTATE_PITCH_PER_PX, &raw const (*options).rotate_pitch_per_px)
        {
            next.rotate_pitch_per_px = rate;
        }
        if let Some(value) = fields.read(MLN_GESTURE_DRAG_OPTION_ROTATE_ANCHOR, &raw const (*options).rotate_anchor) {
            next.rotate_anchor = anchor(value, "drag.rotate_anchor")?;
        }
    }
    Ok(())
}

/// # Safety
///
/// `options` points to a readable `mln_gesture_pinch_options` whose `fields`
/// and mask-selected members are initialized.
unsafe fn pinch(options: *const mln_gesture_pinch_options, next: &mut PinchOptions) -> Result<(), Error> {
    // SAFETY: `options.fields` is initialized.
    let raw_fields = unsafe { (*options).fields };
    let fields = Fields::new(
        raw_fields,
        MLN_GESTURE_PINCH_OPTION_PAN
            | MLN_GESTURE_PINCH_OPTION_ZOOM
            | MLN_GESTURE_PINCH_OPTION_ROTATE
            | MLN_GESTURE_PINCH_OPTION_PITCH
            | MLN_GESTURE_PINCH_OPTION_ROTATE_DURING_ZOOM
            | MLN_GESTURE_PINCH_OPTION_ZOOM_ANCHOR
            | MLN_GESTURE_PINCH_OPTION_ROTATE_ANCHOR
            | MLN_GESTURE_PINCH_OPTION_PITCH_PER_PX,
        "mln_gesture_pinch_options.fields",
    )?;
    // SAFETY: each read is guarded by its field bit.
    unsafe {
        if let Some(pan) = fields.read(MLN_GESTURE_PINCH_OPTION_PAN, &raw const (*options).pan) {
            next.pan = pan;
        }
        if let Some(zoom) = fields.read(MLN_GESTURE_PINCH_OPTION_ZOOM, &raw const (*options).zoom) {
            next.zoom = zoom;
        }
        if let Some(rotate) = fields.read(MLN_GESTURE_PINCH_OPTION_ROTATE, &raw const (*options).rotate) {
            next.rotate = rotate;
        }
        if let Some(pitch) = fields.read(MLN_GESTURE_PINCH_OPTION_PITCH, &raw const (*options).pitch) {
            next.pitch = pitch;
        }
        if let Some(allow) =
            fields.read(MLN_GESTURE_PINCH_OPTION_ROTATE_DURING_ZOOM, &raw const (*options).rotate_during_zoom)
        {
            next.rotate_during_zoom = allow;
        }
        if let Some(value) = fields.read(MLN_GESTURE_PINCH_OPTION_ZOOM_ANCHOR, &raw const (*options).zoom_anchor) {
            next.zoom_anchor = anchor(value, "pinch.zoom_anchor")?;
        }
        if let Some(value) = fields.read(MLN_GESTURE_PINCH_OPTION_ROTATE_ANCHOR, &raw const (*options).rotate_anchor) {
            next.rotate_anchor = anchor(value, "pinch.rotate_anchor")?;
        }
        if let Some(rate) = fields.read(MLN_GESTURE_PINCH_OPTION_PITCH_PER_PX, &raw const (*options).pitch_per_px) {
            next.pitch_per_px = rate;
        }
    }
    Ok(())
}

/// # Safety
///
/// `options` points to a readable `mln_gesture_tap_drag_options` whose `fields`
/// and mask-selected members are initialized.
unsafe fn tap_drag(options: *const mln_gesture_tap_drag_options, next: &mut TapDragOptions) -> Result<(), Error> {
    // SAFETY: `options.fields` is initialized.
    let raw_fields = unsafe { (*options).fields };
    let fields = Fields::new(
        raw_fields,
        MLN_GESTURE_TAP_DRAG_OPTION_ENABLED
            | MLN_GESTURE_TAP_DRAG_OPTION_ZOOM_PER_PX
            | MLN_GESTURE_TAP_DRAG_OPTION_ANCHOR,
        "mln_gesture_tap_drag_options.fields",
    )?;
    // SAFETY: each read is guarded by its field bit.
    unsafe {
        if let Some(enabled) = fields.read(MLN_GESTURE_TAP_DRAG_OPTION_ENABLED, &raw const (*options).enabled) {
            next.enabled = enabled;
        }
        if let Some(rate) = fields.read(MLN_GESTURE_TAP_DRAG_OPTION_ZOOM_PER_PX, &raw const (*options).zoom_per_px) {
            next.zoom_per_px = rate;
        }
        if let Some(value) = fields.read(MLN_GESTURE_TAP_DRAG_OPTION_ANCHOR, &raw const (*options).anchor) {
            next.anchor = anchor(value, "tap_drag.anchor")?;
        }
    }
    Ok(())
}

/// # Safety
///
/// `options` points to a readable `mln_gesture_tap_zoom_options` whose `fields`
/// and mask-selected members are initialized.
unsafe fn tap_zoom(
    options: *const mln_gesture_tap_zoom_options,
    next: &mut TapZoomOptions,
    name: &str,
) -> Result<(), Error> {
    // SAFETY: `options.fields` is initialized.
    let raw_fields = unsafe { (*options).fields };
    let fields = Fields::new(
        raw_fields,
        MLN_GESTURE_TAP_ZOOM_OPTION_ENABLED
            | MLN_GESTURE_TAP_ZOOM_OPTION_ZOOM_LEVELS
            | MLN_GESTURE_TAP_ZOOM_OPTION_ANCHOR,
        "mln_gesture_tap_zoom_options.fields",
    )?;
    // SAFETY: each read is guarded by its field bit.
    unsafe {
        if let Some(enabled) = fields.read(MLN_GESTURE_TAP_ZOOM_OPTION_ENABLED, &raw const (*options).enabled) {
            next.enabled = enabled;
        }
        if let Some(levels) = fields.read(MLN_GESTURE_TAP_ZOOM_OPTION_ZOOM_LEVELS, &raw const (*options).zoom_levels) {
            next.zoom_levels = levels;
        }
        if let Some(value) = fields.read(MLN_GESTURE_TAP_ZOOM_OPTION_ANCHOR, &raw const (*options).anchor) {
            next.anchor = anchor(value, &format!("{name}.anchor"))?;
        }
    }
    Ok(())
}

/// # Safety
///
/// `options` points to a readable `mln_gesture_box_zoom_options` whose `fields`
/// and mask-selected members are initialized.
unsafe fn box_zoom(options: *const mln_gesture_box_zoom_options, next: &mut BoxZoomOptions) -> Result<(), Error> {
    // SAFETY: `options.fields` is initialized.
    let raw_fields = unsafe { (*options).fields };
    let fields = Fields::new(
        raw_fields,
        MLN_GESTURE_BOX_ZOOM_OPTION_ENABLED | MLN_GESTURE_BOX_ZOOM_OPTION_DURATION_MS,
        "mln_gesture_box_zoom_options.fields",
    )?;
    // SAFETY: each read is guarded by its field bit.
    unsafe {
        if let Some(enabled) = fields.read(MLN_GESTURE_BOX_ZOOM_OPTION_ENABLED, &raw const (*options).enabled) {
            next.enabled = enabled;
        }
        if let Some(ms) = fields.read(MLN_GESTURE_BOX_ZOOM_OPTION_DURATION_MS, &raw const (*options).duration_ms) {
            next.duration = duration_field(ms, "box_zoom.duration_ms")?;
        }
    }
    Ok(())
}

/// # Safety
///
/// `options` points to a readable `mln_gesture_delta_options` whose `fields`
/// and mask-selected members are initialized.
unsafe fn deltas(options: *const mln_gesture_delta_options, next: &mut DeltaOptions) -> Result<(), Error> {
    // SAFETY: `options.fields` is initialized.
    let raw_fields = unsafe { (*options).fields };
    let fields = Fields::new(
        raw_fields,
        MLN_GESTURE_DELTA_OPTION_STEP_DURATION_MS
            | MLN_GESTURE_DELTA_OPTION_MAX_STEP_ZOOM
            | MLN_GESTURE_DELTA_OPTION_IDLE_MS,
        "mln_gesture_delta_options.fields",
    )?;
    // SAFETY: each read is guarded by its field bit.
    unsafe {
        if let Some(ms) = fields.read(MLN_GESTURE_DELTA_OPTION_STEP_DURATION_MS, &raw const (*options).step_duration_ms)
        {
            next.step_duration = duration_field(ms, "deltas.step_duration_ms")?;
        }
        if let Some(max_zoom) = fields.read(MLN_GESTURE_DELTA_OPTION_MAX_STEP_ZOOM, &raw const (*options).max_step_zoom)
        {
            next.max_step_zoom = max_zoom;
        }
        if let Some(ms) = fields.read(MLN_GESTURE_DELTA_OPTION_IDLE_MS, &raw const (*options).idle_ms) {
            next.idle = duration_field(ms, "deltas.idle_ms")?;
        }
    }
    Ok(())
}

/// # Safety
///
/// `options` points to a readable `mln_gesture_metrics` whose `fields` and
/// mask-selected members are initialized.
unsafe fn metrics(options: *const mln_gesture_metrics, next: &mut GestureMetrics) -> Result<(), Error> {
    // SAFETY: `options.fields` is initialized.
    let raw_fields = unsafe { (*options).fields };
    let fields = Fields::new(
        raw_fields,
        MLN_GESTURE_METRIC_TOUCH_SLOP
            | MLN_GESTURE_METRIC_POINTER_SLOP
            | MLN_GESTURE_METRIC_DOUBLE_TAP_SLOP
            | MLN_GESTURE_METRIC_DOUBLE_TAP_INTERVAL_MS
            | MLN_GESTURE_METRIC_LONG_PRESS_MS
            | MLN_GESTURE_METRIC_PINCH_ZOOM_THRESHOLD
            | MLN_GESTURE_METRIC_PINCH_ROTATE_THRESHOLD
            | MLN_GESTURE_METRIC_PINCH_PITCH_SLOP,
        "mln_gesture_metrics.fields",
    )?;
    // SAFETY: each read is guarded by its field bit.
    unsafe {
        if let Some(value) = fields.read(MLN_GESTURE_METRIC_TOUCH_SLOP, &raw const (*options).touch_slop) {
            next.touch_slop = value;
        }
        if let Some(value) = fields.read(MLN_GESTURE_METRIC_POINTER_SLOP, &raw const (*options).pointer_slop) {
            next.pointer_slop = value;
        }
        if let Some(value) = fields.read(MLN_GESTURE_METRIC_DOUBLE_TAP_SLOP, &raw const (*options).double_tap_slop) {
            next.double_tap_slop = value;
        }
        if let Some(ms) =
            fields.read(MLN_GESTURE_METRIC_DOUBLE_TAP_INTERVAL_MS, &raw const (*options).double_tap_interval_ms)
        {
            next.double_tap_interval = duration_field(ms, "metrics.double_tap_interval_ms")?;
        }
        if let Some(ms) = fields.read(MLN_GESTURE_METRIC_LONG_PRESS_MS, &raw const (*options).long_press_ms) {
            next.long_press = positive_duration_field(ms, "metrics.long_press_ms")?;
        }
        if let Some(value) =
            fields.read(MLN_GESTURE_METRIC_PINCH_ZOOM_THRESHOLD, &raw const (*options).pinch_zoom_threshold)
        {
            next.pinch_zoom_threshold = value;
        }
        if let Some(value) =
            fields.read(MLN_GESTURE_METRIC_PINCH_ROTATE_THRESHOLD, &raw const (*options).pinch_rotate_threshold)
        {
            next.pinch_rotate_threshold = value;
        }
        if let Some(value) = fields.read(MLN_GESTURE_METRIC_PINCH_PITCH_SLOP, &raw const (*options).pinch_pitch_slop) {
            next.pinch_pitch_slop = value;
        }
    }
    Ok(())
}

/// A part's momentum: off when `glides` turns it off; otherwise `settings`
/// over the current decay, or the part's default when it had none.
///
/// # Safety
///
/// When `settings` is `Some`, it points to a readable `mln_momentum_decay`
/// whose `fields` and mask-selected members are initialized.
unsafe fn glide(
    current: Option<MomentumDecay>,
    glides: Option<bool>,
    settings: Option<*const mln_momentum_decay>,
    default: MomentumDecay,
    part: &str,
) -> Result<Option<MomentumDecay>, Error> {
    if glides == Some(false) {
        return Ok(None);
    }
    let base = current.unwrap_or(default);
    match settings {
        // SAFETY: the caller's contract.
        Some(settings) => unsafe { decay(settings, base, default, part) }.map(Some),
        None if glides == Some(true) => Ok(Some(base)),
        None => Ok(current),
    }
}

/// `options` over `base`. A new model starts from its defaults: friction
/// from the part's, `default`, and a curve from Android's fling.
///
/// # Safety
///
/// `options` points to a readable `mln_momentum_decay` whose `fields` and
/// mask-selected members are initialized.
unsafe fn decay(
    options: *const mln_momentum_decay,
    base: MomentumDecay,
    default: MomentumDecay,
    part: &str,
) -> Result<MomentumDecay, Error> {
    let fail = |problem: &str| Error::invalid_argument(format!("the momentum of {part} {problem}"));
    let friction_bits = MLN_MOMENTUM_DECAY_HALF_LIFE_MS | MLN_MOMENTUM_DECAY_STOP_SPEED;
    let curve_bits = MLN_MOMENTUM_DECAY_REFERENCE_SPEED
        | MLN_MOMENTUM_DECAY_DURATION_MS
        | MLN_MOMENTUM_DECAY_DURATION_EXPONENT
        | MLN_MOMENTUM_DECAY_EASING;
    // SAFETY: `options.fields` is initialized.
    let raw_fields = unsafe { (*options).fields };
    let fields = Fields::new(
        raw_fields,
        MLN_MOMENTUM_DECAY_MODEL
            | friction_bits
            | curve_bits
            | MLN_MOMENTUM_DECAY_MIN_SPEED
            | MLN_MOMENTUM_DECAY_MAX_SPEED
            | MLN_MOMENTUM_DECAY_MAX_DISTANCE,
        "mln_momentum_decay.fields",
    )?;
    // SAFETY: each read is guarded by its field bit.
    let mut decay = unsafe {
        match fields.read(MLN_MOMENTUM_DECAY_MODEL, &raw const (*options).model) {
            None => base,
            Some(MLN_MOMENTUM_DECAY_MODEL_FRICTION) if matches!(base.model, MomentumDecayModel::Friction { .. }) => {
                base
            }
            Some(MLN_MOMENTUM_DECAY_MODEL_FRICTION) => default,
            Some(MLN_MOMENTUM_DECAY_MODEL_CURVE) if matches!(base.model, MomentumDecayModel::Curve { .. }) => base,
            Some(MLN_MOMENTUM_DECAY_MODEL_CURVE) => MomentumDecay::ANDROID_FLING,
            Some(model) => return Err(fail(&format!("has an invalid model {model}"))),
        }
    };
    let positive_ms = |ms: f64| (ms.is_finite() && ms > 0.0 && is_duration_ms(ms)).then(|| duration(ms));
    // SAFETY: each read is guarded by its field bit.
    unsafe {
        match &mut decay.model {
            MomentumDecayModel::Friction { half_life, stop_speed } => {
                if raw_fields & curve_bits != 0 {
                    return Err(fail("sets a setting of a curve on friction"));
                }
                if let Some(ms) = fields.read(MLN_MOMENTUM_DECAY_HALF_LIFE_MS, &raw const (*options).half_life_ms) {
                    *half_life =
                        positive_ms(ms).ok_or_else(|| fail("needs a positive half-life in the native range"))?;
                }
                *stop_speed =
                    fields.read(MLN_MOMENTUM_DECAY_STOP_SPEED, &raw const (*options).stop_speed).unwrap_or(*stop_speed);
            }
            MomentumDecayModel::Curve { reference_speed, duration: curve_duration, exponent, easing } => {
                if raw_fields & friction_bits != 0 {
                    return Err(fail("sets a setting of friction on a curve"));
                }
                *reference_speed = fields
                    .read(MLN_MOMENTUM_DECAY_REFERENCE_SPEED, &raw const (*options).reference_speed)
                    .unwrap_or(*reference_speed);
                if let Some(ms) = fields.read(MLN_MOMENTUM_DECAY_DURATION_MS, &raw const (*options).duration_ms) {
                    *curve_duration =
                        positive_ms(ms).ok_or_else(|| fail("needs a positive duration in the native range"))?;
                }
                *exponent = fields
                    .read(MLN_MOMENTUM_DECAY_DURATION_EXPONENT, &raw const (*options).duration_exponent)
                    .unwrap_or(*exponent);
                if let Some(curve) = fields.read(MLN_MOMENTUM_DECAY_EASING, &raw const (*options).easing) {
                    *easing = MomentumEasing { x1: curve.x1, y1: curve.y1, x2: curve.x2, y2: curve.y2 };
                }
            }
        }
        decay.min_speed =
            fields.read(MLN_MOMENTUM_DECAY_MIN_SPEED, &raw const (*options).min_speed).unwrap_or(decay.min_speed);
        decay.max_speed =
            fields.read(MLN_MOMENTUM_DECAY_MAX_SPEED, &raw const (*options).max_speed).unwrap_or(decay.max_speed);
        decay.max_distance = fields
            .read(MLN_MOMENTUM_DECAY_MAX_DISTANCE, &raw const (*options).max_distance)
            .unwrap_or(decay.max_distance);
    }
    decay.validate().map_err(|error| fail(&error.to_string()))?;
    Ok(decay)
}

/// `options` over `snap`.
///
/// # Safety
///
/// `options` points to a readable `mln_momentum_snap` whose `fields` and
/// mask-selected members are initialized.
unsafe fn snap(options: *const mln_momentum_snap, mut snap: MomentumSnap) -> Result<MomentumSnap, Error> {
    // SAFETY: `options.fields` is initialized.
    let raw_fields = unsafe { (*options).fields };
    let fields = Fields::new(
        raw_fields,
        MLN_MOMENTUM_SNAP_SPACING
            | MLN_MOMENTUM_SNAP_OFFSET
            | MLN_MOMENTUM_SNAP_TOLERANCE
            | MLN_MOMENTUM_SNAP_DURATION_MS,
        "mln_momentum_snap.fields",
    )?;
    // SAFETY: each read is guarded by its field bit.
    unsafe {
        snap.spacing = fields.read(MLN_MOMENTUM_SNAP_SPACING, &raw const (*options).spacing).unwrap_or(snap.spacing);
        snap.offset = fields.read(MLN_MOMENTUM_SNAP_OFFSET, &raw const (*options).offset).unwrap_or(snap.offset);
        snap.tolerance =
            fields.read(MLN_MOMENTUM_SNAP_TOLERANCE, &raw const (*options).tolerance).unwrap_or(snap.tolerance);
        if let Some(ms) = fields.read(MLN_MOMENTUM_SNAP_DURATION_MS, &raw const (*options).duration_ms) {
            if !is_duration_ms(ms) {
                return Err(Error::invalid_argument("a momentum snap needs a duration in the native range"));
            }
            snap.duration = duration(ms);
        }
    }
    snap.validate().map_err(|error| Error::invalid_argument(error.to_string()))?;
    Ok(snap)
}

// MARK: - Inputs and results

fn pointer_flags(bits: u32) -> Result<PointerFlags, Error> {
    let fields = Fields::new(
        bits,
        MLN_GESTURE_POINTER_ALLOW_PINCH | MLN_GESTURE_POINTER_ALLOW_TAP_DRAG | MLN_GESTURE_POINTER_ZOOM_OUT,
        "mln_gesture_pointer_flags",
    )?;
    Ok(PointerFlags {
        allow_pinch: fields.get(MLN_GESTURE_POINTER_ALLOW_PINCH, ()).is_some(),
        allow_tap_drag: fields.get(MLN_GESTURE_POINTER_ALLOW_TAP_DRAG, ()).is_some(),
        zoom_out: fields.get(MLN_GESTURE_POINTER_ZOOM_OUT, ()).is_some(),
    })
}

fn modes(bits: u32) -> Result<Modes, Error> {
    let fields = Fields::new(
        bits,
        MLN_GESTURE_MODE_ROTATE | MLN_GESTURE_MODE_BOX_ZOOM | MLN_GESTURE_MODE_ZOOM_OUT,
        "mln_gesture_modes",
    )?;
    Ok(Modes {
        rotate: fields.get(MLN_GESTURE_MODE_ROTATE, ()).is_some(),
        box_zoom: fields.get(MLN_GESTURE_MODE_BOX_ZOOM, ()).is_some(),
        zoom_out: fields.get(MLN_GESTURE_MODE_ZOOM_OUT, ()).is_some(),
    })
}

fn finite(value: f64, name: &str) -> Result<f64, Error> {
    if value.is_finite() { Ok(value) } else { Err(Error::invalid_argument(format!("{name} must be finite"))) }
}

/// # Safety
///
/// `input` points to a readable `mln_gesture_input` whose `type_` and the
/// active union member for that `type_` are initialized.
unsafe fn input(input: *const mln_gesture_input) -> Result<Input, Error> {
    // SAFETY: each arm reads only the active member that `type_` names.
    Ok(unsafe {
        let data = &raw const (*input).data;
        match (*input).type_ {
            MLN_GESTURE_INPUT_POINTER_DOWN => {
                let down = (*data).pointer_down;
                let kind = match down.kind {
                    MLN_POINTER_KIND_MOUSE => PointerKind::Mouse,
                    MLN_POINTER_KIND_TOUCH => PointerKind::Touch,
                    MLN_POINTER_KIND_PEN => PointerKind::Pen,
                    kind => return Err(Error::invalid_argument(format!("pointer kind {kind} is invalid"))),
                };
                let drag_action = match abi::enum_value(
                    down.drag_action,
                    MLN_GESTURE_DRAG_PAN..=MLN_GESTURE_DRAG_BOX_ZOOM,
                    "drag_action",
                )? {
                    MLN_GESTURE_DRAG_NONE => DragAction::None,
                    MLN_GESTURE_DRAG_ROTATE => DragAction::Rotate,
                    MLN_GESTURE_DRAG_BOX_ZOOM => DragAction::BoxZoom,
                    _ => DragAction::Pan,
                };
                Input::PointerDown {
                    id: down.id,
                    kind,
                    position: geo::screen_point(down.position)?,
                    drag_action,
                    flags: pointer_flags(down.flags)?,
                }
            }
            MLN_GESTURE_INPUT_POINTER_MOVE => {
                let pointer = (*data).pointer_move;
                Input::PointerMove { id: pointer.id, position: geo::screen_point(pointer.position)? }
            }
            MLN_GESTURE_INPUT_POINTER_UP => {
                let pointer = (*data).pointer_up;
                Input::PointerUp { id: pointer.id, position: geo::screen_point(pointer.position)? }
            }
            MLN_GESTURE_INPUT_POINTER_CANCEL => Input::PointerCancel { id: (*data).pointer_cancel.id },
            MLN_GESTURE_INPUT_MODES => Input::Modes(modes((*data).modes)?),
            MLN_GESTURE_INPUT_DELTA => {
                // Without `has_anchor`, `anchor` may be uninitialized: read
                // each initialized member directly rather than copying the
                // whole struct.
                let delta = &raw const (*data).delta;
                let anchor = if (*delta).has_anchor { Some(geo::screen_point((*delta).anchor)?) } else { None };
                Input::Delta {
                    anchor,
                    discrete: (*delta).discrete,
                    pan: geo::screen_point((*delta).pan)?,
                    zoom: finite((*delta).zoom, "a delta's zoom")?,
                    bearing: finite((*delta).bearing, "a delta's bearing")?,
                    pitch: finite((*delta).pitch, "a delta's pitch")?,
                }
            }
            MLN_GESTURE_INPUT_DELTA_END => {
                // Without `has_fling` or `has_anchor`, the inactive payload
                // may be uninitialized: read only the active members.
                let end = &raw const (*data).delta_end;
                let fling = if (*end).has_fling {
                    let fling = &raw const (*end).fling;
                    let anchor = if (*fling).has_anchor { Some(geo::screen_point((*fling).anchor)?) } else { None };
                    Some(Fling {
                        anchor,
                        pan: geo::screen_point((*fling).pan)?,
                        zoom: finite((*fling).zoom, "a fling's zoom")?,
                        bearing: finite((*fling).bearing, "a fling's bearing")?,
                        pitch: finite((*fling).pitch, "a fling's pitch")?,
                    })
                } else {
                    None
                };
                Input::DeltaEnd { fling }
            }
            MLN_GESTURE_INPUT_DELTA_CANCEL => Input::DeltaCancel,
            kind => return Err(Error::invalid_argument(format!("gesture input type {kind} is invalid"))),
        }
    })
}

fn event(event: GestureEvent) -> mln_gesture_event {
    let tap = |id: u32, position: ScreenCoordinate| mln_gesture_tap { id, position: geo::from_screen_point(position) };
    let (type_, data) = match event {
        GestureEvent::Tap { id, position } => {
            (MLN_GESTURE_EVENT_TAP, mln_gesture_event_data { tap: tap(id, position) })
        }
        GestureEvent::SingleTap { id, position } => {
            (MLN_GESTURE_EVENT_SINGLE_TAP, mln_gesture_event_data { single_tap: tap(id, position) })
        }
        GestureEvent::LongPress { id, position } => {
            (MLN_GESTURE_EVENT_LONG_PRESS, mln_gesture_event_data { long_press: tap(id, position) })
        }
        GestureEvent::DoubleTap { id, position } => {
            (MLN_GESTURE_EVENT_DOUBLE_TAP, mln_gesture_event_data { double_tap: tap(id, position) })
        }
        GestureEvent::TwoFingerTap { position } => {
            (MLN_GESTURE_EVENT_TWO_FINGER_TAP, mln_gesture_event_data { two_finger_tap: tap(0, position) })
        }
        GestureEvent::Notch { axis, value, kind } => {
            let axis = match axis {
                mln_engine::gestures::Axis::Zoom => MLN_GESTURE_AXIS_ZOOM,
                mln_engine::gestures::Axis::Bearing => MLN_GESTURE_AXIS_BEARING,
                mln_engine::gestures::Axis::Pitch => MLN_GESTURE_AXIS_PITCH,
            };
            (MLN_GESTURE_EVENT_NOTCH, mln_gesture_event_data { notch: mln_gesture_notch_event { axis, kind, value } })
        }
    };
    mln_gesture_event { type_, data }
}

impl Recognizer {
    /// What the call just made did, with as many of the events as fit.
    fn result(&mut self, handled: bool, next_tick: Option<NextTick>) -> mln_gesture_result {
        self.events.extend(self.gestures.take_events());
        // SAFETY: zeros are a valid result: no events, no box.
        let mut result: mln_gesture_result = unsafe { core::mem::zeroed() };
        result.handled = handled;
        (result.next_tick, result.next_tick_ms) = match next_tick {
            None => (MLN_GESTURE_NEXT_TICK_NONE, 0.0),
            Some(NextTick::Frame) => (MLN_GESTURE_NEXT_TICK_FRAME, 0.0),
            Some(NextTick::At(ms)) => (MLN_GESTURE_NEXT_TICK_AT, ms),
        };
        if let Some([a, b]) = self.gestures.box_zoom() {
            result.box_zoom_active = true;
            result.box_zoom = mln_screen_box { min: geo::from_screen_point(a), max: geo::from_screen_point(b) };
        }
        let count = self.events.len().min(MLN_GESTURE_RESULT_EVENT_CAPACITY as usize);
        for (slot, taken) in result.events.iter_mut().zip(self.events.drain(..count)) {
            *slot = event(taken);
        }
        result.event_count = count;
        result
    }
}

// MARK: - Functions

/// `mln_gesture_recognizer_create()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_gesture_recognizer_create(
    map: mln_map,
    options: *const mln_gesture_options,
    out_recognizer: *mut mln_gesture_recognizer,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        let out_recognizer = unsafe { handles::out_handle(out_recognizer, "out_recognizer") }?;
        let map = map::resolve(map)?.map.clone();
        let gesture_options = if options.is_null() {
            GestureOptions::default()
        } else {
            // SAFETY: the caller's contract.
            let raw = unsafe { abi::read_sized_uninit(options) }?;
            // SAFETY: the caller's contract covers the masks, selected members,
            // and each axis's notches.
            unsafe { self::options(raw.as_ptr(), &GestureOptions::default()) }?
        };
        let gestures = GestureRecognizer::with_options(map, gesture_options)
            .map_err(|error| Error::invalid_argument(error.to_string()))?;
        let recognizer = Recognizer { gestures, events: VecDeque::new() };
        *out_recognizer = RECOGNIZERS.insert(Arc::new(Mutex::new(recognizer)))?;
        Ok(())
    })
}

/// `mln_gesture_recognizer_release()`.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn mln_gesture_recognizer_release(recognizer: mln_gesture_recognizer) {
    let _ = release(recognizer);
}

/// Releases `recognizer`, as `mln_gesture_recognizer_release()` does.
pub(crate) fn release(recognizer: mln_gesture_recognizer) -> Result<(), Error> {
    RECOGNIZERS.remove(recognizer).map(drop)
}

/// `mln_gesture_recognizer_set_options()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_gesture_recognizer_set_options(
    recognizer: mln_gesture_recognizer,
    options: *const mln_gesture_options,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        let recognizer = RECOGNIZERS.get(recognizer)?;
        // SAFETY: the caller's contract.
        let raw = unsafe { abi::read_sized_uninit(options) }?;
        let mut recognizer = recognizer.lock();
        // SAFETY: the caller's contract covers the masks, selected members,
        // and each axis's notches.
        let next = unsafe { self::options(raw.as_ptr(), recognizer.gestures.options()) }?;
        recognizer.gestures.set_options(next).map_err(|error| Error::invalid_argument(error.to_string()))
    })
}

/// `mln_gesture_recognizer_handle()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_gesture_recognizer_handle(
    recognizer: mln_gesture_recognizer,
    input: *const mln_gesture_input,
    time_ms: f64,
    out_result: *mut mln_gesture_result,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        let recognizer = RECOGNIZERS.get(recognizer)?;
        // SAFETY: the caller's contract.
        unsafe { abi::check_out_size(out_result) }?;
        // SAFETY: the caller's contract.
        let raw = unsafe { abi::read_sized_uninit(input) }?;
        // SAFETY: the caller's contract covers `type_` and its active payload.
        let input = unsafe { self::input(raw.as_ptr()) }?;
        let time = finite(time_ms, "time_ms")?;
        let mut recognizer = recognizer.lock();
        let handled = recognizer.gestures.handle(input, time);
        let next_tick = recognizer.gestures.next_tick();
        let result = recognizer.result(handled, next_tick);
        // SAFETY: the caller's contract.
        unsafe { abi::write_sized(out_result, &result) }
    })
}

/// `mln_gesture_recognizer_tick()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_gesture_recognizer_tick(
    recognizer: mln_gesture_recognizer,
    time_ms: f64,
    out_result: *mut mln_gesture_result,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        let recognizer = RECOGNIZERS.get(recognizer)?;
        // SAFETY: the caller's contract.
        unsafe { abi::check_out_size(out_result) }?;
        let time = finite(time_ms, "time_ms")?;
        let mut recognizer = recognizer.lock();
        let next_tick = recognizer.gestures.tick(time);
        let result = recognizer.result(false, next_tick);
        // SAFETY: the caller's contract.
        unsafe { abi::write_sized(out_result, &result) }
    })
}

#[cfg(test)]
#[path = "gesture_test.rs"]
mod gesture_test;
