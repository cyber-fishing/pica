#!/usr/bin/env python3
"""Offline archive-layout, checksum and no-overwrite tests."""
import hashlib
import importlib.util
import tarfile
import tempfile
import unittest
import zipfile
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "release_artifact.py"
spec = importlib.util.spec_from_file_location("release_artifact", SCRIPT)
release = importlib.util.module_from_spec(spec)
spec.loader.exec_module(release)


class ReleaseArtifactTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)
        self.package = self.root / "Pica-1.2.3-linux-x86_64"
        for relative in (
            "bin/pica-desktop",
            "bin/pica",
            "share/pica/export-runtime/bin/pandoc",
            "share/applications/pica.desktop",
        ):
            path = self.package / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(relative.encode())
        (self.package / "bin/pica-desktop").chmod(0o755)

    def tearDown(self):
        self.temp.cleanup()

    def test_tar_has_one_root_adjacent_cli_and_verified_checksum(self):
        artifact = release.archive(self.package, self.root / (self.package.name + ".tar.gz"))
        sidecar = release.checksum(artifact)
        with tarfile.open(artifact) as bundle:
            names = bundle.getnames()
            self.assertIn(self.package.name + "/bin/pica-desktop", names)
            self.assertIn(self.package.name + "/bin/pica", names)
            self.assertIn(self.package.name + "/share/pica/export-runtime/bin/pandoc", names)
            self.assertEqual(bundle.extractfile(self.package.name + "/bin/pica-desktop").read(), b"bin/pica-desktop")
        digest = hashlib.sha256(artifact.read_bytes()).hexdigest()
        self.assertEqual(sidecar.read_text(), f"{digest}  {artifact.name}\n")

    def test_zip_uses_the_same_single_root_layout(self):
        windows = self.root / "Pica-1.2.3-windows-x86_64"
        windows.mkdir()
        for name in ("pica-desktop.exe", "pica.exe", "export-runtime/bin/pandoc.exe"):
            path = windows / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(name.encode())
        artifact = release.archive(windows, self.root / (windows.name + ".zip"))
        with zipfile.ZipFile(artifact) as bundle:
            names = set(bundle.namelist())
            self.assertIn(windows.name + "/pica-desktop.exe", names)
            self.assertIn(windows.name + "/pica.exe", names)
            self.assertIn(windows.name + "/export-runtime/bin/pandoc.exe", names)
            self.assertFalse(any(name.startswith("/") or ".." in Path(name).parts for name in names))

    def test_existing_artifacts_and_checksums_are_never_replaced(self):
        artifact = self.root / "existing.zip"
        artifact.write_bytes(b"keep")
        with self.assertRaises(FileExistsError):
            release.archive(self.package, artifact)
        self.assertEqual(artifact.read_bytes(), b"keep")
        sidecar = artifact.with_name(artifact.name + ".sha256")
        sidecar.write_text("keep checksum")
        with self.assertRaises(FileExistsError):
            release.checksum(artifact)
        self.assertEqual(sidecar.read_text(), "keep checksum")

    def test_output_inside_package_and_symlinked_entries_are_rejected(self):
        with self.assertRaises(release.ArtifactError):
            release.archive(self.package, self.package / "recursive.zip")
        outside = self.root / "outside"
        outside.write_text("do not archive")
        link = self.package / "bin/link"
        try:
            link.symlink_to(outside)
        except (OSError, NotImplementedError):
            self.skipTest("symlinks are unavailable on this host")
        with self.assertRaises(release.ArtifactError):
            release.archive(self.package, self.root / "linked.tar.gz")


class DesktopWorkflowTests(unittest.TestCase):
    def test_every_platform_uploads_its_package_and_checksum(self):
        workflow = (
            Path(__file__).resolve().parents[1] / ".github/workflows/desktop-release.yml"
        ).read_text(encoding="utf-8")
        for job in ("linux", "windows", "macos"):
            with self.subTest(job=job):
                section = []
                active = False
                for line in workflow.splitlines():
                    if (
                        line.startswith("  ")
                        and not line.startswith("   ")
                        and line.rstrip().endswith(":")
                    ):
                        active = line == f"  {job}:"
                    if active:
                        section.append(line)
                steps = []
                current = []
                for line in section:
                    if line.startswith("      - "):
                        if current:
                            steps.append("\n".join(current))
                        current = [line]
                    elif current and (line.startswith("        ") or not line.strip()):
                        current.append(line)
                    elif line.strip():
                        if current:
                            steps.append("\n".join(current))
                            current = []
                if current:
                    steps.append("\n".join(current))
                uploads = [
                    step for step in steps if "uses: actions/upload-artifact@v4" in step
                ]
                self.assertEqual(len(uploads), 1, "missing platform artifact upload")
                if job == "macos":
                    section_text = "\n".join(section)
                    self.assertIn("arch: arm64", section_text)
                    self.assertIn("arch: x86_64", section_text)
                    self.assertIn("name: pica-macos-${{ matrix.arch }}", uploads[0])
                else:
                    self.assertIn(f"name: pica-{job}-x86_64", uploads[0])
                self.assertIn(".sha256", uploads[0])
                self.assertIn("if-no-files-found: error", uploads[0])


if __name__ == "__main__":
    unittest.main()
