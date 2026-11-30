use approx::assert_abs_diff_eq;
use geo_types::{LineString, MultiLineString, MultiPoint, MultiPolygon, Polygon};
use mln_style::geo::WrapMode;
use mln_style::size::Size;
use mln_style::types::ProjectionDefinition;

use super::*;
use crate::camera::transform::Transform;
use crate::camera::{CameraLimits, CameraOptions, ConstrainMode};
use crate::geo::EdgeInsets;
use crate::render::terrain::ElevationRanges;

const ZOOM_RANGE: Range<u8> = Range::new(0, 14);

fn ll(lat: f64, lon: f64) -> LatLng {
    LatLng::new(lat, lon).unwrap()
}

fn uw(z: u8, x: i64, y: i64) -> UnwrappedTileID {
    UnwrappedTileID::new(z, x, y)
}

fn os(z: u8, x: u32, y: u32) -> OverscaledTileID {
    OverscaledTileID::from_zxy(z, x, y)
}

fn osw(overscaled_z: u8, wrap: i16, z: u8, x: u32, y: u32) -> OverscaledTileID {
    OverscaledTileID::new(overscaled_z, wrap, CanonicalTileID::new(z, x, y))
}

fn cn(z: u8, x: u32, y: u32) -> CanonicalTileID {
    CanonicalTileID::new(z, x, y)
}

fn ids(tiles: &[(u8, u32, u32)]) -> Vec<OverscaledTileID> {
    tiles.iter().map(|&(z, x, y)| os(z, x, y)).collect()
}

fn line(coords: &[(f64, f64)]) -> LineString<f64> {
    coords.iter().copied().collect()
}

/// The polygon of `rings`, the exterior first.
fn polygon(rings: Vec<LineString<f64>>) -> Polygon<f64> {
    let mut rings = rings.into_iter();
    Polygon::new(rings.next().expect("an exterior"), rings.collect())
}

/// A Mercator view `width` by `height` pixels.
fn transform(width: u32, height: u32) -> Transform {
    let mut transform = Transform::new(ConstrainMode::HeightOnly);
    transform.resize(Size::new(width, height)).unwrap();
    transform
}

/// A globe view `size` pixels square, pitched up to 80 degrees.
fn globe(size: u32, camera: &CameraOptions) -> Transform {
    let mut transform = transform(size, size);
    transform.set_projection(ProjectionDefinition::from_name("vertical-perspective").into());
    transform
        .set_limits(CameraLimits { max_pitch: mln_style::math::deg2rad(80.0), ..*transform.state().limits() })
        .unwrap();
    transform.jump_to(camera);
    assert!(transform.view().is_globe());
    transform
}

fn params(transform: &Transform) -> TileCoverParameters {
    TileCoverParameters::new(transform.view().clone())
}

/// A camera over `(lat, lng)` at `zoom`.
fn at(lat: f64, lng: f64, zoom: f64) -> CameraOptions {
    CameraOptions { center: Some(ll(lat, lng)), zoom: Some(zoom), ..Default::default() }
}

fn san_francisco() -> LatLngBounds {
    LatLngBounds::hull(ll(37.6609, -122.5744), ll(37.8271, -122.3204))
}

fn san_francisco_wrapped() -> LatLngBounds {
    LatLngBounds::hull(ll(37.6609, 238.5744), ll(37.8271, 238.3204))
}

#[test]
fn a_cover_of_bounds_lists_the_tiles_they_reach() {
    let point = LatLngBounds::singleton(ll(0.0, 0.0));
    // (what, bounds, zoom, tiles)
    let cases = [
        ("empty bounds", LatLngBounds::empty(), 0, vec![]),
        ("north of the Mercator square", LatLngBounds::hull(ll(86.0, -180.0), ll(90.0, 180.0)), 0, vec![]),
        ("south of the Mercator square", LatLngBounds::hull(ll(-86.0, -180.0), ll(-90.0, 180.0)), 0, vec![]),
        ("a point", point, 0, vec![]),
        ("a point", point, 1, vec![]),
        ("the world", LatLngBounds::world(), 0, vec![uw(0, 0, 0)]),
        ("the world", LatLngBounds::world(), 1, vec![uw(1, 0, 0), uw(1, 0, 1), uw(1, 1, 0), uw(1, 1, 1)]),
        ("a city", san_francisco(), 0, vec![uw(0, 0, 0)]),
        ("a city", san_francisco(), 10, vec![uw(10, 163, 395), uw(10, 163, 396), uw(10, 164, 395), uw(10, 164, 396)]),
        ("a city a world east", san_francisco_wrapped(), 0, vec![uw(0, 1, 0)]),
    ];
    for (what, bounds, zoom, tiles) in cases {
        assert_eq!(tiles, tile_cover_bounds(&bounds, zoom), "{what} at {zoom}");
    }
}

/// A streamed cover of bounds goes row by row through the tiles that
/// [`tile_cover_bounds`] lists.
#[test]
fn a_streamed_cover_of_bounds_goes_row_by_row() {
    let streamed: Vec<_> = TileCover::new_from_bounds(&LatLngBounds::world(), 1).collect();
    assert_eq!(vec![uw(1, 0, 0), uw(1, 1, 0), uw(1, 0, 1), uw(1, 1, 1)], streamed);

    let arctic = LatLngBounds::hull(ll(84.0, -180.0), ll(70.0, 180.0));
    let mut streamed: Vec<_> = TileCover::new_from_bounds(&arctic, 3).collect();
    streamed.sort();
    let mut listed = tile_cover_bounds(&arctic, 3);
    listed.sort();
    assert_eq!(listed, streamed);
}

#[test]
fn a_tile_count_of_bounds_counts_their_cover() {
    let across_the_antimeridian = LatLngBounds::hull(ll(-20.9615, -214.309), ll(19.477, -155.830));
    // (bounds, zoom, count)
    let cases = [
        (LatLngBounds::world(), 0, 1),
        (LatLngBounds::world(), 1, 4),
        (san_francisco(), 10, 4),
        (san_francisco_wrapped(), 10, 4),
        (san_francisco(), 22, 7_254_450),
        (across_the_antimeridian, 0, 1),
        (across_the_antimeridian, 3, 4),
        (across_the_antimeridian, 4, 8),
    ];
    for (bounds, zoom, count) in cases {
        assert_eq!(count, tile_count_bounds(&bounds, zoom), "{bounds:?} at {zoom}");
    }
}

