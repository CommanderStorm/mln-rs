import { Cpu } from "lucide-react";
import { Popover } from "radix-ui";
import { useEffect, useState } from "react";

import type { BridgeState, MapBridge } from "../map-bridge.ts";
import { PHASES } from "../protocol.ts";

function formatBytes(bytes: number): string {
  if (bytes <= 0) return "0 MB";
  return `${(bytes / (1024 * 1024)).toFixed(0)} MB`;
}

const PHASE_COLORS = ["var(--accent)", "#0d9488", "#f59e0b"] as const;

export function TelemetryStrip({
  bridge,
  state,
}: {
  bridge: MapBridge;
  state: BridgeState;
}) {
  const [open, setOpen] = useState(false);

  // Dismiss only on a confirmed primary single-tap on the map (never on
  // right-click rotate/tilt drags or left-click panning).
  useEffect(() => {
    if (state.mapTapCount > 0) {
      setOpen(false);
    }
  }, [state.mapTapCount]);

  const { telemetry, backend, canSwitchBackend } = state;
  const label = backend === "webgpu" ? "WebGPU" : "WebGL 2";

  if (!telemetry.enabled) {
    return (
      <button
        type="button"
        disabled={!canSwitchBackend}
        onClick={() => bridge.actions.switchBackend()}
        title={
          canSwitchBackend
            ? `Switch to ${backend === "webgpu" ? "WebGL 2" : "WebGPU"}`
            : label
        }
        className="survey-surface pointer-events-auto flex h-8 items-center gap-1.5 rounded-[10px] px-2.5 text-[12px] font-medium text-ink transition-colors hover:bg-surface disabled:cursor-default disabled:hover:bg-paper"
      >
        <Cpu className="size-3.5 text-accent" strokeWidth={1.75} />
        <span>{label}</span>
      </button>
    );
  }

  const samples = telemetry.samples;
  const budgetMs = telemetry.budgetMs;
  const maxMs = Math.max(
    budgetMs ?? 0,
    ...samples.map((s) => s.phases.reduce((a, b) => a + b, 0)),
  );
  const spark = samples.slice(-28);

  return (
    <Popover.Root open={open} onOpenChange={setOpen}>
      <Popover.Trigger asChild>
        <button
          type="button"
          className="survey-surface pointer-events-auto flex h-8 items-center gap-2.5 rounded-[10px] px-2.5 text-[12px] text-ink transition-colors hover:bg-surface"
        >
          <span className="flex items-center gap-1.5 font-medium">
            <Cpu className="size-3.5 text-accent" strokeWidth={1.75} />
            <span>{label}</span>
          </span>
          <span className="h-3.5 w-px bg-rule" aria-hidden="true" />
          <span className="font-mono text-[11px] font-medium tabular-nums">
            {telemetry.fps !== null ? `${telemetry.fps} fps` : "-- fps"}
          </span>
          <span className="font-mono text-[11px] text-ink-muted tabular-nums">
            {telemetry.frameMs !== null
              ? `${telemetry.frameMs.toFixed(1)} ms`
              : "-- ms"}
          </span>
          {telemetry.stats && (
            <span className="hidden font-mono text-[11px] text-ink-muted tabular-nums sm:inline">
              {telemetry.stats.drawCalls} draws
            </span>
          )}
          <svg
            width={42}
            height={14}
            viewBox="0 0 42 14"
            className="shrink-0"
            aria-hidden="true"
          >
            {spark.map((s, idx) => {
              const total = s.phases.reduce((a, b) => a + b, 0);
              const h = Math.max(1.5, Math.min(14, (total / maxMs) * 14));
              return (
                <rect
                  key={idx}
                  x={idx * 1.5}
                  y={14 - h}
                  width={1.1}
                  height={h}
                  rx={0.5}
                  fill="var(--accent)"
                  opacity={0.85}
                />
              );
            })}
          </svg>
        </button>
      </Popover.Trigger>

      <Popover.Portal>
        <Popover.Content
          side="top"
          align="start"
          sideOffset={8}
          onOpenAutoFocus={(e) => e.preventDefault()}
          onPointerDownOutside={(e) => e.preventDefault()}
          onFocusOutside={(e) => e.preventDefault()}
          onInteractOutside={(e) => e.preventDefault()}
          className="survey-surface pointer-events-auto z-50 w-[300px] rounded-[12px] p-3 text-ink"
        >
          <div className="mb-2 flex items-center justify-between">
            <span className="text-[13px] font-semibold">Frame timing</span>
            <span className="font-mono text-[11px] text-ink-muted tabular-nums">
              {budgetMs !== null
                ? `${budgetMs.toFixed(1)} ms budget`
                : "-- ms budget"}
            </span>
          </div>

          <div className="relative h-20 w-full overflow-hidden rounded-[8px] bg-well p-1.5">
            <svg
              viewBox="0 0 240 64"
              preserveAspectRatio="none"
              className="size-full"
            >
              {budgetMs !== null && (
                <line
                  x1={0}
                  y1={64 - (budgetMs / maxMs) * 64}
                  x2={240}
                  y2={64 - (budgetMs / maxMs) * 64}
                  stroke="var(--rule)"
                  strokeDasharray="3 3"
                  strokeWidth={1}
                />
              )}
              {samples.map((s, idx) => {
                let yCursor = 64;
                const x = idx * 2;
                return s.phases.map((p, pi) => {
                  const h = (p / maxMs) * 64;
                  yCursor -= h;
                  return (
                    <rect
                      key={`${idx}-${pi}`}
                      x={x}
                      y={yCursor}
                      width={1.6}
                      height={Math.max(0.5, h)}
                      fill={PHASE_COLORS[pi] ?? "var(--accent)"}
                    />
                  );
                });
              })}
            </svg>
          </div>

          <div className="mt-2 flex items-center gap-3 text-[11px] text-ink-muted">
            {PHASES.map((phase, idx) => (
              <span key={phase} className="flex items-center gap-1">
                <span
                  className="inline-block size-2 rounded-full"
                  style={{ background: PHASE_COLORS[idx] }}
                />
                {phase}
              </span>
            ))}
          </div>

          {telemetry.stats && (
            <dl className="mt-3 grid grid-cols-2 gap-x-3 gap-y-1.5 border-t border-rule pt-2.5 text-[12px]">
              <div className="flex justify-between">
                <dt className="text-ink-muted">Draws</dt>
                <dd className="font-mono text-[11px] tabular-nums">
                  {telemetry.stats.drawCalls}
                </dd>
              </div>
              <div className="flex justify-between">
                <dt className="text-ink-muted">GPU</dt>
                <dd className="font-mono text-[11px] tabular-nums">
                  {formatBytes(telemetry.stats.gpuMemory)}
                </dd>
              </div>
              <div className="flex justify-between">
                <dt className="text-ink-muted">Wasm</dt>
                <dd className="font-mono text-[11px] tabular-nums">
                  {formatBytes(telemetry.stats.memory)}
                </dd>
              </div>
              <div className="flex justify-between">
                <dt className="text-ink-muted">Requests</dt>
                <dd className="font-mono text-[11px] tabular-nums">
                  {telemetry.stats.requests}
                </dd>
              </div>
            </dl>
          )}
        </Popover.Content>
      </Popover.Portal>
    </Popover.Root>
  );
}
