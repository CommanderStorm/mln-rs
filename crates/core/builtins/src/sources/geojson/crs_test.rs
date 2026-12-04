//! GeoJSON sources on maps drawn in a registered projection: their data is
//! tiled and clustered where the projection puts it, and handed back in
//! lng/lat.

use std::sync::Arc;

use approx::assert_abs_diff_eq;
use geo_types::{Geometry, Point};
use geojson::GeoJson;
use mln_engine::source::SourceType;
use mln_style::Style;
use mln_style::crs::{Crs, CrsConverter, CrsLatLng, CrsPoint, TileMatrixSet, WorldMapping};
use mln_style::feature::{Feature, Value};
use mln_style::source::SourceData;
use mln_style::sources::geojson::{GeoJSONOptions, GeoJsonSourceType};
use mln_style::tile_id::CanonicalTileID;

use super::{GeoJSONData, GeoJsonSource, create_geojson_data_in};
use crate::registry;

const POINT_AT_45: &str = r#"{"type": "Point", "coordinates": [45, 45]}"#;

/// Where tile 0/0/0 has the point at 45 E, 45 N in the identity projection,
/// whose square spans -90 to 90 on both axes.
const IDENTITY_45: Point<i16> = Point(geo_types::Coord { x: 6144, y: 2048 });

/// Where tile 0/0/0 has the point at 45 E, 45 N in Mercator.
const MERCATOR_45: Point<i16> = Point(geo_types::Coord { x: 5120, y: 2947 });

fn identity() -> WorldMapping {
    registry().style().projection("identity").expect("identity").clone()
}

fn geojson(json: &str) -> GeoJson {
    json.parse().expect("GeoJSON")
}

/// The data of `json`, built with `options` in `world`.
fn build(json: &str, options: GeoJSONOptions, world: &WorldMapping) -> Arc<dyn GeoJSONData> {
    create_geojson_data_in(geojson(json), &Arc::new(options), world).expect("data")
}

/// The points of tile 0/0/0 of `data`.
fn root_points(data: &Arc<dyn GeoJSONData>) -> Vec<Point<i16>> {
    data.tile(&CanonicalTileID::new(0, 0, 0))
        .iter()
        .map(|feature| match feature.geometry {
            Some(Geometry::Point(point)) => point,
            ref other => panic!("not a point: {other:?}"),
        })
        .collect()
}

/// A projection that scales lng/lat by ten, over a square 2000 units wide.
struct TimesTen;

impl CrsConverter for TimesTen {
    fn forward(&self, coords: &[CrsLatLng], positions: &mut [CrsPoint]) {
        for (position, coord) in positions.iter_mut().zip(coords) {
            *position = CrsPoint::new(coord.longitude * 10.0, coord.latitude * 10.0);
        }
    }

    fn inverse(&self, positions: &[CrsPoint], coords: &mut [CrsLatLng]) {
        for (coord, position) in coords.iter_mut().zip(positions) {
            *coord = CrsLatLng::new(position.y / 10.0, position.x / 10.0);
        }
    }
}

#[test]
fn geojson_data_is_tiled_where_its_projection_puts_it() {
    let times_ten = Crs::new(
        "test:times-ten",
        Box::new(TimesTen),
        TileMatrixSet::new(CrsPoint::new(-1000.0, 1000.0), 2000.0),
        [-90.0, 90.0],
    );
    for (name, world, at_45) in [
        ("identity", identity(), IDENTITY_45),
        ("mercator", WorldMapping::default(), MERCATOR_45),
        // 450, 450 is 0.725 across the square and 0.275 down it.
        ("times ten", WorldMapping::new(Arc::new(times_ten)), Point::new(5939, 2253)),
    ] {
        let data = build(POINT_AT_45, GeoJSONOptions::default(), &world);
        assert_eq!(vec![at_45], root_points(&data), "{name}");
        assert_eq!(&world, data.world(), "{name}");
    }
}

