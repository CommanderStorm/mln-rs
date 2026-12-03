//! The layer plugin's render and query tests (render-tests/), which expect the
//! same images on every backend, through tools/render-test's runner with the
//! built-in types and `LocationPuckPlugin`.

#[test]
fn render_tests() {
    let (built, tmp) = (env!("CARGO_MANIFEST_DIR"), env!("CARGO_TARGET_TMPDIR"));
    for (name, tile_worker_codec) in
        [("location_puck_render_tests", 0), ("location_puck_render_tests_through_the_codec", 2)]
    {
        assert!(
            render_test::crate_tests_pass(built, tmp, name, tile_worker_codec, |builder| {
                builder.add_layer_plugin(mln_location_puck::LocationPuckPlugin::new())
            }),
            "location-puck render tests failed (tile_worker_codec={tile_worker_codec})"
        );
    }
}