/// The streamed cover of a geometry and its count agree.
#[test]
fn a_cover_of_a_geometry_lists_the_tiles_it_touches() {
    let san_francisco = polygon(vec![line(&[
        (-122.514_381_408_691_4, 37.779_127_216_982_424),
        (-122.508_115_768_432_62, 37.727_212_390_567_09),
        (-122.503_137_588_500_99, 37.708_201_780_639_29),
        (-122.393_875_122_070_3, 37.707_454_835_665_274),
        (-122.375_679_016_113_28, 37.706_639_978_016_84),
        (-122.362_976_074_218_74, 37.713_430_184_662_85),
        (-122.354_736_328_125, 37.727_280_276_860_036),
        (-122.364_692_687_988_28, 37.738_684_290_657_97),
        (-122.380_142_211_914_08, 37.754_429_802_955_71),
        (-122.383_918_762_207_02, 37.787_538_738_205_29),
        (-122.359_199_523_925_78, 37.806_528_974_172_5),
        (-122.356_796_264_648_44, 37.820_632_846_207_864),
        (-122.371_215_820_312_5, 37.835_276_322_922_695),
        (-122.381_858_825_683_6, 37.829_581_982_839_02),
        (-122.371_902_465_820_31, 37.807_885_232_791_69),
        (-122.387_351_989_746_08, 37.791_337_175_930_686),
        (-122.409_667_968_749_99, 37.812_767_557_570_204),
        (-122.464_256_286_621_08, 37.807_071_480_609_274),
        (-122.468_032_836_914_05, 37.810_326_435_534_755),
        (-122.479_019_165_039_06, 37.811_682_624_407_36),
        (-122.489_662_170_410_16, 37.789_166_663_996_49),
        (-122.505_798_339_843_75, 37.787_810_061_660_96),
        (-122.514_381_408_691_4, 37.779_127_216_982_424),
    ])]);
    let row = |z, y, xs: std::ops::RangeInclusive<i64>| xs.map(move |x| uw(z, x, y));
    // (what, geometry, zoom, tiles)
    let cases: Vec<(&str, Geometry<f64>, u8, Vec<UnwrappedTileID>)> = vec![
        ("a point", Geometry::Point(geo_types::Point::new(-122.5744, 37.6609)), 2, vec![uw(2, 0, 1)]),
        (
            "points",
            Geometry::MultiPoint(MultiPoint(line(&[(-122.5, 37.76), (-122.4, 37.76)]).into_points())),
            20,
            vec![uw(20, 167_480, 405_351), uw(20, 167_772, 405_351)],
        ),
        (
            "a line",
            Geometry::LineString(line(&[
                (-121.493_682_861_328_12, 38.579_037_146_674_59),
                (-122.442_283_630_371_1, 37.773_157_169_570_695),
            ])),
            10,
            vec![
                uw(10, 166, 392),
                uw(10, 165, 393),
                uw(10, 166, 393),
                uw(10, 164, 394),
                uw(10, 165, 394),
                uw(10, 163, 395),
                uw(10, 164, 395),
            ],
        ),
        (
            "a short line that bends within a tile",
            Geometry::LineString(line(&[
                (-121.506_390_000_000_1, 40.470_099_999_999_945),
                (-121.506_530_000_000_1, 40.470_369_999_999_946),
                (-121.506_590_000_000_1, 40.470_519_999_999_944),
            ])),
            14,
            vec![uw(14, 2662, 6174)],
        ),
        (
            "a line west across the antimeridian",
            Geometry::LineString(line(&[
                (-179.933_429_145_813, 38.892_101_707_724_315),
                (-180.023_944_854_736_33, 38.892_034_903_118_32),
            ])),
            10,
            vec![uw(10, -1, 391), uw(10, 0, 391)],
        ),
        (
            "a line east across the antimeridian",
            Geometry::LineString(line(&[
                (179.933_429_145_813, 38.892_101_707_724_315),
                (180.023_944_854_736_33, 38.892_034_903_118_32),
            ])),
            10,
            vec![uw(10, 1023, 391), uw(10, 1024, 391)],
        ),
        (
            "lines",
            Geometry::MultiLineString(MultiLineString(vec![
                line(&[(-122.5, 37.76), (-122.4, 37.76)]),
                line(&[(-122.5, 37.72), (-122.4, 37.72)]),
            ])),
            14,
            row(14, 6333, 2616..=2621).chain(row(14, 6335, 2616..=2621)).collect(),
        ),
        (
            "a polygon",
            Geometry::Polygon(san_francisco),
            12,
            row(12, 1582, 654..=655).chain(row(12, 1583, 654..=655)).chain(row(12, 1584, 654..=655)).collect(),
        ),
        (
            "an open polygon",
            Geometry::Polygon(polygon(vec![line(&[(1.0, 34.2), (1.0, 34.4), (0.5, 34.3)])])),
            10,
            vec![uw(10, 513, 407), uw(10, 514, 407), uw(10, 513, 408), uw(10, 514, 408)],
        ),
        ("a line of one point", Geometry::LineString(line(&[(1.0, 35.0)])), 16, vec![]),
        ("a polygon of one point", Geometry::Polygon(polygon(vec![line(&[(1.0, 35.0)])])), 16, vec![]),
    ];
    for (what, geometry, zoom, tiles) in cases {
        assert_eq!(Ok(tiles.len() as u64), tile_count_geometry(&geometry, zoom), "{what}");
        assert_eq!(Ok(tiles), tile_cover_geometry(&geometry, zoom), "{what}");
    }
}

#[test]
fn a_cover_of_a_polygon_leaves_out_its_holes() {
    let europe = line(&[
        (5.097_656_25, 53.067_626_642_387_374),
        (2.373_046_875, 43.389_081_939_117_496),
        (-4.746_093_75, 48.458_351_882_808_66),
        (-1.494_140_625, 37.090_239_803_072_08),
        (22.587_890_625, 36.244_273_184_939_09),
        (31.640_625, 46.134_170_046_243_26),
        (17.841_796_875, 54.724_620_194_924_5),
        (5.097_656_25, 53.067_626_642_387_374),
    ]);
    let hole = line(&[
        (19.6875, 49.667_627_822_621_94),
        (22.851_562_5, 43.516_688_535_029_06),
        (13.623_046_875, 45.089_035_564_831_036),
        (16.347_656_25, 39.095_962_936_305_476),
        (5.185_546_875, 41.244_772_343_082_076),
        (8.701_171_874_999_998, 50.233_151_832_472_245),
        (19.6875, 49.667_627_822_621_94),
    ]);
    let asia = line(&[
        (59.150_390_625, 45.460_130_637_921_004),
        (65.126_953_125, 41.112_468_789_180_88),
        (69.169_921_875, 47.457_808_530_750_31),
        (63.896_484_375, 50.064_191_736_659_104),
        (59.150_390_625, 45.460_130_637_921_004),
    ]);

    let holed = tile_cover_geometry(&Geometry::Polygon(polygon(vec![europe.clone(), hole])), 8).unwrap();
    assert!(holed.contains(&uw(8, 134, 87)));
    assert!(holed.contains(&uw(8, 139, 87)));
    assert!(!holed.contains(&uw(8, 136, 87)), "in the hole");

    let multi = MultiPolygon(vec![polygon(vec![europe]), polygon(vec![asia])]);
    let both = tile_cover_geometry(&Geometry::MultiPolygon(multi), 8).unwrap();
    assert_eq!(424, both.len());
    for tile in [uw(8, 139, 87), uw(8, 136, 87), uw(8, 174, 94)] {
        assert!(both.contains(&tile), "{tile:?}");
    }
}

