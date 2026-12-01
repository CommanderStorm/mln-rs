//! Commands: eases and flights, how they share the camera's properties,
//! how they end, the changes they report, and the time they start at.

use std::time::Duration;

use approx::{assert_abs_diff_eq, assert_ulps_eq};
use mln_style::geo::WrapMode;
use mln_style::math::deg2rad;
use mln_style::time::Instant;
use mln_style::unitbezier::UnitBezier;

use super::*;
use crate::camera::{CameraUpdate, CameraUpdateMode, CameraVelocity, GesturePhase};
use crate::map::events::{CameraChangeMode, CameraChangeSource, CameraParts};

const LINEAR: UnitBezier = UnitBezier::new(1.0 / 3.0, 1.0 / 3.0, 2.0 / 3.0, 2.0 / 3.0);

/// An ease and a flight move toward their target at every frame and end on
/// it, completed, at rest; a center beside an anchor wins over it.
#[test]
fn eases_and_flights_end_on_their_target() {
    let mut transform = sized(1000, 1000);
    transform.jump_to(&CameraOptions { center: Some(ll(-45.0, -135.0)), zoom: Some(10.0), ..Default::default() });
    for (fly, target, zoom) in [(false, ll(45.0, 135.0), 20.0), (true, ll(-45.0, -135.0), 10.0)] {
        let mut animation = AnimationOptions::new(Duration::from_secs(1));
        let ended = EndLog::install(&mut animation);
        let camera = CameraOptions { center: Some(target), zoom: Some(zoom), ..Default::default() };
        let from = center(&transform).latitude();
        let start = start_clock(&mut transform);
        if fly {
            transform.fly_to(&camera, &animation, false);
        } else {
            transform.ease_to(&camera, &animation);
        }
        for quarter in 1..=3 {
            run_to(&mut transform, start, f64::from(quarter) / 4.0);
            assert!(transform.in_transition());
            let latitude = center(&transform).latitude();
            assert!(latitude >= from.min(target.latitude()) && latitude <= from.max(target.latitude()), "{latitude}");
            assert!(!ended.take_finish(&transform));
        }
        run_to(&mut transform, start, 1.0);
        assert!(!transform.in_transition());
        assert!(ended.take_finish(&transform));
        let end = ended.get(&transform).unwrap();
        assert_eq!(TransitionOutcome::Completed, end.outcome);
        assert_eq!(CameraVelocity::default(), end.velocity);
        assert_ulps_eq!(target.latitude(), center(&transform).latitude());
        assert_ulps_eq!(target.longitude(), center(&transform).longitude());
        assert_abs_diff_eq!(zoom, transform.view().zoom(), epsilon = 1e-5);
    }

    let start = start_clock(&mut transform);
    transform.ease_to(
        &CameraOptions {
            center: Some(ll(0.0, 0.0)),
            anchor: Some(sc(0.0, 0.0)),
            zoom: Some(20.0),
            ..Default::default()
        },
        &AnimationOptions::new(Duration::from_secs(1)),
    );
    run_to(&mut transform, start, 1.0);
    assert_ulps_eq!(0.0, center(&transform).latitude());
    assert_ulps_eq!(0.0, center(&transform).longitude());
}

#[test]
fn commands_on_different_properties_run_independently() {
    let mut transform = sized(1000, 1000);
    transform.jump_to(&CameraOptions { zoom: Some(8.0), center_altitude: Some(120.0), ..Default::default() });
    let mut zoom = AnimationOptions { easing: Some(LINEAR), ..AnimationOptions::new(Duration::from_secs(2)) };
    let zoom_finished = EndLog::install(&mut zoom);
    let zoom_start = start_clock(&mut transform);
    transform.ease_to(&CameraOptions { zoom: Some(12.0), ..Default::default() }, &zoom);
    transform.update_transitions(Some(zoom_start + Duration::from_millis(500)));
    assert_abs_diff_eq!(transform.view().zoom(), 9.0, epsilon = 1e-5);

    let mut center = AnimationOptions { easing: Some(LINEAR), ..AnimationOptions::new(Duration::from_secs(8)) };
    let center_finished = EndLog::install(&mut center);
    let center_start = start_clock(&mut transform);
    transform.ease_to(&CameraOptions { center: Some(ll(20.0, 30.0)), ..Default::default() }, &center);
    assert_eq!(zoom_finished.count(&transform), 0);
    transform.update_transitions(Some(zoom_start + Duration::from_secs(2)));
    assert_abs_diff_eq!(transform.view().zoom(), 12.0, epsilon = 1e-5);
    assert!(transform.view().center(WrapMode::Wrapped).longitude() > 0.0);
    assert!(transform.view().center(WrapMode::Wrapped).longitude() < 30.0);
    assert_abs_diff_eq!(transform.state().view().center_altitude(), 120.0, epsilon = 1e-5);
    assert_eq!(zoom_finished.count(&transform), 1);
    assert_eq!(center_finished.count(&transform), 0);
    assert!(transform.is_panning());
    assert!(!transform.is_scaling());
    assert!(transform.in_transition());
    transform.update_transitions(Some(center_start + Duration::from_secs(8)));
    assert_abs_diff_eq!(transform.view().center(WrapMode::Wrapped).latitude(), 20.0, epsilon = 1e-5);
    assert_abs_diff_eq!(transform.view().center(WrapMode::Wrapped).longitude(), 30.0, epsilon = 1e-5);
    assert_abs_diff_eq!(transform.view().zoom(), 12.0, epsilon = 1e-5);
    assert_eq!(center_finished.count(&transform), 1);
    assert!(!transform.in_transition());
}

