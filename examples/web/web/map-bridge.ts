// External reactive store bridging the non-React map worker engine to React
// via useSyncExternalStore, keeping canvas and window.mln lifecycle outside
// React rendering.

import type {
  Backend,
  Camera,
  CameraFull,
  DebugStats,
  FrameSample,
  LabControlValue,
  LabSnapshot,
  ProjectionType,
} from "./protocol.ts";
import type { Style } from "./styles.ts";

export interface TelemetryState {
  enabled: boolean;
  fps: number | null;
  frameMs: number | null;
  /**
   * The display's refresh interval in milliseconds, which a frame's work
   * must fit in, or null before the page has timed two refreshes in a row.
   */
  budgetMs: number | null;
  stats: DebugStats | null;
  samples: FrameSample[];
}

export interface BridgeState {
  theme: "light" | "dark";
  backend: Backend;
  canSwitchBackend: boolean;
  styleKey: string | null;
  styleName: string;
  attributions: string[];
  projection: ProjectionType | null;
  camera: Camera;
  cameraFull: CameraFull;
  mapSize: [number, number];
  ratio: number;
  lab: LabSnapshot | null;
  compare: boolean;
  capDrapeMemory: boolean;
  telemetry: TelemetryState;
  initialShowcaseId: string | null;
  fixedViewport: boolean;
  /** Incremented on each confirmed primary single-tap on the map canvas. */
  mapTapCount: number;
}

export interface BridgeActions {
  selectShowcase(id: string | null): void;
  setControl(id: string, value: LabControlValue): void;
  setTool(id: "tile-grid" | "label-boxes" | "inspect", on: boolean): void;
  clearPopup(): void;
  setProjection(projection: ProjectionType | null): void;
  selectStyle(style: Style): void;
  selectStyleUrl(url: string): void;
  zoomBy(delta: number): void;
  resetNorth(): void;
  setCompare(on: boolean): void;
  setCapDrapeMemory(on: boolean): void;
  setTelemetry(on: boolean): void;
  switchBackend(): void;
  getPreviewModule(): Promise<WebAssembly.Module>;
  getPreviewConfig(): {
    backend: Backend;
    tileWorkers: number;
    fallbackFontFaces: string | null;
    localIdeographs: boolean;
  };
}

const MAX_SAMPLES = 120;

// How long the page keeps timing refreshes after the map last drew, and how
// many of their intervals it keeps.
const REFRESH_PROBE_MS = 1000;
const MAX_REFRESHES = 120;

// Animation frames in a row are one or more refresh intervals apart (more when
// the thread was busy), so the shortest intervals are each one refresh
// interval, give or take the jitter of when a frame starts. Their median is
// the display's refresh interval; a frame that skipped a refresh is at least
// half an interval longer.
function refreshInterval(intervals: number[]): number | null {
  const sorted = intervals.toSorted((a, b) => a - b);
  const short = sorted[Math.floor(sorted.length * 0.1)];
  if (short === undefined) return null;
  const single = sorted.filter((i) => i < short * 1.5);
  const median = single[Math.floor(single.length / 2)];
  return median === undefined ? null : Math.round(median * 10) / 10;
}

export class MapBridge {
  private state: BridgeState;
  private listeners = new Set<() => void>();
  readonly actions: BridgeActions;
  // The frame budget comes from this thread's animation frames rather than
  // the map's: the map's worker reports only the frames it drew, so a map
  // that keeps missing refreshes would read as a slower display. They run only
  // while the map draws, so an idle map still asks for no frames.
  private refreshes: number[] = [];
  private refreshProbe: number | null = null;
  private lastRefresh: number | null = null;
  private probeUntil = 0;

  constructor(initial: BridgeState, actions: BridgeActions) {
    this.state = initial;
    this.actions = actions;
  }

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  getSnapshot = (): BridgeState => this.state;

  update(patch: Partial<BridgeState>) {
    this.state = { ...this.state, ...patch };
    document.documentElement.dataset.theme = this.state.theme;
    for (const listener of this.listeners) listener();
  }

  notifyMapTap() {
    this.update({ mapTapCount: this.state.mapTapCount + 1 });
  }

  pushSample(sample: FrameSample) {
    const samples =
      this.state.telemetry.samples.length >= MAX_SAMPLES
        ? [...this.state.telemetry.samples.slice(1), sample]
        : [...this.state.telemetry.samples, sample];
    const recent = samples.slice(-24);
    const avgInterval =
      recent.reduce((sum, s) => sum + s.interval, 0) /
      Math.max(1, recent.length);
    const fps = avgInterval > 0 ? Math.round(1000 / avgInterval) : null;
    const frameMs = sample.phases.reduce((sum, p) => sum + p, 0);
    this.update({
      telemetry: {
        ...this.state.telemetry,
        fps,
        frameMs,
        samples,
      },
    });
    this.probeUntil = performance.now() + REFRESH_PROBE_MS;
    this.refreshProbe ??= requestAnimationFrame(this.onRefresh);
  }

  private onRefresh = (time: number) => {
    if (this.lastRefresh !== null) {
      this.refreshes.push(time - this.lastRefresh);
      if (this.refreshes.length > MAX_REFRESHES) this.refreshes.shift();
    }
    if (time < this.probeUntil) {
      this.lastRefresh = time;
      this.refreshProbe = requestAnimationFrame(this.onRefresh);
    } else {
      this.lastRefresh = null;
      this.refreshProbe = null;
    }
    const budgetMs = refreshInterval(this.refreshes);
    if (budgetMs !== this.state.telemetry.budgetMs) {
      this.update({ telemetry: { ...this.state.telemetry, budgetMs } });
    }
  };

  setStats(stats: DebugStats) {
    this.update({
      telemetry: { ...this.state.telemetry, stats },
    });
  }

  setTelemetryEnabled(enabled: boolean) {
    if (!enabled) {
      if (this.refreshProbe !== null) cancelAnimationFrame(this.refreshProbe);
      this.refreshProbe = null;
      this.lastRefresh = null;
      this.refreshes = [];
    }
    this.update({
      telemetry: enabled
        ? { ...this.state.telemetry, enabled: true }
        : {
            enabled: false,
            fps: null,
            frameMs: null,
            budgetMs: null,
            stats: null,
            samples: [],
          },
    });
  }
}
