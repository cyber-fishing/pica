#!/usr/bin/env python3
"""Unit tests for scripts/check_pr_docs_sync.py (Python 3.9+ stdlib only)."""

from __future__ import annotations

import importlib.util
from pathlib import Path
import unittest

SCRIPT_PATH = Path(__file__).resolve().parent / "check_pr_docs_sync.py"
SPEC = importlib.util.spec_from_file_location("check_pr_docs_sync", SCRIPT_PATH)
assert SPEC and SPEC.loader
MOD = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MOD)


class CheckPrDocsSyncTests(unittest.TestCase):
    def test_fix_without_docs_passes(self) -> None:
        ok, _ = MOD.evaluate(
            pr_title="fix(buffer): guard empty range",
            labels=[],
            changed_files=["crates/pica-buffer/src/lib.rs"],
        )
        self.assertTrue(ok)

    def test_feat_without_docs_fails(self) -> None:
        ok, msgs = MOD.evaluate(
            pr_title="feat(editor): add column selection",
            labels=[],
            changed_files=["crates/pica-editor/src/lib.rs"],
        )
        self.assertFalse(ok)
        self.assertIn("Documentation update required", msgs[0])

    def test_feat_with_feature_status_passes(self) -> None:
        ok, _ = MOD.evaluate(
            pr_title="feat(editor): add column selection",
            labels=[],
            changed_files=["crates/pica-editor/src/lib.rs", "docs/feature-status.zh-CN.md"],
        )
        self.assertTrue(ok)

    def test_feat_with_exempt_label_passes(self) -> None:
        ok, msgs = MOD.evaluate(
            pr_title="feat(ci): internal cache tweak",
            labels=["enhancement", "no-docs-needed"],
            changed_files=["crates/pica-cli/src/cli/mod.rs"],
        )
        self.assertTrue(ok)
        self.assertIn("no-docs-needed", msgs[0])

    def test_user_facing_path_without_docs_fails_even_for_refactor(self) -> None:
        ok, msgs = MOD.evaluate(
            pr_title="refactor(cli): rename flags",
            labels=[],
            changed_files=["crates/pica-cli/src/cli/doc.rs"],
        )
        self.assertFalse(ok)
        self.assertIn("crates/pica-cli/src/cli/doc.rs", "\n".join(msgs))

    def test_user_facing_path_with_website_update_passes(self) -> None:
        ok, _ = MOD.evaluate(
            pr_title="refactor(settings): tweak defaults",
            labels=[],
            changed_files=["crates/pica-settings/src/typography.rs", "website/en/guide/writing.md"],
        )
        self.assertTrue(ok)


if __name__ == "__main__":
    unittest.main()
