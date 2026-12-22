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
            self.assertIn("depends_on macos: :monterey", rb)
            self.assertIn("postflight_steps do", rb)
            self.assertIn('run "/usr/bin/xattr"', rb)
            self.assertIn('"{{appdir}}/Pica.app"', rb)
            self.assertIn("must_succeed: false", rb)
            self.assertIn('uninstall quit: "io.github.cyber-fishing.pica"', rb)
            self.assertIn("~/Library/Preferences/io.github.cyber-fishing.pica.plist", rb)
            self.assertIn("Pica.app/Contents/MacOS/pica", rb)
            # Ensure none of the deprecated Homebrew 7.x stanzas or legacy plist IDs creep back in.
            self.assertNotIn("verified:", rb)
            self.assertNotIn('">= :monterey"', rb)
            self.assertNotIn("postflight do", rb)
            self.assertNotIn("system_command", rb)
            self.assertNotIn("dev.pica.desktop.plist", rb)


if __name__ == "__main__":
    unittest.main()
