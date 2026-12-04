//! Clusters testdata/supercluster/places.json in Mercator, and points in a
//! world that doesn't wrap.

use std::sync::Arc;

use approx::assert_abs_diff_eq;
use geo_types::{Geometry, Point};
use mln_style::crs::{Crs, CrsConverter, CrsLatLng, CrsPoint, TileMatrixSet, WorldMapping};
use mln_style::feature::{Feature, Identifier, PropertyMap, Value};
use serde_json::Value as Json;

use super::{Aggregate, Clusters, Error, MAX_ZOOM, Options, abbreviate};
use crate::sources::geojson::TileFeatures;

const DEFAULT: Options = Options { max_zoom: 16, radius: 40.0, extent: 512, min_points: 2, generate_id: false };

/// `features` clustered in Mercator with `options` and `aggregate`.
fn mercator(features: Vec<Feature<f64>>, options: Options, aggregate: Option<&dyn Aggregate>) -> Clusters {
    Clusters::new(features, &WorldMapping::default(), options, aggregate).unwrap()
}

fn places() -> Vec<Feature<f64>> {
    let path = std::path::Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").unwrap())
        .join("testdata/supercluster/places.json");
    let json: Json = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    json["features"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            let coords = &f["geometry"]["coordinates"];
            let mut feature = Feature::new(Point::new(coords[0].as_f64().unwrap(), coords[1].as_f64().unwrap()));
            for (key, value) in f["properties"].as_object().unwrap() {
                let value = match value {
                    Json::String(s) => Value::String(s.clone()),
                    Json::Number(n) if n.is_u64() => Value::Uint(n.as_u64().unwrap()),
                    Json::Number(n) => Value::Double(n.as_f64().unwrap()),
                    _ => continue,
                };
                feature.properties.insert(key.clone(), value);
            }
            feature
        })
        .collect()
}

fn uint(properties: &PropertyMap, key: &str) -> u64 {
    match properties.get(key) {
        Some(Value::Uint(u)) => *u,
        v => panic!("{key}: {v:?}"),
    }
}

fn name(feature: &Feature<f64>) -> &str {
    match feature.properties.get("name") {
        Some(Value::String(s)) => s,
        v => panic!("name: {v:?}"),
    }
}

fn is_cluster(properties: &PropertyMap) -> bool {
    matches!(properties.get("cluster"), Some(Value::Bool(true)))
}

fn point_count(tile: &TileFeatures) -> u64 {
    tile.iter().map(|f| if is_cluster(&f.properties) { uint(&f.properties, "point_count") } else { 1 }).sum()
}

/// Sums the points' `scalerank` into `sum`.
struct Sum;

impl Aggregate for Sum {
    fn map(&self, properties: &PropertyMap) -> PropertyMap {
        PropertyMap::from_iter([("sum".to_owned(), Value::Uint(uint(properties, "scalerank")))])
    }

    fn reduce(&self, accumulated: &mut PropertyMap, other: &PropertyMap) {
        let sum = uint(accumulated, "sum") + uint(other, "sum");
        accumulated.insert("sum".to_owned(), Value::Uint(sum));
    }
}

#[test]
fn clusters_every_point_once() {
    let clusters = mercator(places(), DEFAULT, None);
    let tile = clusters.tile(0, 0, 0);
    assert_eq!(tile.len(), 39);
    assert_eq!(point_count(&tile), 196);
}

#[test]
fn finds_a_clusters_children_leaves_and_expansion_zoom() {
    let clusters = mercator(places(), DEFAULT, None);

    let children = clusters.children(1).unwrap();
    let counts: Vec<_> =
        children.iter().map(|c| c.properties.get("point_count").map(|_| uint(&c.properties, "point_count"))).collect();
    assert_eq!(counts, [Some(6), Some(7), Some(2), None]);
    assert_eq!(name(&children[3]), "Bermuda Islands");

    let names: Vec<_> = clusters.children(994).unwrap().iter().map(|c| name(c).to_owned()).collect();
    assert_eq!(names, ["Cape Hope", "Point Barrow"]);

    assert_eq!(clusters.expansion_zoom(1), Ok(1));
    assert_eq!(clusters.expansion_zoom(33), Ok(1));
    assert_eq!(clusters.expansion_zoom(257), Ok(1));
    assert_eq!(clusters.expansion_zoom(994), Ok(2));

    let leaves = clusters.leaves(1, 10, 5).unwrap();
    assert_eq!(
        leaves.iter().map(name).collect::<Vec<_>>(),
        [
            "Niagara Falls",
            "Cape San Blas",
            "Cape Sable",
            "Cape Canaveral",
            "San  Salvador",
            "Cabo Gracias a Dios",
            "I. de Cozumel",
            "Grand Cayman",
            "Miquelon",
            "Cape Bauld",
        ]
    );
}

