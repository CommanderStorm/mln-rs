// Drives the browser package's raw C ABI as a JavaScript host does, in a
// module Web Worker: a runtime, a map with a GeoJSON style, and sessions one
// after another, each on a new OffscreenCanvas and a device of its own, that
// render until the canvas shows the style. The sessions run on a core worker,
// or with `?driver=caller` on this thread's services of their driver work. A
// session that fails reports its failure. Struct
// offsets are wasm32's (clang's layout of the headers). Posts the outcome to
// the page.

const params = new URL(self.location.href).searchParams;
// The page logs what this worker logs, and the check prints it.
const log = (...args) => postMessage({ log: args.map(String) });
const pkg = params.get("pkg");
const driver = params.get("driver") ?? "core";

// Counts the tile workers' Web Workers that the library starts.
let spawned = 0;
const NativeWorker = globalThis.Worker;
globalThis.Worker = class extends NativeWorker {
  constructor(...args) {
    super(...args);
    spawned++;
  }
};

const glue = await import(`${pkg}/index.js`);
const wasm = await glue.default();
// A panic logs its message before it aborts the instance, which fails the
// check.
glue.mlnWebSetPanicHook();

const SIZE = 256;
const view = () => new DataView(wasm.memory.buffer);
function alloc(size, align = 8) {
  const pointer = wasm.mln_web_alloc(size, align);
  new Uint8Array(wasm.memory.buffer, pointer, size).fill(0);
  return pointer;
}
/** A mln_buffer_view of `text`'s UTF-8, by address. */
function text(string) {
  const bytes = new TextEncoder().encode(string);
  const data = alloc(bytes.length, 1);
  new Uint8Array(wasm.memory.buffer, data, bytes.length).set(bytes);
  const pointer = alloc(8, 4);
  view().setUint32(pointer, data, true);
  view().setUint32(pointer + 4, bytes.length, true);
  return pointer;
}
// wasm32 layout of mln_runtime_options (align 8):
// size @ 0, asset_path @ 4, cache_path @ 12, registry @ 24, user_agent @ 32.
const MLN_RUNTIME_OPTIONS_SIZE = 40;
const MLN_RUNTIME_OPTIONS_REGISTRY_OFFSET = 24;
// A mln_diagnostic for each call, whose message a failure reports.
const DIAGNOSTIC_SIZE = 4 + 4096;
const diagnostic = alloc(DIAGNOSTIC_SIZE, 4);
function check(status, what) {
  if (status === 0) return;
  const bytes = new Uint8Array(
    wasm.memory.buffer,
    diagnostic + 4,
    DIAGNOSTIC_SIZE - 4,
  );
  const message = new TextDecoder().decode(bytes.subarray(0, bytes.indexOf(0)));
  throw new Error(`${what} failed with status ${status}: ${message}`);
}
function prepare() {
  view().setUint32(diagnostic, DIAGNOSTIC_SIZE, true);
  return diagnostic;
}

// Settles the check once the canvas shows the layer, or the check fails.
let settled = null;

// Callbacks, by the key in their user data.
const handlers = new Map();
let nextKey = 1;
// A handler that throws fails the check: the library logs and drops it.
glue.mlnWebSetUpcallDispatcher((name, userData, ...args) => {
  try {
    return handlers.get(userData)?.(name, ...args);
  } catch (error) {
    console.error(`${name}: ${error}`);
    settled?.reject(error);
  }
});
function callback(handler) {
  const key = nextKey++;
  handlers.set(key, handler);
  return key;
}
/** A mln_completion that resolves the returned promise with its status. */
function completion() {
  let resolve;
  const done = new Promise((r) => (resolve = r));
  const pointer = alloc(24);
  view().setUint32(pointer, 24, true);
  view().setUint32(
    pointer + 4,
    glue.mlnWebUpcallPointer("mln_completion_callback"),
    true,
  );
  view().setUint32(
    pointer + 8,
    callback((_, result) => resolve(view().getUint32(result + 4, true))),
    true,
  );
  return { pointer, done };
}

let out = alloc(8);
check(wasm.mln_runtime_create(0, out, prepare()), "mln_runtime_create");
const runtime = view().getBigUint64(out, true);
log("runtime", runtime);

const options = alloc(72);
view().setUint32(options, 72, true);
view().setUint32(options + 8, SIZE, true);
view().setUint32(options + 12, SIZE, true);
view().setFloat64(options + 16, 1, true);
let created = completion();
out = alloc(8);
check(
  wasm.mln_runtime_create_map(
    runtime,
    options,
    out,
    created.pointer,
    prepare(),
  ),
  "mln_runtime_create_map",
);
const map = view().getBigUint64(out, true);
check(await created.done, "the map");
log("map", map);

// Red, with a blue polygon over most of the world that tile workers lay out,
// and a white CJK label below the center, which the browser draws in its
// sans-serif font: the map has system fonts by default, and no glyph PBF is
// fetched for it. The label needs a CJK font on the system.
const style = {
  version: 8,
  glyphs: "https://glyphs.invalid/{fontstack}/{range}.pbf",
  sources: {
    label: {
      type: "geojson",
      data: { type: "Point", coordinates: [0, -40] },
    },
    shape: {
      type: "geojson",
      data: {
        type: "Polygon",
        coordinates: [
          [
            [-170, -80],
            [170, -80],
            [170, 80],
            [-170, 80],
            [-170, -80],
          ],
        ],
      },
    },
  },
  layers: [
    {
      id: "background",
      type: "background",
      paint: { "background-color": "#ff0000" },
    },
    {
      id: "shape",
      type: "fill",
      source: "shape",
      paint: { "fill-color": "#0000ff" },
    },
    {
      id: "label",
      type: "symbol",
      source: "label",
      layout: {
        "text-field": "中文地图",
        "text-font": ["Noto Sans Regular"],
        "text-size": 24,
      },
      paint: { "text-color": "#ffffff" },
    },
  ],
};

