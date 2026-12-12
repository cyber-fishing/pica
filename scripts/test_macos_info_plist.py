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
    def info(self):
        with (MACOS / "Info.plist").open("rb") as source:
            return plistlib.load(source)

    def test_document_associations_and_usage_descriptions(self):
        check.validate(self.info())

    def test_new_associations_stay_narrow_and_never_become_default_handlers(self):
        documents = self.info()["CFBundleDocumentTypes"]
        expected = {
            "net.daringfireball.markdown": ("Editor", ["md", "markdown"], ["text/markdown"]),
            "public.plain-text": ("Editor", [], []),
            "public.png": ("Viewer", [], []),
            "public.audio": ("Viewer", [], []),
            "public.movie": ("Viewer", [], []),
            "public.folder": ("Editor", [], []),
        }
        self.assertEqual(len(documents), len(expected))
        for uti, (role, extensions, mime_types) in expected.items():
            with self.subTest(uti=uti):
                document = check.document_for(documents, uti)
                self.assertEqual(document["CFBundleTypeRole"], role)
                self.assertEqual(document["LSHandlerRank"], "Alternate")
                self.assertEqual(document.get("CFBundleTypeExtensions", []), extensions)
                self.assertEqual(document.get("CFBundleTypeMIMETypes", []), mime_types)
        plain = check.document_for(documents, "public.plain-text")
        self.assertEqual(
            set(plain["LSItemContentTypes"]),
            {"public.plain-text", "public.utf8-plain-text"},
        )
        self.assertNotIn("public.text", {uti for doc in documents for uti in doc["LSItemContentTypes"]})
        image = check.document_for(documents, "public.png")
        self.assertEqual(
            set(image["LSItemContentTypes"]),
            {"public.png", "public.jpeg", "com.compuserve.gif", "org.webmproject.webp", "com.microsoft.bmp"},
        )

    def test_validator_rejects_regressions_in_new_associations(self):
        def document(info, uti):
            return check.document_for(info["CFBundleDocumentTypes"], uti)

        broad = self.info()
        document(broad, "public.plain-text")["LSItemContentTypes"].append("public.text")
        with self.assertRaisesRegex(ValueError, "two narrow system UTIs"):
            check.validate(broad)

        default_handler = self.info()
        document(default_handler, "public.audio")["LSHandlerRank"] = "Default"
        with self.assertRaisesRegex(ValueError, "Alternate"):
            check.validate(default_handler)

        wrong_role = self.info()
        document(wrong_role, "public.movie")["CFBundleTypeRole"] = "Editor"
        with self.assertRaisesRegex(ValueError, "Viewer"):
            check.validate(wrong_role)

        extension_association = self.info()
        document(extension_association, "public.audio")["CFBundleTypeExtensions"] = ["mp3"]
        with self.assertRaisesRegex(ValueError, "extension/MIME"):
            check.validate(extension_association)

        unsupported_picture = self.info()
        document(unsupported_picture, "public.png")["LSItemContentTypes"].append("public.image")
        with self.assertRaisesRegex(ValueError, "supported raster image UTIs"):
            check.validate(unsupported_picture)

    def test_localizations_cover_every_permission_key(self):
        for locale in ("en.lproj", "zh_CN.lproj"):
            strings = (MACOS / locale / "InfoPlist.strings").read_text(encoding="utf-8")
            for key in check.USAGE_KEYS:
                self.assertIn(f'"{key}" = "', strings, f"{locale}: {key}")

    def test_ls_environment_disables_macos_malloc_large_cache(self):
        info = self.info()
        self.assertEqual(info.get("LSEnvironment", {}).get("MallocLargeCache"), "0")

        missing = self.info()
        missing.pop("LSEnvironment", None)
        with self.assertRaisesRegex(ValueError, "MallocLargeCache"):
            check.validate(missing)

        wrong = self.info()
        wrong["LSEnvironment"]["MallocLargeCache"] = "1"
        with self.assertRaisesRegex(ValueError, "MallocLargeCache"):
            check.validate(wrong)


if __name__ == "__main__":
    unittest.main()
