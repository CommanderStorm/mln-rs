"""Render and upsert the single CI summary comment on a pull request."""

from __future__ import annotations

import dataclasses
import json
import os
import pathlib
import re
import subprocess
import tempfile
import urllib.parse
from typing import Iterable

from tools.ci.baseline import (
    download_main_baseline,
    gh_api_bytes,
    gh_api_json,
    safe_extract_zip,
)

MARKER = "<!-- mln-ci-report -->"
PAGES_HOST = "mln-rs.pages.dev"
MAX_UNCOVERED_FILES = 25
MAX_RANGES_PER_FILE = 10
MAX_CRATE_ROWS = 10
MAX_BENCH_ROWS = 40
MAX_EXPECTATION_TESTS = 20

# The render tests' extra expected images, by test id, and why each exists
# (tools/render-test/README.md).
EXPECTATIONS_DIR = "tools/render-test/expectations/"
EXPECTATION_REASONS = EXPECTATIONS_DIR + "reasons.json"
# The script that pins the style spec's tests, and the tests' path in the
# style spec's repository.
STYLE_SPEC_PIN = ".config/mise/tasks/deps/style-spec-tests"
STYLE_SPEC_REPO = "maplibre/maplibre-style-spec"
STYLE_SPEC_TESTS = "test/integration/render/tests/"
RAW_HOST = "raw.githubusercontent.com"
MAX_COMMENT_CHARS = 60_000

# Top-level source directories used to normalize absolute paths emitted by
# cargo-llvm-cov across Linux, macOS, and Windows runners.
REPO_ROOT_DIRS = ("crates/", "src/", "examples/", "tools/", "vendor/")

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

HUNK_RE = re.compile(r"^@@ -\d+(?:,\d+)? \+(\d+)(?:,(\d+))? @@")


@dataclasses.dataclass(frozen=True)
class PreviewInfo:
    alias_url: str | None
    deployment_url: str | None


@dataclasses.dataclass(frozen=True)
class PatchCoverage:
    covered: int
    coverable: int
    missed_by_file: dict[str, list[int]]
    truncated_files: list[str]

    @property
    def missed(self) -> int:
        return self.coverable - self.covered

    @property
    def percent(self) -> float | None:
        if self.coverable == 0:
            return None
        return 100.0 * self.covered / self.coverable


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


@dataclasses.dataclass(frozen=True)
class ExpectationChange:
    """A test whose extra expected images the pull request adds, changes or removes."""

    test_id: str
    status: str  # "added" | "changed" | "removed"
    reason: str | None
    # Raw image URLs: the style spec's own images of the test, and the extra
    # images before and after the pull request.
    spec: list[str]
    before: list[str]
    after: list[str]


@dataclasses.dataclass(frozen=True)
class RenderExpectations:
    changes: list[ExpectationChange]
    # Test ids whose extra images a render run found unneeded: the test
    # passes on its own images alone. Each with the runs that found it.
    unneeded: dict[str, list[str]]


@dataclasses.dataclass(frozen=True)
class ReportData:
    repository: str
    pr_number: int
    head_sha: str
    run_url: str
    is_fork: bool
    preview: PreviewInfo | None = None
    coverage: PatchCoverage | None = None
    sizes: list[SizeEntry] = dataclasses.field(default_factory=list)
    bench: BenchReport | None = None
    expectations: RenderExpectations | None = None


def escape_md(text: str) -> str:
    """Escape untrusted text for safe inclusion inside Markdown tables/links."""
    return (
        text.replace("\\", "\\\\")
        .replace("|", "\\|")
        .replace("[", "\\[")
        .replace("]", "\\]")
        .replace("<", "&lt;")
        .replace(">", "&gt;")
        .replace("\r", " ")
        .replace("\n", " ")
    )


def literal_md(text: str) -> str:
    """Untrusted text as literal Markdown: every character that could format,
    link or mention escaped, and line breaks flattened."""
    out: list[str] = []
    for ch in text.replace("\r", " ").replace("\n", " "):
        if ch == "<":
            out.append("&lt;")
        elif ch == ">":
            out.append("&gt;")
        elif ch == "&":
            out.append("&amp;")
        elif ch in "\\`*_{}[]()#+-.!|~@:$":
            out.append("\\" + ch)
        else:
            out.append(ch)
    return "".join(out)


