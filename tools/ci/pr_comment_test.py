"""Unit tests for the CI PR summary comment renderer and parsers."""

from __future__ import annotations

import io
import pathlib
import tempfile
import unittest
import zipfile

from unittest import mock

from tools.ci.pr_comment import (
    MARKER,
    ExemptionChange,
    ExpectationChange,
    RenderExpectations,
    PatchCoverage,
    PreviewInfo,
    ReportData,
    SizeEntry,
    SizeSnapshot,
    compute_patch_coverage,
    compute_patch_coverage_from_added,
    exemption_files,
    expectation_changes,
    format_delta,
    format_line_ranges,
    merge_lcov,
    normalize_source_path,
    parse_bench_report,
    parse_lcov,
    parse_patch_added_lines,
    parse_size_snapshot,
    parse_unified_diff_added_lines,
    parse_unneeded_expectations,
    pr_still_matches_head,
    render_comment,
    render_runs,
    safe_extract_zip,
    sanitize_preview_url,
    sanitize_raw_url,
)
from tools.ci.pr_comment.baseline_gap import (
    MAX_GAP_COMMITS,
    BaselineGap,
    GapCommit,
    find_baseline_gap,
    tested_base,
)


class PathAndLcovTest(unittest.TestCase):
    def test_normalize_source_path_across_platforms(self) -> None:
        self.assertEqual(
            normalize_source_path("/home/runner/work/mln-rs/mln-rs/crates/core/engine/src/lib.rs"),
            "crates/core/engine/src/lib.rs",
        )
        self.assertEqual(
            normalize_source_path("/Users/runner/work/mln-rs/mln-rs/src/lib.rs"),
            "src/lib.rs",
        )
        self.assertEqual(
            normalize_source_path(r"D:\a\mln-rs\mln-rs\crates\core\style\src\style.rs"),
            "crates/core/style/src/style.rs",
        )
        self.assertEqual(
            normalize_source_path("./ffi/c/src/lib.rs"),
            "ffi/c/src/lib.rs",
        )

    def test_parse_and_merge_lcov_takes_max_hits(self) -> None:
        linux = "\n".join(
            [
                "SF:/home/runner/work/mln-rs/mln-rs/crates/core/engine/src/a.rs",
                "DA:10,0",
                "DA:11,3",
                "DA:12,0",
                "end_of_record",
            ]
        )
        macos = "\n".join(
            [
                "SF:/Users/runner/mln-rs/crates/core/engine/src/a.rs",
                "DA:10,2",
                "DA:11,1",
                "DA:12,0",
                "end_of_record",
            ]
        )
        merged = merge_lcov([parse_lcov(linux), parse_lcov(macos)])
        self.assertEqual(
            merged["crates/core/engine/src/a.rs"], {10: 2, 11: 3, 12: 0}
        )


class PatchCoverageTest(unittest.TestCase):
    def test_parse_patch_added_lines(self) -> None:
        patch = "\n".join(
            [
                "@@ -10,3 +10,5 @@ fn foo() {",
                " context",
                "-removed",
                "+added1",
                "+added2",
                " context2",
                "+added3",
                "@@ -30,0 +33,2 @@ fn bar() {",
                "+bar1",
                "+bar2",
                "\\ No newline at end of file",
            ]
        )
        self.assertEqual(parse_patch_added_lines(patch), {11, 12, 14, 33, 34})

    def test_compute_patch_coverage_ignores_non_coverable_and_removed(self) -> None:
        lcov = {
            "crates/core/engine/src/foo.rs": {11: 1, 12: 0, 14: 0},
            "crates/core/engine/src/removed.rs": {1: 0},
        }
        changed_files = [
            {
                "filename": "crates/core/engine/src/foo.rs",
                "status": "modified",
                "patch": "@@ -10,2 +10,5 @@\n ctx\n+a\n+b\n+comment_not_in_lcov\n+d\n",
            },
            {
                "filename": "crates/core/engine/src/removed.rs",
                "status": "removed",
                "patch": "@@ -1,1 +0,0 @@\n-old\n",
            },
            {
                "filename": "README.md",
                "status": "modified",
                "patch": "@@ -1,1 +1,2 @@\n+# hello\n",
            },
        ]
        cov = compute_patch_coverage(changed_files, lcov)
        self.assertEqual(cov.covered, 1)
        self.assertEqual(cov.coverable, 3)
        self.assertEqual(cov.missed_by_file, {"crates/core/engine/src/foo.rs": [12, 14]})
        self.assertEqual(cov.truncated_files, [])

    def test_format_line_ranges(self) -> None:
        self.assertEqual(
            format_line_ranges([4, 5, 6, 10, 12, 13]),
            [(4, 6), (10, 10), (12, 13)],
        )


