// Custom tile worker for `web-check`: instantiates the C library's wasm module,
// registers the test `GEOMETRY_TILES` plugin layer type into an `mln_registry`,
// checks that `mlnWebServeTileWorker` rejects an invalid registry handle, and
// serves tile layout jobs with the custom registry.

const pkg = new URL(self.location.href).searchParams.get("pkg");

const ports = [];
let ready = null;
let dead = false;

function fatal(error) {
  if (dead) return;
  dead = true;
  for (const port of ports)
    port.postMessage({ fatal: self.mlnPanic ?? String(error) });
}

addEventListener("error", (event) => fatal(event.error ?? event.message));
addEventListener("unhandledrejection", (event) => fatal(event.reason));

async function setup(module) {
  const glue = await import(`${pkg}/maplibre_native_c.js`);
  const wasm = await glue.default({ module_or_path: module });
  glue.mlnWebSetPanicHook();

  const view = () => new DataView(wasm.memory.buffer);
  function alloc(size, align = 8) {
    const pointer = wasm.mln_web_alloc(size, align);
    new Uint8Array(wasm.memory.buffer, pointer, size).fill(0);
    return pointer;
  }
  function bytesView(bytes) {
    const data = alloc(bytes.length, 4);
    new Uint8Array(wasm.memory.buffer, data, bytes.length).set(bytes);
    const pointer = alloc(8, 4);
    view().setUint32(pointer, data, true);
    view().setUint32(pointer + 4, bytes.length, true);
    return { pointer, data, size: bytes.length };
  }
  const DIAGNOSTIC_SIZE = 4 + 4096;
  const diagnostic = alloc(DIAGNOSTIC_SIZE, 4);
  function prepare() {
    view().setUint32(diagnostic, DIAGNOSTIC_SIZE, true);
    return diagnostic;
  }
  function check(status, what) {
    if (status === 0) return;
    const bytes = new Uint8Array(
      wasm.memory.buffer,
      diagnostic + 4,
      DIAGNOSTIC_SIZE - 4,
    );
    const message = new TextDecoder().decode(
      bytes.subarray(0, bytes.indexOf(0)),
    );
    throw new Error(`${what} failed with status ${status}: ${message}`);
  }

  // Fullscreen clip-space quad emitted when the plugin source delivers features.
  const quadVertices = new Float32Array([-1, -1, 1, -1, 1, 1, -1, 1]);
  const quadBytes = bytesView(new Uint8Array(quadVertices.buffer));
  const quadIndexes = alloc(6 * 2, 2);
  new Uint16Array(wasm.memory.buffer, quadIndexes, 6).set([0, 1, 2, 0, 2, 3]);
  const drawRange = alloc(20, 4);
  view().setUint32(drawRange + 0, 0, true); // first_index
  view().setUint32(drawRange + 4, 6, true); // index_count
  view().setInt32(drawRange + 8, 0, true); // base_vertex
  view().setUint32(drawRange + 12, 0, true); // first_instance
  view().setUint32(drawRange + 16, 1, true); // instance_count

  const handlers = new Map();
  let nextKey = 1;
  glue.mlnWebSetUpcallDispatcher((name, userData, ...args) =>
    handlers.get(userData)?.(name, ...args),
  );
  function callback(handler) {
    const key = nextKey++;
    handlers.set(key, handler);
    return key;
  }

  const layerKey = callback((name, ...args) => {
    if (name === "mln_plugin_layer_build_tile_geometry_fn") {
      const [cx, builder] = args;
      if (wasm.mln_plugin_tile_build_cx_feature_count(cx) === 0) return 0;
      const s1 = wasm.mln_plugin_tile_geometry_builder_add_vertices(
        builder,
        quadBytes.pointer,
        4,
        8,
        0,
      );
      if (s1 !== 0) return s1;
      const s2 = wasm.mln_plugin_tile_geometry_builder_add_indexes(
        builder,
        quadIndexes,
        6,
        0,
      );
      if (s2 !== 0) return s2;
      return wasm.mln_plugin_tile_geometry_builder_add_draw_range(
        builder,
        drawRange,
      );
    }
    return 0;
  });

  const vtable = alloc(60, 4);
  view().setUint32(vtable + 0, 60, true);
  view().setUint32(
    vtable + 4,
    glue.mlnWebUpcallPointer("mln_plugin_layer_create_instance_fn"),
    true,
  );
  view().setUint32(
    vtable + 8,
    glue.mlnWebUpcallPointer("mln_plugin_layer_destroy_instance_fn"),
    true,
  );
  view().setUint32(
    vtable + 12,
    glue.mlnWebUpcallPointer("mln_plugin_layer_evaluate_fn"),
    true,
  );
  view().setUint32(
    vtable + 32,
    glue.mlnWebUpcallPointer("mln_plugin_layer_prepare_fn"),
    true,
  );
  view().setUint32(
    vtable + 36,
    glue.mlnWebUpcallPointer("mln_plugin_layer_build_tile_geometry_fn"),
    true,
  );

  const layerName = bytesView(
    new TextEncoder().encode("test.web-plugin-layer"),
  );
  const desc = alloc(48, 4);
  view().setUint32(desc + 0, 48, true);
  view().setUint32(desc + 4, layerName.data, true);
  view().setUint32(desc + 8, layerName.size, true);
  view().setUint32(desc + 12, 2, true); // MLN_PLUGIN_LAYER_INPUT_GEOMETRY_TILES
  view().setUint32(desc + 16, 0, true); // MLN_PLUGIN_TILE_ORDER_BY_ID
  view().setUint32(desc + 20, 0, true); // MLN_PLUGIN_TERRAIN_FLAT
  view().setUint8(desc + 24, 0); // is_volume
  view().setUint32(desc + 36, vtable, true);
  view().setUint32(desc + 40, layerKey, true);

  const outHandle = alloc(8, 8);
  check(
    wasm.mln_registry_builder_create(outHandle, prepare()),
    "tile worker mln_registry_builder_create",
  );
  const builder = view().getBigUint64(outHandle, true);
  check(
    wasm.mln_registry_builder_register_builtins(builder, prepare()),
    "tile worker mln_registry_builder_register_builtins",
  );
  check(
    wasm.mln_registry_builder_register_layer_type(builder, desc, prepare()),
    "tile worker mln_registry_builder_register_layer_type",
  );

  view().setBigUint64(outHandle, 0n, true);
  check(
    wasm.mln_registry_builder_build(builder, outHandle, prepare()),
    "tile worker mln_registry_builder_build",
  );
  const registry = view().getBigUint64(outHandle, true);
  wasm.mln_registry_builder_release(builder);

  return { glue, wasm, registry, checkedInvalid: false };
}

onmessage = ({ data }) => {
  ports.push(data.port);
  ready ??= setup(data.module);
  ready.then((state) => {
    if (dead) return;
    try {
      if (!state.checkedInvalid) {
        state.checkedInvalid = true;
        let rejected = false;
        try {
          state.glue.mlnWebServeTileWorker(data.port, 0xdeadbeefn);
        } catch {
          rejected = true;
        }
        if (!rejected)
          throw new Error(
            "mlnWebServeTileWorker accepted an invalid registry handle",
          );
      }
      state.glue.mlnWebServeTileWorker(data.port, state.registry);
    } catch (error) {
      fatal(error);
    }
  }, fatal);
};