def sanitize_preview_url(url: str | None) -> str | None:
    """Allow only HTTPS URLs hosted on mln-rs.pages.dev."""
    if not url or not isinstance(url, str):
        return None
    cleaned = url.strip()
    parsed = urllib.parse.urlparse(cleaned)
    if parsed.scheme != "https" or not parsed.hostname:
        return None
    host = parsed.hostname.lower()
    if host != PAGES_HOST and not host.endswith(f".{PAGES_HOST}"):
        return None
    if parsed.username or parsed.password:
        return None
    if any(ch in cleaned for ch in " \t\r\n<>()[]"):
        return None
    return cleaned


def sanitize_raw_url(url: object) -> str | None:
    """Allow only HTTPS URLs of raw.githubusercontent.com that need no escaping in HTML."""
    if not isinstance(url, str):
        return None
    parsed = urllib.parse.urlparse(url)
    if parsed.scheme != "https" or parsed.hostname != RAW_HOST or parsed.username or parsed.password:
        return None
    if any(ch in url for ch in " \t\r\n<>()[]\"'`"):
        return None
    return url


def expectation_changes(changed_files: list[dict]) -> dict[str, str]:
    """The test ids whose extra expected images the pull request touches, each
    "added", "removed" or "changed", from the pull request's changed files."""
    statuses: dict[str, set[str]] = {}
    for entry in changed_files:
        names = [entry.get("filename"), entry.get("previous_filename")]
        for name in names:
            if not isinstance(name, str) or not name.startswith(EXPECTATIONS_DIR) or not name.endswith(".png"):
                continue
            test_id = name[len(EXPECTATIONS_DIR) :].rsplit("/", 1)[0]
            status = entry.get("status", "modified")
            if status == "renamed":
                status = "added" if name == entry.get("filename") else "removed"
            statuses.setdefault(test_id, set()).add(status)
    result: dict[str, str] = {}
    for test_id, seen in sorted(statuses.items()):
        if seen == {"added"}:
            result[test_id] = "added"
        elif seen == {"removed"}:
            result[test_id] = "removed"
        else:
            result[test_id] = "changed"
    return result


def parse_unneeded_expectations(results: dict[str, object]) -> dict[str, list[str]]:
    """The test ids whose extra images no render run needs, each with the runs
    that passed it without them, from each run's name and its results JSON.

    The extra images are shared by every backend, so a run that passes the
    test only with them keeps them, even if other runs pass it without."""
    unneeded: dict[str, list[str]] = {}
    needed: set[str] = set()
    for run, payload in sorted(results.items()):
        if not isinstance(payload, list):
            continue
        for result in payload:
            if not isinstance(result, dict):
                continue
            test_id = result.get("id")
            if not isinstance(test_id, str):
                continue
            if result.get("unneeded_expectations") is True:
                if run not in unneeded.setdefault(test_id, []):
                    unneeded[test_id].append(run)
            elif result.get("status") == "Passed":
                needed.add(test_id)
    return {test_id: runs for test_id, runs in unneeded.items() if test_id not in needed}


def normalize_source_path(raw: str, repo_name: str = "mln-rs") -> str:
    """Normalize an LCOV SF: path to a repo-relative POSIX path."""
    path = raw.strip().replace("\\", "/")
    while path.startswith("./"):
        path = path[2:]
    if path.startswith(REPO_ROOT_DIRS):
        return path
    marker = f"/{repo_name}/"
    idx = path.rfind(marker)
    if idx != -1:
        candidate = path[idx + len(marker) :]
        if candidate:
            return candidate
    for prefix in REPO_ROOT_DIRS:
        token = f"/{prefix}"
        idx = path.find(token)
        if idx != -1:
            return path[idx + 1 :]
    return path.lstrip("/")


def parse_lcov(text: str, repo_name: str = "mln-rs") -> dict[str, dict[int, int]]:
    """Parse LCOV text into {repo_relative_path: {line_number: hit_count}}."""
    files: dict[str, dict[int, int]] = {}
    current: dict[int, int] | None = None
    for raw_line in text.splitlines():
        line = raw_line.strip()
        if line.startswith("SF:"):
            path = normalize_source_path(line[3:], repo_name=repo_name)
            current = files.setdefault(path, {})
        elif line == "end_of_record":
            current = None
        elif current is not None and line.startswith("DA:"):
            parts = line[3:].split(",")
            if len(parts) < 2:
                continue
            try:
                lineno = int(parts[0])
                hits = int(parts[1])
            except ValueError:
                continue
            prev = current.get(lineno, 0)
            current[lineno] = max(prev, hits)
    return files


