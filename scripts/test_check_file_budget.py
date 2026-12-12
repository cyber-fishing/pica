"""Unit tests for scripts/check-file-budget.py (Issue #519 mechanical guards)."""

from __future__ import annotations

import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

SCRIPT_PATH = Path(__file__).resolve().parent / "check-file-budget.py"
SPEC = importlib.util.spec_from_file_location("check_file_budget", SCRIPT_PATH)
assert SPEC is not None and SPEC.loader is not None
MOD = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MOD)

REPO_ROOT = Path(__file__).resolve().parent.parent

FAKE_METADATA = {
    "packages": [
        {
            "name": "pica-ui",
            "targets": [
                {"name": "pica_ui", "kind": ["lib"]},
                {"name": "i18n_keys", "kind": ["test"]},
                {"name": "perf_memory_bench", "kind": ["example"]},
                {"name": "layout_and_render", "kind": ["bench"]},
            ],
        },
        {
            "name": "pica-desktop",
            "targets": [
                {"name": "pica-desktop", "kind": ["bin"]},
            ],
        },
        {
            "name": "pica-editor",
            "targets": [
                {"name": "pica_editor", "kind": ["lib"]},
                {"name": "memory_baseline", "kind": ["example"]},
            ],
        },
    ]
}


def write_file(root: Path, rel: str, content: str) -> Path:
    path = root / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")
    return path


def make_ratchet(
    root: Path,
    *,
    default_max_lines: int = 700,
    max_inline_test_lines: int = 200,
    max_item_allow_dead_code: int = 0,
    file_line_ratchets: dict[str, int] | None = None,
) -> Path:
    path = root / "scripts/file-budget-ratchet.json"
    path.parent.mkdir(parents=True, exist_ok=True)
    payload = {
        "default_max_lines": default_max_lines,
        "max_inline_test_lines": max_inline_test_lines,
        "max_item_allow_dead_code": max_item_allow_dead_code,
        "file_line_ratchets": file_line_ratchets or {},
    }
    path.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
    return path


