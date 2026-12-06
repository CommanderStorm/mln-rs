// Page entry point: keeps OffscreenCanvas, Web Workers, window.mln, and GL JS
// comparison outside React so check/page.mjs invariants never depend on React
// hydration, and mounts the Survey Ink React shell into #ui-root.

import "./app.css";
import { createRoot } from "react-dom/client";

import type { Comparison } from "./compare.ts";
import { App } from "./components/App.tsx";
import { MapBridge } from "./map-bridge.ts";
import wasmUrl from "./pkg/mln_web_bg.wasm?url";
import webglWasmUrl from "./pkg/webgl/mln_web_bg.wasm?url";
import {
  type Backend,
  type Box,
  type Camera,
  type CameraFull,
  type FromMap,
  type Input,
  type LabSnapshot,
  type Loaded,
  type Pixels,
  type ProjectionType,
  type ToMap,
  type WebLabHostEffect,
} from "./protocol.ts";
import { type Style, type StyleCamera, sameStyle, styleFor } from "./styles.ts";
import { wheelDelta } from "./wheel.ts";
import { startTileWorker, tileWorker } from "./workers.ts";

declare global {
  interface Window {
    mln: {
      backend: Backend;
      loaded: Promise<Loaded>;
      fatal: Promise<Error>;
      readPixels(): Promise<Pixels>;
      fetches(): Promise<Record<string, number>>;
      idle(): Promise<Camera>;
      nextFrame(): Promise<void>;
      checkGpu(): Promise<void>;
    };
  }
}

function element<T extends Element>(
  id: string,
  type: abstract new (...args: never[]) => T,
): T {
  const found = document.getElementById(id);
  if (!(found instanceof type)) throw new Error(`#${id} is not a ${type.name}`);
  return found;
}

const params = new URLSearchParams(location.search);
const number = (name: string, fallback: number) =>
  params.has(name) ? Number(params.get(name)) : fallback;
const banner = element("error", HTMLElement);
const mapBox = element("map-box", HTMLElement);
const canvas = element("map", HTMLCanvasElement);
const box = element("box", HTMLElement);
const uiRoot = element("ui-root", HTMLElement);

const fixedViewport = params.has("width") && params.has("height");
if (fixedViewport) {
  mapBox.classList.add("fixed");
  mapBox.style.width = `${number("width", 0)}px`;
  mapBox.style.height = `${number("height", 0)}px`;
}
let ratio = number("ratio", window.devicePixelRatio || 1);
let size: [number, number] = [mapBox.clientWidth, mapBox.clientHeight];

function fitCanvas(width: number, height: number, drawnRatio: number) {
  canvas.style.width = `${width / drawnRatio}px`;
  canvas.style.height = `${height / drawnRatio}px`;
}
fitCanvas(size[0], size[1], 1);

const localFamily = params.get("localIdeographFontFamily");
const localIdeographs = localFamily !== "" && localFamily !== "false";
const fallbackFontFaces = params.get("fallbackFontFaces");

const OTHER_BACKEND: Record<Backend, Backend> = {
  webgpu: "webgl2",
  webgl2: "webgpu",
};

const FAILED_KEY = "mln-failed-backends";
function failedBackends(): Backend[] {
  try {
    return (sessionStorage.getItem(FAILED_KEY)?.split(",") ?? []).filter(
      (name): name is Backend => name === "webgpu" || name === "webgl2",
    );
  } catch {
    return [];
  }
}
const failed = failedBackends();
function hasApi(b: Backend): boolean {
  return b === "webgpu"
    ? "gpu" in navigator
    : "WebGL2RenderingContext" in window;
}
function canDraw(b: Backend): boolean {
  return hasApi(b) && !failed.includes(b);
}
const requested = params.get("backend");
const backend: Backend =
  requested === "webgpu" || requested === "webgl2"
    ? requested
    : canDraw("webgpu")
      ? "webgpu"
      : "webgl2";

