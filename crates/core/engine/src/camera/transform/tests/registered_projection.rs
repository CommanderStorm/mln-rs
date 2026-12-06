//! A transform in a registered projection: where it places the center, the
//! tiles it covers, and its free camera.

use std::sync::Arc;
use std::time::Duration;

use approx::{assert_abs_diff_eq, assert_relative_eq};
use mln_style::crs::{Crs, CrsConverter, CrsLatLng, CrsPoint, TileMatrixSet, WorldMapping};
use mln_style::geo::{LatLng, LatLngBounds, WrapMode};
use mln_style::range::Range;
use mln_style::size::Size;
use parking_lot::Mutex;

use super::super::Transform;
use super::{ll, sc, unwrapped_center as center};
use crate::camera::{AnimationOptions, CameraLimits, CameraOptions, ConstrainMode, ViewProjection};
use crate::render::terrain::ElevationRanges;
use crate::tests::crs::{self, identity, mapping};
use crate::tile::OverscaledTileID;
use crate::tile_store::tile_cover::{TileCoverParameters, terrain_tile_cover, tile_cover};

/// A transform of `width` by `height` pixels in `world`.
fn transform_in(world: WorldMapping, width: u32, height: u32) -> Transform {
    let mut transform = Transform::new(ConstrainMode::HeightOnly);
    transform.resize(Size::new(width, height)).unwrap();
    transform.set_projection(ViewProjection::Registered(world));
    transform
}

fn camera(lat: f64, lng: f64, zoom: f64) -> CameraOptions {
    CameraOptions { center: Some(ll(lat, lng)), zoom: Some(zoom), ..CameraOptions::default() }
}

fn cover(transform: &Transform, z: u8) -> Vec<OverscaledTileID> {
    tile_cover(&TileCoverParameters::new(transform.view().clone()), z, Range::new(0, 22), None)
}

fn bounded(transform: &mut Transform, bounds: LatLngBounds) {
    let limits = CameraLimits { bounds, ..*transform.state().limits() };
    transform.set_limits(limits).unwrap();
}

/// The identity places the center in its square, where tile 1/1/0 spans
/// lng 0..90 and lat 0..90 and fills the view at zoom 1. The cover holds
/// the tiles that touch it too.
#[test]
fn the_identity_places_the_center_in_its_square() {
    let mut transform = transform_in(identity(), 512, 512);
    transform.jump_to(&camera(45.0, 45.0, 1.0));

    assert_eq!(ll(45.0, 45.0), center(&transform));
    let pixel = transform.lat_lng_to_screen_coordinate(&ll(45.0, 45.0));
    assert_abs_diff_eq!(256.0, pixel.x, epsilon = 1e-6);
    assert_abs_diff_eq!(256.0, pixel.y, epsilon = 1e-6);
    for (point, (latitude, longitude)) in [(sc(0.0, 0.0), (90.0, 0.0)), (sc(512.0, 512.0), (0.0, 90.0))] {
        let location = transform.screen_coordinate_to_lat_lng(&point, WrapMode::Unwrapped).unwrap();
        assert_abs_diff_eq!(latitude, location.latitude(), epsilon = 1e-6);
        assert_abs_diff_eq!(longitude, location.longitude(), epsilon = 1e-6);
    }
    let mut covered = cover(&transform, 1);
    covered.sort();
    let touching = [(1, 0, 0), (1, 0, 1), (1, 1, 0), (1, 1, 1)];
    assert_eq!(touching.map(|(z, x, y)| OverscaledTileID::from_zxy(z, x, y)).to_vec(), covered);
}

/// The identity keeps the center inside its square, past Mercator's
/// latitude limit too, and leaves the zoom where Mercator would zoom in to
/// fill the view.
#[test]
fn the_identity_keeps_the_center_in_its_square_and_the_zoom_as_asked() {
    for (size, requested, expected) in [
        (512, (0.0, 120.0, 2.0), (0.0, 90.0, 2.0)),
        (512, (88.0, 10.0, 4.0), (88.0, 10.0, 4.0)),
        (1024, (0.0, 0.0, 0.0), (0.0, 0.0, 0.0)),
    ] {
        let mut transform = transform_in(identity(), size, size);
        transform.jump_to(&camera(requested.0, requested.1, requested.2));
        assert_eq!(ll(expected.0, expected.1), center(&transform), "{requested:?}");
        assert_eq!(expected.2, transform.view().zoom(), "{requested:?}");
    }
}

