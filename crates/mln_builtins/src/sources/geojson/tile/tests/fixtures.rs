//! Cuts the GeoJSON of testdata/geojson-vt. A tile compares with its
//! expected one by its features' properties (numbers within 4 ULPs) and
//! ids, not by their coordinates.

use std::f64::consts::PI;

use approx::{assert_abs_diff_eq, assert_ulps_eq};
use geo_types::{Coord, Geometry, LineString, Polygon};
use mln_style::feature::{Feature, Identifier, PropertyMap, Value};
use serde_json::Value as Json;

use super::mercator::project_features;
use crate::sources::geojson::tile::{Options, TileIndex, TileOptions, cut_tile};

fn load_file(name: &str) -> String {
    let path =
        std::path::Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("testdata/geojson-vt").join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The features of the fixture `name`, in the world square.
fn read(name: &str) -> Vec<Feature<f64>> {
    project_features(mln_style::feature::geojson::features(load_file(name).parse().unwrap()).unwrap())
}

fn to_double(v: &Value) -> f64 {
    match v {
        Value::Double(d) => *d,
        Value::Int(i) => *i as f64,
        Value::Uint(u) => *u as f64,
        _ => f64::NAN,
    }
}

#[track_caller]
fn assert_properties_eq(a: &PropertyMap, b: &PropertyMap) {
    assert_eq!(a.len(), b.len(), "{a:?} vs {b:?}");
    for (k, v) in a {
        let found = b.get(k).unwrap_or_else(|| panic!("missing {k} in {b:?}"));
        if v != found {
            assert_ulps_eq!(to_double(v), to_double(found));
        }
    }
}

/// The properties and id of each feature of `tile`.
fn summary<P: std::borrow::Borrow<PropertyMap>>(tile: &[Feature<i16, P>]) -> Vec<(&PropertyMap, &Identifier)> {
    tile.iter().map(|feature| (feature.properties.borrow(), &feature.id)).collect()
}

#[track_caller]
fn assert_features_eq(expected: &[(PropertyMap, Identifier)], actual: &[(&PropertyMap, &Identifier)]) {
    assert_eq!(expected.len(), actual.len(), "{expected:?} vs {actual:?}");
    for ((properties, id), (actual_properties, actual_id)) in expected.iter().zip(actual) {
        assert_properties_eq(properties, actual_properties);
        assert_eq!(id, *actual_id);
    }
}

/// The properties and id of each feature of a tile of an expected tiles
/// fixture.
fn parse_tile(tile: &Json) -> Vec<(PropertyMap, Identifier)> {
    let feature = |feature: &Json| {
        let mut properties = PropertyMap::new();
        for (key, value) in feature.get("tags").and_then(Json::as_object).into_iter().flatten() {
            let value = match value {
                Json::Null => Value::Null,
                Json::Bool(b) => Value::Bool(*b),
                Json::String(s) => Value::String(s.clone()),
                Json::Number(n) => match (n.as_u64(), n.as_i64()) {
                    (Some(u), _) => Value::Uint(u),
                    (None, Some(i)) => Value::Int(i),
                    (None, None) => Value::Double(n.as_f64().unwrap()),
                },
                _ => panic!("invalid JSON type"),
            };
            properties.insert(key.clone(), value);
        }
        let id = match feature.get("id") {
            None => Identifier::Null,
            Some(Json::String(s)) => Identifier::String(s.clone()),
            Some(Json::Number(n)) => Identifier::Uint(n.as_u64().unwrap()),
            Some(id) => panic!("id must be a string or number: {id}"),
        };
        (properties, id)
    };
    tile.as_array().unwrap().iter().map(feature).collect()
}

/// Each expected tiles fixture's tiles, keyed `z{z}-{x}-{y}`, are the ones
/// of its GeoJSON, with or without line metrics.
#[test]
fn tiles_have_the_features_of_the_expected_tiles() {
    for (input, expected, line_metrics) in [
        ("us-states.json", "us-states-tiles.json", false),
        ("dateline.json", "dateline-tiles.json", false),
        ("dateline.json", "dateline-metrics-tiles.json", true),
        ("feature.json", "feature-tiles.json", false),
        ("collection.json", "collection-tiles.json", false),
        ("single-geom.json", "single-geom-tiles.json", false),
    ] {
        let options = Options {
            tile: TileOptions { line_metrics, ..TileOptions::default() },
            max_zoom: 14,
            ..Options::default()
        };
        let index = TileIndex::new(&read(input), options);
        let tiles: Json = serde_json::from_str(&load_file(expected)).unwrap();
        for (key, tile) in tiles.as_object().unwrap() {
            let [z, x, y] =
                key.trim_start_matches('z').split('-').map(|n| n.parse::<u32>().unwrap()).collect::<Vec<_>>()[..]
            else {
                panic!("{key}")
            };
            let actual = index.tile(z as u8, x, y).unwrap();
            assert_features_eq(&parse_tile(tile), &summary(&actual));
        }
    }
}

/// Construction cuts the tiles down to `index_max_zoom`, stopping at a tile
/// of at most `index_max_points` points: those of us-states-tiles.json.
#[test]
fn construction_cuts_the_tiles_within_the_index_limits() {
    let options = Options { max_zoom: 14, index_max_zoom: 7, index_max_points: 200, ..Options::default() };
    let index = TileIndex::new(&read("us-states.json"), options);
    let mut cut: Vec<_> = index.tiles.read().keys().map(|id| format!("z{}-{}-{}", id.z, id.x, id.y)).collect();
    cut.sort();
    let expected: Json = serde_json::from_str(&load_file("us-states-tiles.json")).unwrap();
    let mut expected: Vec<_> = expected.as_object().unwrap().keys().cloned().collect();
    expected.sort();
    assert_eq!(expected, cut);
}

#[test]
fn a_tile_drilled_down_from_any_tile_the_index_holds_is_the_same() {
    let geojson = read("us-states.json");
    let index = || TileIndex::new(&geojson, Options::default());
    // A tile, its sibling, a tile below it and one of another branch, each
    // drilled down from the tiles the requests before it left.
    let tiles = [(7, 37, 48), (7, 37, 49), (9, 148, 192), (10, 297, 385), (8, 60, 95), (7, 36, 48)];
    let shared = index();
    for (z, x, y) in tiles {
        let expected = index().tile(z, x, y).unwrap();
        assert!(!expected.is_empty(), "tile {z}/{x}/{y} has features");
        let expected: Vec<_> = summary(&expected).into_iter().map(|(p, id)| (p.clone(), id.clone())).collect();
        assert_features_eq(&expected, &summary(&shared.tile(z, x, y).unwrap()));
    }
}

#[test]
fn tiles_cut_on_several_threads_at_once_are_the_tiles_cut_on_one() {
    let geojson = read("us-states.json");
    // Neighbors share the tiles above them that they're cut from.
    let tiles: Vec<(u8, u32, u32)> = (36..40)
        .flat_map(|x| (46..50).flat_map(move |y| [(7, x, y), (8, 2 * x, 2 * y + 1), (9, 4 * x + 1, 4 * y)]))
        .collect();
    let alone = TileIndex::new(&geojson, Options::default());
    let expected: Vec<Vec<_>> = tiles
        .iter()
        .map(|&(z, x, y)| {
            summary(&alone.tile(z, x, y).unwrap()).into_iter().map(|(p, id)| (p.clone(), id.clone())).collect()
        })
        .collect();

    let shared = TileIndex::new(&geojson, Options::default());
    std::thread::scope(|scope| {
        for offset in 0..8 {
            let (shared, tiles, expected) = (&shared, &tiles, &expected);
            scope.spawn(move || {
                for i in (0..tiles.len()).map(|i| (i + offset * 5) % tiles.len()) {
                    let (z, x, y) = tiles[i];
                    assert_features_eq(&expected[i], &summary(&shared.tile(z, x, y).unwrap()));
                }
            });
        }
    });
}

#[test]
fn a_triangle_across_the_antimeridian_reaches_each_tile_of_zoom_1() {
    let index = TileIndex::new(&read("dateline-triangle.json"), Options::default());
    for (x, y) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
        assert_eq!(index.tile(1, x, y).unwrap().len(), 1, "1/{x}/{y}");
    }
}

