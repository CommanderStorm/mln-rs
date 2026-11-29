//! GeoJSON sources on a map whose style's projection changes between
//! registered projections and Mercator. A source tiles its GeoJSON again in
//! the new projection, from its URL or the style. It keeps no GeoJSON set on
//! it, in any projection: data tiled for another projection draws nothing,
//! and the source warns once that its data must be set again. Each test
//! names its sources apart from the other tests' ([`warnings_about`]).

use std::sync::Arc;

use approx::assert_abs_diff_eq;
use mln_engine::camera::CameraOptions;
use mln_engine::geo::ScreenCoordinate;
use mln_engine::storage::Response;
use mln_runtime::registry::{Crs, Registry, RegistryBuilder, TileMatrixSet, register_builtins};
use mln_runtime::{RenderedQueryGeometry, RenderedQueryOptions};
use mln_style::constants::EXTENT;
use mln_style::geo::LatLng;
use mln_style::size::Size;

use crate::support::still::{StillMap, StillOptions, serve};
use crate::support::{wait, warnings};

const SIDE: u32 = 256;

const POINT: &str = r#"{"type": "Point", "coordinates": [45, 45]}"#;

const EMPTY: &str = r#"{"type": "FeatureCollection", "features": []}"#;

/// The data of a source that loads [`POINT`] from its URL.
const URL: &str = r#""http://example.com/point.geojson""#;

/// Where every test's point is, at 45 E, 45 N.
fn place() -> LatLng {
    LatLng::new(45.0, 45.0).unwrap()
}

/// The identity's coordinates over a square twice as wide as the world.
fn wide_identity(name: &str) -> Crs {
    let Crs { converter, .. } = Crs::identity();
    let tile_matrix_set = TileMatrixSet { origin: [-360.0, 360.0], extent_at_zoom0: 720.0 };
    Crs { name: name.to_owned(), converter, tile_matrix_set }
}

/// The built-ins and the wide identity, as `test:wide-identity`.
fn registry() -> Arc<Registry> {
    let mut builder = RegistryBuilder::new();
    register_builtins(&mut builder).unwrap();
    builder.add_projection(wide_identity("test:wide-identity")).unwrap();
    builder.build()
}

/// A still map of `style` over [`registry`], whose URLs give [`POINT`].
fn still(style: &str) -> StillMap {
    warnings();
    let options = StillOptions { size: Size::new(SIDE, SIDE), registry: Some(registry()), ..StillOptions::default() };
    let map = StillMap::new(options);
    serve(&map.runtime, |_| Response { data: Some(Arc::new(POINT.as_bytes().to_vec())), ..Response::default() });
    map.load_json(style);
    map
}