/** Whether the scratch canvas shows the label: white pixels. */
function showsLabel() {
  const pixels = scratch.getImageData(0, 0, SIZE, SIZE).data;
  let white = 0;
  for (let i = 0; i < pixels.length; i += 4)
    if (pixels[i] > 200 && pixels[i + 1] > 200 && pixels[i + 2] > 200) white++;
  return white > 20;
}
const styled = completion();
check(
  wasm.mln_map_set_style_json(
    map,
    text(JSON.stringify(style)),
    styled.pointer,
    prepare(),
  ),
  "mln_map_set_style_json",
);

const demand = alloc(16);
view().setUint32(demand, 16, true);
const scratch = new OffscreenCanvas(SIZE, SIZE).getContext("2d", {
  willReadFrequently: true,
});
const batch = alloc(8);
const results = alloc(16);
const abandoned = alloc(16);
const failure = alloc(1024, 1);
const failureLength = alloc(8);
const wake = glue.mlnWebUpcallPointer("mln_wake_callback");
let frames = 0;

/** The message of a failed session. */
function failureOf(session) {
  check(
    wasm.mln_render_session_get_failure(
      session,
      failure,
      1024,
      failureLength,
      prepare(),
    ),
    "mln_render_session_get_failure",
  );
  const length = Math.min(view().getUint32(failureLength, true), 1023);
  return new TextDecoder().decode(
    new Uint8Array(wasm.memory.buffer, failure, length),
  );
}

/**
 * Attaches a session on a device of its own to a new OffscreenCanvas,
 * renders until the canvas shows the layer, and ends the session by `end`:
 * "detach" detaches and then releases it, and "abandon" abandons and then
 * releases it, as a binding's finalizer does.
 */
async function show(label, end) {
  const canvas = new OffscreenCanvas(SIZE, SIZE);
  const handle = glue.mlnWebObjectInsert(canvas);
  const target = alloc(64);
  view().setUint32(target, 64, true);
  view().setUint32(target + 4, 17, true); // MLN_RENDER_TARGET_KIND_WEB_CANVAS
  view().setUint32(target + 8, SIZE, true);
  view().setUint32(target + 12, SIZE, true);
  view().setUint32(target + 16, handle, true);

  let session = 0n;
  let released = false;
  const demandFrame = () => {
    if (!released)
      check(
        wasm.mln_render_session_demand_frame(session, demand, prepare()),
        `${label}: demand`,
      );
  };
  // What the last frame showed. A map that is done drawing renders no more
  // frames, so a timer, not a frame, fails the session.
  let seen = "no frame";
  const outcome = new Promise(
    (resolve, reject) => (settled = { resolve, reject }),
  );
  const timer = setTimeout(
    () => settled.reject(new Error(`${label}: after 60 s, ${seen}`)),
    60000,
  );
  outcome.finally(() => clearTimeout(timer)).catch(() => {});
  const attach = alloc(96);
  view().setUint32(attach, 96, true);
  // MLN_RENDER_DRIVER_CALLER_GRAPHICS_THREAD or MLN_RENDER_DRIVER_CORE_WORKER.
  view().setUint32(attach + 4, driver === "caller" ? 2 : 1, true);
  // The frame wake runs in the task that rendered, while the canvas still has
  // the frame.
  view().setUint32(attach + 16, wake, true);
  view().setUint32(
    attach + 20,
    callback(() => {
      if (released) return;
      view().setBigUint64(batch, 0n, true);
      view().setUint32(results, 16, true);
      check(
        wasm.mln_render_session_drain_frame_results(
          session,
          batch,
          results,
          prepare(),
        ),
        `${label}: drain`,
      );
      const count = view().getUint32(results + 12, true);
      const stride = view().getUint32(results + 4, true);
      const first = view().getUint32(results + 8, true);
      let rendered = false;
      let failed = false;
      for (let i = 0; i < count; i++) {
        const disposition = view().getUint32(first + i * stride + 4, true);
        rendered ||= disposition === 0; // MLN_RENDER_RESULT_RENDERED
        failed ||= disposition === 4; // MLN_RENDER_RESULT_FAILED
      }
      wasm.mln_render_frame_batch_release(view().getBigUint64(batch, true));
      if (failed)
        settled.reject(new Error(`${label} failed: ${failureOf(session)}`));
      if (!rendered) return;
      frames++;
      scratch.clearRect(0, 0, SIZE, SIZE);
      scratch.drawImage(canvas, 0, 0);
      const [r, g, b] = scratch.getImageData(SIZE / 2, SIZE / 2, 1, 1).data;
      const labelled = showsLabel();
      if (b > 200 && r < 50 && labelled) settled.resolve();
      seen = `the center ${[r, g, b]}, ${labelled ? "with" : "without"} the label`;
    }),
    true,
  );
  view().setUint32(attach + 40, wake, true);
  view().setUint32(attach + 44, callback(demandFrame), true);
  if (driver === "caller") {
    // The driver-work wake can run inside a library call, so the service runs
    // in a microtask of its own.
    let queued = false;
    view().setUint32(attach + 64, wake, true);
    view().setUint32(
      attach + 68,
      callback(() => {
        if (queued) return;
        queued = true;
        queueMicrotask(() => {
          queued = false;
          if (!released)
            check(
              wasm.mln_render_session_service_driver_work(session, prepare()),
              `${label}: service`,
            );
        });
      }),
      true,
    );
  }
  const attached = completion();
  out = alloc(8);
  check(
    wasm.mln_map_attach(
      map,
      target,
      0n,
      attach,
      out,
      attached.pointer,
      prepare(),
    ),
    `${label}: mln_map_attach`,
  );
  session = view().getBigUint64(out, true);
  check(await attached.done, `${label}: the attach`);
  log(label, "attached");
  check(await styled.done, "the style");
  demandFrame();
  await outcome;
  log(label, "shown; ending it with", end);

  if (end === "detach") {
    const detached = completion();
    check(
      wasm.mln_render_session_detach(session, detached.pointer, prepare()),
      `${label}: mln_render_session_detach`,
    );
    check(await detached.done, `${label}: the detach`);
  } else {
    view().setUint32(abandoned, 16, true);
    check(
      wasm.mln_render_session_abandon(session, abandoned, prepare()),
      `${label}: mln_render_session_abandon`,
    );
  }
  const release = completion();
  check(
    wasm.mln_render_session_release(session, release.pointer, prepare()),
    `${label}: mln_render_session_release`,
  );
  check(await release.done, `${label}: the release`);
  released = true;
  wasm.mln_web_object_release(handle);
}

