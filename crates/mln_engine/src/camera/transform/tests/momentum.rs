//! Momentum: the glides that carry a gesture on, how they decay, settle
//! and give way, and the plans they follow.

use std::time::Duration;

use approx::assert_abs_diff_eq;
use mln_style::geo::WrapMode;

use super::*;
use crate::camera::MomentumSnap;
use crate::camera::transform::momentum::GlidePlan;

#[test]
fn momentum_slows_each_part_by_friction() {
    let mut transform = sized(1000, 1000);
    transform.jump_to(&CameraOptions {
        center: Some(ll(10.0, 20.0)),
        zoom: Some(8.0),
        pitch: Some(10.0),
        ..Default::default()
    });
    let center = transform.view().center(WrapMode::Wrapped);

    let mut momentum = CameraMomentum::default();
    momentum.zoom.glide = Some(glide(1.0, friction(Duration::from_millis(250), 0.01)));
    momentum.bearing.glide = Some(plain(-10.0));
    momentum.pitch.glide = Some(plain(5.0));
    let (animation, ended) = record_end();
    let start = start_clock(&mut transform);
    transform.start_momentum(&momentum, &animation);
    assert!(transform.in_transition());

    // A speed v that decays at rate k has moved (v / k)(1 - e^(-kt)).
    let zoom_rate = friction_rate(Duration::from_millis(250));
    transform.update_transitions(Some(start + Duration::from_millis(500)));
    assert_abs_diff_eq!(transform.view().zoom(), 8.0 + 1.0 / zoom_rate * -(-zoom_rate * 0.5).exp_m1(), epsilon = 1e-9);
    assert!(ended.get(&transform).is_none());

    // Each part stops at its stop speed, so it moves (v - stop) / k.
    let rate = friction_rate(Duration::from_millis(140));
    transform.update_transitions(Some(start + Duration::from_secs(3)));
    assert_abs_diff_eq!(transform.view().zoom(), 8.0 + (1.0 - 0.01) / zoom_rate, epsilon = 1e-9);
    assert_abs_diff_eq!(bearing_degrees(&transform), -(10.0 - 1.0) / rate, epsilon = 1e-9);
    assert_abs_diff_eq!(pitch_degrees(&transform), 10.0 + (5.0 - 1.0) / rate, epsilon = 1e-9);
    assert_abs_diff_eq!(transform.view().center(WrapMode::Wrapped).latitude(), center.latitude(), epsilon = 1e-9);
    assert_abs_diff_eq!(transform.view().center(WrapMode::Wrapped).longitude(), center.longitude(), epsilon = 1e-9);
    let ended = ended.get(&transform).expect("the momentum ended");
    assert_eq!(ended.outcome, TransitionOutcome::Completed);
    assert_eq!(ended.velocity.zoom, 0.0);
    assert!(!transform.in_transition());
}

#[test]
fn momentum_pans_its_distance_on_screen() {
    let mut transform = sized(1000, 1000);
    transform.jump_to(&CameraOptions { center: Some(ll(10.0, 20.0)), zoom: Some(8.0), ..Default::default() });
    let center = transform.view().center(WrapMode::Wrapped);
    let momentum = panning(sc(1200.0, -500.0), MomentumDecay::DEFAULT);
    let start = start_clock(&mut transform);
    transform.start_momentum(&momentum, &AnimationOptions::default());
    let rate = friction_rate(Duration::from_millis(140));

    transform.update_transitions(Some(start + Duration::from_millis(100)));
    let moved = -(-rate * 0.1).exp_m1() / rate;
    let point = transform.lat_lng_to_screen_coordinate(&center);
    assert_abs_diff_eq!(point.x, 500.0 + 1200.0 * moved, epsilon = 1e-6);
    assert_abs_diff_eq!(point.y, 500.0 - 500.0 * moved, epsilon = 1e-6);

    transform.update_transitions(Some(start + Duration::from_secs(3)));
    let distance = (1300.0 - 1.0) / rate;
    let point = transform.lat_lng_to_screen_coordinate(&center);
    assert_abs_diff_eq!(point.x, 500.0 + distance * 1200.0 / 1300.0, epsilon = 1e-6);
    assert_abs_diff_eq!(point.y, 500.0 - distance * 500.0 / 1300.0, epsilon = 1e-6);
    assert!(!transform.in_transition());
}