#[test]
fn a_geometry_past_the_poles_is_an_error() {
    let point = Geometry::Point(geo_types::Point::new(-122.5744, 97.6609));
    let error = Error::invalid_argument("latitude must be between -90 and 90");
    assert_eq!(Err(error.clone()), tile_cover_geometry(&point, 2));
    assert_eq!(Err(error), tile_count_geometry(&point, 2));
}

#[test]
fn the_covering_zoom_floors_or_rounds_for_the_tile_size() {
    // (zoom, round, tile size, covering zoom)
    let cases = [(4.6, false, 512, 4), (4.6, true, 512, 5), (4.4, true, 512, 4), (4.6, true, 256, 6)];
    for (zoom, round, size, covering) in cases {
        assert_eq!(covering, covering_zoom_level(zoom, round, size), "{zoom} {round} {size}");
    }
}

/// Equally distant tiles keep the order they were found in.
#[test]
fn sort_by_distance_keeps_ties_in_order() {
    // Found in order 0, 1, 2, …, with four exactly equal distances.
    let distance = |i: u32| f64::from(3 - i % 4);
    let mut tiles: Vec<u32> = (0..40).collect();
    sort_by_distance(&mut tiles, |&i| distance(i));
    let mut expected: Vec<u32> = (0..40).collect();
    expected.sort_by_key(|&i| (3 - i % 4, i));
    assert_eq!(expected, tiles);
}

/// A Mercator view's cover, nearest the center first, or the camera for
/// the distance level of detail.
#[test]
fn a_mercator_view_covers_the_tiles_it_shows() {
    struct Case {
        what: &'static str,
        size: (u32, u32),
        camera: CameraOptions,
        z: u8,
        overscaled_z: Option<u8>,
        /// Levels of detail at any pitch, with this many tiles of the
        /// cover's zoom around the center.
        lod_radius: Option<f64>,
        default: Vec<OverscaledTileID>,
        /// The cover with the distance level of detail, where it isn't the
        /// default's.
        distance: Option<Vec<OverscaledTileID>>,
    }
    // Centers a hair off the tiles' corners, so the order doesn't hang on
    // precision.
    let cases = [
        Case {
            what: "pitched",
            size: (512, 512),
            camera: CameraOptions { bearing: Some(5.0), pitch: Some(40.0), ..at(0.1, -0.1, 2.0) },
            z: 2,
            overscaled_z: None,
            lod_radius: None,
            default: ids(&[(2, 1, 1), (2, 2, 1), (2, 1, 2), (2, 2, 2)]),
            distance: Some(ids(&[(2, 1, 2), (2, 2, 2), (2, 1, 1), (2, 2, 1)])),
        },
        Case {
            what: "pitched, turned and tall",
            size: (412, 691),
            camera: CameraOptions {
                bearing: Some(mln_style::math::rad2deg(0.749_639_382_565_672_6)),
                pitch: Some(mln_style::math::rad2deg(1.047_197_551_196_597_6)),
                ..at(59.116_898_740_996_106, 91.565_660_781_803_62, 2.055_112_674_841_721_4)
            },
            z: 2,
            overscaled_z: None,
            lod_radius: None,
            default: vec![os(2, 3, 1), os(2, 2, 1), os(2, 3, 0), os(2, 2, 0), osw(2, 1, 2, 0, 0), osw(2, 1, 2, 1, 0)],
            distance: Some(vec![
                os(2, 2, 1),
                os(2, 3, 1),
                os(2, 2, 0),
                os(2, 3, 0),
                osw(2, 1, 2, 0, 0),
                osw(2, 1, 2, 1, 0),
            ]),
        },
        Case {
            what: "pitched with levels of detail",
            size: (512, 512),
            camera: CameraOptions { bearing: Some(5.0), pitch: Some(60.0), ..at(0.1, -0.1, 2.0) },
            z: 2,
            overscaled_z: None,
            lod_radius: Some(1.0),
            default: ids(&[(2, 1, 1), (2, 2, 1), (2, 1, 2), (2, 2, 2), (2, 1, 0), (2, 2, 0), (2, 3, 0)]),
            distance: Some(ids(&[
                (2, 1, 1),
                (2, 2, 1),
                (3, 3, 4),
                (3, 3, 5),
                (2, 1, 0),
                (2, 2, 0),
                (3, 4, 4),
                (2, 3, 0),
                (3, 4, 5),
                (3, 5, 4),
            ])),
        },
        Case {
            what: "pitched with its center moved down by padding",
            size: (512, 512),
            camera: CameraOptions {
                padding: Some(EdgeInsets::new(376.0, 0.0, 0.0, 0.0)),
                bearing: Some(45.0),
                pitch: Some(60.0),
                ..at(0.1, -0.1, 8.0)
            },
            z: 3,
            overscaled_z: None,
            lod_radius: None,
            default: ids(&[(3, 4, 3), (3, 3, 3), (3, 4, 4), (3, 3, 4), (3, 4, 2), (3, 5, 3), (3, 5, 2)]),
            distance: Some(ids(&[(3, 3, 4), (3, 3, 3), (3, 4, 4), (3, 4, 3), (3, 4, 2), (3, 5, 3), (3, 5, 2)])),
        },
        Case {
            what: "across the antimeridian",
            size: (512, 512),
            camera: at(0.1, -180.1, 1.0),
            z: 1,
            overscaled_z: None,
            lod_radius: None,
            default: vec![osw(1, 0, 1, 1, 0), osw(1, 1, 1, 0, 0), osw(1, 0, 1, 1, 1), osw(1, 1, 1, 0, 1)],
            distance: None,
        },
        Case {
            what: "overscaled",
            size: (512, 512),
            camera: at(0.1, -0.1, 2.0),
            z: 2,
            overscaled_z: Some(3),
            lod_radius: None,
            default: vec![osw(3, 0, 2, 1, 1), osw(3, 0, 2, 2, 1), osw(3, 0, 2, 1, 2), osw(3, 0, 2, 2, 2)],
            distance: None,
        },
        Case {
            what: "overscaled and pitched",
            size: (512, 512),
            camera: CameraOptions { pitch: Some(61.0), ..at(30.0, -10.0, 3.5) },
            z: 3,
            overscaled_z: Some(5),
            lod_radius: None,
            default: vec![
                osw(5, 0, 3, 3, 3),
                osw(5, 0, 3, 4, 3),
                osw(5, 0, 3, 3, 2),
                osw(5, 0, 3, 4, 2),
                osw(5, 0, 3, 3, 1),
                osw(5, 0, 3, 4, 1),
                osw(5, 0, 3, 2, 1),
            ],
            distance: None,
        },
        Case {
            what: "overscaled across the antimeridian",
            size: (512, 512),
            camera: at(0.1, -180.1, 1.0),
            z: 1,
            overscaled_z: Some(2),
            lod_radius: None,
            default: vec![osw(2, 0, 1, 1, 0), osw(2, 1, 1, 0, 0), osw(2, 0, 1, 1, 1), osw(2, 1, 1, 0, 1)],
            distance: None,
        },
    ];
    for case in cases {
        let mut transform = transform(case.size.0, case.size.1);
        transform.jump_to(&case.camera);
        let mut parameters = params(&transform);
        if let Some(radius) = case.lod_radius {
            parameters.tile_lod_pitch_threshold = 0.0;
            parameters.tile_lod_min_radius = radius;
        }
        let what = case.what;
        assert_eq!(case.default, tile_cover(&parameters, case.z, ZOOM_RANGE, case.overscaled_z), "{what}");
        parameters.tile_lod_mode = TileLodMode::Distance;
        let distance = case.distance.unwrap_or(case.default);
        assert_eq!(distance, tile_cover(&parameters, case.z, ZOOM_RANGE, case.overscaled_z), "{what}, by distance");
    }
}

