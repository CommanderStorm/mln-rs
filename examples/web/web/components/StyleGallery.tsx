import { useEffect, useMemo, useRef, useState } from "react";

import type { BridgeState, MapBridge } from "../map-bridge.ts";
import { type PreviewSession, startPreviewSession } from "../previews.ts";
import { STYLES, type Style } from "../styles.ts";

const PREVIEW_WIDTH = 142;
const PREVIEW_HEIGHT = 88;

function groupedStyles(): [string, Style[]][] {
  const counts = new Map<string, number>();
  for (const style of STYLES) {
    counts.set(style.provider, (counts.get(style.provider) ?? 0) + 1);
  }
  const groups = new Map<string, Style[]>();
  for (const style of STYLES) {
    const heading =
      (counts.get(style.provider) ?? 0) > 1 ? style.provider : "Other";
    const list = groups.get(heading);
    if (list) list.push(style);
    else groups.set(heading, [style]);
  }
  return [...groups.entries()];
}

export function StyleGallery({
  bridge,
  state,
}: {
  bridge: MapBridge;
  state: BridgeState;
}) {
  const groups = useMemo(() => groupedStyles(), []);
  const canvasMap = useRef(new Map<string, HTMLCanvasElement>());
  const sessionRef = useRef<PreviewSession | null>(null);
  const [customUrl, setCustomUrl] = useState("");

  useEffect(() => {
    const orderedCanvases: HTMLCanvasElement[] = [];
    for (const style of STYLES) {
      const id = style.key ?? style.name;
      const el = canvasMap.current.get(id);
      if (!el) return;
      orderedCanvases.push(el);
    }
    const cfg = bridge.actions.getPreviewConfig();
    const session = startPreviewSession({
      styles: STYLES,
      canvases: orderedCanvases,
      backend: cfg.backend,
      module: bridge.actions.getPreviewModule(),
      tileWorkers: cfg.tileWorkers,
      width: PREVIEW_WIDTH,
      height: PREVIEW_HEIGHT,
      ratio: state.ratio,
      camera: state.camera,
      currentStyleKey: state.styleKey,
      mapSize: state.mapSize,
      projection: state.projection,
      fallbackFontFaces: cfg.fallbackFontFaces,
      localIdeographs: cfg.localIdeographs,
    });
    sessionRef.current = session;
    return () => {
      session.stop();
      sessionRef.current = null;
    };
    // Mount once per Styles tab activation; live updates flow via effects below.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [bridge]);

  useEffect(() => {
    sessionRef.current?.setCamera(state.camera, state.styleKey, state.mapSize);
  }, [state.camera, state.styleKey, state.mapSize]);

  useEffect(() => {
    sessionRef.current?.setProjection(state.projection);
  }, [state.projection]);

  const activeOwnsStyle = state.lab?.active?.owns_style === true;

  return (
    <div className="space-y-4">
      {activeOwnsStyle && (
        <div className="rounded-[8px] bg-well px-3 py-2 text-[12px] text-ink-muted">
          Choosing a style ends the current showcase.
        </div>
      )}

      {groups.map(([provider, styles]) => (
        <section key={provider} className="space-y-2">
          <h3 className="text-[12px] font-medium text-ink-muted">{provider}</h3>
          <div className="grid grid-cols-2 gap-2.5">
            {styles.map((style) => {
              const selected = !activeOwnsStyle && state.styleKey === style.key;
              return (
                <button
                  key={style.key}
                  type="button"
                  aria-current={selected ? "true" : undefined}
                  onClick={() => bridge.actions.selectStyle(style)}
                  className={`group overflow-hidden rounded-[8px] border text-left transition-colors ${
                    selected
                      ? "border-accent ring-2 ring-accent/35"
                      : "border-rule hover:border-ink-muted"
                  }`}
                >
                  <div
                    className="relative w-full overflow-hidden bg-well"
                    style={{
                      aspectRatio: `${PREVIEW_WIDTH} / ${PREVIEW_HEIGHT}`,
                    }}
                  >
                    <canvas
                      ref={(node) => {
                        const id = style.key ?? style.name;
                        if (node) canvasMap.current.set(id, node);
                        else canvasMap.current.delete(id);
                      }}
                      className="block size-full"
                    />
                  </div>
                  <div className="bg-surface px-2 py-1.5">
                    <div className="truncate text-[12px] font-medium text-ink">
                      {style.name}
                    </div>
                  </div>
                </button>
              );
            })}
          </div>
        </section>
      ))}

      <form
        className="space-y-1.5 border-t border-rule pt-3"
        onSubmit={(e) => {
          e.preventDefault();
          const url = customUrl.trim();
          if (url) bridge.actions.selectStyleUrl(url);
        }}
      >
        <label
          htmlFor="custom-style-url"
          className="block text-[12px] font-medium text-ink-muted"
        >
          Open style from URL
        </label>
        <div className="flex gap-1.5">
          <input
            id="custom-style-url"
            type="url"
            value={customUrl}
            onChange={(e) => setCustomUrl(e.target.value)}
            placeholder="https://…/style.json"
            className="h-8 min-w-0 flex-1 rounded-[8px] border border-rule bg-surface px-2.5 font-mono text-[11px] text-ink placeholder:font-sans placeholder:text-ink-muted focus:border-accent"
          />
          <button
            type="submit"
            className="h-8 rounded-[8px] border border-rule bg-surface px-2.5 text-[12px] font-medium text-ink hover:bg-hover"
          >
            Load
          </button>
        </div>
      </form>
    </div>
  );
}