def merge_lcov(
    datasets: Iterable[dict[str, dict[int, int]]],
) -> dict[str, dict[int, int]]:
    """Merge multiple LCOV maps, taking the max hit count per line."""
    merged: dict[str, dict[int, int]] = {}
    for data in datasets:
        for path, lines in data.items():
            dest = merged.setdefault(path, {})
            for lineno, hits in lines.items():
                prev = dest.get(lineno, 0)
                dest[lineno] = max(prev, hits)
    return merged


def parse_patch_added_lines(patch: str) -> set[int]:
    """Return 1-based new-file line numbers added or modified in a unified diff."""
    added: set[int] = set()
    new_line = 0
    in_hunk = False
    for line in patch.splitlines():
        match = HUNK_RE.match(line)
        if match:
            new_line = int(match.group(1))
            in_hunk = True
            continue
        if not in_hunk:
            continue
        if line.startswith("+") and not line.startswith("+++"):
            added.add(new_line)
            new_line += 1
        elif line.startswith("-") and not line.startswith("---"):
            continue
        elif line.startswith("\\"):
            # "\ No newline at end of file"
            continue
        else:
            new_line += 1
    return added


def parse_unified_diff_added_lines(diff_text: str) -> dict[str, set[int]]:
    """Parse a multi-file `git diff` into {repo_relative_path: {added_line_numbers}}."""
    added_by_file: dict[str, set[int]] = {}
    current_path: str | None = None
    new_line = 0
    in_hunk = False
    for line in diff_text.splitlines():
        if line.startswith("diff --git "):
            current_path = None
            in_hunk = False
            continue
        if line.startswith("+++ "):
            target = line[4:].strip()
            if target == "/dev/null":
                current_path = None
            else:
                if target.startswith("b/"):
                    target = target[2:]
                if target.startswith('"') and target.endswith('"'):
                    target = target[1:-1]
                target = target.lstrip("/")
                if ".." not in pathlib.PurePosixPath(target).parts:
                    current_path = target
                else:
                    current_path = None
            in_hunk = False
            continue
        match = HUNK_RE.match(line)
        if match and current_path is not None:
            new_line = int(match.group(1))
            in_hunk = True
            continue
        if not in_hunk or current_path is None:
            continue
        if line.startswith("+") and not line.startswith("+++"):
            added_by_file.setdefault(current_path, set()).add(new_line)
            new_line += 1
        elif line.startswith("-") and not line.startswith("---"):
            continue
        elif line.startswith("\\"):
            continue
        else:
            new_line += 1
    return added_by_file


def compute_patch_coverage_from_added(
    added_by_file: dict[str, set[int]],
    lcov: dict[str, dict[int, int]],
    *,
    truncated_files: list[str] | None = None,
) -> PatchCoverage:
    """Intersect {path: {added_line_numbers}} with LCOV coverable lines."""
    covered = 0
    coverable = 0
    missed_by_file: dict[str, list[int]] = {}
    for filename, added in added_by_file.items():
        file_cov = lcov.get(filename)
        if not file_cov:
            continue
        missed: list[int] = []
        for lineno in sorted(added):
            hits = file_cov.get(lineno)
            if hits is None:
                continue
            coverable += 1
            if hits > 0:
                covered += 1
            else:
                missed.append(lineno)
        if missed:
            missed_by_file[filename] = missed
    return PatchCoverage(
        covered=covered,
        coverable=coverable,
        missed_by_file=missed_by_file,
        truncated_files=sorted(truncated_files or []),
    )


def compute_patch_coverage(
    changed_files: list[dict], lcov: dict[str, dict[int, int]]
) -> PatchCoverage:
    """Intersect changed PR lines from GitHub's pulls/files API with LCOV coverable lines."""
    added_by_file: dict[str, set[int]] = {}
    truncated_files: list[str] = []

    for entry in changed_files:
        if entry.get("status") == "removed":
            continue
        filename = entry.get("filename")
        if not isinstance(filename, str):
            continue
        if filename not in lcov:
            continue
        patch = entry.get("patch")
        if not isinstance(patch, str):
            truncated_files.append(filename)
            continue
        added_by_file[filename] = parse_patch_added_lines(patch)

    return compute_patch_coverage_from_added(
        added_by_file, lcov, truncated_files=truncated_files
    )