/// A wide view pitched away from the center lists the tiles nearest the
/// center first, on both sides of it.
#[test]
fn a_wide_pitched_view_lists_the_nearest_tiles_first() {
    let mut transform = transform(1024, 768);
    transform.jump_to(&CameraOptions {
        padding: Some(EdgeInsets::new(400.0, 0.0, 0.0, 0.0)),
        bearing: Some(-142.263_000_000_352_92),
        pitch: Some(60.0),
        ..at(0.1, -0.1, 5.0)
    });
    let cover = tile_cover(&params(&transform), 5, ZOOM_RANGE, None);
    let nearest = ids(&[
        (5, 15, 16),
        (5, 15, 17),
        (5, 14, 16),
        (5, 14, 17),
        (5, 16, 16),
        (5, 16, 17),
        (5, 15, 15),
        (5, 14, 15),
        (5, 15, 18),
        (5, 14, 18),
        (5, 16, 15),
        (5, 13, 16),
        (5, 13, 17),
        (5, 16, 18),
        (5, 13, 18),
        (5, 15, 19),
    ]);
    assert_eq!(nearest, cover[..nearest.len()]);
}

#[test]
fn steep_pitch_keeps_the_tiles_whose_buildings_stand_in_view() {
    let mut transform = transform(512, 512);
    transform
        .set_limits(CameraLimits { max_pitch: mln_style::math::deg2rad(90.0), ..*transform.state().limits() })
        .unwrap();
    transform.jump_to(&CameraOptions { pitch: Some(80.0), ..at(0.0, 0.0, 14.0) });

    // The camera is over the tiles of row 8193. The bottom of the view
    // meets the ground north of them, but tall buildings on them stand
    // in it.
    let cover = tile_cover(&params(&transform), 14, ZOOM_RANGE, None);
    for tile in [os(14, 8191, 8193), os(14, 8192, 8193)] {
        assert!(cover.contains(&tile), "{tile:?} in {cover:?}");
    }
}

/// The globe's cover, nearest the center first: its level of detail falls
/// off with the distance from the camera, and the far side of the planet
/// isn't covered.
#[test]
fn a_globe_view_covers_the_tiles_it_shows() {
    let south_pole_row = [
        (16, 31),
        (15, 31),
        (17, 31),
        (14, 31),
        (18, 31),
        (13, 31),
        (18, 30),
        (13, 30),
        (19, 31),
        (12, 31),
        (19, 30),
        (12, 30),
        (19, 29),
        (12, 29),
        (20, 31),
        (11, 31),
        (20, 30),
        (11, 30),
        (20, 29),
        (11, 29),
        (21, 31),
        (10, 31),
        (21, 30),
        (10, 30),
        (22, 31),
        (9, 31),
        (23, 31),
        (8, 31),
        (24, 31),
        (7, 31),
        (25, 31),
        (6, 31),
        (26, 31),
        (5, 31),
        (26, 30),
        (5, 30),
        (27, 31),
        (4, 31),
        (27, 30),
        (4, 30),
        (27, 29),
        (4, 29),
        (28, 31),
        (3, 31),
        (28, 30),
        (3, 30),
        (28, 29),
        (3, 29),
        (29, 31),
        (2, 31),
        (29, 30),
        (2, 30),
        (30, 31),
        (1, 31),
        (31, 31),
        (0, 31),
    ];
    let pitched = |bearing| CameraOptions { pitch: Some(80.0), bearing: Some(bearing), ..at(0.001, -0.002, 8.0) };
    // (what, size, camera, cover's zoom, zoom range, tiles)
    let cases = [
        ("zoomed out", 128, at(0.0, 0.0, -1.0), 0, ZOOM_RANGE, ids(&[(0, 0, 0)])),
        ("below zoom 0", 128, at(80.0, 0.0, -0.5), 0, Range::new(0, 0), ids(&[(0, 0, 0)])),
        ("at zoom 0", 512, at(40.0, 10.0, 0.0), 0, ZOOM_RANGE, ids(&[(0, 0, 0)])),
        ("zoomed in", 128, at(0.01, -0.02, 3.0), 3, ZOOM_RANGE, ids(&[(3, 3, 3), (3, 3, 4), (3, 4, 3), (3, 4, 4)])),
        (
            "zoomed in, larger",
            512,
            at(0.01, -0.02, 3.0),
            3,
            ZOOM_RANGE,
            ids(&[(3, 3, 3), (3, 3, 4), (3, 4, 3), (3, 4, 4), (3, 2, 3), (3, 2, 4), (3, 5, 3), (3, 5, 4)]),
        ),
        (
            "pitched",
            128,
            pitched(0.0),
            8,
            ZOOM_RANGE,
            ids(&[(6, 32, 31), (6, 31, 31), (10, 511, 512), (10, 512, 512), (10, 511, 513), (10, 512, 513)]),
        ),
        (
            "pitched and turned",
            128,
            pitched(45.0),
            8,
            ZOOM_RANGE,
            ids(&[(7, 64, 64), (7, 64, 63), (7, 63, 63), (10, 510, 512), (10, 511, 512), (10, 511, 513)]),
        ),
        // Past the Mercator square there are no tiles: they're chosen around
        // the center brought back to the square's edge.
        (
            "over the south pole",
            512,
            at(-90.0, 0.0, 1.6),
            5,
            ZOOM_RANGE,
            south_pole_row.iter().map(|&(x, y)| os(5, x, y)).collect(),
        ),
        (
            "east of the antimeridian",
            128,
            at(-0.001, 179.99, 5.0),
            5,
            ZOOM_RANGE,
            vec![os(5, 31, 16), os(5, 31, 15), osw(5, 1, 5, 0, 16), osw(5, 1, 5, 0, 15)],
        ),
        (
            "west of the antimeridian",
            128,
            at(0.001, -179.99, 5.0),
            5,
            ZOOM_RANGE,
            vec![os(5, 0, 15), os(5, 0, 16), osw(5, -1, 5, 31, 15), osw(5, -1, 5, 31, 16)],
        ),
        (
            "at the zoom it hands off to Mercator",
            128,
            at(-0.087, -179.73, 11.0),
            11,
            Range::new(0, 15),
            vec![os(11, 1, 1024)],
        ),
    ];
    for (what, size, camera, z, zoom_range, tiles) in cases {
        let transform = globe(size, &camera);
        assert_eq!(tiles, tile_cover(&params(&transform), z, zoom_range, None), "{what}");
    }
}

