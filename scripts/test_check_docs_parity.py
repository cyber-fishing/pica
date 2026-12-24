#!/usr/bin/env python3
"""Unit tests for scripts/check_docs_parity.py (Python 3.9+ stdlib only)."""

from __future__ import annotations

import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

SCRIPT_PATH = Path(__file__).resolve().parent / "check_docs_parity.py"
SPEC = importlib.util.spec_from_file_location("check_docs_parity", SCRIPT_PATH)
assert SPEC and SPEC.loader
MOD = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MOD)


def write_utf8_lf(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8", newline="\n") as handle:
        handle.write(text)


def seed_minimal_repo(root: Path, version: str = "1.2.3") -> None:
    write_utf8_lf(
        root / "Cargo.toml",
        f"""[workspace]
members = ["crates/*", "apps/*"]

[workspace.package]
version = "{version}"
""",
    )
    write_utf8_lf(root / "crates" / "pica-settings" / "Cargo.toml", '[package]\nname="pica-settings"\n')
    write_utf8_lf(
        root / "crates" / "pica-settings" / "src" / "official_plugins.rs",
        """pub const OFFICIAL_PLUGINS: &[PluginDescriptor] = &[
    PluginDescriptor { id: "a" },
    PluginDescriptor { id: "b" },
];
""",
    )
    write_utf8_lf(root / "apps" / "pica-desktop" / "Cargo.toml", '[package]\nname="pica-desktop"\n')
    write_utf8_lf(
        root / "README.md",
        f"""<img src="https://img.shields.io/badge/version-{version}-6f42c1" alt="Version {version}">
2 个官方插件 · 2 个 Workspace Crate
[Docs](docs/README.md)
""",
    )
    write_utf8_lf(
        root / "CONTRIBUTING.md",
        "2 个官方插件\n2 个 Crate\n[README](docs/README.md)\n",
    )
    write_utf8_lf(
        root / "CLAUDE.md",
        "1. 2 official plugins\n2. 2-crate DAG\n3. 2 workspace crates\n",
    )
    write_utf8_lf(
        root / "docs" / "README.md",
        "[Guide](guide.zh-CN.md)\n[Release](releases/v" + version + ".md)\n2 个官方插件\n",
    )
    write_utf8_lf(root / "docs" / "guide.zh-CN.md", "# Guide\n")
    write_utf8_lf(root / "docs" / "feature-status.zh-CN.md", "# Status\n")
    write_utf8_lf(
        root / "docs" / "README.md",
        "[Guide](guide.zh-CN.md)\n[Status](feature-status.zh-CN.md)\n[Release](desktop-release.zh-CN.md)\n2 个官方插件\n",
    )
    write_utf8_lf(
        root / "docs" / "desktop-release.zh-CN.md",
        f"[Latest](releases/v{version}.md)\n`sudo apt install ./Pica-{version}-linux-amd64.deb`\n",
    )
    urls = "\n".join(
        f"https://github.com/cyber-fishing/pica/releases/download/v{version}/Pica-{version}-{s}"
        for s in MOD.PACKAGE_SUFFIXES
    )
    write_utf8_lf(root / "docs" / "releases" / f"v{version}.md", f"# Pica {version}\n{urls}\n")
    write_utf8_lf(
        root / "website" / "package.json",
        json.dumps({"name": "pica-docs", "version": version}, indent=2) + "\n",
    )
    write_utf8_lf(
        root / "website" / "package-lock.json",
        json.dumps(
            {
                "name": "pica-docs",
                "version": version,
                "packages": {
                    "": {"name": "pica-docs", "version": version},
                    "node_modules/@types/estree": {"version": "1.0.11"},
                },
            },
            indent=2,
        )
        + "\n",
    )
    for rel in ("website/getting-started.md", "website/en/getting-started.md"):
        write_utf8_lf(
            root / rel,
            f"curl ... --version v{version}\nPica-{version}-linux-amd64.deb\n",
        )
    write_utf8_lf(
        root / "website" / "guide" / "customization.md",
        "## 2 个官方内置插件\n",
    )
    write_utf8_lf(
        root / "website" / "en" / "guide" / "customization.md",
        "## 2 Official Built-in Plugins\n",
    )
    write_utf8_lf(root / "website" / "architecture.md", "## 2 个 Workspace Crate\n")
    write_utf8_lf(root / "website" / "en" / "architecture.md", "## 2 Workspace Crates\n")


class CheckDocsParityTests(unittest.TestCase):
    def test_synthetic_repo_passes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            seed_minimal_repo(root)
            ok, msgs = MOD.check_repo(root, tag="v1.2.3")
            self.assertTrue(ok, msgs)
            self.assertIn("plugins=2", msgs[0])
            self.assertIn("crates=2", msgs[0])

    def test_detects_version_drift_in_readme_and_package_lock(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            seed_minimal_repo(root)
            write_utf8_lf(
                root / "README.md",
                '<img src="https://img.shields.io/badge/version-1.0.0-6f42c1" alt="Version 1.0.0">\n',
            )
            lock = json.loads((root / "website" / "package-lock.json").read_text(encoding="utf-8"))
            lock["packages"][""]["version"] = "1.0.0"
            write_utf8_lf(root / "website" / "package-lock.json", json.dumps(lock))
            ok, msgs = MOD.check_repo(root)
            self.assertFalse(ok)
            joined = "\n".join(msgs)
            self.assertIn("README.md: version badge is '1.0.0'", joined)
            self.assertIn("packages[''].version is '1.0.0'", joined)

    def test_detects_count_drift_and_unindexed_doc_and_broken_link(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            seed_minimal_repo(root)
            write_utf8_lf(root / "CONTRIBUTING.md", "16 个官方插件\n20-crate DAG\n")
            write_utf8_lf(root / "docs" / "orphan.zh-CN.md", "# Orphan\n")
            write_utf8_lf(
                root / "docs" / "README.md",
                "[Guide](guide.zh-CN.md)\n[Status](feature-status.zh-CN.md)\n[Release](desktop-release.zh-CN.md)\n[Missing](nope.md)\n",
            )
            ok, msgs = MOD.check_repo(root)
            self.assertFalse(ok)
            joined = "\n".join(msgs)
            self.assertIn("official plugin count", joined)
            self.assertIn("workspace crate count", joined)
            self.assertIn("docs/orphan.zh-CN.md", joined)
            self.assertIn("broken relative link `nope.md`", joined)

    def test_ignores_code_span_and_fenced_block_links(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            seed_minimal_repo(root)
            write_utf8_lf(
                root / "docs" / "desktop-release.zh-CN.md",
                "[Latest](releases/v1.2.3.md)\n`[bad](missing.md)`\n```md\n[bad](also-missing.md)\n```\n",
            )
            ok, msgs = MOD.check_repo(root)
            self.assertTrue(ok, msgs)

    def test_detects_missing_release_note_download_url(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            seed_minimal_repo(root)
            write_utf8_lf(root / "docs" / "releases" / "v1.2.3.md", "# Incomplete\n")
            ok, msgs = MOD.check_repo(root)
            self.assertFalse(ok)
            self.assertIn("missing download URL", "\n".join(msgs))


if __name__ == "__main__":
    unittest.main()