#[test]
fn momentum_pan_at_extreme_pitch_caps_vertical_speed() {
    let glide_world_px = |velocity: ScreenCoordinate| {
        let mut transform = sized(800, 600);
        limit(&mut transform, |limits| limits.max_pitch = 85.0_f64.to_radians()).unwrap();
        transform.jump_to(&CameraOptions {
            center: Some(ll(30.0, 20.0)),
            zoom: Some(12.0),
            pitch: Some(85.0),
            ..Default::default()
        });
        let before =
            transform.view().world().project(&transform.view().center(WrapMode::Unwrapped), transform.view().scale());
        let momentum = panning(velocity, MomentumDecay::DEFAULT);
        let start = start_clock(&mut transform);
        transform.start_momentum(&momentum, &AnimationOptions::default());
        transform.update_transitions(Some(start + Duration::from_secs(3)));
        assert!(!transform.in_transition());
        let after =
            transform.view().world().project(&transform.view().center(WrapMode::Unwrapped), transform.view().scale());
        (after.x - before.x, after.y - before.y)
    };

    let rate = friction_rate(Duration::from_millis(140));
    let screen_distance = (1000.0 - 1.0) / rate;
    let (vdx, vdy) = glide_world_px(sc(0.0, -1000.0));
    assert_abs_diff_eq!(vdx, 0.0, epsilon = 1e-6);
    assert_abs_diff_eq!(vdy, screen_distance * 3.0, epsilon = 1e-2);

    let (hdx, hdy) = glide_world_px(sc(1000.0, 0.0));
    assert_abs_diff_eq!(-hdx, screen_distance, epsilon = 1e-2);
    assert_abs_diff_eq!(hdy, 0.0, epsilon = 1e-6);
}

// Momentum pans the globe as a drag around the view center does, and its
// zoom keeps the planet's size as the latitude changes.
#[test]
fn momentum_pans_the_globe_as_a_drag_does() {
    let mut transform = square_globe(ll(10.0, 20.0), 3.0);
    let start = transform.view().center(WrapMode::Wrapped);
    let momentum = panning(sc(0.0, 800.0), MomentumDecay::DEFAULT);
    let begin = start_clock(&mut transform);
    transform.start_momentum(&momentum, &AnimationOptions::default());
    transform.update_transitions(Some(begin + Duration::from_secs(3)));
    assert!(!transform.in_transition());
    let end = transform.view().center(WrapMode::Wrapped);
    assert!(end.latitude() > start.latitude() + 1.0, "{}", end.latitude());
    assert_abs_diff_eq!(
        3.0 + VerticalPerspectiveProjection::zoom_adjustment(start.latitude(), end.latitude()),
        transform.view().zoom(),
        epsilon = 1e-9
    );
}

// Momentum zoom on the globe keeps to the latitude's minimum zoom, which is
// below the map's toward the poles, as an ease does.
#[test]
fn momentum_zoom_keeps_the_globes_minimum_at_the_latitude() {
    for zoom_velocity in [-3.0, 3.0] {
        let mut transform = square_globe(ll(80.0, 0.0), -2.0);
        let start = transform.view().zoom();
        assert!(start < 0.0, "{start}");
        let mut momentum = CameraMomentum::default();
        momentum.zoom.glide = Some(plain(zoom_velocity));
        let begin = start_clock(&mut transform);
        transform.start_momentum(&momentum, &AnimationOptions::default());
        transform.update_transitions(Some(begin + Duration::from_millis(16)));
        let zoom = transform.view().zoom();
        let min_zoom = transform.state().min_zoom_at_latitude(transform.view().center(WrapMode::Wrapped).latitude());
        assert!(zoom >= min_zoom - 1e-9, "{zoom_velocity}: {zoom} below {min_zoom}");
        assert!((zoom - start).abs() < 0.5, "{zoom_velocity}: jumped from {start} to {zoom}");
        assert_eq!(zoom > start, zoom_velocity > 0.0, "{zoom_velocity}: {start} -> {zoom}");
    }
}

