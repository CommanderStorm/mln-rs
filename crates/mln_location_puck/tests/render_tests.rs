//! The layer type's render and query tests (render-tests/), which expect the same images
//! on every backend, through tools/render-test's runner with the built-in
//! types and this crate's. The tests run in this process, with the report
//! and each test's images in `location_puck_<test>` in the test output
//! directory (`render_test::test_output_dir`).

use mln_engine::RegistryBuilder;

/// Whether the tests pass with the tile workers in `tile_worker_codec`
/// workers behind the worker codec (0: on the map's thread pool).
fn run(name: &str, tile_worker_codec: usize) -> bool {
    let package = render_test::package_dir(env!("CARGO_MANIFEST_DIR"));
    let output = render_test::test_output_dir(env!("CARGO_TARGET_TMPDIR")).join(name);
    let mut arguments = render_test::Arguments::new(package.join("render-tests/manifest.json"), output);
    arguments.tile_worker_codec = tile_worker_codec;
    let mut builder = RegistryBuilder::new();
    mln_builtins::register_builtins(&mut builder).unwrap();
    mln_location_puck::register(&mut builder).unwrap();
    render_test::run(&arguments, Some(render_test::map::factory(builder.build()))).unwrap().passed()
}

#[test]
fn render_tests() {
    assert!(run("location_puck_render_tests", 0));
}

/// The same tests with the tile workers in two worker instances that the
/// map reaches only through the worker codec: every bucket crosses as bytes.
#[test]
fn render_tests_through_the_codec() {
    assert!(run("location_puck_render_tests_through_the_codec", 2));
}