#[test]
fn the_globe_hides_its_far_side() {
    let transform = globe(512, &at(0.0, 0.0, 3.0));
    let cover = tile_cover(&params(&transform), 3, ZOOM_RANGE, None);
    for tile in [os(3, 3, 3), os(3, 4, 4)] {
        assert!(cover.contains(&tile), "{tile:?}");
    }
    // Longitudes 135 to 180 at the equator.
    for tile in [os(3, 7, 3), os(3, 0, 4)] {
        assert!(!cover.contains(&tile), "{tile:?}");
    }
    assert!(cover.len() < 64);
}

/// A center that crosses the antimeridian keeps covering the same tiles.
#[test]
fn the_globe_cover_survives_crossing_the_antimeridian() {
    let mut transform = globe(512, &at(0.0, 179.0, 1.0));
    let cover = |transform: &Transform| {
        let mut tiles = tile_cover(&params(transform), 1, ZOOM_RANGE, None);
        tiles.sort();
        tiles
    };
    let east = cover(&transform);
    assert_eq!(4, east.len());
    transform.jump_to(&at(0.0, -179.0, 1.0));
    assert_eq!(east, cover(&transform));
}

/// A center spun into another world copy covers the same tiles, in the
/// same order, moved into that copy.
#[test]
fn the_globe_cover_follows_the_center_into_other_world_copies() {
    let mut transform = globe(512, &CameraOptions { pitch: Some(50.0), ..at(10.0, 20.0, 6.0) });
    let home = tile_cover(&params(&transform), 6, ZOOM_RANGE, None);
    for step in 1..=6 {
        transform
            .jump_to(&CameraOptions { center: Some(ll(10.0, 20.0 + 120.0 * f64::from(step))), ..Default::default() });
    }
    assert_abs_diff_eq!(740.0, transform.view().center(WrapMode::Unwrapped).longitude(), epsilon = 1e-9);
    let spun = tile_cover(&params(&transform), 6, ZOOM_RANGE, None);
    let moved: Vec<_> = home.iter().map(|tile| OverscaledTileID { wrap: tile.wrap + 2, ..*tile }).collect();
    assert_eq!(moved, spun);
}

/// On the globe, the level of detail falls off from the map's zoom and only
/// then meets the source's maximum, and raster sources round their zoom.
#[test]
fn the_globe_cover_of_a_source_falls_off_from_the_maps_zoom() {
    struct Case {
        what: &'static str,
        zoom: f64,
        pitch: f64,
        tile_size: u16,
        max_zoom: u8,
        raster: bool,
        expected: Vec<CanonicalTileID>,
    }
    let cases = vec![
        Case {
            what: "overzoomed",
            zoom: 10.5,
            pitch: 60.0,
            tile_size: 512,
            max_zoom: 8,
            raster: false,
            expected: vec![cn(8, 135, 113), cn(8, 134, 113), cn(8, 134, 112)],
        },
        Case {
            what: "overzoomed to the horizon",
            zoom: 10.5,
            pitch: 75.0,
            tile_size: 512,
            max_zoom: 8,
            raster: false,
            expected: vec![cn(8, 135, 113), cn(8, 134, 113), cn(8, 135, 112), cn(8, 134, 112), cn(5, 16, 13)],
        },
        Case {
            what: "low max zoom",
            zoom: 10.0,
            pitch: 60.0,
            tile_size: 512,
            max_zoom: 4,
            raster: false,
            expected: vec![cn(4, 8, 7), cn(4, 8, 6)],
        },
        Case {
            what: "raster rounding up",
            zoom: 5.6,
            pitch: 60.0,
            tile_size: 256,
            max_zoom: 22,
            raster: true,
            expected: vec![
                cn(7, 67, 56),
                cn(7, 67, 57),
                cn(7, 68, 56),
                cn(7, 66, 56),
                cn(7, 68, 57),
                cn(7, 66, 57),
                cn(7, 67, 58),
                cn(7, 69, 56),
                cn(7, 68, 58),
                cn(7, 66, 58),
                cn(7, 65, 56),
                cn(6, 35, 26),
                cn(6, 34, 27),
                cn(6, 34, 26),
                cn(6, 33, 27),
                cn(6, 33, 26),
                cn(6, 32, 27),
                cn(6, 32, 26),
                cn(5, 18, 12),
                cn(5, 17, 12),
                cn(5, 16, 12),
                cn(5, 15, 12),
            ],
        },
        Case {
            what: "raster rounding down",
            zoom: 5.3,
            pitch: 60.0,
            tile_size: 256,
            max_zoom: 22,
            raster: true,
            expected: vec![
                cn(6, 33, 28),
                cn(6, 34, 28),
                cn(6, 33, 27),
                cn(6, 34, 27),
                cn(6, 32, 28),
                cn(6, 32, 27),
                cn(6, 33, 26),
                cn(6, 35, 27),
                cn(6, 34, 26),
                cn(6, 32, 26),
                cn(6, 35, 26),
                cn(5, 18, 12),
                cn(5, 17, 12),
                cn(5, 16, 12),
                cn(5, 15, 12),
                cn(7, 66, 58),
                cn(7, 67, 58),
                cn(7, 68, 58),
            ],
        },
    ];
    for case in &cases {
        let transform = globe(512, &CameraOptions { pitch: Some(case.pitch), ..at(20.0, 10.0, case.zoom) });
        // As a source's tiles ask for them.
        let covering_zoom = covering_zoom_level(case.zoom, case.raster, case.tile_size);
        let ideal_zoom = std::cmp::min(i32::from(case.max_zoom), covering_zoom) as u8;
        let mut parameters = params(&transform);
        parameters.requested_zoom = Some(case.zoom + (512.0 / f64::from(case.tile_size)).log2());
        parameters.round_zoom = case.raster;
        let tiles = tile_cover(
            &parameters,
            ideal_zoom,
            Range::new(0, case.max_zoom),
            Some(if case.raster { ideal_zoom } else { covering_zoom as u8 }),
        );
        assert!(tiles.iter().all(|tile| tile.wrap == 0), "{}: {tiles:?}", case.what);
        let canonical: Vec<_> = tiles.iter().map(|tile| tile.canonical).collect();
        assert_eq!(case.expected, canonical, "{}", case.what);
    }
}

