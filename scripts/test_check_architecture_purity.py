"""Unit tests for scripts/check-architecture-purity.py."""

from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
from pathlib import Path
import sys
import unittest

SCRIPT_PATH = Path(__file__).resolve().parent / "check-architecture-purity.py"
_SPEC = spec_from_loader(
    "check_architecture_purity",
    SourceFileLoader("check_architecture_purity", str(SCRIPT_PATH)),
)
assert _SPEC is not None and _SPEC.loader is not None
mod = module_from_spec(_SPEC)
sys.modules["check_architecture_purity"] = mod
_SPEC.loader.exec_module(mod)


class CheckArchitecturePurityTests(unittest.TestCase):
    def test_pure_core_flags_fs_and_clock_but_ignores_comments_and_tests(self):
        src = (
            "// std::fs::write in comment is allowed\n"
            "pub fn bad() { let _ = std::fs::read(\"a\"); let _ = Instant::now(); }\n"
            "#[cfg(test)]\n"
            "mod tests { fn ok() { let _ = std::fs::read(\"b\"); } }\n"
        )
        violations = mod.scan_pure_core_source("crates/pica-buffer/src/demo.rs", src)
        self.assertEqual(len(violations), 2)
        self.assertIn("std::fs", violations[0].actual)
        self.assertIn("Instant::now", violations[1].actual)
        self.assertTrue(all(v.remediation for v in violations))

    def test_single_writer_flags_unauthorized_writer_and_allows_owner(self):
        src = (
            'fn rogue(dir: &Path) {\n'
            '    let path = dir.join("state.toml");\n'
            '    let _ = write_atomic(&path, b"x");\n'
            '}\n'
        )
        rogue = mod.scan_single_writer_source("crates/pica-ui/src/rogue.rs", src)
        self.assertEqual(len(rogue), 1)
        self.assertEqual(rogue[0].kind, "single-writer")
        self.assertIn("crates/pica-settings/src/state.rs", rogue[0].remediation)

        owner = mod.scan_single_writer_source("crates/pica-settings/src/state.rs", src)
        self.assertEqual(owner, [])

    def test_actual_repo_passes_purity_and_single_writer_guards(self):
        repo_root = Path(__file__).resolve().parents[1]
        ok, msgs = mod.check_repo(repo_root)
        self.assertTrue(ok, "\n".join(msgs))


if __name__ == "__main__":
    unittest.main()
