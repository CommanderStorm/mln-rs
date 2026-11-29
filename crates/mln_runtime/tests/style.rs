// The map handle's style commands. They follow the C ABI suite
// (tools/c-abi-test/testdata/tests/native/abi/style/{sources,custom_sources,
// geojson,layers}.c) where it tests the same rules: the C API's custom
// sources keep their callbacks as values held for their sources.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use mln_engine::camera::ViewProjection;
use mln_engine::storage::response::Reason;
use mln_engine::storage::{ResourceError, Response};
use mln_runtime::{ErrorKind, GeoJsonSourceOptions, HeldSourceError, Map, ResourceRequest, ViewportOptions};
use mln_style::bitmap::PremultipliedImage;
use mln_style::expression::Functions;
use mln_style::geo::LatLng;
use mln_style::size::Size;
use mln_style::sources::{GeoJSONOptions, geojson_source};
use mln_style::types::{ProjectionDefinition, ProjectionType};

use crate::support::{EMPTY_STYLE, TestRuntime, map, runtime, wait, wait_err};

const EMPTY_GEOJSON_SOURCE: &str = r#"{"type":"geojson","data":{"type":"FeatureCollection","features":[]}}"#;

fn point_collection(name: &str) -> String {
    format!(
        r#"{{"type":"FeatureCollection","features":[{{"type":"Feature","geometry":{{"type":"Point","coordinates":[0,0]}},"properties":{{"name":"{name}"}}}}]}}"#
    )
}

/// A runtime whose provider fails every request, so that URL sources never
/// reach the network, and one of its maps with an empty style.
fn styled_map() -> (TestRuntime, Map) {
    let runtime = runtime();
    wait(runtime.set_resource_provider(|request: ResourceRequest| {
        let error = ResourceError::new(Reason::NotFound, "the style tests serve nothing");
        drop(request.respond(Response { error: Some(Box::new(error)), ..Response::default() }));
    }));
    let map = map(&runtime);
    wait(map.set_style_json(EMPTY_STYLE));
    (runtime, map)
}