/// A timed ease with an easing moves the center along the straight line at
/// the easing's pace, rather than at the pace of a flight, which is slow,
/// then fast, then slow even at a constant zoom.
#[test]
fn ease_with_an_easing_follows_it() {
    let ease_out = UnitBezier::new(0.0, 0.0, 0.58, 1.0);
    for easing in [LINEAR, ease_out] {
        let mut transform = sized(1000, 1000);
        let from = ll(48.0, 11.0);
        let to = ll(48.002, 11.003);
        transform.jump_to(&CameraOptions { center: Some(from), zoom: Some(15.5), ..Default::default() });
        let scale = transform.state().view().scale();
        let (start_point, end_point) = (Projection::project(&from, scale), Projection::project(&to, scale));
        let animation = AnimationOptions { easing: Some(easing), ..AnimationOptions::new(Duration::from_secs(4)) };
        let start = start_clock(&mut transform);
        transform.ease_to(&CameraOptions { center: Some(to), ..Default::default() }, &animation);
        for quarter in 1..4_u32 {
            let t = f64::from(quarter) / 4.0;
            transform.update_transitions(Some(start + Duration::from_millis(u64::from(quarter) * 1000)));
            let point = Projection::project(&transform.view().center(WrapMode::Unwrapped), scale);
            let expected = easing.solve(t, 0.001);
            assert_abs_diff_eq!((point.x - start_point.x) / (end_point.x - start_point.x), expected, epsilon = 1e-5);
            assert_abs_diff_eq!((point.y - start_point.y) / (end_point.y - start_point.y), expected, epsilon = 1e-5);
            assert_abs_diff_eq!(transform.view().zoom(), 15.5, epsilon = 1e-9);
        }
        transform.update_transitions(Some(start + Duration::from_secs(4)));
        assert!(!transform.in_transition());
        assert_abs_diff_eq!(transform.view().center(WrapMode::Wrapped).latitude(), to.latitude(), epsilon = 1e-9);
        assert_abs_diff_eq!(transform.view().center(WrapMode::Wrapped).longitude(), to.longitude(), epsilon = 1e-9);
    }
}

#[test]
fn a_command_that_loses_a_property_keeps_the_others_and_their_timing() {
    let mut transform = sized(1000, 1000);
    transform.jump_to(&CameraOptions { zoom: Some(8.0), ..Default::default() });
    let mut animation = AnimationOptions { easing: Some(LINEAR), ..AnimationOptions::new(Duration::from_secs(4)) };
    let finished = EndLog::install(&mut animation);
    let start = start_clock(&mut transform);
    transform.ease_to(&CameraOptions { zoom: Some(12.0), bearing: Some(80.0), ..Default::default() }, &animation);
    transform.update_transitions(Some(start + Duration::from_secs(1)));
    assert_abs_diff_eq!(transform.view().zoom(), 9.0, epsilon = 1e-5);
    assert_abs_diff_eq!(bearing_degrees(&transform), 20.0, epsilon = 1e-5);
    transform.jump_to(&CameraOptions { zoom: Some(10.0), ..Default::default() });
    assert_eq!(finished.count(&transform), 0);
    assert!(transform.is_rotating());
    assert!(!transform.is_scaling());
    transform.update_transitions(Some(start + Duration::from_secs(2)));
    assert_abs_diff_eq!(transform.view().zoom(), 10.0, epsilon = 1e-5);
    assert_abs_diff_eq!(bearing_degrees(&transform), 40.0, epsilon = 1e-5);
    transform.update_transitions(Some(start + Duration::from_secs(4)));
    assert_eq!(finished.count(&transform), 1);
    assert_abs_diff_eq!(bearing_degrees(&transform), 80.0, epsilon = 1e-5);
    transform.cancel_transitions();
    assert_eq!(finished.count(&transform), 1);
}

