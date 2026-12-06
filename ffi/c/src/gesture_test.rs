use std::time::Duration;

use approx::assert_abs_diff_eq;
use mln_runtime::Completion;

use super::*;
use crate::diagnostic::tests::{diagnostic, message};
use crate::generated::types::{
    MLN_STATUS_INVALID_ARGUMENT, MLN_STATUS_OK, mln_gesture_confirm_tap, mln_gesture_delta, mln_gesture_delta_end,
    mln_gesture_drag_decision, mln_gesture_fling, mln_gesture_input_data, mln_gesture_pointer,
    mln_gesture_pointer_down, mln_screen_point,
};
use crate::map::tests::{create_map, options as map_options, release_map};
use crate::runtime::tests::{create, release};

const NO_DIAGNOSTIC: *mut mln_diagnostic = core::ptr::null_mut();

fn point(x: f64, y: f64) -> mln_screen_point {
    mln_screen_point { x, y }
}

fn zeroed<T>() -> T {
    // SAFETY: the gesture structs hold numbers, bools and nullable pointers
    // only, for which zeros are valid.
    unsafe { core::mem::zeroed() }
}

fn input(kind: u32, data: mln_gesture_input_data) -> mln_gesture_input {
    mln_gesture_input { size: size_of::<mln_gesture_input>() as u32, type_: kind, data }
}

fn down(id: u32, x: f64, y: f64, drag_action: u32, flags: u32) -> mln_gesture_input {
    let down = mln_gesture_pointer_down { id, kind: MLN_POINTER_KIND_MOUSE, position: point(x, y), drag_action, flags };
    input(MLN_GESTURE_INPUT_POINTER_DOWN, mln_gesture_input_data { pointer_down: down })
}

fn pointer(kind: u32, id: u32, x: f64, y: f64) -> mln_gesture_input {
    let pointer = mln_gesture_pointer { id, position: point(x, y) };
    let data = match kind {
        MLN_GESTURE_INPUT_POINTER_MOVE => mln_gesture_input_data { pointer_move: pointer },
        MLN_GESTURE_INPUT_POINTER_UP => mln_gesture_input_data { pointer_up: pointer },
        _ => mln_gesture_input_data { pointer_cancel: pointer },
    };
    input(kind, data)
}

fn empty_result() -> mln_gesture_result {
    mln_gesture_result { size: size_of::<mln_gesture_result>() as u32, ..zeroed() }
}

/// Handles `input` at `time`; the call's status and result.
fn handle(
    recognizer: mln_gesture_recognizer,
    input: &mln_gesture_input,
    time: f64,
) -> (mln_status, mln_gesture_result) {
    let mut result = empty_result();
    // SAFETY: local arguments.
    let status = unsafe { mln_gesture_recognizer_handle(recognizer, input, time, &raw mut result, NO_DIAGNOSTIC) };
    (status, result)
}

fn create_recognizer(map: mln_map, options: Option<&mln_gesture_options>) -> Result<mln_gesture_recognizer, String> {
    let mut recognizer = 0;
    let mut out = diagnostic();
    let options = options.map_or(core::ptr::null(), core::ptr::from_ref);
    // SAFETY: local arguments.
    let status = unsafe { mln_gesture_recognizer_create(map, options, &raw mut recognizer, &raw mut *out) };
    if status == MLN_STATUS_OK { Ok(recognizer) } else { Err(message(&out).to_owned()) }
}

fn options() -> mln_gesture_options {
    mln_gesture_options { size: size_of::<mln_gesture_options>() as u32, ..zeroed() }
}

/// The options that `recognizer` holds.
fn held(recognizer: mln_gesture_recognizer) -> GestureOptions {
    RECOGNIZERS.get(recognizer).unwrap().lock().gestures.options().clone()
}

