# mln-rs-gltf

The `org.maplibre.gltf` layer plugin for
[mln-rs](https://crates.io/crates/mln-rs): a 3D volume layer for geometry
sources that renders binary glTF 2.0 (`.glb`) models at each point feature.

Models load asynchronously as draw resources (`ResourceUse::DRAW`) so slow
downloads do not block tile layout of other layers. Embedded PNG, JPEG, and WebP
base-color textures are decoded on workers (`createImageBitmap` in the browser),
uploaded GPU buffers and textures are shared per loaded model and evicted when
no tile references them, and repeated features sharing a model render with GPU
instancing across every backend.

An app registers the plugin on the registry it starts its runtime with
(`mln_rs::Runtime::with_registry`):

```rust,ignore
let mut builder = mln_rs::mln_engine::RegistryBuilder::new();
mln_rs::mln_builtins::register_builtins(&mut builder)?;
builder.add_layer_plugin(mln_gltf::GltfPlugin::new())?;
let registry = builder.build();
```

and a style draws models on a point source:

```json
{
  "id": "landmarks",
  "type": "org.maplibre.gltf",
  "source": "landmarks",
  "layout": {
    "model-url": ["get", "model_url"]
  },
  "paint": {
    "model-heading": ["get", "heading"],
    "model-scale": 1,
    "model-scale-mode": "meters",
    "model-occlusion": true
  }
}
```

For a constant screen-size marker (such as a vehicle puck), set
`"model-scale-mode": "viewport"` and specify `"model-scale"` in logical pixels
per glTF mesh unit.

## Properties

| property           | scope  | data-driven | default    |                                                                       |
| ------------------ | ------ | ----------- | ---------- | --------------------------------------------------------------------- |
| `model-url`        | layout | yes         | `""`       | `.glb` resource URL; empty or failed URLs draw nothing                |
| `model-heading`    | paint  | yes         | `0`        | degrees clockwise from north (at `0`, glTF `+Z` faces north)          |
| `model-pitch`      | paint  | yes         | `0`        | degrees nose-up around the model's local right axis                   |
| `model-roll`       | paint  | yes         | `0`        | degrees clockwise around the model's local forward axis               |
| `model-scale`      | paint  | yes         | `1`        | meters (`"meters"`) or logical pixels (`"viewport"`) per mesh unit    |
| `model-scale-mode` | paint  | no          | `"meters"` | `"meters"` or `"viewport"`                                            |
| `model-altitude`   | paint  | yes         | `0`        | meters above sea level (or above terrain ground height)               |
| `model-color`      | paint  | yes         | white      | multiplicative sRGB tint over the material base color                 |
| `model-opacity`    | paint  | no          | `1`        | layer opacity in `[0, 1]`                                             |
| `model-occlusion`  | paint  | no          | `true`     | depth-test against 3D map geometry (`true`) or draw over it (`false`) |

## Supported glTF subset

- Binary glTF 2.0 (`.glb`) with embedded BIN chunk
- Default scene node hierarchy with matrix or TRS transforms and
  negative-determinant winding correction
- Indexed and non-indexed `TRIANGLES`, `TRIANGLE_STRIP`, and `TRIANGLE_FAN`
  primitives (with automatic `u16` index-buffer splitting for large meshes)
- `POSITION`, `NORMAL` (computed flat when omitted), `TEXCOORD_0`, and `COLOR_0`
  attributes, including `KHR_mesh_quantization` and sparse accessors
- `pbrMetallicRoughness` (`baseColorFactor`, embedded `baseColorTexture`
  PNG/JPEG/WebP, sampler filter and wrap modes), `emissiveFactor`, `alphaMode`
  (`OPAQUE`, `MASK`, `BLEND`), `doubleSided`, and `KHR_materials_unlit`
- Style directional lighting (`Frame::light()`), linear-space shading with sRGB
  conversion, 3D depth compositing with depth pre-pass fallback, terrain
  standing (`TerrainMode::Stands`), and globe projection

Unsupported required extensions (such as Draco or Meshopt compression) and
malformed or cyclic `.glb` files are rejected cleanly without panicking.

Its code is under the root license ([LICENSE.md](LICENSE.md)).

Part of [mln-rs](https://github.com/maplibre/mln-rs), a MapLibre map renderer
written in Rust. All its crates are released together, at the same version.
