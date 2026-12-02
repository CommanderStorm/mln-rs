"""LCOV parsing, unified-diff parsing, patch coverage computation, and rendering."""

from __future__ import annotations

import dataclasses
import pathlib
import re
import urllib.parse
from typing import Iterable

from tools.ci.pr_comment.markdown import escape_md

MAX_UNCOVERED_FILES = 25
MAX_RANGES_PER_FILE = 10

# Top-level source directories used to normalize absolute paths emitted by
# cargo-llvm-cov across Linux, macOS, and Windows runners.
REPO_ROOT_DIRS = ("crates/", "src/", "examples/", "tools/", "vendor/")

HUNK_RE = re.compile(r"^@@ -\d+(?:,\d+)? \+(\d+)(?:,(\d+))? @@")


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


def _format_range_link(repo: str, head_sha: str, path: str, start: int, end: int) -> str:
    encoded = urllib.parse.quote(path, safe="/")
    label = f"L{start}" if start == end else f"L{start}-L{end}"
    return f"[{label}](https://github.com/{repo}/blob/{head_sha}/{encoded}#{label})"


def render_coverage_row(
    cov: PatchCoverage,
    *,
    repository: str,
    pr_number: int,
    head_sha: str,
    is_fork: bool,
) -> tuple[str, str | None]:
    if cov.coverable == 0:
        summary = "No coverable lines changed"
    else:
        pct = cov.percent
        assert pct is not None
        summary = f"Patch **{pct:.1f}%** ({cov.covered}/{cov.coverable} lines)"
    if not is_fork:
        summary += (
            f" · [Codecov](https://app.codecov.io/gh/{repository}/pull/{pr_number})"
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
                    _format_range_link(repository, head_sha, path, s, e)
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
