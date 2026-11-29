//! GeoJSON sources on maps drawn in a registered projection, with the cases
//! of GL JS's
//! "[loadData in a registered projection](https://github.com/maplibre/maplibre-gl-js/blob/8a0091c64a25265a5c3883aeedcea96687c00d52/src/source/geojson_worker_source.test.ts#L720-L826)"
//! (`geojson_worker_source.test.ts`).

use std::sync::Arc;

use approx::assert_abs_diff_eq;
use geo_types::{Geometry, Point};
use geojson::GeoJson;
use mln_engine::source::SourceType;
use mln_style::Style;
use mln_style::crs::{Crs, CrsConverter, TileMatrixSet, WorldMapping};
use mln_style::feature::{Feature, Value};
use mln_style::source::SourceData;
use mln_style::sources::geojson::{GeoJSONOptions, GeoJsonSourceType};
use mln_style::tile_id::CanonicalTileID;

use super::{GeoJSONData, GeoJsonSource, create_geojson_data, create_geojson_data_in};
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

// gtest: Source.GeoJSONDataTilesTheDataWhereTheIdentityProjectionPutsIt
#[test]
fn geojson_data_tiles_the_data_where_the_identity_projection_puts_it() {
    let data = build(POINT_AT_45, GeoJSONOptions::default(), &identity());
    assert_eq!(vec![IDENTITY_45], root_points(&data));
    assert_eq!(&identity(), data.world());
    let data = create_geojson_data(geojson(POINT_AT_45), &GeoJSONOptions::default_options()).unwrap();
    assert_eq!(vec![MERCATOR_45], root_points(&data));
    assert_eq!(&WorldMapping::default(), data.world());
}

/// A projection that scales lng/lat by ten, over a square 2000 units wide.
struct TimesTen;

impl CrsConverter for TimesTen {
    fn forward(&self, lng_lats: &[[f64; 2]], positions: &mut [[f64; 2]]) {
        for (position, [lng, lat]) in positions.iter_mut().zip(lng_lats) {
            *position = [lng * 10.0, lat * 10.0];
        }
    }

    fn inverse(&self, positions: &[[f64; 2]], lng_lats: &mut [[f64; 2]]) {
        for (lng_lat, [x, y]) in lng_lats.iter_mut().zip(positions) {
            *lng_lat = [x / 10.0, y / 10.0];
        }
    }
}

// GL JS: "tiles the data where the projection handler puts it".
// https://github.com/maplibre/maplibre-gl-js/blob/8a0091c64a25265a5c3883aeedcea96687c00d52/src/source/geojson_worker_source.test.ts#L747-L753
#[test]
fn geojson_data_tiles_the_data_where_a_registered_projection_puts_it() {
    let crs = Crs {
        name: "test:times-ten".to_owned(),
        converter: Box::new(TimesTen),
        tile_matrix_set: TileMatrixSet { origin: [-1000.0, 1000.0], extent_at_zoom0: 2000.0 },
    };
    let data = build(POINT_AT_45, GeoJSONOptions::default(), &WorldMapping::new(Arc::new(crs)));
    // 450, 450 is 0.725 across the square and 0.275 down it.
    assert_eq!(vec![Point::new(5939, 2253)], root_points(&data));
}

// gtest: Source.GeoJSONDataLeavesOutPointsOutsideTheWorldSquareOfARegisteredProjection
// GL JS: "leaves out points outside the grid square instead of wrapping them
// around or clamping them onto its top edge".
// https://github.com/maplibre/maplibre-gl-js/blob/8a0091c64a25265a5c3883aeedcea96687c00d52/src/source/geojson_worker_source.test.ts#L788-L796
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

// gtest: Source.GeoJSONDataReturnsClusterLeavesInLatLngInARegisteredProjection
// GL JS: "returns cluster leaves in lng/lat".
// https://github.com/maplibre/maplibre-gl-js/blob/8a0091c64a25265a5c3883aeedcea96687c00d52/src/source/geojson_worker_source.test.ts#L816-L825
#[test]
fn geojson_data_returns_cluster_leaves_in_lng_lat_in_a_registered_projection() {
    let (data, id) = cluster_at_45();
    let leaves = data.leaves(id, 10, 0).expect("leaves");
    assert_eq!(2, leaves.len());
    assert_at_45(&leaves);
}

#[test]
fn geojson_data_returns_cluster_children_in_lng_lat_in_a_registered_projection() {
    let (data, id) = cluster_at_45();
    let children = data.children(id).expect("children");
    assert_eq!(2, children.len());
    assert_at_45(&children);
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

// gtest: Source.GeoJSONSourceTilesInlineDataInTheStylesProjection
// gtest: Source.GeoJSONSourceTilesDataFromAURLInTheStylesProjection
// gtest: Source.GeoJSONSourceTilesDataInLatLngInABuiltInProjection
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