#[test]
fn a_polygon_that_covers_a_tile_is_its_square_within_the_buffer() {
    let options = Options { tile: TileOptions { buffer: 1024, ..TileOptions::default() }, ..Options::default() };
    let index = TileIndex::new(&read("polygon-bug.json"), options);
    let tile = index.tile(5, 19, 9).unwrap();
    let [feature] = &tile[..] else { panic!("{tile:?}") };
    let exterior = [(3072i16, 3072), (5120, 3072), (5120, 5120), (3072, 5120), (3072, 3072)];
    let expected = Geometry::Polygon(Polygon::new(LineString::from(exterior.to_vec()), vec![]));
    assert_eq!(feature.geometry, Some(expected));
}

#[test]
fn a_line_stays_where_it_is_down_to_zoom_20() {
    let options = Options {
        tile: TileOptions { extent: 8192, tolerance: 0.0, ..TileOptions::default() },
        max_zoom: 20,
        ..Options::default()
    };
    let index = TileIndex::new(&read("linestring.json"), options);
    let ends = [(-122.418_224_215_507_51, 37.778_525_145_991_72), (-122.417_070_865_631_09, 37.780_424_620_898_664)];
    // The tile at each zoom whose buffer has the whole line.
    #[rustfmt::skip]
    let tiles: [(u32, u32); 21] = [
        (0, 0), (0, 0), (0, 1), (1, 3), (2, 6), (5, 12), (10, 24), (20, 49), (40, 98), (81, 197), (163, 395),
        (327, 791), (655, 1583), (1310, 3166), (2620, 6332), (5241, 12664), (10482, 25329), (20964, 50660),
        (41929, 101_320), (83859, 202_640), (167_719, 405_281),
    ];
    for (z, (x, y)) in (0u8..).zip(tiles) {
        let tile = index.tile(z, x, y).unwrap();
        let [feature] = &tile[..] else { panic!("{z}/{x}/{y}: {tile:?}") };
        let Some(Geometry::LineString(line)) = &feature.geometry else { panic!("not a line string") };
        let size = f64::from(1u32 << z) * 8192.0;
        let lng_lat = |point: &Coord<i16>| {
            let lng = (8192.0 * f64::from(x) + f64::from(point.x)) * 360.0 / size - 180.0;
            let y = 180.0 - (8192.0 * f64::from(y) + f64::from(point.y)) * 360.0 / size;
            (lng, 360.0 / PI * (y * PI / 180.0).exp().atan() - 90.0)
        };
        let tolerance = 0.1 / (1.0 + f64::from(z));
        assert_eq!(line.0.len(), 2);
        for (point, (lng, lat)) in line.0.iter().zip(ends) {
            let (actual_lng, actual_lat) = lng_lat(point);
            assert_abs_diff_eq!(lng, actual_lng, epsilon = tolerance);
            assert_abs_diff_eq!(lat, actual_lat, epsilon = tolerance);
        }
    }
}

