//! The globe: its projection and transition, its matrices, conversions and
//! occlusion, how it keeps the planet's size, its limits, and its eases,
//! flights and fits.

use std::rc::Rc;

use approx::{assert_abs_diff_eq, assert_ulps_eq};
use glam::DVec3;
use mln_style::constants::{EXTENT, LATITUDE_MAX, TILE_SIZE_D};
use mln_style::geo::LatLngBounds;
use mln_style::geometry::Point;
use mln_style::math::deg2rad;
use mln_style::types::ProjectionType;

use super::super::ProjectionForZoomFn;
use super::*;
use crate::camera::TileProjector;
use crate::tile::UnwrappedTileID;

#[test]
fn the_globe_is_how_far_the_projection_has_gone_toward_it() {
    let mut transform = new_transform();
    assert!(!transform.state().view().is_globe());
    assert_ulps_eq!(0.0, transform.state().view().projection_transition());
    transform.set_projection(ProjectionDefinition::between_names("vertical-perspective", "mercator", 0.5).into());
    assert!(transform.state().view().is_globe());
    assert_ulps_eq!(0.5, transform.state().view().projection_transition());
    // The transition is how far the globe has gone, whichever way the
    // definition reads.
    transform.set_projection(ProjectionDefinition::between_names("vertical-perspective", "mercator", 0.25).into());
    assert_ulps_eq!(0.75, transform.state().view().projection_transition());
    transform.set_projection(ProjectionDefinition::between_names("mercator", "vertical-perspective", 0.25).into());
    assert_ulps_eq!(0.25, transform.state().view().projection_transition());
    transform.set_projection(ProjectionDefinition::from_name("mercator").into());
    assert!(!transform.state().view().is_globe());
    assert_ulps_eq!(0.0, transform.state().view().projection_transition());
}

// A transition past either end, from a literal or an overshooting curve,
// holds at that end's projection.
#[test]
fn globe_projection_transition_past_either_end() {
    let mut transform = sized(512, 512);
    transform.set_projection(ProjectionDefinition::between_names("mercator", "vertical-perspective", 1.5).into());
    assert_ulps_eq!(1.0, transform.state().view().projection_transition());
    transform.jump_to(&CameraOptions { zoom: Some(1.0), ..Default::default() });
    for step in 1..=3 {
        transform
            .jump_to(&CameraOptions { center: Some(ll(0.0, 40.0 + 120.0 * f64::from(step))), ..Default::default() });
    }
    assert_abs_diff_eq!(400.0, transform.state().view().center(WrapMode::Unwrapped).longitude(), epsilon = 1e-9);
    // Past Mercator the globe leaves as it does at 0, so the center wraps back
    // into Mercator's world.
    transform.set_projection(ProjectionDefinition::between_names("vertical-perspective", "mercator", 1.5).into());
    assert!(!transform.state().view().is_globe());
    assert_ulps_eq!(0.0, transform.state().view().projection_transition());
    assert_abs_diff_eq!(40.0, transform.state().view().center(WrapMode::Unwrapped).longitude(), epsilon = 1e-9);
}

// An animation that crosses into the globe ends where a jump to its camera
// would, at a zoom only the globe allows.
#[test]
fn animation_into_the_globe_takes_the_globes_minimum_zoom() {
    let projection_for_zoom =
        |zoom: f64| ProjectionDefinition::from_name(if zoom < 3.0 { "vertical-perspective" } else { "mercator" });
    // A viewport taller than the world raises Mercator's minimum zoom, which
    // the globe does not have.
    for size in [Size::new(512, 512), Size::new(512, 1024)] {
        for (center, zoom) in [(ll(60.0, 0.0), -0.5), (ll(0.0, 0.0), 0.0)] {
            for fly in [false, true] {
                let mut transform = new_transform();
                transform.resize(size).unwrap();
                let projection_for_zoom_fn: ProjectionForZoomFn = Rc::new(projection_for_zoom);
                transform.set_projection_for_zoom(Some(projection_for_zoom_fn));
                transform.set_projection(projection_for_zoom(5.0).into());
                transform.jump_to(&CameraOptions { center: Some(center), zoom: Some(5.0), ..Default::default() });
                let camera = CameraOptions { center: Some(center), zoom: Some(zoom), ..Default::default() };
                let animation = AnimationOptions::new(Duration::from_millis(1000));
                let start = start_clock(&mut transform);
                if fly {
                    transform.fly_to(&camera, &animation, false);
                } else {
                    transform.ease_to(&camera, &animation);
                }
                // As the map does each frame, the projection follows the zoom.
                for frame in 1..=20 {
                    transform.update_transitions(Some(start + Duration::from_millis(50 * frame)));
                    let definition = projection_for_zoom(transform.view().zoom());
                    transform.set_projection(definition.into());
                }
                assert!(transform.state().view().is_globe());
                assert_abs_diff_eq!(zoom, transform.view().zoom(), epsilon = 1e-9);
            }
        }
    }
}

#[test]
fn tile_coordinates_map_onto_the_unit_sphere() {
    let world = UnwrappedTileID::new(0, 0, 0);
    let half = f64::from(EXTENT) / 2.0;
    // (0°, 0°) is the +Z axis; the equator runs through ±X; latitude is Y.
    assert_abs_diff_eq!(
        DVec3::Z,
        VerticalPerspectiveProjection::tile_coordinates_to_sphere(&Point::new(half, half), &world),
        epsilon = 1e-9
    );
    assert_abs_diff_eq!(
        DVec3::X,
        VerticalPerspectiveProjection::tile_coordinates_to_sphere(&Point::new(half * 1.5, half), &world),
        epsilon = 1e-9
    );
    assert_abs_diff_eq!(
        DVec3::NEG_X,
        VerticalPerspectiveProjection::tile_coordinates_to_sphere(&Point::new(half * 0.5, half), &world),
        epsilon = 1e-9
    );
    let north = VerticalPerspectiveProjection::tile_coordinates_to_sphere(&Point::new(half, 0.0), &world);
    assert!(north[1] > 0.99);
    let south = VerticalPerspectiveProjection::tile_coordinates_to_sphere(&Point::new(half, f64::from(EXTENT)), &world);
    assert!(south[1] < -0.99);
}

