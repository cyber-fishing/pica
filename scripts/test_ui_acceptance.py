"""Tests for the #295 sample generator and CSV summary.

Run: python3 -I -m unittest discover -s scripts -p 'test_ui_acceptance.py'
"""

import contextlib
import io
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

import ui_acceptance_samples as samples
import ui_acceptance_summary as summary

HEADER = (
    "case,round,chars,files,first_ms,interactive_ms,review_ms,return_ms,caret_restored,"
    "frames,p50_ms,p95_ms,edit_p95_ms,prepare_p95_ms,over_16_7,over_8_3"
)


def row(case: str, round_: int, first: float, restored: str, over: int) -> str:
    return f"{case},{round_},98,5,{first},10.0,6.0,16.0,{restored},62,1.0,1.2,1.4,0.2,{over},{over + 1}"


class SampleTests(unittest.TestCase):
    def test_short_note_mixes_chinese_and_english(self):
        note = samples.short_note(3)
        self.assertTrue(note.startswith("# 记录 00003\n"))
        self.assertTrue(any("一" <= c <= "鿿" for c in note))
        self.assertTrue(any(c.isascii() and c.isalpha() for c in note))

    def test_long_note_is_exactly_one_million_characters(self):
        text = samples.long_note()
        self.assertEqual(len(text), samples.LONG_CHARS)
        self.assertIn("## 第 2 节 Section 2", text)
        self.assertNotIn("\r", text)

    def test_write_notes_names_the_target_first(self):
        with tempfile.TemporaryDirectory(prefix="样本 🙂 ") as tmp:
            directory = Path(tmp) / "目录 space"
            samples.write_notes(directory, 3)
            names = sorted(p.name for p in directory.iterdir())
            self.assertEqual(names, ["00-target.md", "note-00001.md", "note-00002.md"])

    def test_main_is_deterministic(self):
        with tempfile.TemporaryDirectory() as tmp:
            outputs = [Path(tmp) / "a", Path(tmp) / "b"]
            with mock.patch.object(samples, "TREE_FILES", 12):
                for out in outputs:
                    with mock.patch.object(sys, "argv", ["samples", str(out)]):
                        self.assertEqual(samples.main(), 0)
            for name in ("small/00-target.md", "tree/note-00011.md", "long/00-target.md"):
                self.assertEqual((outputs[0] / name).read_bytes(), (outputs[1] / name).read_bytes())
            self.assertEqual(len(list((outputs[0] / "tree").iterdir())), 12)

    def test_main_rejects_missing_argument(self):
        with mock.patch.object(sys, "argv", ["samples"]), contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(samples.main(), 2)


class SummaryTests(unittest.TestCase):
    def rows(self):
        lines = [HEADER, row("small", 1, 7.4, "true", 0), row("small", 2, 8.4, "false", 2)]
        return list(summary.csv.DictReader(io.StringIO("\n".join(lines))))

    def test_span_collapses_equal_values(self):
        rows = self.rows()
        self.assertEqual(summary.span(rows, "first_ms"), "7.4–8.4")
        self.assertEqual(summary.span(rows, "p50_ms"), "1.0")

    def test_summarise_sums_over_budget_frames(self):
        lines = summary.summarise(self.rows())
        self.assertEqual(len(lines), 3)
        self.assertIn("| small | 2 | 98 | 5 | 7.4–8.4 |", lines[2])
        self.assertTrue(lines[2].endswith("| 1/2 | 2/124 | 4/124 |"))

    def run_main(self, text: str):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "路径 🙂.csv"
            path.write_text(text, encoding="utf-8")
            out, err = io.StringIO(), io.StringIO()
            with mock.patch.object(sys, "argv", ["summary", str(path)]):
                with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                    code = summary.main()
            return code, out.getvalue(), err.getvalue()

    def test_main_prints_table(self):
        code, out, _ = self.run_main(HEADER + "\n" + row("long", 1, 4.3, "true", 0) + "\n")
        self.assertEqual(code, 0)
        self.assertIn("| long | 1 |", out)

    def test_main_rejects_empty_csv(self):
        code, _, err = self.run_main(HEADER + "\n")
        self.assertEqual(code, 1)
        self.assertIn("no measurement rows", err)

    def test_main_rejects_missing_argument(self):
        with mock.patch.object(sys, "argv", ["summary"]), contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(summary.main(), 2)


if __name__ == "__main__":
    unittest.main()
