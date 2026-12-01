//! The tile index and `cut_tile` on small inputs: tiles' errors, where a
//! world that wraps or doesn't puts features, and what cutting keeps.

use approx::assert_abs_diff_eq;
use geo_types::{Coord, Geometry, LineString, MultiPoint, Point};
use mln_style::feature::{Feature, Value};

use super::mercator::project_features;
use crate::sources::geojson::tile::{Error, Options, TileIndex, TileOptions, cut_tile};

/// The features of GeoJSON text, in the world square.
fn read(geojson: &str) -> Vec<Feature<f64>> {
    project_features(mln_style::feature::geojson::features(geojson.parse().unwrap()).unwrap())
}

#[test]
fn a_line_through_a_vertex_on_a_tile_border_is_cut_there_with_its_metrics() {
    // The second vertex is on the border of tile 13/2344/3134.
    let line = read(
        r#"{"type": "Feature", "properties": {}, "geometry": {"type": "LineString", "coordinates":
            [[-77.031373697916663, 38.895516493055553], [-77.01416015625, 38.887532552083336], [-76.99, 38.87]]}}"#,
    );
    let tile = TileOptions { line_metrics: true, buffer: 2048, extent: 8192, ..TileOptions::default() };
    let index = TileIndex::new(&line, Options { tile, ..Options::default() });

    let tile = index.tile(13, 2344, 3134).unwrap();
    let [feature] = &tile[..] else { panic!("{tile:?}") };
    let expected = LineString::from(vec![(-2048i16, 2747), (408, 5037)]);
    assert_eq!(feature.geometry, Some(Geometry::LineString(expected)));
    let Value::Double(start) = feature.properties["mapbox_clip_start"] else { panic!("{feature:?}") };
    let Value::Double(end) = feature.properties["mapbox_clip_end"] else { panic!("{feature:?}") };
    assert_abs_diff_eq!(0.660_622, start, epsilon = 1e-5);
    assert_abs_diff_eq!(1.0, end, epsilon = 1e-5);
}

/// Twice the signed area of a ring, positive for clockwise with y down.
fn shoelace(ring: &[Coord<i16>]) -> i64 {
    let mut sum = 0;
    for (p, q) in ring.iter().zip(ring.iter().cycle().skip(1)) {
        sum += i64::from(p.x) * i64::from(q.y) - i64::from(q.x) * i64::from(p.y);
    }
    sum
}

#[test]
fn polygon_rings_are_closed_and_rewound() {
    // The first polygon is wound as RFC 7946 wants, the second the other
    // way round, both with a hole. The second one's outer ring is open.
    let polygons = read(
        r#"{"type": "MultiPolygon", "coordinates": [
            [[[0, 0], [40, 0], [40, 40], [0, 40], [0, 0]], [[10, 10], [10, 30], [30, 30], [30, 10], [10, 10]]],
            [[[-40, 0], [-40, 40], [-80, 40], [-80, 0]], [[-50, 10], [-70, 10], [-70, 30], [-50, 30], [-50, 10]]]
        ]}"#,
    );
    let index = TileIndex::new(&polygons, Options::default());
    let tile = index.tile(0, 0, 0).unwrap();
    let Some(Geometry::MultiPolygon(polygons)) = &tile[0].geometry else { panic!("{tile:?}") };
    assert_eq!(polygons.0.len(), 2);
    for polygon in polygons {
        let [hole] = polygon.interiors() else { panic!("{polygon:?}") };
        assert!([polygon.exterior(), hole].iter().all(|ring| ring.0.first() == ring.0.last()), "{polygon:?}");
        assert!(shoelace(&polygon.exterior().0) > 0, "outer ring {:?}", polygon.exterior());
        assert!(shoelace(&hole.0) < 0, "hole {hole:?}");
    }
}

