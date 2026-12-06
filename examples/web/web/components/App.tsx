import {
  Activity,
  ChevronDown,
  ChevronLeft,
  ChevronUp,
  Columns2,
  Crosshair,
  Gauge,
  Globe,
  Grid2x2,
  Info,
  Layers,
  Map as MapIcon,
  Minus,
  Orbit,
  Plus,
  SlidersHorizontal,
  SquareDashed,
  X,
} from "lucide-react";
import {
  Collapsible,
  Popover,
  ScrollArea,
  Tabs,
  ToggleGroup,
  Tooltip,
} from "radix-ui";
import { useEffect, useState, useSyncExternalStore } from "react";

import type { MapBridge } from "../map-bridge.ts";
import type { ProjectionType } from "../protocol.ts";
import { ShowcaseControl } from "../ui/Controls.tsx";
import { ShowcaseIcon } from "../ui/icons.tsx";
import { StyleGallery } from "./StyleGallery.tsx";
import { TelemetryStrip } from "./TelemetryStrip.tsx";

const PROJECTIONS: {
  value: ProjectionType;
  label: string;
  Icon: typeof MapIcon;
}[] = [
  { value: "mercator", label: "Flat map", Icon: MapIcon },
  { value: "vertical-perspective", label: "Globe", Icon: Globe },
  {
    value: "globe",
    label: "Auto (globe zoomed out, flat zoomed in)",
    Icon: Orbit,
  },
];