/// The zoom range and tile size of a source.
#[derive(Clone, Copy)]
struct Options {
    min_zoom: u8,
    max_zoom: u8,
    tile_size: u16,
    /// Whether the source cuts overscaled tiles.
    overscale: bool,
}

const DEFAULT_OPTIONS: Options = Options { min_zoom: 1, max_zoom: 10, tile_size: 512, overscale: false };

/// A Mercator camera that pitches up to 85 degrees.
#[derive(Clone, Copy)]
struct Camera {
    size: (u32, u32),
    /// Longitude, then latitude.
    center: (f64, f64),
    zoom: f64,
    pitch: f64,
    bearing: f64,
    padding_top: f64,
    elevation: f64,
    fov: Option<f64>,
}

impl Camera {
    const fn new(size: (u32, u32), center: (f64, f64), zoom: f64) -> Self {
        Camera { size, center, zoom, pitch: 0.0, bearing: 0.0, padding_top: 0.0, elevation: 0.0, fov: None }
    }

    fn transform(&self) -> Transform {
        let mut transform = transform(self.size.0, self.size.1);
        transform
            .set_limits(CameraLimits { max_pitch: mln_style::math::deg2rad(85.0), ..*transform.state().limits() })
            .unwrap();
        transform.jump_to(&CameraOptions {
            center: Some(ll(self.center.1, self.center.0)),
            center_altitude: Some(self.elevation),
            padding: Some(EdgeInsets::new(self.padding_top, 0.0, 0.0, 0.0)),
            zoom: Some(self.zoom),
            pitch: Some(self.pitch),
            bearing: Some(self.bearing),
            fov: self.fov,
            ..Default::default()
        });
        transform
    }
}

/// The parameters, the nominal zoom, the zoom range and the overscaled zoom
/// of the cover of the view of `transform` for a source with `options`, as
/// a source's tiles ask for it.
fn source_cover(transform: &Transform, options: Options) -> (TileCoverParameters, u8, Range<u8>, Option<u8>) {
    let zoom = transform.view().zoom();
    let desired = covering_zoom_level(zoom, false, options.tile_size).max(0) as u8;
    let mut parameters = params(transform);
    parameters.requested_zoom = Some(zoom + (512.0 / f64::from(options.tile_size)).log2());
    let range = Range::new(options.min_zoom, options.max_zoom);
    (parameters, desired.min(options.max_zoom), range, options.overscale.then_some(desired))
}

/// The cover over terrain of the view of `transform` for a source with
/// `options`, culled by `ranges`.
fn terrain_cover_of(transform: &Transform, options: Options, ranges: &ElevationRanges) -> Vec<OverscaledTileID> {
    let (parameters, z, range, overscaled_z) = source_cover(transform, options);
    terrain_tile_cover(&parameters, z, range, overscaled_z, ranges)
}

fn terrain_cover(camera: &Camera, options: Options, ranges: &ElevationRanges) -> Vec<OverscaledTileID> {
    terrain_cover_of(&camera.transform(), options, ranges)
}

/// How a Mercator cover picks each tile's zoom.
#[derive(Clone, Copy)]
enum Zoom {
    /// By its distance from the camera, as over terrain.
    ByDistance,
    /// The cover's zoom, without a zoom function.
    Fixed,
}

