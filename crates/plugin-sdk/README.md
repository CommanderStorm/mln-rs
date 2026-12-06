# mln-rs-plugin

Safe, host-agnostic Rust SDK for writing MapLibre layer, source, expression
function, projection, and style extension plugins (`LayerPlugin`,
`LayerInstance`, `SourcePlugin`, `ExpressionPlugin`, `ProjectionPlugin`,
`StyleMember`, `TargetRouter`).

A plugin crate written against `mln_plugin` has zero dependencies on
`mln_engine`, `mln_style`, `mln_gfx`, or `mln_c`, and can be used either:

- directly in-process with `mln_engine::RegistryBuilder` (`add_layer_plugin`,
  `add_expression_plugin`, `add_projection_plugin`) on native and Wasm targets,
  or
- compiled into a standalone plugin module via `mln_plugin_c::export_plugin!`
  and loaded over the MapLibre Plugin ABI with
  `mln_registry_builder_load_plugin()`:
  - native shared or static libraries (`.so`, `.dylib`, `.dll`, `.a`) loaded via
    `MLN_PLUGIN_MODULE_KIND_LIBRARY_PATH` or
    `MLN_PLUGIN_MODULE_KIND_ENTRY_POINT`, and
  - standalone `wasm32-unknown-unknown` `.wasm` modules loaded in the browser
    via `MLN_PLUGIN_MODULE_KIND_WEB_MODULE`.

A layer plugin loads files, such as 3D models, through the map's file source by
declaring a resource property (`PropertyDesc::resource` or
`PropertyDesc::paint_resource`): the engine loads each URL once, decodes it once
on a worker (worker thread natively, Web Worker in the browser) with
`LayerPlugin::decode_resource`, and hands the decoded buffers and images to
every tile or layer that draws with it.
