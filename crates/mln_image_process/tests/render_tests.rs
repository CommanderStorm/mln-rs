//! The layer type's render tests (render-tests/), which expect the same
//! images on every backend, through tools/render-test's runner with the
//! built-in types and this crate's. The report and each test's images go in
//! `image_process_render_tests` in the test output directory
//! (`render_test::test_output_dir`).

#[test]
fn render_tests() {
    let (built, tmp) = (env!("CARGO_MANIFEST_DIR"), env!("CARGO_TARGET_TMPDIR"));
    assert!(render_test::crate_tests_pass(built, tmp, "image_process_render_tests", 0, mln_image_process::register));
}
