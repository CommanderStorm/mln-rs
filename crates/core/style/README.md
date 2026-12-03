# mln-rs-style

> **Warning: this is an internal crate of
> [mln-rs](https://crates.io/crates/mln-rs).** It is published only because
> mln-rs depends on it, and its API can change in any release without notice.
> Depend on [`mln-rs`](https://crates.io/crates/mln-rs) instead: it re-exports
> this crate as `mln_rs::mln_style`.

The style: `Style`, the style parser, layers, sources, the property system, the
expression language, features and the interface that expressions read of them,
the spec's value types and their conversions from JSON, and the utilities that
the style shares with the engine: errors, colors, padding, sizes, coordinates,
tilesets, image buffers, the spec's constants, small sorted maps and sets
(`collections`) and more. It doesn't need the renderer, the text engine or the
tile decoders.

Licensed under the BSD 2-Clause License, as the rest of mln-rs is
([LICENSE.md](../../../LICENSE.md)), except `unitbezier.rs`, from WebKit, which
keeps its own BSD 2-Clause License (Apple) in its header, and `geometry::Point`
and the feature values, identifiers and features of `feature`, from Mapbox's
geometry.hpp and feature.hpp, under the ISC License
([LICENSE-ISC](LICENSE-ISC)).

Part of [mln-rs](https://github.com/maplibre/mln-rs), a MapLibre map renderer
written in Rust. All its crates are released together, at the same version.
