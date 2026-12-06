// The rig holds the transform's clock and moves it a frame at a time: each
// frame samples the animations 16 ms after the one before, and commands
// start at the latest frame's time, however slowly the test runs. The
// rig's camera is a bare transform (`TestCamera`), which needs no renderer.

use std::ops::{Deref, DerefMut};

use approx::assert_abs_diff_eq;
use mln_style::geo::{LatLng, LatLngBounds, WrapMode};
use mln_style::hash::HashMap;
use mln_style::size::Size;
use mln_style::time::Instant;
use mln_style::types::ProjectionDefinition;

use super::*;
use crate::camera::transform::{CameraCommandId, Transform, TransformEvent};
use crate::camera::{CameraLimits, ConstrainMode, MomentumDecay, MomentumSnap, ViewProjection};
use crate::gestures::{Axis, Notch};
use crate::map::{CameraChange, CameraParts};

/// A transform as the recognizer's camera. It sets its releases' commands'
/// ends, and keeps each camera change that started.
struct TestCamera {
    transform: Transform,
    /// Where the end of each release's command goes, until it ends.
    ends: HashMap<CameraCommandId, PendingEnd>,
    changes: Vec<CameraChange>,
}

impl TestCamera {
    /// Takes what the transform reported.
    fn take_events(&mut self) {
        for event in self.transform.drain_events() {
            match event {
                TransformEvent::CommandEnded(end) => {
                    if let Some(pending) = self.ends.remove(&end.command) {
                        pending.set(end.end);
                    }
                }
                TransformEvent::CameraWillChange(change) => self.changes.push(change),
                _ => {}
            }
        }
    }
}

impl Deref for TestCamera {
    type Target = Transform;

    fn deref(&self) -> &Transform {
        &self.transform
    }
}

impl DerefMut for TestCamera {
    fn deref_mut(&mut self) -> &mut Transform {
        &mut self.transform
    }
}

impl GestureCamera for TestCamera {
    fn viewport(&self) -> ScreenCoordinate {
        let size = self.transform.state().view().size();
        ScreenCoordinate::new(f64::from(size.width), f64::from(size.height))
    }

    fn camera(&self) -> CameraOptions {
        self.transform.camera_options(None)
    }

    fn zoom_range(&self) -> (f64, f64) {
        let state = self.transform.state();
        crate::gestures::zoom_range(state, state.view().center(WrapMode::Unwrapped).latitude())
    }

    fn lat_lng_for_pixel(&self, pixel: ScreenCoordinate) -> Option<LatLng> {
        self.transform.screen_coordinate_to_lat_lng(&pixel, WrapMode::Unwrapped).ok()
    }

    fn apply_camera_delta(&mut self, delta: &CameraDelta) {
        let applied = self.transform.apply_camera_delta(delta);
        assert!(applied.is_ok(), "{applied:?}");
        self.take_events();
    }

    fn release(&mut self, delta: &CameraDelta) -> PendingEnd {
        let command = self.transform.apply_camera_delta(delta).expect("a valid delta");
        let end = PendingEnd::default();
        self.ends.insert(command, end.clone());
        self.take_events();
        end
    }

    fn update_camera(&mut self, update: &CameraUpdate) {
        self.transform.update_camera(update);
        self.take_events();
    }

    fn cancel_transitions_with_id(&mut self, transition_id: u64) {
        self.transform.cancel_transitions_with_id(transition_id);
        self.take_events();
    }
}

fn transform() -> Transform {
    let mut transform = Transform::new(ConstrainMode::HeightOnly);
    transform.resize(Size::new(800, 600)).unwrap();
    transform.jump_to(&CameraOptions {
        center: Some(LatLng::new(35.68, 139.7).unwrap()),
        zoom: Some(12.0),
        ..Default::default()
    });
    transform
}

fn p(x: f64, y: f64) -> ScreenCoordinate {
    ScreenCoordinate::new(x, y)
}

fn distance(a: ScreenCoordinate, b: ScreenCoordinate) -> f64 {
    (a.x - b.x).hypot(a.y - b.y)
}

const ROTATE: Modes = Modes { rotate: true, box_zoom: false, zoom_out: false };
const BOX: Modes = Modes { rotate: false, box_zoom: true, zoom_out: false };

/// A discrete delta, as a host maps a wheel's `n` detents: a third of a level
/// each, scrolling down zooming out.
fn detents(at: ScreenCoordinate, n: f64) -> Input {
    zoom_delta(at, true, -n / 3.0)
}

/// A continuous delta, as a host maps a trackpad's scroll: 1/300 level per
/// pixel, scrolling down zooming out.
fn pixels(at: ScreenCoordinate, px: f64) -> Input {
    zoom_delta(at, false, -px / 300.0)
}

fn zoom_delta(position: ScreenCoordinate, discrete: bool, zoom: f64) -> Input {
    Input::Delta { anchor: Some(position), discrete, pan: p(0.0, 0.0), zoom, bearing: 0.0, pitch: 0.0 }
}

/// A discrete delta that pans, turns or tilts, as a host maps a key.
fn key(pan: ScreenCoordinate, bearing: f64, pitch: f64) -> Input {
    Input::Delta { anchor: None, discrete: true, pan, zoom: 0.0, bearing, pitch }
}

struct Rig {
    input: GestureRecognizer<TestCamera>,
    now: f64,
    time: Instant,
}

impl Rig {
    fn new() -> Self {
        Self::with(&GestureOptions::default())
    }

    fn with(options: &GestureOptions) -> Self {
        let mut camera = transform();
        let time = crate::tests::hold_clock(&camera.frame_clock());
        camera.drain_events().for_each(drop);
        let camera = TestCamera { transform: camera, ends: HashMap::default(), changes: Vec::new() };
        Rig { input: GestureRecognizer::with_options(camera, options.clone()).unwrap(), now: 1000.0, time }
    }

    fn center(&self) -> LatLng {
        self.input.camera.camera().center.unwrap()
    }

    fn zoom(&self) -> f64 {
        self.input.camera.camera().zoom.unwrap()
    }

    fn bearing(&self) -> f64 {
        self.input.camera.camera().bearing.unwrap()
    }

    fn pitch(&self) -> f64 {
        self.input.camera.camera().pitch.unwrap()
    }

    fn unproject(&self, at: ScreenCoordinate) -> LatLng {
        self.input.camera.lat_lng_for_pixel(at).unwrap()
    }

    fn project(&self, ground: LatLng) -> ScreenCoordinate {
        self.input.camera.lat_lng_to_screen_coordinate(&ground)
    }

    fn send(&mut self, input: Input) {
        self.input.handle(input, self.now);
    }

    fn down(&mut self, id: u32, kind: PointerKind, x: f64, y: f64) {
        self.down_action(id, kind, x, y, DragAction::Pan, PointerFlags::for_kind(kind));
    }

    fn down_action(
        &mut self,
        id: u32,
        kind: PointerKind,
        x: f64,
        y: f64,
        drag_action: DragAction,
        flags: PointerFlags,
    ) {
        self.send(Input::PointerDown { id, kind, position: p(x, y), drag_action, flags });
    }

    fn down_with(&mut self, id: u32, kind: PointerKind, x: f64, y: f64, modes: Modes) {
        let drag_action = if modes.rotate {
            DragAction::Rotate
        } else if modes.box_zoom {
            DragAction::BoxZoom
        } else {
            DragAction::Pan
        };
        let mut flags = PointerFlags::for_kind(kind);
        flags.zoom_out = modes.zoom_out;
        self.down_action(id, kind, x, y, drag_action, flags);
    }

    fn to(&mut self, id: u32, x: f64, y: f64) {
        self.send(Input::PointerMove { id, position: p(x, y) });
    }

    fn up(&mut self, id: u32, x: f64, y: f64) {
        self.send(Input::PointerUp { id, position: p(x, y) });
    }

    /// One update of a pinch the platform recognized around (200, 200), as a
    /// host sends it: scaling by `scale` and turning the fingers `rotation`
    /// degrees clockwise.
    fn pinch(&mut self, scale: f64, rotation: f64) {
        let (anchor, pan) = (Some(p(200.0, 200.0)), p(0.0, 0.0));
        self.send(Input::Delta { anchor, discrete: false, pan, zoom: scale.log2(), bearing: -rotation, pitch: 0.0 });
    }

    /// A scroll the platform recognized, as Android Auto's `onScroll`: the
    /// content moves `dx` px right, at once.
    fn scroll(&mut self, dx: f64) {
        self.send(Input::Delta { anchor: None, discrete: false, pan: p(dx, 0.0), zoom: 0.0, bearing: 0.0, pitch: 0.0 });
    }

    fn delta_end(&mut self, fling: Option<Fling>) -> bool {
        self.input.handle(Input::DeltaEnd { fling }, self.now)
    }

    /// One display frame: 16 ms on, for the recognizer and the transform.
    /// Returns whether either needs another.
    fn frame(&mut self) -> bool {
        self.now += 16.0;
        // The recognizer has work of its own: deltas easing or idling, or a
        // deadline. Frames that only watch a gesture for notches wait for
        // input.
        let next = self.input.tick(self.now);
        let gesture = self.input.deltas.is_some() || matches!(next, Some(NextTick::At(_)));
        self.time += Duration::from_millis(16);
        self.input.camera.update_transitions(Some(self.time));
        self.input.camera.frame_clock().hold(Some(self.time));
        self.input.camera.take_events();
        gesture || self.input.camera.in_transition()
    }

    /// Runs frames until nothing moves; returns how many.
    fn settle(&mut self) -> u32 {
        let mut frames = 0;
        while self.frame() {
            frames += 1;
            assert!(frames < 1000, "settles");
        }
        frames
    }

    /// A mouse drag from `x` to the right at `speed` px per 16 ms move,
    /// released at once; returns where the ground under its start ends up
    /// once everything settles, relative to the release point.
    fn fling(&mut self, x: f64, speed: f64) -> f64 {
        let ground = self.unproject(p(x, 300.0));
        self.down(1, PointerKind::Mouse, x, 300.0);
        let mut at = x;
        for _ in 0..8 {
            self.now += 16.0;
            at += speed;
            self.to(1, at, 300.0);
        }
        self.up(1, at, 300.0);
        self.settle();
        self.project(ground).x - at
    }
}

#[test]
fn dragging_pans_and_glides_on() {
    let mut rig = Rig::new();
    let ground = rig.unproject(p(400.0, 300.0));
    rig.down(1, PointerKind::Mouse, 400.0, 300.0);
    assert!(rig.input.camera.is_gesture_in_progress());
    for i in 1..=10 {
        rig.now += 16.0;
        rig.to(1, 400.0 + 10.0 * f64::from(i), 300.0);
        rig.frame();
    }
    // The ground under the pointer follows it.
    let under = rig.project(ground);
    assert!(distance(under, p(500.0, 300.0)) < 1e-6, "{under:?}");
    rig.up(1, 500.0, 300.0);
    // The gesture lasts until its glide ends.
    assert!(rig.input.camera.is_gesture_in_progress());
    let frames = rig.settle();
    assert!(!rig.input.camera.is_gesture_in_progress());
    // 10 px every 32 ms, released a frame after the last move: the window
    // starts at the move 112 ms before the release, 30 px back, so
    // 267.9 px/s on average. The pan friction (half-life
    // 140 ms, stopping at 10 px/s) glides (267.9 − 10) / (ln 2 / 0.14 s) =
    // 52.1 px over ln(26.79) / (ln 2 / 0.14 s) = 664 ms.
    assert!((40..=43).contains(&frames), "momentum runs for a while: {frames}");
    let after = rig.project(ground);
    let glide = (30.0 / 0.112 - 10.0) / (std::f64::consts::LN_2 / 0.14);
    assert_abs_diff_eq!(after.x, 500.0 + glide, epsilon = 0.01);
    assert_abs_diff_eq!(after.y, 300.0, epsilon = 1e-6);
    assert!(rig.input.take_events().is_empty(), "a drag isn't a click");
}

#[test]
fn holding_still_before_release_stops_momentum() {
    let mut rig = Rig::new();
    rig.down(1, PointerKind::Mouse, 400.0, 300.0);
    rig.now += 16.0;
    rig.to(1, 450.0, 300.0);
    rig.now += 300.0;
    rig.up(1, 450.0, 300.0);
    assert!(!rig.input.camera.in_transition());
    assert!(!rig.input.camera.is_gesture_in_progress());
}

#[test]
fn taps_report_and_a_double_tap_zooms_in_around_it() {
    let mut rig = Rig::new();
    rig.down(1, PointerKind::Mouse, 200.0, 200.0);
    rig.to(1, 201.0, 200.0);
    rig.up(1, 201.0, 200.0);
    let position = p(201.0, 200.0);
    assert_eq!(rig.input.take_events(), [GestureEvent::Tap { id: 1, position }]);
    rig.now += 100.0;
    let ground = rig.unproject(position);
    rig.down(1, PointerKind::Mouse, 201.0, 200.0);
    rig.up(1, 201.0, 200.0);
    let double = [GestureEvent::Tap { id: 1, position }, GestureEvent::DoubleTap { id: 1, position }];
    assert_eq!(rig.input.take_events(), double);
    rig.settle();
    assert_abs_diff_eq!(rig.zoom(), 13.0, epsilon = 1e-9);
    let under = rig.project(ground);
    assert!(distance(under, position) < 1e-6, "{under:?}");

    // A third tap starts over.
    rig.now += 100.0;
    rig.down(1, PointerKind::Mouse, 201.0, 200.0);
    rig.up(1, 201.0, 200.0);
    assert_eq!(rig.input.take_events(), [GestureEvent::Tap { id: 1, position }]);
}

#[test]
fn the_zoom_out_mode_turns_a_double_tap_out() {
    let mut rig = Rig::new();
    rig.send(Input::Modes(Modes { zoom_out: true, ..Modes::default() }));
    for _ in 0..2 {
        rig.down(1, PointerKind::Mouse, 200.0, 200.0);
        rig.up(1, 200.0, 200.0);
        rig.now += 100.0;
    }
    rig.settle();
    assert_abs_diff_eq!(rig.zoom(), 11.0, epsilon = 1e-9);
}

#[test]
fn a_press_held_still_is_a_long_press_and_no_tap() {
    let mut rig = Rig::new();
    rig.down(1, PointerKind::Touch, 200.0, 200.0);
    assert_eq!(rig.input.next_tick(), Some(NextTick::At(rig.now + 500.0)), "the press is timed");
    // Frames time the press: 32 × 16 ms passes 500 ms.
    for _ in 0..32 {
        rig.frame();
    }
    let position = p(200.0, 200.0);
    assert_eq!(rig.input.take_events(), [GestureEvent::LongPress { id: 1, position }]);
    assert_eq!(rig.input.next_tick(), None);
    rig.up(1, 200.0, 200.0);
    // Its lift is no tap, and starts no double tap.
    rig.now += 100.0;
    rig.down(1, PointerKind::Touch, 200.0, 200.0);
    rig.up(1, 200.0, 200.0);
    assert_eq!(rig.input.take_events(), [GestureEvent::Tap { id: 1, position }]);

    // Without frames, a press held that long reports its long press as it
    // lifts, and still no tap.
    rig.now += 1000.0;
    rig.input.tick(rig.now);
    rig.input.take_events();
    rig.down(1, PointerKind::Touch, 200.0, 200.0);
    rig.now += 600.0;
    rig.up(1, 200.0, 200.0);
    assert_eq!(rig.input.take_events(), [GestureEvent::LongPress { id: 1, position }]);

    // A press that moves past the click tolerance is a drag, not a long press.
    rig.now += 1000.0;
    rig.down(1, PointerKind::Touch, 200.0, 200.0);
    rig.now += 16.0;
    rig.to(1, 220.0, 200.0);
    for _ in 0..40 {
        rig.frame();
    }
    rig.up(1, 220.0, 200.0);
    assert_eq!(rig.input.take_events(), []);
}

#[test]
fn pinching_zooms_and_twisting_rotates_around_the_fingers() {
    let mut rig = Rig::new();
    let zoom = rig.zoom();
    rig.down(1, PointerKind::Touch, 300.0, 300.0);
    rig.down(2, PointerKind::Touch, 500.0, 300.0);
    let ground = rig.unproject(p(400.0, 300.0));
    // Spread to twice the distance and turn a quarter clockwise.
    for i in 1..=20 {
        let t = f64::from(i) / 20.0;
        let half = 100.0 * (1.0 + t);
        let angle = t * std::f64::consts::FRAC_PI_2;
        let (dx, dy) = (angle.cos() * half, angle.sin() * half);
        rig.now += 16.0;
        rig.to(1, 400.0 - dx, 300.0 - dy);
        rig.to(2, 400.0 + dx, 300.0 + dy);
        rig.frame();
    }
    // The first 0.1 levels of spread only arm the zoom.
    assert_abs_diff_eq!(rig.zoom(), zoom + 0.93, epsilon = 0.02);
    // Clockwise fingers turn the map clockwise: the bearing decreases, by
    // all but the 14 degrees (25 px of arc) that arm the rotation.
    assert_abs_diff_eq!(rig.bearing(), -76.5, epsilon = 1.0);
    let under = rig.project(ground);
    assert!(distance(under, p(400.0, 300.0)) < 1.0, "{under:?}");
}

#[test]
fn platform_pinches_zoom_turn_and_glide_when_they_end() {
    let mut rig = Rig::new();
    let ground = rig.unproject(p(200.0, 200.0));
    for _ in 0..10 {
        rig.now += 16.0;
        rig.pinch(2f64.powf(0.05), -2.0);
    }
    assert!(rig.input.is_active() && rig.input.camera.is_gesture_in_progress());
    // Half a level in, and 20 degrees counterclockwise: the bearing rises.
    assert_abs_diff_eq!(rig.zoom(), 12.5, epsilon = 1e-9);
    assert_abs_diff_eq!(rig.bearing(), 20.0, epsilon = 1e-9);
    let under = rig.project(ground);
    assert!(distance(under, p(200.0, 200.0)) < 1e-5, "{under:?}");
    assert!(rig.delta_end(None));
    assert!(!rig.input.is_active());
    assert!(rig.input.camera.is_gesture_in_progress(), "the gesture lasts through its glide");
    rig.settle();
    // 0.05 levels and 2 degrees per 16 ms glide on, as touch pinches do.
    assert!(rig.zoom() > 12.7, "{}", rig.zoom());
    assert!(rig.bearing() > 25.0, "{}", rig.bearing());
    assert!(!rig.input.camera.is_gesture_in_progress());
    let under = rig.project(ground);
    assert!(distance(under, p(200.0, 200.0)) < 1e-3, "the glide holds the center: {under:?}");
}