#[test]
fn leaves_page_through_every_point_of_a_cluster() {
    let clusters = mercator(places(), DEFAULT, None);
    let all = clusters.leaves(1, usize::MAX, 0).unwrap();
    let count = clusters
        .children(1)
        .unwrap()
        .iter()
        .map(|c| c.properties.get("point_count").map_or(1, |_| uint(&c.properties, "point_count")))
        .sum::<u64>();
    assert_eq!(all.len() as u64, count);
    let paged: Vec<_> = (0..all.len()).step_by(4).flat_map(|offset| clusters.leaves(1, 4, offset).unwrap()).collect();
    assert_eq!(paged, all);
    assert_eq!(clusters.leaves(1, 10, all.len()), Ok(Vec::new()));
    assert_eq!(clusters.leaves(1, 0, 0), Ok(Vec::new()));
}

#[test]
fn an_unknown_cluster_is_not_found() {
    let clusters = mercator(places(), DEFAULT, None);
    for id in [0, 7, 32, u32::MAX] {
        assert_eq!(clusters.children(id), Err(Error::NoSuchCluster), "{id}");
        assert_eq!(clusters.leaves(id, 0, 0), Err(Error::NoSuchCluster), "{id}");
        assert_eq!(clusters.expansion_zoom(id), Err(Error::NoSuchCluster), "{id}");
    }
}

#[test]
fn expansion_zoom_can_pass_the_max_zoom() {
    let options = Options { radius: 60.0, extent: 256, max_zoom: 4, ..DEFAULT };
    let clusters = mercator(places(), options, None);
    assert_eq!(clusters.expansion_zoom(357), Ok(5));
}

#[test]
fn aggregates_cluster_properties() {
    let clusters = mercator(places(), DEFAULT, Some(&Sum));
    let tile = clusters.tile(0, 0, 0);
    assert_eq!(uint(&tile[0].properties, "sum"), 69);

    let options = Options { radius: 100.0, ..DEFAULT };
    let clusters = mercator(places(), options, Some(&Sum));
    let sums = |tile: &TileFeatures| -> Vec<u64> {
        tile.iter().filter(|f| is_cluster(&f.properties)).map(|f| uint(&f.properties, "sum")).collect()
    };
    assert_eq!(sums(&clusters.tile(0, 0, 0)), [298, 122, 12, 36, 98, 7, 24, 8, 125, 98, 125, 12, 36, 8]);
    assert_eq!(sums(&clusters.tile(1, 0, 0)), [146, 84, 63, 23, 34, 12, 19, 29, 8, 8, 80, 35]);
}

#[test]
fn keeps_clusters_to_the_min_points() {
    let options = Options { min_points: 5, ..DEFAULT };
    let clusters = mercator(places(), options, None);
    let tile = clusters.tile(0, 0, 0);
    assert_eq!(tile.len(), 49);
    assert!(tile.iter().filter(|f| is_cluster(&f.properties)).all(|f| uint(&f.properties, "point_count") >= 5));
    assert_eq!(point_count(&tile), 195);
}

#[test]
fn keeps_a_points_feature() {
    let mut features = places();
    features[0].id = Identifier::String("first".to_owned());
    let clusters = mercator(features.clone(), Options { min_points: usize::MAX, ..DEFAULT }, None);
    let alone = clusters.tile(0, 0, 0);
    let first = alone.iter().find(|f| f.id == Identifier::String("first".to_owned())).unwrap();
    assert_eq!(*first.properties, features[0].properties);
}

#[test]
fn rejects_a_feature_that_isnt_a_point() {
    let mut features = places();
    features[3].geometry = None;
    assert_eq!(Clusters::new(features, &WorldMapping::default(), DEFAULT, None).unwrap_err(), Error::NotAPoint(3));
}

#[test]
fn clusters_no_points() {
    let clusters = mercator(Vec::new(), DEFAULT, None);
    assert_eq!(clusters.tile(0, 0, 0), TileFeatures::new());
}

#[test]
fn abbreviates_counts_from_a_thousand() {
    assert_eq!(abbreviate(999), Value::Uint(999));
    for (count, text) in [(1000, "1k"), (1249, "1.2k"), (1250, "1.3k"), (9999, "10k"), (12_345, "12k")] {
        assert_eq!(abbreviate(count), Value::String(text.to_owned()));
    }
}

