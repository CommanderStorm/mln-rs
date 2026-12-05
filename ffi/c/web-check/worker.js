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

// Counts the tile workers' Web Workers that the library starts and terminates.
let spawned = 0;
let terminated = 0;
const NativeWorker = globalThis.Worker;
globalThis.Worker = class extends NativeWorker {
  constructor(...args) {
    super(...args);
    spawned++;
  }
  terminate() {
    terminated++;
    super.terminate();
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
 * Registers an async `plugin_source.h` GeoJSON source and a `GEOMETRY_TILES`
 * `plugin_layer.h` layer into a custom `mln_registry`, configures a custom
 * tile worker (`plugin_tile_worker.js`) passing a matching `mln_registry` to
 * `mlnWebServeTileWorker(port, registry)`, renders a map until the plugin
 * layer paints green over a red background, and verifies clean teardown.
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

  // Switch tile workers to the custom script that registers the plugin layer.
  const pluginWorkerUrl = new URL(
    `./plugin_tile_worker.js?pkg=${encodeURIComponent(pkg)}`,
    import.meta.url,
  );
  glue.mlnWebConfigureTileWorkers(
    1,
    () => new Worker(pluginWorkerUrl, { type: "module" }),
  );

  // Create a minimal shader program with both WGSL (WebGPU) and GLSL ES (WebGL2).
  const attrName = strView("pos");
  const attrDesc = alloc(28, 4);
  view().setUint32(attrDesc + 0, 28, true);
  view().setUint32(attrDesc + 4, attrName.data, true);
  view().setUint32(attrDesc + 8, attrName.size, true);
  view().setUint32(attrDesc + 12, 25, true); // MLN_PLUGIN_ATTRIBUTE_FLOAT2
  view().setUint32(attrDesc + 16, 0, true); // MLN_PLUGIN_VARIANTS_ALL

  const wgslVert = strView(
    "struct VertexOutput { @builtin(position) position: vec4<f32> };\n" +
      "@vertex fn main(in: VertexInput) -> VertexOutput {\n" +
      "  var out: VertexOutput;\n" +
      "  out.position = vec4<f32>(in.pos, 0.0, 1.0);\n" +
      "  return out;\n" +
      "}\n",
  );
  const wgslFrag = strView(
    "@fragment fn main() -> @location(0) vec4<f32> {\n" +
      "  return vec4<f32>(0.0, 1.0, 0.0, 1.0);\n" +
      "}\n",
  );
  const wgslSource = alloc(28, 4);
  view().setUint32(wgslSource + 0, 28, true);
  view().setUint32(wgslSource + 4, wgslVert.data, true);
  view().setUint32(wgslSource + 8, wgslVert.size, true);
  view().setUint32(wgslSource + 12, wgslFrag.data, true);
  view().setUint32(wgslSource + 16, wgslFrag.size, true);

  const glslVert = strView(
    "void main() { gl_Position = vec4(a_pos, 0.0, 1.0); }\n",
  );
  const glslFrag = strView(
    "void main() { fragColor = vec4(0.0, 1.0, 0.0, 1.0); }\n",
  );
  const glslEsSource = alloc(44, 4);
  view().setUint32(glslEsSource + 0, 44, true);
  view().setUint32(glslEsSource + 4, glslVert.data, true);
  view().setUint32(glslEsSource + 8, glslVert.size, true);
  view().setUint32(glslEsSource + 12, glslFrag.data, true);
  view().setUint32(glslEsSource + 16, glslFrag.size, true);

  const progName = strView("test_web_plugin_prog");
  const progDesc = alloc(80, 4);
  view().setUint32(progDesc + 0, 80, true);
  view().setUint32(progDesc + 4, progName.data, true);
  view().setUint32(progDesc + 8, progName.size, true);
  view().setUint32(progDesc + 28, 0, true); // MLN_PLUGIN_PROJECTION_MODE_NONE
  view().setUint32(progDesc + 32, attrDesc, true);
  view().setUint32(progDesc + 36, 1, true);
  view().setUint32(progDesc + 64, wgslSource, true);
  view().setUint32(progDesc + 76, glslEsSource, true);

  const outHandle = alloc(8, 8);
  check(
    wasm.mln_plugin_program_create(progDesc, outHandle, prepare()),
    "plugin: mln_plugin_program_create",
  );
  const program = view().getBigUint64(outHandle, true);

  // Reusable descriptors for creating meshes and pushing draws.
  const drawRange = alloc(20, 4);
  view().setUint32(drawRange + 0, 0, true);
  view().setUint32(drawRange + 4, 6, true);
  view().setInt32(drawRange + 8, 0, true);
  view().setUint32(drawRange + 12, 0, true);
  view().setUint32(drawRange + 16, 1, true);

  const vertAttr = alloc(16, 4);
  view().setUint32(vertAttr + 0, attrName.data, true);
  view().setUint32(vertAttr + 4, attrName.size, true);
  view().setUint32(vertAttr + 8, 25, true); // MLN_PLUGIN_ATTRIBUTE_FLOAT2
  view().setUint32(vertAttr + 12, 0, true); // offset

  const vertBinding = alloc(20, 4);
  view().setUint32(vertBinding + 4, 8, true); // stride
  view().setUint32(vertBinding + 8, 0, true); // first_vertex
  view().setUint32(vertBinding + 12, vertAttr, true);
  view().setUint32(vertBinding + 16, 1, true);

  const meshDesc = alloc(128, 8);
  view().setUint32(meshDesc + 0, 128, true);
  view().setBigUint64(meshDesc + 8, program, true);
  view().setUint32(meshDesc + 32, 1, true); // MLN_PLUGIN_COLOR_MODE_UNBLENDED
  view().setUint32(meshDesc + 80, 0, true); // MLN_PLUGIN_DRAW_MODE_TRIANGLES
  view().setUint32(meshDesc + 88, vertBinding, true);
  view().setUint32(meshDesc + 92, 1, true);
  view().setUint32(meshDesc + 96, 4, true); // vertex_count
  view().setUint32(meshDesc + 112, drawRange, true);
  view().setUint32(meshDesc + 116, 1, true);

  const drawOpts = alloc(32, 8);
  view().setUint32(drawOpts + 0, 32, true);
  view().setBigInt64(drawOpts + 8, 0n, true);
  view().setUint8(drawOpts + 16, 0); // opaque = false (translucent pass draws above background)
  view().setUint32(drawOpts + 20, 1, true); // MLN_PLUGIN_DEPTH_MODE_OFF

  const outMeshPtr = alloc(4, 4);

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
  let sourceReleased = false;
  const sourceKey = callback((name, ...args) => {
    if (name === "mln_plugin_source_fetch_tile_callback") {
      const [_info, request] = args;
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

  // Plugin layer: `build_tile_geometry` intentionally fails if invoked on the
  // map thread so the test verifies layout ran in `plugin_tile_worker.js`.
  const layerKey = callback((name, ...args) => {
    if (name === "mln_plugin_layer_create_instance_fn") {
      const [_evaluated, outInstance] = args;
      view().setUint32(outInstance, 1, true);
      return 0;
    } else if (name === "mln_plugin_layer_evaluate_fn") {
      const [_instance, _cx, outEval] = args;
      view().setUint32(outEval + 4, 2, true); // MLN_PLUGIN_RENDER_PASS_TRANSLUCENT
    } else if (name === "mln_plugin_layer_create_tile_resources_fn") {
      const [_instance, cx, prev, outTileRes] = args;
      if (prev !== 0) {
        view().setUint32(outTileRes, prev, true);
        return 0;
      }
      const tile = wasm.mln_plugin_tile_cx_tile(cx);
      const res = wasm.mln_plugin_tile_cx_resources(cx);
      const projVariant = wasm.mln_plugin_tile_cx_projection_variant(cx);
      const vb = wasm.mln_plugin_tile_geometry_vertices(tile, 0);
      const ib = wasm.mln_plugin_tile_geometry_indexes(tile, 0);
      if (vb === 0 || ib === 0) {
        if (vb !== 0) wasm.mln_plugin_vertex_buffer_release(vb);
        if (ib !== 0) wasm.mln_plugin_index_buffer_release(ib);
        view().setUint32(outTileRes, 0, true);
        return 0;
      }
      view().setUint32(vertBinding + 0, vb, true);
      view().setUint32(meshDesc + 16, projVariant, true);
      view().setUint32(meshDesc + 108, ib, true);
      view().setUint32(outMeshPtr, 0, true);
      const st = wasm.mln_plugin_resources_create_mesh(
        res,
        meshDesc,
        outMeshPtr,
      );
      wasm.mln_plugin_vertex_buffer_release(vb);
      wasm.mln_plugin_index_buffer_release(ib);
      if (st !== 0) return st;
      view().setUint32(outTileRes, view().getUint32(outMeshPtr, true), true);
      return 0;
    } else if (name === "mln_plugin_layer_destroy_tile_resources_fn") {
      const [tileRes] = args;
      if (tileRes !== 0) wasm.mln_plugin_mesh_release(tileRes);
    } else if (name === "mln_plugin_layer_prepare_fn") {
      const [_instance, cx, outDraws] = args;
      const count = wasm.mln_plugin_prepare_cx_tile_count(cx);
      const group = wasm.mln_plugin_draws_main(outDraws);
      for (let i = 0; i < count; i++) {
        const mesh = wasm.mln_plugin_prepare_cx_tile_resources(cx, i);
        if (mesh !== 0) {
          check(
            wasm.mln_plugin_draw_group_push(group, mesh, drawOpts, 0, 0),
            "plugin layer: draw_group_push",
          );
        }
      }
    } else if (name === "mln_plugin_layer_build_tile_geometry_fn") {
      throw new Error(
        "plugin layer build_tile_geometry ran on map thread instead of tile worker",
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
    vtable + 24,
    glue.mlnWebUpcallPointer("mln_plugin_layer_create_tile_resources_fn"),
    true,
  );
  view().setUint32(
    vtable + 28,
    glue.mlnWebUpcallPointer("mln_plugin_layer_destroy_tile_resources_fn"),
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

  const layerName = strView("test.web-plugin-layer");
  const layerDesc = alloc(48, 4);
  view().setUint32(layerDesc + 0, 48, true);
  view().setUint32(layerDesc + 4, layerName.data, true);
  view().setUint32(layerDesc + 8, layerName.size, true);
  view().setUint32(layerDesc + 12, 2, true); // MLN_PLUGIN_LAYER_INPUT_GEOMETRY_TILES
  view().setUint32(layerDesc + 16, 0, true); // MLN_PLUGIN_TILE_ORDER_BY_ID
  view().setUint32(layerDesc + 20, 0, true); // MLN_PLUGIN_TERRAIN_FLAT
  view().setUint8(layerDesc + 24, 0);
  view().setUint32(layerDesc + 36, vtable, true);
  view().setUint32(layerDesc + 40, layerKey, true);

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
    wasm.mln_registry_builder_register_layer_type(
      builder,
      layerDesc,
      prepare(),
    ),
    "plugin: mln_registry_builder_register_layer_type",
  );

  view().setBigUint64(outHandle, 0n, true);
  check(
    wasm.mln_registry_builder_build(builder, outHandle, prepare()),
    "plugin: mln_registry_builder_build",
  );
  const registry = view().getBigUint64(outHandle, true);
  wasm.mln_registry_builder_release(builder);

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
    sources: {
      "plugin-src": { type: "test.web-plugin-source" },
    },
    layers: [
      {
        id: "bg",
        type: "background",
        paint: { "background-color": "#ff0000" },
      },
      {
        id: "plugin-quad",
        type: "test.web-plugin-layer",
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
      seen = `plugin center ${[r, g, b]}, fetches=${fetchCount}`;
      if (g > 200 && r < 50 && b < 50 && fetchCount > 0) settled.resolve();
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
  log("plugin source + geometry layer rendered", seen);

  // Reconfiguring while a session is still connected retires the plugin pool
  // without killing its worker until the session disconnects.
  const terminatedBeforeRestore = terminated;
  const defaultWorkerUrl = new URL(`${pkg}/tile_worker.js`, import.meta.url);
  glue.mlnWebConfigureTileWorkers(
    undefined,
    () => new Worker(defaultWorkerUrl, { type: "module" }),
  );
  if (terminated !== terminatedBeforeRestore) {
    throw new Error(
      `reconfiguring while a session is connected terminated its worker early (${terminated} vs ${terminatedBeforeRestore})`,
    );
  }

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
  if (terminated !== terminatedBeforeRestore + 1) {
    throw new Error(
      `releasing the last session on a retired pool should terminate its worker (${terminated} vs ${terminatedBeforeRestore + 1})`,
    );
  }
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
  wasm.mln_plugin_program_release(program);

  if (!sourceReleased)
    throw new Error("plugin source release_user_data did not run on teardown");
}

/**
 * Registers a `FRAME` plugin layer using `Draws::lend` (`BEFORE_PASSES` +
 * `PASS`) on WebGL2 and verifies it on both a canvas target (`web_framebuffer
 * === 0`) and a borrowed WebGL2 texture ring (`web_framebuffer !== 0` matching
 * `FRAMEBUFFER_BINDING`), checking that temporary `mln_web_object` handles are
 * released automatically once `lend` returns.
 */
async function showWebGlLend() {
  const strView = (s) => {
    const bytes = new TextEncoder().encode(s);
    const data = alloc(bytes.length, 4);
    new Uint8Array(wasm.memory.buffer, data, bytes.length).set(bytes);
    return { data, size: bytes.length };
  };

  // Lazy-compiled WebGL2 fullscreen cyan triangle per context.
  const programs = new WeakMap();
  const drawCyan = (gl) => {
    let prog = programs.get(gl);
    if (!prog) {
      const compile = (type, src) => {
        const shader = gl.createShader(type);
        gl.shaderSource(shader, src);
        gl.compileShader(shader);
        if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS))
          throw new Error(`lend shader: ${gl.getShaderInfoLog(shader)}`);
        return shader;
      };
      const vs = compile(
        gl.VERTEX_SHADER,
        "#version 300 es\n" +
          "const vec2 P[3] = vec2[3](vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));\n" +
          "void main() { gl_Position = vec4(P[gl_VertexID], 0.0, 1.0); }\n",
      );
      const fs = compile(
        gl.FRAGMENT_SHADER,
        "#version 300 es\n" +
          "precision mediump float;\n" +
          "out vec4 outColor;\n" +
          "void main() { outColor = vec4(0.0, 1.0, 1.0, 1.0); }\n",
      );
      prog = gl.createProgram();
      gl.attachShader(prog, vs);
      gl.attachShader(prog, fs);
      gl.linkProgram(prog);
      if (!gl.getProgramParameter(prog, gl.LINK_STATUS))
        throw new Error(`lend link: ${gl.getProgramInfoLog(prog)}`);
      gl.deleteShader(vs);
      gl.deleteShader(fs);
      programs.set(gl, prog);
    }
    gl.disable(gl.DEPTH_TEST);
    gl.disable(gl.STENCIL_TEST);
    gl.disable(gl.CULL_FACE);
    gl.disable(gl.BLEND);
    gl.useProgram(prog);
    gl.drawArrays(gl.TRIANGLES, 0, 3);
  };

  let expectOffscreenFb = false;
  let expectedContext = null;
  let beforeCount = 0;
  let passCount = 0;
  let lastHandles = [];

  const layerKey = callback((name, ...args) => {
    if (name === "mln_plugin_layer_create_instance_fn") {
      const [_evaluated, outInstance] = args;
      view().setUint32(outInstance, 1, true);
      return 0;
    } else if (name === "mln_plugin_layer_evaluate_fn") {
      const [_instance, _cx, outEval] = args;
      view().setUint32(outEval + 4, 2, true); // MLN_PLUGIN_RENDER_PASS_TRANSLUCENT
    } else if (name === "mln_plugin_layer_prepare_fn") {
      const [_instance, _cx, outDraws] = args;
      check(
        wasm.mln_plugin_draws_lend(outDraws, 1),
        "webgl lend: BEFORE_PASSES",
      );
      check(wasm.mln_plugin_draws_lend(outDraws, 2), "webgl lend: PASS");
    } else if (name === "mln_plugin_layer_lend_fn") {
      const [_instance, paramsPtr] = args;
      const at = view().getUint32(paramsPtr + 4, true);
      const backend = view().getUint32(paramsPtr + 392, true);
      if (backend !== 3)
        throw new Error(`webgl lend: expected OPEN_GL (3), got ${backend}`);
      if (at === 1) {
        const ctxHandle = view().getUint32(paramsPtr + 396, true);
        if (ctxHandle === 0)
          throw new Error("webgl lend BEFORE_PASSES: web_context is 0");
        const gl = glue.mlnWebObjectGet(ctxHandle);
        if (!(gl instanceof WebGL2RenderingContext))
          throw new Error(
            "webgl lend BEFORE_PASSES: web_context is not a WebGL2RenderingContext",
          );
        if (expectedContext && gl !== expectedContext)
          throw new Error("webgl lend BEFORE_PASSES: web_context mismatch");
        lastHandles.push(ctxHandle);
        beforeCount++;
      } else if (at === 2) {
        const fbName = view().getUint32(paramsPtr + 400, true);
        const ctxHandle = view().getUint32(paramsPtr + 404, true);
        const fbHandle = view().getUint32(paramsPtr + 408, true);
        if (fbName !== 0)
          throw new Error(
            `webgl lend PASS: expected framebuffer 0, got ${fbName}`,
          );
        if (ctxHandle === 0)
          throw new Error("webgl lend PASS: web_context is 0");
        const gl = glue.mlnWebObjectGet(ctxHandle);
        if (!(gl instanceof WebGL2RenderingContext))
          throw new Error(
            "webgl lend PASS: web_context is not a WebGL2RenderingContext",
          );
        if (expectedContext && gl !== expectedContext)
          throw new Error("webgl lend PASS: web_context mismatch");
        if (expectOffscreenFb) {
          if (fbHandle === 0)
            throw new Error(
              "webgl lend PASS (borrowed): expected non-zero web_framebuffer",
            );
          const fb = glue.mlnWebObjectGet(fbHandle);
          if (!(fb instanceof WebGLFramebuffer))
            throw new Error(
              "webgl lend PASS (borrowed): web_framebuffer is not a WebGLFramebuffer",
            );
          if (gl.getParameter(gl.FRAMEBUFFER_BINDING) !== fb)
            throw new Error(
              "webgl lend PASS (borrowed): web_framebuffer does not match FRAMEBUFFER_BINDING",
            );
          lastHandles.push(ctxHandle, fbHandle);
        } else {
          if (fbHandle !== 0)
            throw new Error(
              `webgl lend PASS (canvas): expected web_framebuffer 0, got ${fbHandle}`,
            );
          if (gl.getParameter(gl.FRAMEBUFFER_BINDING) !== null)
            throw new Error(
              "webgl lend PASS (canvas): expected default framebuffer bound",
            );
          lastHandles.push(ctxHandle);
        }
        drawCyan(gl);
        passCount++;
      }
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
    vtable + 52,
    glue.mlnWebUpcallPointer("mln_plugin_layer_lend_fn"),
    true,
  );

  const layerName = strView("test.web-gl-lend");
  const layerDesc = alloc(48, 4);
  view().setUint32(layerDesc + 0, 48, true);
  view().setUint32(layerDesc + 4, layerName.data, true);
  view().setUint32(layerDesc + 8, layerName.size, true);
  view().setUint32(layerDesc + 12, 0, true); // MLN_PLUGIN_LAYER_INPUT_FRAME
  view().setUint32(layerDesc + 16, 0, true);
  view().setUint32(layerDesc + 20, 0, true);
  view().setUint8(layerDesc + 24, 0);
  view().setUint32(layerDesc + 36, vtable, true);
  view().setUint32(layerDesc + 40, layerKey, true);

  const outHandle = alloc(8, 8);
  check(
    wasm.mln_registry_builder_create(outHandle, prepare()),
    "webgl lend: registry_builder_create",
  );
  const builder = view().getBigUint64(outHandle, true);
  check(
    wasm.mln_registry_builder_register_builtins(builder, prepare()),
    "webgl lend: register_builtins",
  );
  check(
    wasm.mln_registry_builder_register_layer_type(
      builder,
      layerDesc,
      prepare(),
    ),
    "webgl lend: register_layer_type",
  );
  view().setBigUint64(outHandle, 0n, true);
  check(
    wasm.mln_registry_builder_build(builder, outHandle, prepare()),
    "webgl lend: registry_builder_build",
  );
  const registry = view().getBigUint64(outHandle, true);
  wasm.mln_registry_builder_release(builder);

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
    "webgl lend: runtime_create",
  );
  const lendRuntime = view().getBigUint64(outHandle, true);
  wasm.mln_registry_release(registry);

  const mapCreated = completion();
  view().setBigUint64(outHandle, 0n, true);
  check(
    wasm.mln_runtime_create_map(
      lendRuntime,
      options,
      outHandle,
      mapCreated.pointer,
      prepare(),
    ),
    "webgl lend: create_map",
  );
  const lendMap = view().getBigUint64(outHandle, true);
  check(await mapCreated.done, "webgl lend: the map");

  const lendStyle = {
    version: 8,
    sources: {},
    layers: [
      {
        id: "bg",
        type: "background",
        paint: { "background-color": "#ff0000" },
      },
      { id: "lend", type: "test.web-gl-lend" },
    ],
  };
  const lendStyled = completion();
  check(
    wasm.mln_map_set_style_json(
      lendMap,
      text(JSON.stringify(lendStyle)),
      lendStyled.pointer,
      prepare(),
    ),
    "webgl lend: set_style_json",
  );
  check(await lendStyled.done, "webgl lend: the style");

  // 1) Canvas target (`web_framebuffer === 0`).
  {
    expectOffscreenFb = false;
    expectedContext = null;
    beforeCount = 0;
    passCount = 0;
    lastHandles = [];

    const canvas = new OffscreenCanvas(SIZE, SIZE);
    const handle = glue.mlnWebObjectInsert(canvas);
    const target = alloc(64);
    view().setUint32(target, 64, true);
    view().setUint32(target + 4, 17, true); // MLN_RENDER_TARGET_KIND_WEB_CANVAS
    view().setUint32(target + 8, SIZE, true);
    view().setUint32(target + 12, SIZE, true);
    view().setUint32(target + 16, handle, true);

    let session = 0n;
    let done = false;
    let released = false;
    let seen = "no canvas lend frame";
    const outcome = new Promise(
      (resolve, reject) => (settled = { resolve, reject }),
    );
    const timer = setTimeout(
      () => settled.reject(new Error(`webgl lend canvas: after 60 s, ${seen}`)),
      60000,
    );
    outcome.finally(() => clearTimeout(timer)).catch(() => {});

    const demandFrame = () => {
      if (!done)
        check(
          wasm.mln_render_session_demand_frame(session, demand, prepare()),
          "webgl lend canvas: demand",
        );
    };
    const attach = alloc(96);
    view().setUint32(attach, 96, true);
    view().setUint32(attach + 4, driver === "caller" ? 2 : 1, true);
    view().setUint32(attach + 16, wake, true);
    view().setUint32(
      attach + 20,
      callback(() => {
        if (done) return;
        view().setBigUint64(batch, 0n, true);
        view().setUint32(results, 16, true);
        check(
          wasm.mln_render_session_drain_frame_results(
            session,
            batch,
            results,
            prepare(),
          ),
          "webgl lend canvas: drain",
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
            new Error(`webgl lend canvas failed: ${failureOf(session)}`),
          );
        if (!rendered) return;
        frames++;
        // Verify temporary handles lent to `lend` were released on return.
        for (const h of lastHandles) {
          if (glue.mlnWebObjectGet(h) !== undefined)
            throw new Error(`webgl lend canvas: handle ${h} leaked`);
        }
        scratch.clearRect(0, 0, SIZE, SIZE);
        scratch.drawImage(canvas, 0, 0);
        const [r, g, b] = scratch.getImageData(SIZE / 2, SIZE / 2, 1, 1).data;
        seen = `canvas lend center ${[r, g, b]}, before=${beforeCount}, pass=${passCount}`;
        if (r < 50 && g > 200 && b > 200 && beforeCount > 0 && passCount > 0)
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
                "webgl lend canvas: service",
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
        lendMap,
        target,
        0n,
        attach,
        outHandle,
        attached.pointer,
        prepare(),
      ),
      "webgl lend canvas: attach",
    );
    session = view().getBigUint64(outHandle, true);
    check(await attached.done, "webgl lend canvas: the attach");
    demandFrame();
    await outcome;
    done = true;
    log("webgl lend canvas rendered", seen);

    const detached = completion();
    check(
      wasm.mln_render_session_detach(session, detached.pointer, prepare()),
      "webgl lend canvas: detach",
    );
    check(await detached.done, "webgl lend canvas: the detach");
    const rel = completion();
    check(
      wasm.mln_render_session_release(session, rel.pointer, prepare()),
      "webgl lend canvas: release",
    );
    check(await rel.done, "webgl lend canvas: the release");
    released = true;
    wasm.mln_web_object_release(handle);
  }

  // 2) Borrowed WebGL2 texture ring (`web_framebuffer !== 0`).
  {
    const canvas = new OffscreenCanvas(SIZE, SIZE);
    const gl = canvas.getContext("webgl2", {
      alpha: true,
      premultipliedAlpha: true,
      preserveDrawingBuffer: true,
    });
    if (!gl) throw new Error("webgl lend borrowed: no webgl2 context");
    gl.bindFramebuffer(gl.FRAMEBUFFER, null);
    gl.viewport(0, 0, SIZE, SIZE);
    gl.clearColor(0, 1, 0, 1);
    gl.clear(gl.COLOR_BUFFER_BIT);

    expectOffscreenFb = true;
    expectedContext = gl;
    beforeCount = 0;
    passCount = 0;
    lastHandles = [];

    const colors = [];
    for (let i = 0; i < 2; i++) {
      const color = gl.createTexture();
      gl.bindTexture(gl.TEXTURE_2D, color);
      gl.texStorage2D(gl.TEXTURE_2D, 1, gl.RGBA8, SIZE, SIZE);
      colors.push(color);
    }
    gl.bindTexture(gl.TEXTURE_2D, null);
    const readFbo = gl.createFramebuffer();

    const contextHandle = glue.mlnWebObjectInsert(gl);
    const contextDesc = alloc(24);
    view().setUint32(contextDesc, 3, true); // MLN_OPEN_GL_CONTEXT_PLATFORM_WEB_GL
    view().setUint32(contextDesc + 4, contextHandle, true);
    view().setBigUint64(outHandle, 0n, true);
    check(
      wasm.mln_gpu_device_wrap_open_gl(contextDesc, outHandle, prepare()),
      "webgl lend borrowed: wrap",
    );
    const device = view().getBigUint64(outHandle, true);
    wasm.mln_web_object_release(contextHandle);

    const colorHandles = colors.map((t) => glue.mlnWebObjectInsert(t));
    const colorArray = alloc(colorHandles.length * 4, 4);
    colorHandles.forEach((h, i) =>
      view().setUint32(colorArray + i * 4, h, true),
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

    let session = 0n;
    let done = false;
    let released = false;
    let seen = "no borrowed lend frame";
    const outcome = new Promise(
      (resolve, reject) => (settled = { resolve, reject }),
    );
    const timer = setTimeout(
      () =>
        settled.reject(new Error(`webgl lend borrowed: after 60 s, ${seen}`)),
      60000,
    );
    outcome.finally(() => clearTimeout(timer)).catch(() => {});

    const syncBuf = alloc(24);
    const frameInfo = alloc(40);
    const acquiredOut = alloc(8);
    const pixel = new Uint8Array(4);
    const hostPixel = new Uint8Array(4);

    const demandFrame = () => {
      if (!done)
        check(
          wasm.mln_render_session_demand_frame(session, demand, prepare()),
          "webgl lend borrowed: demand",
        );
    };
    const attach = alloc(96);
    view().setUint32(attach, 96, true);
    view().setUint32(attach + 4, driver === "caller" ? 2 : 1, true);
    view().setUint32(attach + 8, 1 << 0, true); // CpuComplete
    view().setUint32(attach + 16, wake, true);
    view().setUint32(
      attach + 20,
      callback(() => {
        if (done) return;
        view().setBigUint64(batch, 0n, true);
        view().setUint32(results, 16, true);
        check(
          wasm.mln_render_session_drain_frame_results(
            session,
            batch,
            results,
            prepare(),
          ),
          "webgl lend borrowed: drain",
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
            new Error(`webgl lend borrowed failed: ${failureOf(session)}`),
          );
        if (!rendered) return;
        for (const h of lastHandles) {
          if (glue.mlnWebObjectGet(h) !== undefined)
            throw new Error(`webgl lend borrowed: handle ${h} leaked`);
        }

        view().setBigUint64(acquiredOut, 0n, true);
        check(
          wasm.mln_render_session_acquire_frame(
            session,
            acquiredOut,
            prepare(),
          ),
          "webgl lend borrowed: acquire",
        );
        const frame = view().getBigUint64(acquiredOut, true);
        if (frame === 0n) return;

        view().setUint32(frameInfo, 40, true);
        check(
          wasm.mln_acquired_frame_get_web_gl_texture(
            frame,
            frameInfo,
            prepare(),
          ),
          "webgl lend borrowed: get texture",
        );
        const colorTexture = glue.mlnWebObjectGet(
          view().getUint32(frameInfo + 28, true),
        );
        gl.bindFramebuffer(gl.FRAMEBUFFER, readFbo);
        gl.framebufferTexture2D(
          gl.FRAMEBUFFER,
          gl.COLOR_ATTACHMENT0,
          gl.TEXTURE_2D,
          colorTexture,
          0,
        );
        gl.readPixels(
          SIZE / 2,
          SIZE / 2,
          1,
          1,
          gl.RGBA,
          gl.UNSIGNED_BYTE,
          pixel,
        );
        gl.framebufferTexture2D(
          gl.FRAMEBUFFER,
          gl.COLOR_ATTACHMENT0,
          gl.TEXTURE_2D,
          null,
          0,
        );
        gl.bindFramebuffer(gl.FRAMEBUFFER, null);
        gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, hostPixel);
        if (hostPixel[0] !== 0 || hostPixel[1] !== 255 || hostPixel[2] !== 0)
          throw new Error(
            `webgl lend borrowed clobbered FBO 0: [${hostPixel}]`,
          );

        view().setUint32(syncBuf, 24, true);
        view().setUint32(syncBuf + 4, 0, true); // CpuComplete
        view().setBigUint64(syncBuf + 8, 0n, true);
        view().setBigUint64(syncBuf + 16, 0n, true);
        check(
          wasm.mln_acquired_frame_release(frame, syncBuf, prepare()),
          "webgl lend borrowed: release frame",
        );

        frames++;
        seen = `borrowed lend center ${[pixel[0], pixel[1], pixel[2]]}, before=${beforeCount}, pass=${passCount}`;
        if (
          pixel[0] < 50 &&
          pixel[1] > 200 &&
          pixel[2] > 200 &&
          beforeCount > 0 &&
          passCount > 0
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
                "webgl lend borrowed: service",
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
        lendMap,
        target,
        device,
        attach,
        outHandle,
        attached.pointer,
        prepare(),
      ),
      "webgl lend borrowed: attach",
    );
    colorHandles.forEach((h) => wasm.mln_web_object_release(h));
    session = view().getBigUint64(outHandle, true);
    check(await attached.done, "webgl lend borrowed: the attach");
    demandFrame();
    await outcome;
    done = true;
    log("webgl lend borrowed rendered", seen);

    const detached = completion();
    check(
      wasm.mln_render_session_detach(session, detached.pointer, prepare()),
      "webgl lend borrowed: detach",
    );
    check(await detached.done, "webgl lend borrowed: the detach");
    const rel = completion();
    check(
      wasm.mln_render_session_release(session, rel.pointer, prepare()),
      "webgl lend borrowed: release",
    );
    check(await rel.done, "webgl lend borrowed: the release");
    released = true;
    wasm.mln_gpu_device_release(device);
  }

  const mapRel = completion();
  check(
    wasm.mln_map_release(lendMap, mapRel.pointer, prepare()),
    "webgl lend: map release",
  );
  check(await mapRel.done, "webgl lend: the map release");

  const rtRel = completion();
  check(
    wasm.mln_runtime_release(lendRuntime, rtRel.pointer, prepare()),
    "webgl lend: runtime release",
  );
  check(await rtRel.done, "webgl lend: the runtime release");
}

try {
  await show("the first session", "detach");
  await show("the second session", "abandon");
  await show("the third session", "detach");
  if (params.get("backend") === "gl") await showBorrowedWebGl();
  await showPluginSourceAndLayer();
  if (params.get("backend") === "gl") await showWebGlLend();
  postMessage({
    ok: true,
    backend: params.get("backend"),
    sessions: params.get("backend") === "gl" ? 7 : 4,
    frames,
    spawned,
  });
} catch (error) {
  postMessage({ ok: false, error: String(error), frames, spawned });
}
