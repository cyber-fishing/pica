#!/usr/bin/env python3
"""Stdlib-only GitHub Actions CI failure log renderer and deduplicated issue sync helper."""

from __future__ import annotations

import argparse
import json
import pathlib
import re
import subprocess
import sys

MAX_LOG_LINES = 80
MAX_LOG_CHARS = 6000
MAX_BODY_CHARS = 60000
ANSI_RE = re.compile(r"\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07]*(?:\x07|\x1b\\)|\x1b[@-Z\\-_]")
OK_STATUSES = frozenset({"success", "skipped"})


def strip_ansi(text: str) -> str:
    """Remove ANSI escape sequences from log text."""
    return ANSI_RE.sub("", text)


def tail_lines(text: str, max_lines: int = MAX_LOG_LINES, max_chars: int = MAX_LOG_CHARS) -> str:
    """Strip ANSI codes and return the trailing lines bounded by line and character caps."""
    cleaned = strip_ansi(text).replace("\r\n", "\n").replace("\r", "\n")
    lines = [ln.rstrip() for ln in cleaned.splitlines()]
    clipped = "\n".join(lines[-max_lines:]).strip()
    if len(clipped) > max_chars:
        clipped = "...(truncated)\n" + clipped[-max_chars:]
    return clipped


def has_failures(job_results: dict[str, str]) -> bool:
    """Return True if any job status is outside `success` and `skipped`."""
    return any(status.strip().lower() not in OK_STATUSES for status in job_results.values())


def parse_job_arg(raw: str) -> tuple[str, str]:
    """Parse a `name=status` CLI argument."""
    if "=" not in raw:
        raise ValueError(f"invalid --job value (expected name=status): {raw!r}")
    name, status = raw.split("=", 1)
    name = name.strip()
    status = status.strip() or "unknown"
    if not name:
        raise ValueError(f"empty job name in --job value: {raw!r}")
    return name, status


def marker_for(workflow_id: str) -> str:
    """Return the hidden HTML comment marker used for issue deduplication."""
    return f"<!-- pica-ci-report:{workflow_id} -->"


def collect_logs(logs_dir: str | pathlib.Path | None) -> dict[str, str]:
    """Recursively read `*.log` files under `logs_dir` into an ordered mapping."""
    if not logs_dir:
        return {}
    root = pathlib.Path(logs_dir)
    if not root.is_dir():
        return {}
    found: dict[str, str] = {}
    for path in sorted(root.rglob("*.log")):
        if not path.is_file():
            continue
        rel = path.relative_to(root).with_suffix("").as_posix()
        found[rel] = path.read_text(encoding="utf-8", errors="replace")
    return found


