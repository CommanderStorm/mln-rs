//! Planar coordinate reference systems that a map can draw in: an app
//! registers each with its registry, and a style's `projection.type` names
//! one. A [`WorldMapping`] maps geographic coordinates to and from the world
//! square that a map draws in: Web Mercator's, or a registered projection's.

mod mapping;
mod world;

use std::f64::consts::PI;
use std::fmt;

pub use mapping::{BoxSamples, WorldBox};
pub use world::{MERCATOR, WorldMapping};

use crate::constants::EARTH_RADIUS_M;
use crate::expression::functions::RegisterError;
use crate::geo::LatLng;
use crate::geometry::Point;
use crate::projection::is_namespaced_projection_name;

/// The earth's mean radius in meters (IUGG), used by [`DistanceMetric::EARTH`].
pub const MEAN_EARTH_RADIUS_M: f64 = 6_371_008.8;

/// A 2D point in a coordinate reference system's planar coordinates.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CrsPoint {
    pub x: f64,
    pub y: f64,
}

impl CrsPoint {
    /// Sentinel value indicating a position outside the projection's domain.
    pub const INVALID: Self = Self { x: f64::NAN, y: f64::NAN };

    #[must_use]
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    #[must_use]
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }
}

/// A geographic coordinate in degrees (`latitude`, `longitude`) passed to or
/// returned from a [`CrsConverter`]. May hold [`CrsLatLng::INVALID`] (`NaN`)
/// when a CRS point lies outside the projection's domain.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CrsLatLng {
    pub latitude: f64,
    pub longitude: f64,
}

impl CrsLatLng {
    /// Sentinel value indicating no geographic location exists at a CRS point.
    pub const INVALID: Self = Self { latitude: f64::NAN, longitude: f64::NAN };

    #[must_use]
    pub const fn new(latitude: f64, longitude: f64) -> Self {
        Self { latitude, longitude }
    }

    #[must_use]
    pub fn is_finite(self) -> bool {
        self.latitude.is_finite() && self.longitude.is_finite()
    }
}

impl From<LatLng> for CrsLatLng {
    fn from(value: LatLng) -> Self {
        Self::new(value.latitude(), value.longitude())
    }
}

/// An axis-aligned rectangle in CRS coordinates (`min.x < max.x`, `min.y < max.y`,
/// with `y` growing north/up).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CrsBounds {
    pub min: CrsPoint,
    pub max: CrsPoint,
}

impl CrsBounds {
    #[must_use]
    pub const fn new(min: CrsPoint, max: CrsPoint) -> Self {
        Self { min, max }
    }

    #[must_use]
    pub fn is_valid(self) -> bool {
        self.min.is_finite() && self.max.is_finite() && self.min.x < self.max.x && self.min.y < self.max.y
    }
}

/// How ground distances (such as meters per pixel) are measured in a CRS.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DistanceMetric {
    /// Great-circle distance on a sphere of radius `radius_m` (in meters)
    /// between geographic coordinates.
    Spherical { radius_m: f64 },
    /// Flat Euclidean distance in CRS coordinates multiplied by
    /// [`Crs::meters_per_unit`]. Suitable for indoor floor plans, CAD, or
    /// non-geographic planar maps.
    Planar,
}

impl DistanceMetric {
    /// Earth's mean spherical radius ([`MEAN_EARTH_RADIUS_M`]).
    pub const EARTH: Self = Self::Spherical { radius_m: MEAN_EARTH_RADIUS_M };
}

impl Default for DistanceMetric {
    fn default() -> Self {
        Self::EARTH
    }
}

/// Converts positions between WGS84 geographic coordinates and a coordinate
/// reference system's planar coordinates, a batch at a time. A position that
/// has no answer comes out as [`CrsPoint::INVALID`] / [`CrsLatLng::INVALID`]
/// (`NaN`). The map calls it concurrently from any thread.
pub trait CrsConverter: Send + Sync {
    /// Converts each geographic coordinate in `coords` to CRS coordinates in
    /// `out`, which has the same length.
    fn forward(&self, coords: &[CrsLatLng], out: &mut [CrsPoint]);

    /// Converts each CRS point in `points` to geographic coordinates in `out`,
    /// which has the same length.
    fn inverse(&self, points: &[CrsPoint], out: &mut [CrsLatLng]);
}