class SanitizeAndRenderTest(unittest.TestCase):
    def test_sanitize_preview_url_enforces_pages_host(self) -> None:
        self.assertEqual(
            sanitize_preview_url("https://pr-42.mln-rs.pages.dev"),
            "https://pr-42.mln-rs.pages.dev",
        )
        self.assertEqual(
            sanitize_preview_url("https://mln-rs.pages.dev/"),
            "https://mln-rs.pages.dev/",
        )
        for bad in (
            "http://pr-42.mln-rs.pages.dev",
            "https://evil.example/mln-rs.pages.dev",
            "https://mln-rs.pages.dev.evil.example",
            "https://pr-42.mln-rs.pages.dev/foo) [bar](https://evil.example",
            "javascript:alert(1)",
            "",
            None,
        ):
            with self.subTest(bad=bad):
                self.assertIsNone(sanitize_preview_url(bad))

    def test_render_returns_none_when_empty(self) -> None:
        report = ReportData(
            repository="maplibre/mln-rs",
            pr_number=42,
            head_sha="abcdef1234567890",
            run_url="https://github.com/maplibre/mln-rs/actions/runs/1",
            is_fork=False,
        )
        self.assertIsNone(render_comment(report))

    def test_render_preview_and_partial_coverage(self) -> None:
        report = ReportData(
            repository="maplibre/mln-rs",
            pr_number=42,
            head_sha="abcdef1234567890",
            run_url="https://github.com/maplibre/mln-rs/actions/runs/1",
            is_fork=False,
            preview=PreviewInfo(
                alias_url="https://pr-42.mln-rs.pages.dev",
                deployment_url="https://deadbeef.mln-rs.pages.dev",
            ),
            coverage=PatchCoverage(
                covered=9,
                coverable=12,
                missed_by_file={"crates/core/engine/src/a.rs": [10, 11, 20]},
                truncated_files=[],
            ),
        )
        body = render_comment(report)
        assert body is not None
        self.assertTrue(body.startswith(MARKER))
        self.assertIn("`abcdef1`", body)
        self.assertIn("[pr-42.mln-rs.pages.dev](https://pr-42.mln-rs.pages.dev)", body)
        self.assertIn("([commit](https://deadbeef.mln-rs.pages.dev))", body)
        self.assertIn("Patch **75.0%** (9/12 lines)", body)
        self.assertIn("https://app.codecov.io/gh/maplibre/mln-rs/pull/42", body)
        self.assertIn("Uncovered lines (3 lines in 1 file)", body)
        self.assertIn("[L10-L11](https://github.com/maplibre/mln-rs/blob/abcdef1234567890/crates/core/engine/src/a.rs#L10-L11)", body)
        self.assertIn("[L20](https://github.com/maplibre/mln-rs/blob/abcdef1234567890/crates/core/engine/src/a.rs#L20)", body)

    def test_render_fork_pr_omits_codecov_and_full_coverage_omits_details(self) -> None:
        report = ReportData(
            repository="maplibre/mln-rs",
            pr_number=42,
            head_sha="abcdef1234567890",
            run_url="https://github.com/maplibre/mln-rs/actions/runs/1",
            is_fork=True,
            coverage=PatchCoverage(
                covered=5,
                coverable=5,
                missed_by_file={},
                truncated_files=[],
            ),
        )
        body = render_comment(report)
        assert body is not None
        self.assertIn("Patch **100.0%** (5/5 lines)", body)
        self.assertNotIn("Codecov", body)
        self.assertNotIn("<details>", body)

    def test_safe_extract_zip_rejects_traversal(self) -> None:
        buf = io.BytesIO()
        with zipfile.ZipFile(buf, "w") as zf:
            zf.writestr("../escape.txt", "boom")
        with tempfile.TemporaryDirectory() as tmp:
            with self.assertRaises(ValueError):
                safe_extract_zip(buf.getvalue(), pathlib.Path(tmp))

    def test_parse_unified_diff_added_lines_and_coverage(self) -> None:
        diff_text = "\n".join(
            [
                "diff --git a/crates/core/engine/src/a.rs b/crates/core/engine/src/a.rs",
                "--- a/crates/core/engine/src/a.rs",
                "+++ b/crates/core/engine/src/a.rs",
                "@@ -20,0 +25,2 @@",
                "+let x = 1;",
                "+let y = 2;",
                "diff --git a/crates/core/engine/src/deleted.rs b/crates/core/engine/src/deleted.rs",
                "--- a/crates/core/engine/src/deleted.rs",
                "+++ /dev/null",
                "@@ -1,2 +0,0 @@",
                "-old1",
                "-old2",
                "diff --git a/../escape.rs b/../escape.rs",
                "--- a/../escape.rs",
                "+++ b/../escape.rs",
                "@@ -1,0 +1,1 @@",
                "+bad",
            ]
        )
        added = parse_unified_diff_added_lines(diff_text)
        self.assertEqual(added, {"crates/core/engine/src/a.rs": {25, 26}})
        cov = compute_patch_coverage_from_added(
            added, {"crates/core/engine/src/a.rs": {25: 1, 26: 0}}
        )
        self.assertEqual(cov.covered, 1)
        self.assertEqual(cov.coverable, 2)
        self.assertEqual(cov.missed_by_file, {"crates/core/engine/src/a.rs": [26]})

    def test_pr_still_matches_head(self) -> None:
        with mock.patch(
            "tools.ci.pr_comment.gh_api_json",
            return_value={"state": "open", "head": {"sha": "abc"}},
        ):
            self.assertTrue(pr_still_matches_head("maplibre/mln-rs", 1, "abc"))
            self.assertFalse(pr_still_matches_head("maplibre/mln-rs", 1, "def"))
        with mock.patch(
            "tools.ci.pr_comment.gh_api_json",
            return_value={"state": "closed", "head": {"sha": "abc"}},
        ):
            self.assertFalse(pr_still_matches_head("maplibre/mln-rs", 1, "abc"))

    def test_parse_and_render_binary_sizes(self) -> None:
        base_wasm = parse_size_snapshot(
            {
                "format": 1,
                "kind": "wasm",
                "name": "maplibre_native_c_bg.wasm",
                "total": 4_000_000,
                "brotli": 1_400_000,
                "crates": {"mln_engine": 900_000, "mln_style": 300_000},
            }
        )
        cur_wasm = parse_size_snapshot(
            {
                "format": 1,
                "kind": "wasm",
                "name": "maplibre_native_c_bg.wasm",
                "total": 4_010_240,
                "brotli": 1_403_072,
                "crates": {"mln_engine": 910_240, "mln_style": 300_000},
            }
        )
        base_native = parse_size_snapshot(
            {
                "format": 1,
                "kind": "native",
                "name": "libmaplibre_native_c.so",
                "total": 12_000_000,
                "gzip": 4_000_000,
                "sections": {".text": 9_000_000},
            }
        )
        cur_native = parse_size_snapshot(
            {
                "format": 1,
                "kind": "native",
                "name": "libmaplibre_native_c.so",
                "total": 11_995_904,
                "gzip": 3_998_000,
                "sections": {".text": 8_995_904},
            }
        )
        assert base_wasm and cur_wasm and base_native and cur_native
        report = ReportData(
            repository="maplibre/mln-rs",
            pr_number=42,
            head_sha="abcdef1234567890",
            run_url="https://github.com/maplibre/mln-rs/actions/runs/1",
            is_fork=False,
            sizes=[
                SizeEntry(current=cur_native, base=base_native, base_sha="1234567890"),
                SizeEntry(current=cur_wasm, base=base_wasm, base_sha="1234567890"),
            ],
        )
        body = render_comment(report)
        assert body is not None
        self.assertIn("**Binary size**", body)
        self.assertIn("`maplibre_native_c.wasm`", body)
        self.assertIn("`libmaplibre_native_c.so`", body)
        self.assertIn("Binary size breakdown (vs `main` @ `1234567`)", body)
        self.assertIn("Top changed crates in `maplibre_native_c.wasm`", body)
        self.assertIn("`mln_engine`", body)
        self.assertIn("Top changed sections in `libmaplibre_native_c.so`", body)
        self.assertIn("`.text`", body)

    def test_format_delta_units(self) -> None:
        self.assertEqual(format_delta(100, 100), "0 B (0.0%)")
        self.assertEqual(format_delta(1000, 1500), "+500 B (+50.0%)")
        self.assertEqual(format_delta(4096, 2048), "-2.0 KiB (-50.0%)")
        self.assertEqual(format_delta(0, 512), "+512 B (new)")

    def test_parse_and_render_bench_report_ignores_time_metrics(self) -> None:
        payload = {
            "base": "main",
            "base_commit": "1234567890abcdef",
            "harness": "h1",
            "base_harness": "h1",
            "scenarios": [
                {
                    "scenario": "macro/frame/street",
                    "environment": {
                        "os": "Linux 6.12",
                        "arch": "x86_64",
                        "cpu": "AMD EPYC",
                        "gpu": {
                            "name": "llvmpipe (LLVM 19)",
                            "backend": "webgpu",
                            "software": True,
                        },
                    },
                    "not_comparable": None,
                    "metrics": [
                        {
                            "name": "allocations",
                            "kind": "count",
                            "unit": "count",
                            "base": 1000.0,
                            "candidate": 900.0,
                            "change": -0.1,
                            "noise": 0.0,
                            "moved": "less",
                        },
                        {
                            "name": "wall",
                            "kind": "time",
                            "unit": "ms",
                            "base": 10.0,
                            "candidate": 12.0,
                            "change": 0.2,
                            "noise": None,
                            "moved": "more",
                        },
                    ],
                },
                {
                    "scenario": "micro/style/parse/small",
                    "environment": {"os": "Linux 6.12", "arch": "x86_64"},
                    "not_comparable": None,
                    "metrics": [
                        {
                            "name": "allocated",
                            "kind": "count",
                            "unit": "bytes",
                            "base": 2048.0,
                            "candidate": 4096.0,
                            "change": 1.0,
                            "noise": 0.0,
                            "moved": "more",
                        }
                    ],
                },
            ],
        }
        bench = parse_bench_report(payload)
        assert bench is not None
        self.assertEqual(len(bench.movers), 2)
        report = ReportData(
            repository="maplibre/mln-rs",
            pr_number=42,
            head_sha="abcdef1234567890",
            run_url="https://github.com/maplibre/mln-rs/actions/runs/1",
            is_fork=False,
            bench=bench,
        )
        body = render_comment(report)
        assert body is not None
        self.assertIn("**Benchmarks**", body)
        self.assertIn("**2 moved** (1 more, 1 less) across 2 of 2 scenarios", body)
        self.assertIn("`linux-x86_64 · webgpu / llvmpipe`", body)
        self.assertIn("`macro/frame/street`", body)
        self.assertIn("`allocated`", body)
        self.assertNotIn("`wall`", body)

    def test_render_bench_report_quiet_when_no_movers(self) -> None:
        bench = parse_bench_report(
            {
                "base_commit": "1234567890abcdef",
                "harness": "h1",
                "base_harness": "h1",
                "scenarios": [
                    {
                        "scenario": "micro/style/parse/small",
                        "environment": {"os": "Linux 6.12", "arch": "x86_64"},
                        "not_comparable": None,
                        "metrics": [],
                    }
                ],
            }
        )
        assert bench is not None
        report = ReportData(
            repository="maplibre/mln-rs",
            pr_number=42,
            head_sha="abcdef1234567890",
            run_url="https://github.com/maplibre/mln-rs/actions/runs/1",
            is_fork=False,
            bench=bench,
        )
        body = render_comment(report)
        assert body is not None
        self.assertIn("No count changes beyond noise across 1 scenarios", body)
        self.assertNotIn("<details>", body)



