//! The world square a map draws in, which tile 0/0/0 covers and the quad tree
//! of tiles subdivides, and how geographic coordinates map to and from it:
//! Web Mercator, or the coordinate reference system of a registered projection.

use std::f64::consts::PI;
use std::sync::Arc;

use mln_wire::Wire;

use super::mapping::{BoxSamples, CrsMapping, WorldBox};
use super::{Crs, CrsLatLng, DistanceMetric, TileMatrixSet};
use crate::constants::{DEGREES_MAX, EARTH_RADIUS_M, LATITUDE_MAX, TILE_SIZE_D};
use crate::error::Error;
use crate::geo::{LatLng, LatLngBounds, WrapMode};
use crate::geometry::Point;
use crate::math::{clamp_f64, deg2rad, rad2deg};

/// A world-square coordinate that has no answer.
const NO_WORLD: [f64; 2] = [f64::NAN, f64::NAN];

/// How a map's geographic coordinates map to and from its world square, where
/// tile 0/0/0 spans 0 to 1 on both axes and y grows down: Web Mercator's, the
/// default, or a registered projection's.
///
/// Each mapping converts positions in batches its own way, and has its own
/// properties: whether it is Web Mercator, whether its world wraps, its valid
/// world rectangle, its latitude range, its tile matrix set, its CRS unit
/// scale, and its distance metric. Two mappings are equal when they are the
/// same one: Mercator, or the same registered projection's.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorldMapping(Plane);

/// The plane that a [`WorldMapping`] maps geographic coordinates to.
#[derive(Clone, Debug, Default)]
enum Plane {
    /// Web Mercator, whose world repeats east and west.
    #[default]
    Mercator,
    /// A registered projection's coordinate reference system.
    Crs(Arc<CrsMapping>),
}

