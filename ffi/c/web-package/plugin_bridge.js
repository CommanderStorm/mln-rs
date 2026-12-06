// Two-memory WebAssembly plugin bridge for `MLN_PLUGIN_MODULE_KIND_WEB_MODULE`
// (`ffi/c/include/maplibre_plugin_abi.h`, "WebAssembly (wasm32-unknown-unknown)
// plugin contract").
//
// Each plugin runs in its own `WebAssembly.Instance` with its own linear memory.
// Host calls cross through `mln_plugin_host.host_call` -> `glue.mlnWebPluginHostCall`,
// and guest invocations cross through `mln_plugin_entry` / `mln_plugin_invoke`,
// copying byte slices across the two memories and allocating/freeing guest buffers
// with 8-byte alignment.

const MLN_STATUS_OK = 0;
const MLN_STATUS_INVALID_ARGUMENT = -1;
const MLN_STATUS_INVALID_STATE = -2;
const MLN_STATUS_NATIVE_ERROR = -5;

const WASM_BUFFER_ALIGN = 8;
const WASM_OUTPUT_SIZE = 24;

// wasm32 layout of `mln_plugin_module` (`ffi/c/include/maplibre_native_c/registry.h`):
// size @ 0, kind @ 4, data.web_module.module @ 8,
// data.web_module.config.data @ 12, data.web_module.config.size @ 16.
const MLN_PLUGIN_MODULE_KIND_WEB_MODULE = 3;
const MLN_PLUGIN_MODULE_SIZE = 32;
const MLN_PLUGIN_MODULE_ALIGN = 4;
const MLN_PLUGIN_MODULE_KIND_OFFSET = 4;
const MLN_PLUGIN_MODULE_WEB_MODULE_OFFSET = 8;
const MLN_PLUGIN_MODULE_WEB_CONFIG_DATA_OFFSET = 12;
const MLN_PLUGIN_MODULE_WEB_CONFIG_SIZE_OFFSET = 16;

const EMPTY_BYTES = new Uint8Array(0);
const encoder = new TextEncoder();
const decoder = new TextDecoder();

function toUint8Array(value) {
  if (!value) return EMPTY_BYTES;
  if (value instanceof Uint8Array) return value;
  if (ArrayBuffer.isView(value)) {
    return new Uint8Array(value.buffer, value.byteOffset, value.byteLength);
  }
  if (value instanceof ArrayBuffer) return new Uint8Array(value);
  if (typeof value === "string") return encoder.encode(value);
  return EMPTY_BYTES;
}

function validateExports(exports) {
  if (!(exports.memory instanceof WebAssembly.Memory)) {
    return "WebAssembly plugin module is missing required WebAssembly.Memory export `memory`";
  }
  for (const name of [
    "mln_plugin_alloc",
    "mln_plugin_free",
    "mln_plugin_entry",
    "mln_plugin_invoke",
  ]) {
    if (typeof exports[name] !== "function") {
      return `WebAssembly plugin module is missing required function export \`${name}\``;
    }
  }
  return null;
}

function allocPluginBuffer(exports, len) {
  const size = len >>> 0;
  if (size === 0) return 0;
  const ptr = exports.mln_plugin_alloc(size, WASM_BUFFER_ALIGN) >>> 0;
  if (ptr === 0) {
    throw new Error(
      `plugin mln_plugin_alloc(${size}, ${WASM_BUFFER_ALIGN}) returned null`,
    );
  }
  return ptr;
}

function allocPluginBytes(exports, bytes) {
  const len = bytes.byteLength >>> 0;
  if (len === 0) return { ptr: 0, len: 0 };
  const ptr = allocPluginBuffer(exports, len);
  // Re-read `exports.memory.buffer` after `mln_plugin_alloc` in case memory grew.
  new Uint8Array(exports.memory.buffer, ptr, len).set(bytes);
  return { ptr, len };
}

function freePluginBuffer(exports, ptr, len) {
  const addr = ptr >>> 0;
  const size = len >>> 0;
  if (addr !== 0 && size !== 0) {
    exports.mln_plugin_free(addr, size, WASM_BUFFER_ALIGN);
  }
}

function safeFreePluginBuffer(exports, ptr, len) {
  try {
    freePluginBuffer(exports, ptr, len);
  } catch {
    // Ignore secondary cleanup traps after a primary guest error.
  }
}

