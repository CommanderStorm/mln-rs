//! Fails when the checked-in generated style code (`crates/core/style/src`)
//! differs from what the generator writes for the style spec in v8.json.

use std::path::{Path, PathBuf};

fn spec_path() -> PathBuf {
    Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("v8.json")
}

#[test]
#[cfg_attr(
    any(target_os = "android", target_env = "ohos"),
    ignore = "reads crates/core/style, which the device's copy of this package lacks"
)]
fn generated_code_is_up_to_date() {
    let spec_path = spec_path();
    let spec = std::fs::read_to_string(&spec_path).unwrap_or_else(|e| panic!("{}: {e}", spec_path.display()));
    let root = Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../../crates/core/style/src");
    let stale = style_codegen::check(&spec, &root).expect("generator");
    assert!(
        stale.is_empty(),
        "generated style code is out of date: {stale:?}\nRegenerate it with `mise run generate:style`."
    );
}

#[test]
fn the_generator_writes_each_layer_type_s_sets_the_light_s_the_sky_s_and_the_table_test() {
    let spec = std::fs::read_to_string(spec_path()).unwrap();

    let files = style_codegen::generate(&spec).unwrap();

    let mut paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
    paths.sort_unstable();
    assert_eq!(
        paths,
        [
            "layers/background_layer_properties.rs",
            "layers/circle_layer_properties.rs",
            "layers/color_relief_layer_properties.rs",
            "layers/fill_extrusion_layer_properties.rs",
            "layers/fill_layer_properties.rs",
            "layers/heatmap_layer_properties.rs",
            "layers/hillshade_layer_properties.rs",
            "layers/line_layer_properties.rs",
            "layers/raster_layer_properties.rs",
            "layers/spec_table_test.rs",
            "layers/symbol_layer_properties.rs",
            "light_properties.rs",
            "sky_properties.rs",
        ]
    );
}