def format_line_ranges(lines: Iterable[int]) -> list[tuple[int, int]]:
    """Group sorted line numbers into inclusive (start, end) ranges."""
    sorted_lines = sorted(set(lines))
    if not sorted_lines:
        return []
    ranges: list[tuple[int, int]] = []
    start = prev = sorted_lines[0]
    for lineno in sorted_lines[1:]:
        if lineno == prev + 1:
            prev = lineno
        else:
            ranges.append((start, prev))
            start = prev = lineno
    ranges.append((start, prev))
    return ranges


def format_kib(num_bytes: int) -> str:
    """Format byte counts in KiB with one decimal place, matching wasm-size."""
    tenths = round(abs(num_bytes) / 102.4)
    sign = "-" if num_bytes < 0 else ""
    return f"{sign}{tenths // 10:,}.{tenths % 10} KiB"


def format_delta(base: int, current: int) -> str:
    """Format a signed byte delta and percentage."""
    diff = current - base
    if diff == 0:
        return "0 B (0.0%)"
    sign = "+" if diff > 0 else "-"
    magnitude = format_kib(abs(diff)) if abs(diff) >= 1024 else f"{abs(diff):,} B"
    if base == 0:
        return f"{sign}{magnitude} (new)"
    pct = 100.0 * abs(diff) / base
    return f"{sign}{magnitude} ({sign}{pct:.1f}%)"


def parse_size_snapshot(payload: dict) -> SizeSnapshot | None:
    """Parse a JSON snapshot written by `wasm-size --emit-json` or `native-size --emit-json`."""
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


def _format_range_link(repo: str, head_sha: str, path: str, start: int, end: int) -> str:
    encoded = urllib.parse.quote(path, safe="/")
    if start == end:
        label = f"L{start}"
        anchor = f"L{start}"
    else:
        label = f"L{start}-L{end}"
        anchor = f"L{start}-L{end}"
    return f"[{label}](https://github.com/{repo}/blob/{head_sha}/{encoded}#{anchor})"


def _render_preview_row(preview: PreviewInfo) -> str | None:
    primary = preview.alias_url or preview.deployment_url
    if not primary:
        return None
    host = urllib.parse.urlparse(primary).hostname or primary
    cell = f"[{escape_md(host)}]({primary})"
    if preview.alias_url and preview.deployment_url and preview.deployment_url != preview.alias_url:
        cell += f" ([commit]({preview.deployment_url}))"
    return cell


def _render_coverage_row(report: ReportData) -> tuple[str, str | None]:
    cov = report.coverage
    assert cov is not None
    if cov.coverable == 0:
        summary = "No coverable lines changed"
    else:
        pct = cov.percent
        assert pct is not None
        summary = f"Patch **{pct:.1f}%** ({cov.covered}/{cov.coverable} lines)"
    if not report.is_fork:
        summary += (
            f" · [Codecov](https://app.codecov.io/gh/{report.repository}/pull/{report.pr_number})"
        )

    details: str | None = None
    if cov.missed_by_file or cov.truncated_files:
        total_missed = cov.missed
        file_count = len(cov.missed_by_file)
        if total_missed > 0:
            heading = (
                f"Uncovered lines ({total_missed} "
                f"{'line' if total_missed == 1 else 'lines'} in {file_count} "
                f"{'file' if file_count == 1 else 'files'})"
            )
        else:
            heading = "Coverage notes"
        lines: list[str] = [f"<details><summary>{heading}</summary>", ""]
        if cov.missed_by_file:
            lines.append("| File | Uncovered lines |")
            lines.append("| --- | --- |")
            ordered = sorted(
                cov.missed_by_file.items(),
                key=lambda item: (-len(item[1]), item[0]),
            )
            for path, missed in ordered[:MAX_UNCOVERED_FILES]:
                ranges = format_line_ranges(missed)
                links = [
                    _format_range_link(report.repository, report.head_sha, path, s, e)
                    for s, e in ranges[:MAX_RANGES_PER_FILE]
                ]
                if len(ranges) > MAX_RANGES_PER_FILE:
                    links.append(f"+{len(ranges) - MAX_RANGES_PER_FILE} more")
                lines.append(f"| `{escape_md(path)}` | {', '.join(links)} |")
            if len(ordered) > MAX_UNCOVERED_FILES:
                lines.append(
                    f"\n*…and {len(ordered) - MAX_UNCOVERED_FILES} more files.*"
                )
        if cov.truncated_files:
            listed = ", ".join(f"`{escape_md(p)}`" for p in cov.truncated_files[:10])
            suffix = (
                f" (+{len(cov.truncated_files) - 10} more)"
                if len(cov.truncated_files) > 10
                else ""
            )
            lines.append(
                f"\n*Diff patch omitted by GitHub for: {listed}{suffix}.*"
            )
        lines.append("")
        lines.append("</details>")
        details = "\n".join(lines)

    return summary, details


