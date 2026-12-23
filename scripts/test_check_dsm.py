#!/usr/bin/env python3
"""Unit tests for `scripts/check-dsm.py`."""

from __future__ import annotations

import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

REPO_ROOT = Path(__file__).resolve().parents[1]
SCRIPT = REPO_ROOT / "scripts" / "check-dsm.py"
spec = importlib.util.spec_from_file_location("check_dsm", SCRIPT)
dsm = importlib.util.module_from_spec(spec)
assert spec.loader is not None
spec.loader.exec_module(dsm)


def write_synthetic_repo(root: Path, mods: dict[str, str]) -> Path:
    ui_src = root / "crates" / "pica-ui" / "src"
    ui_src.mkdir(parents=True, exist_ok=True)
    lib_lines = [f"mod {name};" for name in sorted(mods)]
    (ui_src / "lib.rs").write_text("\n".join(lib_lines) + "\n", encoding="utf-8")
    for name, body in mods.items():
        (ui_src / f"{name}.rs").write_text(body, encoding="utf-8")
    return root


class CheckDsmTests(unittest.TestCase):
    def test_clean_layered_repo_passes_and_exports_svg(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = write_synthetic_repo(
                Path(tmp),
                {
                    "i18n": "pub fn tr() {}\n",
                    "theme": "use crate::i18n;\n",
                    "menus": "use crate::{i18n, theme};\n",
                    "state": "use crate::menus;\n",
                    "view": "use crate::{state, theme};\n",
                },
            )
            report = dsm.analyze_ui_dsm(root)
            self.assertEqual(report["unclassified"], [])
            self.assertEqual(report["l0_upward_edges"], [])
            self.assertEqual(report["upward_edges"], [])
            self.assertEqual(report["scc_count"], 0)
            baseline = dsm.baseline_payload(report)
            self.assertEqual(dsm.check_against_baseline(report, baseline), [])

            svg_path = Path(tmp) / "dsm.svg"
            dsm.render_svg(report, svg_path)
            svg_text = svg_path.read_text(encoding="utf-8")
            self.assertTrue(svg_text.startswith("<svg "))
            self.assertIn("theme", svg_text)

    def test_planted_l0_upward_edge_and_new_cycle_are_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = write_synthetic_repo(
                Path(tmp),
                {
                    "i18n": "use crate::status_chrome::ToastHost;\n",
                    "status_chrome": "use crate::i18n;\n",
                },
            )
            report = dsm.analyze_ui_dsm(root)
            self.assertEqual(report["l0_upward_edges"], [["i18n", "status_chrome"]])
            self.assertEqual(report["scc_count"], 1)
            errors = dsm.check_against_baseline(
                report,
                {
                    "scc_count": 0,
                    "max_scc_size": 1,
                    "propagation_cost": 0.5,
                    "upward_edges": [],
                },
            )
            joined = "\n".join(errors)
            self.assertIn("L0_foundation must have 0 upward edges", joined)
            self.assertIn("SCC cycle count regressed", joined)

    def test_unclassified_module_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = write_synthetic_repo(
                Path(tmp),
                {
                    "i18n": "pub fn tr() {}\n",
                    "brand_new_mystery_mod": "use crate::i18n;\n",
                },
            )
            report = dsm.analyze_ui_dsm(root)
            self.assertEqual(report["unclassified"], ["brand_new_mystery_mod"])
            errors = dsm.check_against_baseline(
                report,
                {"scc_count": 0, "max_scc_size": 1, "propagation_cost": 1.0, "upward_edges": []},
            )
            self.assertTrue(any("unclassified" in e for e in errors))

    def test_real_workspace_passes_dsm_baseline(self) -> None:
        baseline_path = REPO_ROOT / "scripts" / "dsm-baseline.json"
        self.assertTrue(baseline_path.is_file(), "scripts/dsm-baseline.json must exist")
        baseline = json.loads(baseline_path.read_text(encoding="utf-8"))
        report = dsm.analyze_ui_dsm(REPO_ROOT)
        errors = dsm.check_against_baseline(report, baseline)
        self.assertEqual(errors, [], f"real repo DSM check failed: {errors}")


if __name__ == "__main__":
    unittest.main()
