#!/usr/bin/env python3
"""Automated Rune visual & chrome regression check for `pica-desktop`.

Builds (or reuses) `target/debug/pica-desktop` and runs headless Rune snapshots
with `--snap`, `--chrome macos`, and `--frames` across:
  1. Showcase (dark, en)
  2. Showcase (light, en)
  3. Chinese UI + Command Palette (dark, zh-CN)
  4. Chinese Settings → Plugins (light, zh-CN)
  5. Side-by-side Split Pane (dark, en)

Asserts on every capture:
  - exit code 0 and non-empty PNG written
  - `0 overlapping elements` against macOS traffic lights
  - `the window draws none` on at-rest frames (zero idle redraw spin)
  - zero `unkeyed sibling shift` debug warnings
"""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile


SHOWCASE_MD = """---
title: Rune Visual Check
draft: false
---

# Pica Rune Visual Check

- [x] Lossless CST & Rope
- [ ] Zero GPUI dependencies

> [!NOTE]
> Automated macOS chrome & idle-frame audit.

| Surface | Status |
| --- | --- |
| Live Preview | Ready |
| Split Pane | Ready |

$$
E = mc^2
$$
"""


def write_settings(config_dir: Path, language: str) -> None:
    pica_dir = config_dir / "pica"
    pica_dir.mkdir(parents=True, exist_ok=True)
    (pica_dir / "settings.toml").write_text(
        f"""[general]
language = "{language}"

[editor]
default_markdown_view = "live"

[plugins]
workspace_tools = true
formatter = true
table_operations = true
math_preview = true
mermaid = true
syntax_highlighting = true
note_media = true
media_preview = true
pdf_reader = true
markdown_checks = true
document_export = true
site_publishing = true
git = true
github = true
feishu = true
agent_review = true
""",
        encoding="utf-8",
    )


def run_capture(
    binary: Path,
    workspace: Path,
    rel_file: str,
    out_png: Path,
    script: list[dict] | None,
    config_dir: Path,
    data_dir: Path,
    cache_dir: Path,
    theme: str,
    frames: int = 35,
) -> tuple[bool, str]:
    cmd = [str(binary), str(workspace), rel_file, "--"]
    cmd += ["--snap", str(out_png), "--chrome", "macos", "--size", "1440x900", "--frames", str(frames)]
    script_path: Path | None = None
    if script is not None:
        script_path = out_png.with_suffix(".json")
        script_path.write_text(json.dumps(script, indent=2), encoding="utf-8")
        cmd += ["--script", str(script_path)]

    env = os.environ.copy()
    env["XDG_CONFIG_HOME"] = str(config_dir)
    env["XDG_DATA_HOME"] = str(data_dir)
    env["XDG_CACHE_HOME"] = str(cache_dir)
    env["PICA_THEME"] = theme

    proc = subprocess.run(cmd, env=env, capture_output=True, text=True, check=False)
    combined = (proc.stdout + "\n" + proc.stderr).strip()
    if proc.returncode != 0:
        return False, f"exit {proc.returncode}:\n{combined}"
    if not out_png.exists() or out_png.stat().st_size == 0:
        return False, f"missing or empty PNG {out_png}:\n{combined}"
    if "0 overlapping elements" not in combined:
        return False, f"traffic-light overlap check failed:\n{combined}"
    if "the window draws none" not in combined:
        return False, f"at-rest idle redraw check failed:\n{combined}"
    if "unkeyed sibling shift" in combined:
        return False, f"unkeyed sibling shift detected:\n{combined}"
    return True, combined


def main() -> int:
    repo_root = Path(__file__).resolve().parent.parent
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--bin",
        type=Path,
        default=repo_root / "target" / "debug" / "pica-desktop",
        help="Path to the compiled pica-desktop binary",
    )
    parser.add_argument(
        "--out-dir",
        type=Path,
        default=None,
        help="Optional directory to save captured PNGs (defaults to a temp dir)",
    )
    parser.add_argument(
        "--build",
        action="store_true",
        help="Build `pica-desktop` before running captures",
    )
    args = parser.parse_args()

    if args.build:
        subprocess.run(
            ["cargo", "build", "--locked", "--bin", "pica-desktop"],
            cwd=repo_root,
            check=True,
        )

    if not args.bin.exists():
        print(f"error: binary not found at {args.bin} (pass --build)", file=sys.stderr)
        return 2

    with tempfile.TemporaryDirectory(prefix="pica-rune-visual-") as tmp:
        tmp_path = Path(tmp)
        out_dir = args.out_dir or (tmp_path / "snaps")
        out_dir.mkdir(parents=True, exist_ok=True)

        ws = tmp_path / "workspace"
        ws.mkdir()
        (ws / "showcase.md").write_text(SHOWCASE_MD, encoding="utf-8")

        cfg_en = tmp_path / "cfg_en"
        cfg_zh = tmp_path / "cfg_zh"
        write_settings(cfg_en, "en")
        write_settings(cfg_zh, "zh-CN")
        data_dir = tmp_path / "data"
        cache_dir = tmp_path / "cache"

        scenarios = [
            ("01-showcase-dark-en.png", cfg_en, "dark", None, 25),
            ("02-showcase-light-en.png", cfg_en, "light", None, 25),
            (
                "03-palette-dark-zh.png",
                cfg_zh,
                "dark",
                [{"t": 0.12, "type": "key", "name": "p", "cmd": True, "ctrl": True, "shift": True}],
                30,
            ),
            (
                "04-settings-plugins-light-zh.png",
                cfg_zh,
                "light",
                [
                    {"t": 0.1, "type": "click", "key": "activity-settings"},
                    {"t": 0.25, "type": "click", "key": "settings-nav-plugins"},
                ],
                45,
            ),
            (
                "05-split-pane-dark-en.png",
                cfg_en,
                "dark",
                [{"t": 0.12, "type": "key", "name": "\\", "cmd": True, "ctrl": True}],
                30,
            ),
        ]

        failures = 0
        for name, cfg, theme, script, frames in scenarios:
            ok, log = run_capture(
                args.bin, ws, "showcase.md", out_dir / name, script, cfg, data_dir, cache_dir, theme, frames
            )
            status = "ok  " if ok else "FAIL"
            print(f"{status}  {name}")
            if not ok:
                failures += 1
                print(log, file=sys.stderr)

        if failures:
            print(f"{failures} visual check(s) failed", file=sys.stderr)
            return 1
        print(f"ok    all {len(scenarios)} Rune visual & macOS chrome checks passed ({out_dir})")
        return 0


if __name__ == "__main__":
    raise SystemExit(main())
