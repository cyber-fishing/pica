#!/usr/bin/env python3
"""Create or inspect a disk image. Retry only transient macOS resource contention."""

import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time


TRANSIENT_ERRORS = ("resource busy", "resource temporarily unavailable")


def hdiutil(*args):
    for attempt in range(5):
        result = subprocess.run(
            ["/usr/bin/hdiutil", *args], env={**os.environ, "LC_ALL": "C"},
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
        )
        if result.returncode == 0:
            return
        lower = result.stdout.lower()
        if not any(marker in lower for marker in TRANSIENT_ERRORS) or attempt == 4:
            raise RuntimeError(f"hdiutil {args[0]} failed\n{result.stdout}")
        delay = 2 << attempt
        print(f"macOS resource contention during {args[0]}, retrying in {delay}s", file=sys.stderr)
        time.sleep(delay)


def create(source, image):
    if image.exists() or image.is_symlink():
        raise FileExistsError(image)
    with tempfile.TemporaryDirectory(prefix=".pica-dmg-", dir=image.parent) as temp:
        # -ov is confined to the private temporary file. The public name is
        # created exclusively and only after the image has verified.
        staged = Path(temp) / "Pica.dmg"
        hdiutil("create", "-ov", "-volname", "Pica", "-srcfolder", str(source),
                "-format", "ULMO", str(staged))
        hdiutil("verify", str(staged))
        os.link(staged, image)


def main(argv):
    if len(argv) == 4 and argv[1] == "create":
        create(Path(argv[2]), Path(argv[3]))
    elif len(argv) == 4 and argv[1] == "attach":
        hdiutil("attach", argv[2], "-mountpoint", argv[3], "-nobrowse", "-readonly")
    elif len(argv) == 3 and argv[1] == "detach":
        hdiutil("detach", argv[2])
    else:
        raise ValueError("expected create <folder> <dmg>, attach <dmg> <mount> or detach <mount>")


if __name__ == "__main__":
    main(sys.argv)
