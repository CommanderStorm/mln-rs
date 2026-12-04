# mln-rs-opening-hours

An OpenStreetMap `opening_hours` style expression plugin for
[mln-rs](https://crates.io/crates/mln-rs), written solely against `mln_plugin`:

- `org.maplibre.is-open-now`:
  `["org.maplibre.is-open-now", ["get", "opening_hours"]] -> boolean` (`HOST`
  capability) evaluates an OpenStreetMap `opening_hours` tag against a
  host-controlled [`OpeningHoursClock`].

Register it on an in-process `RegistryBuilder` (native or Wasm) or over the C
Plugin ABI (`mln_plugin_c::RegistryBuilder`):

```rust,ignore
let clock = mln_opening_hours::OpeningHoursClock::new(local_unix_seconds);
builder.add_expression_plugin(mln_opening_hours::IsOpenNowPlugin::new(clock.clone()))?;

// On a 1-minute timer (or time scrubber change):
clock.set_unix_seconds(new_local_unix_seconds);
map.invalidate_expression_functions(Some(&[mln_opening_hours::IS_OPEN_NOW_EXPRESSION]));
```

`OpeningHoursClock` shares state through an in-process `Arc<AtomicI64>` (native
threads and single-instance Wasm). When browser tile workers are enabled, each
worker runs its own Wasm linear memory and plugin instance, so the host must
deliver the updated timestamp to every worker and wait for each worker to apply
and acknowledge the update before calling
`map.invalidate_expression_functions(Some(&[mln_opening_hours::IS_OPEN_NOW_EXPRESSION]))`,
ensuring relayout jobs sent over the tile-worker port observe the new clock.

Part of [mln-rs](https://github.com/maplibre/mln-rs), a MapLibre map renderer
written in Rust.
