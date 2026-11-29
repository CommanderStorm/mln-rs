//! The layer type's render tests (render-tests/), which expect the same images
//! on every backend, through tools/render-test's runner with the built-in
//! types and this crate's. The tests run in this process, with the report
//! and each test's images in `image_process_<test>` in the test output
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
    mln_image_process::register(&mut builder).unwrap();
    render_test::run(&arguments, Some(render_test::map::factory(builder.build()))).unwrap().passed()
}

#[test]
fn render_tests() {
    assert!(run("image_process_render_tests", 0));
}
