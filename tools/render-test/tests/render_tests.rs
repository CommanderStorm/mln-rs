// Every render and query test of the suites. The manifest's ignores list
// what is expected to fail.

use crate::suite;

#[test]
fn render_tests() {
    let factory = render_test::map::factory(render_test::registry());
    assert!(suite::run(&suite::arguments("render_tests"), Some(factory)).passed());
}

/// The same tests with the tile workers in two worker instances that the map
/// reaches only through the worker codec, as in the browser build: every
/// message, bucket and tile crosses as bytes.
#[test]
fn render_tests_through_the_codec() {
    let mut arguments = suite::arguments("render_tests_through_the_codec");
    arguments.tile_worker_codec = 2;
    let factory = render_test::map::factory(render_test::registry());
    assert!(suite::run(&arguments, Some(factory)).passed());
}