#[test]
fn cancelled_deltas_dont_glide_and_a_touch_takes_over() {
    let mut rig = Rig::new();
    for _ in 0..10 {
        rig.now += 16.0;
        rig.pinch(2f64.powf(0.05), 0.0);
    }
    assert!(rig.input.handle(Input::DeltaCancel, rig.now));
    assert_eq!(rig.settle(), 0);
    assert!(!rig.input.camera.is_gesture_in_progress());
    assert_abs_diff_eq!(rig.zoom(), 12.5, epsilon = 1e-9);
    assert!(!rig.input.handle(Input::DeltaCancel, rig.now), "nothing under way");

    // A touch takes the gesture over: the pinch joins it, and ends with it,
    // at the touch's speed.
    rig.pinch(2.0, 0.0);
    rig.down(1, PointerKind::Touch, 300.0, 300.0);
    rig.now += 16.0;
    rig.pinch(2.0, 0.0);
    assert_abs_diff_eq!(rig.zoom(), 14.5, epsilon = 1e-9);
    assert!(!rig.delta_end(None));
    assert!(!rig.input.handle(Input::DeltaCancel, rig.now));
    rig.up(1, 300.0, 300.0);
    rig.settle();
    assert_abs_diff_eq!(rig.zoom(), 14.5, epsilon = 1e-9);
}

#[test]
fn a_platform_pinch_held_still_before_it_ends_doesnt_glide() {
    let mut rig = Rig::new();
    for _ in 0..10 {
        rig.now += 16.0;
        rig.pinch(2f64.powf(0.05), 1.0);
    }
    rig.now += 100.0;
    assert!(rig.delta_end(None));
    let (zoom, bearing) = (rig.zoom(), rig.bearing());
    rig.settle();
    assert_abs_diff_eq!(rig.zoom(), zoom, epsilon = 1e-9);
    // Only the bearing snap could move it, and -10 degrees is past its 7.
    assert_abs_diff_eq!(rig.bearing(), bearing, epsilon = 1e-9);
}

#[test]
fn a_fling_releases_the_deltas_under_way_at_its_speed() {
    use crate::map::CameraChangeSource::{Gesture, Momentum};
    // Scrolls at 10 px per 16 ms, 625 px/s, then the platform's fling at
    // 1000 px/s, as Android Auto sends them.
    let mut rig = Rig::new();
    let ground = rig.unproject(p(400.0, 300.0));
    for _ in 0..8 {
        rig.now += 16.0;
        rig.scroll(10.0);
    }
    assert!(rig.delta_end(Some(Fling { pan: p(1000.0, 0.0), ..Fling::default() })));
    assert!(!rig.input.is_active());
    rig.settle();
    assert_abs_diff_eq!(rig.project(ground).x - 480.0, glide(1000.0), epsilon = 0.01);
    // One gesture, then its glide.
    let seen: Vec<_> = std::mem::take(&mut rig.input.camera.changes).into_iter().map(|change| change.source).collect();
    assert!(seen[..seen.len() - 1].iter().all(|&s| s == Gesture), "{seen:?}");
    assert_eq!(seen.last(), Some(&Momentum));

    // Without a fling, the scrolls glide at their own speed.
    let mut rig = Rig::new();
    let ground = rig.unproject(p(400.0, 300.0));
    for _ in 0..8 {
        rig.now += 16.0;
        rig.scroll(10.0);
    }
    assert!(rig.delta_end(None));
    rig.settle();
    assert_abs_diff_eq!(rig.project(ground).x - 480.0, glide(625.0), epsilon = 0.01);
}

#[test]
fn a_fling_without_deltas_is_a_gesture_of_its_own() {
    let mut rig = Rig::new();
    rig.input.camera.ease_to(
        &CameraOptions { bearing: Some(45.0), ..Default::default() },
        &AnimationOptions::new(Duration::from_millis(500)),
    );
    let ground = rig.unproject(p(200.0, 200.0));
    let fling = Fling { anchor: Some(p(200.0, 200.0)), pan: p(1000.0, 0.0), zoom: 2.0, ..Fling::default() };
    assert!(rig.delta_end(Some(fling)));
    assert!(rig.input.camera.is_gesture_in_progress(), "the gesture lasts through its glide");
    rig.settle();
    assert!(!rig.input.camera.is_gesture_in_progress());
    assert_eq!(rig.bearing(), 0.0, "the fling stopped the camera's animation");
    assert!(rig.zoom() > 12.2, "{}", rig.zoom());
    // The pan glides, and the zoom holds the fling's position.
    let moved = rig.project(ground);
    assert!(moved.x - 200.0 > glide(1000.0) - 1.0, "{moved:?}");

    // A fling of parts that are off, or with no speed, does nothing, and
    // nothing under way has nothing to end.
    let mut off = GestureOptions::default();
    off.axes.pan.enabled = false;
    let mut rig = Rig::with(&off);
    assert!(!rig.delta_end(Some(Fling { pan: p(1000.0, 0.0), ..Fling::default() })));
    assert!(!rig.delta_end(Some(Fling::default())));
    assert!(!rig.delta_end(None));
    assert!(!rig.input.camera.is_gesture_in_progress());
}

#[test]
fn a_fling_during_a_pointer_gesture_does_nothing() {
    let mut rig = Rig::new();
    rig.down(1, PointerKind::Mouse, 400.0, 300.0);
    rig.now += 16.0;
    rig.to(1, 450.0, 300.0);
    assert!(!rig.delta_end(Some(Fling { pan: p(1000.0, 0.0), ..Fling::default() })));
    assert!(rig.input.is_active());
}

#[test]
fn discrete_deltas_finish_their_ease_after_they_end() {
    let mut rig = Rig::new();
    rig.send(key(p(0.0, 0.0), 30.0, 0.0));
    rig.frame();
    assert!(rig.delta_end(None));
    rig.settle();
    assert_abs_diff_eq!(rig.bearing(), 30.0, epsilon = 1e-9);
    assert!(!rig.input.camera.is_gesture_in_progress());
}

#[test]
fn two_fingers_moving_up_together_tilt() {
    let mut rig = Rig::new();
    rig.down(1, PointerKind::Touch, 300.0, 400.0);
    rig.down(2, PointerKind::Touch, 500.0, 400.0);
    for i in 1..=10 {
        rig.now += 16.0;
        let y = 400.0 - 10.0 * f64::from(i);
        rig.to(1, 300.0, y);
        rig.to(2, 500.0, y);
    }
    assert!(rig.pitch() > 40.0, "{}", rig.pitch());
    assert_abs_diff_eq!(rig.zoom(), 12.0, epsilon = 1e-9);
}

#[test]
fn a_double_tap_zooms_in_and_a_two_finger_tap_out_unless_their_zoom_is_0() {
    let tap_twice = |rig: &mut Rig| {
        rig.down(1, PointerKind::Touch, 300.0, 300.0);
        rig.up(1, 300.0, 300.0);
        rig.now += 150.0;
        rig.down(1, PointerKind::Touch, 305.0, 302.0);
        rig.up(1, 305.0, 302.0);
    };
    let tap_two = |rig: &mut Rig| {
        rig.now += 1000.0;
        rig.down(1, PointerKind::Touch, 300.0, 300.0);
        rig.down(2, PointerKind::Touch, 400.0, 300.0);
        rig.now += 60.0;
        rig.up(1, 300.0, 300.0);
        rig.up(2, 400.0, 300.0);
    };
    let mut rig = Rig::new();
    tap_twice(&mut rig);
    let events = rig.input.take_events();
    assert!(events.contains(&GestureEvent::DoubleTap { id: 1, position: p(305.0, 302.0) }), "{events:?}");
    rig.settle();
    assert_abs_diff_eq!(rig.zoom(), 13.0, epsilon = 1e-9);
    tap_two(&mut rig);
    assert_eq!(rig.input.take_events(), [GestureEvent::TwoFingerTap { position: p(350.0, 300.0) }]);
    rig.settle();
    assert_abs_diff_eq!(rig.zoom(), 12.0, epsilon = 1e-9);

    // Disabled taps still report and leave the zoom to the host.
    let mut options = GestureOptions::default();
    options.gestures.double_tap.enabled = false;
    options.gestures.two_finger_tap.enabled = false;
    let mut rig = Rig::with(&options);
    tap_twice(&mut rig);
    tap_two(&mut rig);
    let events = rig.input.take_events();
    assert!(events.contains(&GestureEvent::DoubleTap { id: 1, position: p(305.0, 302.0) }), "{events:?}");
    assert!(events.contains(&GestureEvent::TwoFingerTap { position: p(350.0, 300.0) }), "{events:?}");
    rig.settle();
    assert_eq!(rig.zoom(), 12.0);
}

/// Taps at `x, y`, presses there again and drags `dy` down in 16 px moves a
/// frame apart, then holds still before lifting, or lifts at once to glide.
fn tap_drag(rig: &mut Rig, x: f64, y: f64, dy: f64, glide: bool) {
    rig.down(1, PointerKind::Touch, x, y);
    rig.up(1, x, y);
    rig.now += 150.0;
    rig.down(1, PointerKind::Touch, x, y);
    let mut at = y;
    while (at - y).abs() < dy.abs() {
        rig.now += 16.0;
        at += 16.0 * dy.signum();
        rig.to(1, x, at);
        rig.frame();
    }
    if !glide {
        rig.now += 300.0;
    }
    rig.up(1, x, at);
    rig.settle();
}

#[test]
fn tap_and_drag_zooms_around_the_center() {
    let mut rig = Rig::new();
    let zoom = rig.zoom();
    let center = p(400.0, 300.0);
    let ground = rig.unproject(center);
    tap_drag(&mut rig, 200.0, 200.0, 128.0, false);
    assert_abs_diff_eq!(rig.zoom(), zoom + 1.0, epsilon = 1e-9);
    let under = rig.project(ground);
    assert!(distance(under, center) < 1e-6, "{under:?}");

    // The glide of a release zooms on around the center too.
    tap_drag(&mut rig, 200.0, 200.0, 128.0, true);
    assert!(rig.zoom() > zoom + 2.0, "{}", rig.zoom());
    let under = rig.project(ground);
    assert!(distance(under, center) < 1e-6, "{under:?}");
}

#[test]
fn a_negative_tap_drag_zoom_zooms_in_as_the_drag_moves_up() {
    let mut options = GestureOptions::default();
    options.gestures.tap_drag.zoom_per_px = -1.0 / 128.0;
    let mut rig = Rig::with(&options);
    let zoom = rig.zoom();
    tap_drag(&mut rig, 300.0, 300.0, -128.0, false);
    assert_abs_diff_eq!(rig.zoom(), zoom + 1.0, epsilon = 1e-9);
    tap_drag(&mut rig, 300.0, 300.0, 256.0, false);
    assert_abs_diff_eq!(rig.zoom(), zoom - 1.0, epsilon = 1e-9);
}

#[test]
fn a_tap_drag_anchored_on_its_press_holds_the_ground_there() {
    let mut options = GestureOptions::default();
    options.gestures.tap_drag.anchor = GestureAnchor::FocalPoint;
    let mut rig = Rig::with(&options);
    let zoom = rig.zoom();
    let press = p(200.0, 200.0);
    let ground = rig.unproject(press);
    tap_drag(&mut rig, press.x, press.y, 128.0, true);
    assert!(rig.zoom() > zoom + 1.0, "{}", rig.zoom());
    let under = rig.project(ground);
    assert!(distance(under, press) < 1e-6, "{under:?}");
}

#[test]
fn a_discrete_delta_eases_around_its_position() {
    let mut rig = Rig::new();
    let zoom = rig.zoom();
    let at = p(100.0, 100.0);
    let ground = rig.unproject(at);
    // A detent toward the user zooms in.
    rig.send(detents(at, -1.0));
    assert_eq!(rig.zoom(), zoom, "the delta eases from the next frame");
    let mut steps = Vec::new();
    let mut last = zoom;
    for _ in 0..13 {
        rig.frame();
        steps.push(rig.zoom() - last);
        last = rig.zoom();
        // Each step holds the anchor to within rounding, which adds up.
        let under = rig.project(ground);
        assert!(distance(under, at) < 1e-5, "{under:?}");
    }
    // 200 ms: at 13 frames of 16 ms it has arrived.
    assert_abs_diff_eq!(rig.zoom(), zoom + 1.0 / 3.0, epsilon = 1e-9);
    assert!(steps.iter().all(|&step| step >= 0.0), "{steps:?}");
    assert!(steps[0] < 1.0 / 6.0, "it eases in: {steps:?}");
    // Deltas are one gesture until 200 ms after their last input and ease.
    assert!(rig.input.camera.is_gesture_in_progress());
    rig.settle();
    assert!(!rig.input.camera.is_gesture_in_progress());
}

#[test]
fn a_discrete_delta_mid_ease_adds_up_without_slowing() {
    let mut rig = Rig::new();
    let zoom = rig.zoom();
    let at = p(400.0, 300.0);
    rig.send(detents(at, -1.0));
    let mut last = zoom;
    let mut speed = 0.0;
    for _ in 0..6 {
        rig.frame();
        speed = rig.zoom() - last;
        last = rig.zoom();
    }
    // A second detent 96 ms in: the zoom keeps going at least as fast.
    rig.send(detents(at, -1.0));
    rig.frame();
    let after = rig.zoom() - last;
    assert!(after >= speed - 1e-9, "{after} after {speed}");
    rig.settle();
    assert_abs_diff_eq!(rig.zoom(), zoom + 2.0 / 3.0, epsilon = 1e-9);
}

/// Spins the wheel at `at` faster than detents ease, 10 detents a frame for
/// a second (`direction` 1 zooms out), then turns back a detent; returns the
/// zoom it reached and the zoom once the detent back settles. Each detent
/// retargets the ease to the limit, which the zoom closes in on.
fn spin_into_a_limit_and_back(rig: &mut Rig, at: ScreenCoordinate, direction: f64) -> (f64, f64) {
    for _ in 0..60 {
        rig.send(detents(at, 10.0 * direction));
        rig.frame();
    }
    let limit = rig.zoom();
    rig.send(detents(at, -direction));
    rig.settle();
    (limit, rig.zoom())
}

#[test]
fn notches_past_a_zoom_limit_dont_hold_the_zoom_there() {
    let at = p(400.0, 300.0);
    for (zoom, direction) in [(2.0, 1.0), (20.0, -1.0)] {
        let mut rig = Rig::new();
        rig.input.camera.jump_to(&CameraOptions { zoom: Some(zoom), ..Default::default() });
        let (limit, back) = spin_into_a_limit_and_back(&mut rig, at, direction);
        let (min, max) = rig.input.camera.zoom_range();
        assert_abs_diff_eq!(limit, if direction > 0.0 { min } else { max }, epsilon = 1e-6);
        assert_abs_diff_eq!(back, limit + direction / 3.0, epsilon = 1e-6);
    }
}

#[test]
fn notches_on_the_globe_zoom_out_to_the_floor_at_the_center_latitude() {
    let mut rig = Rig::new();
    rig.input.camera.set_projection(ProjectionDefinition::from_name("vertical-perspective").into());
    rig.input.camera.jump_to(&CameraOptions {
        center: Some(LatLng::new(60.0, 20.0).unwrap()),
        zoom: Some(1.0),
        ..Default::default()
    });
    let (limit, back) = spin_into_a_limit_and_back(&mut rig, p(400.0, 300.0), 1.0);
    // The floor at 60° is a level below the plain minimum.
    assert_abs_diff_eq!(limit, rig.input.camera.state().min_zoom_at_latitude(60.0), epsilon = 1e-6);
    assert!(limit < rig.input.camera.state().min_zoom() - 0.5, "{limit}");
    assert_abs_diff_eq!(back, limit + 1.0 / 3.0, epsilon = 1e-6);
}

#[test]
fn notches_zoom_out_to_the_floor_screen_bounds_set() {
    let mut rig = Rig::new();
    rig.input.camera.set_constrain_mode(ConstrainMode::Screen);
    let bounds = LatLngBounds::hull(LatLng::new(52.3, 4.8).unwrap(), LatLng::new(52.4, 5.0).unwrap());
    let limits = CameraLimits { bounds, ..*rig.input.camera.state().limits() };
    rig.input.camera.set_limits(limits).unwrap();
    rig.input.camera.jump_to(&CameraOptions {
        center: Some(LatLng::new(52.35, 4.9).unwrap()),
        zoom: Some(14.0),
        ..Default::default()
    });
    let (limit, back) = spin_into_a_limit_and_back(&mut rig, p(400.0, 300.0), 1.0);
    // The bounds fill the 800 px width at about 11.46, far above the plain
    // minimum.
    let floor = rig.input.camera.state().min_zoom_for_screen_bounds().unwrap();
    assert_abs_diff_eq!(limit, floor, epsilon = 1e-6);
    assert!(limit > rig.input.camera.state().min_zoom() + 10.0, "{limit}");
    assert_abs_diff_eq!(back, limit + 1.0 / 3.0, epsilon = 1e-6);
}

#[test]
fn a_continuous_delta_moves_at_once_at_most_a_level_a_step() {
    let mut rig = Rig::new();
    let at = p(100.0, 100.0);
    let zoom = rig.zoom();
    rig.send(pixels(at, -30.0));
    assert_abs_diff_eq!(rig.zoom(), zoom + 0.1, epsilon = 1e-9);
    // One huge delta zooms at most a level.
    let zoom = rig.zoom();
    rig.send(pixels(at, -10_000.0));
    assert_abs_diff_eq!(rig.zoom(), zoom + 1.0, epsilon = 1e-9);
}

#[test]
fn continuous_and_discrete_deltas_mix() {
    // Each delta is what its host says, not classified by the first deltas
    // of a scroll.
    let mut rig = Rig::new();
    let zoom = rig.zoom();
    for _ in 0..10 {
        rig.now += 16.0;
        rig.send(pixels(p(400.0, 300.0), -2.0));
    }
    assert_abs_diff_eq!(rig.zoom(), zoom + 20.0 / 300.0, epsilon = 1e-9);
    let zoom = rig.zoom();
    rig.send(detents(p(400.0, 300.0), -1.0));
    assert_eq!(rig.zoom(), zoom, "eased");
    rig.settle();
    assert_abs_diff_eq!(rig.zoom(), zoom + 1.0 / 3.0, epsilon = 1e-9);
}

