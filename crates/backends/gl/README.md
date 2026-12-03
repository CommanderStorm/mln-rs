# mln-rs-gl

> **Warning: this is an internal crate of
> [mln-rs](https://crates.io/crates/mln-rs).** It is published only because
> mln-rs depends on it, and its API can change in any release without notice.
> Depend on [`mln-rs`](https://crates.io/crates/mln-rs) instead: with its `gl`
> feature it re-exports this crate as `mln_rs::mln_gl`.

The OpenGL backend, its shaders and its headless backend, on OpenGL ES 3.0 and
desktop OpenGL 3.3 through `glow`: natively in an EGL context or, on Windows, a
WGL one, and in a browser as WebGL2 on a canvas.

Part of [mln-rs](https://github.com/maplibre/mln-rs), a MapLibre map renderer
written in Rust. All its crates are released together, at the same version.