// Each session asks the browser for a device of its own, which must render
// after the sessions before it ended either way.
/**
 * Wraps a host WebGL2RenderingContext, attaches a borrowed WebGLTexture ring
 * (with depth textures and QueueOrder sync), dirties host GL state before each
 * service/frame, checks that the map renders into the borrowed texture without
 * clearing the host canvas's default framebuffer, and replaces the ring once.
 */
async function showBorrowedWebGl() {
  const canvas = new OffscreenCanvas(SIZE, SIZE);
  const gl = canvas.getContext("webgl2", {
    alpha: true,
    premultipliedAlpha: true,
    preserveDrawingBuffer: true,
  });
  if (!gl) throw new Error("borrowed WebGL: no webgl2 context");

  // Paint the host canvas's default framebuffer pure green so we can verify
  // mln-rs never clobbers FBO 0.
  gl.bindFramebuffer(gl.FRAMEBUFFER, null);
  gl.viewport(0, 0, SIZE, SIZE);
  gl.clearColor(0, 1, 0, 1);
  gl.clear(gl.COLOR_BUFFER_BIT);

  // Cover both paths across the driver matrix: `caller` uses QueueOrder with
  // host-provided depth textures (matching maplibre-compose/Skiko), and `core`
  // uses CpuComplete with a color-only ring (target-owned depth texture).
  const withHostDepth = driver === "caller";
  const expectedSyncKind = withHostDepth ? 2 : 0; // QueueOrder vs CpuComplete
  const producerSyncFlag = withHostDepth ? 1 << 2 : 1 << 0;

  const makeRing = () => {
    const colors = [];
    const depths = [];
    for (let i = 0; i < 2; i++) {
      const color = gl.createTexture();
      gl.bindTexture(gl.TEXTURE_2D, color);
      gl.texStorage2D(gl.TEXTURE_2D, 1, gl.RGBA8, SIZE, SIZE);
      colors.push(color);

      if (withHostDepth) {
        const depth = gl.createTexture();
        gl.bindTexture(gl.TEXTURE_2D, depth);
        gl.texStorage2D(gl.TEXTURE_2D, 1, gl.DEPTH24_STENCIL8, SIZE, SIZE);
        depths.push(depth);
      }
    }
    gl.bindTexture(gl.TEXTURE_2D, null);
    return { colors, depths };
  };

  // A dummy PBO and FBO to dirty host WebGL2 state like Skiko does.
  const pbo = gl.createBuffer();
  gl.bindBuffer(gl.PIXEL_UNPACK_BUFFER, pbo);
  gl.bufferData(gl.PIXEL_UNPACK_BUFFER, 64, gl.STATIC_DRAW);
  gl.bindBuffer(gl.PIXEL_UNPACK_BUFFER, null);
  const readFbo = gl.createFramebuffer();
  const dirtyHostState = () => {
    gl.bindBuffer(gl.PIXEL_UNPACK_BUFFER, pbo);
    gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, 1);
    gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, 1);
    gl.pixelStorei(gl.UNPACK_ROW_LENGTH, 17);
    gl.enable(gl.POLYGON_OFFSET_FILL);
    gl.bindFramebuffer(gl.FRAMEBUFFER, readFbo);
  };

  const contextHandle = glue.mlnWebObjectInsert(gl);
  const contextDesc = alloc(24);
  view().setUint32(contextDesc, 3, true); // MLN_OPEN_GL_CONTEXT_PLATFORM_WEB_GL
  view().setUint32(contextDesc + 4, contextHandle, true);
  out = alloc(8);
  check(
    wasm.mln_gpu_device_wrap_open_gl(contextDesc, out, prepare()),
    "borrowed WebGL: wrap",
  );
  const device = view().getBigUint64(out, true);
  wasm.mln_web_object_release(contextHandle);

  const caps = alloc(28);
  view().setUint32(caps, 28, true);
  check(
    wasm.mln_gpu_device_get_capabilities(device, caps, prepare()),
    "borrowed WebGL: capabilities",
  );
  const targetKinds = view().getUint32(caps + 8, true);
  const syncKinds = view().getUint32(caps + 16, true);
  const depthFormats = view().getUint32(caps + 20, true);
  if ((targetKinds & (1 << 19)) === 0)
    throw new Error(`borrowed WebGL: missing target kind (${targetKinds})`);
  if ((syncKinds & (1 << 2)) === 0)
    throw new Error(`borrowed WebGL: missing QueueOrder sync (${syncKinds})`);
  if (depthFormats === 0)
    throw new Error("borrowed WebGL: missing depth formats");

  const makeTarget = (ring) => {
    const colorHandles = ring.colors.map((t) => glue.mlnWebObjectInsert(t));
    const depthHandles = ring.depths.map((t) => glue.mlnWebObjectInsert(t));
    const colorArray = alloc(colorHandles.length * 4, 4);
    const depthArray = depthHandles.length
      ? alloc(depthHandles.length * 4, 4)
      : 0;
    colorHandles.forEach((h, i) =>
      view().setUint32(colorArray + i * 4, h, true),
    );
    depthHandles.forEach((h, i) =>
      view().setUint32(depthArray + i * 4, h, true),
    );
    const target = alloc(64);
    view().setUint32(target, 64, true);
    view().setUint32(target + 4, 20, true); // MLN_RENDER_TARGET_KIND_WEB_GL_BORROWED_TEXTURES
    view().setUint32(target + 8, SIZE, true);
    view().setUint32(target + 12, SIZE, true);
    view().setUint32(target + 16, SIZE, true);
    view().setUint32(target + 20, SIZE, true);
    view().setUint32(target + 24, colorArray, true);
    view().setUint32(target + 28, colorHandles.length, true);
    view().setUint32(target + 32, depthArray, true);
    view().setUint32(target + 36, depthHandles.length, true);
    return { target, handles: [...colorHandles, ...depthHandles] };
  };

  let activeRing = makeRing();
  const initialTarget = makeTarget(activeRing);

  let session = 0n;
  let released = false;
  let swapping = false;
  let replaced = false;
  let seen = "no borrowed frame";
  const outcome = new Promise(
    (resolve, reject) => (settled = { resolve, reject }),
  );
  const timer = setTimeout(
    () => settled.reject(new Error(`borrowed WebGL: after 60 s, ${seen}`)),
    60000,
  );
  outcome.finally(() => clearTimeout(timer)).catch(() => {});

  const demandFrame = () => {
    if (!released) {
      dirtyHostState();
      check(
        wasm.mln_render_session_demand_frame(session, demand, prepare()),
        "borrowed WebGL: demand",
      );
    }
  };

  const syncBuf = alloc(24);
  const frameInfo = alloc(40);
  const acquiredOut = alloc(8);
  const pixels = new Uint8Array(SIZE * SIZE * 4);
  const hostPixel = new Uint8Array(4);

  const attach = alloc(96);
  view().setUint32(attach, 96, true);
  view().setUint32(attach + 4, driver === "caller" ? 2 : 1, true);
  view().setUint32(attach + 8, producerSyncFlag, true);
  view().setUint32(attach + 16, wake, true);
  view().setUint32(
    attach + 20,
    callback(() => {
      if (released) return;
      view().setBigUint64(batch, 0n, true);
      view().setUint32(results, 16, true);
      check(
        wasm.mln_render_session_drain_frame_results(
          session,
          batch,
          results,
          prepare(),
        ),
        "borrowed WebGL: drain",
      );
      const count = view().getUint32(results + 12, true);
      const stride = view().getUint32(results + 4, true);
      const first = view().getUint32(results + 8, true);
      let rendered = false;
      let failed = false;
      for (let i = 0; i < count; i++) {
        const disposition = view().getUint32(first + i * stride + 4, true);
        rendered ||= disposition === 0;
        failed ||= disposition === 4;
      }
      wasm.mln_render_frame_batch_release(view().getBigUint64(batch, true));
      if (failed)
        settled.reject(
          new Error(`borrowed WebGL failed: ${failureOf(session)}`),
        );
      if (!rendered) return;

      view().setBigUint64(acquiredOut, 0n, true);
      check(
        wasm.mln_render_session_acquire_frame(session, acquiredOut, prepare()),
        "borrowed WebGL: acquire",
      );
      const frame = view().getBigUint64(acquiredOut, true);
      if (frame === 0n) return;

      view().setUint32(syncBuf, 24, true);
      check(
        wasm.mln_acquired_frame_get_producer_sync(frame, syncBuf, prepare()),
        "borrowed WebGL: producer sync",
      );
      const producerSync = view().getUint32(syncBuf + 4, true);
      if (producerSync !== expectedSyncKind)
        throw new Error(
          `expected sync ${expectedSyncKind}, got ${producerSync}`,
        );

      view().setUint32(frameInfo, 40, true);
      check(
        wasm.mln_acquired_frame_get_web_gl_texture(frame, frameInfo, prepare()),
        "borrowed WebGL: get texture",
      );
      const slot = view().getUint32(frameInfo + 24, true);
      const texHandle = view().getUint32(frameInfo + 28, true);
      const glTarget = view().getUint32(frameInfo + 32, true);
      const depthHandle = view().getUint32(frameInfo + 36, true);
      const colorTexture = glue.mlnWebObjectGet(texHandle);
      const depthTexture = depthHandle
        ? glue.mlnWebObjectGet(depthHandle)
        : null;
      if (glTarget !== gl.TEXTURE_2D)
        throw new Error(`unexpected target ${glTarget}`);
      if (!swapping) {
        if (colorTexture !== activeRing.colors[slot])
          throw new Error("color texture mismatch");
        if (withHostDepth) {
          if (depthTexture !== activeRing.depths[slot])
            throw new Error("depth texture mismatch");
        } else if (depthHandle !== 0) {
          throw new Error(`unexpected depth handle ${depthHandle}`);
        }
      }

      // Read back the borrowed texture through our own FBO.
      gl.bindBuffer(gl.PIXEL_PACK_BUFFER, null);
      gl.bindFramebuffer(gl.FRAMEBUFFER, readFbo);
      gl.framebufferTexture2D(
        gl.FRAMEBUFFER,
        gl.COLOR_ATTACHMENT0,
        gl.TEXTURE_2D,
        colorTexture,
        0,
      );
      gl.readPixels(0, 0, SIZE, SIZE, gl.RGBA, gl.UNSIGNED_BYTE, pixels);
      gl.framebufferTexture2D(
        gl.FRAMEBUFFER,
        gl.COLOR_ATTACHMENT0,
        gl.TEXTURE_2D,
        null,
        0,
      );

      // Verify host default framebuffer (FBO 0) stayed green.
      gl.bindFramebuffer(gl.FRAMEBUFFER, null);
      gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, hostPixel);
      if (hostPixel[0] !== 0 || hostPixel[1] !== 255 || hostPixel[2] !== 0)
        throw new Error(`host FBO 0 was clobbered: [${hostPixel}]`);

      view().setUint32(syncBuf, 24, true);
      view().setUint32(syncBuf + 4, expectedSyncKind, true);
      view().setBigUint64(syncBuf + 8, 0n, true);
      view().setBigUint64(syncBuf + 16, 0n, true);
      check(
        wasm.mln_acquired_frame_release(frame, syncBuf, prepare()),
        "borrowed WebGL: release frame",
      );

      frames++;
      const center = ((SIZE / 2) * SIZE + SIZE / 2) * 4;
      const [r, g, b] = [
        pixels[center],
        pixels[center + 1],
        pixels[center + 2],
      ];
      let white = 0;
      for (let i = 0; i < pixels.length; i += 4)
        if (pixels[i] > 200 && pixels[i + 1] > 200 && pixels[i + 2] > 200)
          white++;
      seen = `borrowed center ${[r, g, b]}, white=${white}, replaced=${replaced}`;
      if (b > 200 && r < 50 && white > 20) {
        if (!swapping && !replaced) {
          swapping = true;
          const nextRing = makeRing();
          const nextTarget = makeTarget(nextRing);
          const swapDone = completion();
          dirtyHostState();
          check(
            wasm.mln_render_session_set_target(
              session,
              nextTarget.target,
              swapDone.pointer,
              prepare(),
            ),
            "borrowed WebGL: set_target",
          );
          nextTarget.handles.forEach((h) => wasm.mln_web_object_release(h));
          swapDone.done
            .then((status) => {
              check(status, "borrowed WebGL: set_target completion");
              activeRing = nextRing;
              swapping = false;
              replaced = true;
              demandFrame();
            })
            .catch((error) => settled.reject(error));
        } else if (replaced && colorTexture === activeRing.colors[slot]) {
          settled.resolve();
        }
      }
    }),
    true,
  );
  view().setUint32(attach + 40, wake, true);
  view().setUint32(attach + 44, callback(demandFrame), true);
  if (driver === "caller") {
    let queued = false;
    view().setUint32(attach + 64, wake, true);
    view().setUint32(
      attach + 68,
      callback(() => {
        if (queued) return;
        queued = true;
        queueMicrotask(() => {
          queued = false;
          if (!released) {
            dirtyHostState();
            check(
              wasm.mln_render_session_service_driver_work(session, prepare()),
              "borrowed WebGL: service",
            );
          }
        });
      }),
      true,
    );
  }

  const attached = completion();
  out = alloc(8);
  dirtyHostState();
  check(
    wasm.mln_map_attach(
      map,
      initialTarget.target,
      device,
      attach,
      out,
      attached.pointer,
      prepare(),
    ),
    "borrowed WebGL: attach",
  );
  initialTarget.handles.forEach((h) => wasm.mln_web_object_release(h));
  session = view().getBigUint64(out, true);
  check(await attached.done, "borrowed WebGL: the attach");
  log("borrowed WebGL attached");
  check(await styled.done, "the style");
  demandFrame();
  await outcome;
  log("borrowed WebGL shown and replaced; detaching");

  const detached = completion();
  check(
    wasm.mln_render_session_detach(session, detached.pointer, prepare()),
    "borrowed WebGL: detach",
  );
  check(await detached.done, "borrowed WebGL: the detach");
  const release = completion();
  check(
    wasm.mln_render_session_release(session, release.pointer, prepare()),
    "borrowed WebGL: release",
  );
  check(await release.done, "borrowed WebGL: the release");
  released = true;
  wasm.mln_gpu_device_release(device);
}