const compiling = WebAssembly.compileStreaming(
  fetch(backend === "webgl2" ? webglWasmUrl : wasmUrl),
);

const count = number(
  "workers",
  Math.max(1, Math.min(4, (navigator.hardwareConcurrency || 2) - 1)),
);
const tileWorkers = Array.from({ length: count }, () => tileWorker(backend));
const map =
  backend === "webgl2"
    ? new Worker(new URL("./map-worker.ts", import.meta.url), {
        type: "module",
        name: "webgl2",
      })
    : new Worker(new URL("./map-worker.ts", import.meta.url), {
        type: "module",
      });

let inputs: Input[] = [];
function sendInputs() {
  if (inputs.length === 0) return;
  map.postMessage({ type: "input", inputs } satisfies ToMap);
  inputs = [];
}
const endOfTask = new MessageChannel();
endOfTask.port1.onmessage = sendInputs;
const toMap = (message: ToMap, transfer: Transferable[] = []) => {
  sendInputs();
  map.postMessage(message, transfer);
};

function cameraFromHash(hash: string): Camera | null {
  const parts = hash.slice(1).split("/").map(Number);
  if (parts.some((part) => !Number.isFinite(part))) return null;
  const [zoom, lat, lon, bearing = 0, pitch = 0, ...rest] = parts;
  if (
    zoom === undefined ||
    lat === undefined ||
    lon === undefined ||
    rest.length > 0
  )
    return null;
  return [lat, lon, zoom, bearing, pitch];
}

function hashFromCamera([lat, lon, zoom, bearing, pitch]: Camera): string {
  const digits = Math.max(
    0,
    Math.ceil(Math.log10((2 ** zoom * 512) / 360 / 0.5)),
  );
  const round = (value: number, places: number) =>
    String(Number(value.toFixed(places)));
  let hash = `#${round(zoom, 2)}/${round(lat, digits)}/${round(lon, digits)}`;
  if (Math.abs(bearing) >= 0.05 || Math.abs(pitch) >= 0.5)
    hash += `/${round(bearing, 1)}/${round(pitch, 0)}`;
  return hash;
}

let current = styleFor(params.get("style"));
const place: StyleCamera = current.camera ?? {
  center: [4.89, 52.37],
  zoom: 13,
};
const initialCamera: Camera = cameraFromHash(location.hash) ?? [
  number("lat", place.center[1]),
  number("lon", place.center[0]),
  number("zoom", place.zoom),
  number("bearing", 0),
  number("pitch", 0),
];
let latestCamera: Camera = initialCamera;
let latestCameraFull: CameraFull = [...initialCamera, 0, 36.87];

const { source: initialStyle, terrain: initialTerrain } = current;
toMap({ type: "preload", style: initialStyle, ratio, zoom: initialCamera[2] });

const panic = params.get("panic");
const panicMessage = "panic=<map|tile> asked for this panic";
const capDrapeMemory = params.has("drape-cap");

compiling.then(
  (module) => {
    const controls = tileWorkers.map((worker, i) =>
      startTileWorker(
        worker,
        module,
        panic === "tile" && i === 0 ? panicMessage : undefined,
      ),
    );
    const offscreen = canvas.transferControlToOffscreen();
    toMap(
      {
        type: "start",
        module,
        canvas: offscreen,
        tileWorkers: controls,
        width: size[0],
        height: size[1],
        ratio,
        style: initialStyle,
        terrain: initialTerrain,
        fallbackFontFaces,
        camera: initialCamera,
        localIdeographs,
        capDrapeMemory,
        panic: panic === "map" ? panicMessage : undefined,
      },
      [offscreen, ...controls],
    );
  },
  (error: unknown) =>
    stop(
      `the module didn't compile: ${error instanceof Error ? error.message : String(error)}`,
    ),
);

function showBanner(text: string) {
  banner.textContent = text;
  banner.hidden = false;
}