def _render_size_row(sizes: list[SizeEntry]) -> tuple[str, str | None]:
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


def _render_bench_row(bench: BenchReport) -> tuple[str, str | None]:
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
        notes.append("Compared with `--own-harness` (harness differed from base).")
    if bench.not_comparable:
        notes.append(f"{bench.not_comparable} scenarios were not comparable.")
    lines.append("")
    lines.append(f"*{' '.join(notes)}*")
    lines.append("")
    lines.append("</details>")
    return summary, "\n".join(lines)


def _images_cell(urls: list[str], alt: str) -> str:
    if not urls:
        return "—"
    return "<br>".join(f'<img src="{url}" width="160" alt="{alt}">' for url in urls)


def _render_expectations_row(expectations: RenderExpectations) -> tuple[str, str | None]:
    counts: dict[str, int] = {}
    for change in expectations.changes:
        counts[change.status] = counts.get(change.status, 0) + 1
    parts = [f"{counts[status]} {status}" for status in ("added", "changed", "removed") if counts.get(status)]
    if expectations.unneeded:
        parts.append(f"{len(expectations.unneeded)} unneeded")
    summary = ", ".join(parts)

    lines = ["<details>", "<summary>Render expectations</summary>", ""]
    if expectations.changes:
        lines.append(
            "Extra expected images of render tests, for what mln-rs means to draw where a test's own "
            "images show something else (`tools/render-test/expectations/`)."
        )
        lines.append("")
    for change in expectations.changes[:MAX_EXPECTATION_TESTS]:
        reason = literal_md(change.reason) if change.reason else "*no reason given*"
        lines.append(f"**{literal_md(change.test_id)}** {change.status}: {reason}")
        lines.append("")
        lines.append("| Style spec | Before | After |")
        lines.append("| --- | --- | --- |")
        lines.append(
            f"| {_images_cell(change.spec, 'the style spec image')} "
            f"| {_images_cell(change.before, 'the image before')} "
            f"| {_images_cell(change.after, 'the image after')} |"
        )
        lines.append("")
    if len(expectations.changes) > MAX_EXPECTATION_TESTS:
        lines.append(f"*…and {len(expectations.changes) - MAX_EXPECTATION_TESTS} more tests.*")
        lines.append("")
    if expectations.unneeded:
        lines.append(
            "These tests passed on their own images alone in every run that passed them, "
            "so no backend needs their extra images and they can go."
        )
        lines.append("")
        for test_id, runs in sorted(expectations.unneeded.items()):
            lines.append(f"- {literal_md(test_id)} ({literal_md(', '.join(runs))})")
        lines.append("")
    lines.append("</details>")
    return summary, "\n".join(lines)


def render_comment(report: ReportData) -> str | None:
    """Render the full sticky PR summary comment, or None if there is nothing to show."""
    rows: list[tuple[str, str]] = []
    details_blocks: list[str] = []

    if report.preview is not None:
        preview_cell = _render_preview_row(report.preview)
        if preview_cell is not None:
            rows.append(("Preview", preview_cell))

    if report.coverage is not None:
        cov_cell, cov_details = _render_coverage_row(report)
        rows.append(("Coverage", cov_cell))
        if cov_details:
            details_blocks.append(cov_details)

    if report.sizes:
        size_cell, size_details = _render_size_row(report.sizes)
        rows.append(("Binary size", size_cell))
        if size_details:
            details_blocks.append(size_details)

    if report.bench is not None:
        bench_cell, bench_details = _render_bench_row(report.bench)
        rows.append(("Benchmarks", bench_cell))
        if bench_details:
            details_blocks.append(bench_details)

    if report.expectations is not None and (report.expectations.changes or report.expectations.unneeded):
        exp_cell, exp_details = _render_expectations_row(report.expectations)
        rows.append(("Render expectations", exp_cell))
        if exp_details:
            details_blocks.append(exp_details)

    if not rows:
        return None

    short_sha = report.head_sha[:7]
    parts: list[str] = [
        MARKER,
        f"**CI summary** for `{short_sha}` ([run]({report.run_url}))",
        "",
        "| | Result |",
        "| --- | --- |",
    ]
    for label, value in rows:
        parts.append(f"| **{label}** | {value} |")

    if details_blocks:
        parts.append("")
        parts.extend(details_blocks)

    body = "\n".join(parts) + "\n"
    if len(body) > MAX_COMMENT_CHARS:
        body = body[: MAX_COMMENT_CHARS - 32] + "\n\n*(truncated)*\n"
    return body