#[test]
fn deltas_zoom_around_where_the_pointer_is_now() {
    let mut rig = Rig::new();
    rig.send(pixels(p(100.0, 100.0), -30.0));
    let at = p(600.0, 400.0);
    let ground = rig.unproject(at);
    rig.send(pixels(at, -30.0));
    let under = rig.project(ground);
    assert!(distance(under, at) < 1e-6, "{under:?}");
}

#[test]
fn a_delta_stops_the_cameras_animations() {
    let mut rig = Rig::new();
    rig.input.camera.ease_to(
        &CameraOptions { bearing: Some(45.0), ..Default::default() },
        &AnimationOptions::new(Duration::from_millis(500)),
    );
    rig.send(detents(p(400.0, 300.0), 1.0));
    assert!(!rig.input.camera.in_transition());
    assert!(rig.input.camera.is_gesture_in_progress());
}

#[test]
fn discrete_deltas_pan_turn_and_tilt() {
    let mut rig = Rig::new();
    rig.send(key(p(0.0, 0.0), 15.0, 10.0));
    rig.settle();
    assert_abs_diff_eq!(rig.bearing(), 15.0, epsilon = 1e-9);
    assert_abs_diff_eq!(rig.pitch(), 10.0, epsilon = 1e-9);
    let ground = rig.unproject(p(400.0, 300.0));
    rig.send(key(p(100.0, 0.0), 0.0, 0.0));
    rig.settle();
    let moved = rig.project(ground);
    assert!(distance(moved, p(500.0, 300.0)) < 1e-6, "{moved:?}");
}

#[test]
fn rotate_and_pitch_turn_their_gestures_off() {
    let mut off = GestureOptions::default();
    off.axes.bearing.enabled = false;
    off.axes.pitch.enabled = false;

    // A rotate drag neither turns nor pitches.
    let mut rig = Rig::with(&off);
    rig.down_with(1, PointerKind::Mouse, 400.0, 300.0, ROTATE);
    for i in 1..=10 {
        rig.now += 16.0;
        rig.to(1, 400.0 + 10.0 * f64::from(i), 300.0 - 10.0 * f64::from(i));
    }
    rig.up(1, 500.0, 200.0);
    rig.settle();
    assert_eq!((rig.bearing(), rig.pitch()), (0.0, 0.0));

    // Two fingers twisting apart zoom without turning.
    let mut rig = Rig::with(&off);
    rig.down(1, PointerKind::Touch, 300.0, 300.0);
    rig.down(2, PointerKind::Touch, 500.0, 300.0);
    for i in 1..=20 {
        let t = f64::from(i) / 20.0;
        let half = 100.0 * (1.0 + t);
        let (dy, dx) = (t * std::f64::consts::FRAC_PI_2).sin_cos();
        rig.now += 16.0;
        rig.to(1, 400.0 - dx * half, 300.0 - dy * half);
        rig.to(2, 400.0 + dx * half, 300.0 + dy * half);
        rig.frame();
    }
    assert!(rig.zoom() > 12.5, "{}", rig.zoom());
    assert_eq!(rig.bearing(), 0.0);

    // Two fingers moving up together pan instead of tilting.
    let mut rig = Rig::with(&off);
    rig.down(1, PointerKind::Touch, 300.0, 400.0);
    rig.down(2, PointerKind::Touch, 500.0, 400.0);
    for i in 1..=10 {
        rig.now += 16.0;
        let y = 400.0 - 10.0 * f64::from(i);
        rig.to(1, 300.0, y);
        rig.to(2, 500.0, y);
    }
    assert_eq!(rig.pitch(), 0.0);

    // A platform pinch zooms without turning.
    let mut rig = Rig::with(&off);
    for _ in 0..10 {
        rig.now += 16.0;
        rig.pinch(2f64.powf(0.05), -2.0);
    }
    rig.delta_end(None);
    rig.settle();
    assert!(rig.zoom() > 12.5, "{}", rig.zoom());
    assert_eq!(rig.bearing(), 0.0);

    // Deltas that only turn or tilt go unhandled.
    let mut rig = Rig::with(&off);
    assert!(!rig.input.handle(key(p(0.0, 0.0), 15.0, 0.0), rig.now));
    assert!(!rig.input.handle(key(p(0.0, 0.0), 0.0, 10.0), rig.now));
    rig.settle();
    assert_eq!((rig.zoom(), rig.bearing(), rig.pitch()), (12.0, 0.0, 0.0));
}

#[test]
fn input_interrupts_animations() {
    let mut rig = Rig::new();
    rig.input.camera.ease_to(
        &CameraOptions { zoom: Some(4.0), ..Default::default() },
        &AnimationOptions::new(Duration::from_millis(500)),
    );
    rig.frame();
    rig.down(1, PointerKind::Mouse, 10.0, 10.0);
    assert!(!rig.input.camera.in_transition());

    // Or only the recognizer's own.
    let mut rig = Rig::with(&GestureOptions { interrupt_animations: false, ..GestureOptions::default() });
    rig.input.camera.ease_to(
        &CameraOptions { zoom: Some(4.0), ..Default::default() },
        &AnimationOptions::new(Duration::from_millis(500)),
    );
    rig.frame();
    rig.down(1, PointerKind::Mouse, 10.0, 10.0);
    assert!(rig.input.camera.in_transition());
}

/// The pan friction's glide from `speed` px/s: (v − 10 px/s) / (ln 2 / 140 ms).
fn glide(speed: f64) -> f64 {
    (speed - 10.0) / (std::f64::consts::LN_2 / 0.14)
}

/// Flings from `x` to the right at 10 px per 16 ms (625 px/s) and runs
/// `frames` frames of its glide.
fn fling_and_glide(rig: &mut Rig, x: f64, direction: f64, frames: u32) {
    rig.down(1, PointerKind::Mouse, x, 300.0);
    for i in 1..=8 {
        rig.now += 16.0;
        rig.to(1, x + direction * 10.0 * f64::from(i), 300.0);
    }
    rig.up(1, x + direction * 80.0, 300.0);
    for _ in 0..frames {
        rig.frame();
    }
}

#[test]
fn a_flick_that_catches_a_glide_carries_its_speed() {
    let mut rig = Rig::new();
    let alone = rig.fling(100.0, 10.0);
    // 10 px per 16 ms is 625 px/s.
    assert_abs_diff_eq!(alone, glide(625.0), epsilon = 0.01);

    // Caught 96 ms into its glide, which has slowed to 625 · 2^(−96/140)
    // px/s, a flick the same way adds that speed.
    let mut rig = Rig::new();
    fling_and_glide(&mut rig, 100.0, 1.0, 6);
    let again = rig.fling(300.0, 10.0);
    let caught = 625.0 * (-0.096 / 0.14f64).exp2();
    assert_abs_diff_eq!(again, glide(625.0 + caught), epsilon = 0.01);

    // A flick the other way adds nothing.
    let mut rig = Rig::new();
    fling_and_glide(&mut rig, 300.0, -1.0, 6);
    let back = rig.fling(100.0, 10.0);
    assert_abs_diff_eq!(back, alone, epsilon = 0.01);

    // Repeated flicks compound up to the pan's 10 000 px/s cap at most.
    let mut rig = Rig::new();
    for _ in 0..20 {
        fling_and_glide(&mut rig, 100.0, 1.0, 1);
    }
    let compounded = rig.fling(300.0, 10.0);
    assert!(compounded > again && compounded <= glide(10_000.0) + 0.01, "{compounded}");

    // A glide that a command stopped before the press carries nothing.
    let mut rig = Rig::new();
    fling_and_glide(&mut rig, 100.0, 1.0, 6);
    rig.input.camera.cancel_transitions_with_id(GestureOptions::default().transition_id);
    let after_cancel = rig.fling(300.0, 10.0);
    assert_abs_diff_eq!(after_cancel, alone, epsilon = 0.01);

    // Off, each release glides at its own speed.
    let mut rig = Rig::with(&GestureOptions { carry_caught_glide: false, ..GestureOptions::default() });
    fling_and_glide(&mut rig, 100.0, 1.0, 6);
    let own = rig.fling(300.0, 10.0);
    assert_abs_diff_eq!(own, alone, epsilon = 0.01);
}

#[test]
fn braking_before_the_release_still_glides_forward() {
    // 50 px in 16 ms, then 2 px more 8 ms later, released 1 ms after. A
    // least-squares quadratic read that as −2750 px/s, a glide backwards;
    // the average is 52 px in 25 ms.
    let mut rig = Rig::new();
    let ground = rig.unproject(p(100.0, 300.0));
    rig.down(1, PointerKind::Mouse, 100.0, 300.0);
    rig.now += 16.0;
    rig.to(1, 150.0, 300.0);
    rig.now += 8.0;
    rig.to(1, 152.0, 300.0);
    rig.now += 1.0;
    rig.up(1, 152.0, 300.0);
    rig.settle();
    let moved = rig.project(ground).x - 152.0;
    assert_abs_diff_eq!(moved, glide(52.0 / 0.025), epsilon = 0.01);
}

#[test]
fn a_short_flick_glides_at_its_average_speed() {
    // Speeding up, x = t² / 60 px over 60 ms: 60 px in 60 ms is 1000 px/s,
    // though the final slope is 2000 px/s, which a least-squares quadratic
    // reads.
    let mut rig = Rig::new();
    let ground = rig.unproject(p(100.0, 300.0));
    rig.down(1, PointerKind::Mouse, 100.0, 300.0);
    for i in 1..=6 {
        let t = 10.0 * f64::from(i);
        rig.now += 10.0;
        rig.to(1, 100.0 + t * t / 60.0, 300.0);
    }
    rig.up(1, 160.0, 300.0);
    rig.settle();
    let moved = rig.project(ground).x - 160.0;
    assert_abs_diff_eq!(moved, glide(1000.0), epsilon = 0.01);
}

#[test]
fn turning_near_north_settles_on_north() {
    let turn = |rig: &mut Rig, degrees: f64| {
        rig.down(1, PointerKind::Touch, 300.0, 300.0);
        rig.down(2, PointerKind::Touch, 500.0, 300.0);
        for i in 1..=10 {
            let angle = -(f64::from(i) / 10.0 * degrees).to_radians();
            let (dx, dy) = (angle.cos() * 100.0, angle.sin() * 100.0);
            rig.now += 16.0;
            rig.to(1, 400.0 - dx, 300.0 - dy);
            rig.to(2, 400.0 + dx, 300.0 + dy);
        }
    };
    let mut rig = Rig::new();
    // Turn 19.5° counterclockwise: 14° arm the rotation, 5.5° turn the map.
    turn(&mut rig, 19.5);
    let turned = rig.bearing();
    assert!((3.0..7.0).contains(&turned), "{turned}");
    // Held still, then released: no glide, but the bearing settles.
    rig.now += 300.0;
    rig.up(1, 0.0, 0.0);
    rig.up(2, 0.0, 0.0);
    let frames = rig.settle();
    assert_abs_diff_eq!(rig.bearing(), 0.0, epsilon = 1e-9);
    assert!((17..=20).contains(&frames), "300 ms: {frames}");

    // Beyond 7°, it stays.
    let mut rig = Rig::new();
    turn(&mut rig, 30.0);
    rig.now += 300.0;
    let turned = rig.bearing();
    rig.up(1, 0.0, 0.0);
    rig.up(2, 0.0, 0.0);
    rig.settle();
    assert!(turned > 7.0 && rig.bearing() == turned, "{turned}");
}

#[test]
fn a_box_zoom_drag_zooms_to_its_box() {
    let mut rig = Rig::new();
    let zoom = rig.zoom();
    let middle = rig.unproject(p(300.0, 250.0));
    rig.down_with(1, PointerKind::Mouse, 100.0, 100.0, BOX);
    rig.now += 16.0;
    rig.to(1, 500.0, 400.0);
    assert_eq!(rig.input.box_zoom(), Some([p(100.0, 100.0), p(500.0, 400.0)]));
    // The box draws; the map stays.
    assert_eq!(rig.zoom(), zoom);
    rig.up(1, 500.0, 400.0);
    assert_eq!(rig.input.box_zoom(), None);
    rig.settle();
    // 400 × 300 px in 800 × 600: one level in, on the box's middle.
    assert_abs_diff_eq!(rig.zoom(), zoom + 1.0, epsilon = 1e-9);
    let at = rig.project(middle);
    assert!(distance(at, p(400.0, 300.0)) < 1e-6, "{at:?}");
    assert!(rig.input.take_events().is_empty(), "a box isn't a tap");

    // Cancelling the pointer, as a host does on Escape, drops it.
    rig.down_with(1, PointerKind::Mouse, 100.0, 100.0, BOX);
    rig.to(1, 300.0, 300.0);
    rig.send(Input::PointerCancel { id: 1 });
    assert_eq!(rig.input.box_zoom(), None);
    rig.settle();
    assert_abs_diff_eq!(rig.zoom(), zoom + 1.0, epsilon = 1e-9);
}

#[test]
fn a_drag_reads_its_modes_as_it_starts() {
    // Held keys select modes for every pointer: pressing, then holding the
    // key, then moving draws a box.
    let mut rig = Rig::new();
    rig.down(1, PointerKind::Mouse, 100.0, 100.0);
    rig.send(Input::Modes(BOX));
    rig.to(1, 300.0, 300.0);
    assert_eq!(rig.input.box_zoom(), Some([p(100.0, 100.0), p(300.0, 300.0)]));
    // A change mid-drag doesn't switch it.
    rig.send(Input::Modes(ROTATE));
    rig.to(1, 400.0, 300.0);
    assert_eq!(rig.input.box_zoom(), Some([p(100.0, 100.0), p(400.0, 300.0)]));
    assert_eq!(rig.bearing(), 0.0);
    rig.send(Input::PointerCancel { id: 1 });

    // Rotating wins over a box.
    rig.send(Input::Modes(BOX));
    rig.down_with(1, PointerKind::Mouse, 400.0, 300.0, ROTATE);
    rig.to(1, 450.0, 300.0);
    assert_eq!(rig.input.box_zoom(), None);
    assert!(rig.bearing() > 20.0, "{}", rig.bearing());
}

/// Pinches out by about 0.93 levels and tilts by about 5° with two fingers,
/// holds still so nothing glides, and lifts both; returns the zoom and pitch
/// once everything settles.
fn pinch_and_tilt(options: &GestureOptions) -> (f64, f64) {
    let mut rig = Rig::with(options);
    rig.down(1, PointerKind::Touch, 300.0, 300.0);
    rig.down(2, PointerKind::Touch, 500.0, 300.0);
    for i in 1..=20 {
        let half = 100.0 * (1.0 + f64::from(i) / 20.0);
        rig.now += 16.0;
        rig.to(1, 400.0 - half, 300.0);
        rig.to(2, 400.0 + half, 300.0);
        rig.frame();
    }
    rig.now += 100.0;
    rig.up(1, 200.0, 300.0);
    rig.up(2, 600.0, 300.0);
    rig.settle();
    rig.down(1, PointerKind::Touch, 300.0, 400.0);
    rig.down(2, PointerKind::Touch, 500.0, 400.0);
    for i in 1..=14 {
        rig.now += 16.0;
        let y = 400.0 - f64::from(i);
        rig.to(1, 300.0, y);
        rig.to(2, 500.0, y);
    }
    rig.now += 100.0;
    rig.up(1, 300.0, 386.0);
    rig.up(2, 500.0, 386.0);
    rig.settle();
    (rig.zoom(), rig.pitch())
}

#[test]
fn zoom_and_pitch_settle_only_when_their_snaps_are_set() {
    // By default zoom and pitch stay where the gesture left them.
    let (zoom, pitch) = pinch_and_tilt(&GestureOptions::default());
    assert!((zoom - zoom.round()).abs() > 0.05, "{zoom}");
    assert!(pitch > 1.0, "{pitch}");
    // The C API's defaults: a whole level, and flat within 7°.
    let mut options = GestureOptions::default();
    options.axes.zoom.snap = Some(MomentumSnap::ZOOM);
    options.axes.pitch.snap = Some(MomentumSnap::PITCH);
    let (zoom, pitch) = pinch_and_tilt(&options);
    assert_abs_diff_eq!(zoom, zoom.round(), epsilon = 1e-6);
    assert_abs_diff_eq!(pitch, 0.0, epsilon = 1e-6);
}

#[test]
fn gestures_and_their_steps_report_themselves_as_gestures() {
    use crate::map::CameraChangeSource::{Gesture, Momentum};
    let mut rig = Rig::new();
    let take = |rig: &mut Rig| {
        std::mem::take(&mut rig.input.camera.changes).into_iter().map(|change| change.source).collect::<Vec<_>>()
    };

    // A drag and its glide.
    rig.fling(100.0, 10.0);
    let seen = take(&mut rig);
    assert!(seen[..seen.len() - 1].iter().all(|&s| s == Gesture), "{seen:?}");
    assert_eq!(seen.last(), Some(&Momentum));

    // A key's delta: a gesture until it idles.
    rig.send(key(p(100.0, 0.0), 0.0, 0.0));
    assert!(rig.input.camera.is_gesture_in_progress());
    rig.settle();
    assert!(!rig.input.camera.is_gesture_in_progress());
    assert!(take(&mut rig).iter().all(|&s| s == Gesture));
}