#[test]
fn the_center_stays_across_a_projection_change() {
    let mut transform = transform_in(WorldMapping::default(), 512, 512);
    transform.jump_to(&camera(30.0, 40.0, 3.0));
    transform.set_projection(ViewProjection::Registered(identity()));

    assert_abs_diff_eq!(30.0, center(&transform).latitude(), epsilon = 1e-9);
    assert_abs_diff_eq!(40.0, center(&transform).longitude(), epsilon = 1e-9);

    transform.set_projection(ViewProjection::Registered(WorldMapping::default()));
    assert_abs_diff_eq!(30.0, center(&transform).latitude(), epsilon = 1e-9);
    assert_abs_diff_eq!(40.0, center(&transform).longitude(), epsilon = 1e-9);
}

#[test]
fn the_identity_keeps_the_center_inside_max_bounds() {
    let mut transform = transform_in(identity(), 512, 512);
    bounded(&mut transform, LatLngBounds::hull(ll(0.0, 0.0), ll(45.0, 45.0)));
    transform.jump_to(&camera(80.0, -60.0, 3.0));

    assert_abs_diff_eq!(45.0, center(&transform).latitude(), epsilon = 1e-9);
    assert_abs_diff_eq!(0.0, center(&transform).longitude(), epsilon = 1e-9);
}

/// In a world that doesn't wrap, a longitude a turn away from the bounds is
/// another place: an ease, as a jump does, takes a center outside them to
/// the nearer edge rather than to a copy inside them.
#[test]
fn bounds_in_a_world_that_doesnt_wrap_take_no_other_copy() {
    for ease in [false, true] {
        let wide = crs::crs("test:wide-bounds", |position| position, |position| position, [-360.0, 360.0], 720.0);
        let mut transform = transform_in(mapping(wide), 512, 512);
        bounded(&mut transform, LatLngBounds::hull(ll(0.0, -300.0), ll(45.0, 0.0)));
        transform.jump_to(&camera(20.0, -150.0, 3.0));
        if ease {
            transform.ease_to(&camera(20.0, 100.0, 3.0), &AnimationOptions::default());
        } else {
            transform.jump_to(&camera(20.0, 100.0, 3.0));
        }
        assert_abs_diff_eq!(0.0, center(&transform).longitude(), epsilon = 1e-9);
    }
}

#[test]
fn max_bounds_without_a_place_in_the_square_keep_the_center_anywhere_in_it() {
    // The identity, with no place for a location south of the equator.
    let north = crs::crs(
        "test:north",
        |[lng, lat]| if lat < 0.0 { [f64::NAN; 2] } else { [lng, lat] },
        |position| position,
        [-90.0, 90.0],
        180.0,
    );
    let mut transform = transform_in(mapping(north), 512, 512);
    bounded(&mut transform, LatLngBounds::hull(ll(-60.0, -30.0), ll(-30.0, 30.0)));
    transform.jump_to(&camera(45.0, 45.0, 2.0));

    assert!(transform.view().x().is_finite() && transform.view().y().is_finite());
    assert_abs_diff_eq!(45.0, center(&transform).latitude(), epsilon = 1e-9);
    assert_abs_diff_eq!(45.0, center(&transform).longitude(), epsilon = 1e-9);
}

/// The identity, which counts its batches behind a lock, so that it isn't
/// unwind safe.
struct CountingIdentity {
    batches: Arc<Mutex<u64>>,
}

impl CrsConverter for CountingIdentity {
    fn forward(&self, coords: &[CrsLatLng], positions: &mut [CrsPoint]) {
        *self.batches.lock() += 1;
        for (pos, coord) in positions.iter_mut().zip(coords) {
            *pos = CrsPoint::new(coord.longitude, coord.latitude);
        }
    }