function readPluginSlice(exports, ptr, len) {
  const addr = ptr >>> 0;
  const size = len >>> 0;
  if (addr === 0 || size === 0) return EMPTY_BYTES;
  return new Uint8Array(exports.memory.buffer, addr, size).slice();
}

function readWasmOutput(exports, outMetaPtr) {
  const dv = new DataView(exports.memory.buffer, outMetaPtr, WASM_OUTPUT_SIZE);
  const replyPtr = dv.getUint32(0, true);
  const replyLen = dv.getUint32(4, true);
  const payloadPtr = dv.getUint32(8, true);
  const payloadLen = dv.getUint32(12, true);
  const diagPtr = dv.getUint32(16, true);
  const diagLen = dv.getUint32(20, true);

  const reply =
    replyPtr !== 0 && replyLen !== 0
      ? new Uint8Array(exports.memory.buffer, replyPtr, replyLen).slice()
      : null;
  const payload =
    payloadPtr !== 0 && payloadLen !== 0
      ? new Uint8Array(exports.memory.buffer, payloadPtr, payloadLen).slice()
      : null;
  const diagnostic =
    diagPtr !== 0 && diagLen !== 0
      ? decoder.decode(new Uint8Array(exports.memory.buffer, diagPtr, diagLen))
      : null;

  return {
    reply,
    payload,
    diagnostic,
    replyPtr,
    replyLen,
    payloadPtr,
    payloadLen,
    diagPtr,
    diagLen,
  };
}

function writeWasmOutput(
  exports,
  outMetaPtr,
  replyBytes,
  payloadBytes,
  diagText,
) {
  const metaPtr = outMetaPtr >>> 0;
  if (metaPtr === 0) return;

  const diagBytes =
    typeof diagText === "string" && diagText.length > 0
      ? encoder.encode(diagText)
      : EMPTY_BYTES;

  let replyAlloc = { ptr: 0, len: 0 };
  let payloadAlloc = { ptr: 0, len: 0 };
  let diagAlloc = { ptr: 0, len: 0 };
  try {
    replyAlloc = allocPluginBytes(exports, replyBytes);
    payloadAlloc = allocPluginBytes(exports, payloadBytes);
    diagAlloc = allocPluginBytes(exports, diagBytes);
  } catch (error) {
    safeFreePluginBuffer(exports, diagAlloc.ptr, diagAlloc.len);
    safeFreePluginBuffer(exports, payloadAlloc.ptr, payloadAlloc.len);
    safeFreePluginBuffer(exports, replyAlloc.ptr, replyAlloc.len);
    throw error;
  }

  // Re-read `exports.memory.buffer` after all allocations in case memory grew.
  const dv = new DataView(exports.memory.buffer, metaPtr, WASM_OUTPUT_SIZE);
  dv.setUint32(0, replyAlloc.ptr, true);
  dv.setUint32(4, replyAlloc.len, true);
  dv.setUint32(8, payloadAlloc.ptr, true);
  dv.setUint32(12, payloadAlloc.len, true);
  dv.setUint32(16, diagAlloc.ptr, true);
  dv.setUint32(20, diagAlloc.len, true);
}

/**
 * Creates the JavaScript plugin bridge installed via `mlnWebSetPluginBridge`.
 *
 * `glue` is the wasm-bindgen bindings namespace exporting `mlnWebPluginHostCall`.
 */