export function App({ bridge }: { bridge: MapBridge }) {
  const state = useSyncExternalStore(bridge.subscribe, bridge.getSnapshot);
  const [sheetOpen, setSheetOpen] = useState(
    () => state.initialShowcaseId !== null,
  );
  const [tab, setTab] = useState<"showcases" | "styles">("showcases");
  const [browsingList, setBrowsingList] = useState(false);
  // OSM requires attribution to be visible initially without interaction;
  // users can collapse it after load.
  const [attrOpen, setAttrOpen] = useState(true);
  const [toolsOpen, setToolsOpen] = useState(false);

  // Dismiss transient popovers only on a confirmed primary single-tap on the
  // map (never on panning, wheel zoom, or right-click rotate/tilt drags).
  useEffect(() => {
    if (state.mapTapCount > 0) {
      setToolsOpen(false);
    }
  }, [state.mapTapCount]);

  // Sync keyboard shortcuts: L toggles sheet, D toggles telemetry, Esc closes popovers/sheet.
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (
        e.defaultPrevented ||
        e.metaKey ||
        e.ctrlKey ||
        e.altKey ||
        e.target instanceof HTMLInputElement ||
        e.target instanceof HTMLTextAreaElement
      ) {
        return;
      }
      if (e.key === "l" || e.key === "L") {
        setSheetOpen((open) => !open);
      } else if (e.key === "d" || e.key === "D") {
        bridge.actions.setTelemetry(!bridge.getSnapshot().telemetry.enabled);
      } else if (e.key === "Escape") {
        if (bridge.getSnapshot().lab?.popup) {
          bridge.actions.clearPopup();
        } else if (toolsOpen) {
          setToolsOpen(false);
        } else {
          setSheetOpen(false);
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [bridge, toolsOpen]);

  if (state.fixedViewport) {
    // Fixed-size headless render checks (?width=...&height=...) render bare canvas.
    return null;
  }

  const lab = state.lab;
  const active = lab?.active ?? null;
  const tools = lab?.tools ?? {
    tile_grid: false,
    label_boxes: false,
    inspect: false,
  };
  const anyToolActive =
    tools.tile_grid ||
    tools.label_boxes ||
    tools.inspect ||
    state.telemetry.enabled ||
    state.compare ||
    state.capDrapeMemory;

  const [, , , bearing, pitch] = state.camera;
  const compassActive = Math.abs(bearing) > 0.5 || Math.abs(pitch) > 0.5;

  const selectShowcase = (id: string) => {
    bridge.actions.selectShowcase(id);
    setBrowsingList(false);
    setTab("showcases");
    setSheetOpen(true);
  };

  const stopShowcase = () => {
    bridge.actions.selectShowcase(null);
    setBrowsingList(false);
  };

  return (
    <Tooltip.Provider delayDuration={350}>
      <div className="pointer-events-none fixed inset-0 z-20">
        {/* Top-left Dock + Sheet (bottom sheet on mobile) */}
        <aside
          aria-label="Showcases and styles"
          className="pointer-events-none fixed inset-x-2 bottom-2 z-30 flex flex-col sm:inset-auto sm:top-3 sm:left-3 sm:w-[336px]"
        >
          <div className="survey-surface pointer-events-auto flex max-h-[54vh] flex-col overflow-hidden rounded-[12px] sm:max-h-[calc(100vh-88px)]">
            {/* Compact Dock header */}
            <div className="flex h-12 shrink-0 items-center gap-2 px-3">
              <button
                type="button"
                onClick={() => setSheetOpen((open) => !open)}
                aria-expanded={sheetOpen}
                className="flex min-w-0 flex-1 items-center gap-2.5 rounded-[8px] py-1 text-left transition-colors hover:opacity-85"
              >
                <span className="flex size-8 shrink-0 items-center justify-center rounded-[8px] bg-well text-accent">
                  {active ? (
                    <ShowcaseIcon name={active.icon} className="size-4" />
                  ) : (
                    <Layers className="size-4" strokeWidth={1.75} />
                  )}
                </span>
                <span className="min-w-0 flex-1">
                  <span className="block truncate text-[13px] font-semibold leading-tight text-ink">
                    {active ? active.title : "Showcases"}
                  </span>
                  <span className="block truncate text-[11px] leading-tight text-ink-muted">
                    {state.styleName}
                  </span>
                </span>
              </button>

              {active && (
                <Tooltip.Root>
                  <Tooltip.Trigger asChild>
                    <button
                      type="button"
                      aria-label={`Close ${active.title}`}
                      onClick={stopShowcase}
                      className="flex size-7 shrink-0 items-center justify-center rounded-[6px] text-ink-muted transition-colors hover:bg-hover hover:text-ink"
                    >
                      <X className="size-4" />
                    </button>
                  </Tooltip.Trigger>
                  <Tooltip.Portal>
                    <Tooltip.Content
                      side="bottom"
                      sideOffset={6}
                      className="survey-surface z-50 rounded-[6px] px-2 py-1 text-[11px] text-ink"
                    >
                      Stop showcase
                    </Tooltip.Content>
                  </Tooltip.Portal>
                </Tooltip.Root>
              )}

              <button
                type="button"
                aria-label={sheetOpen ? "Collapse panel" : "Expand panel"}
                onClick={() => setSheetOpen((open) => !open)}
                className="flex size-7 shrink-0 items-center justify-center rounded-[6px] text-ink-muted transition-colors hover:bg-hover hover:text-ink"
              >
                {sheetOpen ? (
                  <ChevronUp className="size-4" />
                ) : (
                  <ChevronDown className="size-4" />
                )}
              </button>
            </div>

            {/* Collapsible 2-tab Sheet body */}
            {sheetOpen && (
              <Tabs.Root
                value={tab}
                onValueChange={(v) => setTab(v as "showcases" | "styles")}
                className="flex min-h-0 flex-1 flex-col border-t border-rule"
              >
                <div className="shrink-0 px-3 pt-2.5 pb-1">
                  <Tabs.List className="grid grid-cols-2 gap-1 rounded-[8px] bg-well p-1">
                    <Tabs.Trigger
                      value="showcases"
                      className="h-7 rounded-[6px] text-[12px] font-medium text-ink-muted transition-colors data-[state=active]:bg-surface data-[state=active]:text-ink data-[state=active]:ring-1 data-[state=active]:ring-rule"
                    >
                      Showcases
                    </Tabs.Trigger>
                    <Tabs.Trigger
                      value="styles"
                      className="h-7 rounded-[6px] text-[12px] font-medium text-ink-muted transition-colors data-[state=active]:bg-surface data-[state=active]:text-ink data-[state=active]:ring-1 data-[state=active]:ring-rule"
                    >
                      Styles
                    </Tabs.Trigger>
                  </Tabs.List>
                </div>

                <ScrollArea.Root className="min-h-0 flex-1 overflow-hidden">
                  <ScrollArea.Viewport className="size-full max-h-[calc(54vh-96px)] sm:max-h-[calc(100vh-184px)]">
                    {/* Generous p-3 internal gutter keeps focus rings unclipped */}
                    <div className="p-3">
                      <Tabs.Content value="showcases" className="outline-none">
                        {active && !browsingList ? (
                          <div className="space-y-4">
                            <div className="flex items-center justify-between gap-2">
                              <button
                                type="button"
                                onClick={() => setBrowsingList(true)}
                                className="-ml-1.5 inline-flex items-center gap-1 rounded-[6px] px-1.5 py-1 text-[12px] font-medium text-ink-muted transition-colors hover:bg-hover hover:text-ink"
                              >
                                <ChevronLeft className="size-3.5" />
                                <span>All showcases</span>
                              </button>
                              <button
                                type="button"
                                onClick={stopShowcase}
                                className="rounded-[6px] border border-rule px-2 py-0.5 text-[11px] font-medium text-ink-muted transition-colors hover:bg-hover hover:text-ink"
                              >
                                Stop
                              </button>
                            </div>

                            <div className="space-y-1">
                              <h2 className="text-[16px] font-semibold tracking-[-0.01em] text-ink">
                                {active.title}
                              </h2>
                              <p className="text-[12px] leading-relaxed text-ink-muted">
                                {active.description}
                              </p>
                            </div>

                            <div className="space-y-4 border-t border-rule pt-3.5">
                              {active.controls.map((control) => (
                                <ShowcaseControl
                                  key={control.id}
                                  control={control}
                                  cameraFull={state.cameraFull}
                                  onChange={(id, value) =>
                                    bridge.actions.setControl(id, value)
                                  }
                                />
                              ))}
                            </div>
                          </div>
                        ) : (
                          <div className="divide-y divide-rule">
                            {(lab?.showcases ?? []).map((item) => {
                              const isRunning = active?.id === item.id;
                              return (
                                <button
                                  key={item.id}
                                  type="button"
                                  onClick={() => selectShowcase(item.id)}
                                  className={`group flex w-full items-start gap-2.5 rounded-[8px] px-2 py-2 text-left transition-colors ${
                                    isRunning
                                      ? "bg-accent/10"
                                      : "hover:bg-hover"
                                  }`}
                                >
                                  <span
                                    className={`mt-0.5 flex size-7 shrink-0 items-center justify-center rounded-[6px] ${
                                      isRunning
                                        ? "bg-accent text-accent-text"
                                        : "bg-well text-ink-muted group-hover:text-ink"
                                    }`}
                                  >
                                    <ShowcaseIcon
                                      name={item.icon}
                                      className="size-3.5"
                                    />
                                  </span>
                                  <span className="min-w-0 flex-1">
                                    <span className="block text-[13px] font-medium text-ink">
                                      {item.title}
                                    </span>
                                    <span className="mt-0.5 block text-[12px] leading-snug text-ink-muted">
                                      {item.description}
                                    </span>
                                  </span>
                                </button>
                              );
                            })}
                          </div>
                        )}
                      </Tabs.Content>

                      <Tabs.Content value="styles" className="outline-none">
                        <StyleGallery bridge={bridge} state={state} />
                      </Tabs.Content>
                    </div>
                  </ScrollArea.Viewport>
                  <ScrollArea.Scrollbar
                    orientation="vertical"
                    className="flex w-2 touch-none p-0.5 select-none"
                  >
                    <ScrollArea.Thumb className="relative flex-1 rounded-full bg-rule" />
                  </ScrollArea.Scrollbar>
                </ScrollArea.Root>
              </Tabs.Root>
            )}
          </div>
        </aside>

        {/* Top-right Instrument Column: Projection icons + Tools popover + Zoom + Compass */}
        <div className="pointer-events-none fixed top-2 right-2 z-30 flex flex-col items-end gap-2 sm:top-3 sm:right-3">
          {/* 1-click Projection icons */}
          <ToggleGroup.Root
            type="single"
            orientation="vertical"
            aria-label="Map projection"
            value={state.projection ?? ""}
            onValueChange={(next) => {
              bridge.actions.setProjection(
                next ? (next as ProjectionType) : null,
              );
            }}
            className="survey-surface pointer-events-auto flex flex-col gap-0.5 rounded-[12px] p-1"
          >
            {PROJECTIONS.map(({ value, label, Icon }) => {
              const selected = state.projection === value;
              return (
                <Tooltip.Root key={value}>
                  <Tooltip.Trigger asChild>
                    <ToggleGroup.Item
                      value={value}
                      aria-label={label}
                      className={`flex size-8 items-center justify-center rounded-[8px] transition-colors ${
                        selected
                          ? "bg-accent text-accent-text"
                          : "text-ink-muted hover:bg-hover hover:text-ink"
                      }`}
                    >
                      <Icon className="size-4" strokeWidth={1.75} />
                    </ToggleGroup.Item>
                  </Tooltip.Trigger>
                  <Tooltip.Portal>
                    <Tooltip.Content
                      side="left"
                      sideOffset={8}
                      className="survey-surface z-50 rounded-[6px] px-2 py-1 text-[11px] text-ink"
                    >
                      {label}
                    </Tooltip.Content>
                  </Tooltip.Portal>
                </Tooltip.Root>
              );
            })}
          </ToggleGroup.Root>

          {/* Tools Popover (dismisses on primary map click, Escape, or trigger; stays open on map drags) */}
          <Popover.Root open={toolsOpen} onOpenChange={setToolsOpen}>
            <div className="survey-surface pointer-events-auto rounded-[12px] p-1">
              <Tooltip.Root>
                <Tooltip.Trigger asChild>
                  <Popover.Trigger asChild>
                    <button
                      type="button"
                      aria-label="Map tools"
                      className="relative flex size-8 items-center justify-center rounded-[8px] text-ink transition-colors hover:bg-hover"
                    >
                      <SlidersHorizontal
                        className="size-4"
                        strokeWidth={1.75}
                      />
                      {anyToolActive && (
                        <span
                          className="absolute top-1.5 right-1.5 size-1.5 rounded-full bg-accent"
                          aria-hidden="true"
                        />
                      )}
                    </button>
                  </Popover.Trigger>
                </Tooltip.Trigger>
                <Tooltip.Portal>
                  <Tooltip.Content
                    side="left"
                    sideOffset={8}
                    className="survey-surface z-50 rounded-[6px] px-2 py-1 text-[11px] text-ink"
                  >
                    Tools
                  </Tooltip.Content>
                </Tooltip.Portal>
              </Tooltip.Root>
            </div>

            <Popover.Portal>
              <Popover.Content
                side="left"
                align="start"
                sideOffset={10}
                onOpenAutoFocus={(e) => e.preventDefault()}
                onPointerDownOutside={(e) => e.preventDefault()}
                onFocusOutside={(e) => e.preventDefault()}
                onInteractOutside={(e) => e.preventDefault()}
                className="survey-surface pointer-events-auto z-50 w-[264px] space-y-3 rounded-[12px] p-3 text-ink"
              >
                <div className="grid grid-cols-2 gap-1.5">
                  <ToolTile
                    icon={<Grid2x2 className="size-3.5" />}
                    label="Tile grid"
                    active={tools.tile_grid}
                    onClick={() =>
                      bridge.actions.setTool("tile-grid", !tools.tile_grid)
                    }
                  />
                  <ToolTile
                    icon={<SquareDashed className="size-3.5" />}
                    label="Label boxes"
                    active={tools.label_boxes}
                    onClick={() =>
                      bridge.actions.setTool("label-boxes", !tools.label_boxes)
                    }
                  />
                  <ToolTile
                    icon={<Crosshair className="size-3.5" />}
                    label="Inspect"
                    active={tools.inspect}
                    onClick={() =>
                      bridge.actions.setTool("inspect", !tools.inspect)
                    }
                  />
                  <ToolTile
                    icon={<Activity className="size-3.5" />}
                    label="Performance"
                    active={state.telemetry.enabled}
                    onClick={() =>
                      bridge.actions.setTelemetry(!state.telemetry.enabled)
                    }
                  />
                </div>

                <ToolTile
                  icon={<Columns2 className="size-3.5" />}
                  label="Compare with GL JS"
                  active={state.compare}
                  fullWidth
                  onClick={() => bridge.actions.setCompare(!state.compare)}
                />

                <ToolTile
                  icon={<Gauge className="size-3.5" />}
                  label="Cap drape memory"
                  active={state.capDrapeMemory}
                  fullWidth
                  onClick={() =>
                    bridge.actions.setCapDrapeMemory(!state.capDrapeMemory)
                  }
                />

                {state.canSwitchBackend && (
                  <div className="space-y-1.5 border-t border-rule pt-2.5">
                    <div className="text-[12px] font-medium text-ink-muted">
                      Renderer
                    </div>
                    <div className="grid grid-cols-2 gap-1 rounded-[8px] bg-well p-1">
                      {(["webgpu", "webgl2"] as const).map((b) => {
                        const selected = state.backend === b;
                        return (
                          <button
                            key={b}
                            type="button"
                            onClick={() => {
                              if (!selected) bridge.actions.switchBackend();
                            }}
                            className={`h-7 rounded-[6px] text-[12px] font-medium transition-colors ${
                              selected
                                ? "bg-surface text-ink ring-1 ring-rule"
                                : "text-ink-muted hover:text-ink"
                            }`}
                          >
                            {b === "webgpu" ? "WebGPU" : "WebGL 2"}
                          </button>
                        );
                      })}
                    </div>
                  </div>
                )}
              </Popover.Content>
            </Popover.Portal>
          </Popover.Root>

          {/* Zoom + / − and Compass */}
          <div className="survey-surface pointer-events-auto flex flex-col overflow-hidden rounded-[12px]">
            <button
              type="button"
              aria-label="Zoom in"
              onClick={() => bridge.actions.zoomBy(1)}
              className="flex size-10 items-center justify-center text-ink transition-colors hover:bg-hover"
            >
              <Plus className="size-4" strokeWidth={1.75} />
            </button>
            <div className="h-px bg-rule" />
            <button
              type="button"
              aria-label="Zoom out"
              onClick={() => bridge.actions.zoomBy(-1)}
              className="flex size-10 items-center justify-center text-ink transition-colors hover:bg-hover"
            >
              <Minus className="size-4" strokeWidth={1.75} />
            </button>
            <div className="h-px bg-rule" />
            <button
              type="button"
              aria-label="Reset north"
              onClick={() => bridge.actions.resetNorth()}
              className="flex size-10 items-center justify-center text-ink transition-colors hover:bg-hover"
            >
              <svg
                viewBox="0 0 24 24"
                className="size-5 transition-transform duration-75"
                style={{
                  transform: `rotateX(${Math.min(pitch, 60) * 0.6}deg) rotate(${-bearing}deg)`,
                  opacity: compassActive ? 1 : 0.72,
                }}
                aria-hidden="true"
              >
                <path
                  d="M12 3.5 L15.2 12 L12 10.6 L8.8 12 Z"
                  fill="var(--signal)"
                />
                <path
                  d="M12 20.5 L15.2 12 L12 13.4 L8.8 12 Z"
                  fill="var(--ink-muted)"
                />
              </svg>
            </button>
          </div>
        </div>

        {/* Bottom-left Renderer & adaptive Performance Telemetry Strip */}
        <div className="pointer-events-none fixed bottom-16 left-2 z-20 sm:bottom-3 sm:left-3">
          <TelemetryStrip bridge={bridge} state={state} />
        </div>

        {/* Bottom-right Collapsible Attribution */}
        {state.attributions.length > 0 && (
          <div className="pointer-events-none fixed right-2 bottom-16 z-20 sm:right-3 sm:bottom-3">
            <Collapsible.Root open={attrOpen} onOpenChange={setAttrOpen}>
              <div className="survey-surface pointer-events-auto flex max-w-[calc(100vw-116px)] items-center gap-1.5 rounded-[10px] px-2 py-1 text-[11px] text-ink-muted sm:max-w-[420px]">
                <Collapsible.Content className="mln-attribution truncate pl-1">
                  <span
                    dangerouslySetInnerHTML={{
                      __html: state.attributions.join(" | "),
                    }}
                  />
                </Collapsible.Content>
                <Collapsible.Trigger asChild>
                  <button
                    type="button"
                    aria-label="Map attribution"
                    className="flex size-6 shrink-0 items-center justify-center rounded-[6px] text-ink-muted hover:bg-hover hover:text-ink"
                  >
                    <Info className="size-3.5" strokeWidth={1.75} />
                  </button>
                </Collapsible.Trigger>
              </div>
            </Collapsible.Root>
          </div>
        )}

        {/* Anchored Map Popup (Tap inspect or showcase feature tap) */}
        {lab?.popup &&
          (() => {
            const flipBelow = lab.popup.screen_y < 200;
            const top = flipBelow
              ? `clamp(12px, ${Math.round(lab.popup.screen_y) + 14}px, calc(100vh - 200px))`
              : `clamp(200px, ${Math.round(lab.popup.screen_y) - 14}px, calc(100vh - 12px))`;
            return (
              <div
                role="dialog"
                aria-label={lab.popup.title}
                style={{
                  left: `clamp(12px, ${Math.round(lab.popup.screen_x)}px, calc(100vw - 276px))`,
                  top,
                }}
                className={`survey-surface pointer-events-auto fixed z-40 w-[264px] rounded-[12px] p-3 text-ink ${
                  flipBelow ? "" : "-translate-y-full"
                }`}
              >
                <div className="flex items-start justify-between gap-2">
                  <div className="min-w-0">
                    <div className="truncate text-[13px] font-semibold text-ink">
                      {lab.popup.title}
                    </div>
                    {lab.popup.subtitle && (
                      <div className="truncate text-[11px] text-ink-muted">
                        {lab.popup.subtitle}
                      </div>
                    )}
                  </div>
                  <button
                    type="button"
                    aria-label="Dismiss popup"
                    onClick={() => bridge.actions.clearPopup()}
                    className="flex size-6 shrink-0 items-center justify-center rounded-[6px] text-ink-muted hover:bg-hover hover:text-ink"
                  >
                    <X className="size-3.5" />
                  </button>
                </div>
                {lab.popup.rows.length > 0 && (
                  <dl className="mt-2 space-y-1 border-t border-rule pt-2 text-[11px]">
                    {lab.popup.rows.map(([k, v]) => (
                      <div
                        key={k}
                        className="flex items-baseline justify-between gap-2"
                      >
                        <dt className="shrink-0 text-ink-muted">{k}</dt>
                        <dd className="truncate text-right font-mono text-ink tabular-nums">
                          {v}
                        </dd>
                      </div>
                    ))}
                  </dl>
                )}
              </div>
            );
          })()}
      </div>
    </Tooltip.Provider>
  );
}

function ToolTile({
  icon,
  label,
  active,
  fullWidth = false,
  onClick,
}: {
  icon: React.ReactNode;
  label: string;
  active: boolean;
  fullWidth?: boolean;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      aria-pressed={active}
      onClick={onClick}
      className={`flex h-9 items-center gap-2 rounded-[8px] border px-2.5 text-[12px] font-medium transition-colors ${
        fullWidth ? "w-full justify-center" : ""
      } ${
        active
          ? "border-accent bg-accent/12 text-accent"
          : "border-rule bg-surface text-ink hover:bg-hover"
      }`}
    >
      {icon}
      <span className="truncate">{label}</span>
    </button>
  );
}