// Points outside the world square aren't wrapped around or clamped onto its
// edges.
#[test]
fn geojson_data_leaves_out_points_outside_the_world_square_of_a_registered_projection() {
    let data = build(
        r#"{"type": "FeatureCollection", "features": [
            {"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [-30, -30]}},
            {"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [150, 30]}},
            {"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [45, 135]}}]}"#,
        GeoJSONOptions::default(),
        &identity(),
    );
    assert_eq!(vec![Point::new(2731, 5461)], root_points(&data));
}

/// Two points at 45 E, 45 N, clustered in the identity projection, and the
/// ID of their cluster.
fn cluster_at_45() -> (Arc<dyn GeoJSONData>, u32) {
    let data = build(
        r#"{"type": "FeatureCollection", "features": [
            {"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [45, 45]}},
            {"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [45, 45]}}]}"#,
        GeoJSONOptions { cluster: true, ..GeoJSONOptions::default() },
        &identity(),
    );
    let tile = data.tile(&CanonicalTileID::new(0, 0, 0));
    let [cluster] = &tile[..] else { panic!("one cluster: {tile:?}") };
    assert_eq!(Some(Geometry::Point(IDENTITY_45)), cluster.geometry);
    let Some(Value::Uint(id)) = cluster.properties.get("cluster_id") else { panic!("a cluster ID") };
    (data, *id as u32)
}

/// Asserts that every feature of `features` is a point at 45 E, 45 N.
#[track_caller]
fn assert_at_45(features: &[Feature<f64>]) {
    for feature in features {
        let Some(Geometry::Point(point)) = feature.geometry else { panic!("not a point: {feature:?}") };
        assert_abs_diff_eq!(point.x(), 45.0, epsilon = 1e-9);
        assert_abs_diff_eq!(point.y(), 45.0, epsilon = 1e-9);
    }
}

#[test]
fn geojson_data_returns_a_clusters_children_and_leaves_in_lng_lat_in_a_registered_projection() {
    let (data, id) = cluster_at_45();
    let children = data.children(id).expect("children");
    assert_eq!(2, children.len());
    assert_at_45(&children);
    let leaves = data.leaves(id, 10, 0).expect("leaves");
    assert_eq!(2, leaves.len());
    assert_at_45(&leaves);
}

// Clustered data that isn't all points fails in a registered projection as
// it does in Mercator.
#[test]
fn clustered_data_with_a_feature_that_is_not_a_point_fails_as_in_mercator() {
    let line = r#"{"type": "FeatureCollection", "features": [
        {"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [0, 0]}},
        {"type": "Feature", "properties": {}, "geometry": {"type": "LineString", "coordinates": [[0, 0], [1, 1]]}}]}"#;
    let options = Arc::new(GeoJSONOptions { cluster: true, ..GeoJSONOptions::default() });
    let error = |world| create_geojson_data_in(geojson(line), &options, world).unwrap_err();
    assert_eq!(error(&WorldMapping::default()).message, error(&identity()).message);
}

/// The style of `json`, against the built-ins' registry.
fn style(json: &str) -> Style {
    Style::from_json(registry().style(), json).expect("a style")
}

/// The data of the style's GeoJSON source `id`.
fn source_data<'a>(style: &'a Style, id: &str) -> &'a SourceData<GeoJsonSourceType> {
    SourceData::<GeoJsonSourceType>::recover(style.source(id).expect("the source")).expect("a GeoJSON source")
}

/// What describing the style's GeoJSON source `id`'s options and `fetched`
/// gives on a map drawn in the style's projection.
fn describe(style: &Style, id: &str, fetched: Option<&str>) -> Arc<dyn GeoJSONData> {
    let (sender, receiver) = std::sync::mpsc::channel();
    let fetched = fetched.map(|json| Arc::new(json.as_bytes().to_vec()));
    GeoJsonSource::describe(
        &source_data(style, id).options,
        &style.world(),
        fetched,
        Box::new(move |described| {
            let _ = sender.send(described);
        }),
    );
    receiver.recv().expect("an answer").expect("described").expect("data")
}

// Inline and fetched data alike.
#[test]
fn a_sources_geojson_is_tiled_in_its_styles_projection() {
    for (projection, at_45) in [(r#""identity""#, IDENTITY_45), (r#""mercator""#, MERCATOR_45)] {
        let style = style(&format!(
            r#"{{"version": 8, "projection": {{"type": {projection}}},
                "sources": {{
                    "inline": {{"type": "geojson", "data": {POINT_AT_45}}},
                    "url": {{"type": "geojson", "data": "http://example.com/point.geojson"}}}},
                "layers": []}}"#
        ));
        assert_eq!(vec![at_45], root_points(&describe(&style, "inline", None)), "{projection}");
        assert_eq!(vec![at_45], root_points(&describe(&style, "url", Some(POINT_AT_45))), "{projection}");
    }
}
