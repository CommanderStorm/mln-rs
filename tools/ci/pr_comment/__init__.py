"""Render and upsert the single CI summary comment on a pull request."""

from __future__ import annotations

import dataclasses
import json
import os
import pathlib
import subprocess
import tempfile
import urllib.parse

from tools.ci.baseline import (
    download_main_baseline,
    gh_api_bytes,
    gh_api_json,
    safe_extract_zip,
)
from tools.ci.pr_comment.bench import (
    BenchMover,
    BenchReport,
    load_bench_report,
    parse_bench_report,
    render_bench_row,
)
from tools.ci.pr_comment.coverage import (
    PatchCoverage,
    compute_patch_coverage,
    compute_patch_coverage_from_added,
    format_line_ranges,
    merge_lcov,
    normalize_source_path,
    parse_lcov,
    parse_patch_added_lines,
    parse_unified_diff_added_lines,
    render_coverage_row,
)
from tools.ci.pr_comment.expectations import (
    ExpectationChange,
    RenderExpectations,
    expectation_changes,
    load_render_expectations,
    parse_unneeded_expectations,
    render_expectations_row,
)
from tools.ci.pr_comment.markdown import (
    escape_md,
    format_delta,
    format_kib,
    literal_md,
    sanitize_preview_url,
    sanitize_raw_url,
)
from tools.ci.pr_comment.sizes import (
    SizeEntry,
    SizeSnapshot,
    load_size_snapshots,
    parse_size_snapshot,
    render_size_row,
)

MARKER = "<!-- mln-ci-report -->"
MAX_COMMENT_CHARS = 60_000

__all__ = [
    "MARKER",
    "BenchMover",
    "BenchReport",
    "ExpectationChange",
    "PatchCoverage",
    "PreviewInfo",
    "RenderExpectations",
    "ReportData",
    "SizeEntry",
    "SizeSnapshot",
    "compute_patch_coverage",
    "compute_patch_coverage_from_added",
    "escape_md",
    "expectation_changes",
    "format_delta",
    "format_kib",
    "format_line_ranges",
    "literal_md",
    "load_bench_report",
    "load_preview",
    "load_render_expectations",
    "load_size_snapshots",
    "main",
    "merge_lcov",
    "normalize_source_path",
    "parse_bench_report",
    "parse_lcov",
    "parse_patch_added_lines",
    "parse_size_snapshot",
    "parse_unified_diff_added_lines",
    "parse_unneeded_expectations",
    "pr_still_matches_head",
    "render_comment",
    "safe_extract_zip",
    "sanitize_preview_url",
    "sanitize_raw_url",
    "update_pr_comment",
]


@dataclasses.dataclass(frozen=True)
class PreviewInfo:
    alias_url: str | None
    deployment_url: str | None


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


def _render_preview_row(preview: PreviewInfo) -> str | None:
    primary = preview.alias_url or preview.deployment_url
    if not primary:
        return None
    host = urllib.parse.urlparse(primary).hostname or primary
    cell = f"[{escape_md(host)}]({primary})"
    if preview.alias_url and preview.deployment_url and preview.deployment_url != preview.alias_url:
        cell += f" ([commit]({preview.deployment_url}))"
    return cell


def render_comment(report: ReportData) -> str | None:
    """Render the full sticky PR summary comment, or None if there is nothing to show."""
    rows: list[tuple[str, str]] = []
    details_blocks: list[str] = []

    if report.preview is not None:
        preview_cell = _render_preview_row(report.preview)
        if preview_cell is not None:
            rows.append(("Preview", preview_cell))

    if report.coverage is not None:
        cov_cell, cov_details = render_coverage_row(
            report.coverage,
            repository=report.repository,
            pr_number=report.pr_number,
            head_sha=report.head_sha,
            is_fork=report.is_fork,
        )
        rows.append(("Coverage", cov_cell))
        if cov_details:
            details_blocks.append(cov_details)

    if report.sizes:
        size_cell, size_details = render_size_row(report.sizes)
        rows.append(("Binary size", size_cell))
        if size_details:
            details_blocks.append(size_details)

    if report.bench is not None:
        bench_cell, bench_details = render_bench_row(report.bench)
        rows.append(("Benchmarks", bench_cell))
        if bench_details:
            details_blocks.append(bench_details)

    if report.expectations is not None and (report.expectations.changes or report.expectations.unneeded):
        exp_cell, exp_details = render_expectations_row(report.expectations)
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
        method = "PATCH"
        endpoint = f"repos/{repo}/issues/comments/{existing_id}"
    else:
        method = "POST"
        endpoint = f"repos/{repo}/issues/{pr_number}/comments"
    subprocess.run(
        ["gh", "api", "--method", method, endpoint, "--input", "-"],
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