def render_report(
    *,
    workflow_id: str,
    workflow_name: str,
    sha: str,
    ref: str,
    event: str,
    run_url: str,
    jobs: list[tuple[str, str]],
    notes: list[str],
    failure_logs: dict[str, str],
    repo: str = "",
) -> tuple[str, str]:
    """Render `(title, body_markdown)` for a deduplicated CI failure issue."""
    short_sha = sha[:10] if sha else "unknown"
    title = f"[CI 告警] {workflow_name} 失败 ({short_sha})"
    if repo and sha and re.fullmatch(r"[0-9a-fA-F]{7,40}", sha):
        commit_cell = f"[`{short_sha}`](https://github.com/{repo}/commit/{sha})"
    else:
        commit_cell = f"`{short_sha}`"

    header: list[str] = [
        marker_for(workflow_id),
        f"**{workflow_name}** 运行失败，已自动聚合各平台结果与失败日志。",
        "",
        "## 概览",
        "",
        f"- **工作流 ID**：`{workflow_id}`",
        f"- **提交**：{commit_cell}",
        f"- **分支 / 标签**：`{ref or 'unknown'}`",
        f"- **触发事件**：`{event or 'unknown'}`",
        f"- **流水线**：{run_url or 'N/A'}",
    ]
    if notes:
        header.extend(["", "## 调度说明", ""])
        for note in notes:
            if note.strip():
                header.append(f"- {note.strip()}")

    header.extend(["", "## Job 状态", "", "| Job | 结果 |", "| --- | --- |"])
    for name, status in jobs:
        header.append(f"| `{name}` | `{status}` |")

    footer = [
        "",
        "## 后续处理",
        "",
        "- 可在本地 Linux 服务器运行 `bash scripts/ci-local.sh --tier pr` 复现并预检修复；",
        "- 下次该工作流全部通过时，将自动关闭本 Issue。",
    ]

    log_items = [(label, text) for label, text in sorted(failure_logs.items()) if text.strip()]
    base_text = "\n".join(header + footer) + "\n"
    remaining = MAX_BODY_CHARS - len(base_text)

    log_sections: list[str] = []
    if log_items and remaining > 200:
        per_log_budget = max(400, (remaining // len(log_items)) - 120)
        per_log_chars = min(MAX_LOG_CHARS, per_log_budget)
        for label, raw in log_items:
            excerpt = tail_lines(raw, max_lines=MAX_LOG_LINES, max_chars=per_log_chars)
            section = "\n".join(
                [
                    "",
                    f"<details><summary>{label} 失败日志节选</summary>",
                    "",
                    "```text",
                    excerpt,
                    "```",
                    "",
                    "</details>",
                ]
            )
            if len("\n".join(header + log_sections)) + len(section) + len("\n".join(footer)) + 1 <= MAX_BODY_CHARS:
                log_sections.append(section)
            else:
                avail = MAX_BODY_CHARS - len("\n".join(header + log_sections)) - len("\n".join(footer)) - 140
                if avail > 100:
                    clipped = tail_lines(raw, max_lines=MAX_LOG_LINES, max_chars=avail)
                    log_sections.append(
                        "\n".join(
                            [
                                "",
                                f"<details><summary>{label} 失败日志节选</summary>",
                                "",
                                "```text",
                                clipped,
                                "```",
                                "",
                                "</details>",
                            ]
                        )
                    )
                break
    elif not log_items:
        log_sections.extend(
            [
                "",
                "> 未收集到上传的失败日志文件（可能是 Runner 启动超时或取消），请直接查看上方流水线链接。",
            ]
        )

    body = "\n".join(header + log_sections + footer) + "\n"
    return title, body


def _run_gh(args: list[str]) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["gh", *args],
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )


def _find_matching_issues(repo: str, label: str, marker: str) -> list[int]:
    res = _run_gh(
        [
            "issue",
            "list",
            "--repo",
            repo,
            "--label",
            label,
            "--state",
            "open",
            "--limit",
            "100",
            "--json",
            "number,body",
        ]
    )
    if res.returncode != 0:
        raise RuntimeError(f"gh issue list failed: {res.stderr.strip()}")
    issues = json.loads(res.stdout or "[]")
    return [int(item["number"]) for item in issues if marker in (item.get("body") or "")]


def cmd_render(args: argparse.Namespace) -> int:
    jobs = [parse_job_arg(raw) for raw in (args.job or [])]
    logs = collect_logs(args.logs_dir)
    title, body = render_report(
        workflow_id=args.workflow_id,
        workflow_name=args.workflow_name,
        sha=args.sha,
        ref=args.ref,
        event=args.event,
        run_url=args.run_url,
        jobs=jobs,
        notes=args.note or [],
        failure_logs=logs,
        repo=args.repo,
    )
    pathlib.Path(args.out_title).write_text(title, encoding="utf-8")
    pathlib.Path(args.out_body).write_text(body, encoding="utf-8")
    return 0


def cmd_sync_issue(args: argparse.Namespace) -> int:
    failed = args.failed.strip().lower() == "true"
    marker = marker_for(args.workflow_id)
    short_sha = args.sha[:10] if args.sha else "unknown"

    label_res = _run_gh(
        [
            "label",
            "create",
            args.label,
            "--repo",
            args.repo,
            "--description",
            "Automated daily/release CI failure reports",
            "--color",
            "D93F0B",
            "--force",
        ]
    )
    if label_res.returncode != 0:
        print(f"warning: could not ensure label {args.label}: {label_res.stderr.strip()}", file=sys.stderr)

    matches = _find_matching_issues(args.repo, args.label, marker)
    if failed:
        if not args.title_file or not args.body_file:
            raise ValueError("--title-file and --body-file are required when --failed=true")
        title = pathlib.Path(args.title_file).read_text(encoding="utf-8").strip()
        if matches:
            target = str(matches[0])
            edit_res = _run_gh(
                [
                    "issue",
                    "edit",
                    target,
                    "--repo",
                    args.repo,
                    "--title",
                    title,
                    "--body-file",
                    args.body_file,
                ]
            )
            if edit_res.returncode != 0:
                raise RuntimeError(f"gh issue edit failed: {edit_res.stderr.strip()}")
            comment_res = _run_gh(
                [
                    "issue",
                    "comment",
                    target,
                    "--repo",
                    args.repo,
                    "--body",
                    f"最新失败复现：`{short_sha}`（流水线：{args.run_url}）",
                ]
            )
            if comment_res.returncode != 0:
                print(f"warning: gh issue comment failed: {comment_res.stderr.strip()}", file=sys.stderr)
            print(f"updated issue #{target} for {args.workflow_id}")
        else:
            create_res = _run_gh(
                [
                    "issue",
                    "create",
                    "--repo",
                    args.repo,
                    "--label",
                    args.label,
                    "--title",
                    title,
                    "--body-file",
                    args.body_file,
                ]
            )
            if create_res.returncode != 0:
                raise RuntimeError(f"gh issue create failed: {create_res.stderr.strip()}")
            print(create_res.stdout.strip())
    else:
        for num in matches:
            close_res = _run_gh(
                [
                    "issue",
                    "close",
                    str(num),
                    "--repo",
                    args.repo,
                    "--comment",
                    f"已恢复并通过：`{short_sha}`（流水线：{args.run_url}）",
                ]
            )
            if close_res.returncode != 0:
                raise RuntimeError(f"gh issue close #{num} failed: {close_res.stderr.strip()}")
            print(f"closed recovered issue #{num} for {args.workflow_id}")
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="Pica CI failure report & issue sync helper")
    sub = parser.add_subparsers(dest="command", required=True)

    p_render = sub.add_parser("render", help="Render deduplicated CI failure issue title/body")
    p_render.add_argument("--workflow-id", required=True)
    p_render.add_argument("--workflow-name", required=True)
    p_render.add_argument("--repo", default="")
    p_render.add_argument("--sha", required=True)
    p_render.add_argument("--ref", default="")
    p_render.add_argument("--event", default="")
    p_render.add_argument("--run-url", default="")
    p_render.add_argument("--job", action="append", default=[])
    p_render.add_argument("--note", action="append", default=[])
    p_render.add_argument("--logs-dir", default="")
    p_render.add_argument("--out-title", required=True)
    p_render.add_argument("--out-body", required=True)
    p_render.set_defaults(func=cmd_render)

    p_sync = sub.add_parser("sync-issue", help="Create, update, or close the deduplicated CI issue")
    p_sync.add_argument("--repo", required=True)
    p_sync.add_argument("--workflow-id", required=True)
    p_sync.add_argument("--label", default="ci-failure")
    p_sync.add_argument("--failed", required=True)
    p_sync.add_argument("--title-file", default="")
    p_sync.add_argument("--body-file", default="")
    p_sync.add_argument("--sha", default="")
    p_sync.add_argument("--run-url", default="")
    p_sync.set_defaults(func=cmd_sync_issue)
    return parser


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    raise SystemExit(main())
