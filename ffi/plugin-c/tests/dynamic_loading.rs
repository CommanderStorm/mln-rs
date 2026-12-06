//! End-to-end validation of dynamic plugin loading via
//! `mln_registry_builder_load_plugin`:
//! - `MLN_PLUGIN_MODULE_KIND_LIBRARY_PATH`: loads the standalone
//!   `dynamic_test_plugin` `cdylib` (linked with zero `libmaplibre_native_c`
//!   symbols), exercises its layer, expressions, projection, and JSON `config`
//!   propagation, and checks missing-path / missing-symbol error statuses.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;

use approx::assert_relative_eq;
use common::{CMapHost, RegistryBuilder};
use mln_plugin::Status;
use mln_style::conversion::Convertible;
use mln_style::expression::{EvaluationContext, ParsingContext, Value};
use mln_style::geo::LatLng as StyleLatLng;

fn dynamic_lib_filename(name: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("lib{name}.dylib")
    } else if cfg!(target_os = "windows") {
        format!("{name}.dll")
    } else {
        format!("lib{name}.so")
    }
}

fn locate_or_build_dynamic_test_plugin() -> PathBuf {
    let filename = dynamic_lib_filename("dynamic_test_plugin");
    let exe = std::env::current_exe().expect("current_exe");
    let deps_dir = exe.parent().expect("test binary parent dir");
    let profile_dir = deps_dir.parent().expect("profile dir");

    let candidate = profile_dir.join("examples").join(&filename);
    if candidate.is_file() {
        return candidate;
    }

    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut cmd = Command::new(cargo);
    cmd.args(["build", "--package", "mln-rs-plugin-c", "--example", "dynamic_test_plugin"]);
    if !cfg!(debug_assertions) {
        cmd.arg("--release");
    }
    if let Some(target_dir) = profile_dir.parent() {
        // Only pass --target-dir if we're in a standard `<target>/<profile>/deps` layout;
        // if a target triple directory is present (`<target>/<triple>/<profile>/deps`),
        // `CARGO_TARGET_DIR` (if set) already routes the build properly.
        if let Some(name) = target_dir.file_name()
            && name == "target"
        {
            cmd.env("CARGO_TARGET_DIR", target_dir);
        }
    }
    let status = cmd.status().expect("spawn cargo build for dynamic_test_plugin");
    assert!(status.success(), "cargo build --example dynamic_test_plugin failed: {status}");
    assert!(candidate.is_file(), "expected compiled plugin at {}", candidate.display());
    candidate
}

fn dynamic_layer_style() -> &'static str {
    r##"{
        "version": 8,
        "center": [0, 0],
        "zoom": 0,
        "sources": {
            "pts": {
                "type": "geojson",
                "data": {
                    "type": "FeatureCollection",
                    "features": [{
                        "type": "Feature",
                        "properties": {},
                        "geometry": { "type": "Point", "coordinates": [0, 0] }
                    }]
                }
            }
        },
        "layers": [
            { "id": "bg", "type": "background", "paint": { "background-color": "#ff0000" } },
            { "id": "dyn", "type": "test.dynamic-layer", "source": "pts" }
        ]
    }"##
}

