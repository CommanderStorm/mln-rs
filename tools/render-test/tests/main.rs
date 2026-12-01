// The integration tests, in one binary rather than one per file: each binary
// links the renderer and every backend, which makes many large ones.

mod suite;

// --jobs against a run in one process.
mod jobs;
// Every test style's layers cross to the worker codec as they went in.
mod layer_round_trip;
// Every render and query test of the suites.
mod render_tests;
// Every test of the suites with its expected image or result as its
// render (`--self-check`).
mod self_check;