#[test]
fn a_flight_and_an_anchor_tie_the_center_to_their_other_properties() {
    let mut transform = sized(1000, 1000);
    transform.jump_to(&CameraOptions { zoom: Some(8.0), ..Default::default() });
    let mut flight = AnimationOptions { easing: Some(LINEAR), ..AnimationOptions::new(Duration::from_secs(4)) };
    let flight_finished = EndLog::install(&mut flight);
    let start = start_clock(&mut transform);
    transform.fly_to(
        &CameraOptions { center: Some(ll(20.0, 30.0)), zoom: Some(12.0), roll: Some(20.0), ..Default::default() },
        &flight,
        false,
    );
    transform.update_transitions(Some(start + Duration::from_secs(1)));
    assert_abs_diff_eq!(mln_style::math::rad2deg(transform.view().roll()), 5.0, epsilon = 1e-5);
    let center = transform.view().center(WrapMode::Wrapped);
    transform.jump_to(&CameraOptions { zoom: Some(10.0), ..Default::default() });
    assert_eq!(flight_finished.count(&transform), 0); // Roll remains after the coupled flight ends.
    transform.update_transitions(Some(start + Duration::from_secs(4)));
    assert_abs_diff_eq!(transform.view().center(WrapMode::Wrapped).latitude(), center.latitude(), epsilon = 1e-5);
    assert_abs_diff_eq!(transform.view().center(WrapMode::Wrapped).longitude(), center.longitude(), epsilon = 1e-5);
    assert_abs_diff_eq!(transform.view().zoom(), 10.0, epsilon = 1e-5);
    assert_abs_diff_eq!(mln_style::math::rad2deg(transform.view().roll()), 20.0, epsilon = 1e-5);
    assert_eq!(flight_finished.count(&transform), 1);

    let mut anchor_animation = AnimationOptions::new(Duration::from_secs(4));
    let anchor_finished = EndLog::install(&mut anchor_animation);
    let anchor = sc(200.0, 300.0);
    let fixed = transform.screen_coordinate_to_lat_lng(&anchor, WrapMode::Wrapped).unwrap();
    let start = start_clock(&mut transform);
    transform
        .ease_to(&CameraOptions { zoom: Some(12.0), anchor: Some(anchor), ..Default::default() }, &anchor_animation);
    transform.update_transitions(Some(start + Duration::from_secs(1)));
    let pixel = transform.lat_lng_to_screen_coordinate(&fixed);
    assert_abs_diff_eq!(pixel.x, anchor.x, epsilon = 1e-5);
    assert_abs_diff_eq!(pixel.y, anchor.y, epsilon = 1e-5);
    transform.jump_to(&CameraOptions { bearing: Some(70.0), ..Default::default() });
    let rotated_pixel = transform.lat_lng_to_screen_coordinate(&fixed);
    assert_abs_diff_eq!(rotated_pixel.x, anchor.x, epsilon = 1e-5);
    assert_abs_diff_eq!(rotated_pixel.y, anchor.y, epsilon = 1e-5);
    assert_eq!(anchor_finished.count(&transform), 0);
    transform.jump_to(&CameraOptions { center: Some(ll(10.0, 15.0)), ..Default::default() });
    assert_eq!(anchor_finished.count(&transform), 1);
    assert!(!transform.in_transition());
    assert_abs_diff_eq!(transform.view().center(WrapMode::Wrapped).latitude(), 10.0, epsilon = 1e-5);

    transform.ease_to(
        &CameraOptions { center: Some(ll(20.0, 30.0)), anchor: Some(anchor), ..Default::default() },
        &anchor_animation,
    );
    transform.ease_to(
        &CameraOptions { zoom: Some(14.0), ..Default::default() },
        &AnimationOptions::new(Duration::from_secs(2)),
    );
    assert_eq!(anchor_finished.count(&transform), 1); // Explicit center ignores the anchor.
    transform.cancel_transitions();
    assert_eq!(anchor_finished.count(&transform), 2);
}