#[test]
fn the_center_draws_at_the_middle_of_the_globe_view() {
    let transform = globe(ll(37.0, -122.0), 3.0, 20.0, 30.0);
    let state = transform.state();
    assert!(state.view().is_globe());

    let radius = VerticalPerspectiveProjection::globe_radius_pixels(
        Projection::world_size(state.view().scale()),
        state.view().center(WrapMode::Unwrapped).latitude(),
    );
    let m = VerticalPerspectiveProjection::globe_view_projection_matrix(state.view(), radius);
    let center = VerticalPerspectiveProjection::surface_vector(&state.view().center(WrapMode::Unwrapped));
    let surface = center.extend(1.0);
    let clip = m * surface;
    assert_abs_diff_eq!(0.0, clip[0] / clip[3], epsilon = 1e-6);
    assert_abs_diff_eq!(0.0, clip[1] / clip[3], epsilon = 1e-6);

    let plane = VerticalPerspectiveProjection::clipping_plane(state.view(), radius);
    assert!(plane.dot(surface) > 0.0);
    assert!(plane.dot((-center).extend(1.0)) < 0.0);
}

#[test]
fn the_globes_matrices_follow_the_camera() {
    let mut transform = globe(ll(20.0, -40.0), 2.5, 35.0, 25.0);
    let check = |state: &TransformState| {
        let radius = VerticalPerspectiveProjection::globe_radius_pixels(
            Projection::world_size(state.view().scale()),
            state.view().center(WrapMode::Unwrapped).latitude(),
        );
        let expected = VerticalPerspectiveProjection::globe_view_projection_matrix(state.view(), radius);
        let plane = VerticalPerspectiveProjection::clipping_plane(state.view(), radius);
        let camera = VerticalPerspectiveProjection::camera_position(state.view(), radius);
        let actual = state.view().globe_view_projection_matrix().to_cols_array();
        for (i, &value) in expected.to_cols_array().iter().enumerate() {
            assert_ulps_eq!(value, actual[i]);
        }
        for (i, &value) in plane.to_array().iter().enumerate() {
            assert_ulps_eq!(value, state.view().globe_clipping_plane()[i]);
        }
        for (i, &value) in camera.to_array().iter().enumerate() {
            assert_ulps_eq!(value, state.view().globe_camera_position()[i]);
        }
        let round_trip =
            state.view().globe_view_projection_matrix() * state.view().inverse_globe_view_projection_matrix();
        for (i, value) in round_trip.to_cols_array().iter().enumerate() {
            assert_abs_diff_eq!(if i % 5 == 0 { 1.0 } else { 0.0 }, *value, epsilon = 1e-9);
        }
    };
    check(transform.state());
    transform.jump_to(&CameraOptions {
        center: Some(ll(-30.0, 100.0)),
        zoom: Some(4.0),
        pitch: Some(50.0),
        bearing: Some(-80.0),
        ..Default::default()
    });
    check(transform.state());
    transform.resize(Size::new(1024, 300)).unwrap();
    check(transform.state());
}

#[test]
fn globe_points_convert_to_locations_and_back() {
    let transform = globe(ll(20.0, -40.0), 2.5, 35.0, 25.0);
    for point in [sc(400.0, 300.0), sc(300.0, 200.0), sc(500.0, 420.0)] {
        let lat_lng = transform.screen_coordinate_to_lat_lng(&point, WrapMode::Wrapped).unwrap();
        let back = transform.lat_lng_to_screen_coordinate(&lat_lng);
        assert_abs_diff_eq!(point.x, back.x, epsilon = 1e-6);
        assert_abs_diff_eq!(point.y, back.y, epsilon = 1e-6);
    }
    let center = transform.screen_coordinate_to_lat_lng(&sc(400.0, 300.0), WrapMode::Wrapped).unwrap();
    assert_abs_diff_eq!(20.0, center.latitude(), epsilon = 1e-9);
    assert_abs_diff_eq!(-40.0, center.longitude(), epsilon = 1e-9);
}

#[test]
fn off_globe_pixels_snap_to_the_horizon() {
    let transform = globe(ll(0.0, 0.0), 0.5, 0.0, 0.0);
    // Zoom 0.5 shows the whole globe with room around it; a corner pixel is
    // off the planet.
    let corner = transform.screen_coordinate_to_lat_lng(&sc(0.0, 0.0), WrapMode::Wrapped).unwrap();
    assert!(corner.latitude() < 90.0);
    assert!(corner.latitude() > 0.0);
    assert!(corner.longitude() < 0.0);
    // The snap lands on the horizon: from a camera `d` radii out, that circle
    // is acos(1 / d) from the center.
    let camera = transform.state().view().globe_camera_position();
    let horizon = (1.0 / camera.length()).acos();
    let angle = (deg2rad(corner.latitude()).cos() * deg2rad(corner.longitude()).cos()).acos();
    assert_abs_diff_eq!(horizon, angle, epsilon = 1e-6);
}