#[test]
fn a_drag_moves_the_recognizers_map() {
    let runtime = create();
    let map = create_map(runtime, &map_options(1.0));
    let recognizer = create_recognizer(map, None).unwrap();

    // A drag to the right moves the content right: the center goes west.
    assert_eq!(handle(recognizer, &down(1, 10.0, 16.0, MLN_GESTURE_DRAG_PAN, 0), 0.0).0, MLN_STATUS_OK);
    for step in 1..=5 {
        let x = 10.0 + 6.0 * f64::from(step);
        let (status, result) =
            handle(recognizer, &pointer(MLN_GESTURE_INPUT_POINTER_MOVE, 1, x, 16.0), 16.0 * f64::from(step));
        assert_eq!(status, MLN_STATUS_OK);
        assert!(result.handled);
    }
    // Held still past the release window, so no glide follows.
    handle(recognizer, &pointer(MLN_GESTURE_INPUT_POINTER_UP, 1, 40.0, 16.0), 1000.0);
    let camera = map::resolve(map).unwrap().map.camera().and_then(Completion::wait).unwrap().camera;
    assert!(camera.center.longitude() < 0.0, "{:?}", camera.center);

    mln_gesture_recognizer_release(recognizer);
    release_map(map);
    release(runtime);
}

fn tick(recognizer: mln_gesture_recognizer, time: f64) -> mln_gesture_result {
    let mut result = empty_result();
    // SAFETY: local arguments.
    let status = unsafe { mln_gesture_recognizer_tick(recognizer, time, &raw mut result, NO_DIAGNOSTIC) };
    assert_eq!(status, MLN_STATUS_OK);
    result
}

fn zoom(map: mln_map) -> f64 {
    map::resolve(map).unwrap().map.camera().and_then(Completion::wait).unwrap().camera.zoom
}

/// A result asks for a tick every frame while something moves, at a time
/// in the caller's milliseconds while a press waits to become a long press,
/// and for none once the recognizer idles. The delta's zoom reaches the map,
/// and the tick at the asked time reports the long press.
#[test]
fn a_result_says_when_the_recognizer_next_needs_a_tick() {
    let runtime = create();
    let map = create_map(runtime, &map_options(1.0));
    let recognizer = create_recognizer(map, None).unwrap();

    let delta =
        mln_gesture_delta { has_anchor: true, anchor: point(32.0, 16.0), discrete: true, zoom: 1.0, ..zeroed() };
    let (status, result) = handle(recognizer, &input(MLN_GESTURE_INPUT_DELTA, mln_gesture_input_data { delta }), 0.0);
    assert_eq!((status, result.handled, result.next_tick), (MLN_STATUS_OK, true, MLN_GESTURE_NEXT_TICK_FRAME));
    let mut time = 0.0;
    while tick(recognizer, time).next_tick != MLN_GESTURE_NEXT_TICK_NONE {
        time += 16.0;
        assert!(time < 2000.0, "the delta idles");
    }
    assert_abs_diff_eq!(zoom(map), 1.0, epsilon = 1e-6);

    let time = time + 1000.0;
    let (_, result) = handle(recognizer, &down(2, 30.0, 16.0, MLN_GESTURE_DRAG_PAN, 0), time);
    assert_eq!((result.next_tick, result.next_tick_ms), (MLN_GESTURE_NEXT_TICK_AT, time + 500.0));
    let result = tick(recognizer, result.next_tick_ms);
    assert_eq!(result.event_count, 1);
    let event = result.events[0];
    assert_eq!(event.type_, MLN_GESTURE_EVENT_LONG_PRESS);
    // SAFETY: a long press event carries its `long_press` member.
    let long_press = unsafe { event.data.long_press };
    assert_eq!((long_press.id, long_press.position.x, long_press.position.y), (2, 30.0, 16.0));
    handle(recognizer, &pointer(MLN_GESTURE_INPUT_POINTER_UP, 2, 30.0, 16.0), result.next_tick_ms + 10.0);

    // A tap reports TAP on lift and confirms SINGLE_TAP when the double-tap window elapses.
    let time = result.next_tick_ms + 100.0;
    handle(recognizer, &down(3, 24.0, 20.0, MLN_GESTURE_DRAG_PAN, 0), time);
    let (_, up_result) = handle(recognizer, &pointer(MLN_GESTURE_INPUT_POINTER_UP, 3, 24.0, 20.0), time + 50.0);
    assert_eq!(up_result.event_count, 1);
    assert_eq!(up_result.events[0].type_, MLN_GESTURE_EVENT_TAP);
    let confirm = tick(recognizer, time + 350.0);
    assert_eq!(confirm.event_count, 1);
    assert_eq!(confirm.events[0].type_, MLN_GESTURE_EVENT_SINGLE_TAP);
    // SAFETY: a single tap event carries its `single_tap` member.
    let single_tap = unsafe { confirm.events[0].data.single_tap };
    assert_eq!((single_tap.id, single_tap.position.x, single_tap.position.y), (3, 24.0, 20.0));

    mln_gesture_recognizer_release(recognizer);
    release_map(map);
    release(runtime);
}

