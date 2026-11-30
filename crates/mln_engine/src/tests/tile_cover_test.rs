// The gtest groups `TileCover`, `TileCoverStream` and `TileCount` are the
// modules `tile_cover`, `tile_cover_stream` and `tile_count`.

use approx::assert_abs_diff_eq;
use geo_types::{Geometry, LineString, MultiLineString, MultiPoint, MultiPolygon, Point, Polygon};
use mln_style::constants;
use mln_style::geo::{LatLng, LatLngBounds, WrapMode};
use mln_style::range::Range;
use mln_style::size::Size;
use mln_style::tile_id::CanonicalTileID;
use mln_style::types::ProjectionDefinition;

use crate::camera::transform::Transform;
use crate::camera::{CameraLimits, CameraOptions, ConstrainMode};
use crate::geo::EdgeInsets;
use crate::tile::{OverscaledTileID, UnwrappedTileID};
use crate::tile_store::TileLodMode;
use crate::tile_store::tile_cover::{
    TileCover, TileCoverParameters, covering_zoom_level, tile_count_bounds, tile_cover, tile_cover_bounds,
    tile_cover_geometry,
};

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

fn p(x: f64, y: f64) -> Point<f64> {
    Point::new(x, y)
}

fn points(coords: &[(f64, f64)]) -> LineString<f64> {
    coords.iter().copied().collect()
}

/// The polygon of `rings`, the exterior first.
fn polygon(rings: Vec<LineString<f64>>) -> Polygon<f64> {
    let mut rings = rings.into_iter();
    Polygon::new(rings.next().expect("an exterior"), rings.collect())
}

/// `Transform transform;`
fn new_transform() -> Transform {
    Transform::new(ConstrainMode::HeightOnly)
}

/// `Transform transform; transform.resize({width, height});`
fn transform(width: u32, height: u32) -> Transform {
    let mut transform = new_transform();
    transform.resize(Size::new(width, height)).unwrap();
    transform
}

fn params(transform: &Transform) -> TileCoverParameters {
    TileCoverParameters::new(transform.view().clone())
}

fn san_francisco() -> LatLngBounds {
    LatLngBounds::hull(ll(37.6609, -122.5744), ll(37.8271, -122.3204))
}

fn san_francisco_wrapped() -> LatLngBounds {
    LatLngBounds::hull(ll(37.6609, 238.5744), ll(37.8271, 238.3204))
}

/// A stand-in for `std::rand()` in the fuzz tests: a fixed-seed LCG (the C
/// standard's sample `rand`), so runs are reproducible. C++ seeds libc
/// `rand` with `time(nullptr)`.
struct Lcg(u32);

impl Lcg {
    fn rand(&mut self) -> usize {
        self.0 = self.0.wrapping_mul(1_103_515_245).wrapping_add(12345);
        ((self.0 >> 16) & 0x7fff) as usize
    }
}

mod tile_cover {
    use super::*;

    // gtest: TileCover.Empty
    #[test]
    fn empty() {
        assert_eq!(Vec::<UnwrappedTileID>::new(), tile_cover_bounds(&LatLngBounds::empty(), 0));
    }

    // gtest: TileCover.Arctic
    #[test]
    fn arctic() {
        assert_eq!(
            Vec::<UnwrappedTileID>::new(),
            tile_cover_bounds(&LatLngBounds::hull(ll(86.0, -180.0), ll(90.0, 180.0)), 0)
        );
    }

    // gtest: TileCover.Antarctic
    #[test]
    fn antarctic() {
        assert_eq!(
            Vec::<UnwrappedTileID>::new(),
            tile_cover_bounds(&LatLngBounds::hull(ll(-86.0, -180.0), ll(-90.0, 180.0)), 0)
        );
    }

    // gtest: TileCover.WorldZ0
    #[test]
    fn world_z0() {
        assert_eq!(vec![uw(0, 0, 0)], tile_cover_bounds(&LatLngBounds::world(), 0));
    }

    // gtest: TileCover.Pitch
    #[test]
    fn pitch() {
        let mut transform = transform(512, 512);
        // slightly offset center so that tile order is better defined

        transform.jump_to(&CameraOptions {
            center: Some(ll(0.1, -0.1)),
            zoom: Some(2.0),
            bearing: Some(5.0),
            pitch: Some(40.0),
            ..Default::default()
        });

        assert_eq!(
            vec![os(2, 1, 1), os(2, 2, 1), os(2, 1, 2), os(2, 2, 2)],
            tile_cover(&params(&transform), 2, ZOOM_RANGE, None)
        );

        let mut params = params(&transform);
        params.tile_lod_mode = TileLodMode::Distance;
        assert_eq!(vec![os(2, 1, 2), os(2, 2, 2), os(2, 1, 1), os(2, 2, 1)], tile_cover(&params, 2, ZOOM_RANGE, None));
    }

    // gtest: TileCover.PitchIssue15442
    #[test]
    fn pitch_issue15442() {
        let mut transform = transform(412, 691);

        transform.jump_to(&CameraOptions {
            center: Some(ll(59.116_898_740_996_106, 91.565_660_781_803_62)),
            zoom: Some(2.055_112_674_841_721_4),
            bearing: Some(mln_style::math::rad2deg(0.749_639_382_565_672_6)),
            pitch: Some(mln_style::math::rad2deg(1.047_197_551_196_597_6)),
            ..Default::default()
        });

        assert_eq!(
            vec![os(2, 3, 1), os(2, 2, 1), os(2, 3, 0), os(2, 2, 0), osw(2, 1, 2, 0, 0), osw(2, 1, 2, 1, 0)],
            tile_cover(&params(&transform), 2, ZOOM_RANGE, None)
        );

        let mut params = params(&transform);
        params.tile_lod_mode = TileLodMode::Distance;
        assert_eq!(
            vec![os(2, 2, 1), os(2, 3, 1), os(2, 2, 0), os(2, 3, 0), osw(2, 1, 2, 0, 0), osw(2, 1, 2, 1, 0)],
            tile_cover(&params, 2, ZOOM_RANGE, None)
        );
    }

    // gtest: TileCover.HighPitch
    #[test]
    fn high_pitch() {
        let mut transform = transform(512, 512);
        // slightly offset center so that tile order is better defined

        transform.jump_to(&CameraOptions {
            center: Some(ll(0.1, -0.1)),
            zoom: Some(2.0),
            bearing: Some(5.0),
            pitch: Some(60.0),
            ..Default::default()
        });

        let mut params = params(&transform);
        params.tile_lod_pitch_threshold = 0.0;
        params.tile_lod_min_radius = 1.0;
        assert_eq!(
            vec![os(2, 1, 1), os(2, 2, 1), os(2, 1, 2), os(2, 2, 2), os(2, 1, 0), os(2, 2, 0), os(2, 3, 0)],
            tile_cover(&params, 2, ZOOM_RANGE, None)
        );
        params.tile_lod_mode = TileLodMode::Distance;
        assert_eq!(
            vec![
                os(2, 1, 1),
                os(2, 2, 1),
                os(3, 3, 4),
                os(3, 3, 5),
                os(2, 1, 0),
                os(2, 2, 0),
                os(3, 4, 4),
                os(2, 3, 0),
                os(3, 4, 5),
                os(3, 5, 4),
            ],
            tile_cover(&params, 2, ZOOM_RANGE, None)
        );
    }

