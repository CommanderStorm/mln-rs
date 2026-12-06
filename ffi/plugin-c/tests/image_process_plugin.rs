//! End-to-end validation of `mln_image_process` over the C Plugin ABI
//! (`mln_plugin_c`), running `crates/plugins/image-process/render-tests/manifest.json`
//! through `mln_image_process::register`.

mod common;

use std::path::Path;

use common::RegistryBuilder;

#[test]
#[cfg_attr(
    any(target_os = "android", target_env = "ohos"),
    ignore = "reads crates/plugins/image-process's render tests, which a device's copy of this package lacks"
)]
fn image_process_render_tests_via_c_plugin_abi() {
    let mut builder = RegistryBuilder::new().expect("registry builder");
    builder.register_builtins().expect("register builtins");
    builder.load_plugin(|reg| mln_image_process::register(reg)).expect("register image-process plugin");
    let registry = builder.build().expect("build registry");
    let extracted = maplibre_native_c::extract_registry(registry.raw()).expect("resolve registry handle");
    let engine_registry = extracted.registry();

    let package = std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo sets CARGO_MANIFEST_DIR");
    let manifest = Path::new(&package).join("../../crates/plugins/image-process/render-tests/manifest.json");
    let output = tempfile::tempdir().expect("tempdir");
    let arguments = render_test::Arguments::new(manifest, output.path().to_path_buf());
    let summary =
        render_test::run(&arguments, Some(render_test::map::factory(engine_registry))).expect("render-test run");
    assert!(summary.passed(), "C-ABI image-process render tests failed: {:?}", summary.statistics);
    assert!(!summary.results.is_empty(), "expected image-process render tests to run");
}
