"""Render-test extra-expectation diffing, GitHub image lookups, and rendering."""

from __future__ import annotations

import dataclasses
import json
import re
import subprocess
import urllib.parse

from tools.ci.baseline import gh_api_bytes, gh_api_json
from tools.ci.pr_comment.markdown import literal_md, sanitize_raw_url

MAX_EXPECTATION_TESTS = 20

# The render tests' extra expected images, by test id, and why each exists
# (tools/render-test/README.md).
EXPECTATIONS_DIR = "tools/render-test/expectations/"
EXPECTATION_REASONS = EXPECTATIONS_DIR + "reasons.json"
# The script that pins the style spec and its tests, and the tests' path in
# the style spec's repository.
STYLE_SPEC_PIN = ".config/mise/tasks/deps/style-spec"
STYLE_SPEC_REPO = "maplibre/maplibre-style-spec"
STYLE_SPEC_TESTS = "test/integration/render/tests/"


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


def _images_cell(urls: list[str], alt: str) -> str:
    if not urls:
        return "—"
    return "<br>".join(f'<img src="{url}" width="160" alt="{alt}">' for url in urls)


def render_expectations_row(expectations: RenderExpectations) -> tuple[str, str | None]:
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
