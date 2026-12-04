# mln-rs-color-expressions

Pure color style expression plugins for
[mln-rs](https://crates.io/crates/mln-rs), written solely against `mln_plugin`
with no extra runtime dependencies:

- `org.maplibre.mix-color`:
  `["org.maplibre.mix-color", colorA, colorB, t] -> color` blends two
  straight-RGBA colors with `t` clamped to `[0, 1]`.
- `org.maplibre.contrast-color`: `["org.maplibre.contrast-color", bg] -> color`
  or `["org.maplibre.contrast-color", bg, a, b] -> color` picks black/white (or
  the better of two candidates) for an opaque background by WCAG 2.1 contrast
  ratio, alpha-compositing translucent candidates over `bg`.

Register them on an in-process `RegistryBuilder` (native or Wasm) or over the C
Plugin ABI (`mln_plugin_c::RegistryBuilder`):

```rust,ignore
builder.add_expression_plugin(mln_color_expressions::MixColorPlugin::new())?;
builder.add_expression_plugin(mln_color_expressions::ContrastColorPlugin::new())?;
```

Part of [mln-rs](https://github.com/maplibre/mln-rs), a MapLibre map renderer
written in Rust.
