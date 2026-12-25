#!/usr/bin/env python3
"""Offline archive-layout, checksum and no-overwrite tests."""
import hashlib
import importlib.util
import tarfile
import json
from xml.etree import ElementTree as ET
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
        link.unlink()

        # Relative intra-package symlink (`bin/pica -> pica-desktop`) is allowed in .tar.gz
        # but still rejected in .zip, and escaping/broken relative symlinks are rejected.
        (self.package / "bin/pica").unlink()
        (self.package / "bin/pica").symlink_to("pica-desktop")
        tar_out = release.archive(self.package, self.root / "relative-ok.tar.gz")
        with tarfile.open(tar_out) as bundle:
            member = bundle.getmember(self.package.name + "/bin/pica")
            self.assertTrue(member.issym())
            self.assertEqual(member.linkname, "pica-desktop")
        with self.assertRaises(release.ArtifactError):
            release.archive(self.package, self.root / "relative-bad.zip")
        escaping = self.package / "bin/escape"
        escaping.symlink_to("../../outside")
        with self.assertRaises(release.ArtifactError):
            release.archive(self.package, self.root / "escape.tar.gz")
        escaping.unlink()
        broken = self.package / "bin/broken"
        broken.symlink_to("does-not-exist")
        with self.assertRaises(release.ArtifactError):
            release.archive(self.package, self.root / "broken.tar.gz")
        broken.unlink()


class ReleaseSetTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path = Path(tmp.name)
        self.tag = "v1.0.0"
        names = release.package_names(self.tag)
        self.assertEqual(len(names), 6)
        for name in names:
            path = self.path / name
            path.write_bytes(name.encode("ascii"))
            release.checksum(path)
        self.remote = dict(tag_name=self.tag, draft=True, prerelease=False, assets=[
            dict(name=path.name, state="uploaded", size=path.stat().st_size,
                 digest="sha256:" + release.sha256_of(path),
                 browser_download_url=f"https://github.com/cyber-fishing/pica/releases/download/{self.tag}/{path.name}")
            for path in self.path.iterdir()
        ])

    def test_exact_packages_sidecars_and_digests_required(self):
        release.verify_release(self.tag, self.path)
        release.verify_release(self.tag, self.path, self.remote, "draft")
        self.remote["draft"] = False
        release.verify_release(self.tag, self.path, self.remote, "published")
        for field, value in (("digest", None), ("size", 0), ("browser_download_url", "https://example.com"),
                             ("state", "starter"), ("name", "different")):
            with self.subTest(field=field), self.assertRaises(release.ArtifactError):
                broken = json.loads(json.dumps(self.remote))
                broken["assets"][0][field] = value
                release.verify_release(self.tag, self.path, broken, "published")
        with self.assertRaises(release.ArtifactError):
            release.verify_release(self.tag, self.path, self.remote, "draft")
        self.remote["prerelease"] = True
        with self.assertRaises(release.ArtifactError):
            release.verify_release(self.tag, self.path, self.remote, "published")

    def test_missing_intel_build_bad_checksums_extras_and_wrong_tag_fail(self):
        for tag in ("v1", "1.0.0", "v1.0.0-beta.1", "v01.0.0", "v1.0.1", "v1.0.0\n"):
            with self.subTest(tag=tag), self.assertRaises(release.ArtifactError):
                release.verify_release(tag, self.path)
        extra = self.path / "other.txt"
        extra.touch()
        with self.assertRaises(release.ArtifactError):
            release.verify_release(self.tag, self.path)
        extra.unlink()
        intel = self.path / "Pica-1.0.0-x86_64.dmg"
        intel.write_bytes(b"other")
        with self.assertRaises(release.ArtifactError):
            release.verify_release(self.tag, self.path)
        intel.unlink()
        with self.assertRaises(release.ArtifactError):
            release.verify_release(self.tag, self.path)


class WindowsInstallerTests(unittest.TestCase):
    def test_upgrade_identity_marker_and_license_come_from_packaged_tree(self):
        source = SCRIPT.parent / "windows" / "build_msi.py"
        wix_spec = importlib.util.spec_from_file_location("build_msi", source)
        wix = importlib.util.module_from_spec(wix_spec)
        wix_spec.loader.exec_module(wix)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / "Pica & CLI"
            (root / "export-runtime").mkdir(parents=True)
            for name in ("LICENSE", "pica.ico", "pica.exe", "pica-desktop.exe",
                         "export-runtime/runtime.toml", "Install-Pica.ps1"):
                (root / name).write_text("test", encoding="utf-8")
            ids = []
            for version in ("1.0.0", "1.0.1"):
                path = root.parent / f"{version}.wxs"
                wix.generate(root, version, path)
                tree = ET.parse(path)
                product = tree.find("{*}Product")
                self.assertEqual(product.get("Version"), version)
                self.assertEqual(product.find("{*}Package").get("InstallScope"), "perUser")
                self.assertIsNotNone(product.find("{*}MajorUpgrade"))
                ids.append((product.get("UpgradeCode"), {c.get("Guid") for c in tree.findall(".//{*}Component")}))
                names = {f.get("Name") for f in tree.findall(".//{*}File")}
                self.assertIn("pica-installed", names)
                self.assertNotIn("Install-Pica.ps1", names)
                self.assertFalse((root / "pica-installed").exists())
            self.assertEqual(ids[0], ids[1])
            for version in ("1.0.1-alpha", "1.0.1.1", "256.0.0", "1.0.65536"):
                with self.assertRaises(ValueError):
                    wix.generate(root, version, path)


