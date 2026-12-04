# mln-rs-projections

Custom planar coordinate reference system (`ProjectionPlugin`) implementations
for [mln-rs](https://crates.io/crates/mln-rs), written solely against
`mln_plugin` with no extra runtime dependencies:

- `EPSG:3413` (`Epsg3413Plugin`): NSIDC Sea Ice Polar Stereographic North on the
  WGS 84 ellipsoid with NASA GIBS's `8,388,608 m` zoom-0 tile grid.
- `EPSG:4326` (`Epsg4326Plugin`): equirectangular (Plate Carrée) world
  projection on a `360° × 360°` zoom-0 grid with `valid_bounds` covering
  `[-180°, -90°]..[180°, 90°]` and horizontal wrapping enabled.
- `org.maplibre.planar` (`PlanarPlugin`): flat Cartesian coordinate plane for
  indoor floor plans, CAD drawings, and non-Earth maps using
  `DistanceMetric::Planar` and configurable `meters_per_unit`.

Register them on an in-process `RegistryBuilder` (native or Wasm) or over the C
Plugin ABI (`mln_plugin_c::RegistryBuilder`):

```rust,ignore
builder.add_projection_plugin(mln_projections::Epsg3413Plugin::new())?;
builder.add_projection_plugin(mln_projections::Epsg4326Plugin::new())?;
builder.add_projection_plugin(mln_projections::PlanarPlugin::new(200.0, 100.0))?;
```

Part of [mln-rs](https://github.com/maplibre/mln-rs), a MapLibre map renderer
written in Rust.