#[test]
fn a_tile_past_the_max_zoom_or_the_last_row_is_an_error() {
    let index = TileIndex::new(
        &read(r#"{"type": "Point", "coordinates": [0, 0]}"#),
        Options { max_zoom: 4, ..Options::default() },
    );
    assert_eq!(index.tile(5, 0, 0), Err(Error::ZoomPastMax(5)));
    assert_eq!(index.tile(2, 0, 4), Err(Error::RowPastEnd { z: 2, y: 4 }));
    // Columns wrap around the world, and share the tile.
    let tile = index.tile(1, 1, 1).unwrap();
    assert!(std::sync::Arc::ptr_eq(&index.tile(1, 3, 1).unwrap(), &tile));
}

#[test]
fn an_index_of_no_features_has_empty_tiles() {
    let index = TileIndex::new(&[], Options::default());
    assert!(index.tile(0, 0, 0).unwrap().is_empty());
    assert!(index.tile(7, 37, 48).unwrap().is_empty());
}

/// Geometries in the world square itself, the unit square, in a world that
/// wraps or doesn't, and the one feature that a tile of theirs has, in the
/// tile's units.
type WrapCase = (&'static str, Vec<Geometry>, bool, (u8, u32, u32), Geometry<i16>);

#[test]
fn a_tile_has_what_lies_within_its_buffer_in_a_world_that_wraps_or_not() {
    let cases: [WrapCase; 4] = [
        (
            "without wrap, is cut at the buffer around the world",
            vec![LineString::from(vec![(0.25, -3.0), (0.75, 0.5), (1.25, 0.5)]).into()],
            false,
            (0, 0, 0),
            LineString::from(vec![(2770i16, -64), (3072, 2048), (4160, 2048)]).into(),
        ),
        (
            "wraps around the antimeridian",
            vec![Point::new(0.999, 0.25).into()],
            true,
            (1, 0, 0),
            Point::new(-8i16, 2048).into(),
        ),
        (
            "is cut above and below the world",
            vec![LineString::from(vec![(0.25, -3.0), (0.75, 3.0)]).into()],
            true,
            (0, 0, 0),
            LineString::from(vec![(2043i16, -64), (2395, 4160)]).into(),
        ),
        (
            "leaves out points outside the world",
            vec![Point::new(0.5, 5.0).into(), Point::new(0.5, f64::INFINITY).into(), Point::new(0.5, 0.5).into()],
            false,
            (0, 0, 0),
            Point::new(2048i16, 2048).into(),
        ),
    ];
    for (name, geometries, wrap, (z, x, y), expected) in cases {
        let features: Vec<_> = geometries.into_iter().map(Feature::new).collect();
        let index = TileIndex::new(&features, Options { wrap, ..Options::default() });
        let tile = index.tile(z, x, y).unwrap();
        let [feature] = &tile[..] else { panic!("{name}: {tile:?}") };
        assert_eq!(feature.geometry, Some(expected), "{name}");
    }
}

#[test]
fn a_world_without_wrap_has_no_tile_beside_it_and_copies_nothing_across_the_antimeridian() {
    let in_the_two_top_tiles = MultiPoint::from(vec![(0.25, 0.25), (0.75, 0.25)]);
    let index = TileIndex::new(&[Feature::new(in_the_two_top_tiles)], Options { wrap: false, ..Options::default() });
    assert_eq!(index.tile(1, 0, 0).unwrap().len(), 1);
    assert!(index.tile(1, 2, 0).unwrap().is_empty());
    assert!(index.tile(1, u32::MAX, 0).unwrap().is_empty());

    let point = project_features(vec![Feature::new(Point::new(179.9, -10.0))]);
    let index = TileIndex::new(&point, Options { wrap: false, ..Options::default() });
    assert!(index.tile(1, 0, 1).unwrap().is_empty());
    assert_eq!(index.tile(1, 1, 1).unwrap().len(), 1);
}

#[test]
fn cut_tile_puts_a_feature_in_its_tiles_units() {
    let tile = cut_tile(&[Feature::new(Point::new(0.75, 0.25))], 1, 1, 0, &TileOptions::default(), false, false);
    let [feature] = &tile[..] else { panic!("{tile:?}") };
    assert_eq!(feature.geometry, Some(Geometry::Point(Point::new(2048, 2048))));
}
