"""The commits a comparison against a saved `main` baseline measures besides the PR's own.

A pull request run builds GitHub's merge of the PR into its base branch, so its
side holds every commit of the merge's first parent. A baseline from an older
`main` commit lacks some of them, and one from a newer commit has some the run
lacks; each comparison then measures those commits too.
"""

from __future__ import annotations

import dataclasses
import re
import subprocess

from tools.ci.baseline import gh_api_json
from tools.ci.pr_comment.markdown import literal_md

MAX_GAP_COMMITS = 15

_SHA = re.compile(r"[0-9a-f]{40}")


@dataclasses.dataclass(frozen=True)
class GapCommit:
    sha: str
    title: str


@dataclasses.dataclass(frozen=True)
class BaselineGap:
    baseline: str
    # Commits the run tested on top of that the baseline lacks: their changes
    # count as the PR's.
    behind: int
    behind_commits: list[GapCommit]
    # Commits the baseline has that the run lacks: their changes count reversed.
    ahead: int
    ahead_commits: list[GapCommit]


def tested_base(repo: str, merge_sha: str, head_sha: str) -> str | None:
    """The first parent of the merge commit a run tested, if it merged `head_sha`."""
    if not _SHA.fullmatch(merge_sha):
        return None
    try:
        commit = gh_api_json(f"repos/{repo}/git/commits/{merge_sha}")
    except subprocess.CalledProcessError:
        return None
    parents = commit.get("parents") if isinstance(commit, dict) else None
    shas = [p.get("sha") for p in parents] if isinstance(parents, list) else []
    if len(shas) != 2 or shas[1] != head_sha or not isinstance(shas[0], str):
        return None
    return shas[0]


def _compare(repo: str, old: str, new: str) -> tuple[int, int, list[GapCommit]]:
    """`new`'s commits that `old` lacks, the count of the reverse, and `new`'s commits."""
    data = gh_api_json(f"repos/{repo}/compare/{old}...{new}")
    if not isinstance(data, dict):
        raise ValueError("compare response is not an object")
    commits = [
        GapCommit(sha=c["sha"], title=c["commit"]["message"].split("\n", 1)[0])
        for c in data.get("commits", [])
    ]
    return int(data["ahead_by"]), int(data["behind_by"]), commits


def find_baseline_gap(repo: str, baseline: str, base: str) -> BaselineGap | None:
    """How `baseline` differs from `base`, the commit a run merged the PR into.

    None when they are the same commit, or when GitHub can't compare them.
    """
    if baseline == base or not (_SHA.fullmatch(baseline) and _SHA.fullmatch(base)):
        return None
    try:
        behind, ahead, behind_commits = _compare(repo, baseline, base)
        ahead_commits = _compare(repo, base, baseline)[2] if ahead else []
    except (subprocess.CalledProcessError, KeyError, TypeError, ValueError):
        return None
    if not (behind or ahead):
        return None
    return BaselineGap(baseline, behind, behind_commits, ahead, ahead_commits)


def _commits(n: int) -> str:
    return f"{n} commit{'' if n == 1 else 's'}"


def gap_note(gap: BaselineGap) -> str:
    """A short clause, such as "baseline `c281003` is 10 commits behind this PR's base"."""
    if not gap.ahead:
        relation = f"{_commits(gap.behind)} behind"
    elif not gap.behind:
        relation = f"{_commits(gap.ahead)} ahead of"
    else:
        relation = f"{_commits(gap.behind)} behind and {gap.ahead} ahead of"
    return f"baseline `{gap.baseline[:7]}` is {relation} this PR's base"


def _commit_list(repo: str, total: int, commits: list[GapCommit]) -> list[str]:
    shown = list(reversed(commits))[:MAX_GAP_COMMITS]
    lines = [
        f"- [`{c.sha[:7]}`](https://github.com/{repo}/commit/{c.sha}) {literal_md(c.title)}"
        for c in shown
        if _SHA.fullmatch(c.sha)
    ]
    if total > len(lines):
        lines.append(f"- *…and {total - len(lines)} more*")
    return lines


def render_gap_details(repo: str, gap: BaselineGap) -> str:
    lines = [f"<details><summary>The {gap_note(gap)}</summary>", ""]
    if gap.behind:
        lines.append("The comparison counts these commits together with this PR:")
        lines.append("")
        lines.extend(_commit_list(repo, gap.behind, gap.behind_commits))
        lines.append("")
    if gap.ahead:
        lines.append("The baseline also has these commits, which this run lacks:")
        lines.append("")
        lines.extend(_commit_list(repo, gap.ahead, gap.ahead_commits))
        lines.append("")
    lines.append("</details>")
    return "\n".join(lines)
