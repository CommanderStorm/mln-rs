# mln-rs-camera-scale

A camera-dependent style expression plugin for
[mln-rs](https://crates.io/crates/mln-rs), written solely against `mln_plugin`:

- `org.maplibre.camera-scale`: `["org.maplibre.camera-scale"] -> number`
  (`CAMERA` capability) returns the ground resolution at the camera center in
  meters per logical pixel, enabling real-world-meter sizing such as
  `["/", 50, ["org.maplibre.camera-scale"]]`.

Register it on an in-process `RegistryBuilder` (native or Wasm) or over the C
Plugin ABI (`mln_plugin_c::RegistryBuilder`):

```rust,ignore
builder.add_expression_plugin(mln_camera_scale::CameraScalePlugin::new())?;
```

Part of [mln-rs](https://github.com/maplibre/mln-rs), a MapLibre map renderer
written in Rust.
