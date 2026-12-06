//! The camera's limits: the values it ignores or clamps, its bounds, its
//! constrain modes and its size.

use approx::{assert_abs_diff_eq, assert_ulps_eq};
use mln_style::constants::{LATITUDE_MAX, LONGITUDE_MAX};
use mln_style::geo::LatLngBounds;
use mln_style::math::deg2rad;

use super::*;
use crate::camera::constants::MAX_ZOOM;

#[test]
fn nan_camera_values_change_nothing() {
    let mut transform = sized(1, 1);
    transform.jump_to(&CameraOptions { zoom: Some(1.0), bearing: Some(2.0), pitch: Some(45.0), ..Default::default() });
    for camera in [
        CameraOptions { zoom: Some(f64::NAN), ..Default::default() },
        CameraOptions { center: Some(LatLng::default()), zoom: Some(f64::NAN), ..Default::default() },
        CameraOptions { bearing: Some(f64::NAN), ..Default::default() },
        CameraOptions { pitch: Some(f64::NAN), ..Default::default() },
    ] {
        transform.jump_to(&camera);
        assert_eq!(LatLng::default(), center(&transform), "{camera:?}");
        assert_ulps_eq!(1.0, transform.view().zoom());
        assert_ulps_eq!(deg2rad(-2.0), transform.view().angle());
        assert_ulps_eq!(deg2rad(45.0), transform.view().pitch());
    }
}

/// A jump or a flight past the maximum zoom lands on it, on a map a pixel
/// wide too, where a flight's frames have no zoom of their own.
#[test]
fn zoom_past_the_maximum_lands_on_it() {
    let mut transform = sized(1, 1);
    let max_zoom = transform.state().limits().max_zoom;
    transform.jump_to(&CameraOptions { zoom: Some(max_zoom + 0.1), ..Default::default() });
    assert_ulps_eq!(max_zoom, transform.view().zoom());

    for size in [Size::new(1, 1), Size::new(100, 100)] {
        transform.resize(size).unwrap();
        let start = start_clock(&mut transform);
        transform.fly_to(
            &CameraOptions {
                center: Some(ll(LATITUDE_MAX, LONGITUDE_MAX)),
                zoom: Some(max_zoom),
                ..Default::default()
            },
            &AnimationOptions::default(),
            false,
        );
        run_to_end(&mut transform, start);
        assert!(!transform.in_transition());
        assert!(transform.state().is_valid());
        assert_ulps_eq!(max_zoom, transform.view().zoom());
    }
}

/// A requested pitch lands within the pitch limits; limits below the range
/// any map allows are clamped to it, and limits that cross are refused.
#[test]
fn pitch_lands_within_its_limits() {
    for (min, max, requested, expected) in [
        (0.0, 60.0, 70.0, 60.0),
        (0.0, 70.0, 70.0, 70.0),
        (0.0, 45.0, 60.0, 45.0),
        (0.0, 45.0, 0.0, 0.0),
        (-10.0, 45.0, -10.0, 0.0),
        (15.0, 45.0, 0.0, 15.0),
        (45.0, 45.0, 0.0, 45.0),
    ] {
        let mut transform = sized(1, 1);
        limit(&mut transform, |limits| {
            limits.min_pitch = deg2rad(min);
            limits.max_pitch = deg2rad(max);
        })
        .unwrap();
        transform.jump_to(&CameraOptions { pitch: Some(requested), ..Default::default() });
        assert_ulps_eq!(deg2rad(expected), transform.view().pitch());
    }

    let mut transform = sized(1, 1);
    limit(&mut transform, |limits| limits.min_pitch = deg2rad(45.0)).unwrap();
    assert!(limit(&mut transform, |limits| limits.max_pitch = deg2rad(10.0)).is_err());
    limit(&mut transform, |limits| limits.max_pitch = deg2rad(45.0)).unwrap();
    assert!(limit(&mut transform, |limits| limits.min_pitch = deg2rad(60.0)).is_err());
    assert_ulps_eq!(deg2rad(45.0), transform.state().limits().min_pitch);
    assert_ulps_eq!(deg2rad(45.0), transform.state().limits().max_pitch);
}

