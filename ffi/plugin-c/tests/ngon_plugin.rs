//! End-to-end validation of `mln_ngon::NgonPlugin` over the C Plugin ABI
//! (`mln_plugin_c`), running `crates/plugins/ngon/render-tests/manifest.json` both
//! directly (`tile_worker_codec = 0`) and across the tile-worker wire codec
//! (`tile_worker_codec = 2`).

mod common;

use std::path::Path;

use mln_ngon::NgonPlugin;
use mln_plugin_c::RegistryBuilder;

fn run_ngon_render_suite(tile_worker_codec: usize) {
    let mut builder = RegistryBuilder::new().expect("registry builder");
    builder.register_builtins().expect("register builtins");
    builder.register_layer(NgonPlugin::new()).expect("register ngon plugin");
    let registry = builder.build().expect("build registry");
    let extracted = maplibre_native_c::extract_registry(registry.raw()).expect("resolve registry handle");
    let engine_registry = extracted.registry();

    let package = std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo sets CARGO_MANIFEST_DIR");
    let manifest = Path::new(&package).join("../../crates/plugins/ngon/render-tests/manifest.json");
    let output = tempfile::tempdir().expect("tempdir");
    let mut arguments = render_test::Arguments::new(manifest, output.path().to_path_buf());
    arguments.tile_worker_codec = tile_worker_codec;
    let summary =
        render_test::run(&arguments, Some(render_test::map::factory(engine_registry))).expect("render-test run");
    assert!(
        summary.passed(),
        "C-ABI ngon render tests failed (tile_worker_codec={tile_worker_codec}): {:?}",
        summary.statistics
    );
    assert!(!summary.results.is_empty(), "expected ngon render tests to run");
}

#[test]
#[cfg_attr(
    any(target_os = "android", target_env = "ohos"),
    ignore = "reads crates/plugins/ngon's render tests, which a device's copy of this package lacks"
)]
fn ngon_render_tests_via_c_plugin_abi() {
    for tile_worker_codec in [0, 2] {
        run_ngon_render_suite(tile_worker_codec);
    }
}
