// Live Web Worker map previews for the in-drawer Styles tab. Starts when the
// Styles tab mounts and terminates immediately on unmount so closed tabs hold
// zero GPU or worker memory.

import type {
  Backend,
  Camera,
  FromPreviews,
  ProjectionType,
  ToPreviews,
} from "./protocol.ts";
import type { Style } from "./styles.ts";
import { startTileWorker, tileWorker } from "./workers.ts";

export interface PreviewSessionOptions {
  styles: readonly Style[];
  canvases: HTMLCanvasElement[];
  backend: Backend;
  module: Promise<WebAssembly.Module>;
  tileWorkers: number;
  width: number;
  height: number;
  ratio: number;
  camera: Camera;
  currentStyleKey: string | null;
  mapSize: [number, number];
  projection: ProjectionType | null;
  fallbackFontFaces: string | null;
  localIdeographs: boolean;
}

export interface PreviewSession {
  setCamera(
    camera: Camera,
    currentStyleKey: string | null,
    mapSize: [number, number],
  ): void;
  setProjection(projection: ProjectionType | null): void;
  stop(): void;
}

function previewCameras(
  styles: readonly Style[],
  camera: Camera,
  currentStyleKey: string | null,
  mapSize: [number, number],
  width: number,
  height: number,
): Camera[] {
  const [lat, lon, zoom, bearing, pitch] = camera;
  const smaller = Math.max(
    mapSize[0] / Math.max(1, width),
    mapSize[1] / Math.max(1, height),
    1,
  );
  return styles.map((style) => {
    const own = style.key === currentStyleKey ? undefined : style.camera;
    const [centerLat, centerLon, centerZoom] = own
      ? [own.center[1], own.center[0], own.zoom]
      : [lat, lon, zoom];
    return [
      centerLat,
      centerLon,
      Math.max(0, centerZoom - Math.log2(smaller)),
      bearing,
      pitch,
    ];
  });
}

export function startPreviewSession(
  options: PreviewSessionOptions,
): PreviewSession {
  const { styles, canvases, backend, width, height, ratio } = options;
  let stopped = false;
  let started = false;
  let camera = options.camera;
  let currentStyleKey = options.currentStyleKey;
  let mapSize = options.mapSize;
  let projection = options.projection;

  const worker =
    backend === "webgl2"
      ? new Worker(new URL("./preview-worker.ts", import.meta.url), {
          type: "module",
          name: "webgl2",
        })
      : new Worker(new URL("./preview-worker.ts", import.meta.url), {
          type: "module",
        });
  const tileWorkers = Array.from({ length: options.tileWorkers }, () =>
    tileWorker(backend),
  );

  const post = (message: ToPreviews, transfer: Transferable[] = []) => {
    if (!stopped) worker.postMessage(message, transfer);
  };

  const stop = () => {
    if (stopped) return;
    stopped = true;
    worker.terminate();
    for (const tw of tileWorkers) tw.terminate();
  };

  worker.onmessage = ({ data }: MessageEvent<FromPreviews>) => {
    console.error(`style previews stopped: ${data.message}`);
    stop();
  };

  void options.module.then(
    (module) => {
      if (stopped) return;
      const controls = tileWorkers.map((tw) => startTileWorker(tw, module));
      const offscreen = canvases.map((c) => c.transferControlToOffscreen());
      post(
        {
          type: "start",
          module,
          tileWorkers: controls,
          previews: styles.map((style, i) => ({
            canvas: offscreen[i]!,
            style: style.source,
            terrain: style.terrain,
          })),
          width,
          height,
          ratio,
          cameras: previewCameras(
            styles,
            camera,
            currentStyleKey,
            mapSize,
            width,
            height,
          ),
          projection,
          fallbackFontFaces: options.fallbackFontFaces,
          localIdeographs: options.localIdeographs,
        },
        [...offscreen, ...controls],
      );
      started = true;
    },
    () => {},
  );

  return {
    setCamera(nextCamera, nextStyleKey, nextMapSize) {
      camera = nextCamera;
      currentStyleKey = nextStyleKey;
      mapSize = nextMapSize;
      if (started) {
        post({
          type: "camera",
          cameras: previewCameras(
            styles,
            camera,
            currentStyleKey,
            mapSize,
            width,
            height,
          ),
        });
      }
    },
    setProjection(nextProjection) {
      projection = nextProjection;
      if (started) post({ type: "projection", projection });
    },
    stop,
  };
}