def resolve_pr(repo: str, run: dict) -> dict | None:
    """Resolve the open pull request whose current head matches `run['head_sha']`."""
    head_sha = run["head_sha"]
    candidates: list[int] = [
        pr["number"] for pr in run.get("pull_requests", []) if isinstance(pr.get("number"), int)
    ]
    if not candidates:
        # workflow_run.pull_requests is empty for fork PRs.
        pulls = gh_api_json(f"repos/{repo}/commits/{head_sha}/pulls")
        if isinstance(pulls, list):
            candidates = [
                pr["number"]
                for pr in pulls
                if pr.get("state") == "open" and isinstance(pr.get("number"), int)
            ]
    if not candidates:
        pages = gh_api_json(f"repos/{repo}/pulls?state=open&per_page=100", paginate=True)
        assert isinstance(pages, list)
        for page in pages:
            for pr in page:
                if (pr.get("head") or {}).get("sha") == head_sha:
                    candidates.append(pr["number"])
                    break

    for number in candidates:
        pr = gh_api_json(f"repos/{repo}/pulls/{number}")
        if not isinstance(pr, dict):
            continue
        if pr.get("state") != "open":
            continue
        if (pr.get("head") or {}).get("sha") != head_sha:
            continue
        return pr
    return None


def list_run_artifacts(repo: str, run_id: str) -> list[dict]:
    pages = gh_api_json(
        f"repos/{repo}/actions/runs/{run_id}/artifacts?per_page=100", paginate=True
    )
    assert isinstance(pages, list)
    return [
        artifact
        for page in pages
        for artifact in page.get("artifacts", [])
        if not artifact.get("expired")
    ]


def download_artifact_files(
    repo: str, artifact: dict, workdir: pathlib.Path
) -> list[pathlib.Path]:
    raw = gh_api_bytes(f"repos/{repo}/actions/artifacts/{artifact['id']}/zip")
    target = workdir / str(artifact["id"])
    target.mkdir(parents=True, exist_ok=True)
    return safe_extract_zip(raw, target)


def load_preview(files: list[pathlib.Path], head_sha: str) -> PreviewInfo | None:
    for path in files:
        if path.name != "preview.json":
            continue
        try:
            payload = json.loads(path.read_text())
        except (OSError, json.JSONDecodeError):
            return None
        if not isinstance(payload, dict):
            return None
        if payload.get("head_sha") and payload["head_sha"] != head_sha:
            return None
        alias_url = sanitize_preview_url(payload.get("alias_url"))
        deployment_url = sanitize_preview_url(payload.get("deployment_url"))
        if alias_url or deployment_url:
            return PreviewInfo(alias_url=alias_url, deployment_url=deployment_url)
    return None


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


def _repo_file(repo: str, path: str, ref: str) -> bytes | None:
    """The file at `path` in `repo` at `ref`, or None when it doesn't exist."""
    quoted = urllib.parse.quote(path)
    try:
        return gh_api_bytes(f"repos/{repo}/contents/{quoted}?ref={ref}", accept="application/vnd.github.raw")
    except subprocess.CalledProcessError:
        return None


def _expected_image_urls(repo: str, directory: str, ref: str) -> list[str]:
    """The raw URLs of the `expected*.png` images in `directory` of `repo` at `ref`."""
    quoted = urllib.parse.quote(directory)
    try:
        entries = gh_api_json(f"repos/{repo}/contents/{quoted}?ref={ref}")
    except subprocess.CalledProcessError:
        return []
    if not isinstance(entries, list):
        return []
    urls: list[str] = []
    for entry in entries:
        name = entry.get("name") if isinstance(entry, dict) else None
        if isinstance(name, str) and name.startswith("expected") and name.endswith(".png"):
            url = sanitize_raw_url(entry.get("download_url"))
            if url is not None:
                urls.append(url)
    return sorted(urls)


