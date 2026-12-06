// The script of the library's tile worker Web Workers in the browser package
// (`mise run c-web:build`), beside the module's bindings. Each message is
// `{module, port}` (or `{module, port, registrySteps}` when the runtime built
// a custom registry) from a map's instance: the first instantiates the module,
// and each port gets tile workers of its own.
//
// A panic aborts the instance, and nothing may call into it after that: the
// Web Worker sends {fatal: message} over each port instead.

import init, {
  mlnWebServeTileWorker,
  mlnWebSetPanicHook,
  mlnWebSetPluginBridge,
} from "./maplibre_native_c.js";
import * as bindings from "./maplibre_native_c.js";
import { createPluginBridge, loadWebPlugin } from "./plugin_bridge.js";

const DIAGNOSTIC_SIZE = 4 + 4096;
const decoder = new TextDecoder();

const ports = new Set();
let ready = null;
let dead = false;

function fatal(error) {
  if (dead) return;
  dead = true;
  for (const port of ports)
    port.postMessage({ fatal: self.mlnPanic ?? String(error) });
  ports.clear();
}

addEventListener("error", (event) => fatal(event.error ?? event.message));
addEventListener("unhandledrejection", (event) => fatal(event.reason));

function buildCustomRegistry(wasm, steps) {
  let outHandle = 0;
  let diagnostic = 0;
  let builder = 0n;
  const cleanup = () => {
    if (builder !== 0n) wasm.mln_registry_builder_release(builder);
    if (diagnostic !== 0) wasm.mln_web_free(diagnostic, DIAGNOSTIC_SIZE, 4);
    if (outHandle !== 0) wasm.mln_web_free(outHandle, 8, 8);
  };

  outHandle = wasm.mln_web_alloc(8, 8) >>> 0;
  diagnostic = wasm.mln_web_alloc(DIAGNOSTIC_SIZE, 4) >>> 0;
  if (outHandle === 0 || diagnostic === 0) {
    cleanup();
    return { setupError: "tile worker mln_web_alloc failed" };
  }

  const prepare = () => {
    new DataView(wasm.memory.buffer).setUint32(
      diagnostic,
      DIAGNOSTIC_SIZE,
      true,
    );
    return diagnostic;
  };
  const failStatus = (status, what) => {
    const bytes = new Uint8Array(
      wasm.memory.buffer,
      diagnostic + 4,
      DIAGNOSTIC_SIZE - 4,
    );
    const nul = bytes.indexOf(0);
    const message = decoder.decode(nul === -1 ? bytes : bytes.subarray(0, nul));
    cleanup();
    return { setupError: `${what} failed with status ${status}: ${message}` };
  };

  new DataView(wasm.memory.buffer).setBigUint64(outHandle, 0n, true);
  let status = wasm.mln_registry_builder_create(outHandle, prepare()) | 0;
  if (status !== 0) {
    return failStatus(status, "tile worker mln_registry_builder_create");
  }
  builder = new DataView(wasm.memory.buffer).getBigUint64(outHandle, true);

  for (const step of steps) {
    if (step.kind === "builtins") {
      status =
        wasm.mln_registry_builder_register_builtins(builder, prepare()) | 0;
      if (status !== 0) {
        return failStatus(
          status,
          "tile worker mln_registry_builder_register_builtins",
        );
      }
    } else if (step.kind === "plugin") {
      status =
        loadWebPlugin(
          bindings,
          wasm,
          builder,
          step.module,
          step.config,
          prepare(),
        ) | 0;
      if (status !== 0) {
        return failStatus(
          status,
          "tile worker mln_registry_builder_load_plugin",
        );
      }
    } else {
      cleanup();
      return {
        setupError: `tile worker unknown registry step kind: ${step?.kind}`,
      };
    }
  }

  new DataView(wasm.memory.buffer).setBigUint64(outHandle, 0n, true);
  status = wasm.mln_registry_builder_build(builder, outHandle, prepare()) | 0;
  if (status !== 0) {
    return failStatus(status, "tile worker mln_registry_builder_build");
  }
  const registry = new DataView(wasm.memory.buffer).getBigUint64(
    outHandle,
    true,
  );
  cleanup();
  return { registry };
}

onmessage = ({ data }) => {
  if (dead) {
    data.port.postMessage({ fatal: self.mlnPanic ?? "tile worker died" });
    data.port.close();
    return;
  }
  ports.add(data.port);
  const onPortMessage = (event) => {
    if (event.data === null) {
      ports.delete(data.port);
      data.port.removeEventListener("message", onPortMessage);
    }
  };
  data.port.addEventListener("message", onPortMessage);
  ready ??= init({ module_or_path: data.module }).then((wasm) => {
    mlnWebSetPanicHook();
    mlnWebSetPluginBridge(createPluginBridge(bindings));
    return wasm;
  });
  ready
    .then((wasm) => {
      if (dead) return;
      if (!Array.isArray(data.registrySteps)) {
        mlnWebServeTileWorker(data.port, undefined, data.dataCacheBytes);
        return;
      }
      const built = buildCustomRegistry(wasm, data.registrySteps);
      if (self.mlnPanic != null) {
        fatal(self.mlnPanic);
        return;
      }
      if (built.setupError) {
        ports.delete(data.port);
        data.port.removeEventListener("message", onPortMessage);
        data.port.postMessage({ setupError: built.setupError });
        data.port.close();
        return;
      }
      mlnWebServeTileWorker(data.port, built.registry, data.dataCacheBytes);
      wasm.mln_registry_release(built.registry);
    })
    .catch(fatal);
};
