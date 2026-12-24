#!/usr/bin/env python3
"""Cross-platform live desktop memory profiler & isolated launch benchmark for Pica.

Modes:
  --attach   Inspect an already-running `pica-desktop` via `pica status --json`
             (plus optional macOS `footprint`/`vmmap` breakdown with `--os-detail`).
  --launch   Spawn a fresh isolated `pica-desktop` in a temporary workspace, sample
             cold-start latency and memory attribution, optionally seed backups,
             and cleanly quit only the spawned PID via `ui_quit`.
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Any


def _fmt_size(byte_val: int | None) -> str:
    if byte_val is None:
        return "N/A"
    if abs(byte_val) < 1024 * 1024:
        return f"{byte_val / 1024:.1f} KiB"
    return f"{byte_val / (1024 * 1024):.1f} MiB"


def compute_memory_attribution(status: dict[str, Any]) -> dict[str, Any]:
    """Computes attributed vs unattributed resident memory from `pica status --json`."""
    mem = status.get("memory") or {}
    footprint = mem.get("physical_footprint_bytes")
    peak_footprint = mem.get("peak_physical_footprint_bytes")
    rss = mem.get("rss_bytes")
    anon_rss = mem.get("anonymous_resident_bytes")
    history_bytes = int(mem.get("history_ui_body_bytes") or 0)
    island_bytes = int(mem.get("rich_island_cache_bytes") or 0)
    island_limit = mem.get("rich_island_limit_bytes")
    island_breakdown = mem.get("rich_island_breakdown") or {}
    sync_count = int(mem.get("sync_panel_snapshots_count") or 0)
    sync_bytes = int(mem.get("sync_panel_snapshots_bytes") or 0)
    open_docs_bytes = int(mem.get("open_documents_bytes") or 0)
    gpu_stats = mem.get("rune_image_gpu") or {}
    gauges = mem.get("procwatch_gauges") or {}

    known_pica_bytes = history_bytes + island_bytes + sync_bytes + open_docs_bytes
    unattributed_bytes = (
        max(0, int(footprint) - known_pica_bytes) if footprint is not None else None
    )

    return {
        "pid": status.get("pid"),
        "uptime_secs": status.get("uptime_secs"),
        "workspace": status.get("workspace"),
        "cached_documents": status.get("cached_documents"),
        "rss_bytes": rss,
        "anonymous_resident_bytes": anon_rss,
        "physical_footprint_bytes": footprint,
        "peak_physical_footprint_bytes": peak_footprint,
        "history_ui_body_bytes": history_bytes,
        "rich_island_cache_bytes": island_bytes,
        "rich_island_limit_bytes": island_limit,
        "rich_island_breakdown": island_breakdown,
        "sync_panel_snapshots_count": sync_count,
        "sync_panel_snapshots_bytes": sync_bytes,
        "open_documents_bytes": open_docs_bytes,
        "known_pica_bytes": known_pica_bytes,
        "unattributed_bytes": unattributed_bytes,
        "rune_image_gpu": gpu_stats,
        "procwatch_gauges": gauges,
    }


def format_attribution_markdown(report: dict[str, Any]) -> str:
    """Formats a desktop memory attribution report as a Markdown table."""
    attr = report.get("attribution", report)
    lines = [
        "### Pica 桌面端内存归因报告",
        "",
        f"- PID：`{attr.get('pid')}` · 运行时长：`{attr.get('uptime_secs')}` s · 缓存文档：`{attr.get('cached_documents')}`",
    ]
    if report.get("cold_start_ms") is not None:
        lines.append(f"- 冷启动到就绪：`{report['cold_start_ms']:.1f} ms`")
    lines.extend(
        [
            "",
            "| 指标 | 占用 |",
            "| --- | ---: |",
            f"| Physical Footprint | {_fmt_size(attr.get('physical_footprint_bytes'))} |",
            f"| Peak Physical Footprint | {_fmt_size(attr.get('peak_physical_footprint_bytes'))} |",
            f"| RSS | {_fmt_size(attr.get('rss_bytes'))} |",
            f"| Anonymous RSS | {_fmt_size(attr.get('anonymous_resident_bytes'))} |",
            f"| Rich Islands 总计 | {_fmt_size(attr.get('rich_island_cache_bytes'))} |",
            f"| Sync Panel 快照摘要（{attr.get('sync_panel_snapshots_count', 0)} 个） | {_fmt_size(attr.get('sync_panel_snapshots_bytes'))} |",
            f"| 历史记录 UI 正文 | {_fmt_size(attr.get('history_ui_body_bytes'))} |",
            f"| 已打开文档 Rope + Green CST | {_fmt_size(attr.get('open_documents_bytes'))} |",
            f"| 已知 Pica 子系统合计 | {_fmt_size(attr.get('known_pica_bytes'))} |",
            f"| 未归因（Rune / 系统字体 / GPU / 分配器等） | {_fmt_size(attr.get('unattributed_bytes'))} |",
        ]
    )
    breakdown = attr.get("rich_island_breakdown") or {}
    if breakdown:
        lines.extend(
            [
                "",
                "| Rich Island 子系统 | 占用 |",
                "| --- | ---: |",
                f"| Media | {_fmt_size(breakdown.get('media_bytes'))} |",
                f"| Math | {_fmt_size(breakdown.get('math_bytes'))} |",
                f"| Mermaid | {_fmt_size(breakdown.get('mermaid_bytes'))} |",
                f"| PDF | {_fmt_size(breakdown.get('pdf_bytes'))} |",
                f"| Highlight | {_fmt_size(breakdown.get('highlight_bytes'))} |",
            ]
        )
    gpu = attr.get("rune_image_gpu") or {}
    if gpu:
        lines.extend(
            [
                "",
                f"- Rune Image GPU：resident={_fmt_size(gpu.get('resident_bytes'))}, "
                f"volatile={_fmt_size(gpu.get('volatile_bytes'))}, "
                f"tail={_fmt_size(gpu.get('tail_bytes'))}, "
                f"textures={gpu.get('textures', 0)}",
            ]
        )
    return "\n".join(lines) + "\n"


def _fmt_delta_bytes(cur: int | None, base: int | None) -> str:
    if cur is None or base is None:
        return "N/A"
    diff = cur - base
    if base == 0:
        return f"{_fmt_size(cur)} ({diff / (1024 * 1024):+.1f} MiB)"
    pct = (diff / base) * 100.0
    return f"{_fmt_size(cur)} ({diff / (1024 * 1024):+.1f} MiB, {pct:+.1f}%)"


def compare_desktop_reports(current: dict[str, Any], baseline: dict[str, Any]) -> str:
    """Formats a delta table comparing two desktop attribution reports."""
    cur_a = current.get("attribution", current)
    base_a = baseline.get("attribution", baseline)
    lines = [
        "### 桌面端内存对比（Current vs Baseline）",
        "",
        "| 指标 | 当前值（变化） |",
        "| --- | ---: |",
        f"| Physical Footprint | {_fmt_delta_bytes(cur_a.get('physical_footprint_bytes'), base_a.get('physical_footprint_bytes'))} |",
        f"| Peak Footprint | {_fmt_delta_bytes(cur_a.get('peak_physical_footprint_bytes'), base_a.get('peak_physical_footprint_bytes'))} |",
        f"| RSS | {_fmt_delta_bytes(cur_a.get('rss_bytes'), base_a.get('rss_bytes'))} |",
        f"| Sync Panel 快照摘要 | {_fmt_delta_bytes(cur_a.get('sync_panel_snapshots_bytes'), base_a.get('sync_panel_snapshots_bytes'))} |",
        f"| Rich Islands | {_fmt_delta_bytes(cur_a.get('rich_island_cache_bytes'), base_a.get('rich_island_cache_bytes'))} |",
        f"| 未归因内存 | {_fmt_delta_bytes(cur_a.get('unattributed_bytes'), base_a.get('unattributed_bytes'))} |",
    ]
    return "\n".join(lines) + "\n"


def _default_pica_bin() -> str:
    repo_root = Path(__file__).resolve().parent.parent
    local_rel = repo_root / "target" / "release" / "pica-desktop"
    if local_rel.is_file():
        return str(local_rel)
    mac_app = Path("/Applications/Pica.app/Contents/MacOS/pica")
    if sys.platform == "darwin" and mac_app.is_file():
        return str(mac_app)
    return "pica"


def _cli_prefix(pica_bin: str) -> list[str]:
    stem = Path(pica_bin).stem.lower()
    if stem == "pica-desktop":
        return [pica_bin, "--cli"]
    return [pica_bin]


def build_launch_cmd(
    desktop_bin: str, ipc_dir: Path, workspace: Path, *, background: bool = False
) -> list[str]:
    """Builds an isolated `pica-desktop` launch command using `--ipc-dir` and positional workspace."""
    cmd = [desktop_bin]
    if background:
        cmd.append("--background")
    cmd.extend(["--ipc-dir", str(ipc_dir), str(workspace)])
    return cmd


def _default_desktop_bin() -> str:
    repo_root = Path(__file__).resolve().parent.parent
    local_rel = repo_root / "target" / "release" / "pica-desktop"
    if local_rel.is_file():
        return str(local_rel)
    mac_app = Path("/Applications/Pica.app/Contents/MacOS/pica-desktop")
    if sys.platform == "darwin" and mac_app.is_file():
        return str(mac_app)
    return "pica-desktop"


def _query_status(pica_bin: str, env: dict[str, str] | None = None) -> dict[str, Any]:
    out = subprocess.check_output([*_cli_prefix(pica_bin), "status", "--json"], text=True, env=env)
    return json.loads(out)


def _collect_os_detail(pid: int) -> dict[str, Any]:
    detail: dict[str, Any] = {}
    if sys.platform == "darwin":
        for key, cmd in (
            ("footprint_summary", ["footprint", "-p", str(pid)]),
            ("vmmap_summary", ["vmmap", "--summary", str(pid)]),
        ):
            proc = subprocess.run(cmd, capture_output=True, text=True)
            if proc.returncode == 0:
                detail[key] = proc.stdout[:16_000]
            else:
                detail[f"{key}_error"] = proc.stderr.strip()
    return detail


def _seed_backups(
    pica_bin: str,
    ws: Path,
    repo: Path,
    files: int,
    snapshots: int,
    env: dict[str, str] | None = None,
) -> None:
    cli = _cli_prefix(pica_bin)
    (ws / "notes").mkdir(parents=True, exist_ok=True)
    for i in range(files):
        (ws / "notes" / f"doc_{i:05d}.md").write_text(
            f"# Note {i}\n\nSeeded body for desktop benchmark.\n", encoding="utf-8"
        )
    subprocess.run(
        [*cli, "backup", "--workspace", str(ws), "init", "--backend", "local", "--path", str(repo)],
        env=env,
        check=True,
        stdout=subprocess.DEVNULL,
    )
    for s in range(snapshots):
        (ws / "notes" / "doc_00000.md").write_text(f"# Note 0\n\nRevision {s}.\n", encoding="utf-8")
        subprocess.run(
            [*cli, "backup", "--workspace", str(ws), "run", "--note", f"seed-{s}"],
            env=env,
            check=True,
            stdout=subprocess.DEVNULL,
        )


def run_attach(args: argparse.Namespace) -> dict[str, Any]:
    status = _query_status(args.pica_bin)
    if not status.get("live") and not status.get("running"):
        raise RuntimeError("no live Pica desktop host responded to `pica status --json`")
    report: dict[str, Any] = {
        "schema": 1,
        "mode": "attach",
        "attribution": compute_memory_attribution(status),
    }
    if args.os_detail and status.get("pid"):
        report["os_detail"] = _collect_os_detail(int(status["pid"]))
    return report


def run_launch(args: argparse.Namespace) -> dict[str, Any]:
    with tempfile.TemporaryDirectory(prefix="pica-desktop-bench-") as tmp:
        root = Path(tmp)
        ws = root / "workspace"
        data_dir = root / "data"
        ipc_dir = root / "ipc"
        ws.mkdir()
        data_dir.mkdir()
        ipc_dir.mkdir()
        (ws / "welcome.md").write_text("# Benchmark Workspace\n\nReady.\n", encoding="utf-8")

        env = dict(os.environ)
        env["PICA_DATA_DIR"] = str(data_dir)
        env["PICA_IPC_DIR"] = str(ipc_dir)
        if args.seed_backups > 0:
            _seed_backups(
                args.pica_bin,
                ws,
                root / "repo",
                args.seed_files,
                args.seed_backups,
                env=env,
            )

        cmd = build_launch_cmd(args.desktop_bin, ipc_dir, ws, background=args.background)
        t0 = time.monotonic()
        proc = subprocess.Popen(cmd, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
        try:
            deadline = time.monotonic() + args.timeout
            status: dict[str, Any] | None = None
            while time.monotonic() < deadline:
                if proc.poll() is not None:
                    stderr = proc.stderr.read() if proc.stderr else ""
                    raise RuntimeError(f"pica-desktop exited early ({proc.returncode}): {stderr}")
                try:
                    cand = _query_status(args.pica_bin, env=env)
                    if cand.get("pid") == proc.pid:
                        status = cand
                        break
                except (subprocess.CalledProcessError, json.JSONDecodeError):
                    pass
                time.sleep(0.1)
            if status is None:
                raise TimeoutError(f"spawned pica-desktop (PID {proc.pid}) did not become ready in {args.timeout}s")
            cold_start_ms = (time.monotonic() - t0) * 1000.0
            if args.settle > 0:
                time.sleep(args.settle)
                status = _query_status(args.pica_bin, env=env)
            report: dict[str, Any] = {
                "schema": 1,
                "mode": "launch",
                "cold_start_ms": cold_start_ms,
                "seed_files": args.seed_files if args.seed_backups > 0 else 0,
                "seed_backups": args.seed_backups,
                "attribution": compute_memory_attribution(status),
            }
            if args.os_detail:
                report["os_detail"] = _collect_os_detail(proc.pid)
            return report
        finally:
            try:
                subprocess.run(
                    [*_cli_prefix(args.pica_bin), "daemon", "stop"],
                    env=env,
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                    timeout=5,
                )
            except (subprocess.SubprocessError, OSError):
                pass
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=5)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--attach", action="store_true", help="profile an already-running Pica desktop instance")
    mode.add_argument("--launch", action="store_true", help="launch an isolated temporary Pica desktop instance")
    parser.add_argument("--pica-bin", default=_default_pica_bin(), help="path to `pica` CLI binary")
    parser.add_argument("--desktop-bin", default=_default_desktop_bin(), help="path to `pica-desktop` binary")
    parser.add_argument("--background", action="store_true", help="launch with --background")
    parser.add_argument("--settle", type=float, default=2.0, help="seconds to settle before sampling in --launch mode")
    parser.add_argument("--timeout", type=float, default=20.0, help="startup timeout in seconds for --launch mode")
    parser.add_argument("--seed-backups", type=int, default=0, help="number of local backup snapshots to seed in --launch mode")
    parser.add_argument("--seed-files", type=int, default=1000, help="workspace file count per seeded snapshot")
    parser.add_argument("--os-detail", action="store_true", help="capture macOS footprint/vmmap summary")
    parser.add_argument("--json", type=Path, default=None, help="write structured JSON report to this path")
    parser.add_argument("--compare", type=Path, default=None, help="compare against a saved JSON baseline")
    args = parser.parse_args()

    report = run_attach(args) if args.attach else run_launch(args)
    md = format_attribution_markdown(report)
    if args.compare:
        baseline = json.loads(args.compare.read_text(encoding="utf-8"))
        md = md + "\n" + compare_desktop_reports(report, baseline)
    if args.json:
        args.json.write_text(json.dumps(report, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(md)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
