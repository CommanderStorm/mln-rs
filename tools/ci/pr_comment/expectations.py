"""The render tests' exemptions that a pull request changes: their ignores,
allowances and extra expected images, with the images GitHub already hosts."""

from __future__ import annotations

import dataclasses
import json
import re
import subprocess
import urllib.parse

from tools.ci.baseline import gh_api_bytes, gh_api_json
from tools.ci.plan import MATRIX_JOBS, catalog
from tools.ci.pr_comment.markdown import literal_md, sanitize_raw_url

# The tests whose images the section looks up, at most: each costs a request.
MAX_IMAGE_TESTS = 150
# The characters of the section's tests with their images, at most. The tests
# past it are listed by id, so the comment stays under GitHub's limit.
MAX_SECTION_CHARS = 30_000

RENDER_TEST_DIR = "tools/render-test/"
# The files of the tests expected to fail, and of the tests whose pixels may
# differ more than they say (tools/render-test/README.md).
IGNORES_DIR = RENDER_TEST_DIR + "ignores/"
ALLOWED_PREFIX = RENDER_TEST_DIR + "allowed"
# The render tests' extra expected images, by test id, and why each exists.
EXPECTATIONS_DIR = RENDER_TEST_DIR + "expectations/"
EXPECTATION_REASONS = EXPECTATIONS_DIR + "reasons.json"
# The script that pins the style spec and its tests, and the tests' path in
# the style spec's repository.
STYLE_SPEC_PIN = ".config/mise/tasks/deps/style-spec"
STYLE_SPEC_REPO = "maplibre/maplibre-style-spec"
STYLE_SPEC_TESTS = "test/integration/render/tests/"


@dataclasses.dataclass(frozen=True)
class ExpectationChange:
    """A test whose extra expected images, or their reason, the pull request
    adds, changes or removes."""

    test_id: str
    status: str  # "added" | "changed" | "removed"
    reason: str | None
    # Raw image URLs: the style spec's own images of the test, and the extra
    # images before and after the pull request.
    spec: list[str]
    before: list[str]
    after: list[str]
    # The reason before the pull request, when it changes it.
    previous_reason: str | None = None


@dataclasses.dataclass(frozen=True)
class ExemptionChange:
    """A test whose entry in an ignore or allowance file the pull request
    adds, changes or removes."""

    test_id: str
    # The file, relative to tools/render-test/, such as "ignores/all.json".
    file: str
    # The entry before and after: an ignore's reason, or an allowance's
    # difference and reason.
    before: str | None
    after: str | None
    # Raw URLs of the style spec's own images of the test.
    spec: list[str] = dataclasses.field(default_factory=list)

    @property
    def status(self) -> str:
        return "added" if self.before is None else "removed" if self.after is None else "changed"


@dataclasses.dataclass(frozen=True)
class RenderExpectations:
    changes: list[ExpectationChange]
    # Test ids whose extra images a render run found unneeded: the test
    # passes on its own images alone. Each with the runs that found it.
    unneeded: dict[str, list[str]]
    exemptions: list[ExemptionChange] = dataclasses.field(default_factory=list)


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


def exemption_files(changed_files: list[dict]) -> list[str]:
    """The ignore and allowance files that the pull request touches, from its
    changed files."""
    files: set[str] = set()
    for entry in changed_files:
        for name in (entry.get("filename"), entry.get("previous_filename")):
            if not isinstance(name, str) or not name.endswith(".json"):
                continue
            if (name.startswith(IGNORES_DIR) and "/" not in name[len(IGNORES_DIR) :]) or (
                name.startswith(ALLOWED_PREFIX) and "/" not in name[len(RENDER_TEST_DIR) :]
            ):
                files.add(name)
    return sorted(files)


def parse_entries(raw: bytes | None) -> dict[str, str]:
    """The entries of an ignore or allowance file, by test id, each as text:
    an ignore's reason, or an allowance's difference and reason."""
    try:
        entries = json.loads(raw) if raw is not None else {}
    except ValueError:  # Malformed JSON or text that isn't UTF-8.
        return {}
    if not isinstance(entries, dict):
        return {}
    result: dict[str, str] = {}
    for test_id, value in entries.items():
        if not isinstance(test_id, str):
            continue
        if isinstance(value, str):
            result[test_id] = value
        elif isinstance(value, dict):
            allowed, reason = value.get("allowed"), value.get("reason")
            text = f"allowed {allowed}" if isinstance(allowed, (int, float)) else "allowed"
            result[test_id] = f"{text}: {reason}" if isinstance(reason, str) else text
    return result