class DesktopWorkflowTests(unittest.TestCase):
    @staticmethod
    def _job_sections(workflow: str) -> dict[str, list[str]]:
        sections: dict[str, list[str]] = {}
        current_job = None
        for line in workflow.splitlines():
            if (
                line.startswith("  ")
                and not line.startswith("   ")
                and line.rstrip().endswith(":")
            ):
                current_job = line.strip()[:-1]
                sections[current_job] = [line]
            elif current_job is not None:
                sections[current_job].append(line)
        return sections

    @staticmethod
    def _extract_uploads(section: list[str]) -> list[str]:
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
        return [step for step in steps if "uses: actions/upload-artifact@v4" in step]

    def test_every_platform_uploads_its_package_and_checksum(self):
        root = Path(__file__).resolve().parents[1]
        workflow = (root / ".github/workflows/desktop-release.yml").read_text(encoding="utf-8")
        sections = self._job_sections(workflow)
        expected_uploads = {
            "linux": "name: pica-linux-x86_64",
            "windows": "name: pica-windows-x86_64",
            "macos-x86_64": "name: pica-macos-x86_64",
            "macos-arm64-dispatch": "name: pica-macos-arm64",
            "macos-arm64-fallback": "name: pica-macos-arm64",
        }
        for job, upload_name in expected_uploads.items():
            with self.subTest(job=job):
                self.assertIn(job, sections, f"missing job {job}")
                uploads = self._extract_uploads(sections[job])
                self.assertEqual(len(uploads), 1, f"missing artifact upload in {job}")
                self.assertIn(upload_name, uploads[0])
                self.assertIn(".sha256", uploads[0])
                self.assertIn("if-no-files-found: error", uploads[0])
        self.assertNotIn("runs-on: macos-15\n", workflow + "\n")
        dispatch_text = "\n".join(sections["macos-arm64-dispatch"])
        self.assertIn("scripts/macos_arm_dispatch.py", dispatch_text)
        self.assertIn("macos-arm-worker.yml", dispatch_text)
        fallback_text = "\n".join(sections["macos-arm64-fallback"])
        self.assertIn("runs-on: macos-15-intel", fallback_text)
        self.assertIn("package-macos.sh --arch arm64", fallback_text)
        self.assertIn("lipo -archs", fallback_text)

        worker = (root / ".github/workflows/macos-arm-worker.yml").read_text(encoding="utf-8")
        self.assertIn("package-macos.sh --arch arm64", worker)
        self.assertIn("lipo -archs", worker)
        worker_uploads = self._extract_uploads(self._job_sections(worker)["run"])
        release_uploads = [u for u in worker_uploads if "name: pica-macos-arm64" in u]
        self.assertEqual(len(release_uploads), 1)
        self.assertIn(".sha256", release_uploads[0])
        self.assertIn("if-no-files-found: error", release_uploads[0])

    def test_release_publish_jobs_guard_against_transitive_skips(self):
        root = Path(__file__).resolve().parents[1]
        workflow = (root / ".github/workflows/desktop-release.yml").read_text(encoding="utf-8")
        jobs = self._job_sections(workflow)
        publish_text = "\n".join(jobs["publish-release"])
        self.assertIn("always()", publish_text)
        self.assertIn("needs.verify-release.result == 'success'", publish_text)
        tap_text = "\n".join(jobs["update-homebrew-tap"])
        self.assertIn("always()", tap_text)
        self.assertIn("needs.publish-release.result == 'success'", tap_text)

    def test_ci_workflow_uses_daily_and_release_triggers_with_issue_report(self):
        root = Path(__file__).resolve().parents[1]
        ci_text = (root / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        self.assertNotIn("\n  pull_request:", ci_text)
        self.assertNotIn("branches:\n      - main", ci_text)
        self.assertIn("schedule:", ci_text)
        self.assertIn("tags:", ci_text)
        self.assertIn("workflow_dispatch:", ci_text)
        self.assertIn("scripts/ci_report.py", ci_text)
        self.assertIn("report-issue:", ci_text)


if __name__ == "__main__":
    unittest.main()
