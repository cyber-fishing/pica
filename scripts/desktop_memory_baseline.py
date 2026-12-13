#!/usr/bin/env python3
"""Measure Pica's Linux release desktop process on a disposable X11 display.

Run under xvfb-run with the desktop and memory_baseline example paths as args.
JSONL fields from /proc are in KiB. Fixture lengths are in bytes.
"""

import argparse
import ctypes
import json
import os
from pathlib import Path
import re
import signal
import struct
import subprocess
import tempfile
import time
import zlib

cases = ["tiny.md", "dense_cjk_emoji.md", "rich_10_mib.md", "picture.png"]
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("desktop", type=Path)
parser.add_argument("fixture", type=Path)
parser.add_argument("cases", nargs="*", metavar="CASE", help=", ".join(cases))
parser.add_argument(
    "--trim-after-close",
    action="store_true",
    help="sample memory before and after a one-off glibc malloc_trim in the test process",
)
parser.add_argument(
    "--exercise",
    action="store_true",
    help="send Page Down and one reversible edit in Markdown tabs and record the active phases",
)
parser.add_argument(
    "--image-zoom",
    action="store_true",
    help="sample the picture after four keyboard zoom steps and after fitting it to the pane",
)
args = parser.parse_args()
if invalid := set(args.cases) - set(cases):
    parser.error(f"unknown case: {', '.join(sorted(invalid))}")
selected = args.cases or cases

binary = args.desktop.resolve(strict=True)
fixture = args.fixture.resolve(strict=True)
x11 = ctypes.CDLL("libX11.so.6")
xtst = ctypes.CDLL("libXtst.so.6")
x11.XOpenDisplay.argtypes = [ctypes.c_char_p]
x11.XOpenDisplay.restype = ctypes.c_void_p
x11.XSetInputFocus.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_ulong]
x11.XKeysymToKeycode.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
x11.XFlush.argtypes = [ctypes.c_void_p]
x11.XCloseDisplay.argtypes = [ctypes.c_void_p]
xtst.XTestFakeKeyEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_int, ctypes.c_ulong]

def shortcut(wid, *keysyms):
    display = x11.XOpenDisplay(None)
    if not display:
        raise RuntimeError("X display")
    try:
        x11.XSetInputFocus(display, wid, 2, 0)
        x11.XFlush(display)
        time.sleep(.08)
        keys = [x11.XKeysymToKeycode(display, keysym) for keysym in keysyms]
        if not all(keys):
            raise RuntimeError(f"X11 could not map keysyms: {keysyms}")
        for keysym in keys:
            xtst.XTestFakeKeyEvent(display, keysym, 1, 0)
        for keysym in reversed(keys):
            xtst.XTestFakeKeyEvent(display, keysym, 0, 0)
        x11.XFlush(display)
    finally:
        x11.XCloseDisplay(display)


CTRL = 0xFFE3
PAGE_DOWN = 0xFF56

def png(path, width, height):
    def chunk(kind, payload):
        return struct.pack(">I", len(payload)) + kind + payload + struct.pack(">I", zlib.crc32(kind + payload))
    rows = (b"\x00" + bytes((45, 110, 150, 255)) * width) * height
    path.write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))