#[test]
fn commands_on_padding_pitch_and_field_of_view_compose() {
    let mut transform = sized(1000, 1000);
    transform.jump_to(&CameraOptions { zoom: Some(8.0), ..Default::default() });
    let animation = AnimationOptions { easing: Some(LINEAR), ..AnimationOptions::new(Duration::from_secs(4)) };
    let start = start_clock(&mut transform);
    transform
        .ease_to(&CameraOptions { padding: Some(insets(300.0, 20.0, 0.0, 0.0)), ..Default::default() }, &animation);
    transform.ease_to(&CameraOptions { pitch: Some(60.0), fov: Some(45.0), ..Default::default() }, &animation);
    let end = start + Duration::from_secs(4);
    transform.update_transitions(Some(end));
    assert_eq!(transform.state().view().padding(), insets(300.0, 20.0, 0.0, 0.0));
    assert_abs_diff_eq!(mln_style::math::rad2deg(transform.view().fov()), 45.0, epsilon = 1e-5);
    assert_abs_diff_eq!(transform.view().pitch(), deg2rad(60.0), epsilon = 1e-5);
    assert!(!transform.in_transition());
}

/// Takes what the transform reported: 0 for each did-change, and the tag of
/// each command's end that `tags` names by transition id.
fn take_tagged(transform: &mut Transform, tags: &[(&EndLog, i32)]) -> Vec<i32> {
    transform
        .drain_events()
        .filter_map(|event| match event {
            TransformEvent::CameraDidChange(_) => Some(0),
            TransformEvent::CommandEnded(end) => {
                tags.iter().find(|(log, _)| end.transition_id == Some(log.transition_id)).map(|(_, tag)| *tag)
            }
            _ => None,
        })
        .collect()
}

#[test]
fn a_still_image_finishes_each_command_before_its_change() {
    let mut transform = sized(512, 512);
    let mut position = AnimationOptions::new(Duration::from_secs(5));
    let position_log = EndLog::install(&mut position);
    let mut bearing = AnimationOptions::new(Duration::from_secs(10));
    let bearing_log = EndLog::install(&mut bearing);
    let tags = [(&position_log, 1), (&bearing_log, 2)];
    transform
        .ease_to(&CameraOptions { center: Some(ll(20.0, 30.0)), zoom: Some(12.0), ..Default::default() }, &position);
    transform.ease_to(&CameraOptions { bearing: Some(60.0), ..Default::default() }, &bearing);
    transform.drain_events().for_each(drop);
    transform.jump_to(&CameraOptions { zoom: Some(10.0), ..Default::default() });
    assert_eq!(take_tagged(&mut transform, &tags), [0]);

    // Static maps advance to the maximum time point for a still image. Each
    // command finishes before its own did-change notification, even when
    // another command has replaced one of its properties.
    transform.update_transitions(None);
    assert_eq!(take_tagged(&mut transform, &tags), [1, 0, 2, 0]);
    assert_abs_diff_eq!(transform.view().center(WrapMode::Wrapped).latitude(), 20.0, epsilon = 1e-5);
    assert_abs_diff_eq!(transform.view().center(WrapMode::Wrapped).longitude(), 30.0, epsilon = 1e-5);
    assert_abs_diff_eq!(transform.view().zoom(), 10.0, epsilon = 1e-5);
    assert_abs_diff_eq!(bearing_degrees(&transform), 60.0, epsilon = 1e-5);
    assert!(!transform.in_transition());
    transform.cancel_transitions();
    let after_cancel = take_tagged(&mut transform, &tags);
    assert!(after_cancel.is_empty(), "{after_cancel:?}");
}

#[test]
fn cancel_transitions_by_id_leaves_others_running() {
    let mut transform = sized(1000, 1000);
    transform.jump_to(&CameraOptions { zoom: Some(8.0), ..Default::default() });
    let mut zoom = AnimationOptions { transition_id: Some(1), ..AnimationOptions::new(Duration::from_secs(4)) };
    let zoom_finished = EndLog::install(&mut zoom);
    let mut bearing = AnimationOptions { transition_id: Some(2), ..AnimationOptions::new(Duration::from_secs(4)) };
    let bearing_finished = EndLog::install(&mut bearing);
    let start = start_clock(&mut transform);
    transform.ease_to(&CameraOptions { zoom: Some(12.0), ..Default::default() }, &zoom);
    transform.ease_to(&CameraOptions { bearing: Some(80.0), ..Default::default() }, &bearing);
    transform.update_transitions(Some(start + Duration::from_secs(1)));
    let zoom_at_cancel = transform.view().zoom();
    let did_changes =
        |transform: &mut Transform| take_changes(transform).into_iter().filter(|(kind, _)| *kind == 'd').count();
    did_changes(&mut transform);

    // Only the command with the identity finishes, once, cancelled, and the
    // other keeps animating.
    assert!(transform.cancel_transitions_with_id(1));
    assert_eq!(outcome(&transform, &zoom_finished), Some(TransitionOutcome::Cancelled));
    assert_eq!(bearing_finished.count(&transform), 0);
    assert_eq!(did_changes(&mut transform), 1);
    assert!(transform.in_transition());
    assert!(!transform.is_scaling());
    assert!(transform.is_rotating());

    // An identity that no running command carries finishes nothing and
    // reports no change.
    assert!(!transform.cancel_transitions_with_id(1));
    assert!(!transform.cancel_transitions_with_id(3));
    assert_eq!(zoom_finished.count(&transform), 1);
    assert_eq!(did_changes(&mut transform), 0);
    assert!(transform.in_transition());

    transform.update_transitions(Some(start + Duration::from_secs(4)));
    assert_abs_diff_eq!(transform.view().zoom(), zoom_at_cancel, epsilon = 1e-5);
    assert_abs_diff_eq!(bearing_degrees(&transform), 80.0, epsilon = 1e-5);
    assert_eq!(zoom_finished.count(&transform), 1);
    assert_eq!(bearing_finished.count(&transform), 1);
    assert!(!transform.in_transition());
}

