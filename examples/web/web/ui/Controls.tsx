import { Check, MapPin, Pause, Play, Search, X } from "lucide-react";
import { RadioGroup, Slider, Switch, ToggleGroup } from "radix-ui";
import { useEffect, useRef, useState } from "react";

import type {
  CameraField,
  CameraFull,
  LabControl,
  LabControlValue,
} from "../protocol.ts";
import { ShowcaseIcon } from "./icons.tsx";

function liveCameraValue(field: CameraField, full: CameraFull): number {
  switch (field) {
    case "pitch":
      return full[4];
    case "bearing": {
      const b = ((((full[3] + 180) % 360) + 360) % 360) - 180;
      return b;
    }
    case "roll":
      return full[5];
    case "fov":
      return full[6];
  }
}

function formatNumber(value: number, step: number, unit: string): string {
  const decimals = step < 0.1 ? 2 : step < 1 ? 1 : 0;
  const formatted = value.toFixed(decimals);
  return unit ? `${formatted}${unit}` : formatted;
}

export function ShowcaseControl({
  control,
  cameraFull,
  onChange,
}: {
  control: LabControl;
  cameraFull: CameraFull;
  onChange: (id: string, value: LabControlValue) => void;
}) {
  switch (control.type) {
    case "segmented": {
      const compact = control.style === "compact";

      return (
        <div className="space-y-1.5">
          {control.label && (
            <div className="text-[12px] font-medium text-ink-muted">
              {control.label}
            </div>
          )}
          <ToggleGroup.Root
            type="single"
            value={control.value}
            onValueChange={(next) => {
              if (next) onChange(control.id, { type: "string", value: next });
            }}
            className="grid grid-flow-col auto-cols-fr gap-1 rounded-[8px] bg-well p-1"
          >
            {control.options.map((opt) => {
              const selected = opt.value === control.value;
              return (
                <ToggleGroup.Item
                  key={opt.value}
                  value={opt.value}
                  className={`flex items-center justify-center gap-1.5 rounded-[6px] font-medium transition-colors ${
                    compact ? "h-8 px-1 text-[12px]" : "h-8 px-2 text-[12px]"
                  } ${
                    selected
                      ? "bg-surface text-ink ring-1 ring-rule"
                      : "text-ink-muted hover:text-ink"
                  }`}
                >
                  {opt.icon && (
                    <ShowcaseIcon name={opt.icon} className="size-3.5" />
                  )}
                  <span className="truncate">{opt.label}</span>
                </ToggleGroup.Item>
              );
            })}
          </ToggleGroup.Root>
        </div>
      );
    }

    case "slider": {
      const value = control.live
        ? liveCameraValue(control.live, cameraFull)
        : control.value;
      const clamped = Math.min(control.max, Math.max(control.min, value));
      const readout =
        control.display ?? formatNumber(clamped, control.step, control.unit);
      return (
        <div className="space-y-2">
          <div className="flex items-baseline justify-between gap-2">
            <span className="text-[13px] font-medium text-ink">
              {control.label}
            </span>
            <span className="font-mono text-[11px] font-medium text-ink-muted tabular-nums">
              {readout}
            </span>
          </div>
          <Slider.Root
            className="relative flex h-5 w-full touch-none select-none items-center"
            value={[clamped]}
            min={control.min}
            max={control.max}
            step={control.step}
            onValueChange={([next]) => {
              if (next !== undefined) {
                onChange(control.id, { type: "number", value: next });
              }
            }}
          >
            <Slider.Track className="relative h-1.5 grow overflow-hidden rounded-full bg-well">
              <Slider.Range className="absolute h-full bg-accent" />
            </Slider.Track>
            <Slider.Thumb
              aria-label={control.label}
              className="block size-4 rounded-full border-2 border-accent bg-surface transition-transform hover:scale-110"
            />
          </Slider.Root>
        </div>
      );
    }

    case "switch":
      return (
        <label className="flex cursor-pointer items-center justify-between gap-3 py-0.5">
          <span className="text-[13px] font-medium text-ink">
            {control.label}
          </span>
          <Switch.Root
            checked={control.value}
            onCheckedChange={(checked) =>
              onChange(control.id, { type: "bool", value: checked })
            }
            className="relative h-5 w-9 shrink-0 rounded-full bg-well transition-colors data-[state=checked]:bg-accent"
          >
            <Switch.Thumb className="block size-4 translate-x-0.5 rounded-full bg-surface shadow-xs transition-transform data-[state=checked]:translate-x-[18px]" />
          </Switch.Root>
        </label>
      );

    case "swatches":
      return (
        <div className="space-y-1.5">
          <div className="text-[12px] font-medium text-ink-muted">
            {control.label}
          </div>
          <RadioGroup.Root
            value={control.value.toLowerCase()}
            onValueChange={(next) =>
              onChange(control.id, { type: "string", value: next })
            }
            className="flex flex-wrap items-center gap-2 py-0.5"
          >
            {control.presets.map((hex) => {
              const selected =
                hex.toLowerCase() === control.value.toLowerCase();
              return (
                <RadioGroup.Item
                  key={hex}
                  value={hex.toLowerCase()}
                  aria-label={`${control.label} ${hex}`}
                  style={{ backgroundColor: hex }}
                  className={`flex size-7 items-center justify-center rounded-[6px] border transition-transform hover:scale-105 ${
                    selected
                      ? "border-accent ring-2 ring-accent ring-offset-2 ring-offset-[var(--ring-offset)]"
                      : "border-black/15"
                  }`}
                >
                  {selected && (
                    <Check
                      className="size-3.5 text-white drop-shadow-[0_1px_1px_rgba(0,0,0,0.65)]"
                      strokeWidth={2.5}
                    />
                  )}
                </RadioGroup.Item>
              );
            })}
          </RadioGroup.Root>
        </div>
      );

    case "search":
      return (
        <SearchControl
          id={control.id}
          label={control.label}
          value={control.value}
          placeholder={control.placeholder}
          onChange={onChange}
        />
      );

    case "places":
      return (
        <div className="space-y-1.5">
          {control.label && (
            <div className="text-[12px] font-medium text-ink-muted">
              {control.label}
            </div>
          )}
          <div className="divide-y divide-rule overflow-hidden rounded-[8px] border border-rule bg-surface">
            {control.items.map((item) => {
              const active = control.active === item.id;
              return (
                <button
                  key={item.id}
                  type="button"
                  onClick={() =>
                    onChange(control.id, { type: "string", value: item.id })
                  }
                  className={`flex w-full items-center justify-between gap-2 px-3 py-2 text-left transition-colors ${
                    active ? "bg-accent/10 text-ink" : "hover:bg-hover text-ink"
                  }`}
                >
                  <span className="flex items-center gap-2 text-[13px] font-medium">
                    <MapPin
                      className={`size-3.5 shrink-0 ${active ? "text-accent" : "text-ink-muted"}`}
                      strokeWidth={1.75}
                    />
                    {item.name}
                  </span>
                  {item.subtitle && (
                    <span className="text-[11px] text-ink-muted">
                      {item.subtitle}
                    </span>
                  )}
                </button>
              );
            })}
          </div>
        </div>
      );

    case "play":
      return (
        <button
          type="button"
          onClick={() => onChange(control.id, { type: "trigger" })}
          className={`flex h-9 w-full items-center justify-center gap-2 rounded-[8px] text-[13px] font-medium transition-colors ${
            control.playing
              ? "border border-rule bg-surface text-ink hover:bg-hover"
              : "bg-accent text-accent-text hover:opacity-92"
          }`}
        >
          {control.playing ? (
            <>
              <Pause className="size-3.5" />
              <span>{control.pause_label}</span>
            </>
          ) : (
            <>
              <Play className="size-3.5" />
              <span>{control.play_label}</span>
            </>
          )}
        </button>
      );

    case "stat":
      return (
        <div className="flex items-center justify-between gap-2 rounded-[8px] bg-well px-3 py-2 text-[12px] text-ink-muted">
          <span className="tabular-nums">{control.text}</span>
        </div>
      );
  }
}