#[test]
fn each_mode_and_pointer_flag_bit_sets_only_its_own_flag() {
    let none = Modes::default();
    for (bits, expected) in [
        (0, none),
        (MLN_GESTURE_MODE_ROTATE, Modes { rotate: true, ..none }),
        (MLN_GESTURE_MODE_BOX_ZOOM, Modes { box_zoom: true, ..none }),
        (MLN_GESTURE_MODE_ZOOM_OUT, Modes { zoom_out: true, ..none }),
    ] {
        assert_eq!(modes(bits).unwrap(), expected, "bits {bits:#x}");
    }

    let none = PointerFlags::default();
    for (bits, expected) in [
        (0, none),
        (MLN_GESTURE_POINTER_ALLOW_PINCH, PointerFlags { allow_pinch: true, ..none }),
        (MLN_GESTURE_POINTER_ALLOW_TAP_DRAG, PointerFlags { allow_tap_drag: true, ..none }),
        (MLN_GESTURE_POINTER_ZOOM_OUT, PointerFlags { zoom_out: true, ..none }),
    ] {
        assert_eq!(pointer_flags(bits).unwrap(), expected, "bits {bits:#x}");
    }
}

#[test]
fn deltas_end_with_the_platforms_fling_or_cancel() {
    let runtime = create();
    let map = create_map(runtime, &map_options(1.0));
    let recognizer = create_recognizer(map, None).unwrap();
    let end = |fling: Option<mln_gesture_fling>| {
        let delta_end = mln_gesture_delta_end { has_fling: fling.is_some(), fling: fling.unwrap_or_else(zeroed) };
        input(MLN_GESTURE_INPUT_DELTA_END, mln_gesture_input_data { delta_end })
    };
    let cancel = input(MLN_GESTURE_INPUT_DELTA_CANCEL, zeroed());
    // Nothing under way: only a fling has something to do.
    assert!(!handle(recognizer, &end(None), 0.0).1.handled);
    assert!(!handle(recognizer, &cancel, 0.0).1.handled);
    let fling = mln_gesture_fling { pan: point(1000.0, 0.0), ..zeroed() };
    let (status, result) = handle(recognizer, &end(Some(fling)), 0.0);
    assert_eq!(status, MLN_STATUS_OK);
    assert!(result.handled);

    // Without `has_anchor`, `anchor` is ignored even if it holds non-finite garbage.
    let delta = mln_gesture_delta {
        has_anchor: false,
        anchor: point(f64::NAN, f64::INFINITY),
        pan: point(10.0, 0.0),
        ..zeroed()
    };
    assert!(handle(recognizer, &input(MLN_GESTURE_INPUT_DELTA, mln_gesture_input_data { delta }), 100.0).1.handled);
    assert!(handle(recognizer, &cancel, 116.0).1.handled);
    mln_gesture_recognizer_release(recognizer);
    release_map(map);
    release(runtime);
}

