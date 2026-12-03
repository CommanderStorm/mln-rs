//! End-to-end validation of `mln_debug_overlays`' layer plugins over the C
//! Plugin ABI (`mln_plugin_c`): runs
//! `crates/plugins/debug-overlays/render-tests/manifest.json` with
//! `tile_worker_codec = 0` and `tile_worker_codec = 2`, through the frame's
//! collision shapes and a source's tiles as `libmaplibre_native_c` lends
//! them.

use std::path::Path;

use mln_debug_overlays::{CollisionBoxesPlugin, TileBoundariesPlugin};
use mln_plugin_c::RegistryBuilder;

fn run_render_suite(tile_worker_codec: usize) {
    let mut builder = RegistryBuilder::new().expect("registry builder");
    maplibre_native_c::register_style_spec_builtins(builder.raw()).expect("register style-spec builtins");
    builder.register_layer(CollisionBoxesPlugin::new()).expect("register collision boxes plugin");
    builder.register_layer(TileBoundariesPlugin::new()).expect("register tile boundaries plugin");
    let registry = builder.build().expect("build registry");
    let extracted = maplibre_native_c::extract_registry(registry.raw()).expect("resolve registry handle");

    let package = std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo sets CARGO_MANIFEST_DIR");
    let manifest = Path::new(&package).join("../../crates/plugins/debug-overlays/render-tests/manifest.json");
    let output = tempfile::tempdir().expect("tempdir");
    let mut arguments = render_test::Arguments::new(manifest, output.path().to_path_buf());
    arguments.tile_worker_codec = tile_worker_codec;
    let summary =
        render_test::run(&arguments, Some(render_test::map::factory(extracted.registry()))).expect("render-test run");
    assert!(
        summary.passed(),
        "C-ABI debug-overlays render tests failed (tile_worker_codec={tile_worker_codec}): {:?}",
        summary.statistics
    );
    assert!(!summary.results.is_empty(), "expected debug-overlays render tests to run");
}

#[test]
#[cfg_attr(
    any(target_os = "android", target_env = "ohos"),
    ignore = "reads crates/plugins/debug-overlays' render tests, which a device's copy of this package lacks"
)]
fn debug_overlays_render_tests_via_c_plugin_abi() {
    for tile_worker_codec in [0, 2] {
        run_render_suite(tile_worker_codec);
    }
}