    #[test]
    fn steep_pitch_keeps_the_tiles_whose_buildings_stand_in_view() {
        let mut transform = transform(512, 512);
        transform
            .set_limits(CameraLimits { max_pitch: mln_style::math::deg2rad(90.0), ..*transform.state().limits() })
            .unwrap();
        transform.jump_to(&CameraOptions {
            center: Some(ll(0.0, 0.0)),
            zoom: Some(14.0),
            pitch: Some(80.0),
            ..Default::default()
        });

        // The camera is over the tiles of row 8193. The bottom of the view
        // meets the ground north of them, but tall buildings on them stand
        // in it.
        let cover = tile_cover(&params(&transform), 14, ZOOM_RANGE, None);
        for tile in [os(14, 8191, 8193), os(14, 8192, 8193)] {
            assert!(cover.contains(&tile), "{tile:?} in {cover:?}");
        }
    }

    // gtest: TileCover.PitchOverAllowedByContentInsets
    #[test]
    fn pitch_with_top_padding() {
        let mut transform = transform(512, 512);

        transform.jump_to(&CameraOptions {
            center: Some(ll(0.1, -0.1)),
            padding: Some(EdgeInsets::new(376.0, 0.0, 0.0, 0.0)),
            zoom: Some(8.0),
            bearing: Some(45.0),
            pitch: Some(60.0),
            ..Default::default()
        });
        // The padding moves the center down the view, and keeps the pitch.
        assert_abs_diff_eq!(transform.view().pitch(), mln_style::math::deg2rad(60.0), epsilon = 1e-12);

        assert_eq!(
            vec![os(3, 4, 3), os(3, 3, 3), os(3, 4, 4), os(3, 3, 4), os(3, 4, 2), os(3, 5, 3), os(3, 5, 2)],
            tile_cover(&params(&transform), 3, ZOOM_RANGE, None)
        );

        let mut params = params(&transform);
        params.tile_lod_mode = TileLodMode::Distance;
        assert_eq!(
            vec![os(3, 3, 4), os(3, 3, 3), os(3, 4, 4), os(3, 4, 3), os(3, 4, 2), os(3, 5, 3), os(3, 5, 2)],
            tile_cover(&params, 3, ZOOM_RANGE, None)
        );
    }

    // gtest: TileCover.PitchWithLargerResultSet
    #[test]
    fn pitch_with_larger_result_set() {
        let mut transform = transform(1024, 768);

        // The values used here triggered the regression with left and right edge
        // selection in tile_cover.cpp scanSpans.
        transform.jump_to(&CameraOptions {
            center: Some(ll(0.1, -0.1)),
            padding: Some(EdgeInsets::new(400.0, 0.0, 0.0, 0.0)),
            zoom: Some(5.0),
            bearing: Some(-142.263_000_000_352_92),
            pitch: Some(60.0),
            ..Default::default()
        });

        let cover = tile_cover(&params(&transform), 5, ZOOM_RANGE, None);
        // Returned vector has above 100 elements, we check first 16 as there is a
        // plan to return lower LOD for distant tiles.
        assert_eq!(
            vec![
                os(5, 15, 16),
                os(5, 15, 17),
                os(5, 14, 16),
                os(5, 14, 17),
                os(5, 16, 16),
                os(5, 16, 17),
                os(5, 15, 15),
                os(5, 14, 15),
                os(5, 15, 18),
                os(5, 14, 18),
                os(5, 16, 15),
                os(5, 13, 16),
                os(5, 13, 17),
                os(5, 16, 18),
                os(5, 13, 18),
                os(5, 15, 19),
            ],
            cover[..16].to_vec()
        );
    }

    // gtest: TileCover.WorldZ1
    #[test]
    fn world_z1() {
        assert_eq!(
            vec![uw(1, 0, 0), uw(1, 0, 1), uw(1, 1, 0), uw(1, 1, 1)],
            tile_cover_bounds(&LatLngBounds::world(), 1)
        );
    }

    // gtest: TileCover.SingletonZ0
    #[test]
    fn singleton_z0() {
        assert_eq!(Vec::<UnwrappedTileID>::new(), tile_cover_bounds(&LatLngBounds::singleton(ll(0.0, 0.0)), 0));
    }

    // gtest: TileCover.SingletonZ1
    #[test]
    fn singleton_z1() {
        assert_eq!(Vec::<UnwrappedTileID>::new(), tile_cover_bounds(&LatLngBounds::singleton(ll(0.0, 0.0)), 1));
    }

    // gtest: TileCover.CoordinatesAreUnwrapped
    #[test]
    fn coordinates_are_unwrapped() {
        let mut transform = transform(512, 512);
        transform.jump_to(&CameraOptions { center: Some(ll(0.1, -180.1)), zoom: Some(1.0), ..Default::default() });

        assert_eq!(
            vec![osw(1, 0, 1, 1, 0), osw(1, 1, 1, 0, 0), osw(1, 0, 1, 1, 1), osw(1, 1, 1, 0, 1)],
            tile_cover(&params(&transform), 1, ZOOM_RANGE, None)
        );

        let mut params = params(&transform);
        params.tile_lod_mode = TileLodMode::Distance;
        assert_eq!(
            vec![osw(1, 0, 1, 1, 0), osw(1, 1, 1, 0, 0), osw(1, 0, 1, 1, 1), osw(1, 1, 1, 0, 1)],
            tile_cover(&params, 1, ZOOM_RANGE, None)
        );
    }

    // gtest: TileCover.DifferentOverscaledZ
    #[test]
    fn different_overscaled_z() {
        let mut transform = transform(512, 512);
        // slightly offset center so that tile order is better defined

        transform.jump_to(&CameraOptions { center: Some(ll(0.1, -0.1)), zoom: Some(2.0), ..Default::default() });

        assert_eq!(
            vec![osw(3, 0, 2, 1, 1), osw(3, 0, 2, 2, 1), osw(3, 0, 2, 1, 2), osw(3, 0, 2, 2, 2)],
            tile_cover(&params(&transform), 2, ZOOM_RANGE, Some(3))
        );

        let mut params = params(&transform);
        params.tile_lod_mode = TileLodMode::Distance;
        assert_eq!(
            vec![osw(3, 0, 2, 1, 1), osw(3, 0, 2, 2, 1), osw(3, 0, 2, 1, 2), osw(3, 0, 2, 2, 2)],
            tile_cover(&params, 2, ZOOM_RANGE, Some(3))
        );
    }

    // gtest: TileCover.DifferentOverscaledZWithPitch
    #[test]
    fn different_overscaled_z_with_pitch() {
        let mut transform = transform(512, 512);
        transform.jump_to(&CameraOptions {
            center: Some(ll(30.0, -10.0)),
            zoom: Some(3.5),
            pitch: Some(61.0),
            ..Default::default()
        });

        let expected = vec![
            osw(5, 0, 3, 3, 3),
            osw(5, 0, 3, 4, 3),
            osw(5, 0, 3, 3, 2),
            osw(5, 0, 3, 4, 2),
            osw(5, 0, 3, 3, 1),
            osw(5, 0, 3, 4, 1),
            osw(5, 0, 3, 2, 1),
        ];
        assert_eq!(expected, tile_cover(&params(&transform), 3, ZOOM_RANGE, Some(5)));

        let mut params = params(&transform);
        params.tile_lod_mode = TileLodMode::Distance;
        assert_eq!(expected, tile_cover(&params, 3, ZOOM_RANGE, Some(5)));
    }

    // gtest: TileCover.DifferentOverscaledZWrapped
    #[test]
    fn different_overscaled_z_wrapped() {
        let mut transform = transform(512, 512);
        transform.jump_to(&CameraOptions { center: Some(ll(0.1, -180.1)), zoom: Some(1.0), ..Default::default() });

        assert_eq!(
            vec![osw(2, 0, 1, 1, 0), osw(2, 1, 1, 0, 0), osw(2, 0, 1, 1, 1), osw(2, 1, 1, 0, 1)],
            tile_cover(&params(&transform), 1, ZOOM_RANGE, Some(2))
        );

        let mut params = params(&transform);
        params.tile_lod_mode = TileLodMode::Distance;
        assert_eq!(
            vec![osw(2, 0, 1, 1, 0), osw(2, 1, 1, 0, 0), osw(2, 0, 1, 1, 1), osw(2, 1, 1, 0, 1)],
            tile_cover(&params, 1, ZOOM_RANGE, Some(2))
        );
    }

