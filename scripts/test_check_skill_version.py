#!/usr/bin/env python3
"""Unit tests for scripts/check_skill_version.py (#597)."""

from __future__ import annotations

import os
from pathlib import Path
import plistlib
import stat
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check_skill_version  # noqa: E402

REPO_ROOT = Path(__file__).resolve().parents[1]


def write_fixture(
    root: Path,
    *,
    cargo_version: str = "1.2.3",
    skill_fm_version: str = "1.2.3",
    skill_pica_version: str = "=1.2.3",
    skill_expect_version: str = "1.2.3",
    skill_repo: str = check_skill_version.EXPECTED_REPOSITORY,
    zh_expect_version: str = "1.2.3",
    en_expect_version: str = "1.2.3",
    plist_short: str = "1.2.3",
    plist_bundle: str = "1.2.3",
    include_cargo_version: bool = True,
    include_skill_fm_version: bool = True,
    include_skill_expect: bool = True,
    include_plist_short: bool = True,
) -> None:
    cargo_lines = ["[workspace]", "members = []", "", "[workspace.package]"]
    if include_cargo_version:
        cargo_lines.append(f'version = "{cargo_version}"')
    cargo_lines.append('edition = "2024"')
    (root / "Cargo.toml").write_text("\n".join(cargo_lines) + "\n", encoding="utf-8")

    skill_dir = root / "skills" / "pica"
    skill_dir.mkdir(parents=True, exist_ok=True)
    fm_lines = ["---", "name: pica"]
    if include_skill_fm_version:
        fm_lines.append(f"version: {skill_fm_version}")
    fm_lines.append(f'pica_version: "{skill_pica_version}"')
    fm_lines.append(f"repository: {skill_repo}")
    fm_lines.append("---")
    body_lines = [
        f"# Pica Agent Skill ({skill_repo})",
        "",
    ]
    if include_skill_expect:
        body_lines.append(f"pica skill --expect-version {skill_expect_version} --json")
    body_lines.extend(
        [
            "npx skills add cyber-fishing/pica",
            "pica skill --install <skill-dir>",
            f"Upgrade from {check_skill_version.EXPECTED_RELEASES_URL}",
        ]
    )
    (skill_dir / "SKILL.md").write_text(
        "\n".join(fm_lines + [""] + body_lines) + "\n", encoding="utf-8"
    )

    for rel, ver in (
        ("website/agents/index.md", zh_expect_version),
        ("website/en/agents/index.md", en_expect_version),
    ):
        p = root / rel
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(
            f"# Agents\n\n```bash\npica skill --expect-version {ver} --json\n```\n",
            encoding="utf-8",
        )

    plist_path = root / "apps" / "pica-desktop" / "macos" / "Info.plist"
    plist_path.parent.mkdir(parents=True, exist_ok=True)
    plist_data = {"CFBundleName": "Pica", "CFBundleVersion": plist_bundle}
    if include_plist_short:
        plist_data["CFBundleShortVersionString"] = plist_short
    plist_path.write_bytes(plistlib.dumps(plist_data))


def write_fake_pica_cli(root: Path, emitted_version: str) -> Path:
    script = root / "fake-pica.py"
    code = f"""#!{sys.executable}
import json, sys
ver = {emitted_version!r}
repo = {check_skill_version.EXPECTED_REPOSITORY!r}
rel = {check_skill_version.EXPECTED_RELEASES_URL!r}
md = (
    "---\\n"
    "name: pica\\n"
    f"version: {{ver}}\\n"
    f'pica_version: "={{ver}}"\\n'
    f"repository: {{repo}}\\n"
    "---\\n\\n"
    f"pica skill --expect-version {{ver}} --json\\n"
    "npx skills add cyber-fishing/pica\\n"
    "pica skill --install <skill-dir>\\n"
    f"{{rel}}\\n"
)
print(json.dumps({{
    "name": "pica",
    "version": ver,
    "pica_version": f"={{ver}}",
    "repository": repo,
    "markdown": md,
}}))
"""
    script.write_text(code, encoding="utf-8")
    script.chmod(script.stat().st_mode | stat.S_IXUSR)
    return script


class CheckSkillVersionTests(unittest.TestCase):
    def test_matching_fixture_and_cli_pass(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_fixture(root)
            fake_cli = write_fake_pica_cli(root, "1.2.3")
            ok, msgs = check_skill_version.check_repo(root, pica_bin=str(fake_cli), tag="v1.2.3")
            self.assertTrue(ok, msgs)
            self.assertIn("version=1.2.3", msgs[0])

    def test_detects_version_drift_in_every_location(self) -> None:
        drift_cases = [
            ("skill_fm", {"skill_fm_version": "1.2.2"}, "SKILL.md"),
            ("skill_pica_ver", {"skill_pica_version": "=1.2.2"}, "pica_version"),
            ("skill_expect", {"skill_expect_version": "1.2.2"}, "--expect-version"),
            ("zh_docs", {"zh_expect_version": "1.2.2"}, "website/agents/index.md"),
            ("en_docs", {"en_expect_version": "1.2.2"}, "website/en/agents/index.md"),
            ("plist_short", {"plist_short": "1.2.2"}, "CFBundleShortVersionString"),
            ("plist_bundle", {"plist_bundle": "1.2.2"}, "CFBundleVersion"),
        ]
        for name, overrides, needle in drift_cases:
            with self.subTest(case=name), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                write_fixture(root, **overrides)
                ok, msgs = check_skill_version.check_repo(root)
                self.assertFalse(ok, f"expected drift failure for {name}")
                joined = "\n".join(msgs)
                self.assertIn(needle, joined)

    def test_detects_cli_version_drift(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_fixture(root)
            fake_cli = write_fake_pica_cli(root, "1.2.0")
            ok, msgs = check_skill_version.check_repo(root, pica_bin=str(fake_cli))
            self.assertFalse(ok)
            self.assertIn("1.2.0", "\n".join(msgs))

    def test_detects_missing_version_fields(self) -> None:
        missing_cases = [
            ("missing_cargo_ver", {"include_cargo_version": False}, "Cargo.toml"),
            ("missing_skill_fm_ver", {"include_skill_fm_version": False}, "missing required `version`"),
            ("missing_skill_expect", {"include_skill_expect": False}, "missing Step 0"),
            ("missing_plist_short", {"include_plist_short": False}, "CFBundleShortVersionString"),
        ]
        for name, overrides, needle in missing_cases:
            with self.subTest(case=name), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                write_fixture(root, **overrides)
                ok, msgs = check_skill_version.check_repo(root)
                self.assertFalse(ok, f"expected missing-field failure for {name}")
                self.assertIn(needle, "\n".join(msgs))

    def test_real_repository_passes_static_check(self) -> None:
        ok, msgs = check_skill_version.check_repo(REPO_ROOT)
        self.assertTrue(ok, "\n".join(msgs))


if __name__ == "__main__":
    unittest.main()
