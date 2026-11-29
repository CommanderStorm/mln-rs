"""Unit tests for main CI baseline artifact lookup."""

from __future__ import annotations

import unittest

from tools.ci.baseline import select_baseline_run


class BaselineSelectionTest(unittest.TestCase):
    def test_prefers_exact_base_sha_when_available(self) -> None:
        runs = [
            {"id": 3, "head_sha": "ccc"},
            {"id": 2, "head_sha": "bbb"},
            {"id": 1, "head_sha": "aaa"},
        ]
        artifacts = {
            3: [{"id": 30, "name": "ci-report-size-wasm", "expired": False}],
            2: [{"id": 20, "name": "ci-report-size-wasm", "expired": False}],
            1: [{"id": 10, "name": "ci-report-size-wasm", "expired": False}],
        }
        result = select_baseline_run(
            runs,
            lambda run_id: artifacts[run_id],
            "ci-report-size-wasm",
            preferred_sha="bbb",
        )
        self.assertEqual(result, ("bbb", artifacts[2][0]))

    def test_falls_back_to_newest_non_expired_run(self) -> None:
        runs = [
            {"id": 3, "head_sha": "ccc"},
            {"id": 2, "head_sha": "bbb"},
            {"id": 1, "head_sha": "aaa"},
        ]
        artifacts = {
            3: [{"id": 30, "name": "ci-report-size-wasm", "expired": True}],
            2: [],
            1: [{"id": 10, "name": "ci-report-size-wasm", "expired": False}],
        }
        result = select_baseline_run(
            runs,
            lambda run_id: artifacts[run_id],
            "ci-report-size-wasm",
            preferred_sha="ddd",
        )
        self.assertEqual(result, ("aaa", artifacts[1][0]))

    def test_returns_none_when_missing(self) -> None:
        runs = [{"id": 1, "head_sha": "aaa"}]
        result = select_baseline_run(
            runs, lambda _: [], "ci-report-size-wasm", preferred_sha="aaa"
        )
        self.assertIsNone(result)


if __name__ == "__main__":
    unittest.main()