#[test]
fn poles_are_reachable_and_zoom_follows_latitude() {
    let mut transform = globe(ll(0.0, 0.0), 0.0, 0.0, 0.0);
    let radius_at_equator = globe_radius(transform.state());
    transform.jump_to(&CameraOptions { center: Some(ll(80.0, 0.0)), ..Default::default() });
    assert_abs_diff_eq!(80.0, transform.view().center(WrapMode::Wrapped).latitude(), epsilon = 1e-9);
    // Moving the center towards the pole lowers the zoom by log2(cos 80),
    // below the map's minimum zoom of 0, so the planet keeps its size on
    // screen.
    assert_abs_diff_eq!(
        VerticalPerspectiveProjection::zoom_adjustment(0.0, 80.0),
        transform.view().zoom(),
        epsilon = 1e-9
    );
    assert_abs_diff_eq!(radius_at_equator, globe_radius(transform.state()), epsilon = 1e-6);
    transform.jump_to(&CameraOptions { center: Some(ll(80.0, 0.0)), zoom: Some(3.0), ..Default::default() });
    transform.jump_to(&CameraOptions { center: Some(ll(0.0, 0.0)), ..Default::default() });
    assert_abs_diff_eq!(
        3.0 + VerticalPerspectiveProjection::zoom_adjustment(80.0, 0.0),
        transform.view().zoom(),
        epsilon = 1e-9
    );

    // Past the Mercator range the center goes as far toward the pole as the
    // zoom it lands on allows, and the zoom follows the edge of the range:
    // the planet keeps its size. A drag over the pole stops where the zoom
    // lets the center go.
    let radius_before = globe_radius(transform.state());
    transform.jump_to(&CameraOptions { center: Some(ll(89.0, 0.0)), ..Default::default() });
    assert_abs_diff_eq!(89.0, transform.view().center(WrapMode::Wrapped).latitude(), epsilon = 1e-9);
    assert_abs_diff_eq!(1.990_708_980_535_593_3, transform.view().zoom(), epsilon = 1e-6);
    assert_abs_diff_eq!(radius_before, globe_radius(transform.state()), epsilon = 1e-6);
    transform.move_by(&sc(0.0, 300.0), &AnimationOptions::default()).unwrap();
    assert_abs_diff_eq!(89.506_324_079_436_35, transform.view().center(WrapMode::Wrapped).latitude(), epsilon = 1e-6);
    assert_abs_diff_eq!(radius_before, globe_radius(transform.state()), epsilon = 1e-6);
}

#[test]
fn bounds_keep_the_center_inside() {
    let bounds = LatLngBounds::hull(ll(40.0, -10.0), ll(70.0, 40.0));
    for mode in [ConstrainMode::HeightOnly, ConstrainMode::WidthAndHeight, ConstrainMode::Screen] {
        let mut transform = globe(ll(56.0, 11.0), 4.0, 0.0, 0.0);
        transform.set_constrain_mode(mode);
        limit(&mut transform, |limits| limits.bounds = bounds).unwrap();
        assert_abs_diff_eq!(56.0, transform.view().center(WrapMode::Wrapped).latitude(), epsilon = 1e-9);
        assert_abs_diff_eq!(11.0, transform.view().center(WrapMode::Wrapped).longitude(), epsilon = 1e-9);
        for outside in [ll(56.0, -65.0), ll(80.0, 11.0), ll(56.0, 50.0), ll(30.0, 11.0)] {
            transform.jump_to(&CameraOptions { center: Some(outside), zoom: Some(4.0), ..Default::default() });
            // The center comes back from the world square, so one clamped to
            // an edge can land a unit in the last place outside it.
            let center = transform.view().center(WrapMode::Wrapped);
            let inside = bounds.constrain(&center);
            assert_ulps_eq!(center.latitude(), inside.latitude());
            assert_ulps_eq!(center.longitude(), inside.longitude());
        }
        // A center the whole screen fits around stays where it was asked for.
        transform.jump_to(&CameraOptions { center: Some(ll(55.0, 15.0)), zoom: Some(4.0), ..Default::default() });
        assert_abs_diff_eq!(55.0, transform.view().center(WrapMode::Wrapped).latitude(), epsilon = 1e-9);
        assert_abs_diff_eq!(15.0, transform.view().center(WrapMode::Wrapped).longitude(), epsilon = 1e-9);
        if mode == ConstrainMode::Screen {
            // The screen has to fit inside the bounds, so zooming out is
            // stopped short.
            transform.jump_to(&CameraOptions { center: Some(ll(56.0, 11.0)), zoom: Some(1.0), ..Default::default() });
            assert!(transform.view().zoom() > 1.0);
            assert!(bounds.contains(&transform.view().center(WrapMode::Wrapped)));
        }
    }
}