#[test]
fn options_change_only_what_their_bits_set() {
    let runtime = create();
    let map = create_map(runtime, &map_options(1.0));
    let defaults = create_recognizer(map, None).unwrap();
    assert_eq!(held(defaults), GestureOptions::default());
    mln_gesture_recognizer_release(defaults);

    // The options a recognizer is created with are read the same way.
    let mut created = options();
    created.gestures.double_tap.fields = MLN_GESTURE_TAP_ZOOM_OPTION_ZOOM_LEVELS | MLN_GESTURE_TAP_ZOOM_OPTION_ANCHOR;
    created.gestures.double_tap.zoom_levels = 2.0;
    created.gestures.double_tap.anchor = MLN_GESTURE_ANCHOR_CAMERA_CENTER;
    let recognizer = create_recognizer(map, Some(&created)).unwrap();
    let mut expected = GestureOptions::default();
    expected.gestures.double_tap.zoom_levels = 2.0;
    expected.gestures.double_tap.anchor = GestureAnchor::CameraCenter;
    assert_eq!(held(recognizer), expected);

    // A new model starts from its defaults: a curve from Android's fling.
    let mut next = options();
    next.axes.pan.fields = MLN_GESTURE_PAN_OPTION_MOMENTUM;
    next.axes.pan.momentum.fields = MLN_MOMENTUM_DECAY_MODEL | MLN_MOMENTUM_DECAY_MIN_SPEED;
    next.axes.pan.momentum.model = MLN_MOMENTUM_DECAY_MODEL_CURVE;
    next.axes.pan.momentum.min_speed = 40.0;
    next.axes.zoom.fields = MLN_GESTURE_AXIS_OPTION_SNAPS;
    next.axes.zoom.snaps = true;
    let notches = [mln_gesture_notch { spacing: 90.0, offset: 0.0, kind: 3 }];
    next.axes.bearing.fields = MLN_GESTURE_AXIS_OPTION_NOTCHES | MLN_GESTURE_AXIS_OPTION_GLIDES;
    next.axes.bearing.notches = notches.as_ptr();
    next.axes.bearing.notch_count = notches.len();
    next.axes.bearing.glides = false;

    next.gestures.drag.fields = MLN_GESTURE_DRAG_OPTION_ROTATE_BEARING_PER_PX
        | MLN_GESTURE_DRAG_OPTION_ROTATE_PITCH_PER_PX
        | MLN_GESTURE_DRAG_OPTION_ROTATE_ANCHOR;
    next.gestures.drag.rotate_bearing_per_px = 0.8;
    next.gestures.drag.rotate_pitch_per_px = -0.3;
    next.gestures.drag.rotate_anchor = MLN_GESTURE_ANCHOR_FOCAL_POINT;

    next.gestures.pinch.fields = MLN_GESTURE_PINCH_OPTION_PAN
        | MLN_GESTURE_PINCH_OPTION_ROTATE_DURING_ZOOM
        | MLN_GESTURE_PINCH_OPTION_ZOOM_ANCHOR
        | MLN_GESTURE_PINCH_OPTION_PITCH_PER_PX;
    next.gestures.pinch.pan = false;
    next.gestures.pinch.rotate_during_zoom = false;
    next.gestures.pinch.zoom_anchor = MLN_GESTURE_ANCHOR_CAMERA_CENTER;
    next.gestures.pinch.pitch_per_px = -0.3;

    next.gestures.tap_drag.fields = MLN_GESTURE_TAP_DRAG_OPTION_ENABLED
        | MLN_GESTURE_TAP_DRAG_OPTION_ZOOM_PER_PX
        | MLN_GESTURE_TAP_DRAG_OPTION_ANCHOR;
    next.gestures.tap_drag.enabled = false;
    next.gestures.tap_drag.zoom_per_px = -0.01;
    next.gestures.tap_drag.anchor = MLN_GESTURE_ANCHOR_FOCAL_POINT;

    next.gestures.box_zoom.fields = MLN_GESTURE_BOX_ZOOM_OPTION_DURATION_MS;
    next.gestures.box_zoom.duration_ms = 0.0;

    next.gestures.deltas.fields = MLN_GESTURE_DELTA_OPTION_STEP_DURATION_MS | MLN_GESTURE_DELTA_OPTION_IDLE_MS;
    next.gestures.deltas.step_duration_ms = 300.0;
    next.gestures.deltas.idle_ms = 150.0;

    next.metrics.fields = MLN_GESTURE_METRIC_TOUCH_SLOP | MLN_GESTURE_METRIC_LONG_PRESS_MS;
    next.metrics.touch_slop = 12.0;
    next.metrics.long_press_ms = 400.0;

    // SAFETY: local arguments.
    assert_eq!(
        unsafe { mln_gesture_recognizer_set_options(recognizer, &raw const next, NO_DIAGNOSTIC) },
        MLN_STATUS_OK
    );
    let held = held(recognizer);
    assert_eq!(held.axes.pan.momentum, Some(MomentumDecay { min_speed: 40.0, ..MomentumDecay::ANDROID_FLING }));
    assert_eq!(held.axes.zoom.snap, Some(MomentumSnap::ZOOM));
    assert_eq!(held.axes.bearing.notches, [Notch { spacing: 90.0, offset: 0.0, kind: 3 }]);
    assert_eq!(held.axes.bearing.momentum, None);
    assert_eq!(held.axes.bearing.snap, Some(MomentumSnap::BEARING));
    assert_eq!(held.axes.pitch, GestureOptions::default().axes.pitch);
    assert_eq!(
        held.gestures.drag,
        DragOptions {
            pan: true,
            rotate_bearing_per_px: 0.8,
            rotate_pitch_per_px: -0.3,
            rotate_anchor: GestureAnchor::FocalPoint,
        }
    );
    assert_eq!(
        held.gestures.pinch,
        PinchOptions {
            pan: false,
            rotate_during_zoom: false,
            zoom_anchor: GestureAnchor::CameraCenter,
            pitch_per_px: -0.3,
            ..PinchOptions::default()
        }
    );
    assert_eq!(
        held.gestures.tap_drag,
        TapDragOptions { enabled: false, zoom_per_px: -0.01, anchor: GestureAnchor::FocalPoint }
    );
    assert_eq!(held.gestures.double_tap.zoom_levels, 2.0);
    assert_eq!(held.gestures.box_zoom.duration, Duration::ZERO);
    assert_eq!(held.gestures.deltas.step_duration, Duration::from_millis(300));
    assert_eq!(held.gestures.deltas.idle, Duration::from_millis(150));
    assert_eq!(held.metrics.touch_slop, 12.0);
    assert_eq!(held.metrics.long_press, Duration::from_millis(400));

    // Settings of the other model, and settings out of range, fail and
    // change nothing.
    let mut bad = options();
    bad.axes.pan.fields = MLN_GESTURE_PAN_OPTION_MOMENTUM;
    bad.axes.pan.momentum.fields = MLN_MOMENTUM_DECAY_HALF_LIFE_MS;
    bad.axes.pan.momentum.half_life_ms = 100.0;
    let mut out = diagnostic();
    // SAFETY: local arguments.
    assert_eq!(
        unsafe { mln_gesture_recognizer_set_options(recognizer, &raw const bad, &raw mut *out) },
        MLN_STATUS_INVALID_ARGUMENT
    );
    assert_eq!(message(&out), "the momentum of pan sets a setting of friction on a curve");

    let mut bad = options();
    bad.gestures.tap_drag.fields = MLN_GESTURE_TAP_DRAG_OPTION_ANCHOR;
    bad.gestures.tap_drag.anchor = 2;
    assert_eq!(create_recognizer(map, Some(&bad)).unwrap_err(), "tap_drag.anchor 2 is out of range");

    let mut bad = options();
    bad.gestures.tap_drag.fields = MLN_GESTURE_TAP_DRAG_OPTION_ZOOM_PER_PX;
    bad.gestures.tap_drag.zoom_per_px = f64::INFINITY;
    assert_eq!(create_recognizer(map, Some(&bad)).unwrap_err(), "gesture rates and tap zoom levels must be finite");

    let mut bad = options();
    bad.metrics.fields = MLN_GESTURE_METRIC_LONG_PRESS_MS;
    bad.metrics.long_press_ms = 0.0;
    assert!(create_recognizer(map, Some(&bad)).unwrap_err().contains("metrics.long_press_ms"));

    let mut bad = options();
    let zero = [mln_gesture_notch { spacing: 0.0, offset: 0.0, kind: 0 }];
    bad.axes.zoom.fields = MLN_GESTURE_AXIS_OPTION_NOTCHES;
    bad.axes.zoom.notches = zero.as_ptr();
    bad.axes.zoom.notch_count = 1;
    assert!(create_recognizer(map, Some(&bad)).unwrap_err().contains("a notch of zoom"));
    // SAFETY: local arguments.
    assert_eq!(
        unsafe { mln_gesture_recognizer_set_options(recognizer, &raw const bad, NO_DIAGNOSTIC) },
        MLN_STATUS_INVALID_ARGUMENT
    );
    assert_eq!(self::held(recognizer), held);

    mln_gesture_recognizer_release(recognizer);
    release_map(map);
    release(runtime);
}

