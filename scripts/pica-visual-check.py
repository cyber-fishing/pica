#!/usr/bin/env python3
"""Automated visual, pixel-integrity & performance regression check for `pica-desktop`.

Builds (or reuses) `target/debug/pica-desktop` (or release binary) and runs
headless GPU snapshots with `--snap`, `--chrome macos`, `--frames`, and
`RUNE_PAINT_KEEP_STRICT=1` across 12 scenarios:

  1. Showcase (dark, en)
  2. Showcase (light, en)
  3. All commands in the actions inspector (dark, zh-CN)
  4. Chinese Settings -> Plugins (light, zh-CN)
  5. Side-by-side Split Pane (dark, en)
  6. Math + 2D Table + Outline + Bold Color (dark, zh-CN)
  7. Custom Syntax Block & Inline Styles (`[styles.*]`, dark, zh-CN)
  8. Large 40k-byte Virtualized Document (dark, zh-CN)
  9. Statistics from the document word count (light, zh-CN)
  10. Comment composer from the actions inspector (dark, zh-CN)
  11. Syntax studio via typography preferences (dark, zh-CN)
  12. Find the last row of a 400-row table (light, zh-CN)

Asserts on every capture:
  - exit code 0 and valid, non-blank PNG with exact expected dimensions
  - dark/light luminance polarity matches `PICA_THEME` (catches broken theme wiring)
  - `0 overlapping elements` against macOS traffic lights
  - `the window draws none` with `at-rest frames > 0` (zero idle redraw spin)
  - zero `unkeyed sibling shift` debug warnings
  - zero `PaintKeep` mismatches (`RUNE_PAINT_KEEP_STRICT=1`)
  - bounded `layout nodes` (proves `El::virtual_rows` keeps large docs O(viewport))
  - steady at-rest CPU p50 within the configured performance budget
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass
import json
import os
from pathlib import Path
import re
import struct
import subprocess
import sys
import tempfile
import zlib


SHOWCASE_MD = """---
title: Pica Visual Check
draft: false
---

# Pica Visual Check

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

MATH_TABLE_OUTLINE_MD = """# 矩阵分解与谱定理 $\\lambda_i \\ge 0$

本段验证 **醒目粗体配色**、*斜体*、`inline_code()` 与行内公式 $E = mc^2$ 的排版协调性。

## 表格内公式与大纲公式 $\\det(A - \\lambda I) = 0$

| 算法 | 复杂度表达式 | 特点 |
| :--- | :---: | ---: |
| **快速傅里叶变换** | $O(n \\log n)$ | 频域卷积 |
| 奇异值分解 `SVD` | $A = U \\Sigma V^T$ | 低秩逼近 |

> 排版引擎统一求解块级外边距、边框留白与行高余量，杜绝文本重叠。

$$
\\mathcal{F}\\{f\\}(\\omega) = \\int_{-\\infty}^{\\infty} f(t)\\,e^{-i\\omega t}\\,dt
$$
"""


def build_large_40k_md() -> str:
    parts = ["# 4 万字虚拟化文档性能与视觉回归\n\n"]
    for i in range(1, 56):
        parts.append(f"## 第 {i} 章 虚拟滚动与增量缓存 $\\tau_{{{i}}} = \\frac{{1}}{{{i + 1}}}$\n\n")
        parts.append(
            f"第 {i} 节验证 **虚拟滚动**、`El::virtual_rows` 以及行内公式 "
            f"$\\sum_{{k=1}}^{{{i + 2}}} k = \\frac{{{i}(n+1)}}{{2}}$ 在长文档下的稳定帧率与零重叠布局。\n\n"
        )
        parts.append(
            f"补充段落（第 {i} 节）：主线程不执行阻塞 IO，使用稳定 key 和 memo 保持节点数有界。\n\n"
        )
        if i % 9 == 0:
            parts.append(
                "| 指标 | 复杂度 | 状态 |\n| --- | :---: | --- |\n"
                "| 布局节点 | $O(V)$ | **达标** |\n| 增量解析 | $O(\\log N)$ | 就绪 |\n\n"
            )
        elif i % 5 == 0:
            parts.append("> 静止帧零重绘，滚动窗口节点数恒定。\n\n")
    return "".join(parts)


