"""Cross-platform checks for the macOS bundle source declarations.

The packaging script and release workflow additionally run
check_macos_info_plist.py against the actual app/DMG through plutil.
"""

from pathlib import Path
import plistlib
import unittest

import check_macos_info_plist as check

ROOT = Path(__file__).resolve().parents[1]
MACOS = ROOT / "apps" / "pica-desktop" / "macos"


class MacOSInfoPlistTests(unittest.TestCase):
    def test_document_associations_and_usage_descriptions(self):
        with (MACOS / "Info.plist").open("rb") as source:
            info = plistlib.load(source)
        check.validate(info)

    def test_localizations_cover_every_permission_key(self):
        for locale in ("en.lproj", "zh_CN.lproj"):
            strings = (MACOS / locale / "InfoPlist.strings").read_text(encoding="utf-8")
            for key in check.USAGE_KEYS:
                self.assertIn(f'"{key}" = "', strings, f"{locale}: {key}")


if __name__ == "__main__":
    unittest.main()