/// Over flat terrain, each tile's zoom falls off with its distance from the
/// camera at any pitch; without a zoom function, each tile is at the
/// cover's zoom. Either way, the tiles come nearest the camera first.
#[test]
fn a_mercator_cover_holds_the_tiles_a_source_shows() {
    use Zoom::{ByDistance, Fixed};
    let flat = ElevationRanges::default();
    let cover = |camera: &Camera, options, zoom| match zoom {
        ByDistance => terrain_cover(camera, options, &flat),
        Fixed => {
            let (parameters, z, range, overscaled_z) = source_cover(&camera.transform(), options);
            mercator_covering_tiles(&parameters, z, range, overscaled_z, &flat, None)
        }
    };
    // Centers a hair off the tiles' corners, so the order doesn't hang on
    // precision.
    let camera = Camera::new((200, 200), (-0.01, 0.01), 0.0);
    let wide = Camera { size: (2048, 128), zoom: 9.0, padding_top: 16.0, ..camera };
    let pitched = Camera { size: (1024, 768), center: (56.90, 48.20), zoom: 5.1, pitch: 60.0, bearing: 32.0, ..camera };
    let tall = Camera { size: (50, 1000), center: (20.918, 39.232), zoom: 8.0, pitch: 85.0, ..camera };
    let turned = Camera { size: (300, 50), center: (25.02, 60.15), zoom: 8.0, pitch: 60.0, bearing: 45.0, ..camera };
    let overscaled = Options { min_zoom: 1, max_zoom: 15, tile_size: 512, overscale: true };
    // (what, camera, options, zoom, tiles)
    let cases = [
        ("below the zoom range", camera, DEFAULT_OPTIONS, ByDistance, vec![]),
        (
            "at zoom 1",
            Camera { zoom: 1.0, ..camera },
            DEFAULT_OPTIONS,
            ByDistance,
            ids(&[(1, 0, 0), (1, 1, 0), (1, 0, 1), (1, 1, 1)]),
        ),
        (
            "at zoom 2.4",
            Camera { zoom: 2.4, ..camera },
            DEFAULT_OPTIONS,
            ByDistance,
            ids(&[(2, 1, 1), (2, 2, 1), (2, 1, 2), (2, 2, 2)]),
        ),
        (
            "at zoom 10",
            Camera { zoom: 10.0, ..camera },
            DEFAULT_OPTIONS,
            ByDistance,
            ids(&[(10, 511, 511), (10, 512, 511), (10, 511, 512), (10, 512, 512)]),
        ),
        (
            "past the maximum zoom",
            Camera { zoom: 11.0, ..camera },
            DEFAULT_OPTIONS,
            ByDistance,
            ids(&[(10, 511, 511), (10, 512, 511), (10, 511, 512), (10, 512, 512)]),
        ),
        (
            "wide and padded",
            wide,
            DEFAULT_OPTIONS,
            Fixed,
            ids(&[
                (9, 255, 255),
                (9, 256, 255),
                (9, 255, 256),
                (9, 256, 256),
                (9, 254, 255),
                (9, 254, 256),
                (9, 257, 255),
                (9, 257, 256),
                (9, 253, 255),
                (9, 253, 256),
            ]),
        ),
        (
            "pitched and turned",
            pitched,
            DEFAULT_OPTIONS,
            Fixed,
            ids(&[
                (5, 21, 11),
                (5, 20, 11),
                (5, 21, 10),
                (5, 20, 10),
                (5, 21, 12),
                (5, 22, 11),
                (5, 20, 12),
                (5, 22, 10),
                (5, 21, 9),
                (5, 20, 9),
                (5, 22, 9),
                (5, 23, 10),
                (5, 21, 8),
                (5, 20, 8),
                (5, 23, 9),
                (5, 22, 8),
                (5, 23, 8),
                (5, 21, 7),
                (5, 20, 7),
                (5, 24, 9),
                (5, 22, 7),
            ]),
        ),
        (
            "tall and pitched to the horizon",
            tall,
            DEFAULT_OPTIONS,
            ByDistance,
            ids(&[(8, 142, 98), (7, 71, 48), (5, 17, 11), (5, 17, 10), (9, 285, 198), (9, 285, 199)]),
        ),
        ("short and turned", turned, DEFAULT_OPTIONS, Fixed, ids(&[(8, 145, 74), (8, 145, 73), (8, 146, 74)])),
        (
            "narrow and turned",
            Camera { size: (50, 300), ..turned },
            DEFAULT_OPTIONS,
            Fixed,
            ids(&[(8, 145, 74), (8, 145, 73), (8, 146, 74), (8, 146, 73)]),
        ),
        (
            "of a source of zoom 0 alone",
            Camera::new((200, 200), (0.01, 0.01), 8.0),
            Options { min_zoom: 0, max_zoom: 0, tile_size: 512, overscale: false },
            ByDistance,
            ids(&[(0, 0, 0)]),
        ),
        (
            "over a raised center",
            Camera { elevation: 20000.0, ..Camera::new((128, 128), (0.03, 0.0915), 11.0) },
            overscaled,
            Fixed,
            ids(&[(11, 1024, 1023), (11, 1023, 1023)]),
        ),
        (
            "at the antimeridian",
            Camera::new((128, 128), (-179.73, -0.087), 11.0),
            overscaled,
            ByDistance,
            ids(&[(11, 1, 1024)]),
        ),
        (
            "at the antimeridian, north",
            Camera::new((128, 128), (-179.73, 60.02), 11.0),
            overscaled,
            ByDistance,
            ids(&[(11, 1, 594)]),
        ),
        (
            "at the antimeridian, far north",
            Camera::new((128, 128), (-179.73, 85.028), 11.0),
            overscaled,
            ByDistance,
            ids(&[(11, 1, 1)]),
        ),
        (
            "far from the antimeridian",
            Camera::new((128, 128), (-58.97, 60.02), 11.0),
            overscaled,
            ByDistance,
            ids(&[(11, 688, 594)]),
        ),
        (
            "on the equator",
            Camera::new((128, 128), (-58.97, -0.087), 11.0),
            overscaled,
            ByDistance,
            ids(&[(11, 688, 1024)]),
        ),
    ];
    for (what, camera, options, zoom, tiles) in cases {
        assert_eq!(tiles, cover(&camera, options, zoom), "{what}");
    }
}

/// A source that cuts overscaled tiles loads the tiles at its maximum zoom
/// overscaled.
#[test]
fn a_cover_over_terrain_overscales_the_tiles_at_the_maximum_zoom() {
    let options = Options { min_zoom: 1, max_zoom: 10, tile_size: 256, overscale: true };
    let camera = Camera { pitch: 85.0, fov: Some(10.0), ..Camera::new((10, 400), (-0.01, 0.01), 10.0) };
    let tiles = terrain_cover(&camera, options, &ElevationRanges::default());
    assert_ne!(tiles, Vec::<OverscaledTileID>::new());
    for tile in &tiles {
        assert!(tile.overscaled_z >= tile.canonical.z, "{tile}");
    }
}

#[test]
fn raised_tiles_stay_where_flat_ones_are_culled() {
    let options = Options { min_zoom: 0, max_zoom: 22, tile_size: 512, overscale: false };
    let camera = Camera { pitch: 60.0, ..Camera::new((512, 512), (10.0, 45.0), 14.0) };
    let flat = terrain_cover(&camera, options, &ElevationRanges::default());

    // Mountains 900 m high everywhere, as far as the DEM's root tile
    // says: 260 px at this zoom, below the camera's 380.
    let mut mountains = ElevationRanges::default();
    mountains.insert(cn(0, 0, 0), 0.0, 900.0);
    let raised = terrain_cover(&camera, options, &mountains);

    // Raised ground in front of the camera, below the bottom edge of the
    // view, rises into it; the zoom of a tile doesn't hang on its range.
    for tile in &flat {
        assert!(raised.contains(tile), "{tile}");
    }
    let center_y = Projection::project(&ll(45.0, 10.0), 1.0 / constants::TILE_SIZE_D).y;
    let added: Vec<_> = raised.iter().filter(|tile| !flat.contains(tile)).collect();
    assert_ne!(added, Vec::<&OverscaledTileID>::new());
    for tile in added {
        let top = f64::from(tile.canonical.y) / f64::from(1u32 << tile.canonical.z);
        assert!(top > center_y, "{tile} is south of the center");
    }

    // Ground known to be lower than the camera allows near the horizon
    // culls tiles that the flat allowance keeps.
    let mut sea = ElevationRanges::default();
    sea.insert(cn(0, 0, 0), 0.0, 0.0);
    let horizon = Camera { pitch: 80.0, ..camera };
    let sea_level = terrain_cover(&horizon, options, &sea);
    let allowance = terrain_cover(&horizon, options, &ElevationRanges::default());
    assert!(sea_level.iter().all(|tile| allowance.contains(tile)));
}