/// A flight whose derived duration is too long for a `Duration` jumps, as a
/// flight past `max_duration` does; one merely long flies.
#[test]
fn a_flight_too_long_to_time_jumps() {
    let mut transform = sized(512, 512);
    let camera = CameraOptions { zoom: Some(1.0), ..Default::default() };
    for velocity in [f64::from_bits(1), 1e-12] {
        transform.jump_to(&CameraOptions { zoom: Some(0.0), ..Default::default() });
        let (animation, ended) = record_end();
        let animation = AnimationOptions { velocity: Some(velocity), ..animation };
        transform.fly_to(&camera, &animation, false);
        assert_eq!(outcome(&transform, &ended), Some(TransitionOutcome::Completed));
        assert_ulps_eq!(transform.view().zoom(), 1.0);
        assert!(!transform.in_transition());
    }

    transform.jump_to(&CameraOptions { zoom: Some(0.0), ..Default::default() });
    let animation = AnimationOptions { velocity: Some(1e-9), ..AnimationOptions::default() };
    transform.fly_to(&camera, &animation, false);
    assert!(transform.in_transition());
    transform.cancel_transitions();

    transform.jump_to(&CameraOptions { zoom: Some(0.0), ..Default::default() });
    let animation = AnimationOptions {
        velocity: Some(f64::from_bits(1)),
        duration: Some(Duration::ZERO),
        ..AnimationOptions::default()
    };
    transform.fly_to(&camera, &animation, false);
    assert_ulps_eq!(transform.view().zoom(), 1.0);
    assert!(!transform.in_transition());
}

/// A flight longer than `max_duration`, by a set or a derived duration,
/// jumps; a shorter one flies as without it; an ease ignores it.
#[test]
fn fly_past_max_duration_jumps() {
    let mut transform = sized(512, 512);
    let target = CameraOptions { center: Some(ll(40.0, -74.0)), zoom: Some(10.0), ..Default::default() };
    let flight = |animation: AnimationOptions| {
        duration_of(move |transform| {
            transform.resize(Size::new(512, 512)).unwrap();
            transform.fly_to(&target, &animation, false);
        })
    };
    let natural = flight(AnimationOptions::default());
    assert!(natural > Duration::from_secs(1));

    // Under the cap: the same flight.
    let capped =
        AnimationOptions { max_duration: Some(natural + Duration::from_millis(1)), ..AnimationOptions::default() };
    assert_eq!(flight(capped), natural);
    let (animation, ended) = record_end();
    transform.fly_to(&target, &AnimationOptions { transition_id: animation.transition_id, ..capped }, false);
    assert!(transform.in_transition());
    transform.cancel_transitions();
    assert_eq!(outcome(&transform, &ended), Some(TransitionOutcome::Cancelled));

    // Over it, derived or set: a jump.
    for animation in [
        AnimationOptions { max_duration: natural.checked_sub(Duration::from_millis(1)), ..AnimationOptions::default() },
        AnimationOptions {
            max_duration: Some(Duration::from_secs(1)),
            ..AnimationOptions::new(Duration::from_secs(2))
        },
    ] {
        transform.jump_to(&CameraOptions { center: Some(ll(0.0, 0.0)), zoom: Some(0.0), ..Default::default() });
        let (end, ended) = record_end();
        transform.fly_to(&target, &AnimationOptions { transition_id: end.transition_id, ..animation }, false);
        assert!(!transform.in_transition());
        assert_eq!(outcome(&transform, &ended), Some(TransitionOutcome::Completed));
        assert_abs_diff_eq!(transform.view().zoom(), 10.0, epsilon = 1e-9);
        assert_abs_diff_eq!(transform.view().center(WrapMode::Wrapped).latitude(), 40.0, epsilon = 1e-9);
        assert_abs_diff_eq!(transform.view().center(WrapMode::Wrapped).longitude(), -74.0, epsilon = 1e-9);
    }

    // An ease that reuses the flight keeps its duration.
    let ease = duration_of(|transform| {
        transform.resize(Size::new(512, 512)).unwrap();
        transform.jump_to(&CameraOptions { center: Some(ll(0.0, 0.0)), zoom: Some(0.0), ..Default::default() });
        transform.ease_to(
            &target,
            &AnimationOptions {
                max_duration: Some(Duration::from_millis(1)),
                ..AnimationOptions::new(Duration::from_secs(2))
            },
        );
    });
    assert_eq!(ease, Duration::from_secs(2));
}

