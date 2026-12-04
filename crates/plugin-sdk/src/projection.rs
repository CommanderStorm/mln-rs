//! Host-agnostic custom planar CRS projection plugin API ([`ProjectionPlugin`]).
//!
//! Implement [`ProjectionPlugin`] to define a custom planar coordinate
//! reference system and quadtree tile grid that can be registered either
//! directly in-process via `mln_engine::RegistryBuilder::add_projection_plugin`
//! (native and Wasm) or over the MapLibre Native C Plugin ABI via
//! `mln_plugin_c::RegistryBuilder::register_projection`.

use crate::types::LatLng;

/// Earth's mean radius in meters (IUGG), used by [`DistanceMetric::EARTH`].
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

/// Square power-of-two quadtree tile grid over a CRS plane: tile `0/0/0` has
/// top-left corner `origin` (`min_x`, `max_y`) and side length
/// `extent_at_zoom0` in CRS units, and each zoom level splits every tile into
/// four.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TileMatrixSet {
    /// Top-left corner of tile `0/0/0` (`min_x`, `max_y`) in CRS units.
    pub origin: CrsPoint,
    /// Side length of tile `0/0/0` in CRS units (`> 0`).
    pub extent_at_zoom0: f64,
}

impl TileMatrixSet {
    #[must_use]
    pub const fn new(origin: CrsPoint, extent_at_zoom0: f64) -> Self {
        Self { origin, extent_at_zoom0 }
    }

    /// Full CRS bounds of tile `0/0/0`.
    #[must_use]
    pub fn full_bounds(self) -> CrsBounds {
        CrsBounds::new(
            CrsPoint::new(self.origin.x, self.origin.y - self.extent_at_zoom0),
            CrsPoint::new(self.origin.x + self.extent_at_zoom0, self.origin.y),
        )
    }

    /// CRS bounds of XYZ tile `(z, x, y)` (where `y = 0` is the northernmost row).
    #[must_use]
    pub fn tile_bounds(self, z: u8, x: u32, y: u32) -> CrsBounds {
        let tiles = 2.0f64.powi(i32::from(z));
        let tile_extent = self.extent_at_zoom0 / tiles;
        let min_x = self.origin.x + f64::from(x) * tile_extent;
        let max_x = min_x + tile_extent;
        let max_y = self.origin.y - f64::from(y) * tile_extent;
        let min_y = max_y - tile_extent;
        CrsBounds::new(CrsPoint::new(min_x, min_y), CrsPoint::new(max_x, max_y))
    }
}

/// How ground distances (such as meters per pixel) are measured in a CRS.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DistanceMetric {
    /// Great-circle distance on a sphere of radius `radius_m` (meters).
    Spherical { radius_m: f64 },
    /// Flat Euclidean distance in CRS coordinates scaled by `meters_per_unit`.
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

/// Static configuration of a [`ProjectionPlugin`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProjectionDesc<'a> {
    /// Namespaced name as written in style JSON `projection.type` (must contain
    /// `:` or `.`, such as `"EPSG:3413"` or `"org.maplibre.planar"`).
    pub name: &'a str,
    pub tile_matrix_set: TileMatrixSet,
    /// Valid rectangle inside tile `0/0/0` in CRS coordinates. Tile cover skips
    /// tiles outside this rectangle, camera constraints stay inside it, and
    /// out-of-domain inverse lookups clamp to it first.
    pub valid_bounds: CrsBounds,
    /// `[south, north]` latitude clipping range in degrees (`-90 <= south <
    /// north <= 90`) used when reprojecting GeoJSON lines and polygons.
    pub latitude_range: [f64; 2],
    /// Meters per CRS unit (`1.0` for meter-based CRSs, `0.3048` for
    /// international feet, etc.).
    pub meters_per_unit: f64,
    /// Whether the world repeats horizontally across world copies and wraps
    /// longitudes across ±180°. When `true`, `valid_bounds` must span the full
    /// horizontal width of `tile_matrix_set`.
    pub wraps: bool,
    /// How ground distances are measured.
    pub distance_metric: DistanceMetric,
}

impl<'a> ProjectionDesc<'a> {
    /// Creates a descriptor covering the full zoom-0 square with
    /// `meters_per_unit = 1.0`, `wraps = false`, and [`DistanceMetric::EARTH`].
    #[must_use]
    pub fn new(name: &'a str, tile_matrix_set: TileMatrixSet, latitude_range: [f64; 2]) -> Self {
        Self {
            name,
            tile_matrix_set,
            valid_bounds: tile_matrix_set.full_bounds(),
            latitude_range,
            meters_per_unit: 1.0,
            wraps: false,
            distance_metric: DistanceMetric::EARTH,
        }
    }

    #[must_use]
    pub const fn valid_bounds(mut self, valid_bounds: CrsBounds) -> Self {
        self.valid_bounds = valid_bounds;
        self
    }

    #[must_use]
    pub const fn meters_per_unit(mut self, meters_per_unit: f64) -> Self {
        self.meters_per_unit = meters_per_unit;
        self
    }

    #[must_use]
    pub const fn wraps(mut self, wraps: bool) -> Self {
        self.wraps = wraps;
        self
    }

    #[must_use]
    pub const fn distance_metric(mut self, distance_metric: DistanceMetric) -> Self {
        self.distance_metric = distance_metric;
        self
    }
}

/// A custom planar coordinate reference system plugin implemented in Rust.
///
/// Implementations must be thread-safe (`Send + Sync + 'static`) because
/// coordinate conversion runs concurrently on map, render, GeoJSON, tile layout
/// worker, and snapshot projection threads.
pub trait ProjectionPlugin: Send + Sync + 'static {
    /// Returns the projection's name, tile matrix set, valid bounds, latitude
    /// clipping range, units, wrapping flag, and distance metric.
    fn desc(&self) -> ProjectionDesc<'_>;

    /// Converts a WGS84 geographic coordinate to planar CRS coordinates, or
    /// `None` if outside the projection's domain.
    fn forward(&self, coord: LatLng) -> Option<CrsPoint>;

    /// Converts planar CRS coordinates to a WGS84 geographic coordinate, or
    /// `None` if outside the projection's domain.
    fn inverse(&self, point: CrsPoint) -> Option<LatLng>;

    /// Converts a batch of WGS84 coordinates into `out` (same length). Override
    /// when wrapping a batch-oriented backend such as PROJ or SIMD kernels.
    /// Out-of-domain inputs write [`CrsPoint::INVALID`] (`NaN`).
    fn forward_batch(&self, coords: &[LatLng], out: &mut [CrsPoint]) {
        for (dst, &src) in out.iter_mut().zip(coords) {
            *dst = self.forward(src).unwrap_or(CrsPoint::INVALID);
        }
    }

    /// Converts a batch of CRS points into `out` (same length). Override when
    /// wrapping a batch-oriented backend such as PROJ or SIMD kernels.
    /// Out-of-domain inputs write [`LatLng::INVALID`] (`NaN`).
    fn inverse_batch(&self, points: &[CrsPoint], out: &mut [LatLng]) {
        for (dst, &src) in out.iter_mut().zip(points) {
            *dst = self.inverse(src).unwrap_or(LatLng::INVALID);
        }
    }
}