#[test]
fn a_cluster_that_takes_nothing_stays_as_it_is() {
    // Two points in one place cluster at the max zoom, and the cluster
    // stays the same below it. A max zoom past the highest counts as it.
    let mut features = places();
    features.truncate(1);
    features.push(features[0].clone());
    for (max_zoom, expansion_zoom) in [(DEFAULT.max_zoom, DEFAULT.max_zoom + 1), (u8::MAX, MAX_ZOOM + 1)] {
        let clusters = mercator(features.clone(), Options { max_zoom, ..DEFAULT }, None);
        let tile = clusters.tile(0, 0, 0);
        let [cluster] = &tile[..] else { panic!("{tile:?}") };
        let id = uint(&cluster.properties, "cluster_id") as u32;
        assert_eq!(clusters.children(id).unwrap().len(), 2, "{max_zoom}");
        assert_eq!(clusters.expansion_zoom(id), Ok(expansion_zoom), "{max_zoom}");
    }

    // A point alone isn't a cluster, whatever the min points.
    let mut features = places();
    features.truncate(1);
    let clusters = mercator(features, Options { min_points: 1, ..DEFAULT }, None);
    assert!(!is_cluster(&clusters.tile(0, 0, 0)[0].properties));
}

/// A projection whose world square is lng/lat itself, with latitude growing
/// down it: a world that doesn't wrap.
struct UnitSquare;

impl CrsConverter for UnitSquare {
    fn forward(&self, coords: &[CrsLatLng], positions: &mut [CrsPoint]) {
        for (position, coord) in positions.iter_mut().zip(coords) {
            *position = CrsPoint::new(coord.longitude, -coord.latitude);
        }
    }

    fn inverse(&self, positions: &[CrsPoint], coords: &mut [CrsLatLng]) {
        for (coord, position) in coords.iter_mut().zip(positions) {
            *coord = CrsLatLng::new(-position.y, position.x);
        }
    }
}

/// Points at `positions`, clustered where [`UnitSquare`] puts them.
fn in_unit_square(positions: &[(f64, f64)]) -> Clusters {
    let points = positions.iter().map(|&(x, y)| Feature::new(Point::new(x, y))).collect();
    let tile_matrix_set = TileMatrixSet::new(CrsPoint::new(0.0, 0.0), 1.0);
    let crs = Crs::new("test:unit-square", Box::new(UnitSquare), tile_matrix_set, [-90.0, 90.0]);
    Clusters::new(points, &WorldMapping::new(Arc::new(crs)), DEFAULT, None).unwrap()
}

#[test]
fn unit_square_without_wrap_leaves_out_points_outside_the_world() {
    let clusters = in_unit_square(&[(0.99, 0.5), (1.03, 0.5)]);

    let tile = clusters.tile(0, 0, 0);
    let [point] = &tile[..] else { panic!("{tile:?}") };
    assert_eq!(point.geometry, Some(Geometry::Point(Point::new(507, 256))));
}

#[test]
fn unit_square_without_wrap_has_no_tile_beside_the_world_and_copies_nothing_across_its_edges() {
    let clusters = in_unit_square(&[(0.01, 0.5), (0.99, 0.5), (0.5, 0.01), (0.5, 0.99)]);

    assert_eq!(clusters.tile(0, 1, 0), TileFeatures::new());
    assert_eq!(clusters.tile(0, 0, 1), TileFeatures::new());
    assert_eq!(clusters.tile(1, 0, 0).len(), 2);
}

#[test]
fn unit_square_clusters_come_back_in_the_square() {
    let clusters = in_unit_square(&[(0.5, 0.5), (0.5001, 0.5), (0.52, 0.5)]);

    let tile = clusters.tile(1, 1, 1);
    let [cluster] = &tile[..] else { panic!("{tile:?}") };
    let children = clusters.children(uint(&cluster.properties, "cluster_id") as u32).unwrap();
    assert_eq!(children.len(), 2);
    let inner = children.iter().find(|c| is_cluster(&c.properties)).unwrap();
    let Some(Geometry::Point(position)) = inner.geometry else { panic!("{inner:?}") };
    assert_abs_diff_eq!(position.x(), 0.50005, epsilon = 1e-12);
    assert_eq!(position.y(), 0.5);
}

#[test]
fn mercator_clusters_retain_points_at_and_beyond_latitude_limits() {
    let features: Vec<Feature> = [85.051_128_779_806_59, -85.051_128_779_806_59, 90.0, -90.0]
        .into_iter()
        .map(|lat| Feature::new(Geometry::Point(Point::new(0.0, lat))))
        .collect();
    let clusters = mercator(features, DEFAULT, None);
    let tile = clusters.tile(0, 0, 0);
    let total: u64 =
        tile.iter().map(|f| if is_cluster(&f.properties) { uint(&f.properties, "point_count") } else { 1 }).sum();
    assert_eq!(total, 4);
}