// An eased glide follows its curve, and its speed is the curve's slope. A
// straight curve moves at an even speed.
#[test]
fn momentum_follows_an_eased_glide() {
    let mut transform = sized(1000, 1000);
    transform.jump_to(&CameraOptions { zoom: Some(8.0), ..Default::default() });
    let mut momentum = CameraMomentum::default();
    momentum.zoom.glide = Some(glide(-2.0, even(2.0, Duration::from_secs(1))));
    let (animation, ended) = record_end();
    let start = start_clock(&mut transform);
    transform.start_momentum(&momentum, &animation);
    transform.update_transitions(Some(start + Duration::from_millis(250)));
    assert_abs_diff_eq!(transform.view().zoom(), 8.0 - 0.5, epsilon = 1e-6);
    transform.cancel_transitions();
    assert_abs_diff_eq!(ended.get(&transform).expect("the momentum ended").velocity.zoom, -2.0, epsilon = 1e-6);

    let start = start_clock(&mut transform);
    transform.start_momentum(&momentum, &AnimationOptions::default());
    transform.update_transitions(Some(start + Duration::from_secs(1)));
    assert_abs_diff_eq!(transform.view().zoom(), 8.0 - 0.5 - 2.0, epsilon = 1e-9);
    assert!(!transform.in_transition());
}

#[test]
fn momentum_keeps_its_anchor_in_place() {
    let mut transform = sized(1000, 1000);
    transform.jump_to(&CameraOptions {
        center: Some(ll(10.0, 20.0)),
        zoom: Some(8.0),
        pitch: Some(20.0),
        center_altitude: Some(120.0),
        ..Default::default()
    });
    let anchor = sc(800.0, 300.0);
    let ground = transform.screen_coordinate_to_lat_lng(&anchor, WrapMode::Wrapped).unwrap();
    let mut momentum = CameraMomentum::default();
    momentum.pitch.glide = Some(plain(20.0));
    momentum.pitch.anchor = Some(anchor);
    let start = start_clock(&mut transform);
    transform.start_momentum(&momentum, &AnimationOptions::default());
    transform.update_transitions(Some(start + Duration::from_secs(3)));
    assert!(pitch_degrees(&transform) > 20.0);
    let point = transform.lat_lng_to_screen_coordinate(&ground);
    // Restoring the altitude after the correction moves the view by far
    // less than a pixel.
    assert_abs_diff_eq!(point.x, anchor.x, epsilon = 1e-4);
    assert_abs_diff_eq!(point.y, anchor.y, epsilon = 1e-4);
    assert_abs_diff_eq!(transform.state().view().center_altitude(), 120.0, epsilon = 1e-6);
}

#[test]
fn momentum_caps_its_distance() {
    let mut transform = sized(1000, 1000);
    transform.jump_to(&CameraOptions { zoom: Some(8.0), ..Default::default() });
    let mut momentum = CameraMomentum::default();
    momentum.zoom.glide = Some(glide(50.0, MomentumDecay { max_distance: 2.5, ..MomentumDecay::DEFAULT }));
    let start = start_clock(&mut transform);
    transform.start_momentum(&momentum, &AnimationOptions::default());
    transform.update_transitions(Some(start + Duration::from_secs(3)));
    assert_abs_diff_eq!(transform.view().zoom(), 10.5, epsilon = 1e-9);
    assert!(!transform.in_transition());
}

#[test]
fn momentum_reports_its_speed_when_cancelled() {
    let mut transform = sized(1000, 1000);
    let mut momentum = panning(sc(1000.0, 0.0), friction(Duration::from_secs(1), 1.0));
    momentum.zoom.glide = Some(glide(1.0, friction(Duration::from_secs(1), 0.01)));
    let (animation, ended) = record_end();
    let start = start_clock(&mut transform);
    transform.start_momentum(&momentum, &animation);
    transform.update_transitions(Some(start + Duration::from_secs(1)));
    transform.cancel_transitions();
    let ended = ended.get(&transform).expect("the momentum ended");
    assert_eq!(ended.outcome, TransitionOutcome::Cancelled);
    // After one half-life, each part moves at half its release speed.
    assert_abs_diff_eq!(ended.velocity.pan.x, 500.0, epsilon = 1e-9);
    assert_eq!(ended.velocity.pan.y, 0.0);
    assert_abs_diff_eq!(ended.velocity.zoom, 0.5, epsilon = 1e-9);
    assert!(!transform.in_transition());
}

