#!/usr/bin/env python3
"""Offline tests for fetch-export-runtime.py (no network, no real archives).

Run: python3 -I -m unittest discover -s scripts -p 'test_*.py'
"""
import hashlib
import importlib.util
import os
import tempfile
import unittest
import zipfile
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "fetch-export-runtime.py"
spec = importlib.util.spec_from_file_location("fetch_export_runtime", SCRIPT)
fetch = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fetch)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def fake_manifest(pandoc_sha, member="pandoc-3.14/bin/pandoc"):
    return fetch.parse_manifest(f'''
schema = 1
[component.pandoc]
version = "3.14"
[component.typst]
version = "0.15.1"
[target.t]
status = "verified"
[archive.a]
url = "https://github.com/jgm/pandoc/releases/download/3.14/x.zip"
sha256 = "unused"
size = 1
[install.pandoc]
target = "t"
archive = "a"
member = "{member}"
dest = "bin/pandoc"
mode = "executable"
sha256 = "{pandoc_sha}"
[install.typst]
target = "t"
archive = "a"
member = "typst"
dest = "bin/typst"
mode = "executable"
sha256 = "{sha(b"TYPST")}"
[install.font]
target = "*"
archive = "a"
member = "f.otf"
dest = "fonts/f.otf"
mode = "data"
''')


class RepositorySources(unittest.TestCase):
    def test_repository_source_hashes_match_manifest(self):
        root = SCRIPT.parent.parent
        manifest = fetch.parse_manifest((root / "export-runtime/manifest.toml").read_text(encoding="utf-8"))
        pins = [(item["source"], item["sha256"])
                for item in manifest.values() if "source" in item]
        self.assertTrue(pins)
        for source, expected in pins:
            with self.subTest(source=source):
                self.assertEqual(sha((root / source).read_bytes()), expected)


class FetchExportRuntime(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.dir = Path(self.tmp.name)
        self.archive = self.dir / "a.zip"
        with zipfile.ZipFile(self.archive, "w") as z:
            z.writestr("pandoc-3.14/bin/pandoc", b"PANDOC")
            z.writestr("typst", b"TYPST")
            z.writestr("f.otf", "字体".encode())

    def run_install(self, manifest, dest):
        return fetch.install(manifest, "t", dest, self.dir / "cache",
                             fetch=lambda *_: self.archive, root=self.dir)

    def test_parser_handles_tables_strings_and_numbers(self):
        tables = fetch.parse_manifest('# c\nschema = 1\n[a.b-c]\nk = "v = x"\nn = 42\n')
        self.assertEqual(tables["a.b-c"], {"k": "v = x", "n": 42})
        with self.assertRaises(fetch.FetchError):
            fetch.parse_manifest("k = [1]\n")

    def test_install_writes_runtime_toml_with_installed_hashes(self):
        dest = self.dir / "export-runtime"
        manifest_path = self.run_install(fake_manifest(sha(b"PANDOC")), dest)
        text = manifest_path.read_text()
        self.assertIn(f'sha256 = "{sha(b"PANDOC")}"', text)
        self.assertIn('[[file]]\npath = "fonts/f.otf"', text)
        self.assertEqual((dest / "bin/pandoc").stat().st_mode & 0o777, 0o755)
        self.assertEqual((dest / "fonts/f.otf").stat().st_mode & 0o777, 0o644)

    @unittest.skipUnless(os.name == "posix", "POSIX package modes")
    def test_public_installation_is_readable_after_owner_changes(self):
        dest = self.dir / "export-runtime"
        previous = os.umask(0o077)
        try:
            self.run_install(fake_manifest(sha(b"PANDOC")), dest)
        finally:
            os.umask(previous)
        for path in [dest, *dest.rglob("*")]:
            expected = 0o755 if path.is_dir() or path.parent.name == "bin" else 0o644
            self.assertEqual(path.stat().st_mode & 0o777, expected, path)

    def test_seal_rehashes_files_changed_after_install(self):
        dest = self.dir / "export-runtime"
        self.run_install(fake_manifest(sha(b"PANDOC")), dest)
        (dest / "bin/pandoc").write_bytes(b"PANDOC-SIGNED")
        fetch.seal(fake_manifest(sha(b"PANDOC")), "t", dest)
        text = (dest / "runtime.toml").read_text()
        self.assertIn(f'sha256 = "{sha(b"PANDOC-SIGNED")}"', text)
        self.assertIn('path = "fonts/f.otf"', text)
        self.assertNotIn("runtime.toml\"", text)

    def test_digest_mismatch_refuses_and_keeps_previous_install(self):
        dest = self.dir / "export-runtime"
        self.run_install(fake_manifest(sha(b"PANDOC")), dest)
        with self.assertRaisesRegex(fetch.FetchError, "expected sha256"):
            self.run_install(fake_manifest(sha(b"OTHER")), dest)
        self.assertEqual((dest / "bin/pandoc").read_bytes(), b"PANDOC")
        self.assertEqual([p.name for p in self.dir.iterdir() if p.name.startswith(".export")], [])

    def test_missing_member_and_escaping_paths_are_refused(self):
        with self.assertRaises(fetch.FetchError):
            self.run_install(fake_manifest(sha(b"PANDOC"), member="nope"), self.dir / "x")
        with self.assertRaises(fetch.FetchError):
            fetch.relative_path("../evil", "dest")
        with self.assertRaises(fetch.FetchError):
            fetch.relative_path("/abs", "dest")

    def test_downloads_only_from_official_release_urls(self):
        with self.assertRaisesRegex(fetch.FetchError, "allowed"):
            fetch.download("https://example.com/pandoc.zip", 1, "0" * 64, self.dir)


class RealManifest(unittest.TestCase):
    tables = fetch.parse_manifest(fetch.MANIFEST.read_text())

    def test_every_install_has_a_known_archive_target_and_pin(self):
        archives = fetch.section(self.tables, "archive")
        targets = {"*"} | set(fetch.section(self.tables, "target"))
        for name, body in fetch.section(self.tables, "install").items():
            self.assertIn(body["target"], targets, name)
            if "archive" in body:
                self.assertIn(body["archive"], archives, name)
                self.assertIn("member", body, name)
            else:
                self.assertIn("sha256", body, name)

    def test_archives_are_pinned_official_urls_with_digests(self):
        for name, body in fetch.section(self.tables, "archive").items():
            self.assertTrue(body["url"].startswith(fetch.ALLOWED_URL_PREFIXES), name)
            self.assertRegex(body["sha256"], r"^[0-9a-f]{64}$", name)
            self.assertNotIn("latest", body["url"], name)

    def test_repo_tracked_files_match_their_pins(self):
        for name, body in fetch.section(self.tables, "install").items():
            if "source" in body:
                self.assertEqual(fetch.sha256_of(fetch.ROOT / body["source"]), body["sha256"], name)

    def test_every_target_installs_both_binaries(self):
        for key in self.tables:
            if key.startswith("target."):
                target = key[len("target."):]
                dests = [b["dest"] for b in fetch.section(self.tables, "install").values()
                         if b["target"] in (target, "*")]
                for binary in fetch.BINARIES:
                    self.assertTrue(any(d.startswith(f"bin/{binary}") for d in dests), target)


if __name__ == "__main__":
    unittest.main()