fn drag_decision(id: u32, drag_action: u32) -> mln_gesture_input {
    input(
        MLN_GESTURE_INPUT_DRAG_DECISION,
        mln_gesture_input_data { drag_decision: mln_gesture_drag_decision { id, drag_action } },
    )
}

#[test]
fn deferred_drag_waits_for_host_decision() {
    let runtime = create();
    let map = create_map(runtime, &map_options(1.0));
    let recognizer = create_recognizer(map, None).unwrap();

    // Deferred drag emits DRAG_PENDING with origin and position, then pans on decision.
    let (status, pressed) = handle(recognizer, &down(1, 10.0, 16.0, MLN_GESTURE_DRAG_DEFER, 0), 0.0);
    assert_eq!((status, pressed.pointer_gesture_active), (MLN_STATUS_OK, false));
    let (status, pending) = handle(recognizer, &pointer(MLN_GESTURE_INPUT_POINTER_MOVE, 1, 30.0, 16.0), 16.0);
    assert_eq!(
        (status, pending.handled, pending.pointer_gesture_active, pending.event_count),
        (MLN_STATUS_OK, true, false, 1)
    );
    assert_eq!(pending.events[0].type_, MLN_GESTURE_EVENT_DRAG_PENDING);
    // SAFETY: a drag pending event carries its `drag_pending` member.
    let event = unsafe { pending.events[0].data.drag_pending };
    assert_eq!(
        (event.id, event.origin.x, event.origin.y, event.position.x, event.position.y),
        (1, 10.0, 16.0, 30.0, 16.0)
    );
    let (status, decided) = handle(recognizer, &drag_decision(1, MLN_GESTURE_DRAG_PAN), 24.0);
    assert_eq!((status, decided.handled, decided.pointer_gesture_active), (MLN_STATUS_OK, true, true));
    let (_, lifted) = handle(recognizer, &pointer(MLN_GESTURE_INPUT_POINTER_UP, 1, 30.0, 16.0), 1000.0);
    assert!(!lifted.pointer_gesture_active);
    let camera = map::resolve(map).unwrap().map.camera().and_then(Completion::wait).unwrap().camera;
    assert!(camera.center.longitude() < 0.0, "{:?}", camera.center);

    // Resolving to NONE keeps the camera where it was.
    let before = camera.center;
    handle(recognizer, &down(2, 10.0, 16.0, MLN_GESTURE_DRAG_DEFER, 0), 1100.0);
    handle(recognizer, &pointer(MLN_GESTURE_INPUT_POINTER_MOVE, 2, 40.0, 16.0), 1116.0);
    let (_, declined) = handle(recognizer, &drag_decision(2, MLN_GESTURE_DRAG_NONE), 1124.0);
    assert_eq!((declined.handled, declined.pointer_gesture_active), (true, false));
    let (_, ignored_move) = handle(recognizer, &pointer(MLN_GESTURE_INPUT_POINTER_MOVE, 2, 70.0, 16.0), 1140.0);
    assert_eq!((ignored_move.handled, ignored_move.pointer_gesture_active), (false, false));
    handle(recognizer, &pointer(MLN_GESTURE_INPUT_POINTER_UP, 2, 70.0, 16.0), 2000.0);
    let after = map::resolve(map).unwrap().map.camera().and_then(Completion::wait).unwrap().camera.center;
    assert_abs_diff_eq!(after.longitude(), before.longitude(), epsilon = 1e-9);

    mln_gesture_recognizer_release(recognizer);
    release_map(map);
    release(runtime);
}

