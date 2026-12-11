"""Unit tests for scripts/check-plugin-contract.py."""

import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

SCRIPT_PATH = Path(__file__).resolve().parent / "check-plugin-contract.py"
SPEC = importlib.util.spec_from_file_location("check_plugin_contract", SCRIPT_PATH)
assert SPEC is not None and SPEC.loader is not None
MOD = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MOD)


class CheckPluginContractTests(unittest.TestCase):
    def test_repo_contract_passes_drift_check(self) -> None:
        ok, messages = MOD.check_or_generate(
            MOD.DEFAULT_CONTRACT,
            MOD.DEFAULT_DTS,
            MOD.DEFAULT_RUST,
            generate=False,
        )
        self.assertTrue(ok, "\n".join(messages))

    def test_detects_dts_and_rust_drift(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            contract_copy = root / "plugin-contract.json"
            contract_copy.write_text(
                MOD.DEFAULT_CONTRACT.read_text(encoding="utf-8"),
                encoding="utf-8",
            )
            dts = root / "pica.d.ts"
            rust = root / "plugin_contract_gen.rs"

            ok, _ = MOD.check_or_generate(contract_copy, dts, rust, generate=True)
            self.assertTrue(ok)
            ok, _ = MOD.check_or_generate(contract_copy, dts, rust, generate=False)
            self.assertTrue(ok)

            # Mutate generated .d.ts -> drift check MUST fail.
            dts.write_text(dts.read_text(encoding="utf-8") + "\n// drifted\n", encoding="utf-8")
            ok, msgs = MOD.check_or_generate(contract_copy, dts, rust, generate=False)
            self.assertFalse(ok)
            self.assertTrue(any("drift" in m for m in msgs))

            # Regenerate, then mutate Rust file -> drift check MUST fail.
            MOD.check_or_generate(contract_copy, dts, rust, generate=True)
            rust.write_text(
                rust.read_text(encoding="utf-8").replace("SLICE_MS: u64 = 50;", "SLICE_MS: u64 = 99;"),
                encoding="utf-8",
            )
            ok, msgs = MOD.check_or_generate(contract_copy, dts, rust, generate=False)
            self.assertFalse(ok)
            self.assertTrue(any("drift" in m for m in msgs))

    def test_rejects_invalid_contract_unknown_permission(self) -> None:
        contract = json.loads(MOD.DEFAULT_CONTRACT.read_text(encoding="utf-8"))
        contract["operations"][0]["required_permission"] = "nonexistent.perm"
        errors = MOD.validate_contract(contract)
        self.assertTrue(any("nonexistent.perm" in err for err in errors))

    def test_rejects_high_risk_permission_without_content_hash_trust(self) -> None:
        contract = json.loads(MOD.DEFAULT_CONTRACT.read_text(encoding="utf-8"))
        for perm in contract["permissions"]:
            if perm["risk"] == "high":
                perm["requires_content_hash_trust"] = False
                break
        errors = MOD.validate_contract(contract)
        self.assertTrue(any("requires_content_hash_trust" in err for err in errors))


if __name__ == "__main__":
    unittest.main()
