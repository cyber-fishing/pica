"""Tests for the #295 sample generator, group/load merge and CSV summary.

Run: python3 -I scripts/test_ui_acceptance.py
"""

import contextlib
import io
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

# `python3 -I` does not put the script's directory on sys.path.
sys.path.insert(0, str(Path(__file__).resolve().parent))

import ui_acceptance_groups as groups  # noqa: E402
import ui_acceptance_samples as samples  # noqa: E402
import ui_acceptance_summary as summary  # noqa: E402

HARNESS_HEADER = (
    "case,round,chars,files,open_ms,first_ms,interactive_ms,review_ms,return_ms,caret_restored,"
    "scroll_frames,scroll_p50_ms,scroll_p95_ms,scroll_paint_p95_ms,scroll_over_16_7,scroll_over_8_3,"
    "interaction_frames,interaction_p50_ms,interaction_p95_ms,input_p95_ms,input_paint_p95_ms,"
    "review_frame_ms,return_frame_ms,interaction_over_16_7,interaction_over_8_3,prepare_p95_ms"
)
HEADER = HARNESS_HEADER + ",load_before,load_after,ncpu,loaded"
MAC_UPTIME = " 3:15  up 53 days,  5:56, 4 users, load averages: 22.11 20.72 37.80"
LINUX_UPTIME = " 10:01:02 up 3 days,  2:03,  1 user,  load average: 0.52, 0.58, 0.59"


def harness_row(case: str, round_: int, first: float, restored: str, over: int, scroll: int = 48) -> str:
    stats = f"{scroll},1.0,1.2,0.9,{over},{over + 1}" if scroll else "0,,,,0,0"
    return (
        f"{case},{round_},98,5,40.0,{first},10.0,6.0,16.0,{restored},{stats},"
        f"14,2.0,3.0,2.5,1.4,7.5,9.0,{over},{over + 2},0.2"
    )


def row(case: str, round_: int, first: float, restored: str, over: int, loaded: str = "false", scroll: int = 48) -> str:
    return harness_row(case, round_, first, restored, over, scroll) + f",2.00,3.00,10,{loaded}"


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


def parse(lines: list) -> list:
    return list(summary.csv.DictReader(io.StringIO("\n".join(lines))))


