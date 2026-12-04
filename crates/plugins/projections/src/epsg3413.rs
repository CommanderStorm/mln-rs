//! `EPSG:3413`: NSIDC Sea Ice Polar Stereographic North on the WGS 84
//! ellipsoid, on NASA GIBS's `8,388,608 m` zoom-0 tile grid.

use std::f64::consts::{FRAC_PI_2, FRAC_PI_4};

use mln_plugin::{CrsPoint, LatLng, ProjectionDesc, ProjectionPlugin, TileMatrixSet};

/// Style `projection.type` name for [`Epsg3413Plugin`].
pub const EPSG_3413_NAME: &str = "EPSG:3413";

/// WGS 84 ellipsoid semi-major axis in meters and flattening.
const SEMI_MAJOR_AXIS: f64 = 6_378_137.0;
const FLATTENING: f64 = 1.0 / 298.257_223_563;

/// Latitude of true scale and central meridian pointing down from the North
/// Pole, in degrees.
const TRUE_SCALE_LATITUDE: f64 = 70.0;
const CENTRAL_MERIDIAN: f64 = -45.0;

/// NSIDC Sea Ice Polar Stereographic North (`EPSG:3413`), by the formulas of
/// Snyder's *Map Projections: A Working Manual* (1987): forward by (15-9),
/// (14-15), (21-34), (21-30), and (21-31); inverse by (20-18), (21-40), (7-13),
/// the series (3-5), and (20-16).
///
/// Tile `0/0/0` is the square `8,388,608 m` on a side centered on the North
/// Pole (`origin = (-4_194_304, 4_194_304)`), matching NASA GIBS.
#[derive(Clone, Debug)]
pub struct Epsg3413Plugin {
    eccentricity: f64,
    rho_per_t: f64,
    series: [f64; 4],
}

impl Default for Epsg3413Plugin {
    fn default() -> Self {
        Self::new()
    }
}

impl Epsg3413Plugin {
    /// Creates an `EPSG:3413` projection registered under [`EPSG_3413_NAME`].
    #[must_use]
    pub fn new() -> Self {
        let e2 = FLATTENING * (2.0 - FLATTENING);
        let eccentricity = e2.sqrt();
        let latitude = TRUE_SCALE_LATITUDE.to_radians();
        let m = latitude.cos() / (1.0 - e2 * latitude.sin().powi(2)).sqrt();
        let (e4, e6, e8) = (e2.powi(2), e2.powi(3), e2.powi(4));
        Self {
            eccentricity,
            rho_per_t: SEMI_MAJOR_AXIS * m / snyder_t(eccentricity, latitude),
            series: [
                e2 / 2.0 + 5.0 * e4 / 24.0 + e6 / 12.0 + 13.0 * e8 / 360.0,
                7.0 * e4 / 48.0 + 29.0 * e6 / 240.0 + 811.0 * e8 / 11_520.0,
                7.0 * e6 / 120.0 + 81.0 * e8 / 1_120.0,
                4_279.0 * e8 / 161_280.0,
            ],
        }
    }
}

/// Snyder's `t` of a latitude in radians on an ellipsoid of eccentricity `e`:
/// 0 at the North Pole, growing toward the South Pole.
fn snyder_t(e: f64, latitude: f64) -> f64 {
    let e_sin = e * latitude.sin();
    (FRAC_PI_4 - latitude / 2.0).tan() / ((1.0 - e_sin) / (1.0 + e_sin)).powf(e / 2.0)
}