    // gtest: TileCover.SanFranciscoZ0
    #[test]
    fn san_francisco_z0() {
        assert_eq!(vec![uw(0, 0, 0)], tile_cover_bounds(&san_francisco(), 0));
    }

    // gtest: TileCover.SanFranciscoZ10
    #[test]
    fn san_francisco_z10() {
        assert_eq!(
            vec![uw(10, 163, 395), uw(10, 163, 396), uw(10, 164, 395), uw(10, 164, 396)],
            tile_cover_bounds(&san_francisco(), 10)
        );
    }

    // gtest: TileCover.SanFranciscoZ0Wrapped
    #[test]
    fn san_francisco_z0_wrapped() {
        assert_eq!(vec![uw(0, 1, 0)], tile_cover_bounds(&san_francisco_wrapped(), 0));
    }

    // gtest: TileCover.GeomPoint
    #[test]
    fn geom_point() {
        let point = p(-122.5744, 37.6609);

        assert_eq!(vec![uw(2, 0, 1)], tile_cover_geometry(&Geometry::Point(point), 2).unwrap());
    }

    // gtest: TileCover.GeomMultiPoint
    #[test]
    fn geom_multi_point() {
        let points = MultiPoint(points(&[(-122.5, 37.76), (-122.4, 37.76)]).into_points());

        assert_eq!(
            vec![uw(20, 167_480, 405_351), uw(20, 167_772, 405_351)],
            tile_cover_geometry(&Geometry::MultiPoint(points), 20).unwrap()
        );
    }

    // gtest: TileCover.GeomLineZ10
    #[test]
    fn geom_line_z10() {
        let line: LineString<f64> = points(&[
            (-121.493_682_861_328_12, 38.579_037_146_674_59),
            (-122.442_283_630_371_1, 37.773_157_169_570_695),
        ]);
        let line_cover = tile_cover_geometry(&Geometry::LineString(line), 10).unwrap();
        assert_eq!(
            vec![
                uw(10, 166, 392),
                uw(10, 165, 393),
                uw(10, 166, 393),
                uw(10, 164, 394),
                uw(10, 165, 394),
                uw(10, 163, 395),
                uw(10, 164, 395),
            ],
            line_cover
        );
    }

    // gtest: TileCover.GeomLineRegression11870
    #[test]
    fn geom_line_regression11870() {
        let line: LineString<f64> = points(&[
            (-121.506_390_000_000_1, 40.470_099_999_999_945),
            (-121.506_530_000_000_1, 40.470_369_999_999_946),
            (-121.506_590_000_000_1, 40.470_519_999_999_944),
        ]);
        let line_cover = tile_cover_geometry(&Geometry::LineString(line), 14).unwrap();
        assert_eq!(vec![uw(14, 2662, 6174)], line_cover);
    }

    // gtest: TileCover.WrappedGeomLineZ10
    #[test]
    fn wrapped_geom_line_z10() {
        let line: LineString<f64> =
            points(&[(-179.933_429_145_813, 38.892_101_707_724_315), (-180.023_944_854_736_33, 38.892_034_903_118_32)]);
        let line_cover = tile_cover_geometry(&Geometry::LineString(line), 10).unwrap();
        assert_eq!(vec![uw(10, -1, 391), uw(10, 0, 391)], line_cover);

        let line: LineString<f64> =
            points(&[(179.933_429_145_813, 38.892_101_707_724_315), (180.023_944_854_736_33, 38.892_034_903_118_32)]);
        let line_cover = tile_cover_geometry(&Geometry::LineString(line), 10).unwrap();
        assert_eq!(vec![uw(10, 1023, 391), uw(10, 1024, 391)], line_cover);
    }

    // gtest: TileCover.GeomMultiLineString
    #[test]
    fn geom_multi_line_string() {
        let geom = MultiLineString(vec![
            points(&[(-122.5, 37.76), (-122.4, 37.76)]),
            points(&[(-122.5, 37.72), (-122.4, 37.72)]),
        ]);

        assert_eq!(
            vec![
                uw(14, 2616, 6333),
                uw(14, 2617, 6333),
                uw(14, 2618, 6333),
                uw(14, 2619, 6333),
                uw(14, 2620, 6333),
                uw(14, 2621, 6333),
                uw(14, 2616, 6335),
                uw(14, 2617, 6335),
                uw(14, 2618, 6335),
                uw(14, 2619, 6335),
                uw(14, 2620, 6335),
                uw(14, 2621, 6335),
            ],
            tile_cover_geometry(&Geometry::MultiLineString(geom), 14).unwrap()
        );
    }

    fn europe_ring() -> LineString<f64> {
        points(&[
            (5.097_656_25, 53.067_626_642_387_374),
            (2.373_046_875, 43.389_081_939_117_496),
            (-4.746_093_75, 48.458_351_882_808_66),
            (-1.494_140_625, 37.090_239_803_072_08),
            (22.587_890_625, 36.244_273_184_939_09),
            (31.640_625, 46.134_170_046_243_26),
            (17.841_796_875, 54.724_620_194_924_5),
            (5.097_656_25, 53.067_626_642_387_374),
        ])
    }

    // gtest: TileCover.GeomPolygon
    #[test]
    fn geom_polygon() {
        let polygon = polygon(vec![
            europe_ring(),
            points(&[
                (19.6875, 49.667_627_822_621_94),
                (22.851_562_5, 43.516_688_535_029_06),
                (13.623_046_875, 45.089_035_564_831_036),
                (16.347_656_25, 39.095_962_936_305_476),
                (5.185_546_875, 41.244_772_343_082_076),
                (8.701_171_874_999_998, 50.233_151_832_472_245),
                (19.6875, 49.667_627_822_621_94),
            ]),
        ]);

        let results = tile_cover_geometry(&Geometry::Polygon(polygon), 8).unwrap();

        assert!(results.contains(&uw(8, 134, 87)));
        assert!(results.contains(&uw(8, 139, 87)));
        // Should have a hole
        assert!(!results.contains(&uw(8, 136, 87)));
    }

    // gtest: TileCover.GeomMultiPolygon
    #[test]
    fn geom_multi_polygon() {
        let multi_polygon = MultiPolygon(vec![
            polygon(vec![europe_ring()]),
            polygon(vec![points(&[
                (59.150_390_625, 45.460_130_637_921_004),
                (65.126_953_125, 41.112_468_789_180_88),
                (69.169_921_875, 47.457_808_530_750_31),
                (63.896_484_375, 50.064_191_736_659_104),
                (59.150_390_625, 45.460_130_637_921_004),
            ])]),
        ]);
        let results = tile_cover_geometry(&Geometry::MultiPolygon(multi_polygon), 8).unwrap();

        assert_eq!(424, results.len());
        assert!(results.contains(&uw(8, 139, 87)));
        assert!(results.contains(&uw(8, 136, 87)));
        assert!(results.contains(&uw(8, 174, 94)));
    }