/// The square, power-of-two quad tile grid over a coordinate reference
/// system's plane (an OGC Two Dimensional Tile Matrix Set quadtree): tile
/// 0/0/0 is the square of side `extent_at_zoom0` whose top-left corner is
/// `origin` (`min_x`, `max_y`), and each zoom level splits every tile into
/// four.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TileMatrixSet {
    /// The CRS coordinates of the top-left corner of tile 0/0/0 (`min_x`,
    /// `max_y`).
    pub origin: CrsPoint,
    /// The side of tile 0/0/0, in the CRS's units (`> 0`).
    pub extent_at_zoom0: f64,
}

impl TileMatrixSet {
    /// Web Mercator's grid (`EPSG:3857` meters), used by `mercator`, `globe`,
    /// and `vertical-perspective`: tile 0/0/0 spans half the equator each way
    /// from the origin.
    pub const WEB_MERCATOR: TileMatrixSet = TileMatrixSet {
        origin: CrsPoint::new(-PI * EARTH_RADIUS_M, PI * EARTH_RADIUS_M),
        extent_at_zoom0: 2.0 * PI * EARTH_RADIUS_M,
    };

    #[must_use]
    pub const fn new(origin: CrsPoint, extent_at_zoom0: f64) -> Self {
        Self { origin, extent_at_zoom0 }
    }

    /// The full CRS bounds covered by tile `0/0/0`.
    #[must_use]
    pub fn full_bounds(&self) -> CrsBounds {
        CrsBounds::new(
            CrsPoint::new(self.origin.x, self.origin.y - self.extent_at_zoom0),
            CrsPoint::new(self.origin.x + self.extent_at_zoom0, self.origin.y),
        )
    }

    /// The CRS bounds covered by XYZ tile `(z, x, y)` (where `y = 0` is the
    /// northernmost row).
    #[must_use]
    pub fn tile_bounds(&self, z: u8, x: u32, y: u32) -> CrsBounds {
        let tiles = 2.0f64.powi(i32::from(z));
        let tile_extent = self.extent_at_zoom0 / tiles;
        let min_x = self.origin.x + f64::from(x) * tile_extent;
        let max_x = min_x + tile_extent;
        let max_y = self.origin.y - f64::from(y) * tile_extent;
        let min_y = max_y - tile_extent;
        CrsBounds::new(CrsPoint::new(min_x, min_y), CrsPoint::new(max_x, max_y))
    }

    /// Converts CRS bounds inside tile `0/0/0` to normalized `[0, 1]` world
    /// square coordinates (with `y` growing down).
    #[must_use]
    pub(crate) fn world_box_from_crs_bounds(&self, bounds: CrsBounds) -> WorldBox {
        let extent = self.extent_at_zoom0;
        let min_x = ((bounds.min.x - self.origin.x) / extent).clamp(0.0, 1.0);
        let max_x = ((bounds.max.x - self.origin.x) / extent).clamp(0.0, 1.0);
        let min_y = ((self.origin.y - bounds.max.y) / extent).clamp(0.0, 1.0);
        let max_y = ((self.origin.y - bounds.min.y) / extent).clamp(0.0, 1.0);
        WorldBox { min: Point::new(min_x, min_y), max: Point::new(max_x, max_y) }
    }
}

/// A planar coordinate reference system and the tile grid over it, which a
/// map draws in when its style's `projection.type` names it. Every tiled
/// source of the map is taken to be cut in that grid, and its tiles draw as
/// they are.
pub struct Crs {
    /// The namespaced name that `projection.type` gives, such as `EPSG:2193`
    /// or `org.maplibre.planar`. Bare names without a colon or dot are
    /// reserved for built-in style-spec projections.
    pub name: String,
    pub converter: Box<dyn CrsConverter>,
    pub tile_matrix_set: TileMatrixSet,
    /// Valid rectangle inside tile `0/0/0` in CRS coordinates. Tile cover
    /// skips tiles outside this box, camera constraints stay inside it, and
    /// out-of-domain inverse queries clamp to it first.
    pub valid_bounds: CrsBounds,
    /// `[south, north]` latitude clipping range in degrees (`-90 <= south <
    /// north <= 90`) used when reprojecting GeoJSON lines and polygons.
    pub latitude_range: [f64; 2],
    /// Meters per CRS unit (`1.0` for meter-based CRSs, `0.3048` for
    /// international feet, etc.). Scales heights (terrain, extrusions,
    /// hillshade, camera altitude) and planar distances.
    pub meters_per_unit: f64,
    /// Whether the world repeats horizontally across world copies and wraps
    /// longitudes across ±180°. When `true`, `valid_bounds` must span the full
    /// horizontal width of `tile_matrix_set`.
    pub wraps: bool,
    /// How ground distances (e.g. meters per pixel) are measured.
    pub distance_metric: DistanceMetric,
}

