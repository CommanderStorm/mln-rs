//! `EPSG:4326`: equirectangular (Plate Carrée) world projection with
//! horizontal wrapping and rectangular `valid_bounds` (`[-180°, -90°]..[180°, 90°]`)
//! inside a `360° × 360°` zoom-0 tile square.

use std::f64::consts::TAU;

use mln_plugin::{CrsBounds, CrsPoint, LatLng, MEAN_EARTH_RADIUS_M, ProjectionDesc, ProjectionPlugin, TileMatrixSet};

/// Style `projection.type` name for [`Epsg4326Plugin`].
pub const EPSG_4326_NAME: &str = "EPSG:4326";

/// Equatorial meters per degree on a sphere of radius [`MEAN_EARTH_RADIUS_M`].
const METERS_PER_DEGREE: f64 = TAU * MEAN_EARTH_RADIUS_M / 360.0;

/// Equirectangular / Plate Carrée (`EPSG:4326`) projection plugin.
///
/// Tile `0/0/0` has `origin = (-180°, 90°)` and `extent_at_zoom0 = 360°`.
/// `valid_bounds` restricts tile coverage and camera clamping to the top half
/// (`[-180°, -90°]..[180°, 90°]`), matching standard two-tile zoom-1
/// (`1/0/0` = western hemisphere, `1/1/0` = eastern hemisphere) EPSG:4326
/// grids while keeping horizontal world wrapping enabled.
#[derive(Clone, Copy, Debug, Default)]
pub struct Epsg4326Plugin;

impl Epsg4326Plugin {
    /// Creates an `EPSG:4326` projection registered under [`EPSG_4326_NAME`].
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl ProjectionPlugin for Epsg4326Plugin {
    fn desc(&self) -> ProjectionDesc<'_> {
        ProjectionDesc::new(EPSG_4326_NAME, TileMatrixSet::new(CrsPoint::new(-180.0, 90.0), 360.0), [-90.0, 90.0])
            .valid_bounds(CrsBounds::new(CrsPoint::new(-180.0, -90.0), CrsPoint::new(180.0, 90.0)))
            .meters_per_unit(METERS_PER_DEGREE)
            .wraps(true)
    }

    fn forward(&self, coord: LatLng) -> Option<CrsPoint> {
        if !coord.is_finite() || !(-90.0..=90.0).contains(&coord.latitude) {
            return None;
        }
        Some(CrsPoint::new(coord.longitude, coord.latitude))
    }

    fn inverse(&self, point: CrsPoint) -> Option<LatLng> {
        if !point.is_finite() || !(-90.0..=90.0).contains(&point.y) {
            return None;
        }
        Some(LatLng::new(point.y, point.x))
    }
}
