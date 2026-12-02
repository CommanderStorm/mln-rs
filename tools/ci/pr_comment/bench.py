"""Benchmark comparison JSON parsing, loading, and Markdown rendering."""

from __future__ import annotations

import dataclasses
import json
import pathlib

from tools.ci.pr_comment.markdown import escape_md

MAX_BENCH_ROWS = 40


@dataclasses.dataclass(frozen=True)
class BenchMover:
    scenario: str
    metric: str
    unit: str
    base: float
    candidate: float
    change: float | None
    noise: float | None
    moved: str  # "more" | "less"


@dataclasses.dataclass(frozen=True)
class BenchReport:
    base_commit: str
    total_scenarios: int
    environment: str | None
    own_harness: bool
    not_comparable: int
    movers: list[BenchMover]


def _format_bench_value(unit: str, value: float) -> str:
    if unit == "bytes":
        abs_v = abs(value)
        if abs_v >= 1024 * 1024:
            return f"{value / (1024 * 1024):.2f} MiB"
        if abs_v >= 1024:
            return f"{value / 1024:.1f} KiB"
        return f"{round(value):,} B"
    if unit == "ms":
        return f"{value:.2f} ms"
    abs_v = abs(value)
    if abs_v >= 1_000_000_000:
        return f"{value / 1_000_000_000:.2f} G"
    if abs_v >= 1_000_000:
        return f"{value / 1_000_000:.2f} M"
    if abs_v >= 10_000:
        return f"{value / 1_000:.1f} k"
    if abs_v == int(abs_v):
        return f"{int(value):,}"
    return f"{value:.2f}"


def _format_bench_pct(fraction: float | None, *, signed: bool) -> str:
    if fraction is None:
        return "—"
    if fraction == float("inf"):
        return "new"
    if fraction == float("-inf"):
        return "gone"
    pct = fraction * 100.0
    digits = 2 if abs(pct) < 1.0 else 1
    return f"{pct:+.{digits}f}%" if signed else f"{pct:.{digits}f}%"


def _format_bench_env(env: dict | None) -> str | None:
    if not isinstance(env, dict):
        return None
    parts: list[str] = []
    os_name = env.get("os")
    arch = env.get("arch")
    if isinstance(os_name, str) and os_name:
        short_os = os_name.split()[0].lower()
        parts.append(f"{short_os}-{arch}" if isinstance(arch, str) and arch else short_os)
    gpu = env.get("gpu")
    if isinstance(gpu, dict):
        backend = gpu.get("backend")
        name = gpu.get("name")
        if isinstance(backend, str) and backend:
            if isinstance(name, str) and "llvmpipe" in name.lower():
                parts.append(f"{backend} / llvmpipe")
            elif isinstance(name, str) and "lavapipe" in name.lower():
                parts.append(f"{backend} / lavapipe")
            elif gpu.get("software"):
                parts.append(f"{backend} / software")
            else:
                parts.append(backend)
    return " · ".join(parts) if parts else None


def parse_bench_report(payload: dict) -> BenchReport | None:
    """Parse `mln-bench compare --json` output into a summary of moved count metrics."""
    if not isinstance(payload, dict):
        return None
    base_commit = payload.get("base_commit")
    scenarios = payload.get("scenarios")
    if not isinstance(base_commit, str) or not isinstance(scenarios, list):
        return None

    harness = payload.get("harness")
    base_harness = payload.get("base_harness")
    own_harness = (
        isinstance(harness, str)
        and isinstance(base_harness, str)
        and harness != base_harness
    )

    env_label: str | None = None
    not_comparable = 0
    movers: list[BenchMover] = []

    for scenario in scenarios:
        if not isinstance(scenario, dict):
            continue
        if env_label is None or (isinstance(scenario.get("environment"), dict) and scenario["environment"].get("gpu")):
            candidate_env = _format_bench_env(scenario.get("environment"))
            if candidate_env is not None:
                env_label = candidate_env
        if scenario.get("not_comparable"):
            not_comparable += 1
            continue
        scen_name = scenario.get("scenario")
        metrics = scenario.get("metrics")
        if not isinstance(scen_name, str) or not isinstance(metrics, list):
            continue
        for metric in metrics:
            if not isinstance(metric, dict):
                continue
            # Only flag deterministic count metrics on CI runners; wall/GPU times
            # on shared VMs and software rasterizers are noisy.
            if metric.get("kind") != "count":
                continue
            moved = metric.get("moved")
            if moved not in {"more", "less"}:
                continue
            base_val = metric.get("base")
            cand_val = metric.get("candidate")
            name = metric.get("name")
            unit = metric.get("unit", "count")
            if (
                not isinstance(name, str)
                or not isinstance(unit, str)
                or not isinstance(base_val, (int, float))
                or not isinstance(cand_val, (int, float))
            ):
                continue
            change = metric.get("change")
            noise = metric.get("noise")
            movers.append(
                BenchMover(
                    scenario=scen_name,
                    metric=name,
                    unit=unit,
                    base=float(base_val),
                    candidate=float(cand_val),
                    change=float(change) if isinstance(change, (int, float)) else None,
                    noise=float(noise) if isinstance(noise, (int, float)) else None,
                    moved=moved,
                )
            )

    return BenchReport(
        base_commit=base_commit,
        total_scenarios=len(scenarios),
        environment=env_label,
        own_harness=own_harness,
        not_comparable=not_comparable,
        movers=movers,
    )