def _sha(n: int) -> str:
    return f"{n:07x}" + "0" * 33


def _compare_response(ahead_by: int, behind_by: int, titles: list[str]) -> dict:
    return {
        "ahead_by": ahead_by,
        "behind_by": behind_by,
        "commits": [
            {"sha": _sha(100 + i), "commit": {"message": f"{title}\n\nbody"}}
            for i, title in enumerate(titles)
        ],
    }


class BaselineGapTest(unittest.TestCase):
    BASE = _sha(1)
    BASELINE = _sha(2)

    def test_find_baseline_gap(self) -> None:
        cases = [
            ("exact base", self.BASE, [], None),
            (
                "older baseline",
                self.BASELINE,
                [_compare_response(2, 0, ["perf: a (#1)", "perf: b (#2)"])],
                (2, ["perf: a (#1)", "perf: b (#2)"], 0, []),
            ),
            (
                "newer baseline",
                self.BASELINE,
                [_compare_response(0, 1, []), _compare_response(1, 0, ["feat: c (#3)"])],
                (0, [], 1, ["feat: c (#3)"]),
            ),
        ]
        for name, baseline, responses, expected in cases:
            with self.subTest(name), mock.patch(
                "tools.ci.pr_comment.baseline_gap.gh_api_json", side_effect=responses
            ) as api:
                gap = find_baseline_gap("maplibre/mln-rs", baseline, self.BASE)
                self.assertEqual(api.call_count, len(responses))
                if expected is None:
                    self.assertIsNone(gap)
                    continue
                assert gap is not None
                self.assertEqual(
                    (
                        gap.behind,
                        [c.title for c in gap.behind_commits],
                        gap.ahead,
                        [c.title for c in gap.ahead_commits],
                    ),
                    expected,
                )

    def test_tested_base_is_the_first_parent_of_a_merge_of_the_head(self) -> None:
        head, merge = _sha(3), _sha(4)
        cases = [
            ("merge of the head", [self.BASE, head], self.BASE),
            ("merge of another commit", [self.BASE, _sha(5)], None),
            ("not a merge", [self.BASE], None),
        ]
        for name, parents, expected in cases:
            with self.subTest(name), mock.patch(
                "tools.ci.pr_comment.baseline_gap.gh_api_json",
                return_value={"parents": [{"sha": sha} for sha in parents]},
            ):
                self.assertEqual(tested_base("maplibre/mln-rs", merge, head), expected)

    def test_render_lists_the_commits_a_baseline_gap_adds(self) -> None:
        bench = parse_bench_report(
            {"base_commit": self.BASELINE, "harness": "h", "base_harness": "h", "scenarios": []}
        )
        assert bench is not None
        many = [GapCommit(_sha(100 + i), f"perf: change {i} (#{i})") for i in range(20)]
        cases = [
            ("exact base", {}, [], []),
            (
                "older baseline",
                {self.BASELINE: BaselineGap(self.BASELINE, 2, many[:2], 0, [])},
                [
                    f"(vs `{self.BASELINE[:7]}`) · baseline `{self.BASELINE[:7]}` is 2 commits behind this PR's base |",
                    "counts these commits together with this PR",
                    f"- [`{_sha(101)[:7]}`](https://github.com/maplibre/mln-rs/commit/{_sha(101)}) "
                    "perf\\: change 1 \\(\\#1\\)",
                ],
                ["…and"],
            ),
            (
                "truncated",
                {self.BASELINE: BaselineGap(self.BASELINE, 30, many, 1, many[:1])},
                [
                    "is 30 commits behind and 1 ahead of this PR's base",
                    "perf\\: change 19 ",
                    f"- *…and {30 - MAX_GAP_COMMITS} more*",
                    "baseline also has these commits, which this run lacks",
                ],
                [f"perf\\: change {19 - MAX_GAP_COMMITS} "],
            ),
        ]
        for name, gaps, present, absent in cases:
            with self.subTest(name):
                body = render_comment(
                    ReportData(
                        repository="maplibre/mln-rs",
                        pr_number=42,
                        head_sha="abcdef1234567890",
                        run_url="https://github.com/maplibre/mln-rs/actions/runs/1",
                        is_fork=False,
                        bench=bench,
                        baseline_gaps=gaps,
                    )
                )
                assert body is not None
                self.assertEqual(body.count("this PR's base"), 2 if gaps else 0)
                for text in present:
                    self.assertIn(text, body)
                for text in absent:
                    self.assertNotIn(text, body)