#[test]
fn gestures_report_the_parts_of_the_camera_they_move() {
    let mut rig = Rig::new();
    let take = |rig: &mut Rig| {
        std::mem::take(&mut rig.input.camera.changes)
            .into_iter()
            .fold(CameraParts::default(), |parts, change| parts | change.parts)
    };

    // A drag and its glide pan.
    rig.fling(100.0, 10.0);
    assert_eq!(take(&mut rig), CameraParts { pan: true, ..CameraParts::default() });

    // A double tap zooms about where it is, which doesn't pan.
    rig.now += 1000.0;
    for _ in 0..2 {
        rig.now += 100.0;
        rig.down(1, PointerKind::Mouse, 201.0, 200.0);
        rig.up(1, 201.0, 200.0);
    }
    rig.settle();
    assert_eq!(take(&mut rig), CameraParts { zoom: true, ..CameraParts::default() });

    // A platform pinch zooms and turns about its center, and glides on.
    for _ in 0..10 {
        rig.now += 16.0;
        rig.pinch(2f64.powf(0.05), -2.0);
    }
    rig.delta_end(None);
    rig.settle();
    assert_eq!(take(&mut rig), CameraParts { zoom: true, bearing: true, ..CameraParts::default() });

    // Two fingers that move apart and turn pan too, as their midpoint moves.
    rig.now += 1000.0;
    rig.down(1, PointerKind::Touch, 300.0, 300.0);
    rig.down(2, PointerKind::Touch, 500.0, 300.0);
    for i in 1..=10 {
        let t = f64::from(i) / 10.0;
        rig.now += 16.0;
        rig.to(1, 300.0 - 50.0 * t, 300.0 - 50.0 * t);
        rig.to(2, 500.0 + 50.0 * t, 300.0 + 50.0 * t);
        rig.frame();
    }
    rig.now += 500.0;
    rig.up(1, 250.0, 250.0);
    rig.up(2, 550.0, 350.0);
    rig.settle();
    assert_eq!(take(&mut rig), CameraParts { pan: true, zoom: true, bearing: true, pitch: false });

    // A key tilts.
    rig.send(key(p(0.0, 0.0), 0.0, 5.0));
    rig.settle();
    assert_eq!(take(&mut rig), CameraParts { pitch: true, ..CameraParts::default() });
}

#[test]
fn a_cancelled_pointer_stops_the_gesture_and_the_cameras_animations() {
    let mut rig = Rig::new();
    rig.down(1, PointerKind::Mouse, 400.0, 300.0);
    rig.now += 16.0;
    rig.to(1, 450.0, 300.0);
    // An animation the app starts mid-gesture.
    rig.input.camera.ease_to(
        &CameraOptions { bearing: Some(45.0), ..Default::default() },
        &AnimationOptions::new(Duration::from_millis(500)),
    );
    rig.send(Input::PointerCancel { id: 1 });
    assert!(!rig.input.camera.is_gesture_in_progress());
    assert!(!rig.input.camera.in_transition(), "no glide, and the animation stopped");
}

#[test]
fn lifting_a_finger_out_of_a_pinch_doesnt_fling_the_map() {
    // Two fingers pan right at 625 px/s; one lifts, and the other jerks
    // 45 px down over the next 30 ms, then lifts. The jerk belongs to the
    // lift (motion within 100 ms of a lift is ignored), so the release is
    // the pan's.
    let mut rig = Rig::new();
    let ground = rig.unproject(p(400.0, 300.0));
    rig.down(1, PointerKind::Touch, 300.0, 300.0);
    rig.down(2, PointerKind::Touch, 500.0, 300.0);
    for i in 1..=10 {
        rig.now += 16.0;
        let dx = 10.0 * f64::from(i);
        rig.to(1, 300.0 + dx, 300.0);
        rig.to(2, 500.0 + dx, 300.0);
    }
    rig.up(2, 600.0, 300.0);
    for i in 1..=3 {
        rig.now += 10.0;
        rig.to(1, 400.0, 300.0 + 15.0 * f64::from(i));
    }
    rig.now += 10.0;
    rig.up(1, 400.0, 345.0);
    let lifted = rig.project(ground);
    rig.settle();
    let after = rig.project(ground);
    let moved = p(after.x - lifted.x, after.y - lifted.y);
    // The pan's 625 px/s glides right, and nothing down.
    assert_abs_diff_eq!(moved.x, glide(625.0), epsilon = 1.0);
    assert_abs_diff_eq!(moved.y, 0.0, epsilon = 1e-6);
}

#[test]
fn a_delta_during_a_drag_leaves_the_drag_going() {
    let mut rig = Rig::new();
    let zoom = rig.zoom();
    rig.down(1, PointerKind::Mouse, 400.0, 300.0);
    for i in 1..=4 {
        rig.now += 16.0;
        rig.to(1, 400.0 + 10.0 * f64::from(i), 300.0);
    }
    // A key mid-drag eases its delta within the drag's gesture.
    rig.send(zoom_delta(p(400.0, 300.0), true, 1.0));
    assert!(rig.input.camera.is_gesture_in_progress());
    for i in 5..=8 {
        rig.now += 16.0;
        rig.to(1, 400.0 + 10.0 * f64::from(i), 300.0);
        rig.frame();
    }
    assert!(rig.input.camera.is_gesture_in_progress());
    // The release still glides, and the gesture lasts until it ends.
    rig.up(1, 480.0, 300.0);
    assert!(rig.input.camera.in_transition());
    assert!(rig.input.camera.is_gesture_in_progress());
    rig.settle();
    assert!(!rig.input.camera.is_gesture_in_progress());
    assert_abs_diff_eq!(rig.zoom(), zoom + 1.0, epsilon = 1e-9);
}

#[test]
fn a_command_through_the_recognizer_stops_its_eases() {
    let mut rig = Rig::new();
    rig.send(key(p(0.0, 0.0), 30.0, 0.0));
    rig.frame();
    let north = CameraUpdate {
        mode: CameraUpdateMode::Ease,
        camera: CameraOptions { bearing: Some(0.0), ..Default::default() },
        animation: AnimationOptions::new(Duration::from_millis(100)),
        phase: GesturePhase::None,
    };
    rig.input.step_to(&north);
    rig.settle();
    assert_abs_diff_eq!(rig.bearing(), 0.0, epsilon = 1e-9);
}

// A mouse drag on the globe turns it around the cursor, as
// Transform::move_by_with_anchor does with it, and not around the view
// center.
#[test]
fn a_drag_on_the_globe_turns_it_around_the_cursor() {
    let globe = |transform: &mut Transform| {
        transform.set_projection(ProjectionDefinition::from_name("vertical-perspective").into());
        transform.jump_to(&CameraOptions {
            center: Some(LatLng::new(30.0, 20.0).unwrap()),
            zoom: Some(1.0),
            ..Default::default()
        });
    };
    let mut rig = Rig::new();
    globe(&mut rig.input.camera);
    let mut direct = transform();
    globe(&mut direct);
    let mut centered = transform();
    globe(&mut centered);
    rig.down(1, PointerKind::Mouse, 480.0, 240.0);
    for i in 1..=10 {
        rig.now += 16.0;
        let cursor = p(480.0 + 6.0 * f64::from(i), 240.0 + 3.0 * f64::from(i));
        rig.to(1, cursor.x, cursor.y);
        direct.move_by_with_anchor(&p(6.0, 3.0), Some(cursor), &AnimationOptions::default()).unwrap();
        centered.move_by(&p(6.0, 3.0), &AnimationOptions::default()).unwrap();
    }
    let center = |transform: &Transform| transform.view().center(WrapMode::Unwrapped);
    assert_eq!(center(&rig.input.camera), center(&direct));
    let (dragged, around_the_center) = (center(&rig.input.camera), center(&centered));
    assert!(
        (dragged.latitude() - around_the_center.latitude()).abs() > 0.5
            || (dragged.longitude() - around_the_center.longitude()).abs() > 0.5,
        "{dragged:?} {around_the_center:?}"
    );
}

/// A rig on the globe, centered at `latitude`.
fn globe_rig(latitude: f64, zoom: f64, pitch: f64) -> Rig {
    let mut rig = Rig::new();
    rig.input.camera.set_projection(ProjectionDefinition::from_name("vertical-perspective").into());
    rig.input.camera.jump_to(&CameraOptions {
        center: Some(LatLng::new(latitude, 20.0).unwrap()),
        zoom: Some(zoom),
        pitch: Some(pitch),
        ..Default::default()
    });
    rig
}

/// The points from `from` to `to`, at most `step` px apart.
fn line(from: ScreenCoordinate, to: ScreenCoordinate, step: f64) -> Vec<ScreenCoordinate> {
    let steps = (distance(from, to) / step).ceil();
    (0..=steps as u32)
        .map(|i| {
            let t = f64::from(i) / steps;
            p(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t)
        })
        .collect()
}

/// `turns` times around a circle of `radius` px that starts and ends at
/// `start`, its points at most `step` px apart.
fn circles(start: ScreenCoordinate, radius: f64, turns: f64, step: f64) -> Vec<ScreenCoordinate> {
    let steps = (turns * std::f64::consts::TAU * radius / step).ceil();
    (0..=steps as u32)
        .map(|i| {
            let angle = turns * std::f64::consts::TAU * f64::from(i) / steps;
            p(start.x - radius + radius * angle.cos(), start.y + radius * angle.sin())
        })
        .collect()
}

/// Drags the mouse along `path`, without releasing it; returns the farthest
/// the location under the press got from the pointer, in px.
fn drag_drift(rig: &mut Rig, path: &[ScreenCoordinate]) -> f64 {
    let ground = rig.unproject(path[0]);
    rig.down(1, PointerKind::Mouse, path[0].x, path[0].y);
    let mut drift = 0.0f64;
    for at in &path[1..] {
        rig.now += 16.0;
        rig.to(1, at.x, at.y);
        drift = drift.max(distance(rig.project(ground), *at));
    }
    drift
}

// With the bearing held, each step of a drag on the globe loses
// the turn its rotation would give the bearing. Left at that, the location
// grabbed ends these drags tens to hundreds of pixels from the pointer at
// zoom 2, and up to 50 px at zoom 6. The zoom follows the center's latitude
// through the drag, to keep the planet's size; the location is held at that
// zoom.
#[test]
fn a_drag_on_the_globe_holds_the_location_it_grabbed() {
    let paths = [
        ("across", line(p(250.0, 300.0), p(550.0, 300.0), 4.0)),
        ("across, above the center", line(p(250.0, 220.0), p(550.0, 220.0), 4.0)),
        ("diagonal", line(p(300.0, 200.0), p(520.0, 420.0), 4.0)),
        ("north", line(p(400.0, 250.0), p(430.0, 500.0), 4.0)),
        ("circles", circles(p(460.0, 300.0), 60.0, 3.0, 4.0)),
        ("wide circles", circles(p(520.0, 300.0), 120.0, 5.0, 4.0)),
        ("wide circles, coarse steps", circles(p(520.0, 300.0), 120.0, 5.0, 20.0)),
    ];
    // At zoom 2 with a pitch, the pointer of most of these is at the planet's
    // edge or off it, where the drag doesn't hold.
    for (zoom, pitch) in [(2.0, 0.0), (6.0, 0.0), (6.0, 45.0)] {
        for (name, path) in &paths {
            if zoom == 2.0 && *name == "north" {
                // Ends with the center near the pole.
                continue;
            }
            let mut rig = globe_rig(30.0, zoom, pitch);
            let drift = drag_drift(&mut rig, path);
            assert!(drift < 0.01, "{name} at zoom {zoom}, pitch {pitch}: {drift} px");
            assert_abs_diff_eq!(rig.bearing(), 0.0, epsilon = 1e-9);
        }
    }
    let mut rig = globe_rig(60.0, 2.0, 0.0);
    let drift = drag_drift(&mut rig, &paths[5].1);
    assert!(drift < 0.01, "at latitude 60: {drift} px");
    // A drag that returns to its press returns the camera.
    let center = rig.input.camera.view().center(WrapMode::Unwrapped);
    assert_abs_diff_eq!(center.latitude(), 60.0, epsilon = 1e-6);
    assert_abs_diff_eq!(center.longitude(), 20.0, epsilon = 1e-6);
    assert_abs_diff_eq!(rig.zoom(), 2.0, epsilon = 1e-6);
}

// Where a drag on the globe can't hold its location (the pointer
// at the planet's edge or off it, the center near a pole, a location that
// would turn the planet much faster than the pointer moves), it carries on
// as a drag that doesn't, and takes hold again when it can. Neither change
// jumps: the center moves no more than a few px along the surface per px of
// pointer travel.
#[test]
fn a_drag_on_the_globe_changes_how_it_holds_without_a_jump() {
    let cases = [
        ("off the planet", 30.0, 1.0, 0.0, p(400.0, 300.0), p(720.0, 300.0)),
        ("off the planet, diagonal", 30.0, 1.0, 0.0, p(380.0, 320.0), p(640.0, 80.0)),
        ("a high-latitude location sideways", 50.0, 2.0, 0.0, p(400.0, 130.0), p(700.0, 130.0)),
        ("a location near the pole sideways", 40.0, 2.0, 0.0, p(430.0, 60.0), p(100.0, 100.0)),
        ("to the pole", 60.0, 2.0, 0.0, p(380.0, 200.0), p(420.0, 520.0)),
        ("pitched, to the horizon", 30.0, 2.0, 45.0, p(400.0, 450.0), p(520.0, 230.0)),
        ("pitched, sideways", 30.0, 2.0, 45.0, p(200.0, 400.0), p(700.0, 330.0)),
        ("to the south pole", -60.0, 3.0, 30.0, p(380.0, 400.0), p(420.0, 20.0)),
    ];
    for (name, latitude, zoom, pitch, from, to) in cases {
        let mut rig = globe_rig(latitude, zoom, pitch);
        // There and back.
        let mut path = line(from, to, 1.0);
        path.extend(line(to, from, 1.0).into_iter().skip(1));
        rig.down(1, PointerKind::Mouse, from.x, from.y);
        // The first step that moves the map is the jump past the click
        // tolerance, from the press.
        let mut last = from;
        let mut fastest = 0.0f64;
        for at in &path[1..] {
            rig.now += 16.0;
            let before = rig.input.camera.view().center(WrapMode::Unwrapped);
            let radius = 512.0 * rig.zoom().exp2()
                / std::f64::consts::TAU
                / before.latitude().to_radians().cos().max(85.051_129f64.to_radians().cos());
            rig.to(1, at.x, at.y);
            let after = rig.input.camera.view().center(WrapMode::Unwrapped);
            if after == before {
                continue;
            }
            let (a, b) = (before.latitude().to_radians(), after.latitude().to_radians());
            let turn = (a.sin() * b.sin()
                + a.cos() * b.cos() * (after.longitude() - before.longitude()).to_radians().cos())
            .clamp(-1.0, 1.0)
            .acos();
            fastest = fastest.max(turn * radius / distance(*at, last));
            last = *at;
        }
        assert!(fastest > 0.5, "{name}: {fastest}");
        assert!(fastest < 5.0, "{name}: the center moved {fastest} px per px");
    }
}

// A second finger landing, and the pinch that follows, take the
// drag's hold over without moving the map back to where the first finger
// grabbed it.
#[test]
fn a_finger_landing_in_a_globe_drag_doesnt_jump() {
    let mut rig = globe_rig(30.0, 2.0, 0.0);
    rig.down(1, PointerKind::Touch, 300.0, 300.0);
    for i in 1..=20 {
        rig.now += 16.0;
        rig.to(1, 300.0 + 4.0 * f64::from(i), 300.0);
    }
    rig.down(2, PointerKind::Touch, 500.0, 200.0);
    let ground = rig.unproject(p(440.0, 250.0));
    for i in 1..=20 {
        rig.now += 16.0;
        let shift = 4.0 * f64::from(i);
        let before = rig.project(ground);
        rig.to(1, 380.0 + shift, 300.0);
        rig.to(2, 500.0 + shift, 200.0);
        let step = distance(rig.project(ground), before);
        assert!(step < 6.0, "step {i}: {step} px");
    }
    // The pan of two fingers holds the location under their middle.
    let drift = distance(rig.project(ground), p(520.0, 250.0));
    assert!(drift < 0.5, "{drift} px");
}

/// The notches reported since the last call: the axis, the value, the kind.
fn notch_events(rig: &mut Rig) -> Vec<(Axis, f64, u32)> {
    rig.input
        .take_events()
        .into_iter()
        .filter_map(|event| match event {
            GestureEvent::Notch { axis, value, kind } => Some((axis, value, kind)),
            _ => None,
        })
        .collect()
}

/// Twists two fingers `degrees` counterclockwise around (400, 300), a frame
/// per move, holds still, and lifts them.
fn twist(rig: &mut Rig, degrees: f64) {
    rig.down(1, PointerKind::Touch, 300.0, 300.0);
    rig.down(2, PointerKind::Touch, 500.0, 300.0);
    for i in 1..=10 {
        let angle = -(f64::from(i) / 10.0 * degrees).to_radians();
        let (dx, dy) = (angle.cos() * 100.0, angle.sin() * 100.0);
        rig.now += 16.0;
        rig.to(1, 400.0 - dx, 300.0 - dy);
        rig.to(2, 400.0 + dx, 300.0 + dy);
        rig.frame();
    }
    rig.now += 300.0;
    rig.up(1, 0.0, 0.0);
    rig.up(2, 0.0, 0.0);
}

#[test]
fn a_twist_and_its_snap_report_the_notches_they_reach() {
    // The twist starts at north, which is silent, turns away, and the snap
    // settles back on it.
    let mut rig = Rig::new();
    twist(&mut rig, 19.5);
    assert_eq!(notch_events(&mut rig), []);
    rig.settle();
    assert_eq!(notch_events(&mut rig), [(Axis::Bearing, 0.0, 0)]);

    // A twist across north reports it as it crosses.
    let mut rig = Rig::new();
    rig.input.camera.jump_to(&CameraOptions { bearing: Some(-10.0), ..Default::default() });
    let mut options = GestureOptions::default();
    options.axes.bearing.notches = vec![Notch { spacing: 90.0, offset: 0.0, kind: 3 }];
    rig.input.set_options(options).unwrap();
    twist(&mut rig, 40.0);
    assert_eq!(notch_events(&mut rig), [(Axis::Bearing, 0.0, 3)]);
    rig.settle();
    assert_eq!(notch_events(&mut rig), []);
}

#[test]
fn a_delta_reports_zoom_notches() {
    let mut rig = Rig::new();
    let mut options = GestureOptions::default();
    options.axes.zoom.notches = vec![Notch { spacing: 1.0, offset: 0.0, kind: 7 }];
    rig.input.set_options(options).unwrap();
    for _ in 0..4 {
        rig.send(pixels(p(400.0, 300.0), -90.0));
        rig.frame();
    }
    rig.settle();
    assert_abs_diff_eq!(rig.zoom(), 13.2, epsilon = 1e-9);
    assert_eq!(notch_events(&mut rig), [(Axis::Zoom, 13.0, 7)]);
}

