#!/usr/bin/env python3
"""Reproducible performance & memory benchmark suite for Pica vs. quiet-md (Issue #419).

Generates 5 fixed deterministic Markdown corpora (+ a 4-tab realistic workspace):
  1. 100k_plain.md            (~100k chars plain/structured Markdown)
  2. 1m_long.md               (~1M chars, 549 chapters — matches quiet-md's published scale)
  3. multi_table_math.md      (40 GFM tables + 120 LaTeX math formulas + 12 Mermaid diagrams)
  4. multi_image.md           (illustrated note referencing 6 synthetic 1920x1080 HD PNGs)
  5. album.md                 (80 distinct HD PNGs across 1,122 blocks)
  6. multi_tab_workspace      (4 normal illustrated notes opened together, then closed)

Runs each scenario in a fresh release process via `pica-ui --example perf_memory_bench`
plus `pica-editor --example memory_baseline` for Green CST byte metrics, and emits
structured JSON and/or a Markdown comparison report against quiet-md's published baseline.
"""

from __future__ import annotations

import argparse
import json
import os
import platform
import struct
import subprocess
import sys
import tempfile
import zlib
from pathlib import Path
from typing import Any


# Published quiet-md benchmark baseline on a 1M-character (549-chapter) Markdown document
# (source: https://github.com/s1dashu/quiet-md and Issue #419).
QUIET_MD_BASELINE: dict[str, Any] = {
    "corpus": "1M chars (549 chapters)",
    "engine": "Rust + GPUI (Zed framework)",
    "storage": "In-memory block tree (fdl_core)",
    "typing_p50_ms": 5.06,
    "typing_p95_ms": 5.78,
    "backspace_p50_ms": 4.99,
    "scroll_p50_ms": 2.08,
}