#[test]
fn momentum_parts_give_way_to_commands() {
    let mut transform = sized(1000, 1000);
    transform.jump_to(&CameraOptions { zoom: Some(8.0), ..Default::default() });
    let mut momentum = panning(sc(1000.0, 0.0), friction(Duration::from_secs(1), 1.0));
    momentum.zoom.glide = Some(glide(1.0, friction(Duration::from_secs(1), 0.01)));
    let (animation, ended) = record_end();
    let start = start_clock(&mut transform);
    transform.start_momentum(&momentum, &animation);
    assert!(transform.is_panning());
    assert!(transform.is_scaling());

    transform.jump_to(&CameraOptions { zoom: Some(3.0), ..Default::default() });
    assert!(ended.get(&transform).is_none());
    assert!(transform.is_panning());
    assert!(!transform.is_scaling());
    let before = transform.view().center(WrapMode::Wrapped);
    transform.update_transitions(Some(start + Duration::from_millis(500)));
    assert_abs_diff_eq!(transform.view().zoom(), 3.0, epsilon = 1e-9);
    assert_ne!(transform.view().center(WrapMode::Wrapped).longitude(), before.longitude());

    transform.jump_to(&CameraOptions { center: Some(ll(10.0, 20.0)), ..Default::default() });
    assert_eq!(ended.get(&transform).expect("the momentum ended").outcome, TransitionOutcome::Replaced);
    assert!(!transform.in_transition());
}

#[test]
fn momentum_settles_on_targets() {
    let mut transform = sized(1000, 1000);
    transform.jump_to(&CameraOptions { bearing: Some(84.0), ..Default::default() });
    let rate = friction_rate(Duration::from_millis(140));
    // Moves (v - 1) / k = 4 degrees, then settles on the nearest of every 90.
    let mut momentum = CameraMomentum::default();
    momentum.bearing.glide = Some(plain(1.0 + 4.0 * rate));
    momentum.bearing.snap =
        Some(MomentumSnap { spacing: 90.0, tolerance: 7.0, duration: Duration::from_millis(200), offset: 0.0 });
    let mut animation = AnimationOptions::default();
    let finished = EndLog::install(&mut animation);
    let start = start_clock(&mut transform);
    transform.start_momentum(&momentum, &animation);
    transform.update_transitions(Some(start + Duration::from_secs(1)));
    assert_abs_diff_eq!(bearing_degrees(&transform), 88.0, epsilon = 1e-9);
    assert_eq!(finished.count(&transform), 0);
    assert!(transform.is_rotating());
    transform.update_transitions(Some(start + Duration::from_millis(1200)));
    assert_abs_diff_eq!(bearing_degrees(&transform), 90.0, epsilon = 1e-9);
    assert_eq!(finished.count(&transform), 1);

    // Without motion, instant snaps settle at once: the bearing around the
    // circle, and the zoom on the nearest whole level. A value outside the
    // tolerance stays.
    let instant =
        |spacing: f64, tolerance: f64| Some(MomentumSnap { spacing, offset: 0.0, tolerance, duration: Duration::ZERO });
    let mut snap_only = CameraMomentum::default();
    snap_only.bearing.snap = instant(360.0, 7.0);
    snap_only.zoom.snap = instant(1.0, 0.5);
    snap_only.pitch.snap = instant(90.0, 7.0);
    transform.jump_to(&CameraOptions {
        bearing: Some(355.0),
        zoom: Some(7.3),
        pitch: Some(30.0),
        ..Default::default()
    });
    transform.start_momentum(&snap_only, &animation);
    assert_eq!(finished.count(&transform), 2);
    assert_abs_diff_eq!(bearing_degrees(&transform), 0.0, epsilon = 1e-9);
    assert_abs_diff_eq!(transform.view().zoom(), 7.0, epsilon = 1e-9);
    assert_abs_diff_eq!(pitch_degrees(&transform), 30.0, epsilon = 1e-9);
    assert!(!transform.in_transition());

    // A spacing that doesn't divide the circle still finds the nearest
    // target around it: 270 is 1 degree from -89.
    let mut uneven = CameraMomentum::default();
    uneven.bearing.snap = instant(270.0, 7.0);
    transform.jump_to(&CameraOptions { bearing: Some(-89.0), ..Default::default() });
    transform.start_momentum(&uneven, &animation);
    assert_abs_diff_eq!(bearing_degrees(&transform), -90.0, epsilon = 1e-9);
}