CUSTOM_STYLES_TOML = """
[appearance]
accent = "indigo"

[styles.strong]
color = "#FF7A59"
background = "amber"
font_scale = 1.12
weight = 750

[styles.h1]
color = "accent"
background = "indigo"
border_left = 4.0
padding_x = 14.0
padding_y = 8.0
radius = 8.0

[styles.h2]
color = "violet"
border_left = 3.0
padding_x = 12.0

[styles.quote]
background = "amber"
accent_color = "amber"
border_left = 4.0
padding_x = 14.0
padding_y = 8.0
"""


def write_settings(config_dir: Path, language: str, extra_toml: str = "") -> None:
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
code_highlighting = true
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
{extra_toml}
""",
        encoding="utf-8",
    )


@dataclass
class CaptureMetrics:
    width: int
    height: int
    median_luma: float
    luma_span: float
    p99_ms: float | None
    over_budget: int | None
    steady_frames: int | None
    anim_frames: int | None
    rest_frames: int | None
    rest_p50_ms: float | None
    rest_p95_ms: float | None
    layout_nodes: int | None
    glyphs: int | None


def inspect_png(png_path: Path, expected_theme: str) -> tuple[bool, str, tuple[int, int, float, float]]:
    """Pure-stdlib PNG header + sampled pixel luminance sanity check."""
    raw = png_path.read_bytes()
    if len(raw) < 33 or raw[:8] != b"\x89PNG\r\n\x1a\n":
        return False, "invalid PNG signature", (0, 0, 0.0, 0.0)

    pos = 8
    width = height = bit_depth = color_type = 0
    idat_chunks: list[bytes] = []
    while pos + 12 <= len(raw):
        length = struct.unpack(">I", raw[pos : pos + 4])[0]
        ctype = raw[pos + 4 : pos + 8]
        data = raw[pos + 8 : pos + 8 + length]
        pos += 12 + length
        if ctype == b"IHDR" and len(data) >= 13:
            width, height, bit_depth, color_type = struct.unpack(">IIBB", data[:10])
        elif ctype == b"IDAT":
            idat_chunks.append(data)
        elif ctype == b"IEND":
            break

    if (width, height) not in ((1440, 900), (2880, 1800)):
        return False, f"unexpected PNG dimensions {width}x{height}", (width, height, 0.0, 0.0)
    if bit_depth != 8 or color_type not in (2, 6):
        return False, f"unsupported PNG format bit_depth={bit_depth} color_type={color_type}", (
            width,
            height,
            0.0,
            0.0,
        )

    bpp = 4 if color_type == 6 else 3
    stride = width * bpp
    try:
        inflated = zlib.decompress(b"".join(idat_chunks))
    except zlib.error as exc:
        return False, f"corrupt PNG IDAT stream: {exc}", (width, height, 0.0, 0.0)
    if len(inflated) < height * (stride + 1):
        return False, "truncated PNG scanlines", (width, height, 0.0, 0.0)

    # Reconstruct scanlines with full PNG filter support and sample an interior grid.
    prev = bytearray(stride)
    samples: list[float] = []
    # Also sample the document body. Sparse ink in a quiet theme can fill
    # less than five percent of the screenshot even on a working page.
    interior: list[tuple[int, float]] = []
    row_step = max(1, height // 240)
    col_step = max(1, width // 192)
    offset = 0
    for y in range(height):
        flt = inflated[offset]
        offset += 1
        cur = bytearray(inflated[offset : offset + stride])
        offset += stride
        if flt == 1:  # Sub
            for i in range(bpp, stride):
                cur[i] = (cur[i] + cur[i - bpp]) & 0xFF
        elif flt == 2:  # Up
            for i in range(stride):
                cur[i] = (cur[i] + prev[i]) & 0xFF
        elif flt == 3:  # Average
            for i in range(stride):
                left = cur[i - bpp] if i >= bpp else 0
                cur[i] = (cur[i] + ((left + prev[i]) >> 1)) & 0xFF
        elif flt == 4:  # Paeth
            for i in range(stride):
                a = cur[i - bpp] if i >= bpp else 0
                b = prev[i]
                c = prev[i - bpp] if i >= bpp else 0
                p = a + b - c
                pa = abs(p - a)
                pb = abs(p - b)
                pc = abs(p - c)
                pr = a if (pa <= pb and pa <= pc) else (b if pb <= pc else c)
                cur[i] = (cur[i] + pr) & 0xFF
        if y % row_step == 0:
            for x in range(0, width, col_step):
                px = x * bpp
                r, g, b = cur[px], cur[px + 1], cur[px + 2]
                luma = 0.2126 * r + 0.7152 * g + 0.0722 * b
                samples.append(luma)
                if width // 6 <= x < width * 3 // 4 and height // 12 <= y < height * 9 // 10:
                    interior.append((y, luma))
        prev = cur

    samples.sort()
    n = len(samples)
    median = samples[n // 2]
    p05 = samples[max(0, int(n * 0.05))]
    p95 = samples[min(n - 1, int(n * 0.95))]
    span = p95 - p05

    # A title bar, high contrast sidebar or panel background alone is not
    # evidence that the editor rendered its text.
    ink_rows = {y for y, value in interior if abs(value - median) >= 48}
    if len(ink_rows) < 4:
        return False, f"blank document body ({len(ink_rows)} contrast rows, luma span {span:.1f})", (
            width,
            height,
            median,
            span,
        )
    if expected_theme == "dark" and median > 95.0:
        return False, f"dark theme PNG unexpectedly bright (median luma={median:.1f}/255)", (
            width,
            height,
            median,
            span,
        )
    if expected_theme == "light" and median < 165.0:
        return False, f"light theme PNG unexpectedly dark (median luma={median:.1f}/255)", (
            width,
            height,
            median,
            span,
        )
    return True, "ok", (width, height, median, span)


P99_RE = re.compile(
    r"frame cpu p99 ([0-9.]+) ms, over budget (\d+) of (\d+) frames after the first"
)
SUMMARY_RE = re.compile(
    r"animating frames (\d+) .*?at-rest frames (\d+) \(the window draws none; forced cpu p50 ([0-9.]+) p95 ([0-9.]+) ms\), layout nodes (\d+), glyphs (\d+)"
)


def parse_telemetry(combined: str, dims: tuple[int, int, float, float]) -> CaptureMetrics:
    p99_ms = None
    over_budget = None
    steady_frames = None
    m1 = P99_RE.search(combined)
    if m1:
        p99_ms = float(m1.group(1))
        over_budget = int(m1.group(2))
        steady_frames = int(m1.group(3))

    anim_frames = None
    rest_frames = None
    rest_p50_ms = None
    rest_p95_ms = None
    layout_nodes = None
    glyphs = None
    m2 = SUMMARY_RE.search(combined)
    if m2:
        anim_frames = int(m2.group(1))
        rest_frames = int(m2.group(2))
        rest_p50_ms = float(m2.group(3))
        rest_p95_ms = float(m2.group(4))
        layout_nodes = int(m2.group(5))
        glyphs = int(m2.group(6))

    return CaptureMetrics(
        width=dims[0],
        height=dims[1],
        median_luma=dims[2],
        luma_span=dims[3],
        p99_ms=p99_ms,
        over_budget=over_budget,
        steady_frames=steady_frames,
        anim_frames=anim_frames,
        rest_frames=rest_frames,
        rest_p50_ms=rest_p50_ms,
        rest_p95_ms=rest_p95_ms,
        layout_nodes=layout_nodes,
        glyphs=glyphs,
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
    frames: int,
    max_nodes: int,
    max_rest_p50_ms: float,
) -> tuple[bool, str, CaptureMetrics | None]:
    cmd = [str(binary), str(workspace), rel_file, "--"]
    cmd += ["--snap", str(out_png), "--chrome", "macos", "--size", "1440x900", "--frames", str(frames)]
    if script is not None:
        script_path = out_png.with_suffix(".json")
        script_path.write_text(json.dumps(script, indent=2), encoding="utf-8")
        cmd += ["--script", str(script_path)]

    env = os.environ.copy()
    # Keep XDG defaults separate from the explicit temporary Pica profile.
    # The desktop guard correctly refuses an override equal to a platform default.
    env["XDG_CONFIG_HOME"] = str(config_dir / "xdg")
    env["XDG_DATA_HOME"] = str(data_dir / "xdg")
    env["XDG_CACHE_HOME"] = str(cache_dir)
    env["PICA_CONFIG_DIR"] = str(config_dir / "pica")
    env["PICA_DATA_DIR"] = str(data_dir / out_png.stem)
    env["PICA_IPC_DIR"] = str(data_dir / "ipc")
    env.pop("PICA_ALLOW_USER_DATA", None)
    env["PICA_THEME"] = theme
    env["RUNE_PAINT_KEEP_STRICT"] = "1"

    try:
        proc = subprocess.run(cmd, env=env, capture_output=True, text=True, check=False, timeout=90)
    except subprocess.TimeoutExpired:
        return False, f"capture timed out for {rel_file}", None
    combined = (proc.stdout + "\n" + proc.stderr).strip()
    if proc.returncode != 0:
        return False, f"exit {proc.returncode}:\n{combined}", None
    if not out_png.exists() or out_png.stat().st_size == 0:
        return False, f"missing or empty PNG {out_png}:\n{combined}", None
    if not re.search(r"\b0 overlapping elements\b", combined):
        return False, f"traffic-light overlap check failed:\n{combined}", None
    if "the window draws none" not in combined:
        return False, f"at-rest idle redraw check failed:\n{combined}", None
    if "unkeyed sibling shift" in combined:
        return False, f"unkeyed sibling shift detected:\n{combined}", None
    if "replaced its root's key" in combined:
        return False, f"memo key replacement warning detected:\n{combined}", None

    png_ok, png_reason, dims = inspect_png(out_png, theme)
    metrics = parse_telemetry(combined, dims)
    if not png_ok:
        return False, f"PNG visual integrity check failed ({png_reason}):\n{combined}", metrics
    if metrics.rest_frames is None or metrics.layout_nodes is None or metrics.rest_p50_ms is None:
        return False, f"missing frame telemetry:\n{combined}", metrics
    if metrics.rest_frames == 0:
        return False, f"expected >= 1 at-rest frame, got 0:\n{combined}", metrics
    if metrics.layout_nodes > max_nodes:
        return (
            False,
            f"layout nodes {metrics.layout_nodes} exceeded budget {max_nodes}:\n{combined}",
            metrics,
        )
    if metrics.rest_p50_ms > max_rest_p50_ms:
        return (
            False,
            f"at-rest forced CPU p50 {metrics.rest_p50_ms:.2f}ms exceeded budget {max_rest_p50_ms:.2f}ms:\n{combined}",
            metrics,
        )
    return True, combined, metrics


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
    parser.add_argument(
        "--max-nodes",
        type=int,
        default=2500,
        help="Maximum allowed Taffy layout nodes per scenario (default: 2500)",
    )
    parser.add_argument(
        "--max-rest-p50-ms",
        type=float,
        default=60.0,
        help="Maximum allowed forced at-rest CPU p50 in ms (default: 60.0 for debug builds)",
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

    with tempfile.TemporaryDirectory(prefix="pica-visual-") as tmp:
        tmp_path = Path(tmp)
        out_dir = args.out_dir or (tmp_path / "snaps")
        out_dir.mkdir(parents=True, exist_ok=True)

        ws = tmp_path / "workspace"
        ws.mkdir()
        (ws / "showcase.md").write_text(SHOWCASE_MD, encoding="utf-8")
        (ws / "math-table-outline.md").write_text(MATH_TABLE_OUTLINE_MD, encoding="utf-8")
        (ws / "large-40k.md").write_text(build_large_40k_md(), encoding="utf-8")

        (ws / "observations.md").write_text(
            "# 青海湖水位观测\n\n| 日期 | 记录 |\n| --- | --- |\n"
            + "".join(f"| 第 {index} 天 | 水位记录 {index} |\n" for index in range(1, 400))
            + "| 第 400 天 | NEARSHORE |\n\n## 结尾\n",
            encoding="utf-8",
        )

        cfg_en = tmp_path / "cfg_en"
        cfg_zh = tmp_path / "cfg_zh"
        cfg_custom = tmp_path / "cfg_custom"
        write_settings(cfg_en, "en")
        write_settings(cfg_zh, "zh-CN")
        write_settings(cfg_custom, "zh-CN", extra_toml=CUSTOM_STYLES_TOML)
        data_dir = tmp_path / "data"
        cache_dir = tmp_path / "cache"

        scenarios = [
            ("01-showcase-dark-en.png", "showcase.md", cfg_en, "dark", None, 25),
            ("02-showcase-light-en.png", "showcase.md", cfg_en, "light", None, 25),
            (
                "03-palette-dark-zh.png",
                "showcase.md",
                cfg_zh,
                "dark",
                [
                    {"t": 0.12, "type": "key", "name": "p", "cmd": True, "ctrl": True, "shift": True},
                    {"t": 0.3, "type": "click", "key": "desk-all"},
                ],
                55,
            ),
            (
                "04-settings-plugins-light-zh.png",
                "showcase.md",
                cfg_zh,
                "light",
                [
                    {"t": 0.1, "type": "key", "name": ",", "cmd": True, "ctrl": True},
                    {"t": 0.25, "type": "click", "key": "settings-nav-plugins"},
                ],
                45,
            ),
            (
                "05-split-pane-dark-en.png",
                "showcase.md",
                cfg_en,
                "dark",
                [{"t": 0.12, "type": "key", "name": "\\", "cmd": True, "ctrl": True}],
                30,
            ),
            (
                "06-math-table-outline-dark-zh.png",
                "math-table-outline.md",
                cfg_zh,
                "dark",
                [{"t": 0.15, "type": "click", "key": "desk-outline"}],
                40,
            ),
            (
                "07-custom-syntax-styles-dark-zh.png",
                "math-table-outline.md",
                cfg_custom,
                "dark",
                None,
                40,
            ),
            (
                "08-large-40k-doc-dark-zh.png",
                "large-40k.md",
                cfg_zh,
                "dark",
                None,
                40,
            ),
            (
                "09-statistics-light-zh.png",
                "showcase.md",
                cfg_zh,
                "light",
                [{"t": 0.12, "type": "click", "key": "status-word-count"}],
                80,
            ),
            (
                "10-comment-dark-zh.png",
                "math-table-outline.md",
                cfg_zh,
                "dark",
                [{"t": 0.12, "type": "click", "key": "desk-comment"}],
                60,
            ),
            (
                "11-syntax-studio-dark-zh.png",
                "math-table-outline.md",
                cfg_zh,
                "dark",
                [
                    {"t": 0.12, "type": "key", "name": ",", "cmd": True, "ctrl": True},
                    {"t": 0.35, "type": "click", "key": "settings-nav-typography"},
                    {"t": 0.55, "type": "click", "key": "settings-open-syntax-studio-from-typography"},
                ],
                90,
            ),
            (
                "12-long-table-find-light-zh.png",
                "observations.md",
                cfg_zh,
                "light",
                [
                    {"t": 0.12, "type": "key", "name": "f", "cmd": True, "ctrl": True},
                    {"t": 0.3, "type": "type", "text": "NEARSHORE", "every": 0.04},
                ],
                110,
            ),
        ]

        failures = 0
        for name, rel_file, cfg, theme, script, frames in scenarios:
            ok, log, m = run_capture(
                args.bin,
                ws,
                rel_file,
                out_dir / name,
                script,
                cfg,
                data_dir,
                cache_dir,
                theme,
                frames,
                args.max_nodes,
                args.max_rest_p50_ms,
            )
            status = "ok  " if ok else "FAIL"
            if m is not None:
                nodes = "-" if m.layout_nodes is None else str(m.layout_nodes)
                glyphs = "-" if m.glyphs is None else str(m.glyphs)
                p50 = "-" if m.rest_p50_ms is None else f"{m.rest_p50_ms:.2f}ms"
                p99 = "-" if m.p99_ms is None else f"{m.p99_ms:.2f}ms"
                rest = "-" if m.rest_frames is None else str(m.rest_frames)
                print(
                    f"{status}  {name:<38} "
                    f"nodes={nodes:<5} glyphs={glyphs:<5} rest={rest:<3} "
                    f"rest_p50={p50:<8} p99={p99:<8} luma={m.median_luma:.0f}(span {m.luma_span:.0f})"
                )
            else:
                print(f"{status}  {name}")
            if not ok:
                failures += 1
                print(log, file=sys.stderr)

        if failures:
            print(f"{failures} visual/perf check(s) failed", file=sys.stderr)
            return 1
        print(
            f"ok    all {len(scenarios)} Pica visual, pixel-integrity & performance checks passed ({out_dir})"
        )
        return 0


if __name__ == "__main__":
    raise SystemExit(main())