/// Padding and a resize leave the pitch at its minimum: padding that moves
/// the center down the view doesn't raise it.
#[test]
fn padding_keeps_the_minimum_pitch() {
    for (size, min_pitch) in [(1, 0.0), (64, 0.0), (64, 15.0)] {
        let mut transform = sized(size, size);
        limit(&mut transform, |limits| limits.min_pitch = deg2rad(min_pitch)).unwrap();
        transform.jump_to(&CameraOptions {
            center: Some(ll(40.7128, -74.006)),
            zoom: Some(9.5),
            pitch: Some(min_pitch),
            ..Default::default()
        });
        for top in [28.0, 24.0] {
            let padding = insets(f64::from(size) * top, 392.0, 0.0, 0.0);
            transform.jump_to(&CameraOptions { padding: Some(padding), ..Default::default() });
            assert_ulps_eq!(deg2rad(min_pitch), transform.view().pitch());
            assert_eq!(padding, transform.state().view().padding());
        }
        transform.resize(Size::new(800, 600)).unwrap();
        assert_ulps_eq!(deg2rad(min_pitch), transform.view().pitch());
    }
}

/// Both constrain modes stop the center at the world's top and bottom edges;
/// a longitude past the antimeridian wraps.
#[test]
fn the_center_stops_at_the_worlds_edges() {
    for mode in [ConstrainMode::HeightOnly, ConstrainMode::WidthAndHeight] {
        let mut transform = Transform::new(mode);
        transform.resize(Size::new(2, 2)).unwrap();
        for (requested, latitude) in
            [(LatLngBounds::world().southwest(), -LATITUDE_MAX), (LatLngBounds::world().northeast(), LATITUDE_MAX)]
        {
            transform.jump_to(&CameraOptions { center: Some(requested), zoom: Some(MAX_ZOOM), ..Default::default() });
            assert_abs_diff_eq!(latitude, center(&transform).latitude(), epsilon = 1e-7);
            assert_abs_diff_eq!(-LONGITUDE_MAX, center(&transform).longitude(), epsilon = 1e-6);
        }
    }
}

/// A jump below a fractional minimum zoom lands on it, and the free camera
/// stands over the center it asked for.
#[test]
fn a_jump_below_a_fractional_minimum_zoom_keeps_its_center() {
    let mercator_y =
        0.5 - (std::f64::consts::FRAC_PI_4 + deg2rad(10.0) / 2.0).tan().ln() / (2.0 * std::f64::consts::PI);
    for min_zoom in [1.525_373_023_184_723, 1.55, 3.1, 6.2] {
        let mut transform = sized(512, 512);
        limit(&mut transform, |limits| limits.min_zoom = min_zoom).unwrap();
        transform.jump_to(&CameraOptions {
            center: Some(ll(0.0, 0.0)),
            zoom: Some(min_zoom + 2.0),
            ..Default::default()
        });
        transform.jump_to(&CameraOptions { center: Some(ll(10.0, 20.0)), zoom: Some(0.0), ..Default::default() });
        assert!(transform.state().is_valid());
        assert_ulps_eq!(min_zoom, transform.view().zoom());
        let position = transform.view().free_camera_options().position.unwrap();
        assert_abs_diff_eq!(200.0 / 360.0, position[0], epsilon = 1e-12);
        assert_abs_diff_eq!(mercator_y, position[1], epsilon = 1e-12);
    }
}

#[test]
fn bounds_are_refused_when_empty_and_hold_a_single_location() {
    let san_francisco = ll(37.7749, -122.4194);
    let mut transform = sized(1000, 1000);
    transform.jump_to(&CameraOptions { center: Some(san_francisco), zoom: Some(MAX_ZOOM), ..Default::default() });
    assert_eq!(LatLngBounds::default(), transform.state().limits().bounds);
    assert!(limit(&mut transform, |limits| limits.bounds = LatLngBounds::empty()).is_err());
    assert_eq!(LatLngBounds::default(), transform.state().limits().bounds);

    limit(&mut transform, |limits| limits.bounds = LatLngBounds::singleton(san_francisco)).unwrap();
    transform.jump_to(&CameraOptions { center: Some(ll(0.0, 0.0)), ..Default::default() });
    assert_ulps_eq!(san_francisco.latitude(), center(&transform).latitude());
    assert_ulps_eq!(san_francisco.longitude(), center(&transform).longitude());
}