def load_bench_report(files: list[pathlib.Path]) -> BenchReport | None:
    for path in files:
        if path.name != "bench-report.json":
            continue
        try:
            payload = json.loads(path.read_text())
        except (OSError, json.JSONDecodeError):
            return None
        return parse_bench_report(payload)
    return None


def render_bench_row(bench: BenchReport) -> tuple[str, str | None]:
    short_base = bench.base_commit[:7]
    ctx_parts: list[str] = []
    if bench.environment:
        ctx_parts.append(f"`{escape_md(bench.environment)}`")
    ctx_parts.append(f"vs `{short_base}`")
    ctx = ", ".join(ctx_parts)

    if not bench.movers:
        summary = f"No count changes beyond noise across {bench.total_scenarios} scenarios ({ctx})"
        if bench.not_comparable:
            summary += f" · {bench.not_comparable} not comparable"
        return summary, None

    moved_scenarios = len({m.scenario for m in bench.movers})
    more = sum(1 for m in bench.movers if m.moved == "more")
    less = sum(1 for m in bench.movers if m.moved == "less")
    dir_parts: list[str] = []
    if more:
        dir_parts.append(f"{more} more")
    if less:
        dir_parts.append(f"{less} less")
    dirs = ", ".join(dir_parts)
    summary = (
        f"**{len(bench.movers)} moved** ({dirs}) across {moved_scenarios} of "
        f"{bench.total_scenarios} scenarios ({ctx})"
    )

    ordered = sorted(
        bench.movers,
        key=lambda m: (-(abs(m.change) if m.change is not None else 0.0), m.scenario, m.metric),
    )
    lines: list[str] = [
        f"<details><summary>Benchmark changes ({len(bench.movers)} "
        f"{'metric' if len(bench.movers) == 1 else 'metrics'} across {moved_scenarios} "
        f"{'scenario' if moved_scenarios == 1 else 'scenarios'})</summary>",
        "",
        "| Scenario | Metric | Base | PR | Δ | Noise | Moved |",
        "| --- | --- | ---: | ---: | ---: | ---: | --- |",
    ]
    for m in ordered[:MAX_BENCH_ROWS]:
        lines.append(
            f"| `{escape_md(m.scenario)}` | `{escape_md(m.metric)}` | "
            f"{_format_bench_value(m.unit, m.base)} | "
            f"{_format_bench_value(m.unit, m.candidate)} | "
            f"{_format_bench_pct(m.change, signed=True)} | "
            f"{_format_bench_pct(m.noise, signed=False)} | {m.moved} |"
        )
    if len(ordered) > MAX_BENCH_ROWS:
        lines.append(f"\n*…and {len(ordered) - MAX_BENCH_ROWS} more moved metrics.*")
    notes: list[str] = ["Lower is better for every metric."]
    if bench.own_harness:
        notes.append("Harness differed from base.")
    if bench.not_comparable:
        notes.append(f"{bench.not_comparable} scenarios were not comparable.")
    lines.append("")
    lines.append(f"*{' '.join(notes)}*")
    lines.append("")
    lines.append("</details>")
    return summary, "\n".join(lines)