#[test]
fn commands_after_a_gesture_report_no_notches() {
    let mut rig = Rig::new();
    rig.input.camera.jump_to(&CameraOptions { bearing: Some(25.0), ..Default::default() });

    // Once a gesture's snap ends, so do its notches: a command that turns
    // back across north reports nothing.
    twist(&mut rig, 3.0);
    rig.settle();
    rig.input.camera.ease_to(
        &CameraOptions { bearing: Some(-20.0), ..Default::default() },
        &AnimationOptions::new(Duration::from_millis(200)),
    );
    rig.settle();
    assert_eq!(notch_events(&mut rig), []);
}

#[test]
fn pan_and_zoom_turn_their_gestures_off() {
    let mut off = GestureOptions::default();
    off.axes.pan.enabled = false;
    off.axes.zoom.enabled = false;

    // A drag doesn't pan, and a double tap doesn't zoom but still reports.
    let mut rig = Rig::with(&off);
    let ground = rig.unproject(p(400.0, 300.0));
    rig.fling(400.0, 20.0);
    assert!(distance(rig.project(ground), p(400.0, 300.0)) < 1e-6);
    rig.down(1, PointerKind::Touch, 200.0, 200.0);
    rig.up(1, 200.0, 200.0);
    rig.now += 100.0;
    rig.down(1, PointerKind::Touch, 200.0, 200.0);
    rig.up(1, 200.0, 200.0);
    rig.settle();
    assert_eq!(rig.zoom(), 12.0);
    assert!(rig.input.take_events().contains(&GestureEvent::DoubleTap { id: 1, position: p(200.0, 200.0) }));

    // Spreading and moving two fingers neither zooms nor pans.
    rig.down(1, PointerKind::Touch, 300.0, 300.0);
    rig.down(2, PointerKind::Touch, 500.0, 300.0);
    for i in 1..=10 {
        let half = 100.0 * (1.0 + f64::from(i) / 10.0);
        rig.now += 16.0;
        rig.to(1, 450.0 - half, 300.0);
        rig.to(2, 450.0 + half, 300.0);
    }
    rig.up(1, 250.0, 300.0);
    rig.up(2, 650.0, 300.0);
    rig.settle();
    assert_eq!(rig.zoom(), 12.0);
    assert!(distance(rig.project(ground), p(400.0, 300.0)) < 1e-6);

    // A box-zoom drag pans nothing rather than zooming to a box, and deltas
    // that pan or zoom go unhandled.
    rig.down_with(1, PointerKind::Mouse, 100.0, 100.0, BOX);
    rig.to(1, 500.0, 400.0);
    assert_eq!(rig.input.box_zoom(), None);
    rig.up(1, 500.0, 400.0);
    assert!(!rig.input.handle(key(p(100.0, 0.0), 0.0, 0.0), rig.now));
    assert!(!rig.input.handle(detents(p(100.0, 100.0), -1.0), rig.now));
    rig.settle();
    assert_eq!(rig.zoom(), 12.0);
    assert!(distance(rig.project(ground), p(400.0, 300.0)) < 1e-6);
}

#[test]
fn options_out_of_range_are_rejected() {
    let mut rig = Rig::new();
    let mut options = GestureOptions::default();
    options.axes.bearing.notches = vec![Notch { spacing: 0.0, offset: 0.0, kind: 0 }];
    assert_eq!(rig.input.set_options(options.clone()), Err(InvalidGestureOptions::Notch("bearing")));
    let camera = TestCamera { transform: transform(), ends: HashMap::default(), changes: Vec::new() };
    assert!(GestureRecognizer::with_options(camera, options).is_err());

    let mut options = GestureOptions::default();
    let mut decay = MomentumDecay::ANDROID_FLING;
    decay.max_speed = -1.0;
    options.axes.pan.momentum = Some(decay);
    assert!(matches!(rig.input.set_options(options), Err(InvalidGestureOptions::Momentum("pan", _))));

    let mut options = GestureOptions::default();
    options.gestures.tap_drag.zoom_per_px = f64::NAN;
    assert_eq!(rig.input.set_options(options), Err(InvalidGestureOptions::Rate));

    let mut options = GestureOptions::default();
    options.gestures.deltas.max_step_zoom = 0.0;
    assert_eq!(rig.input.set_options(options), Err(InvalidGestureOptions::MaxStepZoom));

    let mut options = GestureOptions::default();
    options.metrics.touch_slop = -1.0;
    assert_eq!(rig.input.set_options(options), Err(InvalidGestureOptions::Metric("touch_slop")));

    let mut options = GestureOptions::default();
    options.metrics.long_press = Duration::ZERO;
    assert_eq!(rig.input.set_options(options), Err(InvalidGestureOptions::LongPress));

    // The recognizer keeps the options it had.
    assert_eq!(rig.input.options(), &GestureOptions::default());
}

#[test]
fn a_pan_can_glide_as_androids_fling() {
    let mut options = GestureOptions::default();
    options.axes.pan.momentum = Some(MomentumDecay::ANDROID_FLING);
    let mut rig = Rig::with(&options);
    // 500 px/s: Android's fling glides 0.35 × the speed × its duration.
    let past = rig.fling(100.0, 8.0);
    let seconds = 0.555_182 * 0.5f64.powf(0.736_267_6);
    assert_abs_diff_eq!(past, 0.35 * 500.0 * seconds, epsilon = 1.0);
}

#[test]
fn a_cancelled_finger_cancels_the_whole_gesture() {
    // Two fingers that would tap: one is taken away, so the other's lift
    // reports no two-finger tap.
    let mut rig = Rig::new();
    rig.down(1, PointerKind::Touch, 300.0, 300.0);
    rig.down(2, PointerKind::Touch, 400.0, 300.0);
    rig.now += 60.0;
    rig.send(Input::PointerCancel { id: 1 });
    rig.up(2, 400.0, 300.0);
    assert_eq!(rig.input.take_events(), []);

    // A delta that joined the gesture stops with it, and the remaining
    // finger moves nothing.
    rig.down(1, PointerKind::Touch, 300.0, 300.0);
    rig.down(2, PointerKind::Touch, 400.0, 300.0);
    rig.send(detents(p(350.0, 300.0), -3.0));
    rig.frame();
    rig.send(Input::PointerCancel { id: 1 });
    let zoom = rig.zoom();
    let ground = rig.unproject(p(400.0, 300.0));
    rig.now += 16.0;
    rig.to(2, 450.0, 300.0);
    rig.up(2, 450.0, 300.0);
    rig.settle();
    assert_eq!(rig.zoom(), zoom);
    assert!(distance(rig.project(ground), p(400.0, 300.0)) < 1e-6);
    assert!(!rig.input.camera.is_gesture_in_progress());
}

#[test]
fn a_second_press_held_still_is_a_long_press_and_no_double_tap() {
    for timed in [true, false] {
        let mut rig = Rig::new();
        rig.down(1, PointerKind::Touch, 300.0, 300.0);
        rig.up(1, 300.0, 300.0);
        rig.now += 100.0;
        rig.input.take_events();
        rig.down(1, PointerKind::Touch, 300.0, 300.0);
        assert_eq!(rig.input.next_tick(), Some(NextTick::At(rig.now + 500.0)), "the second press is timed");
        if timed {
            for _ in 0..32 {
                rig.frame();
            }
        } else {
            rig.now += 600.0;
        }
        rig.up(1, 300.0, 300.0);
        let position = p(300.0, 300.0);
        assert_eq!(rig.input.take_events(), [GestureEvent::LongPress { id: 1, position }], "timed: {timed}");
        rig.settle();
        assert_eq!(rig.zoom(), 12.0, "timed: {timed}");
    }
}

#[test]
fn the_next_tick_is_every_frame_only_while_something_moves() {
    let mut rig = Rig::new();
    assert_eq!(rig.input.next_tick(), None);
    // A press held still waits for the long press; a drag moves the camera.
    rig.down(1, PointerKind::Mouse, 200.0, 200.0);
    assert_eq!(rig.input.next_tick(), Some(NextTick::At(rig.now + 500.0)));
    rig.now += 16.0;
    rig.to(1, 250.0, 200.0);
    assert_eq!(rig.input.next_tick(), Some(NextTick::Frame));
    rig.now += 300.0;
    rig.up(1, 250.0, 200.0);
    rig.settle();
    assert_eq!(rig.input.next_tick(), None);

    // Without notches to watch, a continuous delta asks only for its idle end.
    let mut options = GestureOptions::default();
    options.axes.bearing.notches.clear();
    let mut rig = Rig::with(&options);
    rig.send(pixels(p(400.0, 300.0), -30.0));
    assert_eq!(rig.input.next_tick(), Some(NextTick::At(rig.now + 200.0)));
    // A discrete one asks for frames while it eases.
    rig.send(detents(p(400.0, 300.0), -1.0));
    assert_eq!(rig.input.next_tick(), Some(NextTick::Frame));
}

/// A rig whose camera is a 256 pixel square view of the identity's world
/// square at zoom 0, centered on the square's north edge, so that the top of
/// the view is north of the square, where no location is.
fn north_of_the_identity_square() -> Rig {
    let mut rig = Rig::new();
    let camera = &mut rig.input.camera;
    camera.set_projection(ViewProjection::Registered(crate::tests::crs::identity()));
    camera.resize(Size::new(256, 256)).unwrap();
    camera.jump_to(&CameraOptions {
        center: Some(LatLng::new(90.0, 0.0).unwrap()),
        zoom: Some(0.0),
        ..Default::default()
    });
    camera.take_events();
    rig
}

/// A drag that starts where no location is moves the map as far as the
/// pointer, rather than holding the square's edge under it.
#[test]
fn a_drag_from_north_of_the_identity_square_pans_by_the_distance_dragged() {
    let mut rig = north_of_the_identity_square();
    let pole = LatLng::new(90.0, 0.0).unwrap();
    assert_abs_diff_eq!(128.0, rig.project(pole).y, epsilon = 1e-6);

    rig.down(1, PointerKind::Mouse, 128.0, 40.0);
    rig.now += 16.0;
    rig.to(1, 128.0, 30.0);
    // Held still past the release window, so no glide follows.
    rig.now += 1000.0;
    rig.up(1, 128.0, 30.0);
    rig.settle();

    // At zoom 0 the identity's 180 degrees are 512 pixels.
    let center = rig.input.camera.camera().center.unwrap();
    assert_abs_diff_eq!(90.0 - 10.0 * 180.0 / 512.0, center.latitude(), epsilon = 1e-6);
    assert_abs_diff_eq!(118.0, rig.project(pole).y, epsilon = 1e-6);
}

/// A zoom around a point where no location is zooms around the center,
/// rather than holding the square's edge, which would slide along under the
/// point as the map zooms.
#[test]
fn a_zoom_from_north_of_the_identity_square_zooms_around_the_center() {
    let mut rig = north_of_the_identity_square();
    rig.send(zoom_delta(p(200.0, 40.0), false, 1.0));

    let camera = rig.input.camera.camera();
    assert_abs_diff_eq!(1.0, camera.zoom.unwrap(), epsilon = 1e-6);
    let center = camera.center.unwrap();
    assert_abs_diff_eq!(90.0, center.latitude(), epsilon = 1e-6);
    assert_abs_diff_eq!(0.0, center.longitude(), epsilon = 1e-6);
}

#[test]
fn disabled_tap_drag_falls_through_to_pan_while_double_tap_still_fires() {
    let mut options = GestureOptions::default();
    options.gestures.tap_drag.enabled = false;
    let mut rig = Rig::with(&options);
    let zoom = rig.zoom();
    let grab = p(200.0, 200.0);
    let ground = rig.unproject(grab);

    // Tap, then quickly press and drag: pans instead of quick-zooming.
    rig.down(1, PointerKind::Touch, grab.x, grab.y);
    rig.up(1, grab.x, grab.y);
    rig.now += 150.0;
    rig.down(1, PointerKind::Touch, grab.x, grab.y);
    rig.now += 16.0;
    rig.to(1, grab.x, grab.y + 80.0);
    rig.now += 300.0;
    rig.up(1, grab.x, grab.y + 80.0);
    rig.settle();
    assert_abs_diff_eq!(rig.zoom(), zoom, epsilon = 1e-9);
    let moved = rig.project(ground);
    assert!(distance(moved, p(grab.x, grab.y + 80.0)) < 1e-6, "{moved:?}");

    // A quick second tap without dragging still fires DoubleTap and zooms.
    rig.now += 1000.0;
    rig.input.take_events();
    rig.down(1, PointerKind::Touch, 300.0, 300.0);
    rig.up(1, 300.0, 300.0);
    rig.now += 150.0;
    rig.down(1, PointerKind::Touch, 300.0, 300.0);
    rig.up(1, 300.0, 300.0);
    let events = rig.input.take_events();
    assert!(events.contains(&GestureEvent::DoubleTap { id: 1, position: p(300.0, 300.0) }), "{events:?}");
    rig.settle();
    assert_abs_diff_eq!(rig.zoom(), zoom + 1.0, epsilon = 1e-9);
}

#[test]
fn drag_action_none_never_drags_and_cancels_tap_past_slop() {
    let mut rig = Rig::new();
    let center = rig.input.camera.camera().center.unwrap();
    // Tap within slop still fires Tap.
    rig.down_action(1, PointerKind::Mouse, 200.0, 200.0, DragAction::None, PointerFlags::default());
    rig.to(1, 201.0, 200.0);
    rig.up(1, 201.0, 200.0);
    assert_eq!(rig.input.take_events(), [GestureEvent::Tap { id: 1, position: p(201.0, 200.0) }]);

    // Dragging past slop neither moves the map nor emits a tap.
    rig.now += 1000.0;
    rig.input.tick(rig.now);
    rig.input.take_events();
    rig.down_action(1, PointerKind::Mouse, 200.0, 200.0, DragAction::None, PointerFlags::default());
    rig.send(Input::Modes(BOX));
    rig.now += 16.0;
    rig.to(1, 300.0, 200.0);
    assert_eq!(rig.input.box_zoom(), None);
    rig.up(1, 300.0, 200.0);
    rig.settle();
    assert_eq!(rig.input.take_events(), []);
    assert_eq!(rig.input.camera.camera().center.unwrap(), center);
}

#[test]
fn pointer_flags_gate_pinch_and_tap_drag() {
    let mut rig = Rig::new();
    let zoom = rig.zoom();
    // Touch without allow_pinch doesn't transform, but still recognizes TwoFingerTap.
    let no_pinch = PointerFlags { allow_pinch: false, allow_tap_drag: false, zoom_out: false };
    rig.down_action(1, PointerKind::Touch, 300.0, 300.0, DragAction::Pan, no_pinch);
    rig.down_action(2, PointerKind::Touch, 500.0, 300.0, DragAction::Pan, no_pinch);
    rig.now += 16.0;
    rig.to(1, 200.0, 300.0);
    rig.to(2, 600.0, 300.0);
    rig.up(1, 200.0, 300.0);
    rig.up(2, 600.0, 300.0);
    rig.settle();
    assert_abs_diff_eq!(rig.zoom(), zoom, epsilon = 1e-9);
    assert_eq!(rig.input.take_events(), []);

    rig.now += 1000.0;
    rig.down_action(1, PointerKind::Touch, 300.0, 300.0, DragAction::Pan, no_pinch);
    rig.down_action(2, PointerKind::Touch, 400.0, 300.0, DragAction::Pan, no_pinch);
    rig.now += 60.0;
    rig.up(1, 300.0, 300.0);
    rig.up(2, 400.0, 300.0);
    assert_eq!(rig.input.take_events(), [GestureEvent::TwoFingerTap { position: p(350.0, 300.0) }]);
    rig.settle();
    assert_abs_diff_eq!(rig.zoom(), zoom - 1.0, epsilon = 1e-9);

    // A Pen pointer with allow_tap_drag can quick-zoom.
    rig.now += 1000.0;
    let pen_tap_drag = PointerFlags { allow_pinch: false, allow_tap_drag: true, zoom_out: false };
    rig.down_action(1, PointerKind::Pen, 200.0, 200.0, DragAction::Pan, pen_tap_drag);
    rig.up(1, 200.0, 200.0);
    rig.now += 150.0;
    rig.down_action(1, PointerKind::Pen, 200.0, 200.0, DragAction::Pan, pen_tap_drag);
    rig.now += 16.0;
    rig.to(1, 200.0, 328.0);
    rig.now += 300.0;
    rig.up(1, 200.0, 328.0);
    rig.settle();
    assert_abs_diff_eq!(rig.zoom(), zoom, epsilon = 1e-9);
}

#[test]
fn pinch_options_gate_components_and_rotate_during_zoom() {
    // Disabling rotate_during_zoom suppresses rotation once zoom locks in.
    let mut options = GestureOptions::default();
    options.gestures.pinch.rotate_during_zoom = false;
    let mut rig = Rig::with(&options);
    rig.down(1, PointerKind::Touch, 300.0, 300.0);
    rig.down(2, PointerKind::Touch, 500.0, 300.0);
    // Spread first to activate zoom, then twist while continuing to spread.
    for i in 1..=10 {
        let half = 100.0 + 10.0 * f64::from(i);
        rig.now += 16.0;
        rig.to(1, 400.0 - half, 300.0);
        rig.to(2, 400.0 + half, 300.0);
    }
    for i in 1..=10 {
        let angle = (f64::from(i) / 10.0) * std::f64::consts::FRAC_PI_2;
        let r = 200.0;
        rig.now += 16.0;
        rig.to(1, 400.0 - r * angle.cos(), 300.0 - r * angle.sin());
        rig.to(2, 400.0 + r * angle.cos(), 300.0 + r * angle.sin());
    }
    assert!(rig.zoom() > 12.8, "{}", rig.zoom());
    assert_abs_diff_eq!(rig.bearing(), 0.0, epsilon = 1e-9);

    // Disabling pinch.pitch lets vertical two-finger drags pan instead of tilting.
    let mut options = GestureOptions::default();
    options.gestures.pinch.pitch = false;
    let mut rig = Rig::with(&options);
    let ground = rig.unproject(p(400.0, 400.0));
    rig.down(1, PointerKind::Touch, 300.0, 400.0);
    rig.down(2, PointerKind::Touch, 500.0, 400.0);
    for i in 1..=10 {
        rig.now += 16.0;
        let y = 400.0 - 10.0 * f64::from(i);
        rig.to(1, 300.0, y);
        rig.to(2, 500.0, y);
    }
    assert_abs_diff_eq!(rig.pitch(), 0.0, epsilon = 1e-9);
    assert!(rig.project(ground).y < 350.0);
}