/// Bounds keep the center inside them, from wherever a jump asks for it, on
/// either side of the antimeridian and across it: each case jumps to the
/// first location of its bounds, then to the requested one. Bounds narrower
/// than a full turn take a longitude in whichever copy, a whole turn east or
/// west, is nearest them, so one inside them stays and one outside goes to
/// the nearer edge; bounds a full turn wide keep the center in one world
/// copy.
#[test]
fn bounds_keep_the_center_inside() {
    let san_francisco = ll(37.7749, -122.4194);
    let cases = [
        // The southern half of the world.
        ((ll(-90.0, -180.0), ll(0.0, 180.0)), ll(-45.0, 0.0), san_francisco, (0.0, -122.4194)),
        ((ll(-90.0, -180.0), ll(0.0, 180.0)), ll(-45.0, 0.0), ll(0.0, -200.0), (0.0, -180.0)),
        ((ll(-90.0, -180.0), ll(0.0, 180.0)), ll(-45.0, 0.0), ll(0.0, 200.0), (0.0, -180.0)),
        // The eastern half.
        ((ll(-90.0, 0.0), ll(90.0, 180.0)), ll(0.0, 90.0), san_francisco, (37.7749, -180.0)),
        // The south-eastern quarter.
        ((ll(-90.0, 0.0), ll(0.0, 180.0)), ll(-45.0, 90.0), san_francisco, (0.0, -180.0)),
        // North, across the antimeridian from 120 E to 120 W.
        ((ll(0.0, 120.0), ll(90.0, 240.0)), ll(45.0, 150.0), ll(45.0, 150.0), (45.0, 150.0)),
        ((ll(0.0, 120.0), ll(90.0, 240.0)), ll(45.0, 150.0), ll(0.0, 140.0), (0.0, 140.0)),
        ((ll(0.0, 120.0), ll(90.0, 240.0)), ll(45.0, 150.0), ll(-45.0, 150.0), (0.0, 150.0)),
        ((ll(0.0, 120.0), ll(90.0, 240.0)), ll(45.0, 150.0), ll(45.0, 181.0), (45.0, -179.0)),
        ((ll(0.0, 120.0), ll(90.0, 240.0)), ll(45.0, 150.0), ll(45.0, 250.0), (45.0, -120.0)),
        ((ll(0.0, 120.0), ll(90.0, 240.0)), ll(45.0, 150.0), ll(45.0, 119.0), (45.0, 120.0)),
        ((ll(0.0, 120.0), ll(90.0, 240.0)), ll(45.0, 150.0), ll(45.0, 241.0), (45.0, -120.0)),
        ((ll(0.0, 120.0), ll(90.0, 240.0)), ll(45.0, 150.0), ll(45.0, -150.0), (45.0, -150.0)),
        ((ll(0.0, 120.0), ll(90.0, 240.0)), ll(45.0, 150.0), ll(45.0, -10.0), (45.0, -120.0)),
        // South, across the antimeridian from 120 E to 120 W, west of it.
        ((ll(-90.0, -240.0), ll(0.0, -120.0)), ll(-45.0, -150.0), ll(-45.0, -150.0), (-45.0, -150.0)),
        ((ll(-90.0, -240.0), ll(0.0, -120.0)), ll(-45.0, -150.0), ll(0.0, -160.0), (0.0, -160.0)),
        ((ll(-90.0, -240.0), ll(0.0, -120.0)), ll(-45.0, -150.0), ll(45.0, -150.0), (0.0, -150.0)),
        ((ll(-90.0, -240.0), ll(0.0, -120.0)), ll(-45.0, -150.0), ll(-45.0, -181.0), (-45.0, 179.0)),
        ((ll(-90.0, -240.0), ll(0.0, -120.0)), ll(-45.0, -150.0), ll(-45.0, -250.0), (-45.0, 120.0)),
        ((ll(-90.0, -240.0), ll(0.0, -120.0)), ll(-45.0, -150.0), ll(-45.0, -119.0), (-45.0, -120.0)),
        ((ll(-90.0, -240.0), ll(0.0, -120.0)), ll(-45.0, -150.0), ll(-45.0, -241.0), (-45.0, 120.0)),
        ((ll(-90.0, -240.0), ll(0.0, -120.0)), ll(-45.0, -150.0), ll(-45.0, 150.0), (-45.0, 150.0)),
        ((ll(-90.0, -240.0), ll(0.0, -120.0)), ll(-45.0, -150.0), ll(-45.0, 10.0), (-45.0, 120.0)),
    ];
    for ((southwest, northeast), start, requested, (latitude, longitude)) in cases {
        let mut transform = sized(1000, 1000);
        transform.jump_to(&CameraOptions { zoom: Some(MAX_ZOOM), ..Default::default() });
        limit(&mut transform, |limits| limits.bounds = LatLngBounds::hull(southwest, northeast)).unwrap();
        transform.jump_to(&CameraOptions { center: Some(start), ..Default::default() });
        transform.jump_to(&CameraOptions { center: Some(requested), ..Default::default() });
        let case = format!("{requested:?} in {southwest:?} to {northeast:?}");
        assert_abs_diff_eq!(latitude, center(&transform).latitude(), epsilon = 1e-8);
        assert!((longitude - center(&transform).longitude()).abs() < 1e-8, "{case}: {:?}", center(&transform));
    }
}