function unsupported(message: string) {
  const other = OTHER_BACKEND[backend];
  if (!canDraw(other)) {
    stop(
      `this browser has neither WebGPU nor WebGL2 for the map to draw with (${message})`,
    );
    return;
  }
  const url = new URL(location.href);
  try {
    sessionStorage.setItem(
      FAILED_KEY,
      [...new Set([...failed, backend])].join(","),
    );
    url.searchParams.delete("backend");
  } catch {
    url.searchParams.set("backend", other);
  }
  if (url.href === location.href) location.reload();
  else location.replace(url);
}

const LOST_KEY = "mln-lost-device";
const LOST_AGAIN_MS = 60_000;

function lost(message: string) {
  history.replaceState(history.state, "", hashFromCamera(latestCamera));
  try {
    const last = Number(sessionStorage.getItem(LOST_KEY));
    if (Date.now() - last >= LOST_AGAIN_MS) {
      sessionStorage.setItem(LOST_KEY, String(Date.now()));
      location.reload();
      return;
    }
  } catch {
    // ignore storage failures
  }
  unsupported(message);
}

let markLoaded: (loaded: Loaded) => void = () => {};
let failLoaded: (error: Error) => void = () => {};
let markFatal: (error: Error) => void = () => {};
let fatal: Error | null = null;

interface Pending<T> {
  resolve: (value: T) => void;
  reject: (error: Error) => void;
}
const pixelRequests: Pending<Pixels>[] = [];
const fetchesRequests: Pending<Record<string, number>>[] = [];
const idleRequests: Pending<Camera>[] = [];
const nextFrameRequests: Pending<void>[] = [];
const gpuCheckRequests: Pending<void>[] = [];

function ask<T>(queue: Pending<T>[], message: ToMap): Promise<T> {
  return new Promise((resolve, reject) => {
    if (fatal) {
      reject(fatal);
      return;
    }
    queue.push({ resolve, reject });
    toMap(message);
  });
}

window.mln = {
  backend,
  loaded: new Promise((resolve, reject) => {
    markLoaded = resolve;
    failLoaded = reject;
  }),
  fatal: new Promise((resolve) => {
    markFatal = resolve;
  }),
  readPixels: () => ask(pixelRequests, { type: "readPixels" }),
  fetches: () => ask(fetchesRequests, { type: "fetches" }),
  idle: () => ask(idleRequests, { type: "idle" }),
  nextFrame: () => ask(nextFrameRequests, { type: "nextFrame" }),
  checkGpu: () => ask(gpuCheckRequests, { type: "checkGpu" }),
};
window.mln.loaded.catch(() => {});

function stop(message: string) {
  const error = new Error(message);
  fatal = error;
  console.error(`the map stopped: ${message}`);
  showBanner(`The map stopped: ${message}`);
  failLoaded(error);
  markFatal(error);
  for (const queue of [
    pixelRequests,
    fetchesRequests,
    idleRequests,
    nextFrameRequests,
    gpuCheckRequests,
  ]) {
    for (const request of queue.splice(0)) request.reject(error);
  }
}

let writtenHash = location.hash;
let hashTimer: ReturnType<typeof setTimeout> | null = null;

function setParam(name: string, value: string | null) {
  const url = new URL(location.href);
  if (value === null) url.searchParams.delete(name);
  else url.searchParams.set(name, value);
  url.hash = writtenHash;
  history.replaceState(history.state, "", url);
}

