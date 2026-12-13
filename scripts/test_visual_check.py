"""Sanity checks for sparse document captures and isolated visual scenarios."""

import importlib.util
from pathlib import Path
import struct
import sys
import tempfile
import unittest
from unittest.mock import patch
import zlib

SPEC = importlib.util.spec_from_file_location(
    "pica_visual_check", Path(__file__).with_name("pica-visual-check.py")
)
visual = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = visual
SPEC.loader.exec_module(visual)


def chunk(kind, data):
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))


def fixture(width, height, content):
    """Generate filtered RGB scanlines with a title bar and optional body text strokes."""
    def line(y):
        pixels = bytearray(b"\x98" * width * 3 if y < 45 else b"\x21" * width * 3)
        if content and 115 <= y < 320 and y % 24 < 3:
            pixels[1000:1700] = b"\xb0" * 700
        return b"\0" + pixels

    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(b"".join(line(y) for y in range(height))))
        + chunk(b"IEND", b"")
    )


class VisualCheckTests(unittest.TestCase):
    def test_sparse_content_is_visible_but_chrome_alone_is_not(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "page.png"
            path.write_bytes(fixture(1440, 900, True))
            self.assertTrue(visual.inspect_png(path, "dark")[0])
            self.assertFalse(visual.inspect_png(path, "light")[0])
            path.write_bytes(fixture(1440, 900, False))
            self.assertFalse(visual.inspect_png(path, "dark")[0])
            path.write_bytes(fixture(1440, 1800, True))
            self.assertFalse(visual.inspect_png(path, "dark")[0])

    @patch("pica_visual_check.subprocess.run")
    def test_profiles_are_distinct_and_ten_overlaps_cannot_match_zero(self, run):
        run.return_value.returncode = 0
        run.return_value.stdout = "rune: chrome: 10 overlapping elements"
        run.return_value.stderr = ""
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            path = root / "test.png"
            path.write_bytes(fixture(1440, 900, True))
            ok, reason, _ = visual.run_capture(
                root / "pica-desktop", root, "n.md", path, None, root / "cfg",
                root / "data", root / "cache", "dark", 60, 2000, 60,
            )
            self.assertFalse(ok)
            self.assertIn("traffic-light overlap", reason)
            env = run.call_args.kwargs["env"]
            for name in ("CONFIG", "DATA"):
                self.assertNotEqual(
                    Path(env[f"PICA_{name}_DIR"]), Path(env[f"XDG_{name}_HOME"]) / "pica"
                )
            self.assertNotIn("PICA_ALLOW_USER_DATA", env)
