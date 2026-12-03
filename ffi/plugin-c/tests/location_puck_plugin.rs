//! End-to-end validation of `mln_location_puck::LocationPuckPlugin` over the
//! C Plugin ABI (`mln_plugin_c`):
//! - Runs `crates/plugins/location-puck/render-tests/manifest.json` with
//!   `tile_worker_codec = 0` and `tile_worker_codec = 2`.
//! - Runs rendered-feature query tests (filter, spatial `within`, layer order
//!   with tile features) driven 100% through `libmaplibre_native_c`'s C API.

mod common;

use std::path::Path;

use mln_location_puck::LocationPuckPlugin;
use mln_plugin_c::{Registry, RegistryBuilder};

fn build_puck_registry() -> Registry {
    let mut builder = RegistryBuilder::new().expect("registry builder");
    // Register style-spec built-ins without the bundled `org.maplibre.location-puck`
    // so this suite validates `LocationPuckPlugin` over the C Plugin ABI.
    maplibre_native_c::register_style_spec_builtins(builder.raw()).expect("register style-spec builtins");
    builder.register_layer(LocationPuckPlugin::new()).expect("register location-puck plugin");
    builder.build().expect("build registry")
}

fn run_puck_render_suite(tile_worker_codec: usize) {
    let registry = build_puck_registry();
    let extracted = maplibre_native_c::extract_registry(registry.raw()).expect("resolve registry handle");
    let engine_registry = extracted.registry();

    let package = std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo sets CARGO_MANIFEST_DIR");
    let manifest = Path::new(&package).join("../../crates/plugins/location-puck/render-tests/manifest.json");
    let output = tempfile::tempdir().expect("tempdir");
    let mut arguments = render_test::Arguments::new(manifest, output.path().to_path_buf());
    arguments.tile_worker_codec = tile_worker_codec;
    let summary =
        render_test::run(&arguments, Some(render_test::map::factory(engine_registry))).expect("render-test run");
    assert!(
        summary.passed(),
        "C-ABI location-puck render tests failed (tile_worker_codec={tile_worker_codec}): {:?}",
        summary.statistics
    );
    assert!(!summary.results.is_empty(), "expected location-puck render tests to run");
}

#[test]
#[cfg_attr(
    any(target_os = "android", target_env = "ohos"),
    ignore = "reads crates/plugins/location-puck's render tests, which a device's copy of this package lacks"
)]
fn location_puck_render_tests_via_c_plugin_abi() {
    for tile_worker_codec in [0, 2] {
        run_puck_render_suite(tile_worker_codec);
    }
}

const SIDE: u32 = 256;
const PUCK_LAYER: &str = r#"{"id": "puck", "type": "org.maplibre.location-puck", "paint": {"puck-position": [-1, 0]}}"#;
const CIRCLE_LAYER: &str = r#"{"id": "circle", "type": "circle", "source": "point", "paint": {"circle-radius": 20}}"#;

fn render_c_map(layers: &[&str]) -> (Registry, common::CMapHost) {
    let registry = build_puck_registry();
    let host = common::CMapHost::new(&registry, SIDE, SIDE);
    let style = format!(
        r#"{{"version": 8, "zoom": 3, "layers": [{}], "sources": {{
            "point": {{"type": "geojson", "data": {{"type": "Point", "coordinates": [-1, 0]}}}}
        }}}}"#,
        layers.join(", ")
    );
    host.set_style_json(&style);
    host.render_still();
    (registry, host)
}

fn query_layers_at_puck(host: &common::CMapHost, filter: &str) -> Vec<String> {
    let x = f64::from(SIDE) / 2.0 - 4096.0 / 360.0;
    let y = f64::from(SIDE) / 2.0;
    host.query_point(x, y, Some(filter)).into_iter().map(|f| f.layer_id).collect()
}

#[test]
fn location_puck_query_respects_filter_via_c_api() {
    let (_reg, host) = render_c_map(&[PUCK_LAYER]);
    assert_eq!(query_layers_at_puck(&host, "true"), ["puck"]);
    assert_eq!(query_layers_at_puck(&host, "false"), Vec::<String>::new());
}

#[test]
fn location_puck_query_respects_within_polygon_via_c_api() {
    let (_reg, host) = render_c_map(&[PUCK_LAYER]);
    let within = |west: f64, east: f64| {
        let ring = format!("[[{west},-1],[{east},-1],[{east},1],[{west},1],[{west},-1]]");
        format!(r#"["within", {{"type": "Polygon", "coordinates": [{ring}]}}]"#)
    };
    assert_eq!(query_layers_at_puck(&host, &within(-1.5, -0.5)), ["puck"]);
    assert_eq!(query_layers_at_puck(&host, &within(0.5, 1.5)), Vec::<String>::new());
}

#[test]
fn location_puck_query_orders_with_tile_features_via_c_api() {
    let (_reg, host) = render_c_map(&[CIRCLE_LAYER, PUCK_LAYER]);
    assert_eq!(query_layers_at_puck(&host, "true"), ["puck", "circle"]);
    let (_reg, host) = render_c_map(&[PUCK_LAYER, CIRCLE_LAYER]);
    assert_eq!(query_layers_at_puck(&host, "true"), ["circle", "puck"]);
}
