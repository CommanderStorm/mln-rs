use approx::{assert_abs_diff_eq, assert_ulps_eq};
use mln_style::constants::DEFAULT_MAX_ZOOM;
use mln_style::error::ErrorKind;

use super::*;

fn ll(lat: f64, lon: f64) -> LatLng {
    LatLng::new(lat, lon).unwrap()
}

/// The world's corners project to the corners of the square at any scale,
/// and come back with the latitude clamped to Mercator's limit.
#[test]
fn the_worlds_corners_project_to_the_squares_corners() {
    for scale in [1.0, 2.0f64.powf(f64::from(DEFAULT_MAX_ZOOM))] {
        let size = TILE_SIZE_D * scale;
        for (corner, (x, y), latitude) in
            [(ll(-90.0, -180.0), (0.0, size), -LATITUDE_MAX), (ll(90.0, 180.0), (size, 0.0), LATITUDE_MAX)]
        {
            let projected = Projection::project(&corner, scale);
            assert_ulps_eq!(x, projected.x);
            // A few units in the last place of the world's width.
            assert_abs_diff_eq!(y, projected.y, epsilon = 4.0 * f64::EPSILON * size);
            let back = Projection::unproject(&projected, scale, WrapMode::Unwrapped).unwrap();
            assert_ulps_eq!(latitude, back.latitude());
            assert_ulps_eq!(corner.longitude(), back.longitude());
        }
    }
}

/// A point with a NaN coordinate has no location; a wrapped one wraps
/// its longitude into the world.
#[test]
fn unprojecting_wraps_or_fails_on_nan() {
    let error = Projection::unproject(&Point::new(f64::NAN, 0.0), 1.0, WrapMode::Unwrapped).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidArgument);
    let wrapped = Projection::unproject(&Point::new(TILE_SIZE_D * 1.5, 256.0), 1.0, WrapMode::Wrapped).unwrap();
    assert_eq!(0.0, wrapped.longitude());
}

/// A location on a world `2^zoom` tiles wide, past the zoom at which a tile
/// count overflows an `i32` too.
#[test]
fn project_zoom_puts_a_location_on_a_world_of_tiles() {
    for (lat_lng, zoom, x) in [(ll(0.0, 0.0), 1, 1.0), (ll(0.0, 180.0), 32, 2f64.powi(32))] {
        assert_eq!(x, Projection::project_zoom(&lat_lng, zoom).x);
    }
}

/// Meters per pixel shrink with the zoom and the cosine of the latitude,
/// both clamped to their ranges.
#[test]
fn meters_per_pixel_follow_the_latitude_and_the_zoom() {
    for (lat, zoom, meters) in [
        (0.0, 0.0, 78_271.516_964_020_48),
        (-LATITUDE_MAX, 0.0, 6_752.228_472_944_65),
        (LATITUDE_MAX, 0.0, 6_752.228_472_944_65),
        (0.0, 20.0, 0.074_645_535_434_742_44),
        (-LATITUDE_MAX, 20.0, 0.006_439_426_873_154_306_5),
    ] {
        assert_abs_diff_eq!(meters, Projection::meters_per_pixel_at_latitude(lat, zoom), epsilon = 1e-7);
    }
    let at = Projection::meters_per_pixel_at_latitude;
    assert_ulps_eq!(at(f64::MIN, 20.0), at(f64::MAX, 20.0));
    for (zoom, clamped) in [(f64::MIN_POSITIVE, MIN_ZOOM), (f64::MIN, MIN_ZOOM), (f64::MAX, MAX_ZOOM)] {
        assert_ulps_eq!(at(0.0, clamped), at(0.0, zoom));
    }
}

/// Projected meters convert a location both ways, clamped to the world's
/// edges, and refuse NaN.
#[test]
fn projected_meters_convert_within_the_world() {
    let origin = Projection::projected_meters_for_lat_lng(&ll(0.0, 0.0));
    assert_eq!(origin.northing(), origin.easting());
    assert_eq!(ll(0.0, 0.0), Projection::lat_lng_for_projected_meters(&origin));

    for sign in [-1.0, 1.0] {
        let corner = Projection::projected_meters_for_lat_lng(&ll(sign * LATITUDE_MAX, sign * LONGITUDE_MAX));
        assert_ulps_eq!(sign * 20_037_508.342_789_274, corner.northing());
        assert_ulps_eq!(sign * 20_037_508.342_789_244, corner.easting());

        let extreme = ProjectedMeters::new(sign * f64::MAX, sign * f64::MAX).unwrap();
        let clamped = Projection::lat_lng_for_projected_meters(&extreme);
        assert_eq!(sign * LATITUDE_MAX, clamped.latitude());
        assert_eq!(sign * LONGITUDE_MAX, clamped.longitude());
    }

    assert_eq!(ProjectedMeters::new(f64::NAN, 0.0).unwrap_err(), Error::invalid_argument("northing must not be NaN"));
    assert_eq!(ProjectedMeters::new(0.0, f64::NAN).unwrap_err(), Error::invalid_argument("easting must not be NaN"));
}