export function createPluginBridge(glue) {
  const instances = new Map();

  function loadModule(instanceId, wasmModule, abiVersion, config) {
    if (!(wasmModule instanceof WebAssembly.Module)) {
      return {
        status: MLN_STATUS_INVALID_ARGUMENT,
        diagnostic: "plugin web_module.module is not a WebAssembly.Module",
      };
    }

    let plugin = null;
    const imports = {
      mln_plugin_host: {
        host_call(
          opcode,
          handle,
          reqPtr,
          reqLen,
          payloadPtr,
          payloadLen,
          outMetaPtr,
        ) {
          if (!plugin) return MLN_STATUS_INVALID_STATE;
          const exports = plugin.exports;
          try {
            const req = readPluginSlice(exports, reqPtr, reqLen);
            const payload = readPluginSlice(exports, payloadPtr, payloadLen);
            const res = glue.mlnWebPluginHostCall(
              opcode >>> 0,
              BigInt.asUintN(64, BigInt(handle)),
              req,
              payload,
            );
            if (outMetaPtr >>> 0 !== 0) {
              writeWasmOutput(
                exports,
                outMetaPtr,
                toUint8Array(res?.reply),
                toUint8Array(res?.payload),
                res?.diagnostic ?? null,
              );
            }
            return (res?.status ?? MLN_STATUS_NATIVE_ERROR) | 0;
          } catch (error) {
            if (globalThis.mlnPanic != null) throw error;
            if (outMetaPtr >>> 0 !== 0) {
              try {
                new Uint8Array(
                  exports.memory.buffer,
                  outMetaPtr >>> 0,
                  WASM_OUTPUT_SIZE,
                ).fill(0);
                writeWasmOutput(
                  exports,
                  outMetaPtr,
                  EMPTY_BYTES,
                  EMPTY_BYTES,
                  String(error),
                );
              } catch {
                // Best-effort diagnostic write on host_call error.
              }
            }
            return MLN_STATUS_NATIVE_ERROR;
          }
        },
      },
    };

    try {
      plugin = new WebAssembly.Instance(wasmModule, imports);
    } catch (error) {
      return {
        status: MLN_STATUS_NATIVE_ERROR,
        diagnostic: `failed to instantiate WebAssembly plugin module: ${error}`,
      };
    }

    const exportError = validateExports(plugin.exports);
    if (exportError !== null) {
      return {
        status: MLN_STATUS_INVALID_ARGUMENT,
        diagnostic: exportError,
      };
    }

    const exports = plugin.exports;
    // Register before entry so any re-entrant host callbacks observe the instance.
    instances.set(instanceId, plugin);

    let configAlloc = { ptr: 0, len: 0 };
    let outMetaPtr = 0;
    let out = null;
    try {
      configAlloc = allocPluginBytes(exports, toUint8Array(config));
      outMetaPtr = allocPluginBuffer(exports, WASM_OUTPUT_SIZE);
      new Uint8Array(exports.memory.buffer, outMetaPtr, WASM_OUTPUT_SIZE).fill(
        0,
      );

      const status =
        exports.mln_plugin_entry(
          abiVersion >>> 0,
          configAlloc.ptr,
          configAlloc.len,
          outMetaPtr,
        ) | 0;
      out = readWasmOutput(exports, outMetaPtr);

      // Keep `instanceId` in `instances` even on failure so the host can send
      // `ReleaseRegistration` for any staged registrations during rollback
      // before its `WasmInstanceGuard` calls `dropInstance(instanceId)`.
      if (status !== MLN_STATUS_OK) {
        return { status, diagnostic: out.diagnostic };
      }
      return { status: MLN_STATUS_OK, diagnostic: null };
    } catch (error) {
      if (globalThis.mlnPanic != null) throw error;
      return {
        status: MLN_STATUS_NATIVE_ERROR,
        diagnostic: String(error),
      };
    } finally {
      if (out) {
        safeFreePluginBuffer(exports, out.replyPtr, out.replyLen);
        safeFreePluginBuffer(exports, out.payloadPtr, out.payloadLen);
        safeFreePluginBuffer(exports, out.diagPtr, out.diagLen);
      }
      safeFreePluginBuffer(exports, configAlloc.ptr, configAlloc.len);
      safeFreePluginBuffer(exports, outMetaPtr, WASM_OUTPUT_SIZE);
    }
  }

  function invoke(instanceId, opcode, handle, req, payload) {
    const plugin = instances.get(instanceId);
    if (!plugin) {
      return {
        status: MLN_STATUS_INVALID_STATE,
        reply: null,
        payload: null,
        diagnostic: "unknown plugin instance",
      };
    }

    const exports = plugin.exports;
    let reqAlloc = { ptr: 0, len: 0 };
    let payloadAlloc = { ptr: 0, len: 0 };
    let outMetaPtr = 0;
    let out = null;
    try {
      reqAlloc = allocPluginBytes(exports, toUint8Array(req));
      payloadAlloc = allocPluginBytes(exports, toUint8Array(payload));
      outMetaPtr = allocPluginBuffer(exports, WASM_OUTPUT_SIZE);
      new Uint8Array(exports.memory.buffer, outMetaPtr, WASM_OUTPUT_SIZE).fill(
        0,
      );

      const status =
        exports.mln_plugin_invoke(
          opcode >>> 0,
          BigInt.asUintN(64, BigInt(handle)),
          reqAlloc.ptr,
          reqAlloc.len,
          payloadAlloc.ptr,
          payloadAlloc.len,
          outMetaPtr,
        ) | 0;
      out = readWasmOutput(exports, outMetaPtr);
      return {
        status,
        reply: out.reply,
        payload: out.payload,
        diagnostic: out.diagnostic,
      };
    } catch (error) {
      if (globalThis.mlnPanic != null) throw error;
      return {
        status: MLN_STATUS_NATIVE_ERROR,
        reply: null,
        payload: null,
        diagnostic: String(error),
      };
    } finally {
      if (out) {
        safeFreePluginBuffer(exports, out.replyPtr, out.replyLen);
        safeFreePluginBuffer(exports, out.payloadPtr, out.payloadLen);
        safeFreePluginBuffer(exports, out.diagPtr, out.diagLen);
      }
      safeFreePluginBuffer(exports, reqAlloc.ptr, reqAlloc.len);
      safeFreePluginBuffer(exports, payloadAlloc.ptr, payloadAlloc.len);
      safeFreePluginBuffer(exports, outMetaPtr, WASM_OUTPUT_SIZE);
    }
  }

  function dropInstance(instanceId) {
    instances.delete(instanceId);
  }

  return { loadModule, invoke, dropInstance };
}