def entry_changes(file: str, before: dict[str, str], after: dict[str, str]) -> list[ExemptionChange]:
    """The entries that differ between `before` and `after`, the entries of
    `file` before and after the pull request."""
    return [
        ExemptionChange(test_id, file, before.get(test_id), after.get(test_id))
        for test_id in sorted(before.keys() | after.keys())
        if before.get(test_id) != after.get(test_id)
    ]


def render_runs() -> set[str]:
    """The name of each CI job's render results, as its artifact names it."""
    return {
        f"{row.get('target') or row['os']}-{row['backend']}"
        for row in catalog()
        if row.get("job") in MATRIX_JOBS
    }


def parse_unneeded_expectations(results: dict[str, object], runs: set[str]) -> dict[str, list[str]]:
    """The test ids whose extra images no render run needs, each with the runs
    that passed it without them, from each run's name and its results JSON.

    The extra images are shared by every backend, so a run that passes the
    test only with them keeps them, even if other runs pass it without. None
    are unneeded until every one of `runs` has reported."""
    reported = {run.split(" ", 1)[0] for run, payload in results.items() if isinstance(payload, list)}
    if not runs <= reported:
        return {}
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
    """The ignores, allowances and extra expected images that the pull request
    touches, with the style spec's images of their tests, and the extra images
    a render run found unneeded."""
    statuses = expectation_changes(changed_files)
    reasons_changed = any(
        EXPECTATION_REASONS in (entry.get("filename"), entry.get("previous_filename")) for entry in changed_files
    )
    files = exemption_files(changed_files)
    if not statuses and not reasons_changed and not files and not unneeded:
        return None
    head_reasons = _reasons(head_repo, head_sha)
    base_reasons = _reasons(repo, base_sha) if base_sha else {}
    if reasons_changed:
        for test_id in sorted(head_reasons.keys() | base_reasons.keys()):
            if head_reasons.get(test_id) != base_reasons.get(test_id):
                statuses.setdefault(test_id, "changed")
        statuses = dict(sorted(statuses.items()))
    spec_commit = _style_spec_commit(head_repo, head_sha)
    budget = MAX_IMAGE_TESTS

    def spec_images(test_id: str) -> list[str]:
        nonlocal budget
        if spec_commit is None or budget <= 0:
            return []
        budget -= 1
        return _expected_image_urls(STYLE_SPEC_REPO, STYLE_SPEC_TESTS + test_id, spec_commit)

    changes: list[ExpectationChange] = []
    for test_id in statuses:
        directory = EXPECTATIONS_DIR + test_id
        if budget <= 0:
            changes.append(ExpectationChange(test_id, statuses[test_id], head_reasons.get(test_id), [], [], []))
            continue
        before = _expected_image_urls(repo, directory, base_sha) if base_sha else []
        after = _expected_image_urls(head_repo, directory, head_sha)
        # The test's images before and after, not only the files the pull
        # request touched, say whether its extra images are new or gone.
        status = "added" if not before else "removed" if not after else "changed"
        # A test whose extra images remain has the head's reason, or none;
        # one whose images go keeps the reason they had.
        reason = head_reasons.get(test_id) if after else base_reasons.get(test_id)
        previous = base_reasons.get(test_id)
        changes.append(
            ExpectationChange(
                test_id=test_id,
                status=status,
                reason=reason,
                spec=spec_images(test_id),
                before=before,
                after=after,
                previous_reason=previous if before and after and previous != reason else None,
            )
        )

    exemptions: list[ExemptionChange] = []
    for path in files:
        before_entries = parse_entries(_repo_file(repo, path, base_sha)) if base_sha else {}
        after_entries = parse_entries(_repo_file(head_repo, path, head_sha))
        for change in entry_changes(path.removeprefix(RENDER_TEST_DIR), before_entries, after_entries):
            # A test whose extra images change shows the style spec's images
            # with them already.
            spec = [] if change.test_id in statuses else spec_images(change.test_id)
            exemptions.append(dataclasses.replace(change, spec=spec))
    return RenderExpectations(changes=changes, unneeded=unneeded, exemptions=exemptions)


