"""Unit tests for scripts/ci_report.py (stdlib only)."""

from __future__ import annotations

import pathlib
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import ci_report  # noqa: E402


class CiReportTests(unittest.TestCase):
    def test_strip_ansi_and_tail_lines(self) -> None:
        raw = "\x1b[31merror[E0308]\x1b[0m: mismatched types\r\n" + "\n".join(
            f"line {i}" for i in range(120)
        )
        cleaned = ci_report.tail_lines(raw, max_lines=10, max_chars=200)
        self.assertNotIn("\x1b", cleaned)
        self.assertIn("line 119", cleaned)
        self.assertNotIn("line 0", cleaned)

        huge = "x" * 1000
        clipped = ci_report.tail_lines(huge, max_lines=10, max_chars=120)
        self.assertTrue(clipped.startswith("...(truncated)\n"))
        self.assertLessEqual(len(clipped), 140)

    def test_has_failures(self) -> None:
        self.assertFalse(ci_report.has_failures({"a": "success", "b": "skipped"}))
        self.assertTrue(ci_report.has_failures({"a": "success", "b": "failure"}))
        self.assertTrue(ci_report.has_failures({"a": "cancelled"}))
        self.assertTrue(ci_report.has_failures({"a": "timed_out"}))

    def test_render_report_includes_marker_jobs_notes_and_logs(self) -> None:
        title, body = ci_report.render_report(
            workflow_id="daily-ci",
            workflow_name="Daily CI",
            repo="cyber-fishing/pica",
            sha="0123456789abcdef0123456789abcdef01234567",
            ref="main",
            event="schedule",
            run_url="https://github.com/cyber-fishing/pica/actions/runs/42",
            jobs=[
                ("governance", "success"),
                ("check-linux", "failure"),
                ("check-macos-intel-fallback", "skipped"),
            ],
            notes=["macOS 路由：native ARM64 (`macos-15`)"],
            failure_logs={"linux": "\x1b[1;31mFAILED\x1b[0m: test_foo"},
        )
        self.assertIn("0123456789", title)
        self.assertIn("<!-- pica-ci-report:daily-ci -->", body)
        self.assertIn("| `check-linux` | `failure` |", body)
        self.assertIn("native ARM64", body)
        self.assertIn("<details><summary>linux 失败日志节选</summary>", body)
        self.assertIn("FAILED: test_foo", body)
        self.assertNotIn("\x1b", body)
        self.assertLess(len(body), ci_report.MAX_BODY_CHARS)

    def test_render_report_handles_missing_logs_and_body_cap(self) -> None:
        _, empty_body = ci_report.render_report(
            workflow_id="nightly-fuzz",
            workflow_name="Nightly Fuzz",
            sha="abcdef123456",
            ref="main",
            event="schedule",
            run_url="https://example.invalid/run/1",
            jobs=[("fuzz", "timed_out")],
            notes=[],
            failure_logs={},
        )
        self.assertIn("<!-- pica-ci-report:nightly-fuzz -->", empty_body)
        self.assertIn("未收集到上传的失败日志文件", empty_body)

        huge_logs = {f"job-{i}": ("A" * 20000) for i in range(10)}
        _, capped_body = ci_report.render_report(
            workflow_id="daily-ci",
            workflow_name="Daily CI",
            sha="abcdef123456",
            ref="main",
            event="schedule",
            run_url="https://example.invalid/run/2",
            jobs=[("linux", "failure")],
            notes=[],
            failure_logs=huge_logs,
        )
        self.assertLessEqual(len(capped_body), ci_report.MAX_BODY_CHARS)
        self.assertEqual(capped_body.count("<details>"), capped_body.count("</details>"))

    def test_collect_logs_reads_nested_log_files_only(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            (root / "nested").mkdir()
            (root / "linux.log").write_text("linux boom", encoding="utf-8")
            (root / "nested" / "win.log").write_text("win boom", encoding="utf-8")
            (root / "ignore.txt").write_text("nope", encoding="utf-8")
            logs = ci_report.collect_logs(root)
            self.assertEqual(logs, {"linux": "linux boom", "nested/win": "win boom"})
        self.assertEqual(ci_report.collect_logs(root / "missing"), {})


if __name__ == "__main__":
    unittest.main()
