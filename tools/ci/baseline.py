"""Look up and download `main` CI baseline artifacts from GitHub Actions."""

from __future__ import annotations

import argparse
import io
import json
import os
import pathlib
import subprocess
import sys
import zipfile
from typing import Callable


def safe_extract_zip(data: bytes, dest: pathlib.Path) -> list[pathlib.Path]:
    """Extract a zip archive into `dest`, rejecting path traversal entries."""
    extracted: list[pathlib.Path] = []
    dest_resolved = dest.resolve()
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        for info in archive.infolist():
            if info.is_dir():
                continue
            target = (dest_resolved / info.filename).resolve()
            if dest_resolved not in target.parents:
                raise ValueError(f"unsafe zip member path: {info.filename}")
            target.parent.mkdir(parents=True, exist_ok=True)
            with archive.open(info) as src, target.open("wb") as dst:
                dst.write(src.read())
            extracted.append(target)
    return extracted


def gh_api_json(endpoint: str, *, paginate: bool = False) -> object:
    cmd = ["gh", "api"]
    if paginate:
        cmd.extend(["--paginate", "--slurp"])
    cmd.append(endpoint)
    return json.loads(subprocess.check_output(cmd, text=True))


def gh_api_bytes(endpoint: str, *, accept: str | None = None) -> bytes:
    cmd = ["gh", "api", endpoint]
    if accept is not None:
        cmd.extend(["-H", f"Accept: {accept}"])
    return subprocess.check_output(cmd)


def select_baseline_run(
    runs: list[dict],
    artifacts_for_run: Callable[[int], list[dict]],
    artifact_name: str,
    preferred_sha: str | None = None,
) -> tuple[str, dict] | None:
    """Pick the `main` run matching `preferred_sha`, else the newest run with `artifact_name`."""
    ordered = list(runs)
    if preferred_sha:
        ordered.sort(key=lambda r: 0 if r.get("head_sha") == preferred_sha else 1)

    for run in ordered:
        run_id = run.get("id")
        head_sha = run.get("head_sha")
        if not isinstance(run_id, int) or not isinstance(head_sha, str):
            continue
        for artifact in artifacts_for_run(run_id):
            if artifact.get("name") == artifact_name and not artifact.get("expired"):
                return head_sha, artifact
    return None


def find_main_baseline_artifact(
    repo: str,
    artifact_name: str,
    *,
    preferred_sha: str | None = None,
    workflow_file: str = "ci.yml",
    max_runs: int = 25,
) -> tuple[str, dict] | None:
    """Find a non-expired `artifact_name` uploaded by a completed `main` push run."""
    data = gh_api_json(
        f"repos/{repo}/actions/workflows/{workflow_file}/runs"
        f"?branch=main&event=push&status=completed&per_page={max_runs}"
    )
    if not isinstance(data, dict):
        return None
    runs = data.get("workflow_runs")
    if not isinstance(runs, list):
        return None

    def fetch_artifacts(run_id: int) -> list[dict]:
        resp = gh_api_json(
            f"repos/{repo}/actions/runs/{run_id}/artifacts?name={artifact_name}&per_page=10"
        )
        if not isinstance(resp, dict):
            return []
        items = resp.get("artifacts")
        return items if isinstance(items, list) else []

    return select_baseline_run(
        runs,
        fetch_artifacts,
        artifact_name,
        preferred_sha=preferred_sha,
    )


def download_main_baseline(
    repo: str,
    artifact_name: str,
    dest: pathlib.Path,
    *,
    preferred_sha: str | None = None,
    workflow_file: str = "ci.yml",
) -> tuple[str, list[pathlib.Path]] | None:
    """Download and extract `artifact_name` from `main` into `dest`."""
    found = find_main_baseline_artifact(
        repo,
        artifact_name,
        preferred_sha=preferred_sha,
        workflow_file=workflow_file,
    )
    if found is None:
        return None
    head_sha, artifact = found
    raw = gh_api_bytes(f"repos/{repo}/actions/artifacts/{artifact['id']}/zip")
    dest.mkdir(parents=True, exist_ok=True)
    files = safe_extract_zip(raw, dest)
    return head_sha, files


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("artifact_name")
    parser.add_argument("--out", type=pathlib.Path, required=True)
    parser.add_argument("--base-sha", default=None)
    parser.add_argument("--repo", default=os.environ.get("GITHUB_REPOSITORY", ""))
    args = parser.parse_args()

    if not args.repo:
        raise SystemExit("error: --repo or GITHUB_REPOSITORY is required")
    result = download_main_baseline(
        args.repo,
        args.artifact_name,
        args.out,
        preferred_sha=args.base_sha or None,
    )
    if result is None:
        print(
            f"No main baseline artifact named {args.artifact_name!r} found.",
            file=sys.stderr,
        )
        return
    head_sha, files = result
    print(
        json.dumps(
            {
                "base_sha": head_sha,
                "files": [str(path) for path in files],
            }
        )
    )


if __name__ == "__main__":
    main()
