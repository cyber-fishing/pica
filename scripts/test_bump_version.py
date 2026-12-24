#!/usr/bin/env python3
"""Unit tests for scripts/bump-version.py (Python 3.9+ stdlib only)."""

from __future__ import annotations

import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

SCRIPTS_DIR = Path(__file__).resolve().parent


def load_mod(name: str, filename: str):
    spec = importlib.util.spec_from_file_location(name, SCRIPTS_DIR / filename)
    assert spec and spec.loader
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


BUMP = load_mod("bump_version", "bump-version.py")
PARITY = load_mod("check_docs_parity", "check_docs_parity.py")


def write_utf8_lf(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8", newline="\n") as handle:
        handle.write(text)


def seed_repo(root: Path, old: str = "1.0.11") -> None:
    write_utf8_lf(
        root / "Cargo.toml",
        f'[workspace]\nmembers = ["crates/*"]\n\n[workspace.package]\nversion = "{old}"\n',
    )
    write_utf8_lf(root / "crates" / "pica-settings" / "Cargo.toml", '[package]\nname="pica-settings"\n')
    write_utf8_lf(
        root / "crates" / "pica-settings" / "src" / "official_plugins.rs",
        "pub const OFFICIAL_PLUGINS: &[PluginDescriptor] = &[\n    PluginDescriptor { id: \"a\" },\n];\n",
    )
    write_utf8_lf(
        root / "apps" / "pica-desktop" / "macos" / "Info.plist",
        f"""<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>CFBundleShortVersionString</key><string>{old}</string>
  <key>CFBundleVersion</key><string>{old}</string>
</dict></plist>
""",
    )
    write_utf8_lf(
        root / "README.md",
        f'<img src="https://img.shields.io/badge/version-{old}-6f42c1" alt="Version {old}">\n1 个官方插件 · 1 个 Workspace Crate\n',
    )
    write_utf8_lf(
        root / "website" / "package.json",
        json.dumps({"name": "pica-docs", "version": old}, indent=2) + "\n",
    )
    write_utf8_lf(
        root / "website" / "package-lock.json",
        json.dumps(
            {
                "name": "pica-docs",
                "version": old,
                "packages": {
                    "": {"name": "pica-docs", "version": old},
                    "node_modules/@types/estree": {"version": "1.0.11"},
                },
            },
            indent=2,
        )
        + "\n",
    )
    for rel in ("website/agents/index.md", "website/en/agents/index.md"):
        write_utf8_lf(root / rel, f"pica skill --expect-version {old} --json\n")
    for rel in ("website/getting-started.md", "website/en/getting-started.md"):
        write_utf8_lf(root / rel, f"bash -s -- --version v{old}\nPica-{old}-linux-amd64.deb\n")
    write_utf8_lf(root / "docs" / "README.md", "[Release](desktop-release.zh-CN.md)\n")
    write_utf8_lf(
        root / "docs" / "desktop-release.zh-CN.md",
        f"[最新版 v{old} 说明](releases/v{old}.md)\n`sudo apt install ./Pica-{old}-linux-amd64.deb`\n",
    )
    write_utf8_lf(root / "docs" / "releases" / f"v{old}.md", f"# Old {old}\n")


class BumpVersionTests(unittest.TestCase):
    def test_dry_run_makes_zero_writes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            seed_repo(root)
            actions = BUMP.bump_repo(root, "1.2.0", dry_run=True, skip_cargo=True)
            self.assertTrue(any("would update Cargo.toml" in a for a in actions))
            self.assertIn('version = "1.0.11"', (root / "Cargo.toml").read_text(encoding="utf-8"))
            self.assertFalse((root / "docs" / "releases" / "v1.2.0.md").exists())

    def test_bump_updates_all_targets_and_preserves_estree_dep(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            seed_repo(root, old="1.0.11")
            BUMP.bump_repo(root, "1.2.0", skip_cargo=True)

            lock = json.loads((root / "website" / "package-lock.json").read_text(encoding="utf-8"))
            self.assertEqual(lock["version"], "1.2.0")
            self.assertEqual(lock["packages"][""]["version"], "1.2.0")
            self.assertEqual(lock["packages"]["node_modules/@types/estree"]["version"], "1.0.11")

            self.assertIn(
                f"最新版 v1.2.0 说明",
                (root / "docs" / "desktop-release.zh-CN.md").read_text(encoding="utf-8"),
            )
            self.assertIn(
                "Pica-1.2.0-linux-amd64.deb",
                (root / "docs" / "desktop-release.zh-CN.md").read_text(encoding="utf-8"),
            )
            self.assertTrue((root / "docs" / "releases" / "v1.2.0.md").is_file())
            self.assertIn(
                "pica skill --expect-version 1.2.0 --json",
                (root / "website" / "agents" / "index.md").read_text(encoding="utf-8"),
            )
            ok, msgs = PARITY.check_repo(root, tag="v1.2.0")
            self.assertTrue(ok, msgs)

    def test_rejects_invalid_version(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            seed_repo(root)
            with self.assertRaises(ValueError):
                BUMP.bump_repo(root, "v1.2.0", skip_cargo=True)


if __name__ == "__main__":
    unittest.main()