    fn inverse(&self, positions: &[CrsPoint], coords: &mut [CrsLatLng]) {
        *self.batches.lock() += 1;
        for (coord, pos) in coords.iter_mut().zip(positions) {
            *coord = CrsLatLng::new(pos.y, pos.x);
        }
    }
}

#[test]
fn a_converter_that_isnt_unwind_safe_places_the_center() {
    let batches = Arc::new(Mutex::new(0));
    let counting = Crs::new(
        "test:counting",
        Box::new(CountingIdentity { batches: Arc::clone(&batches) }),
        TileMatrixSet::new(CrsPoint::new(-90.0, 90.0), 180.0),
        [-90.0, 90.0],
    );
    let mut transform = transform_in(mapping(counting), 512, 512);
    transform.jump_to(&camera(45.0, 45.0, 1.0));

    assert_abs_diff_eq!(45.0, center(&transform).latitude(), epsilon = 1e-9);
    assert_abs_diff_eq!(45.0, center(&transform).longitude(), epsilon = 1e-9);
    assert!(*batches.lock() > 0);
}

#[test]
fn the_identity_covers_its_square_without_world_copies() {
    let mut transform = transform_in(identity(), 1024, 1024);
    transform.jump_to(&camera(0.0, 0.0, 0.0));

    // The view is twice as wide as the square: Mercator would add the world
    // copies on both sides.
    assert_eq!(vec![OverscaledTileID::from_zxy(0, 0, 0)], cover(&transform, 0));
}

// The cover over terrain sorts its tiles by their distance from the center.
#[test]
fn the_cover_over_terrain_is_nearest_first_to_a_center_without_a_location_of_its_own() {
    let mut transform = transform_in(mapping(crs::disc("test:disc")), 512, 512);
    // 72 N, 72 W is the place 0.1, 0.1 of the square, outside the disc where
    // the inverse has answers: its location is the nearest answer, on the
    // disc's edge at 0.146, 0.146.
    transform.jump_to(&camera(72.0, -72.0, 3.0));

    // The view sees four tiles, the first the one under the center, as at a
    // center with a location of its own.
    let parameters = TileCoverParameters::new(transform.view().clone());
    let cover = terrain_tile_cover(&parameters, 3, Range::new(0, 22), None, &ElevationRanges::default());
    assert_eq!(4, cover.len(), "{cover:?}");
    assert_eq!(OverscaledTileID::from_zxy(3, 0, 0), cover[0]);
    assert_eq!(OverscaledTileID::from_zxy(3, 1, 1), cover[3]);
}

#[test]
fn a_flight_goes_past_the_antimeridian_without_wrapping() {
    let wide = crs::crs("test:wide", |position| position, |position| position, [-360.0, 360.0], 720.0);
    let mut transform = transform_in(mapping(wide), 512, 512);
    transform.jump_to(&camera(0.0, 170.0, 4.0));

    let start = crate::tests::hold_clock(&transform.frame_clock());
    let target = CameraOptions { center: Some(ll(0.0, 200.0)), ..CameraOptions::default() };
    transform.fly_to(&target, &AnimationOptions::new(Duration::from_secs(1)), false);
    transform.update_transitions(Some(start + Duration::from_millis(500)));
    // Halfway, eastward: a wrapping world would have taken the target as
    // -160 and gone the other way around.
    assert!(center(&transform).longitude() > 170.0, "{:?}", center(&transform));
    transform.update_transitions(Some(start + Duration::from_secs(1)));
    assert_abs_diff_eq!(200.0, center(&transform).longitude(), epsilon = 1e-9);
}

#[test]
fn a_center_inside_the_max_bounds_of_a_polar_cap_stays() {
    let mut transform = transform_in(mapping(crs::north_polar_stereographic("test:polar-cap")), 512, 512);
    bounded(&mut transform, LatLngBounds::hull(ll(60.0, -180.0), ll(90.0, 180.0)));
    transform.jump_to(&camera(70.0, 45.0, 3.0));

    // The corners of the cap are the pole and a point on its edge; the cap's
    // world box keeps the center where it is.
    assert_abs_diff_eq!(70.0, center(&transform).latitude(), epsilon = 1e-6);
    assert_abs_diff_eq!(45.0, center(&transform).longitude(), epsilon = 1e-6);
}

