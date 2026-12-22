"""Unit tests for scripts/render_homebrew_cask.py."""

from __future__ import annotations

import pathlib
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import render_homebrew_cask  # noqa: E402


class RenderHomebrewCaskTests(unittest.TestCase):
    def test_renders_valid_dual_arch_cask_from_sidecars(self) -> None:
        sha_arm = "a" * 64
        sha_x64 = "b" * 64
        with tempfile.TemporaryDirectory() as tmp:
            d = pathlib.Path(tmp)
            (d / "Pica-1.0.4-arm64.dmg.sha256").write_text(
                f"{sha_arm}  Pica-1.0.4-arm64.dmg\n", encoding="ascii"
            )
            (d / "Pica-1.0.4-x86_64.dmg.sha256").write_text(
                f"{sha_x64}  Pica-1.0.4-x86_64.dmg\n", encoding="ascii"
            )
            a = render_homebrew_cask.read_sidecar_sha(
                d / "Pica-1.0.4-arm64.dmg.sha256", "Pica-1.0.4-arm64.dmg"
            )
            b = render_homebrew_cask.read_sidecar_sha(
                d / "Pica-1.0.4-x86_64.dmg.sha256", "Pica-1.0.4-x86_64.dmg"
            )
            rb = render_homebrew_cask.render_cask("1.0.4", a, b)
            self.assertIn('version "1.0.4"', rb)
            self.assertIn(sha_arm, rb)
            self.assertIn(sha_x64, rb)
            self.assertIn("strategy :github_latest", rb)
            self.assertIn('system_command "/usr/bin/xattr"', rb)
            self.assertIn("must_succeed: false", rb)
            self.assertIn("Pica.app/Contents/MacOS/pica", rb)


if __name__ == "__main__":
    unittest.main()