#[test]
fn pinch_waits_for_touch_slop_and_reports_pointer_gesture_active() {
    let runtime = create();
    let map = create_map(runtime, &map_options(1.0));
    let mut opts = options();
    opts.metrics.fields = MLN_GESTURE_METRIC_TOUCH_SLOP;
    opts.metrics.touch_slop = 18.0;
    let recognizer = create_recognizer(map, Some(&opts)).unwrap();

    let touch_down = |id: u32, x: f64, y: f64| {
        let down = mln_gesture_pointer_down {
            id,
            kind: MLN_POINTER_KIND_TOUCH,
            position: point(x, y),
            drag_action: MLN_GESTURE_DRAG_PAN,
            flags: MLN_GESTURE_POINTER_ALLOW_PINCH | MLN_GESTURE_POINTER_ALLOW_TAP_DRAG,
        };
        input(MLN_GESTURE_INPUT_POINTER_DOWN, mln_gesture_input_data { pointer_down: down })
    };

    assert!(!handle(recognizer, &touch_down(1, 90.0, 150.0), 0.0).1.pointer_gesture_active);
    assert!(!handle(recognizer, &touch_down(2, 210.0, 150.0), 0.0).1.pointer_gesture_active);

    // 10 px spread exceeds pinch_zoom_threshold (0.1 levels) but stays below touch_slop (18 px).
    assert!(
        !handle(recognizer, &pointer(MLN_GESTURE_INPUT_POINTER_MOVE, 1, 80.0, 150.0), 16.0).1.pointer_gesture_active
    );
    assert!(
        !handle(recognizer, &pointer(MLN_GESTURE_INPUT_POINTER_MOVE, 2, 220.0, 150.0), 16.0).1.pointer_gesture_active
    );

    // Crossing touch_slop claims the pinch.
    handle(recognizer, &pointer(MLN_GESTURE_INPUT_POINTER_MOVE, 1, 60.0, 150.0), 32.0);
    let (status, active) = handle(recognizer, &pointer(MLN_GESTURE_INPUT_POINTER_MOVE, 2, 240.0, 150.0), 32.0);
    assert_eq!((status, active.handled, active.pointer_gesture_active), (MLN_STATUS_OK, true, true));

    handle(recognizer, &pointer(MLN_GESTURE_INPUT_POINTER_CANCEL, 1, 60.0, 150.0), 48.0);
    let (_, ended) = handle(recognizer, &pointer(MLN_GESTURE_INPUT_POINTER_CANCEL, 2, 240.0, 150.0), 48.0);
    assert!(!ended.pointer_gesture_active);

    mln_gesture_recognizer_release(recognizer);
    release_map(map);
    release(runtime);
}

