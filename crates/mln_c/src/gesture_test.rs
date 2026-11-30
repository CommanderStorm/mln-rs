use approx::assert_abs_diff_eq;
use mln_runtime::Completion;

use super::*;
use crate::diagnostic::tests::{diagnostic, message};
use crate::generated::types::{
    MLN_STATUS_INVALID_ARGUMENT, MLN_STATUS_OK, mln_gesture_delta, mln_gesture_delta_end, mln_gesture_fling,
    mln_gesture_input_data, mln_gesture_pointer, mln_gesture_pointer_down, mln_screen_point,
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

fn input(type_: u32, data: mln_gesture_input_data) -> mln_gesture_input {
    mln_gesture_input { size: size_of::<mln_gesture_input>() as u32, type_, data }
}

fn down(id: u32, x: f64, y: f64, modes: u32) -> mln_gesture_input {
    let down = mln_gesture_pointer_down { id, kind: MLN_POINTER_KIND_MOUSE, position: point(x, y), modes };
    input(MLN_GESTURE_INPUT_POINTER_DOWN, mln_gesture_input_data { pointer_down: down })
}

fn pointer(type_: u32, id: u32, x: f64, y: f64) -> mln_gesture_input {
    let pointer = mln_gesture_pointer { id, position: point(x, y) };
    let data = match type_ {
        MLN_GESTURE_INPUT_POINTER_MOVE => mln_gesture_input_data { pointer_move: pointer },
        MLN_GESTURE_INPUT_POINTER_UP => mln_gesture_input_data { pointer_up: pointer },
        _ => mln_gesture_input_data { pointer_cancel: pointer },
    };
    input(type_, data)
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
    assert_eq!(handle(recognizer, &down(1, 10.0, 16.0, 0), 0.0).0, MLN_STATUS_OK);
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

    let delta = mln_gesture_delta { position: point(32.0, 16.0), discrete: true, zoom: 1.0, ..zeroed() };
    let (status, result) = handle(recognizer, &input(MLN_GESTURE_INPUT_DELTA, mln_gesture_input_data { delta }), 0.0);
    assert_eq!((status, result.handled, result.next_tick), (MLN_STATUS_OK, true, MLN_GESTURE_NEXT_TICK_FRAME));
    let mut time = 0.0;
    while tick(recognizer, time).next_tick != MLN_GESTURE_NEXT_TICK_NONE {
        time += 16.0;
        assert!(time < 2000.0, "the delta idles");
    }
    assert_abs_diff_eq!(zoom(map), 1.0, epsilon = 1e-6);

    let time = time + 1000.0;
    let (_, result) = handle(recognizer, &down(2, 30.0, 16.0, 0), time);
    assert_eq!((result.next_tick, result.next_tick_ms), (MLN_GESTURE_NEXT_TICK_AT, time + 500.0));
    let result = tick(recognizer, result.next_tick_ms);
    assert_eq!(result.event_count, 1);
    let event = result.events[0];
    assert_eq!(event.type_, MLN_GESTURE_EVENT_LONG_PRESS);
    // SAFETY: a long press event carries its `long_press` member.
    let long_press = unsafe { event.data.long_press };
    assert_eq!((long_press.id, long_press.position.x, long_press.position.y), (2, 30.0, 16.0));

    mln_gesture_recognizer_release(recognizer);
    release_map(map);
    release(runtime);
}

#[test]
fn each_mode_bit_sets_only_its_own_mode() {
    // invalid_inputs_fail checks that an unknown bit fails.
    let none = Modes::default();
    for (bits, expected) in [
        (0, none),
        (MLN_GESTURE_MODE_ROTATE, Modes { rotate: true, ..none }),
        (MLN_GESTURE_MODE_BOX_ZOOM, Modes { box_zoom: true, ..none }),
        (MLN_GESTURE_MODE_ZOOM_OUT, Modes { zoom_out: true, ..none }),
    ] {
        assert_eq!(modes(bits).unwrap(), expected, "bits {bits:#x}");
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

    let delta = mln_gesture_delta { position: point(32.0, 16.0), pan: point(10.0, 0.0), ..zeroed() };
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
    created.fields = MLN_GESTURE_OPTION_DOUBLE_TAP_ZOOM;
    created.double_tap_zoom = 2.0;
    let recognizer = create_recognizer(map, Some(&created)).unwrap();
    let mut expected = GestureOptions::default();
    expected.double_tap_zoom = 2.0;
    assert_eq!(held(recognizer), expected);

    // A new model starts from its defaults: a curve from Android's fling.
    let mut next = options();
    next.pan.fields = MLN_GESTURE_PAN_OPTION_MOMENTUM;
    next.pan.momentum.fields = MLN_MOMENTUM_DECAY_MODEL | MLN_MOMENTUM_DECAY_MIN_SPEED;
    next.pan.momentum.model = MLN_MOMENTUM_DECAY_MODEL_CURVE;
    next.pan.momentum.min_speed = 40.0;
    next.zoom.fields = MLN_GESTURE_AXIS_OPTION_SNAPS;
    next.zoom.snaps = true;
    let notches = [mln_gesture_notch { spacing: 90.0, offset: 0.0, kind: 3 }];
    next.bearing.fields = MLN_GESTURE_AXIS_OPTION_NOTCHES | MLN_GESTURE_AXIS_OPTION_GLIDES;
    next.bearing.notches = notches.as_ptr();
    next.bearing.notch_count = notches.len();
    next.bearing.glides = false;
    next.fields = MLN_GESTURE_OPTION_TAP_DRAG_ZOOM | MLN_GESTURE_OPTION_TAP_DRAG_ANCHOR;
    next.tap_drag_zoom = -0.01;
    next.tap_drag_anchor = MLN_GESTURE_TAP_DRAG_ANCHOR_PRESS;
    // SAFETY: local arguments.
    assert_eq!(
        unsafe { mln_gesture_recognizer_set_options(recognizer, &raw const next, NO_DIAGNOSTIC) },
        MLN_STATUS_OK
    );
    let held = held(recognizer);
    assert_eq!(held.pan.momentum, Some(MomentumDecay { min_speed: 40.0, ..MomentumDecay::ANDROID_FLING }));
    assert_eq!(held.zoom.snap, Some(MomentumSnap::ZOOM));
    assert_eq!(held.bearing.notches, [Notch { spacing: 90.0, offset: 0.0, kind: 3 }]);
    assert_eq!(held.bearing.momentum, None);
    assert_eq!(held.bearing.snap, Some(MomentumSnap::BEARING));
    assert_eq!(held.pitch, GestureOptions::default().pitch);
    assert_eq!((held.tap_drag_zoom, held.tap_drag_anchor), (-0.01, TapDragAnchor::Press));
    assert_eq!(held.double_tap_zoom, 2.0);

    // Settings of the other model, and settings out of range, fail and
    // change nothing.
    let mut bad = options();
    bad.pan.fields = MLN_GESTURE_PAN_OPTION_MOMENTUM;
    bad.pan.momentum.fields = MLN_MOMENTUM_DECAY_HALF_LIFE_MS;
    bad.pan.momentum.half_life_ms = 100.0;
    let mut out = diagnostic();
    // SAFETY: local arguments.
    assert_eq!(
        unsafe { mln_gesture_recognizer_set_options(recognizer, &raw const bad, &raw mut *out) },
        MLN_STATUS_INVALID_ARGUMENT
    );
    assert_eq!(message(&out), "the momentum of pan sets a setting of friction on a curve");
    let mut bad = options();
    bad.fields = MLN_GESTURE_OPTION_TAP_DRAG_ANCHOR;
    bad.tap_drag_anchor = 2;
    assert_eq!(create_recognizer(map, Some(&bad)).unwrap_err(), "tap_drag_anchor 2 is out of range");
    let mut bad = options();
    bad.fields = MLN_GESTURE_OPTION_TAP_DRAG_ZOOM;
    bad.tap_drag_zoom = f64::INFINITY;
    assert_eq!(
        create_recognizer(map, Some(&bad)).unwrap_err(),
        "the zooms of taps and double-tap drags must be finite"
    );
    let mut bad = options();
    let zero = [mln_gesture_notch { spacing: 0.0, offset: 0.0, kind: 0 }];
    bad.zoom.fields = MLN_GESTURE_AXIS_OPTION_NOTCHES;
    bad.zoom.notches = zero.as_ptr();
    bad.zoom.notch_count = 1;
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

#[test]
fn invalid_inputs_fail() {
    let runtime = create();
    let map = create_map(runtime, &map_options(1.0));
    let recognizer = create_recognizer(map, None).unwrap();
    let nan_delta = mln_gesture_delta { zoom: f64::NAN, ..zeroed() };
    let nan_fling = mln_gesture_delta_end { has_fling: true, fling: mln_gesture_fling { zoom: f64::NAN, ..zeroed() } };
    for invalid in [
        input(9, zeroed()),
        input(MLN_GESTURE_INPUT_MODES, mln_gesture_input_data { modes: 8 }),
        input(MLN_GESTURE_INPUT_DELTA, mln_gesture_input_data { delta: nan_delta }),
        down(1, f64::INFINITY, 0.0, 0),
        input(MLN_GESTURE_INPUT_DELTA_END, mln_gesture_input_data { delta_end: nan_fling }),
    ] {
        assert_eq!(handle(recognizer, &invalid, 0.0).0, MLN_STATUS_INVALID_ARGUMENT, "input {}", invalid.type_);
    }
    mln_gesture_recognizer_release(recognizer);
    release_map(map);
    release(runtime);
}