class GroupTests(unittest.TestCase):
    def test_parse_load1_reads_macos_and_linux_uptime(self):
        self.assertEqual(groups.parse_load1(MAC_UPTIME), 22.11)
        self.assertEqual(groups.parse_load1(LINUX_UPTIME), 0.52)

    def test_parse_load1_rejects_text_without_load(self):
        with self.assertRaises(groups.GroupError):
            groups.parse_load1("up 3 days")

    def test_is_loaded_scales_with_cpu_count(self):
        self.assertFalse(groups.is_loaded(5.0, 4.0, 10))
        self.assertTrue(groups.is_loaded(1.0, 5.1, 10))
        self.assertTrue(groups.is_loaded(5.1, 1.0, 10))
        self.assertFalse(groups.is_loaded(5.1, 1.0, 12))
        with self.assertRaises(groups.GroupError):
            groups.is_loaded(1.0, 1.0, 0)

    def test_executable_finds_the_rendering_binary(self):
        lines = [
            "not json",
            '{"target": {"name": "pica_ui"}, "executable": null}',
            '{"target": {"name": "rendering"}, "executable": "/t/路径 🙂/rendering-1"}',
        ]
        self.assertEqual(groups.executable(lines), "/t/路径 🙂/rendering-1")
        with self.assertRaises(groups.GroupError):
            groups.executable(lines[:2])

    def log(self, after_long: str = LINUX_UPTIME) -> list:
        return [
            f"UI295_LOAD,small,before,{LINUX_UPTIME}",
            "UI295_PATH_HEADER," + HARNESS_HEADER,
            "UI295_PATH," + harness_row("small", 1, 7.4, "true", 0, scroll=0),
            "unrelated harness output",
            f"UI295_LOAD,small,after,{LINUX_UPTIME}",
            f"UI295_LOAD,long,before,{LINUX_UPTIME}",
            "UI295_PATH_HEADER," + HARNESS_HEADER,
            "UI295_PATH," + harness_row("long", 1, 4.3, "true", 0),
            f"UI295_LOAD,long,after,{after_long}",
        ]

    def test_merge_marks_only_the_loaded_group(self):
        out = groups.merge(self.log(after_long=MAC_UPTIME), 10)
        self.assertEqual(out[0], HEADER)
        self.assertEqual(len(out), 3)
        self.assertTrue(out[1].endswith(",0.52,0.52,10,false"))
        self.assertTrue(out[2].endswith(",0.52,22.11,10,true"))

    def test_merge_requires_rows_and_both_samples(self):
        with self.assertRaises(groups.GroupError):
            groups.merge(self.log()[:2], 10)
        with self.assertRaises(groups.GroupError):
            groups.merge(self.log()[:-1], 10)

    def run_main(self, argv: list):
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = groups.main(argv)
        return code, out.getvalue(), err.getvalue()

    def test_main_merges_a_log_file(self):
        with tempfile.TemporaryDirectory(prefix="日志 🙂 ") as tmp:
            path = Path(tmp) / "path.csv.log"
            path.write_text("\n".join(self.log()) + "\n", encoding="utf-8")
            code, out, _ = self.run_main(["merge", str(path), "10"])
            self.assertEqual(code, 0)
            self.assertEqual(out.splitlines()[0], HEADER)
            code, _, err = self.run_main(["executable", str(path)])
            self.assertEqual(code, 1)
            self.assertIn("rendering test executable", err)

    def test_main_rejects_bad_arguments(self):
        self.assertEqual(self.run_main([])[0], 2)
        self.assertEqual(self.run_main(["merge", "/nonexistent/log", "x"])[0], 1)


class SummaryTests(unittest.TestCase):
    def rows(self):
        return parse([HEADER, row("small", 1, 7.4, "true", 0), row("small", 2, 8.4, "false", 2)])

    def test_span_collapses_equal_values(self):
        rows = self.rows()
        self.assertEqual(summary.span(rows, "first_ms"), "7.4–8.4")
        self.assertEqual(summary.span(rows, "scroll_p95_ms"), "1.2")

    def test_span_and_over_budget_show_dash_without_scroll(self):
        rows = parse([HEADER, row("tree", 1, 30.0, "true", 0, scroll=0)])
        self.assertEqual(summary.span(rows, "scroll_p95_ms"), "—")
        self.assertEqual(summary.over_budget(rows, "scroll_over_8_3", "scroll_frames"), "—")

    def test_summarise_counts_scroll_and_interaction_separately(self):
        lines = summary.summarise(self.rows())
        self.assertEqual(len(lines), 3)
        self.assertIn("| small | 2.0→3.0 | 2 | 98 | 5 | 40.0 | 7.4–8.4 |", lines[2])
        self.assertTrue(lines[2].endswith("| 1/2 | 2/96 | 4/96 | 2/28 | 6/28 |"))

    def test_summarise_marks_loaded_groups(self):
        rows = parse([HEADER, row("long", 1, 4.3, "true", 0, loaded="true"), row("small", 1, 7.4, "true", 0)])
        lines = summary.summarise(rows)
        self.assertTrue(lines[2].startswith(f"| long {summary.LOADED_MARK} |"))
        self.assertTrue(lines[3].startswith("| small |"))
        self.assertIn("long", lines[-1])
        self.assertIn(summary.LOADED_MARK, lines[-1])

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
        self.assertIn("| long | 2.0→3.0 | 1 |", out)

    def test_main_rejects_empty_csv(self):
        code, _, err = self.run_main(HEADER + "\n")
        self.assertEqual(code, 1)
        self.assertIn("no measurement rows", err)

    def test_main_rejects_missing_argument(self):
        with mock.patch.object(sys, "argv", ["summary"]), contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(summary.main(), 2)


if __name__ == "__main__":
    unittest.main()
