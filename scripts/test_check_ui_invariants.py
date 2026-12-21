"""Unit tests for scripts/check-ui-invariants.py."""

from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
from pathlib import Path
import sys
import tempfile
import unittest

SCRIPT_PATH = Path(__file__).resolve().parent / "check-ui-invariants.py"
_SPEC = spec_from_loader("check_ui_invariants", SourceFileLoader("check_ui_invariants", str(SCRIPT_PATH)))
assert _SPEC is not None and _SPEC.loader is not None
guard = module_from_spec(_SPEC)
sys.modules["check_ui_invariants"] = guard
_SPEC.loader.exec_module(guard)


class CheckUiInvariantsTests(unittest.TestCase):
    def test_detects_bare_document_scroll_in_prod_but_ignores_cfg_test(self):
        src = (
            'fn a(tx: &mut Tx) { tx.scroll_to_y("document-scroll", 10.0); }\n'
            '#[cfg(test)]\n'
            'mod tests {\n'
            '    fn t(tx: &mut Tx) { tx.scroll_to_instant("document-scroll", 0.0, 10.0); }\n'
            '}\n'
        )
        findings = guard.scan_source("crates/pica-ui/src/demo.rs", src)
        self.assertEqual([f.rule for f in findings], ["bare-document-scroll"])
        self.assertEqual(findings[0].line, 1)

    def test_detects_incomplete_on_drag_and_accepts_complete_on_drag(self):
        bad = (
            "el.on_drag(move |s, drag, _tx| {\n"
            "    if drag.dx.abs() > 6.0 { s.dragging = true; }\n"
            "});\n"
        )
        good = (
            "el.on_drag(move |s, drag, tx| match drag.phase {\n"
            "    Phase::Down => {},\n"
            "    Phase::Move => {},\n"
            "    Phase::Up => { if drag.cancelled() { s.reset(); } else { s.commit(); } }\n"
            "});\n"
        )
        self.assertEqual(
            [f.rule for f in guard.scan_source("bad.rs", bad)],
            ["incomplete-on-drag"],
        )
        self.assertEqual(guard.scan_source("good.rs", good), [])

    def test_detects_ignored_spawn_and_ratchet_enforces_limit(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src_dir = root / "crates" / "pica-ui" / "src"
            src_dir.mkdir(parents=True)
            (src_dir / "worker.rs").write_text(
                'fn f() { let _ = rune::task::spawn("job", move || {}); }\n',
                encoding="utf-8",
            )
            ok, msgs = guard.check_repo(
                root,
                max_bare_scroll=0,
                max_incomplete_drag=0,
                max_ignored_spawn=0,
            )
            self.assertFalse(ok)
            self.assertTrue(any("ignored-spawn" in m for m in msgs))

            ok2, _ = guard.check_repo(
                root,
                max_bare_scroll=0,
                max_incomplete_drag=0,
                max_ignored_spawn=1,
            )
            self.assertTrue(ok2)

    def test_detects_583_prohibitions_and_ignores_comments(self):
        src = (
            "// zero .backdrop_blur(12.0), no SystemMaterial::Popover, no glyphs::SPARKLE\n"
            "fn bad(e: El) -> El {\n"
            "    let _ = &glyphs::SPARKLE;\n"
            "    e.backdrop_blur(8.0).system_material(SystemMaterial::Popover)\n"
            "}\n"
        )
        findings = guard.scan_source("crates/pica-ui/src/bad_ui.rs", src)
        self.assertEqual(
            [f.rule for f in findings],
            ["backdrop-blur", "popover-vibrancy", "ai-sparkle-icon"],
        )

    def test_actual_repo_passes_current_ratchet(self):
        repo_root = Path(__file__).resolve().parents[1]
        ok, msgs = guard.check_repo(repo_root)
        self.assertTrue(ok, "\n".join(msgs))


if __name__ == "__main__":
    unittest.main()