class RenderExpectationsTest(unittest.TestCase):
    def test_expectation_changes_group_images_by_test(self) -> None:
        prefix = "tools/render-test/expectations/"
        changed = [
            {"filename": prefix + "static/a/expected.png", "status": "added"},
            {"filename": prefix + "static/b/expected.png", "status": "modified"},
            {"filename": prefix + "static/c/expected.png", "status": "removed"},
            {"filename": prefix + "static/c/expected-opengl.png", "status": "added"},
            {"filename": prefix + "static/d/expected.png", "status": "removed"},
            {"filename": prefix + "static/e/expected.png", "previous_filename": prefix + "static/f/expected.png", "status": "renamed"},
            {"filename": prefix + "reasons.json", "status": "modified"},
            {"filename": "tools/render-test/src/runner.rs", "status": "modified"},
        ]
        self.assertEqual(
            expectation_changes(changed),
            {
                "static/a": "added",
                "static/b": "changed",
                "static/c": "changed",
                "static/d": "removed",
                "static/e": "added",
                "static/f": "removed",
            },
        )

    def test_parse_unneeded_expectations_names_the_runs(self) -> None:
        results = {
            "macos-metal macos-metal": [
                {"id": "static/a", "unneeded_expectations": True},
                {"id": "static/b"},
            ],
            "linux-gl linux-opengl": [{"id": "static/a", "unneeded_expectations": True}],
            "broken": {"not": "a list"},
        }
        self.assertEqual(
            parse_unneeded_expectations(results, {"linux-gl", "macos-metal"}),
            {"static/a": ["linux-gl linux-opengl", "macos-metal macos-metal"]},
        )

    def test_parse_unneeded_expectations_keeps_images_a_run_needs(self) -> None:
        results = {
            "macos-metal macos-metal": [
                {"id": "static/a", "status": "Passed", "unneeded_expectations": True},
                {"id": "static/b", "status": "Passed", "unneeded_expectations": True},
            ],
            "linux-gl linux-opengl": [
                # Passes only with its extra images: they stay.
                {"id": "static/a", "status": "Passed"},
                # Fails either way: its extra images don't help it.
                {"id": "static/b", "status": "Failed"},
            ],
        }
        self.assertEqual(
            parse_unneeded_expectations(results, {"linux-gl", "macos-metal"}),
            {"static/b": ["macos-metal macos-metal"]},
        )

    def test_parse_unneeded_expectations_waits_for_every_run(self) -> None:
        results = {
            "linux-gl linux-opengl": [
                {"id": "static/a", "status": "Passed", "unneeded_expectations": True},
            ],
            "android-gl broken": {"not": "a list"},
        }
        self.assertEqual(parse_unneeded_expectations(results, {"linux-gl", "android-gl"}), {})
        self.assertEqual(parse_unneeded_expectations(results, {"linux-gl", "ohos-gl"}), {})

    def test_render_runs_name_each_jobs_render_results(self) -> None:
        runs = render_runs()
        self.assertEqual(len(runs), 20)
        for run in ("linux-webgpu", "windows-gl-desktop", "android-gl", "ohos-gl", "freebsd-vulkan"):
            with self.subTest(run=run):
                self.assertIn(run, runs)

    def test_sanitize_raw_url(self) -> None:
        good = "https://raw.githubusercontent.com/maplibre/mln-rs/abc/a%23b/expected.png"
        self.assertEqual(sanitize_raw_url(good), good)
        for bad in (
            "http://raw.githubusercontent.com/a.png",
            "https://evil.example/raw.githubusercontent.com/a.png",
            'https://raw.githubusercontent.com/a.png" onerror="x',
            "https://user@raw.githubusercontent.com/a.png",
            None,
        ):
            with self.subTest(bad=bad):
                self.assertIsNone(sanitize_raw_url(bad))

    def test_render_shows_images_reasons_and_unneeded(self) -> None:
        spec = "https://raw.githubusercontent.com/maplibre/maplibre-style-spec/c/spec.png"
        after = "https://raw.githubusercontent.com/maplibre/mln-rs/h/after.png"
        report = ReportData(
            repository="maplibre/mln-rs",
            pr_number=42,
            head_sha="abcdef1234567890",
            run_url="https://github.com/maplibre/mln-rs/actions/runs/1",
            is_fork=False,
            expectations=RenderExpectations(
                changes=[
                    ExpectationChange(
                        "static/a`x", "added", "Native's <b>image</b> | *dropped* @someone $x$", [spec], [], [after]
                    )
                ],
                unneeded={"static/b": ["macos-metal"]},
            ),
        )
        body = render_comment(report)
        assert body is not None
        self.assertIn("| **Render exemptions** | extra images 1 added, 1 unneeded |", body)
        self.assertIn(
            "**Extra images added**: Native's &lt;b&gt;image&lt;/b&gt; \\| \\*dropped\\* \\@someone \\$x\\$", body
        )
        self.assertIn("| static/a\\`x |", body)
        self.assertIn(f'<img src="{spec}" width="160" alt="the style spec image">', body)
        self.assertIn(f'<img src="{after}" width="160" alt="the image after">', body)
        self.assertIn("- static/b (macos\\-metal)", body)

    def test_status_comes_from_the_images_before_and_after(self) -> None:
        import tools.ci.pr_comment.expectations as expectations_mod

        prefix = "tools/render-test/expectations/"
        changed = [
            {"filename": prefix + "static/a/expected-other.png", "status": "added"},
            {"filename": prefix + "static/b/expected.png", "status": "added"},
            {"filename": prefix + "static/c/expected.png", "status": "removed"},
        ]
        images = {
            ("maplibre/mln-rs", "static/a", "base"): ["a-old"],
            ("maplibre/mln-rs", "static/a", "head"): ["a-old", "a-new"],
            ("maplibre/mln-rs", "static/b", "head"): ["b"],
            ("maplibre/mln-rs", "static/c", "base"): ["c"],
        }

        def urls(repo: str, directory: str, ref: str) -> list[str]:
            return images.get((repo, directory.removeprefix(prefix), ref), [])

        with mock.patch.object(expectations_mod, "_expected_image_urls", side_effect=urls), mock.patch.object(
            expectations_mod, "_reasons", return_value={}
        ), mock.patch.object(expectations_mod, "_style_spec_commit", return_value=None):
            expectations = expectations_mod.load_render_expectations(
                "maplibre/mln-rs", "maplibre/mln-rs", "base", "head", changed, {}
            )
        assert expectations is not None
        by_id = {change.test_id: change for change in expectations.changes}
        self.assertEqual(
            (by_id["static/a"].status, by_id["static/a"].before, by_id["static/a"].after),
            ("changed", ["a-old"], ["a-old", "a-new"]),
        )
        self.assertEqual(by_id["static/b"].status, "added")
        self.assertEqual(by_id["static/c"].status, "removed")

    def test_exemption_files_are_the_ignore_and_allowance_files(self) -> None:
        changed = [
            {"filename": "tools/render-test/ignores/all.json"},
            {"filename": "tools/render-test/ignores/new.json", "previous_filename": "tools/render-test/ignores/old.json"},
            {"filename": "tools/render-test/allowed.json"},
            {"filename": "tools/render-test/allowed-opengl.json"},
            {"filename": "tools/render-test/expectations/reasons.json"},
            {"filename": "tools/render-test/manifests/linux-wgpu.json"},
            {"filename": "tools/render-test/ignores/sub/x.json"},
        ]
        self.assertEqual(
            exemption_files(changed),
            [
                "tools/render-test/allowed-opengl.json",
                "tools/render-test/allowed.json",
                "tools/render-test/ignores/all.json",
                "tools/render-test/ignores/new.json",
                "tools/render-test/ignores/old.json",
            ],
        )

    def test_entry_changes_compare_ignores_and_allowances(self) -> None:
        import tools.ci.pr_comment.expectations as expectations_mod

        before = expectations_mod.parse_entries(
            b'{"static/a": "skip - gone", "static/b": "old", "static/c": "same", "static/d": {"allowed": 0.001, "reason": "r"}}'
        )
        after = expectations_mod.parse_entries(
            b'{"static/b": "new", "static/c": "same", "static/d": {"allowed": 0.002, "reason": "r"}, "static/e": "added"}'
        )
        changes = expectations_mod.entry_changes("ignores/all.json", before, after)
        self.assertEqual(
            [(change.test_id, change.status, change.before, change.after) for change in changes],
            [
                ("static/a", "removed", "skip - gone", None),
                ("static/b", "changed", "old", "new"),
                ("static/d", "changed", "allowed 0.001: r", "allowed 0.002: r"),
                ("static/e", "added", None, "added"),
            ],
        )
        self.assertEqual(expectations_mod.parse_entries(b"not json"), {})

    def test_render_groups_exemptions_by_their_entries(self) -> None:
        spec = "https://raw.githubusercontent.com/maplibre/maplibre-style-spec/c/spec.png"
        report = ReportData(
            repository="maplibre/mln-rs",
            pr_number=42,
            head_sha="abcdef1234567890",
            run_url="https://github.com/maplibre/mln-rs/actions/runs/1",
            is_fork=False,
            expectations=RenderExpectations(
                changes=[],
                unneeded={},
                exemptions=[
                    ExemptionChange("static/a", "ignores/all.json", "old", "new", [spec]),
                    ExemptionChange("static/b", "ignores/all.json", "old", "new", []),
                    ExemptionChange("static/c", "allowed.json", "allowed 0.1: r", None, []),
                ],
            ),
        )
        body = render_comment(report)
        assert body is not None
        self.assertIn("| **Render exemptions** | allowed\\.json 1 changed, ignores/all\\.json 2 changed |", body)
        self.assertEqual(body.count("**ignores/all\\.json changed**: new"), 1)
        self.assertIn("*Before*: old", body)
        self.assertIn(f'| static/a | <img src="{spec}" width="160" alt="the style spec image"> |', body)
        self.assertIn("| static/b | — |", body)
        self.assertIn("**allowed\\.json removed**: allowed 0\\.1\\: r", body)

    def test_render_lists_tests_past_the_budget_by_id(self) -> None:
        import tools.ci.pr_comment.expectations as expectations_mod

        spec = "https://raw.githubusercontent.com/maplibre/maplibre-style-spec/c/" + "x" * 200 + ".png"
        # One group of tests that share a reason, larger than the budget.
        exemptions = [ExemptionChange(f"static/t{i}", "ignores/all.json", None, "shared", [spec]) for i in range(400)]
        expectations = RenderExpectations(changes=[], unneeded={}, exemptions=exemptions)
        _, details = expectations_mod.render_expectations_row(expectations)
        assert details is not None
        self.assertLess(len(details), expectations_mod.MAX_SECTION_CHARS + 10_000)
        self.assertIn("more tests:* ", details)
        self.assertIn("static/t399", details)
        # The group keeps its heading and the rows that fit.
        self.assertIn("**ignores/all\\.json added**: shared", details)
        self.assertIn("| static/t0 |", details)
        self.assertNotIn("| static/t399 |", details)

    def test_a_changed_reason_alone_changes_its_test(self) -> None:
        import tools.ci.pr_comment.expectations as expectations_mod

        changed = [{"filename": "tools/render-test/expectations/reasons.json", "status": "modified"}]
        reasons = {"base": {"static/a": "old", "static/b": "same"}, "head": {"static/a": "new", "static/b": "same"}}
        with mock.patch.object(
            expectations_mod, "_expected_image_urls", side_effect=lambda repo, directory, ref: ["image"]
        ), mock.patch.object(
            expectations_mod, "_reasons", side_effect=lambda repo, ref: reasons[ref]
        ), mock.patch.object(expectations_mod, "_style_spec_commit", return_value=None):
            expectations = expectations_mod.load_render_expectations(
                "maplibre/mln-rs", "maplibre/mln-rs", "base", "head", changed, {}
            )
        assert expectations is not None
        self.assertEqual(
            [(change.test_id, change.status, change.reason, change.previous_reason) for change in expectations.changes],
            [("static/a", "changed", "new", "old")],
        )

    def test_a_test_with_extra_images_shows_the_spec_images_once(self) -> None:
        import tools.ci.pr_comment.expectations as expectations_mod

        changed = [
            {"filename": "tools/render-test/expectations/static/a/expected.png", "status": "added"},
            {"filename": "tools/render-test/ignores/all.json", "status": "modified"},
        ]
        files = {"base": b'{"static/a": "old", "static/b": "old"}', "head": b"{}"}
        with mock.patch.object(
            expectations_mod, "_expected_image_urls", side_effect=lambda repo, directory, ref: [f"{directory}@{ref}"]
        ), mock.patch.object(expectations_mod, "_reasons", return_value={}), mock.patch.object(
            expectations_mod, "_style_spec_commit", return_value="spec"
        ), mock.patch.object(expectations_mod, "_repo_file", side_effect=lambda repo, path, ref: files[ref]):
            expectations = expectations_mod.load_render_expectations(
                "maplibre/mln-rs", "maplibre/mln-rs", "base", "head", changed, {}
            )
        assert expectations is not None
        self.assertEqual(len(expectations.changes[0].spec), 1)
        self.assertEqual({e.test_id: len(e.spec) for e in expectations.exemptions}, {"static/a": 0, "static/b": 1})

    def test_a_removed_reason_shows_as_removed(self) -> None:
        import tools.ci.pr_comment.expectations as expectations_mod

        changed = [{"filename": "tools/render-test/expectations/reasons.json", "status": "modified"}]
        reasons = {"base": {"static/a": "old"}, "head": {}}
        with mock.patch.object(
            expectations_mod, "_expected_image_urls", side_effect=lambda repo, directory, ref: ["image"]
        ), mock.patch.object(
            expectations_mod, "_reasons", side_effect=lambda repo, ref: reasons[ref]
        ), mock.patch.object(expectations_mod, "_style_spec_commit", return_value=None):
            expectations = expectations_mod.load_render_expectations(
                "maplibre/mln-rs", "maplibre/mln-rs", "base", "head", changed, {}
            )
        assert expectations is not None
        change = expectations.changes[0]
        self.assertEqual((change.reason, change.previous_reason), (None, "old"))

    def test_render_skips_empty_expectations(self) -> None:
        report = ReportData(
            repository="maplibre/mln-rs",
            pr_number=42,
            head_sha="abcdef1234567890",
            run_url="https://github.com/maplibre/mln-rs/actions/runs/1",
            is_fork=False,
            expectations=RenderExpectations(changes=[], unneeded={}),
        )
        self.assertIsNone(render_comment(report))


if __name__ == "__main__":
    unittest.main()