impl ProjectionPlugin for Epsg3413Plugin {
    fn desc(&self) -> ProjectionDesc<'_> {
        ProjectionDesc::new(
            EPSG_3413_NAME,
            TileMatrixSet::new(CrsPoint::new(-4_194_304.0, 4_194_304.0), 8_388_608.0),
            [-53.0, 90.0],
        )
    }

    fn forward(&self, coord: LatLng) -> Option<CrsPoint> {
        if !coord.is_finite() || coord.latitude <= -90.0 || coord.latitude > 90.0 {
            return None;
        }
        let rho = self.rho_per_t * snyder_t(self.eccentricity, coord.latitude.to_radians());
        let (sin, cos) = (coord.longitude - CENTRAL_MERIDIAN).to_radians().sin_cos();
        Some(CrsPoint::new(rho * sin, -rho * cos))
    }

    fn inverse(&self, point: CrsPoint) -> Option<LatLng> {
        if !point.is_finite() {
            return None;
        }
        let [a, b, c, d] = self.series;
        let chi = FRAC_PI_2 - 2.0 * (point.x.hypot(point.y) / self.rho_per_t).atan();
        let latitude =
            chi + a * (2.0 * chi).sin() + b * (4.0 * chi).sin() + c * (6.0 * chi).sin() + d * (8.0 * chi).sin();
        let longitude = CENTRAL_MERIDIAN + point.x.atan2(-point.y).to_degrees();
        Some(LatLng::new(latitude.to_degrees(), (longitude + 180.0).rem_euclid(360.0) - 180.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (latitude, longitude) in degrees and (x, y) in meters, as PROJ 9.9.0
    /// converts them between EPSG:4326 and EPSG:3413 with `cs2cs`.
    const PROJ: [(LatLng, CrsPoint); 17] = [
        (LatLng::new(90.0, 0.0), CrsPoint::new(0.0, 0.0)),
        (LatLng::new(70.0, -45.0), CrsPoint::new(0.0, -2_187_927.649_279_021)),
        (LatLng::new(78.0, -40.0), CrsPoint::new(113_695.402_766_497, -1_299_544.400_204_582)),
        (LatLng::new(64.18, -51.72), CrsPoint::new(-332_729.077_184_709, -2_823_880.458_853_276)),
        (LatLng::new(78.22, 15.63), CrsPoint::new(1_115_855.845_659_671, -627_982.919_287_297)),
        (LatLng::new(60.0, 135.0), CrsPoint::new(0.0, 3_323_160.270_641_002)),
        (LatLng::new(45.0, 45.0), CrsPoint::new(5_131_675.567_848_917, 0.0)),
        (LatLng::new(30.0, -120.0), CrsPoint::new(-6_899_449.069_545_792, -1_848_701.806_404_458)),
        (LatLng::new(0.0, -90.0), CrsPoint::new(-8_718_901.806_961_387, -8_718_901.806_961_39)),
        (LatLng::new(-45.0, 100.0), CrsPoint::new(16_993_611.228_176_09, 24_269_392.002_870_087)),
        (LatLng::new(38.807_151_293_313, -180.0), CrsPoint::new(-4_194_304.0, 4_194_304.0)),
        (LatLng::new(38.807_151_293_313, 90.0), CrsPoint::new(4_194_304.0, 4_194_304.0)),
        (LatLng::new(38.807_151_293_313, -90.0), CrsPoint::new(-4_194_304.0, -4_194_304.0)),
        (LatLng::new(38.807_151_293_313, 0.0), CrsPoint::new(4_194_304.0, -4_194_304.0)),
        (LatLng::new(52.613_210_675_815, -45.0), CrsPoint::new(0.0, -4_194_304.0)),
        (LatLng::new(69.568_765_756_559, 108.434_948_822_922), CrsPoint::new(1_000_000.0, 2_000_000.0)),
        (LatLng::new(63.547_536_372_521, -104.036_243_467_926), CrsPoint::new(-2_500_000.0, -1_500_000.0)),
    ];

    const METERS: f64 = 1e-4;
    const DEGREES: f64 = 1e-9;

    fn meters_apart(a: CrsPoint, b: CrsPoint) -> f64 {
        (a.x - b.x).hypot(a.y - b.y)
    }

    fn degrees_apart(a: LatLng, b: LatLng) -> f64 {
        let longitude = (a.longitude - b.longitude + 180.0).rem_euclid(360.0) - 180.0;
        (longitude * a.latitude.to_radians().cos()).hypot(a.latitude - b.latitude)
    }

    #[test]
    fn converts_as_proj_does() {
        let plugin = Epsg3413Plugin::new();
        for (coord, position) in PROJ {
            let forward = plugin.forward(coord).expect("in domain");
            assert!(meters_apart(forward, position) < METERS, "{coord:?} -> {forward:?}, PROJ {position:?}");
            let inverse = plugin.inverse(position).expect("in domain");
            assert!(degrees_apart(inverse, coord) < DEGREES, "{position:?} -> {inverse:?}, PROJ {coord:?}");
        }
    }

    #[test]
    fn round_trips() {
        let plugin = Epsg3413Plugin::new();
        for latitude in (-17..=18).map(|step| f64::from(step) * 5.0) {
            for longitude in (-12..12).map(|step| f64::from(step) * 15.0) {
                let coord = LatLng::new(latitude, longitude);
                let back = plugin.inverse(plugin.forward(coord).expect("forward")).expect("inverse");
                assert!(degrees_apart(back, coord) < DEGREES, "{coord:?} -> {back:?}");
            }
        }
        for x in (-16..=16).map(|step| f64::from(step) * 500_000.0) {
            for y in (-16..=16).map(|step| f64::from(step) * 500_000.0) {
                let pt = CrsPoint::new(x, y);
                let back = plugin.forward(plugin.inverse(pt).expect("inverse")).expect("forward");
                assert!(meters_apart(back, pt) < METERS, "{pt:?} -> {back:?}");
            }
        }
    }

    #[test]
    fn rejects_south_pole_and_non_finite() {
        let plugin = Epsg3413Plugin::new();
        for coord in [
            LatLng::new(-90.0, 0.0),
            LatLng::new(-90.5, 0.0),
            LatLng::new(90.5, 0.0),
            LatLng::new(f64::NAN, 10.0),
            LatLng::new(45.0, f64::NAN),
        ] {
            assert!(plugin.forward(coord).is_none(), "{coord:?} should be out of domain");
        }
        assert!(plugin.inverse(CrsPoint::new(f64::NAN, 0.0)).is_none());
    }
}