fn confirm_tap(id: u32) -> mln_gesture_input {
    input(MLN_GESTURE_INPUT_CONFIRM_TAP, mln_gesture_input_data { confirm_tap: mln_gesture_confirm_tap { id } })
}

#[test]
fn confirm_tap_reports_single_tap_immediately_and_blocks_double_tap() {
    let runtime = create();
    let map = create_map(runtime, &map_options(1.0));
    let mut opts = options();
    opts.axes.bearing.fields = MLN_GESTURE_AXIS_OPTION_NOTCHES;
    let recognizer = create_recognizer(map, Some(&opts)).unwrap();

    handle(recognizer, &down(1, 20.0, 24.0, MLN_GESTURE_DRAG_PAN, 0), 0.0);
    let (status, lifted) = handle(recognizer, &pointer(MLN_GESTURE_INPUT_POINTER_UP, 1, 20.0, 24.0), 50.0);
    assert_eq!((status, lifted.event_count, lifted.next_tick), (MLN_STATUS_OK, 1, MLN_GESTURE_NEXT_TICK_AT));
    assert_eq!(lifted.events[0].type_, MLN_GESTURE_EVENT_TAP);

    let (status, confirmed) = handle(recognizer, &confirm_tap(1), 60.0);
    assert_eq!(
        (status, confirmed.handled, confirmed.event_count, confirmed.next_tick),
        (MLN_STATUS_OK, true, 1, MLN_GESTURE_NEXT_TICK_NONE)
    );
    assert_eq!(confirmed.events[0].type_, MLN_GESTURE_EVENT_SINGLE_TAP);
    // SAFETY: a single tap event carries its `single_tap` member.
    let tap = unsafe { confirmed.events[0].data.single_tap };
    assert_eq!((tap.id, tap.position.x, tap.position.y), (1, 20.0, 24.0));

    // A quick second tap at the same point is not paired as a double tap.
    handle(recognizer, &down(2, 20.0, 24.0, MLN_GESTURE_DRAG_PAN, 0), 100.0);
    let (status, second) = handle(recognizer, &pointer(MLN_GESTURE_INPUT_POINTER_UP, 2, 20.0, 24.0), 150.0);
    assert_eq!((status, second.event_count), (MLN_STATUS_OK, 1));
    assert_eq!(second.events[0].type_, MLN_GESTURE_EVENT_TAP);

    // Wrong or stale id is ignored without error.
    let (status, ignored) = handle(recognizer, &confirm_tap(1), 160.0);
    assert_eq!((status, ignored.handled, ignored.event_count), (MLN_STATUS_OK, false, 0));

    mln_gesture_recognizer_release(recognizer);
    release_map(map);
    release(runtime);
}