function sanitizeAttribution(entries: string[]): string[] {
  const cleaned = entries.map((entry) => {
    const doc = new DOMParser().parseFromString(entry, "text/html");
    const container = document.createElement("span");
    const walk = (node: Node, target: HTMLElement) => {
      for (const child of node.childNodes) {
        if (child instanceof Text) {
          target.append(child.data);
        } else if (
          child instanceof HTMLAnchorElement &&
          /^https?:\/\//.test(child.getAttribute("href") ?? "")
        ) {
          const link = document.createElement("a");
          link.href = child.href;
          link.target = "_blank";
          link.rel = "noopener";
          link.textContent = child.textContent;
          target.append(link);
        } else if (child instanceof Element) {
          walk(child, target);
        }
      }
    };
    walk(doc.body, container);
    return { html: container.innerHTML, text: container.textContent.trim() };
  });
  return cleaned
    .filter(
      ({ text }, i) =>
        text &&
        !cleaned.some(
          (other, j) =>
            j !== i &&
            other.text.includes(text) &&
            (other.text.length > text.length || j < i),
        ),
    )
    .map(({ html }) => html);
}

let comparison: Comparison | null = null;
let comparing = false;
let currentProjection: ProjectionType | null = null;
let styleName = "";
let probeOwnsStyle = false;
let probeStyleDark: boolean | null = null;

const PROJECTION_PARAMS: Record<string, ProjectionType | null> = {
  style: null,
  flat: "mercator",
  globe: "vertical-perspective",
  handoff: "globe",
};

function projectionParamKey(projection: ProjectionType | null): string | null {
  if (projection === "mercator") return "flat";
  if (projection === "vertical-perspective") return "globe";
  if (projection === "globe") return "handoff";
  return null;
}

const initialShowcaseId = params.get("probe");

const bridge = new MapBridge(
  {
    theme: current.dark ? "dark" : "light",
    backend,
    canSwitchBackend: false,
    styleKey: current.key,
    styleName: current.name,
    attributions: [],
    projection: null,
    camera: initialCamera,
    cameraFull: latestCameraFull,
    mapSize: size,
    ratio,
    lab: null,
    compare: false,
    capDrapeMemory,
    telemetry: {
      enabled: false,
      fps: null,
      frameMs: null,
      budgetMs: null,
      stats: null,
      samples: [],
    },
    initialShowcaseId,
    fixedViewport,
    mapTapCount: 0,
  },
  {
    selectShowcase(id) {
      setParam("probe", id);
      toMap({ type: "labSelectProbe", id });
    },
    setControl(id, value) {
      toMap({ type: "labControl", id, value });
    },
    setTool(id, on) {
      toMap({ type: "labTool", id, on });
    },
    clearPopup() {
      toMap({ type: "labClearPopup" });
    },
    setProjection(projection) {
      applyProjection(projection, true);
    },
    selectStyle(next) {
      if (probeOwnsStyle) {
        const [, , , bearing, pitch] = latestCamera;
        const nextCamera: Camera | undefined = next.camera
          ? [
              next.camera.center[1],
              next.camera.center[0],
              next.camera.zoom,
              bearing,
              pitch,
            ]
          : undefined;
        toMap({ type: "labDismissStyleProbe", nextCamera });
        setParam("probe", null);
        loadCatalogStyle(next, false);
        return;
      }
      if (sameStyle(next, current)) {
        return;
      }
      loadCatalogStyle(next, true);
    },
    selectStyleUrl(url) {
      const next = styleFor(url);
      if (probeOwnsStyle) {
        toMap({ type: "labDismissStyleProbe" });
        setParam("probe", null);
      }
      loadCatalogStyle(next, false);
    },
    zoomBy(delta) {
      comparison?.lead();
      send({
        kind: "key",
        key: delta > 0 ? "+" : "-",
        modifiers: 0,
        repeat: false,
        time: performance.timeOrigin + performance.now(),
      });
    },
    resetNorth() {
      comparison?.lead();
      toMap({ type: "resetNorth" });
    },
    setCompare(on) {
      void setComparing(on);
    },
    setCapDrapeMemory(on) {
      const url = new URL(location.href);
      if (on) url.searchParams.set("drape-cap", "");
      else url.searchParams.delete("drape-cap");
      url.hash = hashFromCamera(latestCamera);
      location.assign(url);
    },
    setTelemetry(on) {
      setTelemetry(on);
    },
    switchBackend() {
      const url = new URL(location.href);
      url.searchParams.set("backend", OTHER_BACKEND[backend]);
      url.hash = hashFromCamera(latestCamera);
      location.assign(url);
    },
    getPreviewModule() {
      return compiling;
    },
    getPreviewConfig() {
      return {
        backend,
        tileWorkers: Math.min(count, 2),
        fallbackFontFaces,
        localIdeographs,
      };
    },
  },
);