fn name(properties: &PropertyMap) -> &str {
    match &properties["name"] {
        Value::String(s) => s,
        v => panic!("name is {v:?}"),
    }
}

#[test]
fn cut_tile_keeps_the_features_that_reach_the_tile() {
    for (input, clip, count, first) in [
        ("single-tile.json", false, 1, "P Street Northwest - Massachusetts Avenue Northwest"),
        ("us-states.json", true, 2, "District of Columbia"),
    ] {
        let tile = cut_tile(&read(input), 12, 1171, 1566, &TileOptions::default(), false, clip);
        assert_eq!(tile.len(), count, "{input}");
        assert_eq!(name(&tile[0].properties), first, "{input}");
    }
}

#[test]
fn cut_tile_gives_a_lines_pieces_where_along_the_line_they_lie() {
    let line = read("single-tile.json");
    let options = TileOptions { line_metrics: true, buffer: 64, tolerance: 3.0, ..TileOptions::default() };
    let metrics = |x| {
        let tile = cut_tile(&line, 13, x, 3133, &options, false, false);
        let [feature] = &tile[..] else { panic!("{tile:?}") };
        let metric = |key| match feature.properties[key] {
            Value::Double(d) => d,
            ref v => panic!("{key} is {v:?}"),
        };
        (metric("mapbox_clip_start"), metric("mapbox_clip_end"))
    };
    let (left_start, left_end) = metrics(2342);
    assert_ulps_eq!(left_start, 0.0);
    assert_abs_diff_eq!(left_end, 0.42103, epsilon = 1e-5);
    let (right_start, right_end) = metrics(2343);
    assert_abs_diff_eq!(right_start, 0.40349, epsilon = 1e-5);
    assert_ulps_eq!(right_end, 1.0);
}