#[test]
fn a_source_reports_its_url_attribution_and_tiles() {
    let (_runtime, map) = styled_map();
    wait(map.add_style_source_json("remote", r#"{"type":"raster","url":"fixture://tiles.json"}"#));
    let inline = r#"{"type":"vector","attribution":"Fixture tiles","tiles":["fixture://a/{z}/{x}/{y}.mvt","fixture://b/{z}/{x}/{y}.mvt"]}"#;
    wait(map.add_style_source_json("inline", inline));
    wait(map.add_style_source_json("geojson", r#"{"type":"geojson","data":"fixture://first.geojson"}"#));
    wait(map.set_geojson_source_url("geojson", "fixture://second.geojson"));

    let remote = wait(map.style_source("remote")).unwrap();
    assert_eq!((remote.source_type, remote.url.as_deref()), ("raster", Some("fixture://tiles.json")));
    assert!(remote.tiles.is_none() && remote.attribution.is_none());
    assert_eq!(remote.tile_size, Some(512));

    let inline = wait(map.style_source("inline")).unwrap();
    assert_eq!((inline.url.as_deref(), inline.attribution.as_deref()), (None, Some("Fixture tiles")));
    assert_eq!(inline.tiles.unwrap().urls, ["fixture://a/{z}/{x}/{y}.mvt", "fixture://b/{z}/{x}/{y}.mvt"]);
    assert!(inline.vector_encoding.is_some());

    assert_eq!(wait(map.style_source("geojson")).unwrap().url.as_deref(), Some("fixture://second.geojson"));
    assert!(wait(map.style_source("missing")).is_none());
}

#[test]
fn sources_list_in_style_order() {
    let (_runtime, map) = styled_map();
    let style = format!(
        r#"{{"version":8,"sources":{{"first":{EMPTY_GEOJSON_SOURCE},"second":{EMPTY_GEOJSON_SOURCE}}},"layers":[]}}"#
    );
    wait(map.set_style_json(style));
    wait(map.add_style_source_json("third", r#"{"type":"vector","tiles":["fixture://tiles/{z}/{x}/{y}"]}"#));
    wait(map.remove_style_source("first"));
    let sources = wait(map.style_sources());
    let listed: Vec<_> = sources.iter().map(|source| (source.id.as_str(), source.source_type)).collect();
    assert_eq!(listed, [("second", "geojson"), ("third", "vector")]);
}

#[test]
fn sources_list_in_the_order_they_were_added_not_by_id() {
    let (_runtime, map) = styled_map();
    let style =
        format!(r#"{{"version":8,"sources":{{"c":{EMPTY_GEOJSON_SOURCE},"b":{EMPTY_GEOJSON_SOURCE}}},"layers":[]}}"#);
    wait(map.set_style_json(style));
    wait(map.add_style_source_json("a", EMPTY_GEOJSON_SOURCE));
    let sources = wait(map.style_sources());
    let listed: Vec<_> = sources.iter().map(|source| source.id.as_str()).collect();
    assert_eq!(listed, ["c", "b", "a"]);
}

#[test]
fn a_geojson_source_reports_the_options_its_data_needs() {
    let (_runtime, map) = styled_map();
    let clustered = r#"{"type":"geojson","data":{"type":"FeatureCollection","features":[]},"minzoom":3,"maxzoom":12,"buffer":64,"tolerance":0.5,"cluster":true,"clusterRadius":40,"clusterMaxZoom":10,"clusterMinPoints":3,"clusterProperties":{"total":["+",["get","weight"]]}}"#;
    wait(map.add_style_source_json("clustered", clustered));
    let options = wait(map.style_source("clustered")).unwrap().geojson.unwrap();
    assert_eq!((options.min_zoom, options.max_zoom, options.buffer, options.cluster_radius), (3, 12, 64, 40));
    assert_eq!((options.cluster_max_zoom, options.cluster_min_points, options.cluster), (10, 3, true));
    let properties = options.cluster_properties.clone().unwrap();
    assert!(properties.contains("\"total\""), "{properties}");

    // The reported properties parse back into the same expressions.
    let wrapper = format!(r#"{{"type":"geojson","data":"fixture://copy.geojson","clusterProperties":{properties}}}"#);
    wait(map.add_style_source_json("copy", wrapper));
    let copy = wait(map.style_source("copy")).unwrap().geojson.unwrap();
    assert_eq!(copy.cluster_properties, options.cluster_properties);

    // The same options add a source of their own.
    wait(map.add_geojson_source("added", options.clone()));
    assert_eq!(wait(map.style_source("added")).unwrap().geojson, Some(options));
    assert!(wait(map.style_source("clustered")).unwrap().vector_encoding.is_none());
}

#[test]
fn a_geojson_source_keeps_its_attribution_through_new_data() {
    let (_runtime, map) = styled_map();
    let options =
        GeoJsonSourceOptions { attribution: Some("Fixture data".to_owned()), ..GeoJsonSourceOptions::default() };
    wait(map.add_geojson_source("attributed", options));
    wait(map.set_geojson_source_data("attributed", r#"{"type":"Point","coordinates":[0,0]}"#));
    assert_eq!(wait(map.style_source("attributed")).unwrap().attribution.as_deref(), Some("Fixture data"));
    let error = wait_err(map.add_geojson_source("attributed", GeoJsonSourceOptions::default()));
    assert_eq!(
        (error.kind, error.message.as_str()),
        (ErrorKind::AlreadyExists, "source \"attributed\" already exists")
    );
}

#[test]
fn a_geojson_source_checks_its_options() {
    let (_runtime, map) = styled_map();
    let refused = |options: GeoJsonSourceOptions| {
        let error = map.add_geojson_source("refused", options).unwrap_err();
        assert_eq!(error.kind, ErrorKind::InvalidArgument, "{}", error.message);
        error.message
    };
    let defaults = GeoJsonSourceOptions::default;
    assert!(refused(GeoJsonSourceOptions { max_zoom: 25, ..defaults() }).contains("[0, 24]"));
    assert!(refused(GeoJsonSourceOptions { cluster_max_zoom: 31, ..defaults() }).contains("[0, 30]"));
    assert!(refused(GeoJsonSourceOptions { min_zoom: 10, max_zoom: 4, ..defaults() }).contains("min_zoom"));
    assert!(refused(GeoJsonSourceOptions { tolerance: f64::NAN, ..defaults() }).contains("tolerance"));
    assert!(refused(GeoJsonSourceOptions { buffer: 513, ..defaults() }).contains("512"));
    assert!(refused(GeoJsonSourceOptions { cluster_radius: 4096, ..defaults() }).contains("4095"));
    let limits =
        GeoJsonSourceOptions { max_zoom: 24, cluster_max_zoom: 30, buffer: 512, cluster_radius: 4095, ..defaults() };
    wait(map.add_geojson_source("limits", limits));

    // Cluster properties parse on the runtime's thread.
    let plain = GeoJsonSourceOptions { cluster_properties: Some(r#"{"total":5}"#.to_owned()), ..defaults() };
    assert!(plain.check_cluster_properties(&Functions::with_builtins()).is_err());
    let error = wait_err(map.add_geojson_source("plain", plain));
    assert_eq!(error.kind, ErrorKind::InvalidArgument, "{}", error.message);
    assert!(wait(map.style_source("plain")).is_none());
}

#[test]
fn geojson_data_checks_its_source_and_its_options() {
    let (_runtime, map) = styled_map();
    wait(map.add_geojson_source("plain", GeoJsonSourceOptions::default()));
    wait(
        map.add_geojson_source("clustered", GeoJsonSourceOptions { cluster: true, ..GeoJsonSourceOptions::default() }),
    );
    wait(map.set_geojson_source_data("clustered", point_collection("kept")));

    let refused = |source: &str, data: &str| {
        let error = wait_err(map.set_geojson_source_data(source, data));
        assert_eq!(error.kind, ErrorKind::InvalidArgument, "{}", error.message);
        error.message
    };
    assert!(refused("plain", r#"{"type":"FeatureCollection","features":[]}garbage"#).contains("not valid JSON"));
    let line = r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"LineString","coordinates":[[0,0],[1,1]]},"properties":{}}]}"#;
    assert!(refused("clustered", line).contains("feature 0 has LineString geometry"));
    assert!(refused("clustered", r#"{"type":"Point","coordinates":[0,0]}"#).contains("the data is a bare geometry"));
    // Clustering's rules belong to clustering alone.
    wait(map.set_geojson_source_data("plain", line));
    wait(map.set_geojson_source_data("clustered", r#"{"type":"FeatureCollection","features":[]}"#));
    // A filter may drop the features that aren't points.
    let filtered = r#"{"type":"geojson","data":{"type":"FeatureCollection","features":[]},"cluster":true,"filter":["==",["geometry-type"],"Point"]}"#;
    wait(map.add_style_source_json("filtered", filtered));
    let mixed =
        line.replace("[{", r#"[{"type":"Feature","geometry":{"type":"Point","coordinates":[0,0]},"properties":{}},{"#);
    wait(map.set_geojson_source_data("filtered", mixed));

    let missing = wait_err(map.set_geojson_source_data("missing", point_collection("lost")));
    assert_eq!((missing.kind, missing.message.as_str()), (ErrorKind::NotFound, "source \"missing\" does not exist"));
    wait(map.add_style_source_json("raster", r#"{"type":"raster","tiles":["fixture://{z}/{x}/{y}.png"]}"#));
    let raster = wait_err(map.set_geojson_source_data("raster", point_collection("lost")));
    assert_eq!(raster.message, "source \"raster\" is not a GeoJSON source");
    let tiling = wait_err(map.set_geojson_source_synchronous_tiling("raster", true));
    assert_eq!(tiling.kind, ErrorKind::InvalidArgument);
}

#[test]
fn only_the_newest_waiting_geojson_data_follows_the_data_being_built() {
    let (_runtime, map) = styled_map();
    wait(map.add_geojson_source("points", GeoJsonSourceOptions::default()));
    let first = map.set_geojson_source_data("points", point_collection("first")).unwrap();
    let middle = map.set_geojson_source_data("points", point_collection("middle")).unwrap();
    let last = map.set_geojson_source_data("points", point_collection("last")).unwrap();
    assert!(first.wait().is_ok());
    let middle = middle.wait();
    assert!(middle.as_ref().map_or_else(|error| error.kind == ErrorKind::Cancelled, |_| true), "{middle:?}");
    assert!(last.wait().is_ok());

    // A URL replaces what still waits, and the removal of the source what is
    // being built.
    let building = map.set_geojson_source_data("points", point_collection("building")).unwrap();
    let waiting = map.set_geojson_source_data("points", point_collection("waiting")).unwrap();
    wait(map.set_geojson_source_url("points", "fixture://points.geojson"));
    let removed = map.remove_style_source("points").unwrap();
    for result in [building.wait(), waiting.wait()] {
        assert!(result.as_ref().map_or_else(|error| error.kind == ErrorKind::Cancelled, |_| true), "{result:?}");
    }
    removed.wait().unwrap();
}

#[test]
fn synchronous_tiling_installs_data_before_the_next_command() {
    let (_runtime, map) = styled_map();
    wait(map.add_geojson_source("points", GeoJsonSourceOptions::default()));
    wait(map.set_geojson_source_synchronous_tiling("points", true));
    let installed = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&installed);
    map.set_geojson_source_data("points", point_collection("now")).unwrap().on_complete(move |result| {
        result.unwrap();
        seen.fetch_add(1, Ordering::SeqCst);
    });
    // A query after the data sees it completed, since nothing waited.
    wait(map.style_sources());
    assert_eq!(installed.load(Ordering::SeqCst), 1);
}

fn image(width: u32, height: u32) -> PremultipliedImage {
    PremultipliedImage::new(Size::new(width, height))
}

fn corners(offset: f64) -> [LatLng; 4] {
    let corner = |latitude, longitude| LatLng::new(latitude, longitude + offset).unwrap();
    [corner(1.0, 2.0), corner(1.0, 3.0), corner(0.0, 3.0), corner(0.0, 2.0)]
}

#[test]
fn image_sources_take_corners_images_and_urls() {
    let (_runtime, map) = styled_map();
    wait(map.add_image_source("inline-image", corners(0.0), image(2, 2)));
    assert_eq!(wait(map.style_source("inline-image")).unwrap().source_type, "image");
    assert_eq!(wait(map.image_source_coordinates("inline-image")), corners(0.0));
    wait(map.set_image_source_coordinates("inline-image", corners(4.0)));
    assert_eq!(wait(map.image_source_coordinates("inline-image")), corners(4.0));
    wait(map.set_image_source_image("inline-image", image(1, 1)));
    wait(map.set_image_source_url("inline-image", "fixture://image.png"));
    assert_eq!(wait(map.style_source("inline-image")).unwrap().url.as_deref(), Some("fixture://image.png"));

    wait(map.add_style_source_json("geojson", EMPTY_GEOJSON_SOURCE));
    let wrong = wait_err(map.set_image_source_coordinates("geojson", corners(0.0)));
    assert_eq!(
        (wrong.kind, wrong.message.as_str()),
        (ErrorKind::InvalidArgument, "source \"geojson\" is not an image source")
    );
    assert_eq!(wait_err(map.image_source_coordinates("missing")).kind, ErrorKind::NotFound);
}

/// A value held for a source, which counts its drops.
struct Held(Arc<AtomicUsize>);

impl Drop for Held {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

/// Adds a GeoJSON source `id` that holds a value whose drops `drops` counts.
fn add_holding(map: &Map, id: &str, drops: &Arc<AtomicUsize>) -> Result<mln_runtime::Applied, mln_runtime::Error> {
    let source = geojson_source(id, Arc::new(GeoJSONOptions::default()));
    map.add_source_holding(source, Box::new(Held(Arc::clone(drops)))).unwrap().wait()
}

fn drops(count: &AtomicUsize) -> usize {
    count.load(Ordering::SeqCst)
}

#[test]
fn a_held_value_drops_once_its_source_leaves_the_style() {
    let (runtime, map) = styled_map();
    let removed = Arc::default();
    add_holding(&map, "removed", &removed).unwrap();
    assert_eq!(wait(map.style_source("removed")).unwrap().source_type, "geojson");
    assert_eq!(drops(&removed), 0);
    wait(map.remove_style_source("removed"));
    assert_eq!(drops(&removed), 1);

    // A failed add drops the value it carried before it completes.
    let duplicate = Arc::default();
    add_holding(&map, "kept", &Arc::default()).unwrap();
    assert_eq!(add_holding(&map, "kept", &duplicate).unwrap_err().kind, ErrorKind::AlreadyExists);
    assert_eq!(drops(&duplicate), 1);

    let replaced = Arc::default();
    add_holding(&map, "replaced", &replaced).unwrap();
    wait(map.set_style_json(r#"{"version":8,"name":"next","sources":{},"layers":[]}"#));
    assert_eq!(drops(&replaced), 1);

    let released = Arc::default();
    add_holding(&map, "released", &released).unwrap();
    wait(map.release());
    assert_eq!(drops(&released), 1);
    drop(runtime);
}

#[test]
fn a_held_value_is_reached_by_its_source_and_type() {
    let (_runtime, map) = styled_map();
    let count = Arc::default();
    add_holding(&map, "held", &count).unwrap();
    let reached = |id: &str| {
        map.with_held_source::<Held>(id, |held| held.map(|_| ()).map_err(|error| error.into_error("held")))
            .unwrap()
            .wait()
    };
    reached("held").unwrap();
    let other_type = map.with_held_source::<u32>("held", |held| {
        assert_eq!(held.err(), Some(HeldSourceError::NotHeld));
        Ok(())
    });
    other_type.unwrap().wait().unwrap();
    assert_eq!(reached("missing").unwrap_err().kind, ErrorKind::NotFound);

    // A source that replaced the holding one under its ID holds nothing.
    wait(map.remove_style_source("held"));
    wait(map.add_style_source_json("held", EMPTY_GEOJSON_SOURCE));
    let error = reached("held").unwrap_err();
    assert_eq!(
        (error.kind, error.message.as_str()),
        (ErrorKind::InvalidArgument, "source \"held\" holds no such value")
    );
    assert_eq!(drops(&count), 1);
}

#[test]
fn layers_move_below_their_before_layer() {
    let (_runtime, map) = styled_map();
    wait(map.add_style_source_json("points", EMPTY_GEOJSON_SOURCE));
    wait(map.add_style_layer_json(r#"{"id":"paper","type":"background"}"#, None));
    wait(map.add_style_layer_json(r#"{"id":"dots","type":"circle","source":"points"}"#, None));
    wait(map.move_style_layer("dots", Some("paper".to_owned())));
    wait(map.move_style_layer("paper", Some("paper".to_owned())));
    let ids: Vec<_> = wait(map.style_layers()).into_iter().map(|layer| layer.id).collect();
    assert_eq!(ids, ["dots", "paper"]);
    let dots = wait(map.style_layer("dots")).unwrap();
    assert_eq!((dots.layer_type, dots.source_id.as_deref(), dots.visible), ("circle", Some("points"), true));
    assert_eq!((dots.source_layer, dots.min_zoom, dots.max_zoom), (None, None, None));
    let paper = wait(map.style_layer("paper")).unwrap();
    assert_eq!(paper.source_id, None);
    let missing = wait_err(map.move_style_layer("dots", Some("absent".to_owned())));
    assert_eq!(missing.message, "before_layer_id \"absent\" does not exist");
}

#[test]
fn style_images_keep_what_they_were_set_with() {
    let (_runtime, map) = styled_map();
    let mut marker = mln_style::image::StyleImage::new(
        "marker".to_owned(),
        image(2, 1),
        2.0,
        true,
        vec![(0.0, 1.0)],
        Vec::new(),
        None,
        None,
        None,
    )
    .unwrap();
    marker.keep_unused = true;
    wait(map.set_style_image(marker));
    let read = wait(map.style_image("marker")).unwrap();
    assert_eq!((read.pixel_ratio, read.sdf, read.keep_unused), (2.0, true, true));
    assert_eq!(read.stretch_x, [(0.0, 1.0)]);
    wait(map.remove_style_image("marker"));
    assert!(wait(map.style_image("marker")).is_none());
    let missing = wait_err(map.remove_style_image("marker"));
    assert_eq!(
        (missing.kind, missing.message.as_str()),
        (ErrorKind::NotFound, "style image \"marker\" does not exist")
    );
}

#[test]
fn a_layer_move_publishes_one_render_update() {
    let (_runtime, map) = styled_map();
    wait(map.add_style_layer_json(r#"{"id":"a","type":"background"}"#, None));
    wait(map.add_style_layer_json(r#"{"id":"b","type":"background"}"#, None));
    let before = map.snapshot().unwrap().update_generation;
    let moved = wait(map.move_style_layer("a", None));
    assert_eq!((moved.render_update_generation, map.snapshot().unwrap().update_generation), (before + 1, before + 1));
}

#[test]
fn a_command_inside_a_group_names_the_update_that_its_end_shows() {
    let (_runtime, map) = styled_map();
    let before = map.snapshot().unwrap().update_generation;
    wait(map.begin_command_group());
    wait(map.begin_command_group());
    let added = wait(map.add_style_layer_json(r#"{"id":"a","type":"background"}"#, None));
    assert_eq!(added.render_update_generation, before + 1);
    assert_eq!(wait(map.end_command_group()).render_update_generation, before + 1);
    assert_eq!(map.snapshot().unwrap().update_generation, before);
    wait(map.add_style_layer_json(r#"{"id":"b","type":"background"}"#, None));
    assert_eq!(wait(map.end_command_group()).render_update_generation, before + 1);
    assert_eq!(map.snapshot().unwrap().update_generation, before + 1);
}

#[test]
fn root_properties_change_the_live_style_and_the_view() {
    let (_runtime, map) = styled_map();
    let snapshot = map.snapshot().unwrap();
    assert!(!snapshot.globe_rendering && !snapshot.view.viewport.globe_free_bearing);
    assert_eq!(snapshot.view.projection, ViewProjection::BuiltIn(ProjectionDefinition::new(ProjectionType::Mercator)));

    wait(map.set_style_root_property("projection", r#"{"type":"globe"}"#));
    assert_eq!(wait(map.style_root_property("projection")).as_deref(), Some(r#"{"type":"globe"}"#));
    let snapshot = map.snapshot().unwrap();
    assert!(snapshot.globe_rendering);
    let vertical_perspective = ProjectionDefinition::new(ProjectionType::VerticalPerspective);
    assert_eq!(snapshot.view.projection, ViewProjection::BuiltIn(vertical_perspective));

    wait(map.set_viewport_options(ViewportOptions { globe_free_bearing: Some(true), ..Default::default() }));
    assert!(map.snapshot().unwrap().view.viewport.globe_free_bearing);

    wait(map.set_style_root_property("sky", r#"{"atmosphere-blend":0.25}"#));
    assert_eq!(wait(map.style_root_property("sky")).as_deref(), Some(r#"{"atmosphere-blend":0.25}"#));
    wait(map.set_style_root_property("terrain", r#"{"source":"dem","exaggeration":2}"#));
    assert_eq!(wait(map.style_root_property("terrain")).as_deref(), Some(r#"{"source":"dem","exaggeration":2.0}"#));
    wait(map.set_style_root_property("terrain", "null"));
    assert_eq!(ErrorKind::Unsupported, wait_err(map.set_style_root_property("zoom", "4")).kind);
    assert_eq!(ErrorKind::InvalidArgument, wait_err(map.set_style_root_property("layers", "[]")).kind);
    assert_eq!(ErrorKind::InvalidArgument, wait_err(map.style_root_property("sources")).kind);

    wait(map.set_style_root_property("projection", "null"));
    assert!(!map.snapshot().unwrap().globe_rendering);
}