document.documentElement.dataset.theme = current.dark ? "dark" : "light";

function syncThemeAndStyle() {
  const isDark = probeOwnsStyle
    ? (probeStyleDark ?? true)
    : Boolean(current.dark);
  const name = probeOwnsStyle
    ? styleName || current.name
    : current.key === null
      ? styleName || current.name
      : current.name;
  bridge.update({
    theme: isDark ? "dark" : "light",
    styleKey: current.key,
    styleName: name,
  });
}

function loadCatalogStyle(next: Style, jumpToStyleCamera: boolean) {
  current = next;
  probeOwnsStyle = false;
  probeStyleDark = null;
  styleName = "";
  bridge.update({ attributions: [] });
  syncThemeAndStyle();
  toMap({ type: "style", style: next.source, terrain: next.terrain });
  if (jumpToStyleCamera && next.camera) {
    const [, , , bearing, pitch] = latestCamera;
    const { center, zoom } = next.camera;
    comparison?.lead();
    toMap({
      type: "jumpTo",
      camera: [center[1], center[0], zoom, bearing, pitch],
    });
  }
  comparison?.setStyle(next);
  setParam("style", next.key);
}

function applyProjection(
  projection: ProjectionType | null,
  notifyMap: boolean,
) {
  currentProjection = projection;
  setParam("projection", projectionParamKey(projection));
  comparison?.setProjection(projection);
  bridge.update({ projection });
  if (notifyMap) toMap({ type: "projection", projection });
}

async function setComparing(on: boolean) {
  if (on === comparing) return;
  comparing = on;
  bridge.update({ compare: on });
  setParam("compare", on ? "" : null);
  if (!on) {
    comparison?.remove();
    comparison = null;
    return;
  }
  try {
    const { compare } = await import("./compare.ts");
    const style = current;
    const projection = currentProjection;
    const opened = compare(canvas, {
      style,
      projection,
      camera: latestCamera,
      follow: (next) => toMap({ type: "follow", camera: next }),
      stop: () => toMap({ type: "stop" }),
    });
    if (!comparing) {
      opened.remove();
      return;
    }
    comparison = opened;
    if (!sameStyle(current, style)) comparison.setStyle(current);
    if (currentProjection !== projection)
      comparison.setProjection(currentProjection);
  } catch (error) {
    console.error("the comparison failed to open:", error);
    if (comparing) void setComparing(false);
  }
}

function setTelemetry(on: boolean) {
  setParam("debug", on ? "" : null);
  bridge.setTelemetryEnabled(on);
  toMap({ type: "debug", on });
}

function applyLabSnapshot(snapshot: LabSnapshot) {
  probeOwnsStyle = Boolean(snapshot.active?.owns_style);
  if (!probeOwnsStyle) probeStyleDark = null;
  bridge.update({ lab: snapshot });
  syncThemeAndStyle();
}

function applyLabHostEffect(effect: WebLabHostEffect) {
  switch (effect.type) {
    case "loadCatalogStyle":
      loadCatalogStyle(styleFor(effect.key), false);
      break;
    case "restoreCatalogStyle":
      loadCatalogStyle(current, false);
      break;
    case "probeStyleDark":
      probeOwnsStyle = true;
      probeStyleDark = effect.dark;
      styleName = "";
      syncThemeAndStyle();
      break;
    case "projection":
      applyProjection(effect.projection, false);
      break;
    case "freeBearing":
      setParam("freeBearing", effect.on ? "" : null);
      break;
    case "syncClock":
      break;
  }
}

