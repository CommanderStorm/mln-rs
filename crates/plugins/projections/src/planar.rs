//! `org.maplibre.planar`: flat Cartesian coordinate plane for indoor floor
//! plans, CAD drawings, and non-Earth maps.

use mln_plugin::{CrsBounds, CrsPoint, DistanceMetric, LatLng, ProjectionDesc, ProjectionPlugin, TileMatrixSet};

/// Default style `projection.type` name for [`PlanarPlugin`].
pub const PLANAR_NAME: &str = "org.maplibre.planar";

/// Flat Euclidean coordinate system for indoor floor plans, CAD drawings, or
/// non-Earth maps.
///
/// The valid plane covers `bounds` (`[min_x, max_x] × [min_y, max_y]`) inside
/// a square tile `0/0/0` whose side is `max(width, height)` anchored at the
/// top-left corner `(min_x, max_y)`. Ground distances and height scaling use
/// [`DistanceMetric::Planar`] and the configured `meters_per_unit`.
///
/// Because MapLibre camera and GeoJSON APIs carry coordinates as WGS 84
/// [`LatLng`], `PlanarPlugin` maps the plane linearly around `bounds`'s center
/// onto `[-45°, 45°]` along the longer axis (with 1:1 aspect ratio), so every
/// point inside `bounds` (and up to 2× outside) has an exact, invertible
/// `LatLng` representation. Use [`ProjectionPlugin::inverse`] and
/// [`ProjectionPlugin::forward`] to convert floor-plan coordinates when setting
/// camera targets or building GeoJSON features.
#[derive(Clone, Debug)]
pub struct PlanarPlugin {
    name: String,
    bounds: CrsBounds,
    extent: f64,
    center: CrsPoint,
    degrees_per_unit: f64,
    meters_per_unit: f64,
}

impl PlanarPlugin {
    /// Creates a flat planar projection over `[0, width] × [0, height]` in
    /// meters, registered under [`PLANAR_NAME`] (`"org.maplibre.planar"`).
    #[must_use]
    pub fn new(width: f64, height: f64) -> Self {
        Self::with_bounds(CrsBounds::new(CrsPoint::new(0.0, 0.0), CrsPoint::new(width, height)))
    }

    /// Creates a flat planar projection over `bounds`, registered under
    /// [`PLANAR_NAME`]. Call [`Self::name`] to override the registered name.
    #[must_use]
    pub fn with_bounds(bounds: CrsBounds) -> Self {
        let extent = (bounds.max.x - bounds.min.x).max(bounds.max.y - bounds.min.y);
        let center =
            CrsPoint::new(f64::midpoint(bounds.min.x, bounds.max.x), f64::midpoint(bounds.min.y, bounds.max.y));
        Self {
            name: PLANAR_NAME.to_owned(),
            bounds,
            extent,
            center,
            degrees_per_unit: 90.0 / extent,
            meters_per_unit: 1.0,
        }
    }

    /// Sets the registered projection name (must contain `:` or `.`).
    #[must_use]
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// Sets the length of one CRS unit in meters (default `1.0`; e.g. `0.3048`
    /// for international feet).
    #[must_use]
    pub const fn meters_per_unit(mut self, meters_per_unit: f64) -> Self {
        self.meters_per_unit = meters_per_unit;
        self
    }
}

impl ProjectionPlugin for PlanarPlugin {
    fn desc(&self) -> ProjectionDesc<'_> {
        ProjectionDesc::new(
            &self.name,
            TileMatrixSet::new(CrsPoint::new(self.bounds.min.x, self.bounds.max.y), self.extent),
            [-90.0, 90.0],
        )
        .valid_bounds(self.bounds)
        .meters_per_unit(self.meters_per_unit)
        .distance_metric(DistanceMetric::Planar)
    }

    fn forward(&self, coord: LatLng) -> Option<CrsPoint> {
        if !coord.is_finite() {
            return None;
        }
        Some(CrsPoint::new(
            self.center.x + coord.longitude / self.degrees_per_unit,
            self.center.y + coord.latitude / self.degrees_per_unit,
        ))
    }

    fn inverse(&self, point: CrsPoint) -> Option<LatLng> {
        if !point.is_finite() {
            return None;
        }
        let latitude = (point.y - self.center.y) * self.degrees_per_unit;
        let longitude = (point.x - self.center.x) * self.degrees_per_unit;
        if (-90.0..=90.0).contains(&latitude) && (-180.0..=180.0).contains(&longitude) {
            Some(LatLng::new(latitude, longitude))
        } else {
            None
        }
    }
}