/// A globe view of `camera`.
fn globe_of(camera: &Camera) -> Transform {
    let mut transform = camera.transform();
    transform.set_projection(ProjectionDefinition::from_name("vertical-perspective").into());
    assert!(transform.view().is_globe());
    transform
}

/// On the globe, ground 3,000 m up under the bottom edge of a pitched
/// view rises into it: the cover keeps the tiles there, which a volume at
/// sea level culls.
#[test]
fn the_globe_cover_keeps_tiles_its_ranges_raise() {
    let options = Options { min_zoom: 0, max_zoom: 22, tile_size: 512, overscale: false };
    // The bottom edge of the view sees a row of tiles' north edge,
    // which the ground there raised by 3,000 m brings into view.
    let transform = globe_of(&Camera { pitch: 60.0, ..Camera::new((512, 512), (10.0, 45.16), 9.0) });
    let mut sea = ElevationRanges::default();
    sea.insert(cn(0, 0, 0), 0.0, 0.0);
    let mut mountains = ElevationRanges::default();
    mountains.insert(cn(0, 0, 0), 0.0, 3000.0);
    let (sea_level, raised) =
        (terrain_cover_of(&transform, options, &sea), terrain_cover_of(&transform, options, &mountains));
    assert_ne!(Vec::<OverscaledTileID>::new(), sea_level);

    for tile in &sea_level {
        assert!(raised.contains(tile), "{tile}");
    }
    let center_y = Projection::project(&ll(45.16, 10.0), 1.0 / constants::TILE_SIZE_D).y;
    let added: Vec<_> = raised.iter().filter(|tile| !sea_level.contains(tile)).collect();
    assert_ne!(added, Vec::<&OverscaledTileID>::new());
    for tile in added {
        let top = f64::from(tile.canonical.y) / f64::from(1u32 << tile.canonical.z);
        assert!(top > center_y, "{tile} is south of the center");
    }
    // Without terrain, the globe's flat allowance culls as before.
    let mut parameters = params(&transform);
    parameters.requested_zoom = Some(transform.view().zoom());
    let z = covering_zoom_level(transform.view().zoom(), false, options.tile_size) as u8;
    let range = Range::new(options.min_zoom, options.max_zoom);
    assert_eq!(
        tile_cover(&parameters, z, range, None),
        terrain_tile_cover(&parameters, z, range, None, &ElevationRanges::default())
    );
}

/// On the globe, mountains past the sea-level horizon rise into a view
/// low over the ground, and the terrain draws them: the cover keeps the
/// tiles under them.
#[test]
fn the_globe_cover_keeps_mountains_past_the_horizon() {
    use crate::camera::VerticalPerspectiveProjection;

    let options = Options { min_zoom: 0, max_zoom: 22, tile_size: 512, overscale: false };
    let transform = globe_of(&Camera { pitch: 80.0, ..Camera::new((512, 512), (10.0, 45.0), 10.0) });
    let view = transform.view();
    let height = 3000.0;
    let mut mountains = ElevationRanges::default();
    mountains.insert(cn(0, 0, 0), 0.0, height as f32);
    let cover = terrain_cover_of(&transform, options, &mountains);

    // Peaks north of the center, behind the sea-level horizon, whose
    // line of sight from the camera clears the sea-level sphere and that
    // the view frames.
    let camera = view.globe_camera_position();
    let peaks: Vec<_> = (1..2000)
        .map(|step| ll(45.0 + f64::from(step) / 200.0, 10.0))
        .filter(|peak| {
            let top = VerticalPerspectiveProjection::surface_vector(peak)
                * (1.0 + height / VerticalPerspectiveProjection::GLOBE_RADIUS_METERS);
            // The point of the line of sight nearest the planet's center
            // is above sea level, or past the peak.
            let ray = top - camera;
            let t = (-camera.dot(ray) / ray.length_squared()).clamp(0.0, 1.0);
            let clear = (camera + ray * t).length() > 1.0;
            let (pixel, clip) = VerticalPerspectiveProjection::lat_lng_to_screen_coordinate(view, peak, height);
            let framed = clip.w > 0.0 && (0.0..512.0).contains(&pixel.x) && (0.0..512.0).contains(&pixel.y);
            view.is_location_occluded(peak) && clear && framed
        })
        .collect();
    assert_ne!(Vec::<LatLng>::new(), peaks);
    for peak in peaks {
        let point = Projection::project(&peak, 1.0 / constants::TILE_SIZE_D);
        let covered = cover.iter().any(|tile| {
            let tiles = f64::from(1u32 << tile.canonical.z);
            (point.x * tiles).floor() == f64::from(tile.canonical.x)
                && (point.y * tiles).floor() == f64::from(tile.canonical.y)
        });
        assert!(covered, "no tile covers {peak:?}");
    }
}

/// Without terrain, the globe's cover measures from sea level, where the
/// ground is: a center raised 3,000 m covers no tile finer than the view
/// shows.
#[test]
fn the_globe_cover_without_terrain_ignores_a_raised_center() {
    let transform =
        globe(512, &CameraOptions { center_altitude: Some(3000.0), pitch: Some(60.0), ..at(45.0, 10.0, 12.0) });
    assert_eq!(
        ids(&[
            (12, 2161, 1473),
            (12, 2162, 1473),
            (12, 2161, 1472),
            (12, 2162, 1472),
            (12, 2160, 1472),
            (10, 540, 367),
            (10, 539, 367),
        ]),
        tile_cover(&params(&transform), 12, Range::new(0, 22), None)
    );
}

/// On the globe, ground wholly below sea level under the camera stays
/// in the cover: at zoom 14 straight down, the horizon plane of the
/// sea-level sphere passes some 1,800 m below the center, above a sea
/// floor 2,500 m down. A tile's volume reaches up to sea level at least.
#[test]
fn the_globe_cover_keeps_the_sea_floor_under_the_camera() {
    let options = Options { min_zoom: 0, max_zoom: 22, tile_size: 512, overscale: false };
    let transform = globe_of(&Camera::new((256, 256), (0.0, 0.0), 14.0));
    let mut sea_floor = ElevationRanges::default();
    sea_floor.insert(cn(0, 0, 0), -2500.0, -2500.0);
    let cover = terrain_cover_of(&transform, options, &sea_floor);
    assert_eq!(cover, terrain_cover_of(&transform, options, &ElevationRanges::default()));
    assert_ne!(Vec::<OverscaledTileID>::new(), cover);
}