impl Crs {
    /// Creates a CRS with the full zoom-0 square as `valid_bounds`,
    /// `meters_per_unit = 1.0`, `wraps = false`, and [`DistanceMetric::EARTH`].
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        converter: Box<dyn CrsConverter>,
        tile_matrix_set: TileMatrixSet,
        latitude_range: [f64; 2],
    ) -> Self {
        let valid_bounds = tile_matrix_set.full_bounds();
        Self {
            name: name.into(),
            converter,
            tile_matrix_set,
            valid_bounds,
            latitude_range,
            meters_per_unit: 1.0,
            wraps: false,
            distance_metric: DistanceMetric::EARTH,
        }
    }

    /// Validates this CRS's custom namespaced name, tile matrix set, bounds,
    /// latitude range, units, and distance metric.
    pub fn validate(&self) -> Result<(), RegisterError> {
        if !is_namespaced_projection_name(&self.name) {
            return Err(RegisterError::ProjectionName(self.name.clone()));
        }
        let invalid = |reason: &str| RegisterError::InvalidProjection(self.name.clone(), reason.to_owned());
        let TileMatrixSet { origin, extent_at_zoom0: extent } = self.tile_matrix_set;
        if !origin.is_finite() || !extent.is_finite() || extent <= 0.0 {
            return Err(invalid("tile matrix set needs a finite origin and a positive, finite extent"));
        }
        if !self.valid_bounds.is_valid() {
            return Err(invalid("valid_bounds must be finite with min.x < max.x and min.y < max.y"));
        }
        let full = self.tile_matrix_set.full_bounds();
        let tol = 1e-9 * extent;
        if self.valid_bounds.min.x < full.min.x - tol
            || self.valid_bounds.max.x > full.max.x + tol
            || self.valid_bounds.min.y < full.min.y - tol
            || self.valid_bounds.max.y > full.max.y + tol
        {
            return Err(invalid("valid_bounds must lie within the zoom 0 tile matrix set square"));
        }
        if self.wraps
            && ((self.valid_bounds.min.x - full.min.x).abs() > tol
                || (self.valid_bounds.max.x - full.max.x).abs() > tol)
        {
            return Err(invalid("a wrapping projection's valid_bounds must span the full horizontal extent"));
        }
        let [south, north] = self.latitude_range;
        if !(-90.0..=90.0).contains(&south) || !(-90.0..=90.0).contains(&north) || south >= north {
            return Err(invalid("latitude_range must be finite [south, north] within [-90, 90] with south < north"));
        }
        if !self.meters_per_unit.is_finite() || self.meters_per_unit <= 0.0 {
            return Err(invalid("meters_per_unit must be positive and finite"));
        }
        if let DistanceMetric::Spherical { radius_m } = self.distance_metric
            && (!radius_m.is_finite() || radius_m <= 0.0)
        {
            return Err(invalid("spherical distance metric radius_m must be positive and finite"));
        }
        Ok(())
    }

    /// The built-in identity projection (`"identity"`): longitude and latitude
    /// in degrees pass straight through onto a `180° × 180°` zoom-0 tile
    /// square centered on `(0°, 0°)`.
    #[must_use]
    pub fn identity() -> Crs {
        Crs::new(
            crate::projection::IDENTITY_PROJECTION_NAME,
            Box::new(IdentityConverter),
            TileMatrixSet::new(CrsPoint::new(-90.0, 90.0), 180.0),
            [-90.0, 90.0],
        )
    }
}

struct IdentityConverter;

impl CrsConverter for IdentityConverter {
    fn forward(&self, coords: &[CrsLatLng], out: &mut [CrsPoint]) {
        for (point, coord) in out.iter_mut().zip(coords) {
            *point = CrsPoint::new(coord.longitude, coord.latitude);
        }
    }

    fn inverse(&self, points: &[CrsPoint], out: &mut [CrsLatLng]) {
        for (coord, point) in out.iter_mut().zip(points) {
            *coord = CrsLatLng::new(point.y, point.x);
        }
    }
}

impl fmt::Debug for Crs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Crs")
            .field("name", &self.name)
            .field("tile_matrix_set", &self.tile_matrix_set)
            .field("valid_bounds", &self.valid_bounds)
            .field("latitude_range", &self.latitude_range)
            .field("meters_per_unit", &self.meters_per_unit)
            .field("wraps", &self.wraps)
            .field("distance_metric", &self.distance_metric)
            .finish_non_exhaustive()
    }
}