#[test]
fn min_zoom_follows_latitude() {
    let mut transform = globe(ll(0.0, 0.0), 2.0, 0.0, 0.0);
    assert_ulps_eq!(0.0, transform.state().min_zoom());
    assert_ulps_eq!(0.0, transform.state().min_zoom_at_latitude(0.0));
    assert_abs_diff_eq!(-1.0, transform.state().min_zoom_at_latitude(60.0), epsilon = 1e-12);
    assert_abs_diff_eq!(deg2rad(80.0).cos().log2(), transform.state().min_zoom_at_latitude(80.0), epsilon = 1e-12);

    // Zoom requests clamp to the floor at the requested center, not at the
    // equator's.
    transform.jump_to(&CameraOptions { center: Some(ll(80.0, 0.0)), zoom: Some(-5.0), ..Default::default() });
    assert_abs_diff_eq!(transform.state().min_zoom_at_latitude(80.0), transform.view().zoom(), epsilon = 1e-9);
    transform.jump_to(&CameraOptions { center: Some(ll(0.0, 0.0)), zoom: Some(-1.0), ..Default::default() });
    assert_ulps_eq!(0.0, transform.view().zoom());
    assert_eq!(0, transform.state().view().integer_zoom());

    // Integer zoom never wraps below zero.
    transform.jump_to(&CameraOptions { center: Some(ll(80.0, 0.0)), zoom: Some(-2.0), ..Default::default() });
    assert_abs_diff_eq!(-2.0, transform.view().zoom(), epsilon = 1e-9);
    assert_eq!(0, transform.state().view().integer_zoom());

    // Mercator keeps the plain minimum.
    transform.set_projection(ProjectionDefinition::from_name("mercator").into());
    assert_ulps_eq!(transform.state().min_zoom(), transform.state().min_zoom_at_latitude(80.0));
    transform.jump_to(&CameraOptions { center: Some(ll(80.0, 0.0)), zoom: Some(-2.0), ..Default::default() });
    assert!(transform.view().zoom() >= 0.0);
}

#[test]
fn camera_follows_the_globe_below_the_minimum_scale() {
    let mut transform = globe(ll(80.0, 0.0), 8.0, 0.0, 0.0);
    limit(&mut transform, |limits| limits.min_zoom = 6.0).unwrap();
    transform.jump_to(&CameraOptions { center: Some(ll(80.0, 90.0)), zoom: Some(0.0), ..Default::default() });
    assert_abs_diff_eq!(transform.state().min_zoom_at_latitude(80.0), transform.view().zoom(), epsilon = 1e-9);
    assert!(transform.view().zoom() < 6.0);
    assert!(transform.state().is_valid());
    let position = transform.view().free_camera_options().position.unwrap();
    assert_abs_diff_eq!(0.75, position[0], epsilon = 1e-12);
    assert_abs_diff_eq!(
        0.5 - (std::f64::consts::FRAC_PI_4 + deg2rad(80.0) / 2.0).tan().ln() / std::f64::consts::TAU,
        position[1],
        epsilon = 1e-12
    );
}

#[test]
fn the_zoom_adjustment_keeps_the_planets_size() {
    assert_ulps_eq!(0.0, VerticalPerspectiveProjection::zoom_adjustment(20.0, 20.0));
    assert_abs_diff_eq!(-1.0, VerticalPerspectiveProjection::zoom_adjustment(0.0, 60.0), epsilon = 1e-12);
    assert_abs_diff_eq!(1.0, VerticalPerspectiveProjection::zoom_adjustment(60.0, 0.0), epsilon = 1e-12);
    // Past the Mercator range the globe keeps its size at the edge of the
    // range.
    assert_eq!(0.0, VerticalPerspectiveProjection::zoom_adjustment(LATITUDE_MAX, 90.0));
}

/// An ease or a flight on the globe keeps the planet's size as the center's
/// latitude changes: without a zoom it ends at the zoom that keeps it, and
/// its frames follow the globe's path, here halfway on a linear easing.
#[test]
fn globe_eases_and_flights_keep_the_planets_size() {
    struct Case {
        fly: bool,
        zoom: f64,
        target: LatLng,
        target_zoom: Option<f64>,
        /// The center and zoom halfway.
        halfway: Option<(f64, f64, f64)>,
        end_zoom: f64,
    }
    for case in [
        Case {
            fly: false,
            zoom: 1.0,
            target: ll(40.0, 0.0),
            target_zoom: None,
            halfway: None,
            end_zoom: 0.615_499_999_622_363_8,
        },
        Case {
            fly: true,
            zoom: 1.0,
            target: ll(40.0, 0.0),
            target_zoom: None,
            halfway: Some((20.0, 0.0, 0.874_931_581_462_772_6)),
            end_zoom: 0.615_499_999_622_363_8,
        },
        Case {
            fly: false,
            zoom: 3.0,
            target: ll(60.0, 0.0),
            target_zoom: None,
            halfway: Some((30.0, 0.0, 2.792_481_250_360_578)),
            end_zoom: 2.0,
        },
        Case {
            fly: false,
            zoom: 3.0,
            target: ll(60.0, 60.0),
            target_zoom: None,
            halfway: Some((30.0, 25.026_136_930_423_718, 2.792_481_250_360_578)),
            end_zoom: 2.0,
        },
        Case {
            fly: false,
            zoom: 3.0,
            target: ll(60.0, 0.0),
            target_zoom: Some(5.0),
            halfway: Some((42.426_406_871_192_85, 0.0, 4.061_975_143_542_488_5)),
            end_zoom: 5.0,
        },
        Case {
            fly: true,
            zoom: 3.0,
            target: ll(60.0, 60.0),
            target_zoom: None,
            halfway: Some((30.0, 25.026_136_930_425_196, 1.817_620_920_971_708_5)),
            end_zoom: 2.0,
        },
        Case {
            fly: true,
            zoom: 3.0,
            target: ll(60.0, 60.0),
            target_zoom: Some(6.0),
            halfway: Some((56.470_588_235_293_114, 54.663_652_625_664_554, 2.404_575_237_295_786)),
            end_zoom: 6.0,
        },
    ] {
        let mut transform = square_globe(ll(0.0, 0.0), case.zoom);
        let radius = globe_radius(transform.state());
        let camera = CameraOptions { center: Some(case.target), zoom: case.target_zoom, ..Default::default() };
        let start = start_clock(&mut transform);
        if case.fly {
            transform.fly_to(&camera, &linear_second(), false);
        } else {
            transform.ease_to(&camera, &linear_second());
        }
        let what = format!("{} to {:?} from zoom {}", if case.fly { "flight" } else { "ease" }, case.target, case.zoom);
        if let Some((latitude, longitude, zoom)) = case.halfway {
            run_to(&mut transform, start, 0.5);
            assert_abs_diff_eq!(latitude, center(&transform).latitude(), epsilon = 1e-8);
            assert_abs_diff_eq!(longitude, center(&transform).longitude(), epsilon = 1e-8);
            assert!(
                (zoom - transform.view().zoom()).abs() < 1e-9,
                "{what}: halfway at zoom {}",
                transform.view().zoom()
            );
        }
        run_to(&mut transform, start, 1.0);
        assert!(!transform.in_transition());
        assert_abs_diff_eq!(case.target.latitude(), center(&transform).latitude(), epsilon = 1e-8);
        assert_abs_diff_eq!(case.target.longitude(), center(&transform).longitude(), epsilon = 1e-8);
        assert_abs_diff_eq!(case.end_zoom, transform.view().zoom(), epsilon = 1e-9);
        if case.target_zoom.is_none() {
            assert_abs_diff_eq!(radius, globe_radius(transform.state()), epsilon = 1e-6);
        }
    }
}