    // gtest: TileCover.GeomSanFranciscoPoly
    #[test]
    fn geom_san_francisco_poly() {
        let san_francisco_geom = polygon(vec![points(&[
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

        assert_eq!(
            vec![
                uw(12, 654, 1582),
                uw(12, 655, 1582),
                uw(12, 654, 1583),
                uw(12, 655, 1583),
                uw(12, 654, 1584),
                uw(12, 655, 1584),
            ],
            tile_cover_geometry(&Geometry::Polygon(san_francisco_geom), 12).unwrap()
        );
    }

    // gtest: TileCover.GeomInvalid
    #[test]
    fn geom_invalid() {
        // EXPECT_THROW(..., std::domain_error): the LatLng constructor's error.
        let point = p(-122.5744, 97.6609);
        assert_eq!(
            Err(mln_style::error::Error::invalid_argument("latitude must be between -90 and 90")),
            tile_cover_geometry(&Geometry::Point(point), 2)
        );

        let bad_line = points(&[(1.0, 35.0)]);
        assert_eq!(Vec::<UnwrappedTileID>::new(), tile_cover_geometry(&Geometry::LineString(bad_line), 16).unwrap());

        let bad_poly = polygon(vec![points(&[(1.0, 35.0)])]);
        assert_eq!(Vec::<UnwrappedTileID>::new(), tile_cover_geometry(&Geometry::Polygon(bad_poly), 16).unwrap());

        // Should handle open polygons.
        let bad_poly = polygon(vec![points(&[(1.0, 34.2), (1.0, 34.4), (0.5, 34.3)])]);
        assert_eq!(
            vec![uw(10, 513, 407), uw(10, 514, 407), uw(10, 513, 408), uw(10, 514, 408)],
            tile_cover_geometry(&Geometry::Polygon(bad_poly), 10).unwrap()
        );
    }

    // gtest: TileCover.CoveringZoomLevelRoundsForRasterSources
    #[test]
    fn covering_zoom_level_rounds_for_raster_sources() {
        assert_eq!(4, covering_zoom_level(4.6, false, constants::TILE_SIZE_I));
        assert_eq!(5, covering_zoom_level(4.6, true, constants::TILE_SIZE_I));
        assert_eq!(4, covering_zoom_level(4.4, true, constants::TILE_SIZE_I));
        assert_eq!(6, covering_zoom_level(4.6, true, 256));
    }

    // DISABLED_FuzzPoly and DISABLED_FuzzLine loop forever in C++ (manual
    // fuzz harnesses, re-seeding `rand` with the time on every round). The
    // ports are ignored like the C++ tests are disabled, use the fixed-seed
    // `Lcg` instead of `rand`, and stop after a fixed number of rounds so
    // `--include-ignored` terminates.
    const FUZZ_ROUNDS: usize = 20;

    // gtest: TileCover.DISABLED_FuzzPoly
    #[test]
    #[ignore = "manual fuzz harness, disabled in C++"]
    fn disabled_fuzz_poly() {
        let mut rng = Lcg(1);
        for _ in 0..FUZZ_ROUNDS {
            let len = rng.rand() % 10000 + 3;
            let mut rings = Vec::new();

            let mut num_rings = 1;
            num_rings += rng.rand() % 5;
            while num_rings > 0 {
                let mut ring = Vec::new();
                for _ in 0..len {
                    let x = (rng.rand() % 180) as f64;
                    let y = (rng.rand() % 90) as f64;

                    ring.push((x, y));
                }
                rings.push(LineString::from(ring));
                num_rings -= 1;
            }

            eprint!(".");
            let mut tc = TileCover::new_from_geometry(&Geometry::Polygon(polygon(rings)), 5).unwrap();
            while tc.next().is_some() {}
        }
    }

    // gtest: TileCover.DISABLED_FuzzLine
    #[test]
    #[ignore = "manual fuzz harness, disabled in C++"]
    fn disabled_fuzz_line() {
        let mut rng = Lcg(1);
        for _ in 0..FUZZ_ROUNDS {
            let len = rng.rand() % 10000 + 3;
            let mut mls = Vec::new();

            let mut num_lines = 1;
            num_lines += rng.rand() % 5;
            while num_lines > 0 {
                let mut line = Vec::new();
                for _ in 0..len {
                    let x = (rng.rand() % 180) as f64;
                    let y = (rng.rand() % 90) as f64;

                    line.push((x, y));
                }
                mls.push(LineString::from(line));
                num_lines -= 1;
            }

            eprint!(".");
            let mut tc = TileCover::new_from_geometry(&Geometry::MultiLineString(MultiLineString(mls)), 5).unwrap();
            while tc.next().is_some() {}
        }
    }

    /// Sets up `transform` for a globe test. C++ defaults `pitch` and
    /// `bearing` to 0.
    fn set_up_globe(transform: &mut Transform, size: Size, center: LatLng, zoom: f64, pitch: f64, bearing: f64) {
        transform.resize(size).unwrap();
        transform.set_projection(ProjectionDefinition::from_name("vertical-perspective").into());
        transform
            .set_limits(CameraLimits { max_pitch: mln_style::math::deg2rad(80.0), ..*transform.state().limits() })
            .unwrap();
        transform.jump_to(&CameraOptions {
            center: Some(center),
            zoom: Some(zoom),
            pitch: Some(pitch),
            bearing: Some(bearing),
            ..Default::default()
        });
        assert!(transform.view().is_globe());
    }

    // The globe cases of GL JS `covering_tiles.test.ts`, same cameras, same tiles in the same order.
    // gtest: TileCover.GlobeZoomedOut
    #[test]
    fn globe_zoomed_out() {
        let mut transform = new_transform();
        set_up_globe(&mut transform, Size::new(128, 128), ll(0.0, 0.0), -1.0, 0.0, 0.0);
        assert_eq!(vec![os(0, 0, 0)], tile_cover(&params(&transform), 0, ZOOM_RANGE, None));
    }

    // gtest: TileCover.GlobeZoomedIn
    #[test]
    fn globe_zoomed_in() {
        let mut transform = new_transform();
        set_up_globe(&mut transform, Size::new(128, 128), ll(0.01, -0.02), 3.0, 0.0, 0.0);
        assert_eq!(
            vec![os(3, 3, 3), os(3, 3, 4), os(3, 4, 3), os(3, 4, 4)],
            tile_cover(&params(&transform), 3, ZOOM_RANGE, None)
        );
    }

    // gtest: TileCover.GlobeZoomedInLargeViewport
    #[test]
    fn globe_zoomed_in_large_viewport() {
        let mut transform = new_transform();
        set_up_globe(&mut transform, Size::new(512, 512), ll(0.01, -0.02), 3.0, 0.0, 0.0);
        assert_eq!(
            vec![
                os(3, 3, 3),
                os(3, 3, 4),
                os(3, 4, 3),
                os(3, 4, 4),
                os(3, 2, 3),
                os(3, 2, 4),
                os(3, 5, 3),
                os(3, 5, 4),
            ],
            tile_cover(&params(&transform), 3, ZOOM_RANGE, None)
        );
    }

    // gtest: TileCover.GlobePitched
    #[test]
    fn globe_pitched() {
        let mut transform = new_transform();
        set_up_globe(&mut transform, Size::new(128, 128), ll(0.001, -0.002), 8.0, 80.0, 0.0);
        assert_eq!(
            vec![os(6, 32, 31), os(6, 31, 31), os(10, 511, 512), os(10, 512, 512), os(10, 511, 513), os(10, 512, 513)],
            tile_cover(&params(&transform), 8, ZOOM_RANGE, None)
        );
    }

    // gtest: TileCover.GlobePitchedAndRotated
    #[test]
    fn globe_pitched_and_rotated() {
        let mut transform = new_transform();
        set_up_globe(&mut transform, Size::new(128, 128), ll(0.001, -0.002), 8.0, 80.0, 45.0);
        assert_eq!(
            vec![os(7, 64, 64), os(7, 64, 63), os(7, 63, 63), os(10, 510, 512), os(10, 511, 512), os(10, 511, 513)],
            tile_cover(&params(&transform), 8, ZOOM_RANGE, None)
        );
    }

    // GL JS `coveringTiles` on the globe for sources whose zoom range or tile size moves the zoom they load at: the
    // level of detail falls off from the map's zoom and only then meets the source's maximum, and raster sources round.
    // GL JS builds its globe frustum from a float32 copy of the inverse matrix, which at these zooms drops the tile
    // at the far top edge of the view; the lists are GL JS's with the frustum built in double precision, as here.
    // gtest: TileCover.GlobeSourceZoomsLikeGLJS
    #[test]
    fn globe_source_zooms_like_gljs() {
        struct Case {
            name: &'static str,
            zoom: f64,
            pitch: f64,
            tile_size: u16,
            max_zoom: u8,
            raster: bool,
            expected: Vec<CanonicalTileID>,
        }
        let cases = vec![
            Case {
                name: "overzoomed",
                zoom: 10.5,
                pitch: 60.0,
                tile_size: 512,
                max_zoom: 8,
                raster: false,
                expected: vec![cn(8, 135, 113), cn(8, 134, 113), cn(8, 134, 112)],
            },
            Case {
                name: "overzoomed to the horizon",
                zoom: 10.5,
                pitch: 75.0,
                tile_size: 512,
                max_zoom: 8,
                raster: false,
                expected: vec![cn(8, 135, 113), cn(8, 134, 113), cn(8, 135, 112), cn(8, 134, 112), cn(5, 16, 13)],
            },
            Case {
                name: "low max zoom",
                zoom: 10.0,
                pitch: 60.0,
                tile_size: 512,
                max_zoom: 4,
                raster: false,
                expected: vec![cn(4, 8, 7), cn(4, 8, 6)],
            },
            Case {
                name: "raster rounding up",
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
                name: "raster rounding down",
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
        for c in &cases {
            // SCOPED_TRACE(c.name): every assertion below names the case.
            let mut transform = new_transform();
            set_up_globe(&mut transform, Size::new(512, 512), ll(20.0, 10.0), c.zoom, c.pitch, 0.0);
            // As TilePyramid asks for them.
            let covering_zoom: i32 = covering_zoom_level(c.zoom, c.raster, c.tile_size);
            let ideal_zoom = std::cmp::min(i32::from(c.max_zoom), covering_zoom) as u8;
            let mut parameters = TileCoverParameters::new(transform.view().clone());
            parameters.requested_zoom = Some(c.zoom + (512.0 / f64::from(c.tile_size)).log2());
            parameters.round_zoom = c.raster;
            let tiles = tile_cover(
                &parameters,
                ideal_zoom,
                Range::new(0, c.max_zoom),
                Some(if c.raster { ideal_zoom } else { covering_zoom as u8 }),
            );
            let mut canonical = Vec::new();
            for tile in &tiles {
                canonical.push(tile.canonical);
                assert_eq!(0, tile.wrap, "{}", c.name);
            }
            assert_eq!(c.expected, canonical, "{}", c.name);
        }
    }

    // GL JS `globe_covering_tiles.test.ts` "covers the tiles around the south pole", the tiles in its order: past the
    // Mercator range there are no tiles, so they are chosen around the center brought back to the edge of the range.
    // gtest: TileCover.GlobeAroundThePole
    #[test]
    fn globe_around_the_pole() {
        let mut transform = new_transform();
        set_up_globe(&mut transform, Size::new(512, 512), ll(-90.0, 0.0), 1.6, 0.0, 0.0);
        assert_eq!(-90.0, transform.view().center(WrapMode::Wrapped).latitude());
        assert_eq!(
            vec![
                os(5, 16, 31),
                os(5, 15, 31),
                os(5, 17, 31),
                os(5, 14, 31),
                os(5, 18, 31),
                os(5, 13, 31),
                os(5, 18, 30),
                os(5, 13, 30),
                os(5, 19, 31),
                os(5, 12, 31),
                os(5, 19, 30),
                os(5, 12, 30),
                os(5, 19, 29),
                os(5, 12, 29),
                os(5, 20, 31),
                os(5, 11, 31),
                os(5, 20, 30),
                os(5, 11, 30),
                os(5, 20, 29),
                os(5, 11, 29),
                os(5, 21, 31),
                os(5, 10, 31),
                os(5, 21, 30),
                os(5, 10, 30),
                os(5, 22, 31),
                os(5, 9, 31),
                os(5, 23, 31),
                os(5, 8, 31),
                os(5, 24, 31),
                os(5, 7, 31),
                os(5, 25, 31),
                os(5, 6, 31),
                os(5, 26, 31),
                os(5, 5, 31),
                os(5, 26, 30),
                os(5, 5, 30),
                os(5, 27, 31),
                os(5, 4, 31),
                os(5, 27, 30),
                os(5, 4, 30),
                os(5, 27, 29),
                os(5, 4, 29),
                os(5, 28, 31),
                os(5, 3, 31),
                os(5, 28, 30),
                os(5, 3, 30),
                os(5, 28, 29),
                os(5, 3, 29),
                os(5, 29, 31),
                os(5, 2, 31),
                os(5, 29, 30),
                os(5, 2, 30),
                os(5, 30, 31),
                os(5, 1, 31),
                os(5, 31, 31),
                os(5, 0, 31),
            ],
            tile_cover(&params(&transform), 5, ZOOM_RANGE, None)
        );
    }

    // gtest: TileCover.GlobeAntimeridian
    #[test]
    fn globe_antimeridian() {
        let mut east = new_transform();
        set_up_globe(&mut east, Size::new(128, 128), ll(-0.001, 179.99), 5.0, 0.0, 0.0);
        assert_eq!(
            vec![os(5, 31, 16), os(5, 31, 15), osw(5, 1, 5, 0, 16), osw(5, 1, 5, 0, 15)],
            tile_cover(&params(&east), 5, ZOOM_RANGE, None)
        );

        let mut west = new_transform();
        set_up_globe(&mut west, Size::new(128, 128), ll(0.001, -179.99), 5.0, 0.0, 0.0);
        assert_eq!(
            vec![os(5, 0, 15), os(5, 0, 16), osw(5, -1, 5, 31, 15), osw(5, -1, 5, 31, 16)],
            tile_cover(&params(&west), 5, ZOOM_RANGE, None)
        );
    }

    // gtest: TileCover.GlobeBelowZoomZero
    #[test]
    fn globe_below_zoom_zero() {
        let mut transform = new_transform();
        set_up_globe(&mut transform, Size::new(128, 128), ll(80.0, 0.0), -0.5, 0.0, 0.0);
        assert_eq!(0, transform.view().integer_zoom());
        assert_eq!(vec![os(0, 0, 0)], tile_cover(&params(&transform), 0, Range::new(0, 0), None));
    }

    // gtest: TileCover.GlobeAtTheHandOffZoom
    #[test]
    fn globe_at_the_hand_off_zoom() {
        let mut transform = new_transform();
        set_up_globe(&mut transform, Size::new(128, 128), ll(-0.087, -179.73), 11.0, 0.0, 0.0);
        assert_eq!(vec![os(11, 1, 1024)], tile_cover(&params(&transform), 11, Range::new(0, 15), None));
    }

    // gtest: TileCover.GlobeHidesTheFarSide
    #[test]
    fn globe_hides_the_far_side() {
        let mut transform = new_transform();
        set_up_globe(&mut transform, Size::new(512, 512), ll(0.0, 0.0), 3.0, 0.0, 0.0);
        let cover = tile_cover(&params(&transform), 3, ZOOM_RANGE, None);
        let has = |x: u32, y: u32| cover.contains(&os(3, x, y));
        assert!(has(3, 3));
        assert!(has(4, 4));
        // Tiles on the far side of the planet (lng 135..180 at the equator) are not covered.
        assert!(!has(7, 3));
        assert!(!has(0, 4));
        assert!(cover.len() < 64);
    }

    // gtest: TileCover.GlobeZoomZeroIsTheWholePlanet
    #[test]
    fn globe_zoom_zero_is_the_whole_planet() {
        let mut transform = transform(512, 512);
        transform.set_projection(ProjectionDefinition::from_name("vertical-perspective").into());
        transform.jump_to(&CameraOptions { center: Some(ll(40.0, 10.0)), zoom: Some(0.0), ..Default::default() });
        assert_eq!(vec![os(0, 0, 0)], tile_cover(&params(&transform), 0, ZOOM_RANGE, None));
    }

    // gtest: TileCover.GlobeCoverSurvivesTheAntimeridian
    #[test]
    fn globe_cover_survives_the_antimeridian() {
        let mut transform = transform(512, 512);
        transform.set_projection(ProjectionDefinition::from_name("vertical-perspective").into());
        transform.jump_to(&CameraOptions { center: Some(ll(0.0, 179.0)), zoom: Some(1.0), ..Default::default() });
        let mut before = tile_cover(&params(&transform), 1, Range::new(0, 14), None);
        transform.jump_to(&CameraOptions { center: Some(ll(0.0, -179.0)), zoom: Some(1.0), ..Default::default() });
        let mut after = tile_cover(&params(&transform), 1, Range::new(0, 14), None);
        before.sort();
        after.sort();
        assert_eq!(before, after);
        assert_eq!(4, after.len());
    }

    // A center spun into another world copy covers the same tiles, in the same order, moved into that copy.
    // gtest: TileCover.GlobeCoverFollowsTheCenterIntoOtherWorldCopies
    #[test]
    fn globe_cover_follows_the_center_into_other_world_copies() {
        let mut transform = transform(512, 512);
        transform.set_projection(ProjectionDefinition::from_name("vertical-perspective").into());
        transform.jump_to(&CameraOptions {
            center: Some(ll(10.0, 20.0)),
            zoom: Some(6.0),
            pitch: Some(50.0),
            ..Default::default()
        });
        let home = tile_cover(&params(&transform), 6, Range::new(0, 14), None);
        for step in 1..=6 {
            transform.jump_to(&CameraOptions {
                center: Some(ll(10.0, 20.0 + 120.0 * f64::from(step))),
                ..Default::default()
            });
        }
        assert_abs_diff_eq!(740.0, transform.view().center(WrapMode::Unwrapped).longitude(), epsilon = 1e-9);
        let spun = tile_cover(&params(&transform), 6, Range::new(0, 14), None);
        assert_eq!(home.len(), spun.len());
        for i in 0..home.len() {
            assert_eq!(home[i].canonical, spun[i].canonical, "{i}");
            assert_eq!(home[i].wrap + 2, spun[i].wrap, "{i}");
            assert_eq!(home[i].overscaled_z, spun[i].overscaled_z, "{i}");
        }
    }
}

mod tile_cover_stream {
    use super::*;

    // gtest: TileCoverStream.Arctic
    #[test]
    fn arctic() {
        let bounds = LatLngBounds::hull(ll(84.0, -180.0), ll(70.0, 180.0));
        let zoom = 3;
        let mut tc = TileCover::new_from_bounds(&bounds, zoom);
        let results = tile_cover_bounds(&bounds, zoom);
        let mut t = Vec::new();
        while tc.has_next() {
            t.push(tc.next().unwrap());
        }
        assert_eq!(t.len(), results.len());
    }

    // gtest: TileCoverStream.WorldZ1
    #[test]
    fn world_z1() {
        let zoom = 1;
        let mut tc = TileCover::new_from_bounds(&LatLngBounds::world(), zoom);
        let mut t = Vec::new();
        while tc.has_next() {
            t.push(tc.next().unwrap());
        }
        assert_eq!(vec![uw(1, 0, 0), uw(1, 1, 0), uw(1, 0, 1), uw(1, 1, 1)], t);
    }
}

mod tile_count {
    use super::*;

    // gtest: TileCount.World
    #[test]
    fn world() {
        assert_eq!(1, tile_count_bounds(&LatLngBounds::world(), 0));
        assert_eq!(4, tile_count_bounds(&LatLngBounds::world(), 1));
    }

    // gtest: TileCount.SanFranciscoZ10
    #[test]
    fn san_francisco_z10() {
        assert_eq!(4, tile_count_bounds(&san_francisco(), 10));
    }

    // gtest: TileCount.SanFranciscoWrappedZ10
    #[test]
    fn san_francisco_wrapped_z10() {
        assert_eq!(4, tile_count_bounds(&san_francisco_wrapped(), 10));
    }

    // gtest: TileCount.SanFranciscoZ22
    #[test]
    fn san_francisco_z22() {
        assert_eq!(7_254_450, tile_count_bounds(&san_francisco(), 22));
    }

    // gtest: TileCount.BoundsCrossingAntimeridian
    #[test]
    fn bounds_crossing_antimeridian() {
        let crossing_bounds = LatLngBounds::hull(ll(-20.9615, -214.309), ll(19.477, -155.830));

        assert_eq!(1, tile_count_bounds(&crossing_bounds, 0));
        assert_eq!(4, tile_count_bounds(&crossing_bounds, 3));
        assert_eq!(8, tile_count_bounds(&crossing_bounds, 4));
    }
}

/// The cover over terrain: GL JS `coveringTiles` over Mercator, with each
/// tile culled by a box that spans its elevation.
mod terrain_cover {
    use super::*;
    use crate::render::terrain::{ElevationRanges, terrain_tile_size};
    use crate::tile_store::tile_cover::{mercator_covering_tiles, terrain_tile_cover};
    use crate::tile_store::tile_lod::TileZoomFunction;

    /// GL JS's `CoveringTilesOptions`.
    #[derive(Clone, Copy)]
    struct Options {
        min_zoom: u8,
        max_zoom: u8,
        tile_size: u16,
        reparse_overscaled: bool,
    }

    const MERCATOR: Options = Options { min_zoom: 1, max_zoom: 10, tile_size: 512, reparse_overscaled: false };

    /// A camera of GL JS's `mercator` tests: pitch up to 85 degrees.
    #[derive(Clone, Copy)]
    struct Camera {
        size: (u32, u32),
        /// Longitude, then latitude, as GL JS's `LngLat`.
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

    /// The nominal zoom, the overscaled zoom and the parameters of a source
    /// with `options` covering the view of `transform`, as GL JS takes them.
    fn source_cover_inputs(transform: &Transform, options: Options) -> (u8, Option<u8>, TileCoverParameters) {
        let zoom = transform.view().zoom();
        let desired = covering_zoom_level(zoom, false, options.tile_size).max(0) as u8;
        let mut parameters = params(transform);
        parameters.requested_zoom = Some(zoom + (512.0 / f64::from(options.tile_size)).log2());
        (desired.min(options.max_zoom), options.reparse_overscaled.then_some(desired), parameters)
    }

    /// Whether GL JS picks each tile's zoom by its distance without terrain:
    /// past a pitch that leaves the top of the view near the horizon.
    fn gljs_allows_variable_zoom(camera: &Camera) -> bool {
        let fov = camera.fov.unwrap_or(mln_style::math::rad2deg(crate::camera::constants::DEFAULT_FOV));
        camera.pitch > (78.5 - fov / 2.0).clamp(0.0, 60.0)
    }

    /// GL JS `coveringTiles` without terrain, with the tile zoom function
    /// `variable_zoom`.
    fn gljs_cover_with(
        camera: &Camera,
        options: Options,
        variable_zoom: &dyn Fn(f64, f64, f64, f64) -> f64,
    ) -> Vec<OverscaledTileID> {
        let transform = camera.transform();
        let (z, overscaled_z, parameters) = source_cover_inputs(&transform, options);
        let range = Range::new(options.min_zoom, options.max_zoom);
        let flat = ElevationRanges::default();
        let variable_zoom = gljs_allows_variable_zoom(camera).then_some(variable_zoom);
        mercator_covering_tiles(&parameters, z, range, overscaled_z, &flat, variable_zoom)
    }

    /// GL JS `coveringTiles` without terrain. Where GL JS picks each tile's
    /// zoom by its distance, the terrain cover over flat ground agrees.
    fn gljs_cover(camera: &Camera, options: Options) -> Vec<OverscaledTileID> {
        let fov = camera.transform().view().fov();
        let tile_zoom = TileZoomFunction::new(
            mln_style::math::rad2deg(fov),
            TileZoomFunction::DEFAULT_MAX_ZOOM_LEVELS_ON_SCREEN,
            TileZoomFunction::DEFAULT_TILE_COUNT_MAX_MIN_RATIO,
        );
        let tiles =
            gljs_cover_with(camera, options, &|requested, d2, dz, d3| tile_zoom.zoom_for(requested, d2, dz, d3));
        if gljs_allows_variable_zoom(camera) {
            let transform = camera.transform();
            let (z, overscaled_z, parameters) = source_cover_inputs(&transform, options);
            let range = Range::new(options.min_zoom, options.max_zoom);
            assert_eq!(
                tiles,
                terrain_tile_cover(&parameters, z, range, overscaled_z, &ElevationRanges::default()),
                "the terrain cover over flat ground"
            );
        }
        tiles
    }

    fn ids(tiles: &[(u8, u32, u32)]) -> Vec<OverscaledTileID> {
        tiles.iter().map(|&(z, x, y)| os(z, x, y)).collect()
    }

    // The `mercator` cases of GL JS `covering_tiles.test.ts`, same cameras,
    // same tiles in the same order. The cases whose center is in another
    // world copy are left out: a `Transform` brings its center back to the
    // first.
    #[test]
    fn gljs_general() {
        // Slightly off center, so that the order doesn't hang on precision.
        let mut camera = Camera::new((200, 200), (-0.01, 0.01), 0.0);
        assert_eq!(Vec::<OverscaledTileID>::new(), gljs_cover(&camera, MERCATOR));

        camera.zoom = 1.0;
        assert_eq!(ids(&[(1, 0, 0), (1, 1, 0), (1, 0, 1), (1, 1, 1)]), gljs_cover(&camera, MERCATOR));

        camera.zoom = 2.4;
        assert_eq!(ids(&[(2, 1, 1), (2, 2, 1), (2, 1, 2), (2, 2, 2)]), gljs_cover(&camera, MERCATOR));

        camera.zoom = 10.0;
        let z10 = ids(&[(10, 511, 511), (10, 512, 511), (10, 511, 512), (10, 512, 512)]);
        assert_eq!(z10, gljs_cover(&camera, MERCATOR));
        camera.zoom = 11.0;
        assert_eq!(z10, gljs_cover(&camera, MERCATOR));

        camera.size = (2048, 128);
        camera.zoom = 9.0;
        camera.padding_top = 16.0;
        assert_eq!(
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
            gljs_cover(&camera, MERCATOR)
        );

        camera.padding_top = 0.0;
        camera.zoom = 5.1;
        camera.pitch = 60.0;
        camera.bearing = 32.0;
        camera.center = (56.90, 48.20);
        camera.size = (1024, 768);
        assert_eq!(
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
            gljs_cover(&camera, MERCATOR)
        );

        camera.zoom = 8.0;
        camera.pitch = 85.0;
        camera.bearing = 0.0;
        camera.center = (20.918, 39.232);
        camera.size = (50, 1000);
        assert_eq!(
            ids(&[(8, 142, 98), (7, 71, 48), (5, 17, 11), (5, 17, 10), (9, 285, 198), (9, 285, 199)]),
            gljs_cover(&camera, MERCATOR)
        );

        camera.pitch = 60.0;
        camera.bearing = 45.0;
        camera.center = (25.02, 60.15);
        camera.size = (300, 50);
        assert_eq!(ids(&[(8, 145, 74), (8, 145, 73), (8, 146, 74)]), gljs_cover(&camera, MERCATOR));

        camera.size = (50, 300);
        assert_eq!(ids(&[(8, 145, 74), (8, 145, 73), (8, 146, 74), (8, 146, 73)]), gljs_cover(&camera, MERCATOR));

        camera.pitch = 70.0;
        assert_eq!(
            ids(&[(7, 74, 36), (7, 73, 37), (7, 74, 35), (7, 73, 36), (7, 72, 37), (7, 73, 35), (7, 72, 36)]),
            gljs_cover_with(&camera, MERCATOR, &|_, _, _, _| 7.0)
        );

        // The zoom functions of fewer zoom levels on screen and fewer tiles.
        let with_lod = |max_zoom_levels_on_screen: f64, tile_count_max_min_ratio: f64| {
            let tile_zoom = TileZoomFunction::new(
                mln_style::math::rad2deg(crate::camera::constants::DEFAULT_FOV),
                max_zoom_levels_on_screen,
                tile_count_max_min_ratio,
            );
            gljs_cover_with(&camera, MERCATOR, &|requested, d2, dz, d3| tile_zoom.zoom_for(requested, d2, dz, d3))
        };
        assert_eq!(ids(&[(5, 18, 9), (5, 18, 8)]), with_lod(1.0, 1.0));
        assert_eq!(ids(&[(6, 37, 18), (6, 37, 17), (6, 36, 18), (6, 36, 17)]), with_lod(1.0, 10.0));
        assert_eq!(
            ids(&[(7, 73, 37), (7, 73, 36), (7, 72, 36), (6, 37, 18), (5, 18, 8), (9, 290, 148), (9, 291, 148)]),
            with_lod(10.0, 1.0)
        );
    }

    #[test]
    fn gljs_overscaled_z() {
        let options = Options { min_zoom: 1, max_zoom: 10, tile_size: 256, reparse_overscaled: true };
        let camera = Camera { pitch: 85.0, fov: Some(10.0), ..Camera::new((10, 400), (-0.01, 0.01), 10.0) };
        let tiles = gljs_cover(&camera, options);
        assert_ne!(tiles, Vec::<OverscaledTileID>::new());
        for tile in &tiles {
            assert!(tile.overscaled_z >= tile.canonical.z, "{tile}");
        }
    }

    #[test]
    fn gljs_max_zoom_0() {
        let options = Options { min_zoom: 0, max_zoom: 0, tile_size: 512, reparse_overscaled: false };
        let camera = Camera::new((200, 200), (0.01, 0.01), 8.0);
        assert_eq!(ids(&[(0, 0, 0)]), gljs_cover(&camera, options));
    }

    #[test]
    fn gljs_z11() {
        let options = Options { min_zoom: 1, max_zoom: 15, tile_size: 512, reparse_overscaled: true };
        for (center, tile) in [
            ((-179.73, -0.087), (11, 1, 1024)),
            ((-179.73, 60.02), (11, 1, 594)),
            ((-179.73, 85.028), (11, 1, 1)),
            ((-58.97, 60.02), (11, 688, 594)),
            ((-58.97, -0.087), (11, 688, 1024)),
        ] {
            let camera = Camera::new((128, 128), center, 11.0);
            assert_eq!(ids(&[tile]), gljs_cover(&camera, options), "{center:?}");
        }
    }

    #[test]
    fn gljs_nonzero_center_elevation() {
        let options = Options { min_zoom: 1, max_zoom: 15, tile_size: 512, reparse_overscaled: true };
        let camera = Camera { elevation: 20000.0, ..Camera::new((128, 128), (0.03, 0.0915), 11.0) };
        assert_eq!(ids(&[(11, 1024, 1023), (11, 1023, 1023)]), gljs_cover(&camera, options));
    }

    /// The terrain cover of `camera` for a source with `options`, culled by
    /// `ranges`.
    fn terrain_cover(camera: &Camera, options: Options, ranges: &ElevationRanges) -> Vec<OverscaledTileID> {
        let transform = camera.transform();
        let (z, overscaled_z, parameters) = source_cover_inputs(&transform, options);
        terrain_tile_cover(&parameters, z, Range::new(options.min_zoom, options.max_zoom), overscaled_z, ranges)
    }

    #[test]
    fn raised_tiles_stay_where_flat_ones_are_culled() {
        let options = Options { min_zoom: 0, max_zoom: 22, tile_size: 512, reparse_overscaled: false };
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
        let center_y = crate::geo::projection::Projection::project(&ll(45.0, 10.0), 1.0 / constants::TILE_SIZE_D).y;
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

    /// On the globe, ground 3,000 m up under the bottom edge of a pitched
    /// view rises into it: the cover keeps the tiles there, which a volume at
    /// sea level culls, as GL JS's globe cover does with a terrain.
    #[test]
    fn the_globe_cover_keeps_tiles_its_ranges_raise() {
        let options = Options { min_zoom: 0, max_zoom: 22, tile_size: 512, reparse_overscaled: false };
        // The bottom edge of the view sees a row of tiles' north edge,
        // which the ground there raised by 3,000 m brings into view.
        let mut transform = Camera { pitch: 60.0, ..Camera::new((512, 512), (10.0, 45.16), 9.0) }.transform();
        transform.set_projection(ProjectionDefinition::from_name("vertical-perspective").into());
        assert!(transform.view().is_globe());
        let cover = |ranges: &ElevationRanges| {
            let (z, overscaled_z, parameters) = source_cover_inputs(&transform, options);
            terrain_tile_cover(&parameters, z, Range::new(options.min_zoom, options.max_zoom), overscaled_z, ranges)
        };
        let mut sea = ElevationRanges::default();
        sea.insert(cn(0, 0, 0), 0.0, 0.0);
        let mut mountains = ElevationRanges::default();
        mountains.insert(cn(0, 0, 0), 0.0, 3000.0);
        let (sea_level, raised) = (cover(&sea), cover(&mountains));
        assert_ne!(Vec::<OverscaledTileID>::new(), sea_level);

        for tile in &sea_level {
            assert!(raised.contains(tile), "{tile}");
        }
        let center_y = crate::geo::projection::Projection::project(&ll(45.16, 10.0), 1.0 / constants::TILE_SIZE_D).y;
        let added: Vec<_> = raised.iter().filter(|tile| !sea_level.contains(tile)).collect();
        assert_ne!(added, Vec::<&OverscaledTileID>::new());
        for tile in added {
            let top = f64::from(tile.canonical.y) / f64::from(1u32 << tile.canonical.z);
            assert!(top > center_y, "{tile} is south of the center");
        }
        // Without terrain, the globe's flat allowance culls as before.
        let (z, overscaled_z, parameters) = source_cover_inputs(&transform, options);
        let range = Range::new(options.min_zoom, options.max_zoom);
        assert_eq!(
            tile_cover(&parameters, z, range, overscaled_z),
            terrain_tile_cover(&parameters, z, range, overscaled_z, &ElevationRanges::default())
        );
    }

    /// On the globe, mountains past the sea-level horizon rise into a view
    /// low over the ground, and the terrain draws them: the cover keeps the
    /// tiles under them.
    #[test]
    fn the_globe_cover_keeps_mountains_past_the_horizon() {
        use crate::camera::VerticalPerspectiveProjection;
        use crate::geo::projection::Projection;

        let options = Options { min_zoom: 0, max_zoom: 22, tile_size: 512, reparse_overscaled: false };
        let mut transform = Camera { pitch: 80.0, ..Camera::new((512, 512), (10.0, 45.0), 10.0) }.transform();
        transform.set_projection(ProjectionDefinition::from_name("vertical-perspective").into());
        let view = transform.view();
        let height = 3000.0;
        let mut mountains = ElevationRanges::default();
        mountains.insert(cn(0, 0, 0), 0.0, height as f32);
        let (z, overscaled_z, parameters) = source_cover_inputs(&transform, options);
        let cover = terrain_tile_cover(
            &parameters,
            z,
            Range::new(options.min_zoom, options.max_zoom),
            overscaled_z,
            &mountains,
        );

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
    /// ground is, as Mercator's does: a center raised 3,000 m covers the
    /// tiles it did before terrain's cover, none finer than the view shows.
    #[test]
    fn the_globe_cover_without_terrain_ignores_a_raised_center() {
        let mut transform = transform(512, 512);
        transform.set_projection(ProjectionDefinition::from_name("vertical-perspective").into());
        transform.jump_to(&CameraOptions {
            center: Some(ll(45.0, 10.0)),
            center_altitude: Some(3000.0),
            zoom: Some(12.0),
            pitch: Some(60.0),
            ..Default::default()
        });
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
    /// floor 2,500 m down. As in GL JS, a tile's volume reaches up to sea
    /// level at least.
    #[test]
    fn the_globe_cover_keeps_the_sea_floor_under_the_camera() {
        let options = Options { min_zoom: 0, max_zoom: 22, tile_size: 512, reparse_overscaled: false };
        let mut transform = Camera::new((256, 256), (0.0, 0.0), 14.0).transform();
        transform.set_projection(ProjectionDefinition::from_name("vertical-perspective").into());
        let (z, overscaled_z, parameters) = source_cover_inputs(&transform, options);
        let range = Range::new(options.min_zoom, options.max_zoom);
        let mut sea_floor = ElevationRanges::default();
        sea_floor.insert(cn(0, 0, 0), -2500.0, -2500.0);
        let cover = terrain_tile_cover(&parameters, z, range, overscaled_z, &sea_floor);
        assert_eq!(cover, terrain_tile_cover(&parameters, z, range, overscaled_z, &ElevationRanges::default()));
        assert_ne!(Vec::<OverscaledTileID>::new(), cover);
    }

    #[test]
    fn a_tile_takes_the_range_of_the_dem_tile_it_reads_or_its_nearest_known_ancestor() {
        let mut ranges = ElevationRanges::default();
        assert_eq!(None, ranges.range(cn(3, 2, 2)));
        ranges.insert(cn(1, 0, 0), -10.0, 100.0);
        ranges.insert(cn(2, 1, 1), 5.0, 50.0);
        assert_eq!(Some((5.0, 50.0)), ranges.range(cn(3, 2, 2)));
        assert_eq!(Some((5.0, 50.0)), ranges.range(cn(4, 7, 7)));
        assert_eq!(Some((-10.0, 100.0)), ranges.range(cn(3, 0, 3)));
        // A tile reads the DEM a zoom coarser than its own, not its own zoom.
        assert_eq!(Some((-10.0, 100.0)), ranges.range(cn(2, 1, 1)));
        assert_eq!(None, ranges.range(cn(1, 1, 1)));
        assert_eq!(None, ranges.range(cn(0, 0, 0)));
    }

    #[test]
    fn a_terrain_tile_is_twice_as_wide_as_its_dem_tile() {
        assert_eq!(128, terrain_tile_size(64));
        assert_eq!(512, terrain_tile_size(256));
        assert_eq!(1024, terrain_tile_size(512));
    }
}