def _reasons(repo: str, ref: str) -> dict[str, str]:
    raw = _repo_file(repo, EXPECTATION_REASONS, ref)
    try:
        reasons = json.loads(raw) if raw is not None else {}
    except ValueError:  # Malformed JSON or text that isn't UTF-8.
        return {}
    if not isinstance(reasons, dict):
        return {}
    return {key: value for key, value in reasons.items() if isinstance(key, str) and isinstance(value, str)}


def _style_spec_commit(repo: str, ref: str) -> str | None:
    raw = _repo_file(repo, STYLE_SPEC_PIN, ref)
    if raw is None:
        return None
    match = re.search(r"^commit=([0-9a-f]{40})$", raw.decode(errors="replace"), re.MULTILINE)
    return match.group(1) if match else None


def load_render_expectations(
    repo: str,
    head_repo: str,
    base_sha: str | None,
    head_sha: str,
    changed_files: list[dict],
    unneeded: dict[str, list[str]],
) -> RenderExpectations | None:
    """The extra expected images that the pull request touches, with the style
    spec's images of their tests, and the ones a render run found unneeded."""
    statuses = expectation_changes(changed_files)
    if not statuses and not unneeded:
        return None
    head_reasons = _reasons(head_repo, head_sha)
    base_reasons = _reasons(repo, base_sha) if base_sha else {}
    spec_commit = _style_spec_commit(head_repo, head_sha)
    changes: list[ExpectationChange] = []
    for test_id in list(statuses)[:MAX_EXPECTATION_TESTS]:
        directory = EXPECTATIONS_DIR + test_id
        before = _expected_image_urls(repo, directory, base_sha) if base_sha else []
        after = _expected_image_urls(head_repo, directory, head_sha)
        # The test's images before and after, not only the files the pull
        # request touched, say whether its extra images are new or gone.
        status = "added" if not before else "removed" if not after else "changed"
        changes.append(
            ExpectationChange(
                test_id=test_id,
                status=status,
                reason=head_reasons.get(test_id) or base_reasons.get(test_id),
                spec=_expected_image_urls(STYLE_SPEC_REPO, STYLE_SPEC_TESTS + test_id, spec_commit)
                if spec_commit
                else [],
                before=before,
                after=after,
            )
        )
    for test_id in list(statuses)[MAX_EXPECTATION_TESTS:]:
        changes.append(ExpectationChange(test_id, statuses[test_id], None, [], [], []))
    return RenderExpectations(changes=changes, unneeded=unneeded)


def upsert_comment(repo: str, pr_number: int, body: str) -> None:
    pages = gh_api_json(
        f"repos/{repo}/issues/{pr_number}/comments?per_page=100", paginate=True
    )
    assert isinstance(pages, list)
    existing_id: int | None = None
    for page in pages:
        for comment in page:
            user = (comment.get("user") or {}).get("login")
            comment_body = comment.get("body") or ""
            if user == "github-actions[bot]" and MARKER in comment_body:
                existing_id = comment["id"]
                break
        if existing_id is not None:
            break

    payload = json.dumps({"body": body})
    if existing_id is not None:
        subprocess.run(
            [
                "gh",
                "api",
                "--method",
                "PATCH",
                f"repos/{repo}/issues/comments/{existing_id}",
                "--input",
                "-",
            ],
            input=payload,
            text=True,
            check=True,
        )
    else:
        subprocess.run(
            [
                "gh",
                "api",
                "--method",
                "POST",
                f"repos/{repo}/issues/{pr_number}/comments",
                "--input",
                "-",
            ],
            input=payload,
            text=True,
            check=True,
        )


def pr_still_matches_head(repo: str, pr_number: int, head_sha: str) -> bool:
    """Re-fetch the PR immediately before publishing to guard against newer pushes."""
    live = gh_api_json(f"repos/{repo}/pulls/{pr_number}")
    if not isinstance(live, dict):
        return False
    return (
        live.get("state") == "open"
        and (live.get("head") or {}).get("sha") == head_sha
    )