/// A wrapped center, as the map reports it, inside bounds across the
/// antimeridian stays where it was asked for, whether the bounds hold the
/// center or the whole screen: a jump lands on it, an ease heads straight
/// for it, and a flight stays inside the bounds on its way there.
#[test]
fn a_wrapped_center_inside_bounds_across_the_antimeridian_stays() {
    let bounds = LatLngBounds::hull(ll(-40.0, 170.0), ll(40.0, 210.0));
    let target = CameraOptions { center: Some(ll(0.0, -165.0)), zoom: Some(4.0), ..Default::default() };
    for mode in [ConstrainMode::HeightOnly, ConstrainMode::Screen] {
        let start = || {
            let mut transform = sized(512, 512);
            transform.set_constrain_mode(mode);
            limit(&mut transform, |limits| limits.bounds = bounds).unwrap();
            transform.jump_to(&CameraOptions { center: Some(ll(0.0, 185.0)), zoom: Some(4.0), ..Default::default() });
            transform
        };

        let mut jumped = start();
        jumped.jump_to(&target);
        assert_abs_diff_eq!(195.0, unwrapped_center(&jumped).longitude(), epsilon = 1e-9);

        let mut eased = start();
        let clock = start_clock(&mut eased);
        eased.ease_to(&target, &linear_second());
        for eighth in 0..=8 {
            let k = f64::from(eighth) / 8.0;
            run_to(&mut eased, clock, k);
            let longitude = unwrapped_center(&eased).longitude();
            assert_abs_diff_eq!(185.0 + 10.0 * k, longitude, epsilon = 1e-3);
        }

        let mut flown = start();
        let clock = start_clock(&mut flown);
        flown.fly_to(&target, &AnimationOptions::new(Duration::from_secs(1)), false);
        for eighth in 0..=8 {
            run_to(&mut flown, clock, f64::from(eighth) / 8.0);
            let longitude = unwrapped_center(&flown).longitude();
            assert!((170.0..=210.0).contains(&longitude), "{mode:?} flight at {eighth}/8: {longitude}");
        }
        assert_abs_diff_eq!(195.0, unwrapped_center(&flown).longitude(), epsilon = 1e-9);
    }
}

/// A pan, immediate or animated, can't take the center past the edge of the
/// bounds it stands on.
#[test]
fn a_pan_at_the_edge_of_the_bounds_stays_there() {
    let mut transform = sized(1000, 1000);
    transform.jump_to(&CameraOptions { zoom: Some(MAX_ZOOM), ..Default::default() });
    limit(&mut transform, |limits| limits.bounds = LatLngBounds::hull(ll(0.0, 120.0), ll(90.0, 240.0))).unwrap();
    for (edge, offset, longitude) in [(119.0, -500.0, 120.0), (241.0, 500.0, -120.0)] {
        transform.jump_to(&CameraOptions { center: Some(ll(45.0, edge)), ..Default::default() });
        transform.move_by(&sc(offset, 0.0), &AnimationOptions::default()).unwrap();
        assert_abs_diff_eq!(longitude, center(&transform).longitude(), epsilon = 1e-4);

        transform.jump_to(&CameraOptions { center: Some(ll(45.0, edge)), ..Default::default() });
        let start = start_clock(&mut transform);
        transform.move_by(&sc(offset, offset), &AnimationOptions::new(Duration::from_secs(1))).unwrap();
        for quarter in 0..=4 {
            run_to(&mut transform, start, f64::from(quarter) / 4.0);
            assert_abs_diff_eq!(longitude, center(&transform).longitude(), epsilon = 1e-4);
        }
    }
}

/// With the screen constrained to bounds, the zoom can't go below the one at
/// which the bounds fill the view, wherever the center is; the width decides
/// on a square view and the height on a tall one. Without the screen mode or
/// bounds there is no such floor.
#[test]
fn screen_bounds_set_a_floor_under_the_zoom() {
    let mut transform = sized(500, 500);
    assert_eq!(None, transform.state().min_zoom_for_screen_bounds());
    limit(&mut transform, |limits| limits.bounds = LatLngBounds::hull(ll(40.0, -10.0), ll(70.0, 40.0))).unwrap();
    assert_eq!(None, transform.state().min_zoom_for_screen_bounds());
    transform.set_constrain_mode(ConstrainMode::Screen);
    for (size, floor) in [(Size::new(500, 500), 2.81378), (Size::new(500, 1000), 3.65750)] {
        transform.resize(size).unwrap();
        let min_zoom = transform.state().min_zoom_for_screen_bounds().unwrap();
        assert_abs_diff_eq!(min_zoom, floor, epsilon = 1e-4);
        for center in [ll(56.0, 11.0), ll(45.0, -5.0)] {
            transform.ease_to(
                &CameraOptions { center: Some(center), zoom: Some(1.0), ..Default::default() },
                &AnimationOptions::default(),
            );
            assert_abs_diff_eq!(transform.view().zoom(), min_zoom, epsilon = 1e-9);
        }
    }
}

