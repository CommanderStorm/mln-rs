# mln-rs-example-common

Shared showcase engine (`lab`), design tokens (`tokens.json` / `theme`), plugin
registry, style catalog, and runtime style helpers for the desktop
(`examples/desktop`) and web (`examples/web`) apps.

## Adding a showcase

Both apps render showcases generically from `LabSnapshot` through a fixed set of
controls (`Segmented`, `Slider`, `Switch`, `Swatches`, `Search`, `Places`,
`Play`, `Stat`). Adding a showcase requires no desktop `egui` or web React
changes:

1. Register any new plugin in `registry_with_clock` (`src/lib.rs`).
2. Add a self-contained module implementing `Probe` under `src/lab/probes/` with
   plain-English copy and inline fixtures or style patches.
3. Add it to `all_probes()` in `src/lab/probes/mod.rs`.