/// How long the command that `command` starts on a new transform runs: the
/// least time after its start at which it has ended.
fn duration_of(command: impl Fn(&mut Transform)) -> Duration {
    let runs_at = |elapsed: Duration| {
        let mut transform = new_transform();
        let start = start_clock(&mut transform);
        command(&mut transform);
        transform.update_transitions(Some(start + elapsed));
        transform.in_transition()
    };
    let (mut low, mut high) = (Duration::ZERO, Duration::from_secs(1));
    if !runs_at(low) {
        return low;
    }
    while runs_at(high) {
        low = high;
        high = high + high;
    }
    while high.saturating_sub(low).as_nanos() > 1 {
        let middle = low + high.saturating_sub(low) / 2;
        if runs_at(middle) {
            low = middle;
        } else {
            high = middle;
        }
    }
    high
}

#[test]
fn a_command_whose_fields_a_later_one_takes_is_replaced() {
    let mut transform = zoom_8();
    let (first, first_ended) = record_end();
    transform.ease_to(
        &CameraOptions { zoom: Some(10.0), ..Default::default() },
        &AnimationOptions { duration: Some(Duration::from_secs(1)), ..first },
    );
    transform.ease_to(
        &CameraOptions { zoom: Some(6.0), ..Default::default() },
        &AnimationOptions::new(Duration::from_secs(1)),
    );
    assert_eq!(outcome(&transform, &first_ended), Some(TransitionOutcome::Replaced));
}

#[test]
fn a_command_that_keeps_some_fields_completes_or_is_cancelled() {
    // Losing the zoom leaves the bearing animating to its end: completed.
    let mut transform = zoom_8();
    let (both, ended) = record_end();
    let start = start_clock(&mut transform);
    transform.ease_to(
        &CameraOptions { zoom: Some(10.0), bearing: Some(90.0), ..Default::default() },
        &AnimationOptions { duration: Some(Duration::from_secs(1)), ..both },
    );
    transform.jump_to(&CameraOptions { zoom: Some(6.0), ..Default::default() });
    assert_eq!(outcome(&transform, &ended), None);
    transform.update_transitions(Some(start + Duration::from_secs(1)));
    assert_eq!(outcome(&transform, &ended), Some(TransitionOutcome::Completed));

    // Losing the zoom, then a cancellation of the bearing: cancelled.
    let mut transform = zoom_8();
    let (both, ended) = record_end();
    transform.ease_to(
        &CameraOptions { zoom: Some(10.0), bearing: Some(90.0), ..Default::default() },
        &AnimationOptions { duration: Some(Duration::from_secs(1)), ..both },
    );
    transform.jump_to(&CameraOptions { zoom: Some(6.0), ..Default::default() });
    transform.cancel_transitions();
    assert_eq!(outcome(&transform, &ended), Some(TransitionOutcome::Cancelled));
}

#[test]
fn a_command_that_fails_before_it_moves_is_cancelled() {
    let mut transform = zoom_8();
    let (animation, ended) = record_end();
    transform.ease_to(&CameraOptions { zoom: Some(f64::NAN), ..Default::default() }, &animation);
    assert_eq!(outcome(&transform, &ended), Some(TransitionOutcome::Cancelled));
    assert_abs_diff_eq!(transform.view().zoom(), 8.0, epsilon = 1e-9);
}

#[test]
fn closing_the_transform_closes_its_commands() {
    let mut transform = zoom_8();
    let (animation, ended) = record_end();
    transform.ease_to(
        &CameraOptions { zoom: Some(10.0), ..Default::default() },
        &AnimationOptions { duration: Some(Duration::from_secs(1)), ..animation },
    );
    transform.close();
    assert_eq!(outcome(&transform, &ended), Some(TransitionOutcome::Closed));
    assert!(!transform.in_transition());
}

