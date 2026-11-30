//! The layer type's render and query tests (render-tests/), which expect the
//! same images on every backend, through tools/render-test's runner with the
//! built-in types and this crate's. The report and each test's images go in
//! `location_puck_<test>` in the test output directory
//! (`render_test::test_output_dir`).

fn pass(name: &str, tile_worker_codec: usize) -> bool {
    let (built, tmp) = (env!("CARGO_MANIFEST_DIR"), env!("CARGO_TARGET_TMPDIR"));
    render_test::crate_tests_pass(built, tmp, name, tile_worker_codec, mln_location_puck::register)
}

#[test]
fn render_tests() {
    assert!(pass("location_puck_render_tests", 0));
}

/// The same tests with the tile workers in two worker instances that the
/// map reaches only through the worker codec: every bucket crosses as bytes.
#[test]
fn render_tests_through_the_codec() {
    assert!(pass("location_puck_render_tests_through_the_codec", 2));
}
