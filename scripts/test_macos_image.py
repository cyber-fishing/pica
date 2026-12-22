"""Simulate disk contention without mounting or modifying a real volume."""

import importlib.util
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

SCRIPT = Path(__file__).with_name("macos_image.py")
spec = importlib.util.spec_from_file_location("macos_image", SCRIPT)
disk = importlib.util.module_from_spec(spec)
spec.loader.exec_module(disk)


class DiskImages(unittest.TestCase):
    @patch.object(disk.time, "sleep")
    def test_only_transient_failures_retry_and_never_overwrite(self, sleep):
        ops = []

        def fake(args, **kwargs):
            ops.append(args[1])
            if args[1] == "create":
                Path(args[-1]).write_bytes(b"partial" if len(ops) == 1 else b"complete")
            if len(ops) == 1:
                return subprocess.CompletedProcess(args, 1, "hdiutil: create failed - Resource busy")
            return subprocess.CompletedProcess(args, 0, "")

        with tempfile.TemporaryDirectory() as directory, patch.object(disk.subprocess, "run", fake):
            root = Path(directory)
            image = root / "Pica.dmg"
            disk.create(root / "Pica.app", image)
            self.assertEqual(ops, ["create", "create", "verify"])
            self.assertEqual(image.read_bytes(), b"complete")
            with self.assertRaises(FileExistsError):
                disk.create(root / "Pica.app", image)
            self.assertEqual(list(root.iterdir()), [image])
        sleep.assert_called_once_with(2)

    @patch.object(disk.time, "sleep")
    def test_verify_retries_on_resource_temporarily_unavailable(self, sleep):
        ops = []

        def fake(args, **kwargs):
            ops.append(args[1])
            if args[1] == "create":
                Path(args[-1]).write_bytes(b"complete")
            if args[1] == "verify" and ops.count("verify") == 1:
                return subprocess.CompletedProcess(
                    args,
                    1,
                    "hdiutil: verify failed - Resource temporarily unavailable",
                )
            return subprocess.CompletedProcess(args, 0, "")

        with tempfile.TemporaryDirectory() as directory, patch.object(disk.subprocess, "run", fake):
            root = Path(directory)
            image = root / "Pica.dmg"
            disk.create(root / "Pica.app", image)
            self.assertEqual(ops, ["create", "verify", "verify"])
            self.assertEqual(image.read_bytes(), b"complete")
        sleep.assert_called_once_with(2)

    @patch.object(disk.time, "sleep")
    def test_bounded_retries_on_busy_and_immediate_failure_otherwise(self, sleep):
        for message, attempts in (
            ("Resource busy", 5),
            ("Resource temporarily unavailable", 5),
            ("Invalid argument", 1),
        ):
            sleep.reset_mock()
            response = subprocess.CompletedProcess([], 1, message)
            with patch.object(disk.subprocess, "run", return_value=response) as run:
                with self.assertRaisesRegex(RuntimeError, message):
                    disk.hdiutil("attach", "test")
                self.assertEqual(run.call_count, attempts)
            self.assertEqual(sleep.call_count, attempts - 1)

    def test_bad_image_never_reaches_final_name(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)

            def fake(*args):
                if args[0] == "verify":
                    raise RuntimeError("corrupt")
                Path(args[-1]).touch()

            with patch.object(disk, "hdiutil", fake), self.assertRaisesRegex(RuntimeError, "corrupt"):
                disk.create(root / "Pica.app", root / "Pica.dmg")
            self.assertEqual(list(root.iterdir()), [])


if __name__ == "__main__":
    unittest.main()