#[test]
fn invalid_inputs_fail() {
    let runtime = create();
    let map = create_map(runtime, &map_options(1.0));
    let recognizer = create_recognizer(map, None).unwrap();
    let nan_delta = mln_gesture_delta { zoom: f64::NAN, ..zeroed() };
    let nan_anchor_delta = mln_gesture_delta { has_anchor: true, anchor: point(f64::NAN, 0.0), ..zeroed() };
    let nan_fling = mln_gesture_delta_end { has_fling: true, fling: mln_gesture_fling { zoom: f64::NAN, ..zeroed() } };
    for invalid in [
        input(11, zeroed()),
        input(MLN_GESTURE_INPUT_MODES, mln_gesture_input_data { modes: 8 }),
        input(MLN_GESTURE_INPUT_DELTA, mln_gesture_input_data { delta: nan_delta }),
        input(MLN_GESTURE_INPUT_DELTA, mln_gesture_input_data { delta: nan_anchor_delta }),
        down(1, f64::INFINITY, 0.0, MLN_GESTURE_DRAG_PAN, 0),
        down(1, 0.0, 0.0, 5, 0),
        down(1, 0.0, 0.0, MLN_GESTURE_DRAG_PAN, 8),
        input(MLN_GESTURE_INPUT_DELTA_END, mln_gesture_input_data { delta_end: nan_fling }),
        drag_decision(1, MLN_GESTURE_DRAG_DEFER),
        drag_decision(1, 5),
    ] {
        assert_eq!(handle(recognizer, &invalid, 0.0).0, MLN_STATUS_INVALID_ARGUMENT, "input {}", invalid.type_);
    }
    mln_gesture_recognizer_release(recognizer);
    release_map(map);
    release(runtime);
}

#[test]
fn unmasked_option_bytes_are_never_read() {
    let runtime = create();
    let map = create_map(runtime, &map_options(1.0));

    // Fill the whole options struct with `0xAA` (invalid as a Rust `bool`,
    // non-zero pointers, out-of-range enums) and initialize only `size`, the
    // sub-struct `fields` masks, and the single member selected by a bit.
    let mut raw = core::mem::MaybeUninit::<mln_gesture_options>::uninit();
    // SAFETY: writing `0xAA` into every byte of `raw`, then initializing only
    // `size`, the sub-struct `fields` masks, and the masked members.
    unsafe {
        core::ptr::write_bytes(raw.as_mut_ptr().cast::<u8>(), 0xAA, size_of::<mln_gesture_options>());
        let ptr = raw.as_mut_ptr();
        (&raw mut (*ptr).size).write(size_of::<mln_gesture_options>() as u32);
        (&raw mut (*ptr).axes.pan.fields).write(MLN_GESTURE_PAN_OPTION_ENABLED);
        (&raw mut (*ptr).axes.pan.enabled).write(false);
        (&raw mut (*ptr).axes.zoom.fields).write(0);
        (&raw mut (*ptr).axes.bearing.fields).write(0);
        (&raw mut (*ptr).axes.pitch.fields).write(0);
        (&raw mut (*ptr).gestures.drag.fields).write(0);
        (&raw mut (*ptr).gestures.pinch.fields).write(0);
        (&raw mut (*ptr).gestures.tap_drag.fields).write(0);
        (&raw mut (*ptr).gestures.double_tap.fields).write(0);
        (&raw mut (*ptr).gestures.two_finger_tap.fields).write(0);
        (&raw mut (*ptr).gestures.box_zoom.fields).write(0);
        (&raw mut (*ptr).gestures.deltas.fields).write(0);
        (&raw mut (*ptr).metrics.fields).write(0);
    }

    let mut recognizer = 0;
    // SAFETY: `raw` satisfies the masked-options contract.
    assert_eq!(
        unsafe { mln_gesture_recognizer_create(map, raw.as_ptr(), &raw mut recognizer, NO_DIAGNOSTIC) },
        MLN_STATUS_OK
    );
    assert!(!held(recognizer).axes.pan.enabled);

    // SAFETY: update one masked field while leaving all other bytes `0xAA`.
    unsafe {
        let ptr = raw.as_mut_ptr();
        (&raw mut (*ptr).axes.pan.fields).write(0);
        (&raw mut (*ptr).gestures.pinch.fields).write(MLN_GESTURE_PINCH_OPTION_ROTATE_DURING_ZOOM);
        (&raw mut (*ptr).gestures.pinch.rotate_during_zoom).write(false);
        assert_eq!(mln_gesture_recognizer_set_options(recognizer, raw.as_ptr(), NO_DIAGNOSTIC), MLN_STATUS_OK);
    }
    assert!(!held(recognizer).axes.pan.enabled);
    assert!(!held(recognizer).gestures.pinch.rotate_during_zoom);

    mln_gesture_recognizer_release(recognizer);
    release_map(map);
    release(runtime);
}