#[test]
fn camera_center_anchors_preserve_the_padded_center_across_gestures_and_deltas() {
    let mut options = GestureOptions::default();
    options.gestures.pinch.pan = false;
    options.gestures.pinch.zoom_anchor = GestureAnchor::CameraCenter;
    options.gestures.pinch.rotate_anchor = GestureAnchor::CameraCenter;
    options.gestures.double_tap.anchor = GestureAnchor::CameraCenter;
    let mut rig = Rig::with(&options);
    let padding = crate::geo::EdgeInsets { top: 0.0, left: 0.0, bottom: 200.0, right: 0.0 };
    rig.input.camera.jump_to(&CameraOptions { padding: Some(padding), ..Default::default() });
    // With bottom padding 200 on an 800x600 viewport, padded center is (400, 200).
    let padded_center = p(400.0, 200.0);
    let ground = rig.unproject(padded_center);

    // Delta with anchor: None holds the padded center.
    rig.send(Input::Delta { anchor: None, discrete: false, pan: p(0.0, 0.0), zoom: 1.0, bearing: 30.0, pitch: 0.0 });
    assert!(distance(rig.project(ground), padded_center) < 1e-5, "{:?}", rig.project(ground));

    // Off-center pinch with CameraCenter anchors holds the padded center.
    rig.down(1, PointerKind::Touch, 100.0, 400.0);
    rig.down(2, PointerKind::Touch, 300.0, 400.0);
    for i in 1..=10 {
        let half = 100.0 + 10.0 * f64::from(i);
        let a = f64::from(i) * 0.05;
        rig.now += 16.0;
        rig.to(1, 200.0 - half * a.cos(), 400.0 - half * a.sin());
        rig.to(2, 200.0 + half * a.cos(), 400.0 + half * a.sin());
    }
    rig.now += 300.0;
    rig.up(1, 100.0, 400.0);
    rig.up(2, 300.0, 400.0);
    rig.settle();
    assert!(distance(rig.project(ground), padded_center) < 1e-4, "{:?}", rig.project(ground));

    // Off-center double tap with CameraCenter anchor holds the padded center.
    rig.now += 1000.0;
    rig.down(1, PointerKind::Touch, 100.0, 500.0);
    rig.up(1, 100.0, 500.0);
    rig.now += 150.0;
    rig.down(1, PointerKind::Touch, 100.0, 500.0);
    rig.up(1, 100.0, 500.0);
    rig.settle();
    assert!(distance(rig.project(ground), padded_center) < 1e-4, "{:?}", rig.project(ground));
}

#[test]
fn zero_step_and_box_durations_apply_immediately_and_metrics_control_slop_and_timeouts() {
    let mut options = GestureOptions::default();
    options.gestures.deltas.step_duration = Duration::ZERO;
    options.gestures.box_zoom.duration = Duration::ZERO;
    options.metrics.touch_slop = 20.0;
    options.metrics.pointer_slop = 2.0;
    options.metrics.long_press = Duration::from_millis(250);
    let mut rig = Rig::with(&options);

    // Discrete delta applies immediately when step_duration is zero.
    let zoom = rig.zoom();
    rig.send(Input::Delta { anchor: None, discrete: true, pan: p(0.0, 0.0), zoom: 1.0, bearing: 0.0, pitch: 0.0 });
    assert_abs_diff_eq!(rig.zoom(), zoom + 1.0, epsilon = 1e-9);

    // Box zoom jumps immediately when box_zoom.duration is zero.
    rig.down_action(1, PointerKind::Mouse, 100.0, 100.0, DragAction::BoxZoom, PointerFlags::default());
    rig.to(1, 500.0, 400.0);
    rig.up(1, 500.0, 400.0);
    assert_abs_diff_eq!(rig.zoom(), zoom + 2.0, epsilon = 1e-9);

    // Touch slop 20 px lets a 15 px touch press stay a tap, while mouse slop 2 px drags at 5 px.
    rig.now += 1000.0;
    rig.input.take_events();
    rig.down(1, PointerKind::Touch, 200.0, 200.0);
    rig.to(1, 215.0, 200.0);
    rig.up(1, 215.0, 200.0);
    assert_eq!(rig.input.take_events(), [GestureEvent::Tap { id: 1, position: p(215.0, 200.0) }]);

    // Long press fires at the custom 250 ms timeout.
    rig.now += 1000.0;
    rig.input.tick(rig.now);
    rig.input.take_events();
    rig.down(1, PointerKind::Touch, 200.0, 200.0);
    assert_eq!(rig.input.next_tick(), Some(NextTick::At(rig.now + 250.0)));
    rig.now += 250.0;
    rig.input.tick(rig.now);
    assert_eq!(rig.input.take_events(), [GestureEvent::LongPress { id: 1, position: p(200.0, 200.0) }]);
}

#[test]
fn drag_rotate_anchor_and_rates_apply() {
    let mut options = GestureOptions::default();
    options.gestures.drag.rotate_anchor = GestureAnchor::FocalPoint;
    options.gestures.drag.rotate_bearing_per_px = 1.0;
    options.gestures.drag.rotate_pitch_per_px = 0.5;
    let mut rig = Rig::with(&options);
    let press = p(200.0, 200.0);
    let ground = rig.unproject(press);

    rig.down_action(1, PointerKind::Mouse, press.x, press.y, DragAction::Rotate, PointerFlags::default());
    rig.now += 16.0;
    rig.to(1, press.x + 30.0, press.y + 20.0);
    rig.now += 300.0;
    rig.up(1, press.x + 30.0, press.y + 20.0);
    rig.settle();
    assert_abs_diff_eq!(rig.bearing(), 30.0, epsilon = 1e-6);
    assert_abs_diff_eq!(rig.pitch(), 10.0, epsilon = 1e-6);
    assert!(distance(rig.project(ground), press) < 1e-5, "{:?}", rig.project(ground));
}

#[test]
fn disabling_single_pointer_pan_still_allows_pinch_after_first_touch_moves() {
    for use_drag_none in [false, true] {
        let mut options = GestureOptions::default();
        if !use_drag_none {
            options.gestures.drag.pan = false;
        }
        let mut rig = Rig::with(&options);
        let zoom = rig.zoom();
        let action = if use_drag_none { DragAction::None } else { DragAction::Pan };
        let flags = PointerFlags::for_kind(PointerKind::Touch);
        rig.down_action(1, PointerKind::Touch, 300.0, 300.0, action, flags);
        rig.now += 16.0;
        rig.to(1, 320.0, 300.0); // crosses slop before finger 2 lands
        rig.down_action(2, PointerKind::Touch, 520.0, 300.0, action, flags);
        for i in 1..=10 {
            let half = 100.0 + 10.0 * f64::from(i);
            rig.now += 16.0;
            rig.to(1, 420.0 - half, 300.0);
            rig.to(2, 420.0 + half, 300.0);
        }
        assert!(rig.zoom() > zoom + 0.5, "use_drag_none={use_drag_none}, zoom={}", rig.zoom());
    }
}

#[test]
fn a_pan_delta_with_an_anchor_does_not_reanchor_an_in_flight_center_zoom_ease() {
    let mut rig = Rig::new();
    let padding = crate::geo::EdgeInsets { top: 0.0, left: 0.0, bottom: 200.0, right: 0.0 };
    rig.input.camera.jump_to(&CameraOptions { padding: Some(padding), ..Default::default() });
    let padded_center = p(400.0, 200.0);
    let ground = rig.unproject(padded_center);

    rig.send(Input::Delta { anchor: None, discrete: true, pan: p(0.0, 0.0), zoom: 1.0, bearing: 0.0, pitch: 0.0 });
    rig.frame();
    // Pan-only delta with an off-center cursor anchor must not reanchor the zoom ease.
    rig.send(Input::Delta {
        anchor: Some(p(50.0, 550.0)),
        discrete: false,
        pan: p(20.0, 0.0),
        zoom: 0.0,
        bearing: 0.0,
        pitch: 0.0,
    });
    // Track where the ground moved to after the 20 px pan, then verify the
    // remaining zoom ease holds the padded center (not (50, 550)).
    let panned_center_ground = rig.unproject(padded_center);
    rig.settle();
    assert_abs_diff_eq!(rig.zoom(), 13.0, epsilon = 1e-6);
    assert!(
        distance(rig.project(panned_center_ground), padded_center) < 1e-4,
        "{:?}",
        rig.project(panned_center_ground)
    );
    assert!(distance(rig.project(ground), padded_center) > 10.0);
}

#[test]
fn zero_pinch_pitch_slop_still_waits_for_both_fingers_to_move() {
    let mut options = GestureOptions::default();
    options.metrics.pinch_pitch_slop = 0.0;
    let mut rig = Rig::with(&options);
    rig.down(1, PointerKind::Touch, 300.0, 400.0);
    rig.down(2, PointerKind::Touch, 500.0, 400.0);
    for i in 1..=10 {
        rig.now += 16.0;
        let y = 400.0 - 5.0 * f64::from(i);
        rig.to(1, 300.0, y);
        rig.to(2, 500.0, y);
    }
    assert!(rig.pitch() > 20.0, "pitch={}", rig.pitch());
}

#[test]
fn focal_point_rotate_drag_keeps_its_anchor_through_pitch_momentum() {
    let mut options = GestureOptions::default();
    options.gestures.drag.rotate_anchor = GestureAnchor::FocalPoint;
    options.gestures.drag.rotate_pitch_per_px = -0.5;
    let mut rig = Rig::with(&options);
    let press = p(200.0, 200.0);
    let ground = rig.unproject(press);

    rig.down_action(1, PointerKind::Mouse, press.x, press.y, DragAction::Rotate, PointerFlags::default());
    for i in 1..=6 {
        rig.now += 16.0;
        rig.to(1, press.x, press.y - 10.0 * f64::from(i));
    }
    let pitch_at_release = rig.pitch();
    rig.up(1, press.x, press.y - 60.0);
    rig.settle();
    assert!(rig.pitch() > pitch_at_release + 5.0, "glided: {} -> {}", pitch_at_release, rig.pitch());
    assert!(distance(rig.project(ground), press) < 1e-4, "{:?}", rig.project(ground));
}

#[test]
fn rotate_during_zoom_false_clears_bearing_momentum_when_zoom_takes_over() {
    let mut options = GestureOptions::default();
    options.gestures.pinch.rotate_during_zoom = false;
    options.axes.bearing.snap = None;
    let mut rig = Rig::with(&options);
    rig.down(1, PointerKind::Touch, 300.0, 300.0);
    rig.down(2, PointerKind::Touch, 500.0, 300.0);
    // Twist quickly at constant radius to build bearing velocity.
    for i in 1..=5 {
        let a = f64::from(i) * 0.15;
        rig.now += 16.0;
        rig.to(1, 400.0 - 100.0 * a.cos(), 300.0 - 100.0 * a.sin());
        rig.to(2, 400.0 + 100.0 * a.cos(), 300.0 + 100.0 * a.sin());
    }
    let a: f64 = 5.0 * 0.15;
    // Now spread rapidly past pinch_zoom_threshold and lift immediately.
    rig.now += 16.0;
    rig.to(1, 400.0 - 160.0 * a.cos(), 300.0 - 160.0 * a.sin());
    rig.to(2, 400.0 + 160.0 * a.cos(), 300.0 + 160.0 * a.sin());
    let bearing_before_up = rig.bearing();
    assert!(bearing_before_up.abs() > 10.0, "{bearing_before_up}");
    rig.up(1, 400.0 - 160.0 * a.cos(), 300.0 - 160.0 * a.sin());
    rig.up(2, 400.0 + 160.0 * a.cos(), 300.0 + 160.0 * a.sin());
    rig.settle();
    assert_abs_diff_eq!(rig.bearing(), bearing_before_up, epsilon = 1e-6);
}

#[test]
fn pinch_keeps_staged_glide_and_snap_when_single_pointer_pan_is_off() {
    for use_drag_none in [false, true] {
        let mut options = GestureOptions::default();
        if !use_drag_none {
            options.gestures.drag.pan = false;
        }
        let mut rig = Rig::with(&options);
        let action = if use_drag_none { DragAction::None } else { DragAction::Pan };
        let flags = PointerFlags::for_kind(PointerKind::Touch);
        rig.down_action(1, PointerKind::Touch, 300.0, 300.0, action, flags);
        rig.down_action(2, PointerKind::Touch, 500.0, 300.0, action, flags);
        for i in 1..=6 {
            rig.now += 16.0;
            let half = 100.0 + 25.0 * f64::from(i);
            rig.to(1, 400.0 - half, 300.0);
            rig.to(2, 400.0 + half, 300.0);
        }
        let zoom_before_up = rig.zoom();
        // Lift finger 1, then move remaining finger (suppressed), then lift finger 2 within 100 ms.
        rig.up(1, 150.0, 300.0);
        let center_after_first_up = rig.input.camera.camera().center;
        rig.now += 16.0;
        rig.to(2, 680.0, 300.0);
        assert_eq!(rig.input.camera.camera().center, center_after_first_up, "remaining finger must not pan");
        rig.up(2, 680.0, 300.0);
        rig.settle();
        assert!(
            rig.zoom() > zoom_before_up + 0.1,
            "use_drag_none={use_drag_none}: {} -> {}",
            zoom_before_up,
            rig.zoom()
        );

        // Also check staged bearing snap when lifting fingers sequentially.
        let mut rig = Rig::with(&options);
        rig.down_action(1, PointerKind::Touch, 300.0, 300.0, action, flags);
        rig.down_action(2, PointerKind::Touch, 500.0, 300.0, action, flags);
        // Twist past rotate threshold then return within 7 deg of north.
        let past = 0.35_f64;
        rig.now += 16.0;
        rig.to(1, 400.0 - 100.0 * past.cos(), 300.0 - 100.0 * past.sin());
        rig.to(2, 400.0 + 100.0 * past.cos(), 300.0 + 100.0 * past.sin());
        let near = 0.06_f64;
        rig.now += 16.0;
        rig.to(1, 400.0 - 100.0 * near.cos(), 300.0 - 100.0 * near.sin());
        rig.to(2, 400.0 + 100.0 * near.cos(), 300.0 + 100.0 * near.sin());
        assert!(rig.bearing().abs() > 1.0 && rig.bearing().abs() < 7.0, "bearing={}", rig.bearing());
        rig.now += 300.0; // settle velocity so only snap acts on release
        rig.up(1, 400.0 - 100.0 * near.cos(), 300.0 - 100.0 * near.sin());
        rig.now += 16.0;
        rig.up(2, 400.0 + 100.0 * near.cos(), 300.0 + 100.0 * near.sin());
        rig.settle();
        assert_abs_diff_eq!(rig.bearing(), 0.0, epsilon = 1e-6);
    }
}

#[test]
fn allow_tap_drag_takes_precedence_over_drag_action_none() {
    let mut rig = Rig::new();
    let with_tap_drag = PointerFlags { allow_pinch: false, allow_tap_drag: true, zoom_out: false };
    rig.down_action(1, PointerKind::Touch, 200.0, 200.0, DragAction::None, with_tap_drag);
    rig.up(1, 200.0, 200.0);
    rig.now += 150.0;
    rig.down_action(1, PointerKind::Touch, 200.0, 200.0, DragAction::None, with_tap_drag);
    rig.now += 16.0;
    rig.to(1, 200.0, 328.0);
    rig.now += 300.0;
    rig.up(1, 200.0, 328.0);
    rig.settle();
    assert!(rig.zoom() > 12.5, "zoom={}", rig.zoom());

    // Without allow_tap_drag, DragAction::None does not start a tap-drag either.
    let mut rig = Rig::new();
    rig.down_action(1, PointerKind::Touch, 200.0, 200.0, DragAction::None, PointerFlags::default());
    rig.up(1, 200.0, 200.0);
    rig.now += 150.0;
    rig.down_action(1, PointerKind::Touch, 200.0, 200.0, DragAction::None, PointerFlags::default());
    rig.now += 16.0;
    rig.to(1, 200.0, 328.0);
    rig.up(1, 200.0, 328.0);
    rig.settle();
    assert_abs_diff_eq!(rig.zoom(), 12.0, epsilon = 1e-9);
}

#[test]
fn opted_in_second_touch_transitions_rotate_and_box_zoom_into_pinch() {
    for action in [DragAction::Rotate, DragAction::BoxZoom] {
        let mut rig = Rig::new();
        let flags = PointerFlags::for_kind(PointerKind::Touch);
        rig.down_action(1, PointerKind::Touch, 300.0, 300.0, action, flags);
        rig.now += 16.0;
        rig.to(1, 340.0, 320.0);
        if action == DragAction::BoxZoom {
            assert!(rig.input.box_zoom().is_some());
        }
        let zoom_before = rig.zoom();
        rig.down_action(2, PointerKind::Touch, 540.0, 320.0, action, flags);
        assert_eq!(rig.input.box_zoom(), None);
        for i in 1..=8 {
            rig.now += 16.0;
            let half = 100.0 + 15.0 * f64::from(i);
            rig.to(1, 440.0 - half, 320.0);
            rig.to(2, 440.0 + half, 320.0);
        }
        assert!(rig.zoom() > zoom_before + 0.5, "action={action:?}, zoom={}", rig.zoom());
    }
}

#[test]
fn double_tap_timing_is_consistent_when_quick_zoom_or_zoom_axis_is_disabled() {
    for (tap_drag_enabled, zoom_enabled) in [(true, true), (false, true), (true, false)] {
        let mut options = GestureOptions::default();
        options.gestures.tap_drag.enabled = tap_drag_enabled;
        options.axes.zoom.enabled = zoom_enabled;
        let mut rig = Rig::with(&options);

        rig.down(1, PointerKind::Touch, 200.0, 200.0);
        rig.up(1, 200.0, 200.0);
        rig.input.take_events();

        rig.now += 250.0;
        rig.down(1, PointerKind::Touch, 200.0, 200.0);
        rig.now += 100.0;
        rig.up(1, 200.0, 200.0);
        let events = rig.input.take_events();
        assert!(
            events.contains(&GestureEvent::DoubleTap { id: 1, position: p(200.0, 200.0) }),
            "tap_drag={tap_drag_enabled}, zoom={zoom_enabled}, events={events:?}"
        );
    }
}