#[test]
fn the_cover_stays_as_the_center_crosses_the_antimeridian() {
    let mut transform = transform_in(mapping(crs::polar_stereographic("test:polar-antimeridian")), 512, 512);
    let mut cover_at = |lat: f64, lng: f64| {
        transform.jump_to(&camera(lat, lng, 2.0));
        let mut tiles = cover(&transform, 2);
        tiles.sort();
        tiles
    };

    // The world doesn't wrap, so 179.9 E and 179.9 W at 72 N are a few
    // hundred meters apart and see the same four tiles.
    let east = cover_at(72.0, 179.9);
    assert_eq!(4, east.len());
    assert_eq!(east, cover_at(72.0, -179.9));
}

#[test]
fn the_view_stays_inside_a_polar_cap_in_screen_mode() {
    let mut transform = transform_in(mapping(crs::north_polar_stereographic("test:polar-screen")), 512, 512);
    let cap = LatLngBounds::hull(ll(60.0, -180.0), ll(90.0, 180.0));
    bounded(&mut transform, cap);
    transform.set_constrain_mode(ConstrainMode::Screen);
    transform.ease_to(&camera(61.0, 0.0, 3.0), &AnimationOptions::default());

    // At 61 N the bottom of the view would reach past the cap's world box, so
    // the center moves toward the pole until the bottom of the view is on the
    // box's edge.
    assert!(center(&transform).latitude() > 61.0, "{:?}", center(&transform));
    assert_abs_diff_eq!(0.0, center(&transform).longitude(), epsilon = 1e-6);
    let world = transform.view().world();
    let world_box = world.lng_lat_box_to_world_box(&cap);
    let bottom = transform.screen_coordinate_to_lat_lng(&sc(256.0, 512.0), WrapMode::Unwrapped).unwrap();
    assert_abs_diff_eq!(world_box.max.y, world.world_from_lat_lng(&bottom).y, epsilon = 1e-6);
}

/// The free camera position, in the world square of `transform`'s
/// projection, of `location` at `altitude` meters.
fn world_position(transform: &Transform, location: LatLng, altitude: f64) -> glam::DVec3 {
    let world = transform.view().world();
    let place = world.world_from_lat_lng(&location);
    glam::DVec3::new(place.x, place.y, altitude / world.height_meters_per_world_unit(&location))
}

/// The location and the altitude in meters of the free camera position
/// `position` in the world square of `transform`'s projection.
fn location_at(transform: &Transform, position: glam::DVec3) -> (LatLng, f64) {
    let world = transform.view().world();
    let place = mln_style::geometry::Point::new(position.x, position.y);
    let location = world.lat_lng_from_world(&place).unwrap();
    (location, position.z * world.height_meters_per_world_unit(&location))
}