/**
 * Loads a compiled `WebAssembly.Module` plugin into `builder` via
 * `mln_registry_builder_load_plugin` (`MLN_PLUGIN_MODULE_KIND_WEB_MODULE`).
 *
 * Returns the `mln_status` code and cleans up the temporary descriptor buffer
 * and `mln_web_object` handle before returning.
 */
export function loadWebPlugin(
  glue,
  wasm,
  builder,
  wasmModule,
  configBytes = null,
  diagnosticPtr = 0,
) {
  const config = toUint8Array(configBytes);
  const pluginPtr =
    wasm.mln_web_alloc(MLN_PLUGIN_MODULE_SIZE, MLN_PLUGIN_MODULE_ALIGN) >>> 0;
  if (pluginPtr === 0) {
    throw new Error("mln_web_alloc failed for mln_plugin_module");
  }
  let configPtr = 0;
  if (config.byteLength > 0) {
    configPtr = wasm.mln_web_alloc(config.byteLength, 1) >>> 0;
    if (configPtr === 0) {
      wasm.mln_web_free(
        pluginPtr,
        MLN_PLUGIN_MODULE_SIZE,
        MLN_PLUGIN_MODULE_ALIGN,
      );
      throw new Error("mln_web_alloc failed for plugin config");
    }
    new Uint8Array(wasm.memory.buffer, configPtr, config.byteLength).set(
      config,
    );
  }

  const moduleHandle = glue.mlnWebObjectInsert(wasmModule) >>> 0;

  // Re-read `wasm.memory.buffer` after all `mln_web_alloc` calls.
  new Uint8Array(wasm.memory.buffer, pluginPtr, MLN_PLUGIN_MODULE_SIZE).fill(0);
  const dv = new DataView(wasm.memory.buffer);
  dv.setUint32(pluginPtr, MLN_PLUGIN_MODULE_SIZE, true);
  dv.setUint32(
    pluginPtr + MLN_PLUGIN_MODULE_KIND_OFFSET,
    MLN_PLUGIN_MODULE_KIND_WEB_MODULE,
    true,
  );
  dv.setUint32(
    pluginPtr + MLN_PLUGIN_MODULE_WEB_MODULE_OFFSET,
    moduleHandle,
    true,
  );
  dv.setUint32(
    pluginPtr + MLN_PLUGIN_MODULE_WEB_CONFIG_DATA_OFFSET,
    configPtr,
    true,
  );
  dv.setUint32(
    pluginPtr + MLN_PLUGIN_MODULE_WEB_CONFIG_SIZE_OFFSET,
    config.byteLength,
    true,
  );

  const status =
    wasm.mln_registry_builder_load_plugin(
      builder,
      pluginPtr,
      diagnosticPtr >>> 0,
    ) | 0;

  wasm.mln_web_object_release(moduleHandle);
  if (configPtr !== 0) wasm.mln_web_free(configPtr, config.byteLength, 1);
  wasm.mln_web_free(pluginPtr, MLN_PLUGIN_MODULE_SIZE, MLN_PLUGIN_MODULE_ALIGN);
  return status;
}