with tempfile.TemporaryDirectory(prefix="pica-desktop-memory-") as temp:
    root = Path(temp)
    workspace = root / "bench"
    workspace.mkdir()
    ipc = root / "ipc"
    ipc.mkdir(mode=0o700)
    env = dict(os.environ, PICA_CONFIG_DIR=str(root/"config"), PICA_DATA_DIR=str(root/"data"), PICA_IPC_DIR=str(ipc))
    (workspace/"tiny.md").write_text("# Tiny\n\nA short note 中文🙂.\n")
    for kind in ("dense_cjk_emoji", "rich_10_mib"):
        subprocess.run([fixture, "fixture", kind, workspace/(kind + ".md")], check=True)
    png(workspace/"picture.png", 4096, 4096)
    if args.exercise:
        config = root / "config"
        config.mkdir()
        (config / "settings.toml").write_text('[files]\nauto_save = "off"\n')

    log = (root/"desktop.log").open("w+")
    app_env = env
    if args.trim_after_close:
        probe_source = Path(__file__).with_name("fixtures") / "glibc_memory_trim.c"
        probe = root / "glibc_memory_trim.so"
        subprocess.run(
            ["cc", "-Wall", "-Wextra", "-Werror", "-shared", "-fPIC", "-pthread",
             probe_source, "-o", probe],
            check=True,
        )
        app_env = dict(env, LD_PRELOAD=str(probe))
    app = subprocess.Popen([binary], env=app_env, stdout=log, stderr=log)

    def window_tree():
        return subprocess.check_output(["xwininfo", "-root", "-tree"], text=True)

    def wait_for(condition, label, timeout=75):
        start = time.monotonic()
        while time.monotonic() - start < timeout:
            if app.poll() is not None:
                log.seek(0)
                raise RuntimeError(log.read())
            tree = window_tree()
            if condition(tree):
                return tree
            time.sleep(.25)
        raise RuntimeError(f"{label} did not arrive: {tree}")

    def measure(phase, name=None, title_latency=None):
        fields = {}
        for file in ("status", "smaps_rollup"):
            for line in (Path("/proc") / str(app.pid) / file).read_text().splitlines():
                key, _, value = line.partition(":")
                if key in {"VmRSS", "VmHWM", "Rss", "Pss", "Pss_Anon", "Pss_File", "Pss_Shmem", "Private_Dirty"}:
                    fields[key] = int(value.split()[0])
        if title_latency is not None:
            fields["title_latency_ms"] = round(title_latency * 1000, 1)
        fields["phase"] = phase
        fields["bytes"] = (workspace/name).stat().st_size if name else None
        print(json.dumps(fields), flush=True)

    def launch(path):
        subprocess.run([binary, path], env=env, check=True, timeout=50)

    try:
        tree = wait_for(lambda tree: '"Pica"' in tree, "window")
        wid = int(re.search(r'(0x[0-9a-f]+) "Pica"', tree).group(1), 16)
        time.sleep(2)
        measure("idle")
        launch(workspace)
        time.sleep(2)
        measure("workspace")
        for name in selected:
            launch_started = time.monotonic()
            launch(workspace/name)
            wait_for(lambda tree: name in tree, name)
            title_latency = time.monotonic() - launch_started
            time.sleep(3)
            measure("open " + name, name, title_latency if args.exercise else None)
            if args.exercise and name.endswith(".md"):
                for _ in range(5):
                    shortcut(wid, PAGE_DOWN)
                time.sleep(1)
                measure("after page down " + name, name)
                shortcut(wid, ord("x"))
                wait_for(lambda tree: f"{name} ●" in tree, "dirty " + name)
                measure("after edit " + name, name)
                shortcut(wid, CTRL, ord("z"))
                wait_for(lambda tree: name in tree and f"{name} ●" not in tree, "undo " + name)
            if args.image_zoom and name == "picture.png":
                for _ in range(4):
                    shortcut(wid, ord("="))
                time.sleep(2)
                measure("after zoom " + name, name)
                shortcut(wid, ord("0"))
                time.sleep(2)
                measure("after fit " + name, name)
            shortcut(wid, CTRL, ord("w"))
            wait_for(lambda tree: name not in tree, "closed " + name)
            time.sleep(2)
            measure("closed " + name, name)
            if args.trim_after_close:
                time.sleep(12)
                measure("closed 14s " + name, name)
                app.send_signal(signal.SIGUSR2)
                time.sleep(2)
                measure("after allocator trim " + name, name)
    finally:
        app.terminate()
        try:
            app.wait(timeout=10)
        except subprocess.TimeoutExpired:
            app.kill()
            app.wait()
        log.close()