// A free camera's position on a map in a registered projection is in the
// projection's world square, its height in the projection's meters per world
// unit: a camera placed at a lat/lng and an altitude there sets the center,
// zoom and angles that put it there, and each view's camera converts back to
// the view.
#[test]
fn a_free_camera_in_a_registered_projection_is_in_its_world_square() {
    let mut transform = transform_in(mapping(crs::polar_stereographic("test:polar")), 256, 256);
    transform.jump_to(&CameraOptions { bearing: Some(30.0), pitch: Some(40.0), ..CameraOptions::default() });
    let placed = crate::camera::FreeCameraOptions {
        position: Some(world_position(&transform, ll(75.0, 20.0), 600_000.0)),
        orientation: transform.view().free_camera_options().orientation,
    };
    transform.set_free_camera_options(&placed);
    let camera_options = transform.camera_options(None);
    assert_abs_diff_eq!(73.931_949_836_939_65, center(&transform).latitude(), epsilon = 1e-9);
    assert_abs_diff_eq!(36.691_498_217_875_11, center(&transform).longitude(), epsilon = 1e-9);
    assert_abs_diff_eq!(3.005_859_525_185_552, transform.view().zoom(), epsilon = 1e-9);
    assert_abs_diff_eq!(30.0, camera_options.bearing.unwrap(), epsilon = 1e-9);
    assert_abs_diff_eq!(40.0, camera_options.pitch.unwrap(), epsilon = 1e-9);
    let (location, altitude) = location_at(&transform, transform.view().free_camera_options().position.unwrap());
    assert_abs_diff_eq!(75.0, location.latitude(), epsilon = 1e-9);
    assert_abs_diff_eq!(20.0, location.longitude(), epsilon = 1e-9);
    assert_relative_eq!(600_000.0, altitude, max_relative = 1e-9);

    // Each view's camera, and the center back from it.
    let views = [
        (
            camera(75.0, 20.0, 5.0),
            30.0,
            40.0,
            (ll(75.055_752_438_524_25, 15.550_080_695_737_407), 150_610.465_872_736_04),
            ll(75.0, 19.999_999_999_999_986),
        ),
        (
            camera(88.0, 100.0, 6.0),
            -60.0,
            50.0,
            (ll(87.825_283_649_943_29, 81.368_661_280_613_5), 63_188.593_182_625_57),
            ll(88.0, 99.999_999_999_999_94),
        ),
        (camera(90.0, 0.0, 3.0), 0.0, 0.0, (ll(90.0, 135.0), 786_432.0), ll(90.0, 135.0)),
    ];
    for (view, bearing, pitch, (location, altitude), center_from_camera) in views {
        let view = CameraOptions { bearing: Some(bearing), pitch: Some(pitch), ..view };
        transform.jump_to(&view);
        let free_camera = transform.view().free_camera_options();
        let position = free_camera.position.unwrap();
        assert_relative_eq!(world_position(&transform, location, altitude), position, max_relative = 1e-9);

        transform.jump_to(&CameraOptions { bearing: Some(0.0), pitch: Some(0.0), ..camera(70.0, -45.0, 2.0) });
        transform.set_free_camera_options(&free_camera);
        let back = transform.camera_options(None);
        assert_abs_diff_eq!(center_from_camera.latitude(), center(&transform).latitude(), epsilon = 1e-9);
        assert_abs_diff_eq!(center_from_camera.longitude(), center(&transform).longitude(), epsilon = 1e-9);
        assert_abs_diff_eq!(view.zoom.unwrap(), transform.view().zoom(), epsilon = 1e-9);
        assert_abs_diff_eq!(bearing, back.bearing.unwrap(), epsilon = 1e-9);
        assert_abs_diff_eq!(pitch, back.pitch.unwrap(), epsilon = 1e-9);
        let again = transform.view().free_camera_options();
        assert_relative_eq!(position, again.position.unwrap(), max_relative = 1e-9);
        assert_abs_diff_eq!(free_camera.orientation.unwrap(), again.orientation.unwrap(), epsilon = 1e-9);
    }
}

// An unpitched free camera stands over the center's location.
#[test]
fn the_identity_puts_an_unpitched_free_camera_above_the_center() {
    let mut transform = transform_in(identity(), 512, 512);
    transform.jump_to(&camera(20.0, 10.0, 3.0));

    let (under, _) = location_at(&transform, transform.view().free_camera_options().position.unwrap());
    assert_abs_diff_eq!(20.0, under.latitude(), epsilon = 1e-9);
    assert_abs_diff_eq!(10.0, under.longitude(), epsilon = 1e-9);
}

#[test]
fn unwrapped_visible_bounds_keep_world_copies_on_wrapping_registered_projection() {
    use mln_style::crs::{CrsBounds, CrsPoint};

    let mut crs = crs::crs("test:4326-bounds", |p| p, |p| p, [-180.0, 90.0], 360.0);
    crs.valid_bounds = CrsBounds::new(CrsPoint::new(-180.0, -90.0), CrsPoint::new(180.0, 90.0));
    crs.wraps = true;

    // 768px wide at zoom 0 is 1.5 worlds wide, spanning -270°..+270° around 0°.
    let mut transform = transform_in(mapping(crs), 768, 256);
    transform.jump_to(&camera(0.0, 0.0, 0.0));
    let bounds = crate::camera::fit::lat_lng_bounds_for_transform(&transform, true).unwrap();
    assert_abs_diff_eq!(bounds.west(), -270.0, epsilon = 1e-4);
    assert_abs_diff_eq!(bounds.east(), 270.0, epsilon = 1e-4);
}
