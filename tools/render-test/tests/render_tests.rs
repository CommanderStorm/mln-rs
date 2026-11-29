// Every render and query test of the shared suite on mln-rs. The manifests'
// ignore files list what is expected to fail: ignores/all-backends.json on
// every backend, and the others on the backends whose manifests name them.

use crate::suite;

#[test]
fn render_tests() {
    assert_eq!(suite::run("render_tests", &[], Some(render_test::map::factory(mln_builtins::registry()))), 0);
}

/// The same tests with the tile workers in two worker instances that the map
/// reaches only through the worker codec, as in the browser build: every
/// message, bucket and tile crosses as bytes.
#[test]
fn render_tests_through_the_codec() {
    let factory = Some(render_test::map::factory(mln_builtins::registry()));
    assert_eq!(suite::run("render_tests_through_the_codec", &["--tileWorkerCodec", "2"], factory), 0);
}