#[test]
fn fly_stays_above_the_minimum_zoom() {
    let mut transform = square_globe(ll(0.0, 0.0), 20.0);
    let mut animation = linear_second();
    animation.min_zoom = Some(10.0);
    let start = start_clock(&mut transform);
    transform.fly_to(
        &CameraOptions { center: Some(ll(0.0, 1.0)), zoom: Some(20.0), ..Default::default() },
        &animation,
        false,
    );
    let mut lowest = 20.0;
    for frame in 1..=10 {
        run_to(&mut transform, start, f64::from(frame) / 10.0);
        lowest = f64::min(lowest, transform.view().zoom());
    }
    assert!(lowest >= 10.0 - 1e-5, "{lowest}");
    assert!(lowest <= 10.01, "{lowest}");
    assert_abs_diff_eq!(20.0, transform.view().zoom(), epsilon = 1e-9);
}

#[test]
fn camera_for_bounds_fits_the_globe() {
    let mut transform = square_globe(ll(0.0, 0.0), 0.0);
    let bounds = LatLngBounds::hull(ll(16.0, -133.0), ll(50.0, -68.0));
    let corners = [bounds.northwest(), bounds.southwest(), bounds.southeast(), bounds.northeast()];

    // The flat fit the globe starts from, which the globe's zooms are pinned
    // to within 1e-7 of.
    {
        let mut flat = sized(512, 512);
        flat.jump_to(&CameraOptions { center: Some(ll(0.0, 0.0)), zoom: Some(0.0), ..Default::default() });
        let flat_fit = crate::camera::fit::camera_for_lat_lngs(
            &corners,
            &flat,
            &EdgeInsets::default(),
            &EdgeInsets::default(),
            f64::INFINITY,
        )
        .unwrap();
        assert!(flat_fit.zoom.is_some());
        assert_abs_diff_eq!(2.469_485_283_301_220_4, flat_fit.zoom.unwrap(), epsilon = 1e-7);
    }

    let mut fit = crate::camera::fit::camera_for_lat_lngs(
        &corners,
        &transform,
        &EdgeInsets::default(),
        &EdgeInsets::default(),
        f64::INFINITY,
    )
    .unwrap();
    assert!(fit.center.is_some() && fit.zoom.is_some());
    assert_abs_diff_eq!(-100.5, fit.center.unwrap().longitude(), epsilon = 1e-9);
    assert_abs_diff_eq!(34.717_077_774_070_77, fit.center.unwrap().latitude(), epsilon = 1e-9);
    assert_abs_diff_eq!(2.496_471_116_313_455, fit.zoom.unwrap(), epsilon = 1e-7);

    fit = crate::camera::fit::camera_for_lat_lngs(
        &corners,
        &transform,
        &insets(15.0, 15.0, 15.0, 15.0),
        &EdgeInsets::default(),
        f64::INFINITY,
    )
    .unwrap();
    assert!(fit.center.is_some() && fit.zoom.is_some());
    assert_abs_diff_eq!(-100.5, fit.center.unwrap().longitude(), epsilon = 1e-9);
    assert_abs_diff_eq!(34.717_077_774_070_77, fit.center.unwrap().latitude(), epsilon = 1e-9);
    assert_abs_diff_eq!(2.398_525_327_285_389, fit.zoom.unwrap(), epsilon = 1e-7);

    transform.jump_to(&CameraOptions { bearing: Some(45.0), ..Default::default() });
    fit = crate::camera::fit::camera_for_lat_lngs(
        &corners,
        &transform,
        &EdgeInsets::default(),
        &EdgeInsets::default(),
        f64::INFINITY,
    )
    .unwrap();
    assert!(fit.center.is_some() && fit.zoom.is_some());
    assert_abs_diff_eq!(-100.5, fit.center.unwrap().longitude(), epsilon = 1e-9);
    assert_abs_diff_eq!(34.717_077_774_070_77, fit.center.unwrap().latitude(), epsilon = 1e-9);
    assert_abs_diff_eq!(2.449_918_948_890_396_7, fit.zoom.unwrap(), epsilon = 1e-7);

    // A cap below the minimum zoom gives the minimum, which the camera can take.
    let none = EdgeInsets::default();
    fit = crate::camera::fit::camera_for_lat_lngs(&corners, &transform, &none, &none, -1.0).unwrap();
    assert_abs_diff_eq!(transform.state().min_zoom(), fit.zoom.unwrap(), epsilon = 1e-9);
}

