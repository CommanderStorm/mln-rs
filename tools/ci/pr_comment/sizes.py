"""Binary size snapshot parsing, loading, and Markdown rendering."""

from __future__ import annotations

import dataclasses
import json
import pathlib

from tools.ci.pr_comment.markdown import escape_md, format_delta, format_kib

MAX_CRATE_ROWS = 10

# Display order for binary size tables (unknown modules sort alphabetically after).
SIZE_ORDER = (
    "maplibre_native_c_bg.wasm",
    "libmaplibre_native_c.so",
    "mln_web_bg.wasm",
    "mln_web_webgl_bg.wasm",
    "mln_web_shaper_bg.wasm",
)

# Short human-readable labels for the summary line.
PRIMARY_SIZE_MODULES = (
    "maplibre_native_c_bg.wasm",
    "libmaplibre_native_c.so",
)


@dataclasses.dataclass(frozen=True)
class SizeSnapshot:
    kind: str  # "wasm" | "native"
    name: str
    total: int
    compressed: int
    compressed_label: str  # "brotli" | "gzip"
    breakdown: dict[str, int]  # crates (wasm) or sections (native)


@dataclasses.dataclass(frozen=True)
class SizeEntry:
    current: SizeSnapshot
    base: SizeSnapshot | None
    base_sha: str | None


def parse_size_snapshot(payload: dict) -> SizeSnapshot | None:
    """Parse a JSON snapshot written by `binary-size --emit-json`."""
    if not isinstance(payload, dict) or payload.get("format") != 1:
        return None
    kind = payload.get("kind")
    name = payload.get("name")
    total = payload.get("total")
    if kind not in {"wasm", "native"} or not isinstance(name, str) or not isinstance(total, int):
        return None
    if kind == "wasm":
        compressed = payload.get("brotli")
        compressed_label = "brotli"
        raw_breakdown = payload.get("crates")
    else:
        compressed = payload.get("gzip")
        compressed_label = "gzip"
        raw_breakdown = payload.get("sections")
    if not isinstance(compressed, int):
        return None
    breakdown: dict[str, int] = {}
    if isinstance(raw_breakdown, dict):
        for key, value in raw_breakdown.items():
            if isinstance(key, str) and isinstance(value, int):
                breakdown[key] = value
    return SizeSnapshot(
        kind=kind,
        name=name,
        total=total,
        compressed=compressed,
        compressed_label=compressed_label,
        breakdown=breakdown,
    )


def load_size_snapshots(files: list[pathlib.Path]) -> dict[str, SizeSnapshot]:
    snapshots: dict[str, SizeSnapshot] = {}
    for path in files:
        if path.suffix != ".json":
            continue
        try:
            payload = json.loads(path.read_text())
        except (OSError, json.JSONDecodeError):
            continue
        snapshot = parse_size_snapshot(payload)
        if snapshot is not None:
            snapshots[snapshot.name] = snapshot
    return snapshots


def _size_sort_key(entry: SizeEntry) -> tuple[int, str]:
    try:
        idx = SIZE_ORDER.index(entry.current.name)
    except ValueError:
        idx = len(SIZE_ORDER)
    return (idx, entry.current.name)


def _display_module_name(name: str) -> str:
    if name.endswith("_bg.wasm"):
        return name[: -len("_bg.wasm")] + ".wasm"
    return name


def render_size_row(sizes: list[SizeEntry]) -> tuple[str, str | None]:
    ordered = sorted(sizes, key=_size_sort_key)
    primary = [entry for entry in ordered if entry.current.name in PRIMARY_SIZE_MODULES]
    highlights = primary or ordered[:2]

    headline_parts: list[str] = []
    for entry in highlights:
        cur = entry.current
        label = escape_md(_display_module_name(cur.name))
        if cur.kind == "wasm":
            metric_val = cur.compressed
            base_val = entry.base.compressed if entry.base else None
            unit_note = f" {cur.compressed_label}"
        else:
            metric_val = cur.total
            base_val = entry.base.total if entry.base else None
            unit_note = ""
        if base_val is None:
            headline_parts.append(f"`{label}`: **{format_kib(metric_val)}**{unit_note}")
        elif base_val == metric_val:
            headline_parts.append(f"`{label}`: **{format_kib(metric_val)}**{unit_note} (no change)")
        else:
            headline_parts.append(
                f"`{label}`: **{format_kib(metric_val)}**{unit_note} (**{format_delta(base_val, metric_val)}**)"
            )

    summary = " · ".join(headline_parts)
    if all(entry.base is None for entry in ordered):
        summary += " *(no `main` baseline yet)*"

    any_change = any(
        entry.base is None
        or entry.current.total != entry.base.total
        or entry.current.compressed != entry.base.compressed
        for entry in ordered
    )
    if not any_change and len(ordered) == 1:
        return summary, None

    base_shas = sorted({entry.base_sha[:7] for entry in ordered if entry.base_sha})
    if len(base_shas) == 1:
        heading = f"Binary size breakdown (vs `main` @ `{base_shas[0]}`)"
    elif base_shas:
        heading = f"Binary size breakdown (vs `main` @ {', '.join(f'`{s}`' for s in base_shas)})"
    else:
        heading = "Binary size breakdown"

    lines: list[str] = [
        f"<details><summary>{heading}</summary>",
        "",
        "| Binary | Raw | Δ Raw | Compressed | Δ Compressed |",
        "| --- | ---: | ---: | ---: | ---: |",
    ]
    for entry in ordered:
        cur = entry.current
        label = escape_md(_display_module_name(cur.name))
        raw_now = format_kib(cur.total)
        comp_now = f"{format_kib(cur.compressed)} ({cur.compressed_label})"
        if entry.base is None:
            raw_delta = "—"
            comp_delta = "—"
        else:
            raw_delta = format_delta(entry.base.total, cur.total)
            comp_delta = format_delta(entry.base.compressed, cur.compressed)
        lines.append(f"| `{label}` | {raw_now} | {raw_delta} | {comp_now} | {comp_delta} |")

    for entry in primary:
        if entry.base is None:
            continue
        diffs: list[tuple[str, int, int]] = []
        keys = set(entry.base.breakdown) | set(entry.current.breakdown)
        for key in keys:
            old = entry.base.breakdown.get(key, 0)
            new = entry.current.breakdown.get(key, 0)
            if old != new:
                diffs.append((key, old, new))
        if not diffs:
            continue
        diffs.sort(key=lambda item: (-abs(item[2] - item[1]), item[0]))
        sub_label = "crates" if entry.current.kind == "wasm" else "sections"
        mod_label = escape_md(_display_module_name(entry.current.name))
        lines.extend(
            [
                "",
                f"**Top changed {sub_label} in `{mod_label}`**",
                "",
                f"| {sub_label[:-1].capitalize()} | Base | PR | Δ |",
                "| --- | ---: | ---: | ---: |",
            ]
        )
        for key, old, new in diffs[:MAX_CRATE_ROWS]:
            lines.append(
                f"| `{escape_md(key)}` | {format_kib(old)} | {format_kib(new)} | {format_delta(old, new)} |"
            )

    lines.append("")
    lines.append("</details>")
    return summary, "\n".join(lines)
