# mln-rs-plugin

Safe, host-agnostic Rust SDK for writing MapLibre layer, source, expression
function, and projection plugins (`LayerPlugin`, `LayerInstance`,
`SourcePlugin`, `ExpressionPlugin`, `ProjectionPlugin`).

A plugin crate written against `mln_plugin` has zero dependencies on
`mln_engine`, `mln_style`, `mln_gfx`, or `mln_c`, and can be registered either:

- directly in-process into `mln_engine::RegistryBuilder` (`add_layer_plugin`,
  `add_expression_plugin`, `add_projection_plugin`) on native and Wasm targets,
  or
- over the MapLibre Native C Plugin ABI via `mln_plugin_c::RegistryBuilder`.

A layer plugin loads files, such as 3D models, through the map's file source by
declaring a resource property (`PropertyDesc::resource` or
`PropertyDesc::paint_resource`): the engine loads each URL once, decodes it once
on a worker (worker thread natively, Web Worker in the browser) with
`LayerPlugin::decode_resource`, and hands the decoded buffers and images to
every tile or layer that draws with it.

On Wasm (`wasm32-unknown-unknown`), compiled Rust plugins link into the app's
`.wasm` module through `mln_engine::RegistryBuilder` (or static-linked
`mln_plugin_c`); separately compiled `.wasm` plugin modules require an external
JS bridge across linear memories.