function showBox(corners: Box | null) {
  box.hidden = !corners;
  if (!corners) return;
  const [x0, y0, x1, y1] = corners;
  Object.assign(box.style, {
    left: `${origin.left + window.scrollX + Math.min(x0, x1)}px`,
    top: `${origin.top + window.scrollY + Math.min(y0, y1)}px`,
    width: `${Math.abs(x1 - x0)}px`,
    height: `${Math.abs(y1 - y0)}px`,
  });
}

map.onmessage = ({ data }: MessageEvent<FromMap>) => {
  switch (data.type) {
    case "canvasSize":
      fitCanvas(data.width, data.height, data.ratio);
      break;
    case "box":
      showBox(data.box);
      break;
    case "notch":
      navigator.vibrate?.(10);
      break;
    case "mapTap":
      bridge.notifyMapTap();
      break;
    case "status":
      break;
    case "loaded":
      markLoaded(data.loaded);
      syncThemeAndStyle();
      break;
    case "pixels":
      pixelRequests.shift()?.resolve(data.pixels);
      break;
    case "fetches":
      fetchesRequests.shift()?.resolve(data.fetches);
      break;
    case "idle":
      idleRequests.shift()?.resolve(data.camera);
      break;
    case "nextFrame":
      nextFrameRequests.shift()?.resolve();
      break;
    case "gpuChecked":
      for (const request of gpuCheckRequests.splice(0)) request.resolve();
      break;
    case "fatal":
      stop(data.message);
      break;
    case "unsupported":
      unsupported(data.message);
      break;
    case "lost":
      lost(data.message);
      break;
    case "camera":
      latestCamera = data.camera;
      latestCameraFull = data.full;
      comparison?.cameraChanged(data.camera);
      bridge.update({ camera: data.camera, cameraFull: data.full });
      hashTimer ??= setTimeout(() => {
        hashTimer = null;
        writtenHash = hashFromCamera(latestCamera);
        history.replaceState(history.state, "", writtenHash);
      }, 300);
      break;
    case "attribution":
      bridge.update({ attributions: sanitizeAttribution(data.attribution) });
      break;
    case "styleName":
      styleName = data.name;
      syncThemeAndStyle();
      break;
    case "frame":
      bridge.pushSample(data.sample);
      break;
    case "stats":
      bridge.setStats(data.stats);
      break;
    case "labSnapshot":
      applyLabSnapshot(data.snapshot);
      break;
    case "labHostEffect":
      applyLabHostEffect(data.effect);
      break;
  }
};

// Map canvas input forwarding (runs directly on #map outside React).
const send = (input: Input) => {
  if (inputs.push(input) === 1) endOfTask.port2.postMessage(null);
};
const time = (e: Event) => performance.timeOrigin + e.timeStamp;
const modifiers = (e: MouseEvent | KeyboardEvent) =>
  (e.shiftKey ? 1 : 0) |
  (e.ctrlKey ? 2 : 0) |
  (e.altKey ? 4 : 0) |
  (e.metaKey ? 8 : 0);
const KEYS = new Set([
  "ArrowLeft",
  "ArrowRight",
  "ArrowUp",
  "ArrowDown",
  "+",
  "=",
  "-",
  "_",
]);
let origin = canvas.getBoundingClientRect();
const at = (e: MouseEvent) => ({
  x: e.clientX - origin.left,
  y: e.clientY - origin.top,
});

canvas.addEventListener("pointerdown", (e) => {
  canvas.focus({ preventScroll: true });
  origin = canvas.getBoundingClientRect();
  send({
    kind: "pointer_down",
    id: e.pointerId,
    pointerType: e.pointerType,
    button: e.button,
    ...at(e),
    modifiers: modifiers(e),
    time: time(e),
  });
  if (e.button === 0 || e.button === 2) canvas.setPointerCapture(e.pointerId);
});

const raw = "onpointerrawupdate" in HTMLElement.prototype;
const move = (e: PointerEvent) =>
  send({ kind: "pointer_move", id: e.pointerId, ...at(e), time: time(e) });