/// Sets the style's projection to the one of type `type_`.
fn set_projection(map: &StillMap, type_: &str) {
    wait(map.map.set_style_root_property("projection", format!(r#"{{"type": "{type_}"}}"#)));
}

/// Sets the data of the GeoJSON source `id` to `geojson`, which the runtime
/// builds in the world square of the source's style.
fn set_geojson(map: &StillMap, id: &str, geojson: &str) {
    wait(map.map.set_geojson_source_data(id, geojson));
}

/// Draws the map centered on [`place`] at zoom 0, and returns how many
/// points it draws, checking that each is there to within a unit of the
/// zoom 0 tile, where a query takes it from.
fn points_drawn(map: &StillMap) -> usize {
    let tile_unit_in_degrees = 360.0 / f64::from(EXTENT);
    map.jump(CameraOptions { center: Some(place()), zoom: Some(0.0), ..Default::default() });
    map.render();
    let view = RenderedQueryGeometry::Box {
        min: ScreenCoordinate::new(0.0, 0.0),
        max: ScreenCoordinate::new(f64::from(SIDE), f64::from(SIDE)),
    };
    let features = map.query(view, RenderedQueryOptions::default());
    for feature in &features {
        let Some(geo_types::Geometry::Point(point)) = feature.geometry else { panic!("a point: {feature:?}") };
        assert_abs_diff_eq!(point.x(), place().longitude(), epsilon = tile_unit_in_degrees);
        assert_abs_diff_eq!(point.y(), place().latitude(), epsilon = tile_unit_in_degrees);
    }
    features.len()
}

/// The warning of the GeoJSON source `id` about data that draws nothing.
fn draws_nothing(id: &str) -> String {
    format!(
        "GeoJSON source has data tiled for another projection and draws nothing; set its data again after changing \
         the projection. source_id={id}"
    )
}

/// The warnings so far that name one of the sources `ids`, which no other
/// test's warnings name where tests share the process's log.
fn warnings_about(ids: &[&str]) -> Vec<String> {
    let names =
        |warning: &String| ids.iter().any(|id| warning.split(' ').any(|field| field == format!("source_id={id}")));
    warnings().into_iter().filter(names).collect()
}

/// The style in the projection of type `projection`, with a circle layer of
/// each GeoJSON source `sources`, its id and its `data`.
fn style(projection: &str, sources: &[(&str, &str)]) -> String {
    let source = |(id, data): &(&str, &str)| format!(r#""{id}": {{"type": "geojson", "data": {data}}}"#);
    let layer = |(id, _): &(&str, &str)| format!(r#"{{"id": "{id}", "type": "circle", "source": "{id}"}}"#);
    format!(
        r#"{{"version": 8, "projection": {{"type": "{projection}"}}, "sources": {{{}}}, "layers": [{}]}}"#,
        sources.iter().map(source).collect::<Vec<_>>().join(","),
        sources.iter().map(layer).collect::<Vec<_>>().join(",")
    )
}

// gtest: Map.GeoJSONTiledForAnotherProjectionIsNotDrawn
// A host's data is tiled for another projection than its style's once the
// projection changes after it was set in Mercator, which keeps no GeoJSON
// to tile again.
#[test]
fn geojson_tiled_for_another_projection_is_not_drawn() {
    let id = "tiled-in-mercator";
    let map = still(&style("mercator", &[(id, EMPTY)]));
    set_geojson(&map, id, POINT);
    set_projection(&map, "identity");
    assert_eq!(0, points_drawn(&map));
    assert_eq!(0, points_drawn(&map));
    assert_eq!(vec![draws_nothing(id)], warnings_about(&[id]));

    // Data built in the projection that the source reports draws.
    set_geojson(&map, id, POINT);
    assert_eq!(1, points_drawn(&map));
    assert_eq!(vec![draws_nothing(id)], warnings_about(&[id]));
}

// gtest: Map.GeoJSONIsTiledAgainWhenTheProjectionChanges
// The style's GeoJSON and a URL's are tiled again; the data set on a source
// isn't kept. GL JS's guide lists a change of projection after the sources
// load as unsupported:
// https://github.com/maplibre/maplibre-gl-js/blob/8a0091c64a25265a5c3883aeedcea96687c00d52/docs/guides/custom-crs.md?plain=1#L221
#[test]
fn geojson_is_tiled_again_when_the_projection_changes() {
    let (inline, set, url) = ("inline-tiled-again", "set-tiled-again", "url-tiled-again");
    let map = still(&style("identity", &[(inline, POINT), (set, EMPTY), (url, URL)]));
    set_geojson(&map, set, POINT);
    assert_eq!(3, points_drawn(&map));

    set_projection(&map, "test:wide-identity");
    assert_eq!(2, points_drawn(&map));
    set_projection(&map, "mercator");
    assert_eq!(2, points_drawn(&map));
    assert_eq!(vec![draws_nothing(set)], warnings_about(&[inline, set, url]));
}

// gtest: Map.GeoJSONFromAURLIsTiledInTheProjectionSetWhileItLoads
#[test]
fn geojson_from_a_url_is_tiled_in_the_projection_set_while_it_loads() {
    let id = "url-while-loading";
    let map = still(&style("identity", &[(id, URL)]));
    // The URL's GeoJSON loads and is tiled off the map's thread, which the
    // projection's change can overtake.
    set_projection(&map, "mercator");
    assert_eq!(1, points_drawn(&map));
    assert_eq!(Vec::<String>::new(), warnings_about(&[id]));
}

// GeoJSON set on a source isn't kept in any projection, and its data draws
// again in the projection it was tiled in. The style's GeoJSON is the style's
// own, kept in any projection, so it is tiled again and draws.
#[test]
fn geojson_set_on_a_source_is_kept_in_no_projection() {
    let (inline, set) = ("style-geojson", "set-on-the-source");
    let map = still(&style("mercator", &[(inline, POINT), (set, EMPTY)]));
    set_geojson(&map, set, POINT);
    assert_eq!(2, points_drawn(&map));

    set_projection(&map, "identity");
    assert_eq!(1, points_drawn(&map));
    set_geojson(&map, set, POINT);
    assert_eq!(2, points_drawn(&map));
    set_projection(&map, "mercator");
    assert_eq!(1, points_drawn(&map));
    set_projection(&map, "identity");
    assert_eq!(2, points_drawn(&map));
    assert_eq!(vec![draws_nothing(set), draws_nothing(set)], warnings_about(&[inline, set]));
}

// gtest: Map.GeoJSONThatCannotBeTiledAgainWarnsOnce
#[test]
fn geojson_that_cannot_be_tiled_again_warns_once() {
    let (given, url) = ("given-in-mercator", "url-in-any-projection");
    let map = still(&style("mercator", &[(given, EMPTY), (url, URL)]));
    set_geojson(&map, given, POINT);
    assert_eq!(2, points_drawn(&map));

    set_projection(&map, "identity");
    assert_eq!(1, points_drawn(&map));
    set_projection(&map, "test:wide-identity");
    assert_eq!(1, points_drawn(&map));
    assert_eq!(vec![draws_nothing(given)], warnings_about(&[given, url]));

    set_geojson(&map, given, POINT);
    assert_eq!(2, points_drawn(&map));
    assert_eq!(vec![draws_nothing(given)], warnings_about(&[given, url]));
}

// `within` and `distance` take a feature's tile coordinates to lng/lat
// through the map's projection, so the point is inside a square around it,
// and near itself, in a registered projection as in Mercator.
#[test]
fn geometry_filters_place_features_in_the_projection() {
    let square = r#"{"type": "Polygon", "coordinates": [[[44, 44], [46, 44], [46, 46], [44, 46], [44, 44]]]}"#;
    let near = r#"["<", ["distance", {"type": "Point", "coordinates": [45, 45]}], 10000]"#;
    for (id, filter) in [("within-a-square", format!(r#"["within", {square}]"#)), ("near-itself", near.to_owned())] {
        let map = still(&format!(
            r#"{{"version": 8, "projection": {{"type": "identity"}},
                "sources": {{"{id}": {{"type": "geojson", "data": {POINT}}}}},
                "layers": [{{"id": "{id}", "type": "circle", "source": "{id}", "filter": {filter}}}]}}"#
        ));
        assert_eq!(1, points_drawn(&map), "{id} in the identity");
        set_projection(&map, "test:wide-identity");
        assert_eq!(1, points_drawn(&map), "{id} in the wide identity");
        set_projection(&map, "mercator");
        assert_eq!(1, points_drawn(&map), "{id} in Mercator");
        assert_eq!(Vec::<String>::new(), warnings_about(&[id]));
    }
}