#[test]
fn single_tap_confirms_after_interval_or_cancels_on_double_tap_and_tap_drag() {
    let mut options = GestureOptions::default();
    options.metrics.double_tap_interval = Duration::from_millis(300);
    options.axes.bearing.notches.clear();
    let mut rig = Rig::with(&options);
    let pos = p(200.0, 200.0);

    // Lone tap emits Tap immediately, asks for a tick at +300 ms, and confirms SingleTap then.
    rig.down(1, PointerKind::Touch, pos.x, pos.y);
    rig.up(1, pos.x, pos.y);
    assert_eq!(rig.input.take_events(), [GestureEvent::Tap { id: 1, position: pos }]);
    assert_eq!(rig.input.next_tick(), Some(NextTick::At(rig.now + 300.0)));
    rig.now += 299.0;
    assert_eq!(rig.input.tick(rig.now), Some(NextTick::At(rig.now + 1.0)));
    assert_eq!(rig.input.take_events(), []);
    rig.now += 1.0;
    assert_eq!(rig.input.tick(rig.now), None);
    assert_eq!(rig.input.take_events(), [GestureEvent::SingleTap { id: 1, position: pos }]);

    // Double tap suppresses SingleTap for the first tap.
    rig.now += 500.0;
    rig.down(1, PointerKind::Touch, pos.x, pos.y);
    rig.up(1, pos.x, pos.y);
    rig.input.take_events();
    rig.now += 150.0;
    rig.down(1, PointerKind::Touch, pos.x, pos.y);
    rig.up(1, pos.x, pos.y);
    assert_eq!(
        rig.input.take_events(),
        [GestureEvent::Tap { id: 1, position: pos }, GestureEvent::DoubleTap { id: 1, position: pos }]
    );
    rig.now += 500.0;
    rig.input.tick(rig.now);
    assert_eq!(rig.input.take_events(), []);

    // Tap-drag suppresses SingleTap for the first tap.
    rig.now += 500.0;
    rig.down(1, PointerKind::Touch, pos.x, pos.y);
    rig.up(1, pos.x, pos.y);
    rig.input.take_events();
    rig.now += 150.0;
    rig.down(1, PointerKind::Touch, pos.x, pos.y);
    rig.now += 16.0;
    rig.to(1, pos.x, pos.y + 64.0);
    rig.up(1, pos.x, pos.y + 64.0);
    rig.now += 500.0;
    rig.input.tick(rig.now);
    assert_eq!(rig.input.take_events(), []);

    // A far-away second press confirms the earlier tap immediately instead of dropping it.
    rig.now += 500.0;
    rig.down(1, PointerKind::Touch, pos.x, pos.y);
    rig.up(1, pos.x, pos.y);
    rig.input.take_events();
    rig.now += 100.0;
    rig.down(2, PointerKind::Touch, 500.0, 500.0);
    assert_eq!(rig.input.take_events(), [GestureEvent::SingleTap { id: 1, position: pos }]);
    rig.up(2, 500.0, 500.0);

    // Zero double_tap_interval confirms SingleTap immediately on lift with no pending tick.
    let mut zero_interval = GestureOptions::default();
    zero_interval.metrics.double_tap_interval = Duration::ZERO;
    zero_interval.axes.bearing.notches.clear();
    let mut rig = Rig::with(&zero_interval);
    rig.down(1, PointerKind::Touch, pos.x, pos.y);
    rig.up(1, pos.x, pos.y);
    assert_eq!(
        rig.input.take_events(),
        [GestureEvent::Tap { id: 1, position: pos }, GestureEvent::SingleTap { id: 1, position: pos }]
    );
    assert_eq!(rig.input.next_tick(), None);
}

#[test]
fn deferred_drag_holds_pan_until_decided_then_catches_up_and_glides() {
    let mut options = GestureOptions::default();
    options.axes.bearing.notches.clear();

    // Reference: an immediate Pan drag with the exact same moves.
    let mut immediate = Rig::with(&options);
    immediate.down_action(
        1,
        PointerKind::Touch,
        200.0,
        200.0,
        DragAction::Pan,
        PointerFlags::for_kind(PointerKind::Touch),
    );
    let steps = [(1016.0, 215.0, 200.0), (1032.0, 240.0, 200.0), (1048.0, 275.0, 200.0), (1064.0, 315.0, 200.0)];
    for &(t, x, y) in &steps {
        immediate.now = t;
        immediate.to(1, x, y);
    }
    immediate.now = 1072.0;
    immediate.up(1, 315.0, 200.0);
    immediate.settle();

    // Deferred drag: holds pan across slop and two moves, decides Pan at t=1052, then continues.
    let mut deferred = Rig::with(&options);
    let initial = deferred.center();
    deferred.down_action(
        1,
        PointerKind::Touch,
        200.0,
        200.0,
        DragAction::Defer,
        PointerFlags::for_kind(PointerKind::Touch),
    );
    deferred.now = 1016.0;
    assert!(deferred.input.handle(Input::PointerMove { id: 1, position: p(215.0, 200.0) }, deferred.now));
    assert_eq!(
        deferred.input.take_events(),
        [GestureEvent::DragPending { id: 1, origin: p(200.0, 200.0), position: p(215.0, 200.0) }]
    );
    assert_eq!(deferred.center(), initial);
    assert_eq!(deferred.input.next_tick(), None);

    // Moves while pending still hold the camera and do not re-emit DragPending.
    deferred.now = 1032.0;
    assert!(deferred.input.handle(Input::PointerMove { id: 1, position: p(240.0, 200.0) }, deferred.now));
    deferred.now = 1048.0;
    assert!(deferred.input.handle(Input::PointerMove { id: 1, position: p(275.0, 200.0) }, deferred.now));
    assert_eq!(deferred.center(), initial);
    assert_eq!(deferred.input.take_events(), []);

    // Decision catches up from origin and keeps the buffered velocity samples.
    deferred.now = 1052.0;
    assert!(deferred.input.handle(Input::DragDecision { id: 1, drag_action: DragAction::Pan }, deferred.now));
    assert!(deferred.center().longitude() < initial.longitude());

    deferred.now = 1064.0;
    deferred.to(1, 315.0, 200.0);
    deferred.now = 1072.0;
    deferred.up(1, 315.0, 200.0);
    deferred.settle();

    assert_abs_diff_eq!(deferred.center().longitude(), immediate.center().longitude(), epsilon = 1e-6);
    assert_abs_diff_eq!(deferred.center().latitude(), immediate.center().latitude(), epsilon = 1e-6);
}

#[test]
fn deferred_drag_resolved_to_none_holds_camera_and_fires_even_with_pan_disabled() {
    for (axes_pan, drag_pan) in [(true, true), (false, true), (true, false)] {
        let mut options = GestureOptions::default();
        options.axes.pan.enabled = axes_pan;
        options.gestures.drag.pan = drag_pan;
        let mut rig = Rig::with(&options);
        let initial = rig.center();

        let flags = PointerFlags::for_kind(PointerKind::Touch);
        rig.down_action(1, PointerKind::Touch, 300.0, 300.0, DragAction::Defer, flags);
        rig.now += 16.0;
        rig.to(1, 320.0, 300.0);
        assert_eq!(
            rig.input.take_events(),
            [GestureEvent::DragPending { id: 1, origin: p(300.0, 300.0), position: p(320.0, 300.0) }],
            "axes_pan={axes_pan}, drag_pan={drag_pan}"
        );
        assert!(rig.input.handle(Input::DragDecision { id: 1, drag_action: DragAction::None }, rig.now));
        rig.now += 16.0;
        rig.to(1, 420.0, 300.0);
        assert_eq!(rig.center(), initial);

        // A second finger with allow_pinch still pinches after DragAction::None.
        let zoom_before = rig.zoom();
        rig.down_action(2, PointerKind::Touch, 520.0, 300.0, DragAction::Defer, flags);
        for i in 1..=6 {
            rig.now += 16.0;
            let spread = 50.0 + 15.0 * f64::from(i);
            rig.to(1, 470.0 - spread, 300.0);
            rig.to(2, 470.0 + spread, 300.0);
        }
        assert!(rig.zoom() > zoom_before + 0.3, "zoom={}", rig.zoom());
        rig.up(1, 330.0, 300.0);
        rig.up(2, 610.0, 300.0);
    }
}

#[test]
fn deferred_drag_supports_rotate_box_zoom_and_held_modes() {
    // Resolving to Rotate catches up bearing and pitch from origin.
    let mut rig = Rig::new();
    let bearing_before = rig.bearing();
    rig.down_action(1, PointerKind::Mouse, 200.0, 200.0, DragAction::Defer, PointerFlags::default());
    rig.now += 16.0;
    rig.to(1, 240.0, 200.0);
    assert_eq!(
        rig.input.take_events(),
        [GestureEvent::DragPending { id: 1, origin: p(200.0, 200.0), position: p(240.0, 200.0) }]
    );
    assert_abs_diff_eq!(rig.bearing(), bearing_before, epsilon = 1e-9);
    assert!(rig.input.handle(Input::DragDecision { id: 1, drag_action: DragAction::Rotate }, rig.now));
    assert!(rig.bearing().abs() > 10.0, "bearing={}", rig.bearing());
    rig.now += 500.0;
    rig.up(1, 240.0, 200.0);

    // Resolving to BoxZoom activates the box from origin to current position and zooms on lift.
    let mut rig = Rig::new();
    let zoom_before = rig.zoom();
    rig.down_action(1, PointerKind::Mouse, 200.0, 200.0, DragAction::Defer, PointerFlags::default());
    rig.now += 16.0;
    rig.to(1, 300.0, 280.0);
    assert_eq!(rig.input.box_zoom(), None);
    assert!(rig.input.handle(Input::DragDecision { id: 1, drag_action: DragAction::BoxZoom }, rig.now));
    assert_eq!(rig.input.box_zoom(), Some([p(200.0, 200.0), p(300.0, 280.0)]));
    rig.up(1, 300.0, 280.0);
    rig.settle();
    assert!(rig.zoom() > zoom_before + 1.0, "zoom={}", rig.zoom());

    // Held Modes do not bypass Defer before asking, and apply once resolved to Pan.
    let mut rig = Rig::new();
    rig.input.handle(Input::Modes(ROTATE), rig.now);
    rig.down_action(1, PointerKind::Mouse, 200.0, 200.0, DragAction::Defer, PointerFlags::default());
    rig.now += 16.0;
    rig.to(1, 260.0, 200.0);
    assert_eq!(
        rig.input.take_events(),
        [GestureEvent::DragPending { id: 1, origin: p(200.0, 200.0), position: p(260.0, 200.0) }]
    );
    assert_abs_diff_eq!(rig.bearing(), 0.0, epsilon = 1e-9);
    assert!(rig.input.handle(Input::DragDecision { id: 1, drag_action: DragAction::Pan }, rig.now));
    assert!(rig.bearing().abs() > 10.0, "bearing={}", rig.bearing());
}

#[test]
fn deferred_drag_can_resolve_before_slop_without_emitting_pending() {
    for (decision, should_move) in [(DragAction::Pan, true), (DragAction::None, false)] {
        let mut rig = Rig::new();
        let initial = rig.center();
        rig.down_action(
            1,
            PointerKind::Touch,
            200.0,
            200.0,
            DragAction::Defer,
            PointerFlags::for_kind(PointerKind::Touch),
        );
        assert!(rig.input.handle(Input::DragDecision { id: 1, drag_action: decision }, rig.now));
        // Duplicate decision after already resolved is ignored.
        assert!(!rig.input.handle(Input::DragDecision { id: 1, drag_action: DragAction::None }, rig.now));
        rig.now += 16.0;
        rig.to(1, 240.0, 200.0);
        assert_eq!(rig.input.take_events(), []);
        assert_eq!(rig.center() != initial, should_move, "decision={decision:?}");
        rig.up(1, 240.0, 200.0);
    }
}

#[test]
fn deferred_drag_ends_cleanly_on_lift_cancel_pinch_tap_and_stale_decisions() {
    // Lifting during PendingDrag does not emit Tap and ignores a late DragDecision.
    let mut rig = Rig::new();
    let initial = rig.center();
    rig.down_action(1, PointerKind::Touch, 200.0, 200.0, DragAction::Defer, PointerFlags::for_kind(PointerKind::Touch));
    rig.now += 16.0;
    rig.to(1, 230.0, 200.0);
    assert_eq!(rig.input.take_events().len(), 1);
    rig.now += 16.0;
    rig.up(1, 230.0, 200.0);
    assert_eq!(rig.input.take_events(), []);
    assert!(!rig.input.handle(Input::DragDecision { id: 1, drag_action: DragAction::Pan }, rig.now));
    assert_eq!(rig.center(), initial);

    // Tap without crossing slop still emits Tap, not DragPending.
    rig.now += 100.0;
    rig.down_action(2, PointerKind::Touch, 200.0, 200.0, DragAction::Defer, PointerFlags::for_kind(PointerKind::Touch));
    rig.now += 16.0;
    rig.to(2, 202.0, 200.0);
    rig.now += 14.0;
    rig.up(2, 202.0, 200.0);
    assert_eq!(rig.input.take_events(), [GestureEvent::Tap { id: 2, position: p(202.0, 200.0) }]);

    // Second touch finger during PendingDrag starts Pinch; lifting one finger does not pan an unresolved press.
    let mut rig = Rig::new();
    let flags = PointerFlags::for_kind(PointerKind::Touch);
    rig.down_action(1, PointerKind::Touch, 300.0, 300.0, DragAction::Defer, flags);
    rig.now += 16.0;
    rig.to(1, 320.0, 300.0);
    rig.input.take_events();
    let zoom_before = rig.zoom();
    rig.down_action(2, PointerKind::Touch, 520.0, 300.0, DragAction::Defer, flags);
    assert!(!rig.input.handle(Input::DragDecision { id: 1, drag_action: DragAction::Pan }, rig.now));
    for i in 1..=6 {
        rig.now += 16.0;
        let spread = 100.0 + 15.0 * f64::from(i);
        rig.to(1, 420.0 - spread, 300.0);
        rig.to(2, 420.0 + spread, 300.0);
    }
    assert!(rig.zoom() > zoom_before + 0.3);
    rig.up(2, 610.0, 300.0);
    let after_pinch = rig.center();
    rig.now += 16.0;
    rig.to(1, 280.0, 300.0);
    assert_eq!(rig.center(), after_pinch);
    rig.up(1, 280.0, 300.0);

    // Invalid decision inputs (wrong id, Defer) are ignored.
    rig.now += 100.0;
    rig.down_action(3, PointerKind::Mouse, 200.0, 200.0, DragAction::Defer, PointerFlags::default());
    assert!(!rig.input.handle(Input::DragDecision { id: 99, drag_action: DragAction::Pan }, rig.now));
    assert!(!rig.input.handle(Input::DragDecision { id: 3, drag_action: DragAction::Defer }, rig.now));
    rig.send(Input::PointerCancel { id: 3 });
}

