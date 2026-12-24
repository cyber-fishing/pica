"""Unit tests for scripts/bench-perf-memory.py and scripts/desktop_memory_bench.py."""

from __future__ import annotations

import importlib.util
import sys
import unittest
from pathlib import Path

SCRIPTS_DIR = Path(__file__).resolve().parent


def _load_module(name: str, filename: str):
    spec = importlib.util.spec_from_file_location(name, SCRIPTS_DIR / filename)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


bench_mod = _load_module("bench_perf_memory", "bench-perf-memory.py")
desktop_mod = _load_module("desktop_memory_bench", "desktop_memory_bench.py")


class BenchPerfMemoryTests(unittest.TestCase):
    def test_comparison_markdown_handles_deltas_missing_and_zero_baseline(self) -> None:
        baseline = {
            "scenarios": {
                "100k_plain": {
                    "typing": {"p50_ms": 2.0},
                    "backspace": {"p50_ms": 1.5},
                    "scroll": {"p50_ms": 1.0},
                    "peak_rss_bytes": 100 * 1024 * 1024,
                    "peak_footprint_bytes": 200 * 1024 * 1024,
                    "after_close_footprint_bytes": 0,
                },
                "only_in_base": {"typing": {"p50_ms": 3.0}},
            },
            "sync_baseline": {
                "list_snapshot_summaries": {
                    "elapsed_ms": 100.0,
                    "retained_heap_estimate_bytes": 10 * 1024 * 1024,
                },
            },
            "cst_baseline": [
                {"corpus": "rich_10_mib", "green_bytes": 20 * 1024 * 1024, "elapsed_ms": 50.0}
            ],
        }
        current = {
            "scenarios": {
                "100k_plain": {
                    "typing": {"p50_ms": 1.5},
                    "backspace": {"p50_ms": 1.5},
                    "scroll": {"p50_ms": 0.8},
                    "peak_rss_bytes": 80 * 1024 * 1024,
                    "peak_footprint_bytes": 150 * 1024 * 1024,
                    "after_close_footprint_bytes": 10 * 1024 * 1024,
                },
                "only_in_cur": {"typing": {"p50_ms": 4.0}},
            },
            "sync_baseline": {
                "list_snapshot_summaries": {
                    "elapsed_ms": 20.0,
                    "retained_heap_estimate_bytes": 1024,
                },
            },
            "cst_baseline": [
                {"corpus": "rich_10_mib", "green_bytes": 18 * 1024 * 1024, "elapsed_ms": 45.0}
            ],
        }

        md = bench_mod.build_comparison_markdown(current, baseline)
        self.assertIn("`100k_plain`", md)
        self.assertIn("-0.50 ms, -25.0%", md)
        self.assertIn("-50.0 MiB, -25.0%", md)
        self.assertIn("10.0 MiB (+10.0 MiB)", md)
        self.assertIn("`list_snapshot_summaries`", md)
        self.assertIn("`rich_10_mib`", md)
        self.assertNotIn("only_in_base", md)
        self.assertNotIn("only_in_cur", md)

    def test_fmt_delta_ms_handles_none_and_zero(self) -> None:
        self.assertEqual(bench_mod.fmt_delta_ms(None, 1.0), "N/A")
        self.assertEqual(bench_mod.fmt_delta_ms(2.0, 0.0), "2.00 ms (base 0)")


class DesktopMemoryBenchTests(unittest.TestCase):
    def test_compute_attribution_and_format_markdown(self) -> None:
        status = {
            "pid": 1234,
            "uptime_secs": 90,
            "workspace": "/tmp/ws",
            "cached_documents": 2,
            "memory": {
                "rss_bytes": 120 * 1024 * 1024,
                "anonymous_resident_bytes": 60 * 1024 * 1024,
                "physical_footprint_bytes": 100 * 1024 * 1024,
                "peak_physical_footprint_bytes": 130 * 1024 * 1024,
                "history_ui_body_bytes": 1 * 1024 * 1024,
                "rich_island_cache_bytes": 20 * 1024 * 1024,
                "rich_island_limit_bytes": 160 * 1024 * 1024,
                "rich_island_breakdown": {
                    "media_bytes": 10 * 1024 * 1024,
                    "math_bytes": 5 * 1024 * 1024,
                    "mermaid_bytes": 2 * 1024 * 1024,
                    "pdf_bytes": 2 * 1024 * 1024,
                    "highlight_bytes": 1 * 1024 * 1024,
                },
                "sync_panel_snapshots_count": 3,
                "sync_panel_snapshots_bytes": 512,
                "open_documents_bytes": 4 * 1024 * 1024,
                "rune_image_gpu": {
                    "resident_bytes": 8 * 1024 * 1024,
                    "volatile_bytes": 0,
                    "tail_bytes": 256 * 1024,
                    "textures": 4,
                },
            },
        }
        attr = desktop_mod.compute_memory_attribution(status)
        expected_known = (1 + 20 + 4) * 1024 * 1024 + 512
        self.assertEqual(attr["known_pica_bytes"], expected_known)
        self.assertEqual(attr["unattributed_bytes"], 100 * 1024 * 1024 - expected_known)

        report = {"schema": 1, "mode": "attach", "attribution": attr}
        md = desktop_mod.format_attribution_markdown(report)
        self.assertIn("Physical Footprint", md)
        self.assertIn("0.5 KiB", md)
        self.assertIn("Highlight", md)

        diff = desktop_mod.compare_desktop_reports(report, report)
        self.assertIn("0.0%", diff)

    def test_launch_cmd_uses_ipc_dir_and_positional_workspace(self) -> None:
        cmd = desktop_mod.build_launch_cmd(
            "/path/to/pica-desktop",
            Path("/tmp/isolated-ipc"),
            Path("/tmp/isolated-ws"),
            background=True,
        )
        self.assertEqual(
            cmd,
            [
                "/path/to/pica-desktop",
                "--background",
                "--ipc-dir",
                "/tmp/isolated-ipc",
                "/tmp/isolated-ws",
            ],
        )
        self.assertEqual(desktop_mod._cli_prefix("/path/to/pica-desktop"), ["/path/to/pica-desktop", "--cli"])
        self.assertEqual(desktop_mod._cli_prefix("/Applications/Pica.app/Contents/MacOS/pica"), ["/Applications/Pica.app/Contents/MacOS/pica"])


if __name__ == "__main__":
    unittest.main()