function SearchControl({
  id,
  label,
  value,
  placeholder,
  onChange,
}: {
  id: string;
  label: string;
  value: string;
  placeholder: string;
  onChange: (id: string, value: LabControlValue) => void;
}) {
  const [draft, setDraft] = useState(value);
  const pending = useRef<string[]>([]);

  useEffect(() => {
    const idx = pending.current.indexOf(value);
    if (idx !== -1) {
      pending.current.splice(0, idx + 1);
      return;
    }
    pending.current = [];
    setDraft(value);
  }, [value]);

  const update = (next: string) => {
    pending.current.push(next);
    setDraft(next);
    onChange(id, { type: "string", value: next });
  };

  return (
    <div className="space-y-1.5">
      {label && (
        <label
          htmlFor={`ctrl-${id}`}
          className="block text-[12px] font-medium text-ink-muted"
        >
          {label}
        </label>
      )}
      <div className="relative flex items-center">
        <Search
          className="pointer-events-none absolute left-2.5 size-3.5 text-ink-muted"
          strokeWidth={1.75}
        />
        <input
          id={`ctrl-${id}`}
          type="text"
          value={draft}
          placeholder={placeholder}
          onChange={(e) => update(e.target.value)}
          className="h-9 w-full rounded-[8px] border border-rule bg-surface pl-8 pr-8 font-mono text-[12px] text-ink placeholder:font-sans placeholder:text-ink-muted focus:border-accent"
        />
        {draft && (
          <button
            type="button"
            aria-label="Clear search"
            onClick={() => update("")}
            className="absolute right-1.5 flex size-6 items-center justify-center rounded-[6px] text-ink-muted hover:bg-hover hover:text-ink"
          >
            <X className="size-3.5" />
          </button>
        )}
      </div>
    </div>
  );
}