#[test]
#[cfg_attr(
    any(target_os = "android", target_os = "ios", target_env = "ohos"),
    ignore = "dynamic shared-library example is not bundled onto mobile test devices"
)]
fn library_path_loads_dynamic_test_plugin_with_config_and_default() {
    let lib_path = locate_or_build_dynamic_test_plugin();
    let lib_path_str = lib_path.to_str().expect("UTF-8 library path");

    // 1. Load with custom JSON config (blue layer + custom tag).
    let mut builder = RegistryBuilder::new().expect("builder");
    builder.register_builtins().expect("builtins");
    builder
        .load_library_path(lib_path_str, None, br#"{"color":[0.0,0.0,1.0,1.0],"tag":"dyn-ok"}"#)
        .expect("load dynamic_test_plugin with custom config");
    let registry = builder.build().expect("build");

    // Verify rendered layer uses configured blue color over red background.
    let host = CMapHost::new(&registry, 64, 64);
    host.set_style_json(dynamic_layer_style());
    host.render_still();
    let [r, g, b, a] = host.read_image().pixel(32, 32);
    assert!(b > 200 && r < 40 && g < 40 && a > 200, "expected blue center pixel, got [{r}, {g}, {b}, {a}]");

    // Verify expressions and projection through the extracted engine registry.
    let extracted = maplibre_native_c::extract_registry(registry.raw()).expect("extract");
    {
        let engine_reg = extracted.registry();
        let functions = engine_reg.functions();

        let double_json = serde_json::json!(["test.double", 21]);
        let mut ctx = ParsingContext::new(functions);
        let expr = ctx.parse_expression(&Convertible::from(&double_json), None).expect("parse test.double");
        assert_eq!(expr.evaluate(&EvaluationContext::default()).expect("eval test.double"), Value::Number(42.0));

        let tag_json = serde_json::json!(["test.config-tag"]);
        let mut ctx = ParsingContext::new(functions);
        let expr = ctx.parse_expression(&Convertible::from(&tag_json), None).expect("parse test.config-tag");
        assert_eq!(
            expr.evaluate(&EvaluationContext::default()).expect("eval test.config-tag"),
            Value::String("dyn-ok".into())
        );

        let proj = engine_reg.style().projection("test:dynamic-planar").expect("test:dynamic-planar");
        let world = proj.world_from_lat_lng(&StyleLatLng::new(45.0, 45.0).expect("latlng"));
        assert_relative_eq!(world.x, 0.75, epsilon = 1e-12);
        assert_relative_eq!(world.y, 0.25, epsilon = 1e-12);
        let back = proj.lat_lng_from_world(&world).expect("inverse");
        assert_relative_eq!(back.latitude(), 45.0, epsilon = 1e-12);
        assert_relative_eq!(back.longitude(), 45.0, epsilon = 1e-12);
    }

    drop(host);
    drop(extracted);
    drop(registry);

    // 2. Load with empty config: defaults to green layer and "default" tag.
    let mut builder = RegistryBuilder::new().expect("builder");
    builder.register_builtins().expect("builtins");
    builder
        .load_library_path(lib_path_str, Some("mln_plugin_entry"), &[])
        .expect("load dynamic_test_plugin with default config");
    let registry = builder.build().expect("build");

    let host = CMapHost::new(&registry, 64, 64);
    host.set_style_json(dynamic_layer_style());
    host.render_still();
    let [r, g, b, a] = host.read_image().pixel(32, 32);
    assert!(g > 200 && r < 40 && b < 40 && a > 200, "expected green center pixel, got [{r}, {g}, {b}, {a}]");

    let extracted = maplibre_native_c::extract_registry(registry.raw()).expect("extract");
    let tag_json = serde_json::json!(["test.config-tag"]);
    let mut ctx = ParsingContext::new(extracted.registry().functions());
    let expr = ctx.parse_expression(&Convertible::from(&tag_json), None).expect("parse default tag");
    assert_eq!(
        expr.evaluate(&EvaluationContext::default()).expect("eval default tag"),
        Value::String("default".into())
    );
}

#[test]
#[cfg_attr(
    any(target_os = "android", target_os = "ios", target_env = "ohos"),
    ignore = "dynamic shared-library example is not bundled onto mobile test devices"
)]
fn library_path_reports_not_found_for_missing_file_or_symbol() {
    let mut builder = RegistryBuilder::new().expect("builder");
    let missing_path = Path::new("/nonexistent/path/to/libmissing_plugin_xyz.so");
    let err = builder
        .load_library_path(missing_path.to_str().expect("path"), None, &[])
        .expect_err("missing library path must fail");
    assert_eq!(err.status, Status::NotFound);

    let lib_path = locate_or_build_dynamic_test_plugin();
    let err = builder
        .load_library_path(lib_path.to_str().expect("path"), Some("mln_nonexistent_symbol_xyz"), &[])
        .expect_err("missing symbol must fail");
    assert_eq!(err.status, Status::NotFound);
}