def update_pr_comment(repo: str, run_id: str) -> None:
    run = gh_api_json(f"repos/{repo}/actions/runs/{run_id}")
    assert isinstance(run, dict)
    if run.get("event") != "pull_request":
        print("Skipping non-PR workflow run.")
        return
    if run.get("conclusion") == "cancelled":
        print("Skipping cancelled workflow run.")
        return

    pr = resolve_pr(repo, run)
    if pr is None:
        print(f"No open PR currently at {run['head_sha']}; skipping.")
        return

    pr_number: int = pr["number"]
    head_sha: str = run["head_sha"]
    base_sha: str | None = (pr.get("base") or {}).get("sha")
    head_repo = (pr.get("head") or {}).get("repo") or {}
    is_fork = head_repo.get("full_name") != repo
    repo_name = repo.split("/", 1)[-1]

    artifacts = list_run_artifacts(repo, run_id)
    preview: PreviewInfo | None = None
    lcov_datasets: list[dict[str, dict[int, int]]] = []
    tested_diff: str | None = None
    size_entries: list[SizeEntry] = []
    bench: BenchReport | None = None
    render_results: dict[str, object] = {}

    with tempfile.TemporaryDirectory() as tmp:
        workdir = pathlib.Path(tmp)
        for artifact in artifacts:
            name = artifact.get("name", "")
            if name == "ci-report-preview":
                files = download_artifact_files(repo, artifact, workdir)
                preview = load_preview(files, head_sha)
            elif name.startswith("ci-report-lcov-"):
                files = download_artifact_files(repo, artifact, workdir)
                for path in files:
                    if path.suffix == ".info":
                        lcov_datasets.append(
                            parse_lcov(path.read_text(errors="replace"), repo_name=repo_name)
                        )
                    elif path.name == "pr.diff" and tested_diff is None:
                        tested_diff = path.read_text(errors="replace")
            elif name in {"ci-report-size-wasm", "ci-report-size-native"}:
                files = download_artifact_files(repo, artifact, workdir)
                current_snaps = load_size_snapshots(files)
                if not current_snaps:
                    continue
                base_snaps: dict[str, SizeSnapshot] = {}
                matched_base_sha: str | None = None
                baseline = download_main_baseline(
                    repo,
                    name,
                    workdir / f"baseline-{name}",
                    preferred_sha=base_sha,
                )
                if baseline is not None:
                    matched_base_sha, base_files = baseline
                    base_snaps = load_size_snapshots(base_files)
                for snap_name, snap in current_snaps.items():
                    size_entries.append(
                        SizeEntry(
                            current=snap,
                            base=base_snaps.get(snap_name),
                            base_sha=matched_base_sha,
                        )
                    )
            elif name == "ci-report-bench":
                files = download_artifact_files(repo, artifact, workdir)
                bench = load_bench_report(files)
            elif name.startswith("ci-report-render-"):
                files = download_artifact_files(repo, artifact, workdir)
                run_name = name.removeprefix("ci-report-render-")
                for path in files:
                    if path.suffix != ".json":
                        continue
                    try:
                        render_results[f"{run_name} {path.parent.name}"] = json.loads(path.read_text())
                    except (OSError, ValueError):  # Malformed JSON or text that isn't UTF-8.
                        continue

    changed_files: list[dict] | None = None

    def pr_files() -> list[dict]:
        nonlocal changed_files
        if changed_files is None:
            file_pages = gh_api_json(
                f"repos/{repo}/pulls/{pr_number}/files?per_page=100", paginate=True
            )
            assert isinstance(file_pages, list)
            changed_files = [entry for page in file_pages for entry in page]
        return changed_files

    coverage: PatchCoverage | None = None
    if lcov_datasets:
        merged = merge_lcov(lcov_datasets)
        if tested_diff is not None:
            # Recorded from the exact synthetic merge commit that lcov.info
            # measured, keeping line numbers aligned even when base moved.
            coverage = compute_patch_coverage_from_added(
                parse_unified_diff_added_lines(tested_diff), merged
            )
        else:
            coverage = compute_patch_coverage(pr_files(), merged)

    expectations = load_render_expectations(
        repo,
        head_repo.get("full_name") or repo,
        base_sha,
        head_sha,
        pr_files(),
        parse_unneeded_expectations(render_results),
    )

    report = ReportData(
        repository=repo,
        pr_number=pr_number,
        head_sha=head_sha,
        run_url=run["html_url"],
        is_fork=is_fork,
        preview=preview,
        coverage=coverage,
        sizes=size_entries,
        bench=bench,
        expectations=expectations,
    )
    body = render_comment(report)
    if body is None:
        print("No CI report sections produced; skipping comment.")
        return

    if not pr_still_matches_head(repo, pr_number, head_sha):
        print(f"PR #{pr_number} moved past {head_sha} while building report; skipping.")
        return

    upsert_comment(repo, pr_number, body)


def main() -> None:
    update_pr_comment(os.environ["GITHUB_REPOSITORY"], os.environ["CI_RUN_ID"])


if __name__ == "__main__":
    main()