#[test]
fn camera_changes_report_whether_a_command_or_a_momentum_made_them() {
    use CameraChangeMode::{Animated, Immediate};
    use CameraChangeSource::{Command, Momentum};
    let mut transform = sized(1000, 1000);
    transform.jump_to(&CameraOptions { center: Some(ll(0.0, 0.0)), zoom: Some(8.0), ..Default::default() });
    take_changes(&mut transform);

    // A jump starts and ends at once.
    transform.jump_to(&CameraOptions { zoom: Some(9.0), ..Default::default() });
    assert_eq!(take_changes(&mut transform), [('w', change(Immediate, Command)), ('d', change(Immediate, Command))]);

    // An ease and a momentum run together; each change that ends one
    // reports that one's source.
    let ease_start = start_clock(&mut transform);
    transform.ease_to(
        &CameraOptions { zoom: Some(10.0), ..Default::default() },
        &AnimationOptions::new(Duration::from_secs(1)),
    );
    transform.start_momentum(
        // A 1.4 s glide, which outlasts the ease.
        &panning(sc(10_000.0, 0.0), MomentumDecay::PAN),
        &AnimationOptions::default(),
    );
    assert_eq!(
        take_changes(&mut transform),
        [('w', change(Animated, Command)), ('w', moving(Animated, Momentum, PAN))]
    );
    transform.update_transitions(Some(ease_start + Duration::from_secs(1)));
    assert_eq!(take_changes(&mut transform), [('d', change(Animated, Command))]);
    transform.update_transitions(None);
    assert_eq!(take_changes(&mut transform), [('d', moving(Animated, Momentum, PAN))]);
}

#[test]
fn an_update_with_a_phase_reports_a_gesture_and_begin_cancels_animations() {
    use CameraChangeSource::Gesture;
    let mut transform = sized(1000, 1000);
    let (animation, ended) = record_end();
    transform.ease_to(
        &CameraOptions { zoom: Some(6.0), ..Default::default() },
        &AnimationOptions { duration: Some(Duration::from_secs(1)), ..animation },
    );

    // Update keeps the running animation.
    transform.update_camera(&CameraUpdate {
        mode: CameraUpdateMode::Ease,
        camera: CameraOptions { bearing: Some(30.0), ..Default::default() },
        animation: AnimationOptions::new(Duration::from_millis(300)),
        phase: GesturePhase::End,
    });
    assert_eq!(outcome(&transform, &ended), None);
    assert!(!transform.is_gesture_in_progress());
    let bearing = CameraParts { bearing: true, ..CameraParts::default() };
    assert_eq!(take_changes(&mut transform).last().map(|(_, c)| (c.source, c.parts)), Some((Gesture, bearing)));

    // Begin cancels it.
    transform.update_camera(&CameraUpdate {
        camera: CameraOptions { pitch: Some(10.0), ..Default::default() },
        phase: GesturePhase::Begin,
        ..CameraUpdate::default()
    });
    assert_eq!(outcome(&transform, &ended), Some(TransitionOutcome::Cancelled));
    assert!(transform.is_gesture_in_progress());
    assert_abs_diff_eq!(pitch_degrees(&transform), 10.0, epsilon = 1e-9);
}

// The tests of the host's frame times compare them with the system's clock,
// which the transform reads while its clock isn't held. Their frame times
// lie ahead of it or well behind, so that how long the test takes can't
// make one fresh or stale.

#[test]
fn with_a_frame_time_commands_start_at_the_latest_frame() {
    let mut transform = zoom_8();
    let frame = Instant::now() + Duration::from_secs(3600);
    transform.set_frame_time(Some(frame));
    // Made between frames, the ease starts at the latest frame's time, so
    // the next frame shows it one frame in.
    let linear = UnitBezier::new(0.0, 0.0, 1.0, 1.0);
    transform.ease_to(
        &CameraOptions { zoom: Some(9.0), ..Default::default() },
        &AnimationOptions {
            duration: Some(Duration::from_millis(160)),
            easing: Some(linear),
            ..AnimationOptions::default()
        },
    );
    transform.update_transitions(Some(frame + Duration::from_millis(16)));
    assert_abs_diff_eq!(transform.view().zoom(), 8.1, epsilon = 1e-4);

    // A momentum starts there too: it still glides one frame after the
    // latest frame.
    let frame = frame + Duration::from_secs(1);
    transform.set_frame_time(Some(frame));
    transform.start_momentum(&panning(sc(1000.0, 0.0), MomentumDecay::PAN), &AnimationOptions::default());
    transform.update_transitions(Some(frame + Duration::from_millis(16)));
    assert!(transform.in_transition());
    transform.cancel_transitions();

    // Without one, commands start at Instant::now(): neither earlier nor at the
    // last frame's time, an hour ahead.
    transform.set_frame_time(None);
    let before = Instant::now();
    transform.ease_to(
        &CameraOptions { bearing: Some(10.0), ..Default::default() },
        &AnimationOptions::new(Duration::from_secs(1)),
    );
    transform.update_transitions(Some(before));
    assert_abs_diff_eq!(bearing_degrees(&transform), 0.0, epsilon = 1e-12);
    transform.update_transitions(Some(Instant::now() + Duration::from_secs(1)));
    assert_abs_diff_eq!(bearing_degrees(&transform), 10.0, epsilon = 1e-9);
}

