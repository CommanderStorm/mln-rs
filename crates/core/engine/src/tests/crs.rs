//! Coordinate reference systems for the tests of registered projections.

use std::f64::consts::PI;
use std::sync::Arc;

use mln_style::crs::{Crs, CrsConverter, CrsLatLng, CrsPoint, TileMatrixSet, WorldMapping};

/// A converter that takes each position on its own through `forward` and
/// `inverse`.
struct EachPosition<F, I> {
    forward: F,
    inverse: I,
}

impl<F, I> CrsConverter for EachPosition<F, I>
where
    F: Fn([f64; 2]) -> [f64; 2] + Send + Sync,
    I: Fn([f64; 2]) -> [f64; 2] + Send + Sync,
{
    fn forward(&self, coords: &[CrsLatLng], out: &mut [CrsPoint]) {
        for (position, coord) in out.iter_mut().zip(coords) {
            let [x, y] = (self.forward)([coord.longitude, coord.latitude]);
            *position = CrsPoint::new(x, y);
        }
    }

    fn inverse(&self, points: &[CrsPoint], out: &mut [CrsLatLng]) {
        for (coord, point) in out.iter_mut().zip(points) {
            let [lng, lat] = (self.inverse)([point.x, point.y]);
            *coord = CrsLatLng::new(lat, lng);
        }
    }
}

/// The CRS `name` that converts each position through `forward` and
/// `inverse`, over the tile matrix set at `origin` with `extent` at zoom 0,
/// with latitude range `[-90, 90]`.
pub(crate) fn crs(
    name: &str,
    forward: impl Fn([f64; 2]) -> [f64; 2] + Send + Sync + 'static,
    inverse: impl Fn([f64; 2]) -> [f64; 2] + Send + Sync + 'static,
    origin: [f64; 2],
    extent: f64,
) -> Crs {
    crs_with_latitude_range(name, forward, inverse, origin, extent, [-90.0, 90.0])
}

/// Like [`crs`], with an explicit `[south, north]` latitude range.
pub(crate) fn crs_with_latitude_range(
    name: &str,
    forward: impl Fn([f64; 2]) -> [f64; 2] + Send + Sync + 'static,
    inverse: impl Fn([f64; 2]) -> [f64; 2] + Send + Sync + 'static,
    origin: [f64; 2],
    extent: f64,
    latitude_range: [f64; 2],
) -> Crs {
    Crs::new(
        name,
        Box::new(EachPosition { forward, inverse }),
        TileMatrixSet::new(CrsPoint::new(origin[0], origin[1]), extent),
        latitude_range,
    )
}

/// The mapping of `crs`, as a registry holds it.
pub(crate) fn mapping(crs: Crs) -> WorldMapping {
    WorldMapping::new(Arc::new(crs))
}

/// The built-in identity projection's mapping.
pub(crate) fn identity() -> WorldMapping {
    mapping(Crs::identity())
}

/// A north polar stereographic projection of a sphere, with a tile matrix set
/// the size of EPSG:3413's.
pub(crate) fn north_polar_stereographic(name: &str) -> Crs {
    const RADIUS: f64 = 6_378_137.0;
    crs_with_latitude_range(
        name,
        |[lng, lat]| {
            let lambda = lng * PI / 180.0;
            let rho = 2.0 * RADIUS * (PI / 4.0 - lat * PI / 360.0).tan();
            [rho * lambda.sin(), -rho * lambda.cos()]
        },
        |[x, y]| {
            let rho = x.hypot(y);
            let latitude = 90.0 - (rho / (2.0 * RADIUS)).atan() * 360.0 / PI;
            [x.atan2(-y) * 180.0 / PI, latitude]
        },
        [-4_194_304.0, 4_194_304.0],
        8_388_608.0,
        [-53.0, 90.0],
    )
}

/// A polar stereographic projection with EPSG:3413's true scale at 70 N and
/// central meridian at 45 W, on a sphere, with EPSG:3413's tile matrix set.
pub(crate) fn polar_stereographic(name: &str) -> Crs {
    const DEGREES: f64 = 180.0 / PI;
    const CENTRAL_LONGITUDE: f64 = -45.0;
    let scale = 6_378_137.0 * (1.0 + (70.0 / DEGREES).sin());
    crs_with_latitude_range(
        name,
        move |[lng, lat]| {
            let rho = scale * (PI / 4.0 - lat / DEGREES / 2.0).tan();
            let angle = (lng - CENTRAL_LONGITUDE) / DEGREES;
            [rho * angle.sin(), -rho * angle.cos()]
        },
        move |[x, y]| [CENTRAL_LONGITUDE + x.atan2(-y) * DEGREES, 90.0 - 2.0 * (x.hypot(y) / scale).atan() * DEGREES],
        [-4_194_304.0, 4_194_304.0],
        8_388_608.0,
        [-53.0, 90.0],
    )
}

/// The identity, with an inverse that has no answer outside the disc
/// inscribed in its tile matrix set.
pub(crate) fn disc(name: &str) -> Crs {
    crs(
        name,
        |position| position,
        |position| if position[0].hypot(position[1]) > 90.0 { [f64::NAN; 2] } else { position },
        [-90.0, 90.0],
        180.0,
    )
}
