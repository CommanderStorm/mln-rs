//! Multi-backend render tests for `org.maplibre.gltf` (`render-tests/`),
//! exercised both on the map's thread pool (`tile_worker_codec = 0`) and
//! through the worker codec (`tile_worker_codec = 2`).

#[test]
fn render_tests() {
    let (built, tmp) = (env!("CARGO_MANIFEST_DIR"), env!("CARGO_TARGET_TMPDIR"));
    for (name, tile_worker_codec) in [("gltf_render_tests", 0), ("gltf_render_tests_through_the_codec", 2)] {
        assert!(
            render_test::crate_tests_pass(built, tmp, name, tile_worker_codec, |builder| {
                builder.add_layer_plugin(mln_gltf::GltfPlugin::new())
            }),
            "gltf render tests failed (tile_worker_codec={tile_worker_codec})"
        );
    }
}