#[test]
fn two_finger_transforms_wait_for_touch_slop_before_claiming() {
    let mut options = GestureOptions::default();
    options.metrics.touch_slop = 18.0;

    // Pan, spread (zoom), twist (rotate), and vertical tilt all stay inert while
    // within touch_slop, even when component thresholds (pinch_pitch_slop = 2,
    // pinch_zoom_threshold = 0.1, pinch_rotate_threshold = 25) are smaller.
    for kind in ["pan", "zoom", "rotate", "pitch"] {
        let mut rig = Rig::with(&options);
        let initial_center = rig.center();
        let initial_zoom = rig.zoom();
        let initial_bearing = rig.bearing();
        let initial_pitch = rig.pitch();

        rig.down(1, PointerKind::Touch, 90.0, 150.0);
        rig.down(2, PointerKind::Touch, 210.0, 150.0);
        assert!(!rig.input.pointer_gesture_active(), "{kind}: active on down");

        for step in 1..=17 {
            let s = f64::from(step);
            let (p1, p2) = match kind {
                "pan" => (p(90.0 + s, 150.0), p(210.0 + s, 150.0)),
                "zoom" => (p(90.0 - s, 150.0), p(210.0 + s, 150.0)),
                "rotate" => {
                    let rad = s / 60.0;
                    let (dx, dy) = (60.0 * rad.cos(), 60.0 * rad.sin());
                    (p(150.0 - dx, 150.0 - dy), p(150.0 + dx, 150.0 + dy))
                }
                "pitch" => (p(90.0, 150.0 - s), p(210.0, 150.0 - s)),
                _ => unreachable!(),
            };
            rig.now += 16.0;
            rig.to(1, p1.x, p1.y);
            rig.to(2, p2.x, p2.y);
            assert!(!rig.input.pointer_gesture_active(), "{kind} step {step}: claimed below touch_slop");
            assert_eq!(rig.center(), initial_center, "{kind} step {step}: panned below touch_slop");
            assert_eq!(rig.zoom(), initial_zoom, "{kind} step {step}: zoomed below touch_slop");
            assert_eq!(rig.bearing(), initial_bearing, "{kind} step {step}: rotated below touch_slop");
            assert_eq!(rig.pitch(), initial_pitch, "{kind} step {step}: pitched below touch_slop");
        }

        // Continuing past touch_slop activates and moves the expected axis.
        for step in 18..=35 {
            let s = f64::from(step);
            let (p1, p2) = match kind {
                "pan" => (p(90.0 + s, 150.0), p(210.0 + s, 150.0)),
                "zoom" => (p(90.0 - s, 150.0), p(210.0 + s, 150.0)),
                "rotate" => {
                    let rad = s / 60.0;
                    let (dx, dy) = (60.0 * rad.cos(), 60.0 * rad.sin());
                    (p(150.0 - dx, 150.0 - dy), p(150.0 + dx, 150.0 + dy))
                }
                "pitch" => (p(90.0, 150.0 - s), p(210.0, 150.0 - s)),
                _ => unreachable!(),
            };
            rig.now += 16.0;
            rig.to(1, p1.x, p1.y);
            rig.to(2, p2.x, p2.y);
        }
        assert!(rig.input.pointer_gesture_active(), "{kind}: not active past touch_slop");
        match kind {
            "pan" => assert_ne!(rig.center(), initial_center),
            "zoom" => assert!(rig.zoom() > initial_zoom),
            "rotate" => assert!(rig.bearing().abs() > 0.1),
            "pitch" => assert!(rig.pitch() > initial_pitch),
            _ => unreachable!(),
        }
        rig.send(Input::PointerCancel { id: 1 });
        rig.send(Input::PointerCancel { id: 2 });
        assert!(!rig.input.pointer_gesture_active(), "{kind}: still active after cancel");
    }

    // Small vertical jitter above pinch_pitch_slop but within touch_slop remains
    // a two-finger tap without tilting the camera.
    let mut rig = Rig::new();
    rig.down(1, PointerKind::Touch, 300.0, 400.0);
    rig.down(2, PointerKind::Touch, 500.0, 400.0);
    rig.now += 16.0;
    rig.to(1, 300.0, 396.0);
    rig.to(2, 500.0, 396.0);
    assert!(!rig.input.pointer_gesture_active());
    assert_eq!(rig.pitch(), 0.0);
    rig.now += 16.0;
    rig.up(1, 300.0, 396.0);
    rig.up(2, 500.0, 396.0);
    assert_eq!(rig.pitch(), 0.0);
    assert_eq!(rig.input.take_events(), [GestureEvent::TwoFingerTap { position: p(400.0, 396.0) }]);

    // Holding two fingers past double_tap_interval without moving and lifting one
    // does not claim until the remaining finger crosses slop.
    let mut rig = Rig::new();
    let before = rig.center();
    rig.down(1, PointerKind::Touch, 300.0, 400.0);
    rig.down(2, PointerKind::Touch, 500.0, 400.0);
    rig.now += 400.0;
    rig.up(2, 500.0, 400.0);
    assert!(!rig.input.pointer_gesture_active());
    rig.now += 16.0;
    rig.to(1, 304.0, 400.0);
    assert!(!rig.input.pointer_gesture_active());
    assert_eq!(rig.center(), before);
    rig.now += 16.0;
    rig.to(1, 320.0, 400.0);
    assert!(rig.input.pointer_gesture_active());
    assert_ne!(rig.center(), before);
    rig.up(1, 320.0, 400.0);
    assert!(!rig.input.pointer_gesture_active());

    // Inward pinch scales radial travel by min(d, d0) / d0 so it stays within
    // slop at d = 102 (|d - d0| / 2 = 9 > 8, scaled = 7.65 <= 8) and zooms out past it.
    let mut rig = Rig::new();
    let initial_zoom = rig.zoom();
    rig.down(1, PointerKind::Touch, 90.0, 150.0);
    rig.down(2, PointerKind::Touch, 210.0, 150.0);
    for step in 1..=9 {
        let s = f64::from(step);
        rig.now += 16.0;
        rig.to(1, 90.0 + s, 150.0);
        rig.to(2, 210.0 - s, 150.0);
        assert!(!rig.input.pointer_gesture_active(), "inward step {step}: claimed early");
        assert_eq!(rig.zoom(), initial_zoom, "inward step {step}: zoomed early");
    }
    for step in 10..=25 {
        let s = f64::from(step);
        rig.now += 16.0;
        rig.to(1, 90.0 + s, 150.0);
        rig.to(2, 210.0 - s, 150.0);
    }
    assert!(rig.input.pointer_gesture_active());
    assert!(rig.zoom() < initial_zoom);
    rig.send(Input::PointerCancel { id: 1 });
    rig.send(Input::PointerCancel { id: 2 });

    // After one finger of a two-finger tap lifts, exceeding double_tap_slop
    // while still within a larger touch_slop cancels the two-finger tap.
    let mut narrow_tap = GestureOptions::default();
    narrow_tap.metrics.touch_slop = 18.0;
    narrow_tap.metrics.double_tap_slop = 5.0;
    let mut rig = Rig::with(&narrow_tap);
    let initial_zoom = rig.zoom();
    rig.down(1, PointerKind::Touch, 300.0, 300.0);
    rig.down(2, PointerKind::Touch, 400.0, 300.0);
    rig.now += 20.0;
    rig.up(2, 400.0, 300.0);
    rig.now += 16.0;
    rig.to(1, 310.0, 300.0);
    assert!(!rig.input.pointer_gesture_active());
    rig.now += 16.0;
    rig.up(1, 310.0, 300.0);
    assert_eq!(rig.input.take_events(), []);
    assert_eq!(rig.zoom(), initial_zoom);

    // Pen uses touch_slop while Mouse uses pointer_slop.
    let mut slop_opts = GestureOptions::default();
    slop_opts.metrics.touch_slop = 18.0;
    slop_opts.metrics.pointer_slop = 2.0;
    let mut rig = Rig::with(&slop_opts);
    rig.down(1, PointerKind::Pen, 200.0, 200.0);
    rig.now += 16.0;
    rig.to(1, 210.0, 200.0);
    assert!(!rig.input.pointer_gesture_active());
    rig.now += 16.0;
    rig.to(1, 225.0, 200.0);
    assert!(rig.input.pointer_gesture_active());
    rig.up(1, 225.0, 200.0);
    rig.down(2, PointerKind::Mouse, 200.0, 200.0);
    rig.now += 16.0;
    rig.to(2, 205.0, 200.0);
    assert!(rig.input.pointer_gesture_active());
    rig.up(2, 205.0, 200.0);
}

#[test]
fn pointer_gesture_active_tracks_claimed_gestures_and_ignores_disabled_moves() {
    // Single-finger pan, rotate, box zoom: false until slop, true while active, false on up.
    for action in [DragAction::Pan, DragAction::Rotate, DragAction::BoxZoom] {
        let mut rig = Rig::new();
        assert!(!rig.input.pointer_gesture_active());
        rig.down_action(1, PointerKind::Touch, 200.0, 200.0, action, PointerFlags::for_kind(PointerKind::Touch));
        assert!(!rig.input.pointer_gesture_active(), "{action:?}: active on down");
        rig.now += 16.0;
        rig.to(1, 204.0, 200.0);
        assert!(!rig.input.pointer_gesture_active(), "{action:?}: active below slop");
        rig.now += 16.0;
        rig.to(1, 220.0, 200.0);
        assert!(rig.input.pointer_gesture_active(), "{action:?}: inactive past slop");
        rig.now += 16.0;
        rig.up(1, 220.0, 200.0);
        assert!(!rig.input.pointer_gesture_active(), "{action:?}: active after up");
    }

    // TapDrag: false on second press and below slop, true once dragging.
    let mut rig = Rig::new();
    rig.down(1, PointerKind::Touch, 200.0, 200.0);
    rig.now += 20.0;
    rig.up(1, 200.0, 200.0);
    rig.now += 80.0;
    rig.down(2, PointerKind::Touch, 200.0, 200.0);
    assert!(!rig.input.pointer_gesture_active());
    rig.now += 16.0;
    rig.to(2, 200.0, 204.0);
    assert!(!rig.input.pointer_gesture_active());
    rig.now += 16.0;
    rig.to(2, 200.0, 220.0);
    assert!(rig.input.pointer_gesture_active());
    rig.up(2, 200.0, 220.0);
    assert!(!rig.input.pointer_gesture_active());

    // Defer: false while pending, true after resolving to Pan, false after resolving to None.
    let mut rig = Rig::new();
    rig.down_action(1, PointerKind::Touch, 200.0, 200.0, DragAction::Defer, PointerFlags::for_kind(PointerKind::Touch));
    rig.now += 16.0;
    rig.to(1, 220.0, 200.0);
    assert!(!rig.input.pointer_gesture_active());
    assert!(rig.input.handle(Input::DragDecision { id: 1, drag_action: DragAction::Pan }, rig.now));
    assert!(rig.input.pointer_gesture_active());
    // Adding a second touch pointer during an already-claimed Pan keeps it active
    // and pans immediately on the next move without waiting for pitch disambiguation.
    let before_join = rig.center();
    rig.down(2, PointerKind::Touch, 400.0, 200.0);
    assert!(rig.input.pointer_gesture_active());
    rig.now += 16.0;
    rig.to(1, 240.0, 200.0);
    assert_ne!(rig.center(), before_join);
    rig.send(Input::PointerCancel { id: 1 });
    rig.send(Input::PointerCancel { id: 2 });
    assert!(!rig.input.pointer_gesture_active());

    // Lifting the second finger from an unclaimed pinch does not reopen a canceled deferred drag.
    let mut rig = Rig::new();
    let flags = PointerFlags::for_kind(PointerKind::Touch);
    rig.down_action(1, PointerKind::Touch, 200.0, 200.0, DragAction::Defer, flags);
    rig.now += 16.0;
    rig.to(1, 220.0, 200.0);
    rig.down_action(2, PointerKind::Touch, 400.0, 200.0, DragAction::Defer, flags);
    rig.now += 400.0;
    rig.up(2, 400.0, 200.0);
    assert!(!rig.input.pointer_gesture_active());
    assert!(!rig.input.handle(Input::DragDecision { id: 1, drag_action: DragAction::Pan }, rig.now));
    rig.up(1, 220.0, 200.0);

    // Disabled pinch transforms report handled=false on moves and do not inherit an active pan claim.
    let mut no_pinch = GestureOptions::default();
    no_pinch.gestures.pinch.pan = false;
    no_pinch.gestures.pinch.zoom = false;
    no_pinch.gestures.pinch.rotate = false;
    no_pinch.gestures.pinch.pitch = false;
    let mut rig = Rig::with(&no_pinch);
    rig.down(1, PointerKind::Touch, 200.0, 200.0);
    rig.now += 16.0;
    rig.to(1, 230.0, 200.0);
    assert!(rig.input.pointer_gesture_active());
    rig.down(2, PointerKind::Touch, 400.0, 200.0);
    assert!(!rig.input.pointer_gesture_active());
    rig.now += 16.0;
    assert!(!rig.input.handle(Input::PointerMove { id: 1, position: p(260.0, 200.0) }, rig.now));
    assert!(!rig.input.pointer_gesture_active());
    rig.send(Input::PointerCancel { id: 1 });
    rig.send(Input::PointerCancel { id: 2 });

    // Disabled drag (DragAction::None or pan disabled): never claims and ignores moves past slop.
    let mut no_pan = GestureOptions::default();
    no_pan.axes.pan.enabled = false;
    let mut rig = Rig::with(&no_pan);
    rig.down(1, PointerKind::Touch, 200.0, 200.0);
    rig.now += 16.0;
    assert!(!rig.input.handle(Input::PointerMove { id: 1, position: p(230.0, 200.0) }, rig.now));
    assert!(!rig.input.pointer_gesture_active());
    rig.now += 16.0;
    assert!(!rig.input.handle(Input::PointerMove { id: 1, position: p(260.0, 200.0) }, rig.now));
    assert!(!rig.input.pointer_gesture_active());
    rig.up(1, 260.0, 200.0);
}

#[test]
fn confirm_tap_emits_single_tap_early_and_prevents_double_tap_or_tap_drag() {
    let mut options = GestureOptions::default();
    options.metrics.double_tap_interval = Duration::from_millis(300);
    options.axes.bearing.notches.clear();
    let mut rig = Rig::with(&options);
    let pos = p(200.0, 200.0);

    // Confirming a pending tap emits SingleTap immediately, clears the confirmation
    // tick, and stops a quick follow-up tap from pairing as DoubleTap or zooming.
    let before_zoom = rig.zoom();
    rig.down(1, PointerKind::Touch, pos.x, pos.y);
    rig.up(1, pos.x, pos.y);
    assert_eq!(rig.input.take_events(), [GestureEvent::Tap { id: 1, position: pos }]);
    assert_eq!(rig.input.next_tick(), Some(NextTick::At(rig.now + 300.0)));

    rig.now += 10.0;
    assert!(rig.input.handle(Input::ConfirmTap { id: 1 }, rig.now));
    assert_eq!(rig.input.take_events(), [GestureEvent::SingleTap { id: 1, position: pos }]);
    assert_eq!(rig.input.next_tick(), None);

    // A duplicate ConfirmTap is ignored.
    assert!(!rig.input.handle(Input::ConfirmTap { id: 1 }, rig.now));
    assert_eq!(rig.input.take_events(), []);

    // A second tap at the same point within double_tap_interval starts a fresh tap,
    // not a DoubleTap, and does not zoom.
    rig.now += 100.0;
    rig.down(2, PointerKind::Touch, pos.x, pos.y);
    rig.up(2, pos.x, pos.y);
    assert_eq!(rig.input.take_events(), [GestureEvent::Tap { id: 2, position: pos }]);
    rig.now += 300.0;
    rig.input.tick(rig.now);
    assert_eq!(rig.input.take_events(), [GestureEvent::SingleTap { id: 2, position: pos }]);
    assert_abs_diff_eq!(rig.zoom(), before_zoom, epsilon = 1e-9);

    // Confirming also prevents a quick follow-up press-and-drag from starting TapDrag:
    // the second press pans instead of zooming.
    rig.now += 500.0;
    let before_zoom = rig.zoom();
    let before_center = rig.center();
    rig.down(3, PointerKind::Touch, pos.x, pos.y);
    rig.up(3, pos.x, pos.y);
    rig.input.take_events();
    rig.now += 10.0;
    assert!(rig.input.handle(Input::ConfirmTap { id: 3 }, rig.now));
    rig.input.take_events();
    rig.now += 80.0;
    rig.down(4, PointerKind::Touch, pos.x, pos.y);
    rig.now += 16.0;
    rig.to(4, pos.x, pos.y + 64.0);
    rig.up(4, pos.x, pos.y + 64.0);
    rig.settle();
    assert_abs_diff_eq!(rig.zoom(), before_zoom, epsilon = 1e-9);
    assert_ne!(rig.center(), before_center);
}

#[test]
fn confirm_tap_ignores_stale_paired_or_already_confirmed_taps() {
    let mut options = GestureOptions::default();
    options.metrics.double_tap_interval = Duration::from_millis(300);
    options.axes.bearing.notches.clear();
    let mut rig = Rig::with(&options);
    let pos = p(200.0, 200.0);

    // No pending tap.
    assert!(!rig.input.handle(Input::ConfirmTap { id: 1 }, rig.now));
    assert_eq!(rig.input.take_events(), []);

    // Wrong pointer id leaves the pending tap intact.
    rig.down(1, PointerKind::Touch, pos.x, pos.y);
    rig.up(1, pos.x, pos.y);
    rig.input.take_events();
    rig.now += 10.0;
    assert!(!rig.input.handle(Input::ConfirmTap { id: 99 }, rig.now));
    assert_eq!(rig.input.take_events(), []);
    assert!(rig.input.next_tick().is_some());

    // ConfirmTap arriving past confirm_at before tick(now) still confirms once, and
    // a subsequent tick emits nothing.
    rig.now += 350.0;
    assert!(rig.input.handle(Input::ConfirmTap { id: 1 }, rig.now));
    assert_eq!(rig.input.take_events(), [GestureEvent::SingleTap { id: 1, position: pos }]);
    assert_eq!(rig.input.tick(rig.now), None);
    assert_eq!(rig.input.take_events(), []);

    // Already confirmed via tick.
    rig.now += 500.0;
    rig.down(2, PointerKind::Touch, pos.x, pos.y);
    rig.up(2, pos.x, pos.y);
    rig.input.take_events();
    rig.now += 300.0;
    rig.input.tick(rig.now);
    assert_eq!(rig.input.take_events(), [GestureEvent::SingleTap { id: 2, position: pos }]);
    assert!(!rig.input.handle(Input::ConfirmTap { id: 2 }, rig.now));
    assert_eq!(rig.input.take_events(), []);

    // Already confirmed via a far-away second press.
    rig.now += 500.0;
    rig.down(3, PointerKind::Touch, pos.x, pos.y);
    rig.up(3, pos.x, pos.y);
    rig.input.take_events();
    rig.now += 50.0;
    rig.down(4, PointerKind::Touch, 500.0, 500.0);
    assert_eq!(rig.input.take_events(), [GestureEvent::SingleTap { id: 3, position: pos }]);
    assert!(!rig.input.handle(Input::ConfirmTap { id: 3 }, rig.now));
    assert_eq!(rig.input.take_events(), []);
    rig.up(4, 500.0, 500.0);
    rig.input.take_events();
    rig.now += 500.0;
    rig.input.tick(rig.now);
    rig.input.take_events();

    // Ignored once a pairing second press is already down (confirm_at is None),
    // leaving both TapDrag and DoubleTap working.
    let before_zoom = rig.zoom();
    rig.down(5, PointerKind::Touch, pos.x, pos.y);
    rig.up(5, pos.x, pos.y);
    rig.input.take_events();
    rig.now += 50.0;
    rig.down(6, PointerKind::Touch, pos.x, pos.y);
    rig.now += 10.0;
    assert!(!rig.input.handle(Input::ConfirmTap { id: 5 }, rig.now));
    assert_eq!(rig.input.take_events(), []);
    rig.up(6, pos.x, pos.y);
    assert_eq!(
        rig.input.take_events(),
        [GestureEvent::Tap { id: 6, position: pos }, GestureEvent::DoubleTap { id: 6, position: pos }]
    );
    rig.settle();
    assert!(rig.zoom() > before_zoom);

    // Same for a pairing mouse second press (Mode::Pressed with confirm_at = None).
    rig.now += 500.0;
    rig.down(7, PointerKind::Mouse, pos.x, pos.y);
    rig.up(7, pos.x, pos.y);
    rig.input.take_events();
    rig.now += 50.0;
    rig.down(8, PointerKind::Mouse, pos.x, pos.y);
    rig.now += 10.0;
    assert!(!rig.input.handle(Input::ConfirmTap { id: 7 }, rig.now));
    assert_eq!(rig.input.take_events(), []);
    rig.up(8, pos.x, pos.y);
    assert_eq!(
        rig.input.take_events(),
        [GestureEvent::Tap { id: 8, position: pos }, GestureEvent::DoubleTap { id: 8, position: pos }]
    );

    // Zero double_tap_interval confirms immediately on lift; a subsequent ConfirmTap is ignored.
    let mut zero_interval = GestureOptions::default();
    zero_interval.metrics.double_tap_interval = Duration::ZERO;
    zero_interval.axes.bearing.notches.clear();
    let mut rig = Rig::with(&zero_interval);
    rig.down(1, PointerKind::Touch, pos.x, pos.y);
    rig.up(1, pos.x, pos.y);
    assert_eq!(
        rig.input.take_events(),
        [GestureEvent::Tap { id: 1, position: pos }, GestureEvent::SingleTap { id: 1, position: pos }]
    );
    assert!(!rig.input.handle(Input::ConfirmTap { id: 1 }, rig.now));
    assert_eq!(rig.input.take_events(), []);
}
