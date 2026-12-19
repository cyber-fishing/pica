"""Unit tests for scripts/check-coverage-ratchet.py."""

from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
import json
from pathlib import Path
import sys
import tempfile
import unittest

SCRIPT_PATH = Path(__file__).resolve().parent / "check-coverage-ratchet.py"
_SPEC = spec_from_loader(
    "check_coverage_ratchet",
    SourceFileLoader("check_coverage_ratchet", str(SCRIPT_PATH)),
)
assert _SPEC is not None and _SPEC.loader is not None
mod = module_from_spec(_SPEC)
sys.modules["check_coverage_ratchet"] = mod
_SPEC.loader.exec_module(mod)


def make_llvm_report(files: list[dict]) -> dict:
    return {"type": "llvm.coverage.json.export", "data": [{"files": files}]}


def file_entry(path: str, lines_cov: int, lines_tot: int, reg_cov: int, reg_tot: int, segments=None) -> dict:
    return {
        "filename": path,
        "summary": {
            "lines": {"covered": lines_cov, "count": lines_tot},
            "regions": {"covered": reg_cov, "count": reg_tot},
        },
        "segments": segments or [],
    }


class CheckCoverageRatchetTests(unittest.TestCase):
    def test_directory_aggregation_allows_file_split_when_total_holds(self):
        report = make_llvm_report(
            [
                file_entry("/repo/crates/core/src/part_a.rs", 90, 100, 80, 100),
                file_entry("/repo/crates/core/src/part_b.rs", 70, 100, 70, 100),
            ]
        )
        cov = mod.parse_llvm_cov_json(report, Path("/repo"))
        baseline = {"protected_dirs": {"crates/core/src/": {"line_pct": 80.0, "region_pct": 75.0}}}
        failures, improvements = mod.check_ratchet(cov, baseline, root=None)
        self.assertEqual(failures, [])
        self.assertEqual(improvements, [])

    def test_blocks_newly_added_zero_coverage_file_in_protected_dir(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            core = root / "crates" / "core" / "src"
            core.mkdir(parents=True)
            (core / "covered.rs").write_text("pub fn a() -> i32 { 1 }\n", encoding="utf-8")
            (core / "new_untested.rs").write_text("pub fn b() -> i32 { 2 }\n", encoding="utf-8")

            report = make_llvm_report(
                [file_entry(str(core / "covered.rs"), 95, 100, 90, 100)]
            )
            cov = mod.parse_llvm_cov_json(report, root)
            baseline = {"protected_dirs": {"crates/core/src/": {"line_pct": 80.0}}}
            failures, _ = mod.check_ratchet(cov, baseline, root=root)
            self.assertEqual(len(failures), 1)
            self.assertIn("zero-coverage file blocked", failures[0])
            self.assertIn("new_untested.rs", failures[0])
            self.assertIn("remediation:", failures[0])

    def test_emits_three_part_remediation_with_uncovered_lines_on_drop(self):
        segments = [
            [10, 1, 5, True, True, False],
            [14, 1, 0, True, True, False],
            [15, 1, 0, True, True, False],
            [18, 1, 2, True, True, False],
        ]
        report = make_llvm_report(
            [file_entry("/repo/crates/core/src/engine.rs", 70, 100, 65, 100, segments)]
        )
        cov = mod.parse_llvm_cov_json(report, Path("/repo"))
        baseline = {"protected_dirs": {"crates/core/src/": {"line_pct": 80.0, "region_pct": 70.0}}}
        failures, _ = mod.check_ratchet(cov, baseline, root=None)
        self.assertEqual(len(failures), 2)
        self.assertIn("L14-L17", failures[0])
        self.assertIn("remediation:", failures[0])

    def test_monotonic_update_refuses_decrease_without_explicit_flag(self):
        report = make_llvm_report([file_entry("/repo/crates/core/src/lib.rs", 75, 100, 70, 100)])
        cov = mod.parse_llvm_cov_json(report, Path("/repo"))
        baseline = {"protected_dirs": {"crates/core/src/": {"line_pct": 80.0, "region_pct": 75.0}}}
        _, regressions = mod.build_updated_baseline(cov, baseline, root=None, allow_decrease=False)
        self.assertEqual(len(regressions), 2)

        updated, regressions_allowed = mod.build_updated_baseline(
            cov, baseline, root=None, allow_decrease=True
        )
        self.assertEqual(regressions_allowed, [])
        self.assertEqual(updated["protected_dirs"]["crates/core/src/"]["line_pct"], 75.0)

    def test_checked_in_ratchet_json_is_valid_and_targets_real_dirs(self):
        repo_root = Path(__file__).resolve().parents[1]
        baseline = json.loads((repo_root / "scripts/coverage-ratchet.json").read_text(encoding="utf-8"))
        protected = baseline["protected_dirs"]
        self.assertGreaterEqual(len(protected), 4)
        for prefix in protected:
            self.assertTrue((repo_root / prefix).is_dir(), f"missing protected dir: {prefix}")


if __name__ == "__main__":
    unittest.main()