def _images(urls: list[str], alt: str) -> str:
    if not urls:
        return "—"
    return "<br>".join(f'<img src="{url}" width="160" alt="{alt}">' for url in urls)


def _groups(items: list, key) -> list[tuple[object, list]]:
    """`items` grouped by `key`, in the order each group first appears."""
    groups: dict[object, list] = {}
    for item in items:
        groups.setdefault(key(item), []).append(item)
    return list(groups.items())


def _reason(text: str | None) -> str:
    return literal_md(text) if text else "*no reason given*"


def render_expectations_row(expectations: RenderExpectations) -> tuple[str, str | None]:
    parts: list[str] = []
    counts: dict[str, int] = {}
    for change in expectations.changes:
        counts[change.status] = counts.get(change.status, 0) + 1
    images = [f"{counts[status]} {status}" for status in ("added", "changed", "removed") if counts.get(status)]
    if images:
        parts.append(f"extra images {', '.join(images)}")
    by_file: dict[str, int] = {}
    for exemption in expectations.exemptions:
        by_file[exemption.file] = by_file.get(exemption.file, 0) + 1
    parts.extend(f"{literal_md(file)} {count} changed" for file, count in sorted(by_file.items()))
    if expectations.unneeded:
        parts.append(f"{len(expectations.unneeded)} unneeded")
    summary = ", ".join(parts)

    lines = ["<details>", "<summary>Render exemptions</summary>", ""]
    # The tests past the budget, listed by id without their images.
    overflow: list[str] = []
    used = 0

    def add(heading: list[str], rows: list[str], test_ids: list[str]) -> None:
        """Adds a group's heading and as many of its rows, one a test, as
        the budget leaves room for; the tests past it overflow."""
        nonlocal used
        size = sum(len(line) + 1 for line in heading) + 1
        fitting = 0
        if not overflow:
            for row in rows:
                if used + size + len(row) + 1 > MAX_SECTION_CHARS:
                    break
                size += len(row) + 1
                fitting += 1
        if fitting:
            used += size
            lines.extend([*heading, *rows[:fitting], ""])
        overflow.extend(test_ids[fitting:])

    if expectations.changes:
        lines.append(
            "Extra expected images of render tests, for what mln-rs means to draw where a test's own "
            "images show something else (`tools/render-test/expectations/`)."
        )
        lines.append("")
    for (status, reason, previous), changes in _groups(
        expectations.changes, lambda change: (change.status, change.reason, change.previous_reason)
    ):
        heading = [f"**Extra images {status}**: {_reason(reason)}", ""]
        if previous is not None:
            heading += [f"*Reason before*: {_reason(previous)}", ""]
        heading += ["| Test | Style spec | Before | After |", "| --- | --- | --- | --- |"]
        rows = [
            f"| {literal_md(change.test_id)} | {_images(change.spec, 'the style spec image')} "
            f"| {_images(change.before, 'the image before')} | {_images(change.after, 'the image after')} |"
            for change in changes
        ]
        add(heading, rows, [change.test_id for change in changes])

    if expectations.exemptions:
        lines.append(
            "Ignored tests (`tools/render-test/ignores/`), expected to fail, and tests whose pixels may "
            "differ more than they say (`tools/render-test/allowed*.json`), with the test's own images."
        )
        lines.append("")
    for (file, before, after), exemptions in _groups(
        expectations.exemptions, lambda exemption: (exemption.file, exemption.before, exemption.after)
    ):
        status = exemptions[0].status
        heading = [f"**{literal_md(file)} {status}**: {_reason(after if after is not None else before)}", ""]
        if before is not None and after is not None:
            heading += [f"*Before*: {_reason(before)}", ""]
        heading += ["| Test | Style spec |", "| --- | --- |"]
        rows = [
            f"| {literal_md(exemption.test_id)} | {_images(exemption.spec, 'the style spec image')} |"
            for exemption in exemptions
        ]
        add(heading, rows, [exemption.test_id for exemption in exemptions])

    if overflow:
        lines.append(f"*…and {len(overflow)} more tests:* " + ", ".join(literal_md(test_id) for test_id in overflow))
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