#[test]
fn momentum_stops_a_part_that_limits_hold() {
    let mut transform = sized(1000, 1000);
    limit(&mut transform, |limits| limits.max_zoom = 10.0).unwrap();
    transform.jump_to(&CameraOptions { zoom: Some(10.0), pitch: Some(0.0), ..Default::default() });
    let mut momentum = CameraMomentum::default();
    momentum.zoom.glide = Some(glide(1.0, friction(Duration::from_millis(140), 0.01)));
    momentum.pitch.glide = Some(plain(-20.0));
    let (animation, ended) = record_end();
    let start = start_clock(&mut transform);
    transform.start_momentum(&momentum, &animation);
    transform.update_transitions(Some(start + Duration::from_millis(20)));
    assert!(!transform.in_transition());
    assert_eq!(ended.get(&transform).expect("the momentum ended").velocity.zoom, 0.0);
    assert_abs_diff_eq!(transform.view().zoom(), 10.0, epsilon = 1e-9);
}

/// Momentum pitches a padded map up to the pitch limit, as a command can:
/// padding that moves the center down the view doesn't lower the limit.
#[test]
fn momentum_pitches_a_padded_map_to_the_limit() {
    let mut transform = sized(1000, 1000);
    transform.jump_to(&CameraOptions {
        zoom: Some(8.0),
        pitch: Some(40.0),
        padding: Some(insets(400.0, 0.0, 0.0, 0.0)),
        ..Default::default()
    });
    let mut momentum = CameraMomentum::default();
    momentum.pitch.glide = Some(plain(200.0));
    let start = start_clock(&mut transform);
    transform.start_momentum(&momentum, &AnimationOptions::default());
    transform.update_transitions(Some(start + Duration::from_secs(3)));
    assert!(!transform.in_transition());
    assert_abs_diff_eq!(transform.view().pitch(), transform.state().limits().max_pitch, epsilon = 1e-12);
}

// A release too slow to glide, or a decay that can't, plans no glide; one
// past the speed cap glides as the cap does.
#[test]
fn momentum_ignores_slow_releases_and_bad_decays() {
    let pan = MomentumDecay::PAN;
    assert!(GlidePlan::plan(150.0, &pan).is_none());
    assert!(GlidePlan::plan(f64::NAN, &pan).is_none());
    assert!(GlidePlan::plan(f64::INFINITY, &MomentumDecay::DEFAULT).is_none());
    assert!(GlidePlan::plan(100.0, &friction(Duration::ZERO, 1.0)).is_none());
    assert!(GlidePlan::plan(100.0, &friction(Duration::from_millis(100), 0.0)).is_none());
    // A release faster than the cap glides as the cap does.
    let capped = GlidePlan::plan(50_000.0, &pan).unwrap();
    let max = GlidePlan::plan(10_000.0, &pan).unwrap();
    assert_eq!(capped.distance, max.distance);
    assert_eq!(capped.duration, max.duration);
    assert_abs_diff_eq!(max.distance, 9990.0 / friction_rate(Duration::from_millis(140)), epsilon = 1e-9);
    // A curve that starts flat would start the glide at rest.
    let flat = MomentumEasing { x1: 0.0, y1: 0.0, x2: 0.25, y2: 1.0 };
    let model = MomentumDecayModel::Curve {
        reference_speed: 1.0,
        duration: Duration::from_secs(1),
        exponent: 0.0,
        easing: flat,
    };
    assert!(GlidePlan::plan(100.0, &MomentumDecay { model, ..MomentumDecay::DEFAULT }).is_none());
    // A curve whose glide would shrink as the release speeds up is out of
    // range.
    let MomentumDecayModel::Curve { reference_speed, duration, easing, .. } = MomentumDecay::ANDROID_FLING.model else {
        unreachable!()
    };
    for exponent in [-1.0, -2.0] {
        let model = MomentumDecayModel::Curve { reference_speed, duration, exponent, easing };
        let decay = MomentumDecay { model, ..MomentumDecay::ANDROID_FLING };
        assert!(decay.validate().is_err(), "{exponent}");
        assert!(GlidePlan::plan(1000.0, &decay).is_none(), "{exponent}");
    }
}