class CheckFileBudgetTests(unittest.TestCase):
    def test_real_repo_passes_all_four_guards(self) -> None:
        ratchet = REPO_ROOT / "scripts/file-budget-ratchet.json"
        ok, errors, _notes, stats = MOD.run_all_checks(REPO_ROOT, ratchet)
        self.assertTrue(ok, "\n".join(errors))
        self.assertGreater(stats["production_files"], 100)
        self.assertLessEqual(stats["ge_1500_files"], 13)

    # ── Guard 1: Zero module-level allow(dead_code) + item ratchet ───────────
    def test_guard1_rejects_inner_and_module_level_allow_dead_code(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_file(
                root,
                "crates/demo/src/inner.rs",
                "#![allow(dead_code)]\npub fn ok() {}\n",
            )
            write_file(
                root,
                "crates/demo/src/outer.rs",
                "#[allow(dead_code)]\npub(crate) mod sub;\n",
            )
            write_file(
                root,
                "crates/demo/src/cfg_mod.rs",
                "#[cfg_attr(not(test), allow(unused, dead_code))]\n#[cfg(unix)]\nmod unix_only;\n",
            )
            errors, _notes, item_count = MOD.check_dead_code_guard(root, 0)
            self.assertEqual(item_count, 0)
            self.assertEqual(len(errors), 3, "\n".join(errors))
            self.assertTrue(any("inner.rs:1" in e for e in errors))
            self.assertTrue(any("outer.rs:1" in e for e in errors))
            self.assertTrue(any("cfg_mod.rs:1" in e for e in errors))

    def test_guard1_ignores_comments_strings_and_tests_and_ratchets_items(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_file(
                root,
                "crates/demo/src/lib.rs",
                (
                    "// #![allow(dead_code)]\n"
                    "/* #[allow(dead_code)] mod fake; */\n"
                    'const DOC: &str = "#![allow(dead_code)]";\n'
                    'const RAW: &str = r#"#[allow(dead_code)] mod raw;"#;\n'
                    "#[allow(dead_code)]\n"
                    "fn item_one() {}\n"
                    "#[cfg(test)]\n"
                    "mod tests {\n"
                    "    #[allow(dead_code)]\n"
                    "    fn helper() {}\n"
                    "}\n"
                ),
            )
            write_file(
                root,
                "crates/demo/src/lib_tests.rs",
                "#![allow(dead_code)]\nfn test_only() {}\n",
            )
            # At ratchet = 1 -> passes
            errors, notes, count = MOD.check_dead_code_guard(root, 1)
            self.assertEqual(errors, [])
            self.assertEqual(notes, [])
            self.assertEqual(count, 1)

            # At ratchet = 0 -> fails
            errors, _, count = MOD.check_dead_code_guard(root, 0)
            self.assertEqual(count, 1)
            self.assertEqual(len(errors), 1)
            self.assertIn("exceeding ratchet cap 0", errors[0])

            # At ratchet = 2 -> passes with tighten note
            errors, notes, count = MOD.check_dead_code_guard(root, 2)
            self.assertEqual(errors, [])
            self.assertEqual(len(notes), 1)

    # ── Guard 2: Production file line-budget ratchet ─────────────────────────
    def test_guard2_enforces_700_line_default_and_legacy_ratchet(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_file(root, "crates/demo/src/ok.rs", "fn a() {}\n" * 700)
            write_file(root, "crates/demo/src/new_big.rs", "fn a() {}\n" * 701)
            write_file(root, "crates/demo/src/legacy.rs", "fn a() {}\n" * 900)
            write_file(root, "crates/demo/src/legacy_tests.rs", "fn t() {}\n" * 2000)
            write_file(root, "crates/demo/src/entities_table.rs", "const X: u8 = 1;\n" * 2000)
            write_file(root, "crates/demo/src/plugin_contract_gen.rs", "const Y: u8 = 1;\n" * 1500)
            write_file(root, "crates/demo/src/layout_audit/huge.rs", "fn l() {}\n" * 1500)

            ratchet = {
                "default_max_lines": 700,
                "file_line_ratchets": {"crates/demo/src/legacy.rs": 900},
            }
            errors, _notes, _counts = MOD.check_file_line_budget_guard(root, ratchet)
            self.assertEqual(len(errors), 1, "\n".join(errors))
            self.assertIn("new_big.rs", errors[0])

            # Growing legacy file beyond cap fails
            write_file(root, "crates/demo/src/legacy.rs", "fn a() {}\n" * 901)
            errors, _, _ = MOD.check_file_line_budget_guard(root, ratchet)
            self.assertEqual(len(errors), 2)
            self.assertTrue(any("legacy.rs" in e and "+1" in e for e in errors))

    def test_guard2_update_ratchet_only_shrinks_unless_allow_increase(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_file(root, "crates/demo/src/legacy.rs", "fn a() {}\n" * 850)
            write_file(root, "crates/demo/src/shrunk_under_cap.rs", "fn a() {}\n" * 650)
            ratchet_path = make_ratchet(
                root,
                max_item_allow_dead_code=3,
                file_line_ratchets={
                    "crates/demo/src/legacy.rs": 900,
                    "crates/demo/src/shrunk_under_cap.rs": 800,
                    "crates/demo/src/deleted.rs": 1200,
                },
            )

            # Shrinking & deleting succeeds without --allow-increase
            ok, errs, updated = MOD.update_ratchet(root, ratchet_path, allow_increase=False)
            self.assertTrue(ok, "\n".join(errs))
            self.assertEqual(updated["file_line_ratchets"], {"crates/demo/src/legacy.rs": 850})
            self.assertEqual(updated["max_item_allow_dead_code"], 0)

            # Growing legacy file or adding new >700L file is refused without --allow-increase
            write_file(root, "crates/demo/src/legacy.rs", "fn a() {}\n" * 860)
            write_file(root, "crates/demo/src/brand_new.rs", "fn b() {}\n" * 710)
            ok, errs, _ = MOD.update_ratchet(root, ratchet_path, allow_increase=False)
            self.assertFalse(ok)
            self.assertEqual(len(errs), 2)

            # With --allow-increase it updates explicitly
            ok, errs, updated = MOD.update_ratchet(root, ratchet_path, allow_increase=True)
            self.assertTrue(ok, "\n".join(errs))
            self.assertEqual(
                updated["file_line_ratchets"],
                {
                    "crates/demo/src/brand_new.rs": 710,
                    "crates/demo/src/legacy.rs": 860,
                },
            )

    # ── Guard 3: Inline #[cfg(test)] volume red line (<= 200 lines) ──────────
    def test_guard3_enforces_200_line_inline_test_cap_and_allows_external_tests(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            # Exactly 200 lines of inline #[cfg(test)] mod tests { ... } -> PASS
            ok_test_body = "\n".join(["    #[test] fn t() {}"] * 197)
            write_file(
                root,
                "crates/demo/src/ok_inline.rs",
                f"pub fn prod() {{}}\n\n#[cfg(test)]\nmod tests {{\n{ok_test_body}\n}}\n",
            )
            # 201 lines of inline #[cfg(test)] mod tests { ... } -> FAIL
            big_test_body = "\n".join(["    #[test] fn t() {}"] * 198)
            write_file(
                root,
                "crates/demo/src/too_big_inline.rs",
                f"pub fn prod() {{}}\n\n#[cfg(test)]\nmod tests {{\n{big_test_body}\n}}\n",
            )
            # Externalized #[path = "..."] mod tests; -> 0 inline lines -> PASS
            write_file(
                root,
                "crates/demo/src/externalized.rs",
                'pub fn prod() {}\n\n#[cfg(test)]\n#[path = "externalized_tests.rs"]\nmod tests;\n',
            )
            write_file(
                root,
                "crates/demo/src/externalized_tests.rs",
                "#[test] fn t() {}\n" * 500,
            )

            errors = MOD.check_inline_test_guard(root, 200)
            self.assertEqual(len(errors), 1, "\n".join(errors))
            self.assertIn("too_big_inline.rs: 201 inline", errors[0])

    # ── Guard 4: Script Cargo target validity ────────────────────────────────
    def test_guard4_validates_sh_py_and_ps1_cargo_targets(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_file(
                root,
                "scripts/good.sh",
                (
                    "#!/usr/bin/env bash\n"
                    "# cargo test -p ghost --test nope\n"
                    'CARGO="${CARGO:-cargo}"\n'
                    '"$CARGO" build --release -p pica-editor --example memory_baseline\n'
                    "cargo test --locked -p pica-ui \\\n"
                    "  --test i18n_keys\n"
                    "cargo bench -p pica-ui --bench layout_and_render\n"
                ),
            )
            write_file(
                root,
                "scripts/good.py",
                (
                    "import subprocess\n"
                    'subprocess.run(["cargo", "build", "-p", "pica-ui", "--example", '
                    '"perf_memory_bench", "-p", "pica-editor", "--example", "memory_baseline"])\n'
                    'subprocess.run(["cargo", "build", "--locked", "--bin", "pica-desktop"])\n'
                ),
            )
            write_file(
                root,
                "scripts/good.ps1",
                'Invoke-Native cargo @("build", "--release", "--package", "pica-desktop")\n',
            )
            # Test scripts named test_*.py are ignored by Guard 4.
            write_file(
                root,
                "scripts/test_fixture.py",
                'CMD = ["cargo", "test", "-p", "nonexistent", "--test", "phantom"]\n',
            )

            errors = MOD.check_script_cargo_targets_guard(root, metadata=FAKE_METADATA)
            self.assertEqual(errors, [], "\n".join(errors))

            # Add stale / broken script targets -> MUST fail cleanly.
            write_file(
                root,
                "scripts/stale.sh",
                (
                    "#!/usr/bin/env bash\n"
                    "cargo test -p pica-ui --test removed_acceptance\n"
                    "cargo run -p vanished-crate --bin app\n"
                    "cargo build --bin ghost-bin\n"
                ),
            )
            write_file(
                root,
                "scripts/stale.py",
                'CMD = ["cargo", "build", "-p", "pica-editor", "--example", "deleted_ex"]\n',
            )

            errors = MOD.check_script_cargo_targets_guard(root, metadata=FAKE_METADATA)
            self.assertEqual(len(errors), 4, "\n".join(errors))
            self.assertTrue(any("removed_acceptance" in e for e in errors))
            self.assertTrue(any("vanished-crate" in e for e in errors))
            self.assertTrue(any("ghost-bin" in e for e in errors))
            self.assertTrue(any("deleted_ex" in e for e in errors))


if __name__ == "__main__":
    unittest.main()