/// With the screen constrained to bounds, a center that would show past
/// them moves in until the view's edge meets theirs, beside an anchor too.
#[test]
fn screen_bounds_keep_the_view_inside_them() {
    for (requested, anchor, (latitude, longitude)) in [
        (ll(56.0, -65.0), None, (56.0, 0.98632)),
        (ll(56.0, -65.0), Some(sc(250.0, 250.0)), (56.0, 0.98632)),
        (ll(80.0, 11.0), None, (65.88603, 11.0)),
        (ll(56.0, 50.0), None, (56.0, 29.01367)),
        (ll(30.0, 11.0), None, (47.89217, 11.0)),
    ] {
        let mut transform = sized(500, 500);
        limit(&mut transform, |limits| limits.bounds = LatLngBounds::hull(ll(40.0, -10.0), ll(70.0, 40.0))).unwrap();
        transform.set_constrain_mode(ConstrainMode::Screen);
        transform.jump_to(&CameraOptions { center: Some(ll(56.0, 11.0)), zoom: Some(4.0), ..Default::default() });
        transform.ease_to(
            &CameraOptions { center: Some(requested), anchor, zoom: Some(4.0), ..Default::default() },
            &AnimationOptions::default(),
        );
        let at = center(&transform);
        assert!(
            (latitude - at.latitude()).abs() < 1e-4 && (longitude - at.longitude()).abs() < 1e-4,
            "{requested:?} around {anchor:?}: {at:?}"
        );
    }
}

/// An empty size is refused; a new size reports one camera change, the same
/// size none.
#[test]
fn a_resize_refuses_an_empty_size_and_reports_a_change_once() {
    let changes = |transform: &mut Transform| take_changes(transform).len();
    let mut transform = new_transform();
    assert!(!transform.state().is_valid());
    for size in [Size::default(), Size::new(0, 65535), Size::new(65535, 0)] {
        assert!(transform.resize(size).is_err(), "{size:?}");
    }
    assert_eq!(0, changes(&mut transform));
    transform.resize(Size::new(65535, 65535)).unwrap();
    assert!(transform.state().is_valid());
    assert_eq!(2, changes(&mut transform));
    transform.resize(Size::new(65535, 65535)).unwrap();
    assert_eq!(0, changes(&mut transform));
}

/// A resize while the screen is constrained to bounds stops the transition
/// and constrains the camera to the new size at once: the whole view shows
/// the inside of the bounds.
#[test]
fn a_resize_under_screen_bounds_stops_the_transition() {
    let mut transform = sized(1000, 500);
    transform.jump_to(&CameraOptions { zoom: Some(7.0), ..Default::default() });
    limit(&mut transform, |limits| limits.bounds = LatLngBounds::hull(ll(40.0, -10.0), ll(70.0, 40.0))).unwrap();
    transform.set_constrain_mode(ConstrainMode::Screen);
    let start = start_clock(&mut transform);
    transform.ease_to(
        &CameraOptions { center: Some(ll(56.0, 11.0)), zoom: Some(1.0), ..Default::default() },
        &AnimationOptions::new(Duration::from_secs(1)),
    );
    run_to(&mut transform, start, 0.25);
    assert!(transform.in_transition());

    transform.resize(Size::new(500, 1000)).unwrap();
    assert!(!transform.in_transition());
    assert_abs_diff_eq!(center(&transform).longitude(), 8.22103, epsilon = 1e-4);
    assert_abs_diff_eq!(center(&transform).latitude(), 46.6905, epsilon = 1e-4);
    for corner in [sc(0.0, 0.0), sc(500.0, 0.0), sc(0.0, 1000.0), sc(500.0, 1000.0)] {
        let at = transform.screen_coordinate_to_lat_lng(&corner, WrapMode::Wrapped).unwrap();
        let inside = (40.0 - 1e-6..=70.0 + 1e-6).contains(&at.latitude())
            && (-10.0 - 1e-6..=40.0 + 1e-6).contains(&at.longitude());
        assert!(inside, "{corner:?} shows {at:?}");
    }
}