def make_synthetic_png(path: Path, width: int, height: int, seed: int) -> None:
    """Writes a valid deterministic RGBA PNG without external dependencies."""

    def chunk(kind: bytes, payload: bytes) -> bytes:
        crc = zlib.crc32(kind + payload) & 0xFFFFFFFF
        return struct.pack(">I", len(payload)) + kind + payload + struct.pack(">I", crc)

    r = (40 + seed * 37) % 256
    g = (90 + seed * 53) % 256
    b = (150 + seed * 29) % 256
    band_a = b"\x00" + bytes((r, g, b, 255)) * width
    band_b = b"\x00" + bytes(((r + 40) % 256, (g + 25) % 256, (b + 15) % 256, 255)) * width
    # Build alternating horizontal bands so zlib compresses fast while decoding to full RGBA.
    rows = bytearray()
    for y in range(height):
        rows.extend(band_a if (y // 64) % 2 == 0 else band_b)

    ihdr = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    idat = zlib.compress(bytes(rows), level=1)
    png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", idat) + chunk(b"IEND", b"")
    path.write_bytes(png)


def build_100k_plain() -> str:
    """Generates a deterministic ~100,000-character structured Markdown document."""
    parts = ["# 10 万字结构化 Markdown 基准语料\n\n"]
    section_body = (
        "本段用于模拟真实长篇技术写作与知识库整理场景，包含常规中英文混排、**强调粗体**、"
        "`inline_code()` 与列表结构。在持续输入、退格和快速滚动过程中，编辑器必须只重排当前"
        "可视窗口内的行，避免对整篇文档重新分词或重新布局。Incremental CST reparsing keeps "
        "every untouched top-level block shared by reference while preserving lossless bytes.\n\n"
    )
    for ch in range(1, 101):
        parts.append(f"## 第 {ch} 章 增量渲染与虚拟滚动实践\n\n")
        for p in range(4):
            parts.append(f"第 {ch}.{p + 1} 节：{section_body}")
        parts.append(
            "- 保持单一 CoW `Rope` 作为唯一文本真源\n"
            "- 仅挂载可视区域内块节点，复杂度严格保持 $O(V)$\n"
            "- 关闭标签后及时释放不可见位图与解析缓存\n\n"
        )
    return "".join(parts)


def build_1m_long() -> str:
    """Generates a deterministic ~1,000,000-character, 549-chapter Markdown document."""
    parts = ["# 100 万字长文档性能与内存基准（549 章，对齐 quiet-md 规模）\n\n"]
    para_a = (
        "在百万字规模的长篇小说或大型技术书稿中，编辑器面临两个核心挑战：其一是单次按键插入"
        "或退格不能触发全量语法树重建与全文文本整形，其二是语法树与派生索引的内存占用必须与"
        "原文长度成严格受控的线性比例。Pica 通过单一 Copy-on-Write `Rope`、紧凑 varint "
        "编码的无损 `pica-markdown` Green/Red CST 以及 `El::virtual_rows` 虚拟滚动同时满足"
        "无损 Markdown 编辑与原生帧率目标。Paragraph content continues with steady prose so "
        "every chapter reaches realistic book density without pathological single-block walls.\n\n"
    )
    para_b = (
        "第二段补充讨论跨窗格状态同步与惰性高度树：当 Rune UI 接管虚拟行高测量时，核心会话层"
        "不再为每个窗格预构建未使用的 `HeightSumTree`，从而消除百万字文档打开和每次按键上的"
        "冗余 `Rope` 行号查询与内存分配。与此同时，历史快照、数学公式光栅缓存、本地图片解码"
        "与异步 Mermaid 渲染结果全部纳入统一进程级 160 MiB 内存预算，按 LRU 自动淘汰不可见"
        "条目并在关闭全部标签后主动释放，确保长时间写作或连续切换文档后物理内存保持收敛。\n\n"
    )
    for ch in range(1, 550):
        parts.append(f"## 第 {ch} 章 长篇写作与系统架构记录\n\n")
        for p in range(4):
            parts.append(f"（{ch}-{p + 1}）{para_a}")
        parts.append(f"（{ch}-5）{para_b}")
        parts.append(f"（{ch}-6）{para_b}")
        if ch % 10 == 0:
            parts.append(f"> 第 {ch} 章摘录：无损文本真源与低延迟交互可以兼得。\n\n")
    return "".join(parts)


def build_multi_table_math_mermaid() -> str:
    """Generates a rich document with 40 GFM tables, 120 math formulas, and 12 Mermaid diagrams."""
    parts = [
        "---\n",
        "title: 多表格、公式与 Mermaid 综合基准\n",
        "tags: [benchmark, math, mermaid, table]\n",
        "---\n\n",
        "# 多表格、数学公式与 Mermaid 图表压力测试\n\n",
    ]
    mermaid_templates = [
        (
            "```mermaid\nflowchart TD\n"
            "  A{i}[输入编辑] --> B{i}[Rope CoW]\n"
            "  B{i} --> C{i}[增量 CST]\n"
            "  C{i} --> D{i}[DisplayMap]\n"
            "  D{i} --> E{i}[虚拟滚动渲染]\n"
            "  C{i} --> F{i}[异步诊断]\n"
            "```\n\n"
        ),
        (
            "```mermaid\nsequenceDiagram\n"
            "  participant UI as Rune UI\n"
            "  participant Worker as Async Worker\n"
            "  participant Cache as Memory Budget\n"
            "  UI->>Worker: Dispatch Diagram {i}\n"
            "  Worker->>Cache: Store Raster + Cost\n"
            "  Cache-->>UI: Wake & Commit\n"
            "```\n\n"
        ),
        (
            "```mermaid\nstateDiagram-v2\n"
            "  [*] --> Pending_{i}\n"
            "  Pending_{i} --> Rendering_{i}\n"
            "  Rendering_{i} --> Ready_{i}\n"
            "  Ready_{i} --> Evicted_{i}\n"
            "  Evicted_{i} --> [*]\n"
            "```\n\n"
        ),
    ]
    for sec in range(1, 41):
        parts.append(
            f"## 第 {sec} 节 谱分析与算子表 $\\lambda_{{{sec}}} = \\frac{{{sec}}}{{{sec + 1}}}$\n\n"
        )
        parts.append(
            f"行内公式 $\\sum_{{k=1}}^{{{sec}}} k^2 = \\frac{{{sec}({sec}+1)(2\\cdot{sec}+1)}}{{6}}$ "
            f"与归一化积分 $\\int_0^1 x^{{{sec}}}\\,dx = \\frac{{1}}{{{sec + 1}}}$ 均由共享系统字体"
            "解析器在后台线程直接光栅化。\n\n"
        )
        parts.append(
            f"| 指标 {sec} | 复杂度 | 数学形式 | 状态 |\n"
            "| :--- | :---: | :---: | ---: |\n"
            f"| 增量解析 | $O(\\log N)$ | $T(n) = \\log_2({sec}n)$ | 达标 |\n"
            f"| 虚拟滚动 | $O(V)$ | $V \\ll N$ | 达标 |\n"
            f"| 缓存预算 | $O(1)$ | $\\sum B_i \\le 160\\,\\text{{MiB}}$ | 达标 |\n\n"
        )
        if sec % 2 == 0:
            parts.append(
                f"$$\n\\mathcal{{F}}_{{{sec}}}(\\omega) = \\int_{{-\\infty}}^{{\\infty}} "
                f"f_{{{sec}}}(t)\\,e^{{-i\\omega t}}\\,dt\n$$\n\n"
            )
        if sec <= 12:
            parts.append(mermaid_templates[(sec - 1) % len(mermaid_templates)].format(i=sec))
    return "".join(parts)


def build_multi_image(assets_dir: Path) -> str:
    """Generates 6 deterministic 1920x1080 HD PNGs and a note embedding all of them."""
    assets_dir.mkdir(parents=True, exist_ok=True)
    parts = ["# 多张高清图片图文笔记基准\n\n"]
    for idx in range(1, 7):
        img_name = f"hd_sample_{idx}.png"
        make_synthetic_png(assets_dir / img_name, 1920, 1080, seed=idx)
        parts.append(f"## 配图 {idx}：1920×1080 高清位图预览\n\n")
        parts.append(
            f"第 {idx} 段文字说明图片按列宽降采样解码并纳入全局 160 MiB `RichIslandMemoryBudget` "
            "统一管理，避免多图笔记或切换标签后持续滞留物理内存。\n\n"
        )
        parts.append(f"![高清测试图 {idx}](assets/{img_name})\n\n")
    return "".join(parts)


def build_normal_illustrated_note(index: int, *, sections: int = 10, image: int | None = None) -> str:
    """Generates a realistic ~8k-char illustrated note for the multi-tab workspace test."""
    img_idx = image if image is not None else ((index - 1) % 6) + 1
    body = [
        f"# 常规图文笔记 #{index}\n\n",
        f"这是常规工作区第 {index} 篇笔记，包含标题、正文、代码、表格、行内公式 $E_{index} = mc^2$ 与配图。\n\n",
        f"![工作区配图 {index}](assets/hd_sample_{img_idx}.png)\n\n",
    ]
    for sec in range(1, sections + 1):
        body.append(f"## 小节 {index}.{sec}\n\n")
        body.append(
            "常规图文笔记模拟日常知识库使用：打开 3–5 篇笔记并在标签间切换，验证物理内存"
            "（RSS）稳定在预算范围内，且全部关闭后内存及时回落。\n\n"
        )
        if sec % 3 == 0:
            body.append(
                "| 字段 | 示例 | 备注 |\n| --- | --- | --- |\n"
                f"| 笔记 | #{index} | 正常大小 |\n| 公式 | $x^2 + y^2 = r^2$ | 共享字体 |\n\n"
            )
    return "".join(body)


def build_album(assets_dir: Path) -> str:
    """Stress virtualized image loading with distinct files beyond the decoded cache budget."""
    assets_dir.mkdir(parents=True, exist_ok=True)
    parts = ["# 实验记录\n\n"]
    for index in range(1, 81):
        make_synthetic_png(assets_dir / f"hd_sample_{index}.png", 1920, 1080, seed=index)
        parts.append(build_normal_illustrated_note(index, sections=2, image=index))
    return "".join(parts)


def fmt_mib(byte_val: int | None) -> str:
    if byte_val is None:
        return "N/A"
    return f"{byte_val / (1024 * 1024):.1f} MiB"


def fmt_kib_or_mib(byte_val: int | None) -> str:
    if byte_val is None:
        return "N/A"
    if abs(byte_val) < 1024 * 1024:
        return f"{byte_val / 1024:.1f} KiB"
    return f"{byte_val / (1024 * 1024):.1f} MiB"


def fmt_delta_ms(cur: float | None, base: float | None) -> str:
    if cur is None or base is None:
        return "N/A"
    diff = cur - base
    if base == 0:
        return f"{cur:.2f} ms (base 0)"
    pct = (diff / base) * 100.0
    return f"{cur:.2f} ms ({diff:+.2f} ms, {pct:+.1f}%)"


def fmt_delta_mib(cur: int | None, base: int | None) -> str:
    if cur is None or base is None:
        return "N/A"
    diff_mib = (cur - base) / (1024 * 1024)
    if base == 0:
        return f"{fmt_mib(cur)} ({diff_mib:+.1f} MiB)"
    pct = ((cur - base) / base) * 100.0
    return f"{fmt_mib(cur)} ({diff_mib:+.1f} MiB, {pct:+.1f}%)"


def _fmt_p50_p95_p99(summary: dict[str, Any] | None) -> str:
    if not summary:
        return "N/A"
    p99 = summary.get("p99_ms")
    p99_s = f"{p99:.2f}" if p99 is not None else "N/A"
    return f"{summary['p50_ms']:.2f} / {summary['p95_ms']:.2f} / {p99_s} ms"


def build_markdown_summary(data: dict[str, Any]) -> str:
    """Renders a concise Markdown summary table of all measured scenarios."""
    lines = [
        "### Pica 实测结果摘要（Release Headless Runtime）",
        "",
        f"- 平台：`{data['environment']['platform']}` / `{data['environment']['machine']}`",
        f"- Git Commit：`{data['environment']['git_commit']}`",
        "",
        "| 语料 / 场景 | 字符数 | CST (B/char) | 冷启动 | 打开+首帧 | 输入 P50/P95/P99 | 退格 P50/P95/P99 | 滚动 P50/P95/P99 | 切标签 P50/P95/P99 | 峰值 RSS | 峰值 Footprint | 关闭后 Footprint | Rest 后 Footprint |",
        "| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |",
    ]
    for name, item in data["scenarios"].items():
        lines.append(
            f"| `{name}` | {item['source_chars']:,} | {item['green_bytes_per_char']:.2f} "
            f"| {item['cold_start_ms']:.1f} ms | {item['open_and_first_frame_ms']:.1f} ms "
            f"| {_fmt_p50_p95_p99(item.get('typing'))} "
            f"| {_fmt_p50_p95_p99(item.get('backspace'))} "
            f"| {_fmt_p50_p95_p99(item.get('scroll'))} "
            f"| {_fmt_p50_p95_p99(item.get('tab_switch'))} "
            f"| {fmt_mib(item.get('peak_rss_bytes'))} "
            f"| {fmt_mib(item.get('peak_footprint_bytes'))} "
            f"| {fmt_mib(item.get('after_close_footprint_bytes'))} "
            f"| {fmt_mib(item.get('after_rest_footprint_bytes'))} |"
        )
    if data.get("sync_panel_startup"):
        sp = data["sync_panel_startup"]
        lines.extend(
            [
                "",
                f"### `SyncPanelState` 启动惰性加载基准（{sp['files']:,} 文件 × {sp['snapshots']} 快照）",
                "",
                "| 阶段 | 耗时 | 快照数量 | 摘要堆内存 | Footprint | RSS |",
                "| --- | ---: | ---: | ---: | ---: | ---: |",
                f"| 启动（面板关闭） | {sp['startup_ms']:.1f} ms | {sp['startup_snapshot_count']} | {fmt_kib_or_mib(sp['startup_snapshot_bytes'])} | {fmt_mib(sp.get('startup_footprint_bytes'))} | {fmt_mib(sp.get('startup_rss_bytes'))} |",
                f"| 打开备份设置 | {sp['panel_open_ms']:.1f} ms | {sp['after_open_snapshot_count']} | {fmt_kib_or_mib(sp['after_open_snapshot_bytes'])} | {fmt_mib(sp.get('after_open_footprint_bytes'))} | {fmt_mib(sp.get('after_open_rss_bytes'))} |",
                f"| 关闭并 Trim | — | {sp['after_close_trim_count']} | {fmt_kib_or_mib(sp['after_close_trim_bytes'])} | {fmt_mib(sp.get('after_close_footprint_bytes'))} | — |",
            ]
        )
    if data.get("sync_baseline"):
        sb = data["sync_baseline"]
        lines.extend(
            [
                "",
                f"### `pica-sync` 引擎基准（{sb['files']:,} 文件 × {sb['snapshots']} 快照）",
                "",
                "| 操作 | 耗时 | Δ Footprint | 驻留堆估算 | 峰值 Footprint | 计数 |",
                "| --- | ---: | ---: | ---: | ---: | ---: |",
            ]
        )
        for op in (
            "count_snapshots",
            "list_snapshot_summaries",
            "list_snapshots",
            "latest_snapshot",
            "plan_backup_unchanged",
            "backup_incremental_1_file",
            "plan_sync_clean",
            "plan_garbage_collect",
        ):
            sample = sb.get(op)
            if not sample:
                continue
            delta = sample.get("delta_footprint_bytes")
            delta_s = fmt_kib_or_mib(delta) if delta is not None else "N/A"
            lines.append(
                f"| `{op}` | {sample['elapsed_ms']:.2f} ms | {delta_s} "
                f"| {fmt_kib_or_mib(sample.get('retained_heap_estimate_bytes'))} "
                f"| {fmt_mib(sample.get('peak_footprint_bytes'))} | {sample['count']:,} |"
            )
    q = data["quiet_md_baseline"]
    one_m = data["scenarios"].get("1m_long")
    if one_m:
        lines.extend(
            [
                "",
                "### 100 万字长文档（549 章）对比：Pica vs. quiet-md",
                "",
                "| 指标 | quiet-md（公开基线） | Pica（本次实测） |",
                "| --- | ---: | ---: |",
                f"| 连续输入 P50 | {q['typing_p50_ms']:.2f} ms | **{one_m['typing']['p50_ms']:.2f} ms** |",
                f"| 连续输入 P95 | {q['typing_p95_ms']:.2f} ms | **{one_m['typing']['p95_ms']:.2f} ms** |",
                f"| 连续退格 P50 | {q['backspace_p50_ms']:.2f} ms | **{one_m['backspace']['p50_ms']:.2f} ms** |",
                f"| 快速滚动 P50 | {q['scroll_p50_ms']:.2f} ms | **{one_m['scroll']['p50_ms']:.2f} ms** |",
            ]
        )
    if data.get("cst_baseline"):
        lines.extend(
            [
                "",
                "### `pica-markdown` Green CST 语料内存（`memory_baseline`）",
                "",
                "| 语料 | 源字节 | Green CST 字节 | B/source-byte | 解析耗时 |",
                "| --- | ---: | ---: | ---: | ---: |",
            ]
        )
        for row in data["cst_baseline"]:
            lines.append(
                f"| `{row['corpus']}` | {row['source_bytes']:,} | {row['green_bytes']:,} "
                f"| **{row['green_bytes_per_source_byte']:.2f}** | {row['elapsed_ms']:.1f} ms |"
            )
    return "\n".join(lines) + "\n"


def build_comparison_markdown(current: dict[str, Any], baseline: dict[str, Any]) -> str:
    """Renders a delta comparison table between `current` and a saved `baseline` JSON report."""
    lines = [
        "### 基准对比（Current vs Baseline）",
        "",
        "| 场景 | 输入 P50 | 退格 P50 | 滚动 P50 | 峰值 RSS | 峰值 Footprint | 关闭后 Footprint |",
        "| --- | ---: | ---: | ---: | ---: | ---: | ---: |",
    ]
    cur_scenarios = current.get("scenarios", {})
    base_scenarios = baseline.get("scenarios", {})
    for name in sorted(set(cur_scenarios) & set(base_scenarios)):
        c = cur_scenarios[name]
        b = base_scenarios[name]
        lines.append(
            f"| `{name}` "
            f"| {fmt_delta_ms(c.get('typing', {}).get('p50_ms'), b.get('typing', {}).get('p50_ms'))} "
            f"| {fmt_delta_ms(c.get('backspace', {}).get('p50_ms'), b.get('backspace', {}).get('p50_ms'))} "
            f"| {fmt_delta_ms(c.get('scroll', {}).get('p50_ms'), b.get('scroll', {}).get('p50_ms'))} "
            f"| {fmt_delta_mib(c.get('peak_rss_bytes'), b.get('peak_rss_bytes'))} "
            f"| {fmt_delta_mib(c.get('peak_footprint_bytes'), b.get('peak_footprint_bytes'))} "
            f"| {fmt_delta_mib(c.get('after_close_footprint_bytes'), b.get('after_close_footprint_bytes'))} |"
        )
    cur_sync = current.get("sync_baseline") or {}
    base_sync = baseline.get("sync_baseline") or {}
    common_ops = [
        op
        for op in (
            "count_snapshots",
            "list_snapshot_summaries",
            "list_snapshots",
            "latest_snapshot",
            "plan_backup_unchanged",
            "backup_incremental_1_file",
            "plan_sync_clean",
            "plan_garbage_collect",
        )
        if op in cur_sync and op in base_sync
    ]
    if common_ops:
        lines.extend(
            [
                "",
                "| `pica-sync` 操作 | 耗时 Δ | 驻留堆 Δ |",
                "| --- | ---: | ---: |",
            ]
        )
        for op in common_ops:
            cs, bs = cur_sync[op], base_sync[op]
            lines.append(
                f"| `{op}` | {fmt_delta_ms(cs.get('elapsed_ms'), bs.get('elapsed_ms'))} "
                f"| {fmt_delta_mib(cs.get('retained_heap_estimate_bytes'), bs.get('retained_heap_estimate_bytes'))} |"
            )
    cur_cst = {r["corpus"]: r for r in current.get("cst_baseline") or []}
    base_cst = {r["corpus"]: r for r in baseline.get("cst_baseline") or []}
    common_cst = sorted(set(cur_cst) & set(base_cst))
    if common_cst:
        lines.extend(
            [
                "",
                "| CST 语料 | Green Bytes Δ | 解析耗时 Δ |",
                "| --- | ---: | ---: |",
            ]
        )
        for corpus in common_cst:
            cc, bc = cur_cst[corpus], base_cst[corpus]
            lines.append(
                f"| `{corpus}` | {fmt_delta_mib(cc.get('green_bytes'), bc.get('green_bytes'))} "
                f"| {fmt_delta_ms(cc.get('elapsed_ms'), bc.get('elapsed_ms'))} |"
            )
    return "\n".join(lines) + "\n"


def run_cmd(cmd: list[str], env: dict[str, str]) -> str:
    proc = subprocess.run(cmd, env=env, capture_output=True, text=True)
    if proc.returncode != 0:
        sys.stderr.write(proc.stderr)
        raise subprocess.CalledProcessError(proc.returncode, cmd, proc.stdout, proc.stderr)
    return proc.stdout


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--close-wait",
        type=int,
        default=2,
        help="seconds to wait after closing all tabs before sampling post-close RSS (default: 2; use 10 for full acceptance)",
    )
    parser.add_argument(
        "--skip-build",
        action="store_true",
        help="reuse already-built release binaries in CARGO_TARGET_DIR",
    )
    parser.add_argument(
        "--scenarios",
        type=str,
        default=None,
        help="comma-separated subset of scenarios to run (e.g. 100k_plain,multi_tab_4_notes)",
    )
    parser.add_argument(
        "--sync-files",
        type=int,
        default=10_000,
        help="workspace file count for sync_memory_bench and sync_panel_startup (default: 10000)",
    )
    parser.add_argument(
        "--sync-snapshots",
        type=int,
        default=15,
        help="snapshot count for sync_memory_bench and sync_panel_startup (default: 15)",
    )
    parser.add_argument(
        "--compare",
        type=Path,
        default=None,
        help="compare results against a previously saved JSON baseline file",
    )
    parser.add_argument(
        "--json",
        type=Path,
        default=None,
        help="write full JSON results to this file",
    )
    parser.add_argument(
        "--markdown",
        type=Path,
        default=None,
        help="write Markdown summary tables to this file",
    )
    args = parser.parse_args()

    selected = (
        {s.strip() for s in args.scenarios.split(",") if s.strip()}
        if args.scenarios
        else None
    )

    repo_root = Path(__file__).resolve().parent.parent
    env = dict(os.environ)
    if sys.platform == "darwin" and env.get("SDKROOT", "").startswith(
        "/Library/Developer/CommandLineTools"
    ):
        env.pop("SDKROOT", None)
    target_dir = Path(env.get("CARGO_TARGET_DIR", str(repo_root / "target")))

    if not args.skip_build:
        print("[bench] Building release benchmark binaries...", file=sys.stderr)
        subprocess.run(
            [
                "cargo",
                "build",
                "--manifest-path",
                str(repo_root / "Cargo.toml"),
                "--release",
                "--locked",
                "-p",
                "pica-ui",
                "--example",
                "perf_memory_bench",
                "-p",
                "pica-editor",
                "--example",
                "memory_baseline",
                "-p",
                "pica-sync",
                "--example",
                "sync_memory_bench",
            ],
            env=env,
            check=True,
        )

    ui_bench_bin = target_dir / "release" / "examples" / "perf_memory_bench"
    cst_bench_bin = target_dir / "release" / "examples" / "memory_baseline"
    sync_bench_bin = target_dir / "release" / "examples" / "sync_memory_bench"

    git_commit = (
        subprocess.check_output(["git", "-C", str(repo_root), "rev-parse", "--short", "HEAD"], text=True)
        .strip()
    )

    with tempfile.TemporaryDirectory(prefix="pica-issue-419-bench-") as tmp:
        ws = Path(tmp) / "workspace"
        ws.mkdir()
        (ws / "100k_plain.md").write_text(build_100k_plain(), encoding="utf-8")
        (ws / "1m_long.md").write_text(build_1m_long(), encoding="utf-8")
        (ws / "multi_table_math.md").write_text(build_multi_table_math_mermaid(), encoding="utf-8")
        (ws / "multi_image.md").write_text(build_multi_image(ws / "assets"), encoding="utf-8")
        for idx in range(1, 5):
            (ws / f"note_{idx}.md").write_text(build_normal_illustrated_note(idx), encoding="utf-8")

        scenarios_spec: list[tuple[str, list[str]]] = [
            ("100k_plain", ["100k_plain.md"]),
            ("1m_long", ["1m_long.md"]),
            ("multi_table_math", ["multi_table_math.md"]),
            ("multi_image", ["multi_image.md"]),
            ("multi_tab_4_notes", ["note_1.md", "note_2.md", "note_3.md", "note_4.md"]),
        ]

        scenarios: dict[str, Any] = {}

        def run_scenario(label: str, files: list[str]) -> None:
            if selected is not None and label not in selected:
                return
            print(f"[bench] Running scenario '{label}' ({', '.join(files)})...", file=sys.stderr)
            out = run_cmd(
                [str(ui_bench_bin), str(ws), "--close-wait", str(args.close_wait), *files],
                env=env,
            )
            scenarios[label] = json.loads(out.strip().splitlines()[-1])

        for label, files in scenarios_spec:
            run_scenario(label, files)

        if selected is None or "album" in selected:
            (ws / "album.md").write_text(build_album(ws / "assets"), encoding="utf-8")
            run_scenario("album", ["album.md"])

        sync_panel_startup: dict[str, Any] | None = None
        if selected is None or "sync_panel_startup" in selected:
            sync_ws = Path(tmp) / "sync_startup"
            sync_ws.mkdir()
            print(
                f"[bench] Running sync_panel_startup ({args.sync_files} files x {args.sync_snapshots} snapshots)...",
                file=sys.stderr,
            )
            out = run_cmd(
                [
                    str(ui_bench_bin),
                    "--sync-startup",
                    str(sync_ws),
                    "--files",
                    str(args.sync_files),
                    "--snapshots",
                    str(args.sync_snapshots),
                ],
                env=env,
            )
            sync_panel_startup = json.loads(out.strip().splitlines()[-1])

        sync_baseline: dict[str, Any] | None = None
        if selected is None or "sync_baseline" in selected:
            print(
                f"[bench] Running pica-sync sync_memory_bench ({args.sync_files} files x {args.sync_snapshots} snapshots)...",
                file=sys.stderr,
            )
            out = run_cmd(
                [
                    str(sync_bench_bin),
                    "--files",
                    str(args.sync_files),
                    "--snapshots",
                    str(args.sync_snapshots),
                ],
                env=env,
            )
            sync_baseline = json.loads(out.strip().splitlines()[-1])

        cst_rows: list[dict[str, Any]] = []
        if selected is None or "cst_baseline" in selected:
            for corpus in ("rich_10_mib", "500_tables", "dense_cjk_emoji", "single_block_edits"):
                print(f"[bench] Running CST memory_baseline '{corpus}'...", file=sys.stderr)
                out = run_cmd([str(cst_bench_bin), "one", corpus], env=env)
                for line in out.strip().splitlines():
                    row = json.loads(line)
                    if row.get("phase") == "parse":
                        cst_rows.append(row)
                        break

    payload: dict[str, Any] = {
        "schema": 2,
        "issue": 592,
        "environment": {
            "platform": platform.platform(),
            "machine": platform.machine(),
            "python": platform.python_version(),
            "git_commit": git_commit,
            "close_wait_secs": args.close_wait,
        },
        "quiet_md_baseline": QUIET_MD_BASELINE,
        "scenarios": scenarios,
        "sync_panel_startup": sync_panel_startup,
        "sync_baseline": sync_baseline,
        "cst_baseline": cst_rows,
    }

    md = build_markdown_summary(payload)
    if args.compare:
        baseline = json.loads(args.compare.read_text(encoding="utf-8"))
        md = md + "\n" + build_comparison_markdown(payload, baseline)
    if args.json:
        args.json.write_text(json.dumps(payload, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    if args.markdown:
        args.markdown.write_text(md, encoding="utf-8")

    print(md)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