/// A held clock is the transform's time however far behind the system's
/// clock it is, and frame times leave it as it is.
#[test]
fn a_held_clock_never_goes_stale() {
    let mut transform = zoom_8();
    let held = Instant::now().checked_sub(Duration::from_secs(3600)).unwrap();
    transform.frame_clock().hold(Some(held));
    transform.set_frame_time(Some(held + Duration::from_secs(3600)));
    assert_eq!(transform.frame_time(), Some(held));
    assert_eq!(transform.clock_now(), held);
    transform.ease_to(
        &CameraOptions { zoom: Some(9.0), ..Default::default() },
        &AnimationOptions::new(Duration::from_millis(300)),
    );
    transform.update_transitions(Some(held + Duration::from_millis(300)));
    assert!(!transform.in_transition(), "the ease started at the held time");
    assert_abs_diff_eq!(transform.view().zoom(), 9.0, epsilon = 1e-9);

    transform.frame_clock().hold(None);
    assert_eq!(transform.frame_time(), None);
    assert!(transform.clock_now() > held);
}

#[test]
fn a_stale_frame_time_doesnt_start_commands_in_the_past() {
    let mut transform = zoom_8();
    // The host set a frame time a second ago and has drawn no frame since.
    transform.set_frame_time(Instant::now().checked_sub(Duration::from_secs(1)));
    assert_eq!(transform.frame_time(), None);
    let before = Instant::now();
    transform.ease_to(
        &CameraOptions { zoom: Some(9.0), ..Default::default() },
        &AnimationOptions::new(Duration::from_millis(300)),
    );
    // It starts no earlier than now, so it hasn't run its course by the next
    // frame.
    transform.update_transitions(Some(before + Duration::from_millis(16)));
    assert!(transform.in_transition());
    assert!(transform.view().zoom() < 9.0);

    // A fresh one is used, from a future frame too.
    let fresh = Instant::now() + Duration::from_secs(3600);
    transform.set_frame_time(Some(fresh));
    assert_eq!(transform.frame_time(), Some(fresh));
}

#[test]
fn overshooting_mercator_ease_interpolates_center_and_zoom_past_target() {
    let mut transform = sized(1000, 1000);
    transform.jump_to(&CameraOptions { center: Some(ll(0.0, 0.0)), zoom: Some(4.0), ..Default::default() });

    let start = start_clock(&mut transform);
    let destination = ll(0.0, 10.0);
    let target_zoom = 6.0;
    let duration = Duration::from_secs(1);
    transform.ease_to(
        &CameraOptions { center: Some(destination), zoom: Some(target_zoom), ..Default::default() },
        &AnimationOptions {
            duration: Some(duration),
            easing: Some(UnitBezier::new(1.0 / 3.0, 0.0, 2.0 / 3.0, 2.0)),
            ..AnimationOptions::default()
        },
    );

    // At 75% elapsed time this curve evaluates above 1.0 (~1.266), so both
    // center and zoom must overshoot past their destinations.
    transform.update_transitions(Some(start + Duration::from_millis(750)));
    assert!(transform.in_transition());
    assert!(transform.view().center(WrapMode::Unwrapped).longitude() > destination.longitude() + 1.0);
    assert!(transform.view().zoom() > target_zoom + 0.2);

    // At completion (t == 1.0) the animation lands on the exact destination.
    transform.update_transitions(Some(start + duration));
    assert!(!transform.in_transition());
    assert_ulps_eq!(destination.latitude(), transform.view().center(WrapMode::Wrapped).latitude());
    assert_ulps_eq!(destination.longitude(), transform.view().center(WrapMode::Wrapped).longitude());
    assert_ulps_eq!(target_zoom, transform.view().zoom());
}