// Bounds fitted with uneven padding and margin fill the part of the view
// inside both, for the camera with the padding: every corner and edge
// midpoint lands inside it and the nearest touches its edge.
#[test]
fn camera_for_bounds_fits_the_padded_view() {
    let transform = square_globe(ll(0.0, 0.0), 0.0);
    let bounds = LatLngBounds::hull(ll(16.0, -133.0), ll(50.0, -68.0));
    let corners = [bounds.northwest(), bounds.southwest(), bounds.southeast(), bounds.northeast()];
    let mid_latitude = f64::midpoint(bounds.north(), bounds.south());
    let mid_longitude = f64::midpoint(bounds.west(), bounds.east());
    let samples = [
        bounds.northwest(),
        bounds.southwest(),
        bounds.southeast(),
        bounds.northeast(),
        ll(mid_latitude, bounds.west()),
        ll(mid_latitude, bounds.east()),
        ll(bounds.north(), mid_longitude),
        ll(bounds.south(), mid_longitude),
    ];

    let none = EdgeInsets::default();
    for (padding, margin) in [
        (insets(0.0, 0.0, 200.0, 0.0), none),
        (insets(150.0, 60.0, 0.0, 0.0), none),
        (none, insets(150.0, 60.0, 0.0, 0.0)),
        (insets(100.0, 0.0, 0.0, 0.0), insets(50.0, 60.0, 20.0, 0.0)),
    ] {
        let fit =
            crate::camera::fit::camera_for_lat_lngs(&corners, &transform, &padding, &margin, f64::INFINITY).unwrap();
        assert!(fit.center.is_some() && fit.zoom.is_some());
        let mut shown = Transform::from_state(transform.state().clone());
        shown.jump_to(&CameraOptions { padding: Some(padding), ..fit });
        let state = shown.state();
        let left = (padding.left() + margin.left()) / 512.0 * 2.0 - 1.0;
        let right = (512.0 - padding.right() - margin.right()) / 512.0 * 2.0 - 1.0;
        let top = (padding.top() + margin.top()) / 512.0 * -2.0 + 1.0;
        let bottom = (512.0 - padding.bottom() - margin.bottom()) / 512.0 * -2.0 + 1.0;
        let mut nearest = f64::INFINITY;
        for sample in &samples {
            let surface = VerticalPerspectiveProjection::surface_vector(sample);
            let clip = state.view().globe_view_projection_matrix() * surface.extend(1.0);
            let x = clip[0] / clip[3];
            let y = clip[1] / clip[3];
            nearest = [x - left, right - x, top - y, y - bottom].into_iter().fold(nearest, f64::min);
        }
        assert_abs_diff_eq!(0.0, nearest, epsilon = 1e-3);
    }
}

#[test]
fn globe_occludes_the_far_side_and_corrects_for_latitude() {
    let transform = globe(ll(40.0, 0.0), 1.0, 0.0, 0.0);
    let state = transform.state();
    let tile_id = UnwrappedTileID::new(1, 0, 0);
    let projector = TileProjector::new(state.view(), &tile_id);

    // The bottom-right corner (lat 0, lng 0) faces the camera; the bottom-left
    // one (lng -180, lat 0) is behind it.
    assert!(!projector.project(&Point::new(f64::from(EXTENT), f64::from(EXTENT)), 0.0).occluded);
    assert!(projector.project(&Point::new(0.0, f64::from(EXTENT)), 0.0).occluded);

    let cos40 = deg2rad(40.0).cos();
    assert_abs_diff_eq!(cos40, projector.map_aligned_scale(), epsilon = 1e-12);
    assert_abs_diff_eq!(1.0 / cos40, state.view().projection().pixel_scale(state.view()), epsilon = 1e-12);
    // Tile y of latitude 60 in tile 1/0/0.
    let tile_y = Projection::project(&ll(60.0, 0.0), 2.0).y / TILE_SIZE_D * f64::from(EXTENT);
    assert_abs_diff_eq!(
        cos40 / deg2rad(60.0).cos(),
        projector.map_aligned_scale_at(&Point::new(100.0, tile_y)),
        epsilon = 1e-6
    );
    assert_abs_diff_eq!(cos40, projector.map_aligned_scale_at(&Point::new(100.0, f64::from(EXTENT))), epsilon = 1e-6);
}

// Through the projection transition, map-aligned circles keep the globe's
// size, which the shaders blend with Mercator's geometry, while pitched text
// and line widths blend their globe size with Mercator's.
#[test]
fn globe_size_corrections_through_the_transition() {
    struct Case {
        latitude: f64,
        transition: f64,
        circle: f64,
        pixel: f64,
        pitched: f64,
    }
    for c in [
        Case {
            latitude: 52.499_167,
            transition: 0.5,
            circle: 0.608_772_963_185_440_3,
            pixel: 1.321_324_254_256_826,
            pitched: 1.263_760_008_806_9,
        },
        Case { latitude: 60.0, transition: 0.25, circle: 0.5, pixel: 1.25, pitched: 1.063_647_309_832_257_2 },
        Case { latitude: 60.0, transition: 1.0, circle: 0.5, pixel: 2.0, pitched: 1.254_589_239_329_028_3 },
        Case { latitude: 0.0, transition: 0.5, circle: 1.0, pixel: 1.0, pitched: 1.754_589_239_329_027_9 },
    ] {
        let mut transform = sized(256, 256);
        transform.set_projection(
            ProjectionDefinition::between(ProjectionType::Mercator, ProjectionType::VerticalPerspective, c.transition)
                .into(),
        );
        transform.jump_to(&CameraOptions {
            center: Some(ll(c.latitude, 13.418_056)),
            zoom: Some(11.5),
            ..Default::default()
        });
        let state = transform.state();
        let projection = state.view().projection();
        assert_abs_diff_eq!(c.circle, projection.map_aligned_scale(state.view()), epsilon = 1e-9);
        assert_abs_diff_eq!(c.pixel, projection.pixel_scale(state.view()), epsilon = 1e-9);
        // An anchor a quarter of the way down the zoom 0 tile, at 66.5 degrees
        // north.
        assert_abs_diff_eq!(
            c.pitched,
            projection.map_aligned_scale_at(state.view(), &Point::new(4096.0, 2048.0), &UnwrappedTileID::new(0, 0, 0)),
            epsilon = 1e-9
        );
    }
}