// Android's fling, as its `OverScroller` plans it: the curve model with the
// preset's numbers gives the same distance and duration.
#[test]
fn the_android_fling_preset_follows_androids_spline() {
    let fling = MomentumDecay::ANDROID_FLING;
    // A 1000 dp/s fling travels 194.3 dp over 555.2 ms, a 300 dp/s one
    // 24.0 dp over 228.8 ms, and a 4000 dp/s one 2157 dp over 1541 ms.
    for (speed, distance, ms) in [(1000.0, 194.314, 555.182), (300.0, 24.024, 228.800), (4000.0, 2156.95, 1540.68)] {
        let glide = GlidePlan::plan(speed, &fling).unwrap();
        assert_abs_diff_eq!(glide.distance, distance, epsilon = distance * 1e-4);
        assert_abs_diff_eq!(glide.duration.as_secs_f64() * 1000.0, ms, epsilon = ms * 1e-4);
        assert_eq!(glide.easing, Some(MomentumEasing::ANDROID_FLING));
        // It starts at the release speed.
        assert_abs_diff_eq!(glide.distance * glide.speed(Duration::ZERO), speed, epsilon = speed * 1e-3);
    }
    assert!(GlidePlan::plan(40.0, &fling).is_none());
    // A release that would glide past the maximum distance glides it, at
    // the speed that does.
    let short = GlidePlan::plan(1000.0, &MomentumDecay { max_distance: 24.024, ..fling }).unwrap();
    assert_abs_diff_eq!(short.distance, 24.024, epsilon = 1e-9);
    assert_abs_diff_eq!(short.duration.as_secs_f64() * 1000.0, 228.800, epsilon = 0.01);
}

#[test]
fn the_pans_default_friction_limits_its_release() {
    let mut transform = sized(1000, 1000);
    transform.jump_to(&CameraOptions { center: Some(ll(0.0, 0.0)), zoom: Some(8.0), ..Default::default() });

    // Slower than the pan's 200 px/s minimum: no glide.
    transform.start_momentum(&panning(sc(150.0, 0.0), MomentumDecay::PAN), &AnimationOptions::default());
    assert!(!transform.in_transition());

    // Faster than its 10 000 px/s cap glides as the cap does.
    let glide = |speed: f64| {
        let mut transform = sized(1000, 1000);
        transform.jump_to(&CameraOptions { center: Some(ll(0.0, 0.0)), zoom: Some(8.0), ..Default::default() });
        let start = transform.view().center(WrapMode::Unwrapped);
        transform.start_momentum(&panning(sc(speed, 0.0), MomentumDecay::PAN), &AnimationOptions::default());
        transform.update_transitions(None);
        transform.view().center(WrapMode::Unwrapped).longitude() - start.longitude()
    };
    assert_abs_diff_eq!(glide(20_000.0), glide(10_000.0), epsilon = 1e-9);
    assert!(glide(10_000.0).abs() > glide(5_000.0).abs());
}

// A curve pans along the release, its distance on screen.
#[test]
fn a_curve_pans_along_the_release() {
    let mut transform = sized(1000, 1000);
    transform.jump_to(&CameraOptions { center: Some(ll(10.0, 20.0)), zoom: Some(8.0), ..Default::default() });
    let center = transform.view().center(WrapMode::Wrapped);
    let momentum = panning(sc(300.0, -400.0), even(500.0, Duration::from_secs(1)));
    let start = start_clock(&mut transform);
    transform.start_momentum(&momentum, &AnimationOptions::default());
    transform.update_transitions(Some(start + Duration::from_millis(500)));
    let point = transform.lat_lng_to_screen_coordinate(&center);
    assert_abs_diff_eq!(point.x, 500.0 + 150.0, epsilon = 1e-6);
    assert_abs_diff_eq!(point.y, 500.0 - 200.0, epsilon = 1e-6);
    transform.update_transitions(Some(start + Duration::from_secs(1)));
    let point = transform.lat_lng_to_screen_coordinate(&center);
    assert_abs_diff_eq!(point.x, 500.0 + 300.0, epsilon = 1e-6);
    assert_abs_diff_eq!(point.y, 500.0 - 400.0, epsilon = 1e-6);
    assert!(!transform.in_transition());
}