impl PartialEq for Plane {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Plane::Mercator, Plane::Mercator) => true,
            (Plane::Crs(a), Plane::Crs(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl Eq for Plane {}

/// Web Mercator's mapping, the default, for code that needs a reference to it.
pub static MERCATOR: WorldMapping = WorldMapping(Plane::Mercator);

impl WorldMapping {
    /// A mapping of the registered projection `crs`, equal only to its
    /// clones. A registry makes one for each of its projections, which every
    /// map drawn in it shares.
    #[must_use]
    pub fn new(crs: Arc<Crs>) -> WorldMapping {
        WorldMapping(Plane::Crs(Arc::new(CrsMapping::new(crs))))
    }

    /// `mercator`, or the registered projection's name.
    #[must_use]
    pub fn name(&self) -> &str {
        match &self.0 {
            Plane::Mercator => "mercator",
            Plane::Crs(mapping) => &mapping.crs().name,
        }
    }

    /// Whether this mapping is the built-in Web Mercator projection.
    #[must_use]
    pub fn is_mercator(&self) -> bool {
        matches!(self.0, Plane::Mercator)
    }

    /// Whether the world repeats east and west, with world copies and
    /// longitude wrapping.
    #[must_use]
    pub fn wraps(&self) -> bool {
        match &self.0 {
            Plane::Mercator => true,
            Plane::Crs(mapping) => mapping.crs().wraps,
        }
    }

    /// The valid rectangle inside the `[0, 1] × [0, 1]` world square: the full
    /// square on Mercator, or the normalized `valid_bounds` of a registered
    /// projection.
    #[must_use]
    pub fn valid_world_box(&self) -> WorldBox {
        match &self.0 {
            Plane::Mercator => WorldBox::FULL,
            Plane::Crs(mapping) => mapping.valid_world_box(),
        }
    }

    /// The latitudes `[south, north]` in degrees that the world keeps for
    /// GeoJSON line/polygon clipping: Mercator's limit, or the registered
    /// projection's declared `latitude_range`.
    #[must_use]
    pub fn latitude_range(&self) -> [f64; 2] {
        match &self.0 {
            Plane::Mercator => [-LATITUDE_MAX, LATITUDE_MAX],
            Plane::Crs(mapping) => mapping.latitude_range(),
        }
    }

    /// `lat_lng` in the world copy that longitudes from -180 to 180 cover,
    /// where the world wraps; unchanged where it doesn't.
    #[must_use]
    pub fn wrap(&self, lat_lng: LatLng) -> LatLng {
        if self.wraps() { lat_lng.wrapped() } else { lat_lng }
    }

    /// The tile grid whose tile 0/0/0 is the world square:
    /// [`TileMatrixSet::WEB_MERCATOR`] on Mercator.
    #[must_use]
    pub fn tile_matrix_set(&self) -> TileMatrixSet {
        match &self.0 {
            Plane::Mercator => TileMatrixSet::WEB_MERCATOR,
            Plane::Crs(mapping) => mapping.crs().tile_matrix_set,
        }
    }

    /// Meters per CRS unit: `1.0` on Mercator, or the registered projection's
    /// declared `meters_per_unit`.
    #[must_use]
    pub fn meters_per_unit(&self) -> f64 {
        match &self.0 {
            Plane::Mercator => 1.0,
            Plane::Crs(mapping) => mapping.crs().meters_per_unit,
        }
    }

    /// The zoom-0 world width in meters: `2π * EARTH_RADIUS_M` on Mercator,
    /// or `extent_at_zoom0 * meters_per_unit` for a registered projection.
    #[must_use]
    pub fn world_extent_meters(&self) -> f64 {
        match &self.0 {
            Plane::Mercator => 2.0 * PI * EARTH_RADIUS_M,
            Plane::Crs(mapping) => mapping.crs().tile_matrix_set.extent_at_zoom0 * mapping.crs().meters_per_unit,
        }
    }

    /// How ground distances are measured in this projection.
    #[must_use]
    pub fn distance_metric(&self) -> DistanceMetric {
        match &self.0 {
            Plane::Mercator => DistanceMetric::EARTH,
            Plane::Crs(mapping) => mapping.crs().distance_metric,
        }
    }

    /// Each geographic coordinate in `coords` to its place in the world
    /// square, into `world`, which is as long: NaN where the projection has
    /// none. Mercator puts a latitude past its limit on the square's edge, as
    /// [`project`](Self::project) does and
    /// [`project_from_center`](Self::project_from_center) and
    /// [`places_from_lat_lngs`](Self::places_from_lat_lngs) don't.
    pub fn world_from_lat_lngs(&self, coords: &[CrsLatLng], world: &mut [[f64; 2]]) {
        match &self.0 {
            Plane::Mercator => {
                mercator_places(coords, world, mercator_latitude);
                // `LATITUDE_MAX` is rounded to `f64`, so the forward formula
                // lands ~5e-16 outside `[0, 1]` at the clamped latitude edges.
                for point in world.iter_mut() {
                    if point[1].is_finite() {
                        point[1] = clamp_f64(point[1], 0.0, 1.0);
                    }
                }
            }
            Plane::Crs(mapping) => mapping.world_from_lat_lngs(coords, world),
        }
    }

    /// Each geographic coordinate in `coords` to its place on the plane of the
    /// world square, into `places`, which is as long, as
    /// [`world_from_lat_lngs`](Self::world_from_lat_lngs) does, but on
    /// Mercator past its latitude limit too, outside the square, where the
    /// buffers of its edge tiles reach.
    pub fn places_from_lat_lngs(&self, coords: &[CrsLatLng], places: &mut [[f64; 2]]) {
        match &self.0 {
            Plane::Mercator => mercator_places(coords, places, |latitude| latitude),
            Plane::Crs(mapping) => mapping.world_from_lat_lngs(coords, places),
        }
    }

    /// Each place in the world square of `world` to geographic coordinates in
    /// `coords`, which is as long, with latitude clamped to `[-90, 90]`. A
    /// registered projection's place that has no answer of its own takes the
    /// nearest one inside `valid_world_box`, or else the last one with an
    /// answer on the line to its center, or else the converter's own finite
    /// answer there; `CrsLatLng::INVALID` where there is none of these.
    pub fn lat_lngs_from_world(&self, world: &[[f64; 2]], coords: &mut [CrsLatLng]) {
        match &self.0 {
            Plane::Mercator => {
                for (coord, point) in coords.iter_mut().zip(world) {
                    let answer = mercator_lat_lng(*point);
                    *coord = if answer.is_finite() { answer } else { CrsLatLng::INVALID };
                }
            }
            Plane::Crs(mapping) => mapping.lat_lngs_from_world(world, coords),
        }
    }

    /// The place of `lat_lng` in the world square, NaN where the projection
    /// has none.
    #[must_use]
    pub fn world_from_lat_lng(&self, lat_lng: &LatLng) -> Point<f64> {
        let mut world = [[0.0; 2]];
        self.world_from_lat_lngs(&[CrsLatLng::from(*lat_lng)], &mut world);
        Point::new(world[0][0], world[0][1])
    }

    /// The location of a place in the world square, as
    /// [`lat_lngs_from_world`](Self::lat_lngs_from_world) finds it. Fails
    /// with [`ErrorKind::InvalidArgument`](crate::error::ErrorKind) where it
    /// finds none.
    pub fn lat_lng_from_world(&self, world: &Point<f64>) -> Result<LatLng, Error> {
        let mut coords = [CrsLatLng::INVALID];
        self.lat_lngs_from_world(&[[world.x, world.y]], &mut coords);
        if !coords[0].is_finite() {
            return Err(Error::invalid_argument(format!(
                "the projection \"{}\" has no location at the world position {}, {}",
                self.name(),
                world.x,
                world.y
            )));
        }
        LatLng::with_mode(coords[0].latitude, coords[0].longitude, WrapMode::Unwrapped)
    }

    /// The point of `lat_lng` in a world `scale` times the tile size wide, a
    /// latitude past Mercator's limit on the square's edge.
    #[must_use]
    pub fn project(&self, lat_lng: &LatLng, scale: f64) -> Point<f64> {
        let world_size = scale * TILE_SIZE_D;
        let world = self.world_from_lat_lng(lat_lng);
        Point::new(world.x * world_size, world.y * world_size)
    }

    /// The location of a point in a world `scale` times the tile size wide,
    /// in the world copy that `wrap_mode` asks for where the world wraps.
    /// Fails as [`lat_lng_from_world`](Self::lat_lng_from_world) does.
    pub fn unproject(&self, point: &Point<f64>, scale: f64, wrap_mode: WrapMode) -> Result<LatLng, Error> {
        let world_size = scale * TILE_SIZE_D;
        let lat_lng = self.lat_lng_from_world(&Point::new(point.x / world_size, point.y / world_size))?;
        Ok(if wrap_mode == WrapMode::Wrapped { self.wrap(lat_lng) } else { lat_lng })
    }

    /// The place of `lat_lng` in a world `scale` times the tile size wide,
    /// measured from the world square's center, with y down, where a
    /// camera keeps its center: measured from the center, a location near it
    /// keeps the precision that the offset of the square's corner would
    /// round away. On Mercator it goes past the latitude limit too, as the
    /// globe's center and an unconstrained one do, up to a finite distance
    /// past the square's edge at the poles. NaN where the projection has no
    /// place for it.
    #[must_use]
    pub fn project_from_center(&self, lat_lng: &LatLng, scale: f64) -> Point<f64> {
        let world_size = scale * TILE_SIZE_D;
        if self.0 == Plane::Mercator {
            return Point::new(
                lat_lng.longitude() / DEGREES_MAX * world_size,
                -mercator_north(lat_lng.latitude()) / (PI * 2.0) * world_size,
            );
        }
        let place = self.world_from_lat_lng(lat_lng);
        Point::new((place.x - 0.5) * world_size, (place.y - 0.5) * world_size)
    }

    /// The location of a place in a world `scale` times the tile size wide,
    /// measured from the world square's center, as
    /// [`project_from_center`](Self::project_from_center) measures it, in the
    /// world copy that `wrap_mode` asks for where the world wraps. A place of
    /// a registered projection without a location of its own takes the one
    /// that [`lat_lngs_from_world`](Self::lat_lngs_from_world) falls back on,
    /// and a coordinate that is NaN where there is none is
    /// [`LatLng::saturating`]'s.
    #[must_use]
    pub fn unproject_from_center(&self, point: &Point<f64>, scale: f64, wrap_mode: WrapMode) -> LatLng {
        let world_size = scale * TILE_SIZE_D;
        if self.0 == Plane::Mercator {
            let longitude = point.x / world_size * DEGREES_MAX;
            let latitude = mercator_latitude_at(-point.y / world_size * (PI * 2.0));
            return LatLng::saturating(latitude, longitude, wrap_mode);
        }
        let mut coords = [CrsLatLng::INVALID];
        self.lat_lngs_from_world(&[[0.5 + point.x / world_size, 0.5 + point.y / world_size]], &mut coords);
        let lat_lng = LatLng::saturating(coords[0].latitude, coords[0].longitude, WrapMode::Unwrapped);
        if wrap_mode == WrapMode::Wrapped { self.wrap(lat_lng) } else { lat_lng }
    }

    /// Whether a place in the world square has a location of its own,
    /// rather than the nearest one that
    /// [`lat_lngs_from_world`](Self::lat_lngs_from_world) falls back on:
    /// always on Mercator.
    #[must_use]
    pub fn has_lat_lng(&self, world: &Point<f64>) -> bool {
        match &self.0 {
            Plane::Mercator => true,
            Plane::Crs(mapping) => mapping.has_lat_lng([world.x, world.y]),
        }
    }

    /// How many meters of height a world unit stands for at `lat_lng`, the
    /// scale that the map draws heights at there, such as terrain,
    /// extrusions and the camera's altitude: on Mercator, the ground meters
    /// a world unit spans at its latitude, so that heights match the ground;
    /// in a registered projection, `extent_at_zoom0 * meters_per_unit`.
    #[must_use]
    pub fn height_meters_per_world_unit(&self, lat_lng: &LatLng) -> f64 {
        match &self.0 {
            Plane::Mercator => mercator_meters_per_world_unit(lat_lng.latitude()),
            Plane::Crs(_) => self.world_extent_meters(),
        }
    }

    /// How many meters on the ground a world unit spans at `coord`, along
    /// `step`, a short step in the world square from its place:
    /// - On Mercator, the scale at its latitude, the same in every direction.
    /// - In a registered projection with [`DistanceMetric::Planar`],
    ///   [`world_extent_meters`](Self::world_extent_meters) (Euclidean CRS
    ///   meters), or `NaN` where `coord` has no finite place.
    /// - In a registered projection with [`DistanceMetric::Spherical`], the
    ///   great-circle distance on a sphere of `radius_m` from `coord` to the
    ///   location at the step's end, over the step's length.
    #[must_use]
    pub fn ground_meters_per_world_unit(&self, coord: CrsLatLng, step: [f64; 2]) -> f64 {
        let Plane::Crs(mapping) = &self.0 else {
            return mercator_meters_per_world_unit(coord.latitude);
        };
        let mut place = [NO_WORLD];
        mapping.world_from_lat_lngs(&[coord], &mut place);
        if !place[0][0].is_finite() || !place[0][1].is_finite() {
            return f64::NAN;
        }
        match mapping.crs().distance_metric {
            DistanceMetric::Planar => self.world_extent_meters(),
            DistanceMetric::Spherical { radius_m } => {
                let len = step[0].hypot(step[1]);
                if !len.is_finite() || len == 0.0 {
                    return f64::NAN;
                }
                let start = place[0];
                // Probe along the step axis inside the projection's own
                // invertible domain (no boundary clamping), shrinking the step
                // if needed at domain edges.
                let mut scale = 1.0;
                for _ in 0..16 {
                    let dx = scale * step[0];
                    let dy = scale * step[1];
                    for dir in [1.0, -1.0] {
                        let candidate = [start[0] + dir * dx, start[1] + dir * dy];
                        if candidate == start {
                            continue;
                        }
                        let mut end = [CrsLatLng::INVALID];
                        mapping.own_answers(&[candidate], &mut end);
                        if end[0].is_finite() && end[0].latitude.abs() <= 90.0 {
                            return ground_distance(coord, end[0], radius_m) / (scale * len);
                        }
                    }
                    scale *= 0.5;
                }
                f64::NAN
            }
        }
    }

    /// The places in the world square of a lng/lat box sampled on a grid,
    /// 17 points on a side with its edges and corners, and how far its edges
    /// stray from the lines between neighboring samples, which a shape that
    /// holds the samples grows by to hold the box. Corners alone miss most of
    /// a box whose edges curve, as a parallel does around a pole, and the
    /// inside of the box matters where a projection runs off to infinity.
    #[must_use]
    pub fn lng_lat_box_samples(&self, bounds: &LatLngBounds) -> BoxSamples {
        BoxSamples::new(bounds, |coords, world| self.world_from_lat_lngs(coords, world))
    }

    /// The rectangle in the world square around a lng/lat box, as
    /// [`BoxSamples::world_box`] finds it from the box's samples.
    #[must_use]
    pub fn lng_lat_box_to_world_box(&self, bounds: &LatLngBounds) -> WorldBox {
        self.lng_lat_box_samples(bounds).world_box()
    }
}

/// A mapping crosses as the name of its registered projection, or none for
/// Mercator's, and the reading side takes the mapping that the
/// [`StyleRegistry`](crate::StyleRegistry) in its context has by that name.
impl Wire for WorldMapping {
    fn write(&self, w: &mut mln_wire::Writer<'_>) {
        match &self.0 {
            Plane::Mercator => false.write(w),
            Plane::Crs(mapping) => {
                true.write(w);
                mln_wire::write_str(w, &mapping.crs().name);
            }
        }
    }

    fn read(r: &mut mln_wire::Reader<'_>) -> Option<Self> {
        if !bool::read(r)? {
            return Some(WorldMapping::default());
        }
        let name = mln_wire::read_str(r)?;
        let world = match r.context::<crate::StyleRegistry>() {
            None => Err("a projection without a registry to resolve it against"),
            Some(registry) => registry.projection(name).cloned().ok_or("unknown projection"),
        };
        match world {
            Ok(world) => Some(world),
            Err(message) => r.fail(message),
        }
    }
}

/// The ground distance in meters between two geographic coordinates on a
/// sphere of radius `radius_m` (meters): by the haversine formula, which keeps
/// centimeter accuracy across a few pixels at the highest zooms, where the
/// spherical law of cosines rounds them to nothing.
fn ground_distance(a: CrsLatLng, b: CrsLatLng, radius_m: f64) -> f64 {
    let (lat_a, lat_b) = (a.latitude.to_radians(), b.latitude.to_radians());
    let (half_latitude, half_longitude) = ((lat_b - lat_a) / 2.0, (b.longitude - a.longitude).to_radians() / 2.0);
    let haversine = half_latitude.sin().powi(2) + lat_a.cos() * lat_b.cos() * half_longitude.sin().powi(2);
    let chord = haversine.sqrt();
    // Rounding can take it past 1; a NaN stays NaN.
    2.0 * radius_m * (if chord > 1.0 { 1.0 } else { chord }).asin()
}

/// `latitude` within Web Mercator's limit, past which Mercator puts every
/// location on the world square's edge.
fn mercator_latitude(latitude: f64) -> f64 {
    clamp_f64(latitude, -LATITUDE_MAX, LATITUDE_MAX)
}

/// How many meters on the ground a world unit of Web Mercator spans at
/// `latitude`, kept within Mercator's limit: the length of the parallel.
fn mercator_meters_per_world_unit(latitude: f64) -> f64 {
    deg2rad(mercator_latitude(latitude)).cos() * (PI * 2.0) * EARTH_RADIUS_M
}

/// How far north of the equator Web Mercator puts `latitude`, in radians,
/// in a world 2π wide: asinh(tan φ), which is ln(tan(π/4 + φ/2)) and stays
/// finite at the poles.
fn mercator_north(latitude: f64) -> f64 {
    deg2rad(latitude).tan().asinh()
}

/// The latitude in degrees that Web Mercator puts `north` of the equator, in
/// a world 2π wide: the inverse of [`mercator_north`].
fn mercator_latitude_at(north: f64) -> f64 {
    rad2deg(north.sinh().atan())
}

/// Web Mercator's places of `coords` into `places`, each latitude through
/// `latitude` first: NaN where a coordinate isn't finite.
fn mercator_places(coords: &[CrsLatLng], places: &mut [[f64; 2]], latitude: impl Fn(f64) -> f64) {
    for (place, &coord) in places.iter_mut().zip(coords) {
        *place = if coord.is_finite() {
            mercator_point(CrsLatLng::new(latitude(coord.latitude), coord.longitude))
        } else {
            NO_WORLD
        };
    }
}

/// Web Mercator's place in the world square of a geographic coordinate.
fn mercator_point(coord: CrsLatLng) -> [f64; 2] {
    [0.5 + coord.longitude / DEGREES_MAX, 0.5 - mercator_north(coord.latitude) / (PI * 2.0)]
}

/// The geographic coordinate of a place in Web Mercator's world square, the
/// inverse of [`mercator_point`], `INVALID` where the place isn't finite.
fn mercator_lat_lng([x, y]: [f64; 2]) -> CrsLatLng {
    CrsLatLng::new(mercator_latitude_at((0.5 - y) * (PI * 2.0)), (x - 0.5) * DEGREES_MAX)
}