/**
 * Registers an async `plugin_source.h` GeoJSON source and loads the separately
 * compiled WebAssembly test plugin (`/test-plugin.wasm`) into a custom
 * `mln_registry` via `MLN_PLUGIN_MODULE_KIND_WEB_MODULE` using the stock
 * `tile_worker.js`. Verifies invalid `WEB_MODULE` error handling, expression
 * evaluation (`test.double`, `test.config-tag`), projection propagation
 * (`test:dynamic-planar`), two-memory `GEOMETRY_TILES` layout & rendering
 * (`test.dynamic-layer` painting green over red), and clean teardown.
 */
async function showPluginSourceAndLayer() {
  const bytesView = (bytes) => {
    const data = alloc(bytes.length, 4);
    new Uint8Array(wasm.memory.buffer, data, bytes.length).set(bytes);
    const pointer = alloc(8, 4);
    view().setUint32(pointer, data, true);
    view().setUint32(pointer + 4, bytes.length, true);
    return { pointer, data, size: bytes.length };
  };
  const strView = (s) => bytesView(new TextEncoder().encode(s));
  const readDiagnostic = () => {
    const bytes = new Uint8Array(
      wasm.memory.buffer,
      diagnostic + 4,
      DIAGNOSTIC_SIZE - 4,
    );
    const nul = bytes.indexOf(0);
    return new TextDecoder().decode(
      nul === -1 ? bytes : bytes.subarray(0, nul),
    );
  };

  const pluginResponse = await fetch("/test-plugin.wasm");
  if (!pluginResponse.ok)
    throw new Error(
      `plugin: failed to fetch /test-plugin.wasm (${pluginResponse.status})`,
    );
  const pluginModule = await WebAssembly.compileStreaming(pluginResponse);

  const outHandle = alloc(8, 8);

  // Verify invalid `WEB_MODULE` inputs return clean diagnostic errors.
  {
    view().setBigUint64(outHandle, 0n, true);
    check(
      wasm.mln_registry_builder_create(outHandle, prepare()),
      "plugin error check: mln_registry_builder_create",
    );
    const errBuilder = view().getBigUint64(outHandle, true);
    try {
      const badObjStatus = glue.loadWebPlugin(
        glue,
        wasm,
        errBuilder,
        { notAModule: true },
        null,
        prepare(),
      );
      if (badObjStatus === 0)
        throw new Error("plugin: non-WebAssembly.Module unexpectedly loaded");
      if (!readDiagnostic())
        throw new Error(
          "plugin: non-WebAssembly.Module returned empty diagnostic",
        );

      const emptyModule = await WebAssembly.compile(
        new Uint8Array([0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00]),
      );
      const missingExportsStatus = glue.loadWebPlugin(
        glue,
        wasm,
        errBuilder,
        emptyModule,
        null,
        prepare(),
      );
      if (missingExportsStatus === 0)
        throw new Error("plugin: empty WebAssembly.Module unexpectedly loaded");
      if (!readDiagnostic())
        throw new Error(
          "plugin: empty WebAssembly.Module returned empty diagnostic",
        );

      const nullModDesc = alloc(32, 4);
      view().setUint32(nullModDesc + 0, 32, true);
      view().setUint32(nullModDesc + 4, 3, true); // MLN_PLUGIN_MODULE_KIND_WEB_MODULE
      view().setUint32(nullModDesc + 8, 0, true); // MLN_WEB_OBJECT_NULL
      const nullModStatus = wasm.mln_registry_builder_load_plugin(
        errBuilder,
        nullModDesc,
        prepare(),
      );
      if (nullModStatus === 0)
        throw new Error("plugin: null web_module handle unexpectedly loaded");
    } finally {
      wasm.mln_registry_builder_release(errBuilder);
    }
  }

  // Plugin source: asynchronously delivers a GeoJSON feature for every requested tile.
  const tileGeoJson = strView(
    JSON.stringify({
      type: "FeatureCollection",
      features: [
        {
          type: "Feature",
          properties: {},
          geometry: { type: "Point", coordinates: [0, 0] },
        },
      ],
    }),
  );
  const tileResponse = alloc(40, 8);
  view().setUint32(tileResponse + 0, 40, true);
  view().setUint32(tileResponse + 4, 1, true); // MLN_PLUGIN_TILE_RESPONSE_GEOJSON
  view().setUint32(tileResponse + 8, tileGeoJson.data, true);
  view().setUint32(tileResponse + 12, tileGeoJson.size, true);

  let fetchCount = 0;
  let seenProjection = "";
  let sourceReleased = false;
  const sourceKey = callback((name, ...args) => {
    if (name === "mln_plugin_source_fetch_tile_callback") {
      const [info, request] = args;
      // wasm32 layout of mln_plugin_tile_fetch_info: projection_name @ 36.
      const projPtr = view().getUint32(info + 36, true);
      const projLen = view().getUint32(info + 40, true);
      if (projPtr !== 0 && projLen > 0) {
        seenProjection = new TextDecoder().decode(
          new Uint8Array(wasm.memory.buffer, projPtr, projLen),
        );
      }
      fetchCount++;
      queueMicrotask(() => {
        check(
          wasm.mln_tile_request_deliver(request, tileResponse, prepare()),
          "plugin source: deliver",
        );
      });
    } else if (name === "mln_user_data_release") {
      sourceReleased = true;
    }
  });

  const sourceName = strView("test.web-plugin-source");
  const sourceOpts = alloc(120, 8);
  view().setUint32(sourceOpts + 0, 120, true);
  view().setUint32(sourceOpts + 8, sourceName.data, true);
  view().setUint32(sourceOpts + 12, sourceName.size, true);
  view().setUint32(sourceOpts + 16, 1, true); // MLN_PLUGIN_SOURCE_KIND_GEOMETRY

  const sourceHandler = alloc(32, 8);
  view().setUint32(sourceHandler + 0, 32, true);
  view().setUint32(
    sourceHandler + 4,
    glue.mlnWebUpcallPointer("mln_plugin_source_fetch_tile_callback"),
    true,
  );
  view().setUint32(
    sourceHandler + 8,
    glue.mlnWebUpcallPointer("mln_plugin_source_cancel_tile_callback"),
    true,
  );
  view().setUint32(sourceHandler + 12, sourceKey, true);
  view().setUint32(
    sourceHandler + 16,
    glue.mlnWebUpcallPointer("mln_user_data_release"),
    true,
  );

  const pluginConfig = new TextEncoder().encode(
    JSON.stringify({ color: [0, 1, 0, 1], tag: "wasm-ok" }),
  );

  view().setBigUint64(outHandle, 0n, true);
  check(
    wasm.mln_registry_builder_create(outHandle, prepare()),
    "plugin: mln_registry_builder_create",
  );
  const builder = view().getBigUint64(outHandle, true);
  check(
    wasm.mln_registry_builder_register_builtins(builder, prepare()),
    "plugin: mln_registry_builder_register_builtins",
  );
  check(
    wasm.mln_registry_builder_register_source_type(
      builder,
      sourceOpts,
      sourceHandler,
      prepare(),
    ),
    "plugin: mln_registry_builder_register_source_type",
  );
  check(
    glue.loadWebPlugin(
      glue,
      wasm,
      builder,
      pluginModule,
      pluginConfig,
      prepare(),
    ),
    "plugin: mln_registry_builder_load_plugin",
  );

  view().setBigUint64(outHandle, 0n, true);
  check(
    wasm.mln_registry_builder_build(builder, outHandle, prepare()),
    "plugin: mln_registry_builder_build",
  );
  const registry = view().getBigUint64(outHandle, true);
  wasm.mln_registry_builder_release(builder);

  // Verify expression plugins and config propagation via standalone expression evaluation.
  const evalExpr = (exprJson) => {
    // wasm32 layout of mln_style_expression_options (size 32, align 8):
    // size @ 0, fields @ 4, expected_type @ 8, registry @ 24.
    const exprOpts = alloc(32, 8);
    view().setUint32(exprOpts + 0, 32, true);
    view().setUint32(exprOpts + 4, 1 << 1, true); // MLN_STYLE_EXPRESSION_OPTION_REGISTRY
    view().setBigUint64(exprOpts + 24, registry, true);
    view().setBigUint64(outHandle, 0n, true);
    check(
      wasm.mln_style_expression_create(
        text(exprJson),
        exprOpts,
        outHandle,
        prepare(),
      ),
      `plugin expr create (${exprJson})`,
    );
    const expr = view().getBigUint64(outHandle, true);
    try {
      const outBuf = alloc(256, 1);
      const outLen = alloc(4, 4);
      check(
        wasm.mln_style_expression_evaluate(
          expr,
          0,
          outBuf,
          256,
          outLen,
          prepare(),
        ),
        `plugin expr evaluate (${exprJson})`,
      );
      const len = view().getUint32(outLen, true);
      return JSON.parse(
        new TextDecoder().decode(
          new Uint8Array(wasm.memory.buffer, outBuf, len),
        ),
      );
    } finally {
      wasm.mln_style_expression_release(expr);
    }
  };

  const doubled = evalExpr('["test.double", 21]');
  if (doubled !== 42)
    throw new Error(
      `plugin expr test.double(21) returned ${JSON.stringify(doubled)}, expected 42`,
    );
  const configTag = evalExpr('["test.config-tag"]');
  if (configTag !== "wasm-ok")
    throw new Error(
      `plugin expr test.config-tag() returned ${JSON.stringify(configTag)}, expected "wasm-ok"`,
    );
  log("plugin expressions evaluated", { doubled, configTag });

  const runtimeOpts = alloc(MLN_RUNTIME_OPTIONS_SIZE, 8);
  view().setUint32(runtimeOpts + 0, MLN_RUNTIME_OPTIONS_SIZE, true);
  view().setBigUint64(
    runtimeOpts + MLN_RUNTIME_OPTIONS_REGISTRY_OFFSET,
    registry,
    true,
  );
  view().setBigUint64(outHandle, 0n, true);
  check(
    wasm.mln_runtime_create(runtimeOpts, outHandle, prepare()),
    "plugin: mln_runtime_create",
  );
  const pluginRuntime = view().getBigUint64(outHandle, true);
  wasm.mln_registry_release(registry);

  const mapCreated = completion();
  view().setBigUint64(outHandle, 0n, true);
  check(
    wasm.mln_runtime_create_map(
      pluginRuntime,
      options,
      outHandle,
      mapCreated.pointer,
      prepare(),
    ),
    "plugin: mln_runtime_create_map",
  );
  const pluginMap = view().getBigUint64(outHandle, true);
  check(await mapCreated.done, "plugin: the map");

  const pluginStyle = {
    version: 8,
    projection: { type: "test:dynamic-planar" },
    sources: {
      "plugin-src": { type: "test.web-plugin-source" },
    },
    layers: [
      {
        id: "bg",
        type: "background",
        paint: {
          "background-color": [
            "case",
            ["==", ["test.config-tag"], "wasm-ok"],
            "#ff0000",
            "#0000ff",
          ],
          "background-opacity": ["test.double", 0.5],
        },
      },
      {
        id: "plugin-quad",
        type: "test.dynamic-layer",
        source: "plugin-src",
      },
    ],
  };
  const pluginStyled = completion();
  check(
    wasm.mln_map_set_style_json(
      pluginMap,
      text(JSON.stringify(pluginStyle)),
      pluginStyled.pointer,
      prepare(),
    ),
    "plugin: mln_map_set_style_json",
  );

  const canvas = new OffscreenCanvas(SIZE, SIZE);
  const handle = glue.mlnWebObjectInsert(canvas);
  const target = alloc(64);
  view().setUint32(target, 64, true);
  view().setUint32(target + 4, 17, true); // MLN_RENDER_TARGET_KIND_WEB_CANVAS
  view().setUint32(target + 8, SIZE, true);
  view().setUint32(target + 12, SIZE, true);
  view().setUint32(target + 16, handle, true);

  let session = 0n;
  let released = false;
  let seen = "no plugin frame";
  const outcome = new Promise(
    (resolve, reject) => (settled = { resolve, reject }),
  );
  const timer = setTimeout(
    () => settled.reject(new Error(`plugin: after 60 s, ${seen}`)),
    60000,
  );
  outcome.finally(() => clearTimeout(timer)).catch(() => {});

  const demandFrame = () => {
    if (!released)
      check(
        wasm.mln_render_session_demand_frame(session, demand, prepare()),
        "plugin: demand",
      );
  };

  const attach = alloc(96);
  view().setUint32(attach, 96, true);
  view().setUint32(attach + 4, driver === "caller" ? 2 : 1, true);
  view().setUint32(attach + 16, wake, true);
  view().setUint32(
    attach + 20,
    callback(() => {
      if (released) return;
      view().setBigUint64(batch, 0n, true);
      view().setUint32(results, 16, true);
      check(
        wasm.mln_render_session_drain_frame_results(
          session,
          batch,
          results,
          prepare(),
        ),
        "plugin: drain",
      );
      const count = view().getUint32(results + 12, true);
      const stride = view().getUint32(results + 4, true);
      const first = view().getUint32(results + 8, true);
      let rendered = false;
      let failed = false;
      for (let i = 0; i < count; i++) {
        const disposition = view().getUint32(first + i * stride + 4, true);
        rendered ||= disposition === 0;
        failed ||= disposition === 4;
      }
      wasm.mln_render_frame_batch_release(view().getBigUint64(batch, true));
      if (failed)
        settled.reject(new Error(`plugin failed: ${failureOf(session)}`));
      if (!rendered) return;
      frames++;
      scratch.clearRect(0, 0, SIZE, SIZE);
      scratch.drawImage(canvas, 0, 0);
      const [r, g, b] = scratch.getImageData(SIZE / 2, SIZE / 2, 1, 1).data;
      seen = `plugin center ${[r, g, b]}, fetches=${fetchCount}, projection=${seenProjection}`;
      if (
        g > 200 &&
        r < 50 &&
        b < 50 &&
        fetchCount > 0 &&
        seenProjection === "test:dynamic-planar"
      )
        settled.resolve();
    }),
    true,
  );
  view().setUint32(attach + 40, wake, true);
  view().setUint32(attach + 44, callback(demandFrame), true);
  if (driver === "caller") {
    let queued = false;
    view().setUint32(attach + 64, wake, true);
    view().setUint32(
      attach + 68,
      callback(() => {
        if (queued) return;
        queued = true;
        queueMicrotask(() => {
          queued = false;
          if (!released)
            check(
              wasm.mln_render_session_service_driver_work(session, prepare()),
              "plugin: service",
            );
        });
      }),
      true,
    );
  }

  const attached = completion();
  view().setBigUint64(outHandle, 0n, true);
  check(
    wasm.mln_map_attach(
      pluginMap,
      target,
      0n,
      attach,
      outHandle,
      attached.pointer,
      prepare(),
    ),
    "plugin: mln_map_attach",
  );
  session = view().getBigUint64(outHandle, true);
  check(await attached.done, "plugin: the attach");
  check(await pluginStyled.done, "plugin: the style");
  demandFrame();
  await outcome;
  log("plugin source + wasm dynamic layer rendered", seen);

  const detached = completion();
  check(
    wasm.mln_render_session_detach(session, detached.pointer, prepare()),
    "plugin: detach",
  );
  check(await detached.done, "plugin: the detach");
  const sessionRel = completion();
  check(
    wasm.mln_render_session_release(session, sessionRel.pointer, prepare()),
    "plugin: session release",
  );
  check(await sessionRel.done, "plugin: the session release");
  released = true;
  wasm.mln_web_object_release(handle);

  const mapRel = completion();
  check(
    wasm.mln_map_release(pluginMap, mapRel.pointer, prepare()),
    "plugin: map release",
  );
  check(await mapRel.done, "plugin: the map release");

  const rtRel = completion();
  check(
    wasm.mln_runtime_release(pluginRuntime, rtRel.pointer, prepare()),
    "plugin: runtime release",
  );
  check(await rtRel.done, "plugin: the runtime release");

  if (!sourceReleased)
    throw new Error("plugin source release_user_data did not run on teardown");
}

try {
  await show("the first session", "detach");
  await show("the second session", "abandon");
  await show("the third session", "detach");
  if (params.get("backend") === "gl") await showBorrowedWebGl();
  await showPluginSourceAndLayer();
  postMessage({
    ok: true,
    backend: params.get("backend"),
    sessions: params.get("backend") === "gl" ? 5 : 4,
    frames,
    spawned,
  });
} catch (error) {
  postMessage({ ok: false, error: String(error), frames, spawned });
}