/// A query on the globe is padded by the flat map's pitch factor, taken at
/// the screen corner's unclamped Mercator position.
#[test]
fn globe_max_pitch_scale_factor() {
    struct View {
        center: LatLng,
        zoom: f64,
        pitch: f64,
        factor: f64,
    }
    for view in [
        View { center: ll(20.0, 30.0), zoom: 1.0, pitch: 50.0, factor: 1.659_065_925_812_732 },
        View { center: ll(0.0, 0.0), zoom: 1.0, pitch: 60.0, factor: 2.366_025_403_784_242_5 },
        View { center: ll(20.0, 30.0), zoom: 2.0, pitch: 50.0, factor: 1.659_065_925_812_257_8 },
    ] {
        let mut transform = sized(512, 512);
        transform.set_projection(ProjectionDefinition::from_name("vertical-perspective").into());
        transform.jump_to(&CameraOptions {
            center: Some(view.center),
            zoom: Some(view.zoom),
            pitch: Some(view.pitch),
            ..Default::default()
        });
        assert_abs_diff_eq!(view.factor, transform.state().view().max_pitch_scale_factor(), epsilon = 1e-4);
    }
}

#[test]
fn globe_location_occlusion() {
    let mut transform = globe(ll(0.0, 0.0), 1.0, 0.0, 0.0);
    assert!(!transform.is_location_occluded(&ll(0.0, 0.0)));
    assert!(!transform.is_location_occluded(&ll(0.0, 60.0)));
    assert!(!transform.is_location_occluded(&ll(-60.0, 0.0)));
    assert!(transform.is_location_occluded(&ll(0.0, 100.0)));
    assert!(transform.is_location_occluded(&ll(0.0, 180.0)));
    assert!(transform.is_location_occluded(&ll(-30.0, -120.0)));

    transform = globe(ll(0.0, 180.0), 1.0, 0.0, 0.0);
    assert!(transform.is_location_occluded(&ll(0.0, 0.0)));
    assert!(!transform.is_location_occluded(&ll(0.0, 180.0)));

    transform.set_projection(ProjectionDefinition::from_name("mercator").into());
    assert!(!transform.is_location_occluded(&ll(0.0, 0.0)));

    let mut unsized_transform = new_transform();
    unsized_transform.set_projection(ProjectionDefinition::from_name("vertical-perspective").into());
    assert!(!unsized_transform.is_location_occluded(&ll(0.0, 180.0)));
}

#[test]
fn globe_center_longitude_stays_continuous() {
    let mut transform = globe(ll(0.0, 179.0), 1.0, 0.0, 0.0);
    transform.jump_to(&CameraOptions { center: Some(ll(0.0, -179.0)), ..Default::default() });
    assert_abs_diff_eq!(181.0, transform.view().center(WrapMode::Unwrapped).longitude(), epsilon = 1e-9);
    assert_abs_diff_eq!(-179.0, transform.view().center(WrapMode::Wrapped).longitude(), epsilon = 1e-9);
    // The camera reports it wrapped.
    assert_abs_diff_eq!(-179.0, transform.camera_options(None).center.unwrap().longitude(), epsilon = 1e-9);
    transform.move_by(&sc(-40.0, 0.0), &AnimationOptions::default()).unwrap();
    assert!(transform.view().center(WrapMode::Unwrapped).longitude() > 181.0);
    transform.jump_to(&CameraOptions { center: Some(ll(0.0, 179.0)), ..Default::default() });
    assert_abs_diff_eq!(179.0, transform.view().center(WrapMode::Unwrapped).longitude(), epsilon = 1e-9);

    // Mercator keeps its wrapped center.
    transform.set_projection(ProjectionDefinition::from_name("mercator").into());
    transform.jump_to(&CameraOptions { center: Some(ll(0.0, -179.0)), ..Default::default() });
    assert_abs_diff_eq!(-179.0, transform.view().center(WrapMode::Unwrapped).longitude(), epsilon = 1e-9);
}

// Leaving the globe applies Mercator's limits again: its lowest zoom for the
// view's height and a wrapped center.
#[test]
fn leaving_the_globe_constrains_the_camera() {
    let mut transform = sized(400, 800);
    transform.set_projection(ProjectionDefinition::from_name("vertical-perspective").into());
    transform.jump_to(&CameraOptions { center: Some(ll(0.0, 0.0)), zoom: Some(0.3), ..Default::default() });
    transform.jump_to(&CameraOptions { center: Some(ll(0.0, 120.0)), ..Default::default() });
    transform.jump_to(&CameraOptions { center: Some(ll(0.0, -150.0)), ..Default::default() });
    assert_abs_diff_eq!(210.0, transform.view().center(WrapMode::Unwrapped).longitude(), epsilon = 1e-9);
    assert_abs_diff_eq!(0.3, transform.view().zoom(), epsilon = 1e-9);

    transform.set_projection(ProjectionDefinition::from_name("mercator").into());
    assert_abs_diff_eq!((800.0f64 / 512.0).log2(), transform.view().zoom(), epsilon = 1e-9);
    assert_abs_diff_eq!(-150.0, transform.view().center(WrapMode::Unwrapped).longitude(), epsilon = 1e-9);
}