if (raw) {
  canvas.addEventListener("pointerrawupdate", (e) => {
    if (e instanceof PointerEvent && e.pointerType !== "touch") move(e);
  });
}
canvas.addEventListener("pointermove", (e) => {
  if (!raw || e.pointerType === "touch") move(e);
});
canvas.addEventListener("pointerup", (e) =>
  send({ kind: "pointer_up", id: e.pointerId, ...at(e), time: time(e) }),
);
canvas.addEventListener("pointercancel", (e) =>
  send({ kind: "pointer_cancel", id: e.pointerId, time: time(e) }),
);
canvas.addEventListener(
  "wheel",
  (e) => {
    e.preventDefault();
    const delta = wheelDelta(e);
    if (delta.amount !== 0)
      send({
        kind: "wheel",
        ...at(e),
        ...delta,
        modifiers: modifiers(e),
        time: time(e),
      });
  },
  { passive: false },
);

const MODIFIER_KEYS = new Set(["Shift", "Control"]);
const keyEvent = (e: KeyboardEvent) => {
  if (MODIFIER_KEYS.has(e.key))
    send({ kind: "modifiers", modifiers: modifiers(e), time: time(e) });
};
canvas.addEventListener("keydown", (e) => {
  keyEvent(e);
  if (KEYS.has(e.key)) e.preventDefault();
  if (KEYS.has(e.key) || e.key === "Escape")
    send({
      kind: "key",
      key: e.key,
      modifiers: modifiers(e),
      repeat: e.repeat,
      time: time(e),
    });
});
canvas.addEventListener("keyup", keyEvent);
canvas.addEventListener("blur", (e) => send({ kind: "blur", time: time(e) }));
canvas.addEventListener("contextmenu", (e) => e.preventDefault());

new ResizeObserver(() => {
  origin = canvas.getBoundingClientRect();
  const next: [number, number] = [mapBox.clientWidth, mapBox.clientHeight];
  if (next[0] === size[0] && next[1] === size[1]) return;
  size = next;
  toMap({ type: "resize", width: size[0], height: size[1] });
  bridge.update({ mapSize: size });
}).observe(mapBox);

if (!params.has("ratio")) {
  const watchRatio = (currentRatio: number) => {
    matchMedia(`(resolution: ${currentRatio}dppx)`).addEventListener(
      "change",
      () => {
        ratio = window.devicePixelRatio || 1;
        toMap({ type: "pixelRatio", ratio });
        bridge.update({ ratio });
        watchRatio(ratio);
      },
      { once: true },
    );
  };
  watchRatio(ratio);
}

window.addEventListener("hashchange", () => {
  if (location.hash === writtenHash) return;
  const next = cameraFromHash(location.hash);
  if (next) toMap({ type: "jumpTo", camera: next });
});

async function otherBackendCanDraw(): Promise<boolean> {
  const other = OTHER_BACKEND[backend];
  if (!canDraw(other)) return false;
  if (other !== "webgpu") return true;
  try {
    const options = { powerPreference: "high-performance" } as const;
    return (await navigator.gpu.requestAdapter(options)) !== null;
  } catch {
    return false;
  }
}
void otherBackendCanDraw().then((can) => {
  if (can) bridge.update({ canSwitchBackend: true });
});

// Apply initial URL parameters.
if (params.has("compare")) void setComparing(true);
if (params.has("freeBearing")) {
  setParam("freeBearing", "");
  toMap({ type: "globeFreeBearing", on: true });
}
const projectionParam = params.get("projection");
if (projectionParam !== null) {
  applyProjection(PROJECTION_PARAMS[projectionParam] ?? null, true);
}
if (params.has("debug")) setTelemetry(true);
if (initialShowcaseId) {
  toMap({ type: "labSelectProbe", id: initialShowcaseId });
}

createRoot(uiRoot).render(<App bridge={bridge} />);
