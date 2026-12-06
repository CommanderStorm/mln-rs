# mln-rs-render-test

Runs render and query tests: each a style whose rendered image, or the features
that a query of it finds, is compared with the test's expected image or
features.

The tests are in the format of the MapLibre Style Spec's shared render tests,
which its README describes (`testdata/style-spec/README.md`). They come in
suites, each a directory of tests in `tests/` and the files they load in
`assets/`:

- `testdata/style-spec`: the style spec's suite, which GL JS and MapLibre Native
  share. It isn't checked in: `mise run` and `mise exec` download it at the
  commit that `.config/mise/tasks/deps/style-spec` pins, and again when the pin
  changes, as `mise deps install` does. The pin also sets the spec that
  style-codegen generates from: bump it to move to another commit, then run
  `mise run generate:style`; don't edit the copy.
- `testdata/mln-rs`: mln-rs's own tests, and the files only they load. A test
  moves there once the style spec's suite has it.

A test loads the files of its suite's assets, then those of `testdata/assets`:
the files that GL JS's test servers serve beyond the style spec's assets, and
copies of the remote resources the tests load, at `<host>/<path>`.

A manifest in `manifests/` names the suites and what a backend expects of them
(src/manifest.rs): `ignores/` lists the tests expected to fail on it and why,
`allowed*.json` the tests whose pixels may differ more than they say, and
`expectations/` more images that a test may match, by test id: what mln-rs means
to draw where a test expects something else, with why in
`expectations/reasons.json`. A run reports the tests that pass on their own
images alone, whose extra images can go, and a pull request's CI summary shows
the ignores, allowances and extra images it adds, changes or removes beside the
test's own images.

Each kind of exemption says something different, and its reason says what in
mln-rs's terms:

- An ignore is a test mln-rs doesn't pass yet. Its reason says what mln-rs draws
  wrong, and links the issue that tracks it.
- A skip, an ignore whose reason starts with "skip", is a test that can't run in
  mln-rs, such as one that loads a GL JS HTML canvas.
- An extra expected image is what mln-rs means to draw where the test's own
  images are wrong or mln-rs deviates from them on purpose. Its reason says
  which.
- An allowance covers what no one gets wrong: rasterization rules, sampling
  levels of detail and float precision, sized a little past the backend that
  differs most.

A test renders a still image, which shows every transition and fade as ended,
unless it times its waits or sets a `fadeDuration`. Then it draws frames of a
continuous map on a clock that only its timed waits move, and runs the map's
background work between frames, so that each frame shows the same on every run.

`cargo test -p mln-rs-render-test --test integration render_tests::` runs the
suites twice, in one worker process per CPU (`MLN_RENDER_TEST_JOBS=<n>` sets the
number; 1 runs them in the test's own process): as they are, and with the tile
workers behind the worker codec of the browser build (`--tile-worker-codec 2`).
It writes each non-passing test's actual, expected and diff images, an HTML
report of the tests that failed, and every result as JSON, to `render_tests/`
and `render_tests_through_the_codec/` in `target/tmp/`, or in the directory that
`MLN_TEST_OUTPUT` names. `cargo run -p mln-rs-render-test -- --help` lists the
runner's options, such as `--filter` and `--jobs`.

The tests render on WebGPU, or on the backend that `MLN_RENDER_BACKEND` names:
`vulkan`, `d3d12` (Windows; DXC's `dxcompiler.dll` on the DLL search path),
`gl`, `gl-desktop`, or `metal` (macOS).

Part of [mln-rs](https://github.com/maplibre/mln-rs), a MapLibre map renderer
written in Rust.