// Bounds across the antimeridian keep a globe center past 180 degrees, which
// the globe hands over wrapped.
#[test]
fn globe_bounds_across_the_antimeridian() {
    let mut transform = globe(ll(0.0, 150.0), 3.0, 0.0, 0.0);
    limit(&mut transform, |limits| limits.bounds = LatLngBounds::hull(ll(-10.0, 120.0), ll(10.0, 240.0))).unwrap();
    transform.jump_to(&CameraOptions { center: Some(ll(0.0, 175.0)), ..Default::default() });
    transform.jump_to(&CameraOptions { center: Some(ll(0.0, -175.0)), ..Default::default() });
    assert_abs_diff_eq!(185.0, transform.view().center(WrapMode::Unwrapped).longitude(), epsilon = 1e-9);

    // A drag east across the antimeridian.
    transform.jump_to(&CameraOptions { center: Some(ll(0.0, 179.0)), ..Default::default() });
    transform.move_by(&sc(-100.0, 0.0), &AnimationOptions::default()).unwrap();
    assert!(transform.view().center(WrapMode::Unwrapped).longitude() > 180.0);
    assert!(transform.view().center(WrapMode::Unwrapped).longitude() < 240.0);
}

// The camera the platforms read carries the wrapped center, whichever copy of
// it the globe keeps. Bounds across the antimeridian keep the center in their
// own range, past 180 degrees: the camera reports it there, so jumping back to
// the reported camera does not move the map, on either projection.
#[test]
fn camera_round_trips_inside_bounds_across_the_antimeridian() {
    for globe in [false, true] {
        let mut transform = sized(800, 600);
        if globe {
            transform.set_projection(ProjectionDefinition::from_name("vertical-perspective").into());
        }
        transform.jump_to(&CameraOptions { center: Some(ll(0.0, 180.0)), zoom: Some(5.0), ..Default::default() });
        limit(&mut transform, |limits| limits.bounds = LatLngBounds::hull(ll(-10.0, 170.0), ll(10.0, 190.0))).unwrap();
        transform.jump_to(&CameraOptions { center: Some(ll(0.0, 185.0)), ..Default::default() });
        assert_abs_diff_eq!(185.0, transform.view().center(WrapMode::Unwrapped).longitude(), epsilon = 1e-9);
        let camera = transform.camera_options(None);
        transform.jump_to(&camera);
        assert_abs_diff_eq!(185.0, transform.view().center(WrapMode::Unwrapped).longitude(), epsilon = 1e-9);
        if globe {
            transform.set_projection(ProjectionDefinition::from_name("mercator").into());
            assert_abs_diff_eq!(185.0, transform.view().center(WrapMode::Unwrapped).longitude(), epsilon = 1e-9);
        }
    }
}

// The globe returns the errors Mercator does for a NaN point, immediate or
// animated, and ignores a NaN anchor.
#[test]
fn nan_screen_coordinates_are_errors_on_the_globe() {
    let mut transform = square_globe(ll(10.0, 10.0), 3.0);
    let nan = sc(f64::NAN, 0.0);
    let error = transform.screen_coordinate_to_lat_lng(&nan, WrapMode::Wrapped).unwrap_err();
    assert_eq!(error.kind, mln_style::error::ErrorKind::InvalidArgument);
    assert!(error.message.ends_with("must not be NaN"), "{error}");
    let center = transform.view().center(WrapMode::Wrapped);
    assert!(transform.move_by(&nan, &AnimationOptions::default()).is_err());
    assert!(transform.move_by(&nan, &AnimationOptions::new(Duration::from_secs(1))).is_err());
    assert!(transform.move_by(&sc(f64::INFINITY, 0.0), &AnimationOptions::default()).is_err());
    assert_eq!(transform.view().center(WrapMode::Wrapped), center);
    // A NaN anchor is off the planet: the drag turns it around the center.
    transform.move_by_with_anchor(&sc(10.0, 0.0), Some(nan), &AnimationOptions::default()).unwrap();
    assert_ne!(transform.view().center(WrapMode::Wrapped), center);
    let center = transform.view().center(WrapMode::Wrapped);
    transform.jump_to(&CameraOptions { anchor: Some(nan), zoom: Some(2.0), ..Default::default() });
    assert_eq!(transform.view().zoom(), 2.0);
    assert_eq!(transform.view().center(WrapMode::Wrapped), center);
}

// Before its first resize a globe map moves and answers as Mercator does.
#[test]
fn unsized_globe_moves_as_mercator() {
    let mut transform = new_transform();
    transform.set_projection(ProjectionDefinition::from_name("vertical-perspective").into());
    let mercator = new_transform();
    assert_eq!(
        transform.screen_coordinate_to_lat_lng(&sc(1.0, 1.0), WrapMode::Wrapped),
        mercator.screen_coordinate_to_lat_lng(&sc(1.0, 1.0), WrapMode::Wrapped),
    );
    transform.move_by(&sc(10.0, 0.0), &AnimationOptions::default()).unwrap();
    transform.jump_to(&CameraOptions { anchor: Some(sc(5.0, 5.0)), zoom: Some(2.0), ..Default::default() });
    assert_eq!(transform.view().zoom(), 2.0);
}
