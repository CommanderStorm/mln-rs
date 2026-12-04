# mln-rs-debug-overlays

Layer plugins for [mln-rs](https://crates.io/crates/mln-rs) that draw debug
overlays over a map:

- `org.maplibre.collision-boxes`, a layer without a source, draws the boxes and
  circles that symbol placement tested for the map's labels and icons: blue
  where they placed and red where they didn't.
- `org.maplibre.tile-boundaries`, a layer of a source of any type, draws the
  edges of the tiles the source renders, and each tile's `z/x/y` at its top-left
  corner.
- `org.maplibre.tile-debug-color`, a `TILE`-dependent expression function
  (`["org.maplibre.tile-debug-color"]` or
  `["org.maplibre.tile-debug-color", alpha]`), hashes each tile's canonical
  `(z, x, y)` into a deterministic color.

An app adds them to the registry it starts its runtime with
(`mln_rs::Runtime::with_registry`):

```rust,ignore
let mut builder = mln_rs::mln_engine::RegistryBuilder::new();
mln_rs::mln_builtins::register_builtins(&mut builder)?;
builder.add_layer_plugin(mln_debug_overlays::CollisionBoxesPlugin::new())?;
builder.add_layer_plugin(mln_debug_overlays::TileBoundariesPlugin::new())?;
builder.add_expression_plugin(mln_debug_overlays::TileDebugColorPlugin::new())?;
let registry = builder.build();
```

then adds their layers on top of its style:

```json
[
  { "id": "collision-boxes", "type": "org.maplibre.collision-boxes" },
  {
    "id": "tile-boundaries",
    "type": "org.maplibre.tile-boundaries",
    "source": "openmaptiles"
  }
]
```

Placement records the shapes it tests only while a map draws a collision boxes
layer.

| Property                                 | Default                     |
| ---------------------------------------- | --------------------------- |
| `collision-boxes-placed-color`           | `rgba(0, 0, 255, 0.5)`      |
| `collision-boxes-collided-color`         | `rgba(255, 0, 0, 0.5)`      |
| `collision-boxes-width`                  | `1`                         |
| `tile-boundaries-color`                  | `red`                       |
| `tile-boundaries-width`                  | `1`                         |
| `tile-boundaries-label-color`            | `black`                     |
| `tile-boundaries-label-background-color` | `rgba(255, 255, 255, 0.75)` |

Part of [mln-rs](https://github.com/maplibre/mln-rs), a MapLibre map renderer
written in Rust.
