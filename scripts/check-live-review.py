#!/usr/bin/env python3
"""Exercise a real `pica-desktop` window controlled by `pica` CLI commands.

Usage: xvfb-run -a python3 scripts/check-live-review.py TARGET_PROFILE_DIRECTORY
The directory must contain the `pica-desktop` and `pica` executables from one build.
"""

from __future__ import annotations

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time


def run_cli(cli: Path, env: dict[str, str], args: list[str]) -> dict:
    proc = subprocess.run(
        [str(cli), *args],
        env=env,
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError(
            f"pica {' '.join(args)} failed (exit {proc.returncode}): {proc.stderr.strip()}"
        )
    return json.loads(proc.stdout)


def main() -> int:
    if len(sys.argv) != 2:
        raise SystemExit("usage: check-live-review.py TARGET_PROFILE_DIRECTORY")
    target = Path(sys.argv[1]).resolve(strict=True)
    desktop = target / "pica-desktop"
    cli = target / "pica"

    with tempfile.TemporaryDirectory(prefix="pica-live-cli-") as directory:
        root = Path(directory).resolve()
        workspace = root / "工作区 🙂"
        workspace.mkdir()
        note = workspace / "测试 🙂.md"
        note.write_text("# 标题\n\n## 正文\n\n甲文🙂\n", encoding="utf-8")

        config = root / "config"
        ipc = root / "ipc"
        config.mkdir(mode=0o700)
        ipc.mkdir(mode=0o700)
        (config / "settings.toml").write_text(
            '[mcp]\nwrite_mode = "review_required"\nallow_agent_review = true\n',
            encoding="utf-8",
        )
        env = dict(
            os.environ,
            PICA_CONFIG_DIR=str(config),
            PICA_DATA_DIR=str(root / "data"),
            PICA_IPC_DIR=str(ipc),
        )

        app = subprocess.Popen(
            [str(desktop), str(workspace), "测试 🙂.md"],
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        try:
            for _ in range(120):
                if (ipc / "desktop.sock").exists():
                    break
                if app.poll() is not None:
                    raise RuntimeError("desktop quit during startup")
                time.sleep(0.05)
            else:
                raise TimeoutError("desktop IPC socket did not appear")

            ws = str(workspace)
            status = run_cli(cli, env, ["status", "--workspace", ws, "--json"])
            assert status["live"] is True, status

            read = run_cli(cli, env, ["doc", "--workspace", ws, "--live", "--json", "read", "测试 🙂.md"])
            rev = read["revision"]
            assert "甲文🙂" in read["text"], read

            queued = run_cli(
                cli,
                env,
                [
                    "doc",
                    "--workspace",
                    ws,
                    "--live",
                    "--mode",
                    "review-required",
                    "--client",
                    "smoke-agent",
                    "--json",
                    "edit-section",
                    "测试 🙂.md",
                    "--revision",
                    str(rev),
                    "--section",
                    "正文",
                    "--op",
                    "replace",
                    "--markdown",
                    "乙文🙂",
                ],
            )
            proposal_id = queued["proposal_id"]

            listed = run_cli(cli, env, ["proposal", "--workspace", ws, "--json", "list"])
            assert listed["count"] == 1, listed

            accepted = run_cli(
                cli, env, ["proposal", "--workspace", ws, "--json", "accept", str(proposal_id)]
            )
            assert accepted["accepted"] == proposal_id, accepted

            after = run_cli(cli, env, ["doc", "--workspace", ws, "--live", "--json", "read", "测试 🙂.md"])
            assert "乙文🙂" in after["text"], after
            print("ok    live CLI control-plane review round-trip passed")
            return 0
        finally:
            app.terminate()
            try:
                app.wait(timeout=5)
            except subprocess.TimeoutExpired:
                app.kill()


if __name__ == "__main__":
    raise SystemExit(main())
