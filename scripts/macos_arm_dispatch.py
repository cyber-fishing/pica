#!/usr/bin/env python3
"""Dispatch macOS ARM64 worker with a real queue-timeout fallback to Intel cross-compile.

GitHub Actions `timeout-minutes` does not tick while a job waits in the runner queue.
This stdlib-only helper runs on a lightweight Linux coordinator job:
1. Dispatches `.github/workflows/macos-arm-worker.yml` targeting Apple Silicon (`macos-15`).
2. Watches queue time; if queued past `--queue-timeout-secs`, cancels the ARM64 run and
   emits `fallback=true` (exit 0) so the caller falls back to `macos-15-intel`.
3. Distinguishes infrastructure aborts (`cancelled`/`timed_out`/`stale`/`startup_failure`)
   and dispatch unavailability (403/404) from genuine ARM64 code/test failures (`failure`),
   never masking real failures behind Intel fallback.
"""

from __future__ import annotations

import argparse
import dataclasses
import json
import os
import pathlib
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from typing import Any, Callable

QUEUED_STATUSES = frozenset({"queued", "waiting", "pending", "requested"})
INFRA_CONCLUSIONS = frozenset({"cancelled", "timed_out", "stale", "startup_failure"})


class ApiError(RuntimeError):
    """HTTP or transport failure returned by the GitHub REST API."""

    def __init__(self, status_code: int | None, message: str) -> None:
        super().__init__(message)
        self.status_code = status_code
        self.message = message


@dataclasses.dataclass(frozen=True)
class DispatchConfig:
    repo: str
    workflow: str
    mode: str
    ref: str
    dispatch_ref: str
    default_branch: str
    runner: str
    correlation_id: str
    rune_rev: str = ""
    queue_timeout_secs: int = 480
    discovery_timeout_secs: int = 90
    run_timeout_secs: int = 3600
    poll_interval_secs: int = 15
    download_artifact: str = ""
    download_dir: str = ""
    failure_artifact: str = ""
    failure_log_dir: str = ""


@dataclasses.dataclass(frozen=True)
class DispatchOutcome:
    exit_code: int
    fallback: bool
    arm_status: str
    fallback_reason: str = ""
    arm_run_id: str = ""
    arm_run_url: str = ""


class GitHubApiClient:
    """Minimal stdlib REST client for GitHub Actions workflow dispatch and polling."""

    def __init__(self, repo: str, token: str, api_base: str = "https://api.github.com") -> None:
        self.repo = repo
        self.token = token
        self.api_base = api_base.rstrip("/")

    def _request(self, method: str, path: str, payload: dict[str, Any] | None = None) -> Any:
        url = f"{self.api_base}{path}"
        data = json.dumps(payload).encode("utf-8") if payload is not None else None
        headers = {
            "Accept": "application/vnd.github+json",
            "Authorization": f"Bearer {self.token}",
            "X-GitHub-Api-Version": "2022-11-28",
            "User-Agent": "pica-macos-arm-dispatch",
        }
        if data is not None:
            headers["Content-Type"] = "application/json"
        req = urllib.request.Request(url, data=data, headers=headers, method=method)
        try:
            with urllib.request.urlopen(req, timeout=30) as resp:
                raw = resp.read().decode("utf-8", errors="replace").strip()
                return json.loads(raw) if raw else {}
        except urllib.error.HTTPError as err:
            body = err.read().decode("utf-8", errors="replace").strip()
            raise ApiError(err.code, f"HTTP {err.code} on {method} {path}: {body}") from err
        except urllib.error.URLError as err:
            raise ApiError(None, f"network error on {method} {path}: {err.reason}") from err

    def dispatch_workflow(self, workflow: str, dispatch_ref: str, inputs: dict[str, str]) -> None:
        self._request(
            "POST",
            f"/repos/{self.repo}/actions/workflows/{workflow}/dispatches",
            {"ref": dispatch_ref, "inputs": inputs},
        )

    def list_workflow_runs(self, workflow: str) -> list[dict[str, Any]]:
        query = urllib.parse.urlencode({"event": "workflow_dispatch", "per_page": "20"})
        data = self._request("GET", f"/repos/{self.repo}/actions/workflows/{workflow}/runs?{query}")
        return list(data.get("workflow_runs") or [])

    def get_run(self, run_id: int) -> dict[str, Any]:
        return dict(self._request("GET", f"/repos/{self.repo}/actions/runs/{run_id}"))

    def cancel_run(self, run_id: int) -> None:
        self._request("POST", f"/repos/{self.repo}/actions/runs/{run_id}/cancel")

    def list_jobs(self, run_id: int) -> list[dict[str, Any]]:
        data = self._request("GET", f"/repos/{self.repo}/actions/runs/{run_id}/jobs?per_page=50")
        return list(data.get("jobs") or [])


def download_artifact_via_gh(repo: str, run_id: int, artifact_name: str, dest_dir: str) -> bool:
    """Download a single GitHub Actions artifact using `gh run download`."""
    if not artifact_name or not dest_dir:
        return False
    dest = pathlib.Path(dest_dir)
    dest.mkdir(parents=True, exist_ok=True)
    res = subprocess.run(
        [
            "gh",
            "run",
            "download",
            str(run_id),
            "--repo",
            repo,
            "--name",
            artifact_name,
            "--dir",
            str(dest),
        ],
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )
    if res.returncode != 0:
        print(
            f"warning: could not download artifact {artifact_name!r} from run {run_id}: {res.stderr.strip()}",
            file=sys.stderr,
        )
        return False
    return True


def _write_failure_summary(client: Any, config: DispatchConfig, run_id: int, html_url: str, conclusion: str) -> None:
    if not config.failure_log_dir:
        return
    dest = pathlib.Path(config.failure_log_dir)
    dest.mkdir(parents=True, exist_ok=True)
    if any(dest.rglob("*.log")):
        return
    lines = [
        f"macOS ARM64 worker failed (conclusion={conclusion}).",
        f"Run URL: {html_url}",
        f"Commit ref: {config.ref}",
        f"Runner: {config.runner}",
    ]
    try:
        for job in client.list_jobs(run_id):
            lines.append(f"Job: {job.get('name')} -> {job.get('conclusion') or job.get('status')}")
            for step in job.get("steps") or []:
                if step.get("conclusion") == "failure":
                    lines.append(f"  Failed step: {step.get('name')}")
    except Exception as exc:  # noqa: BLE001 - best-effort diagnostic summary
        lines.append(f"(could not fetch job details: {exc})")
    (dest / "macos-arm64-summary.log").write_text("\n".join(lines) + "\n", encoding="utf-8")


def _try_cancel(client: Any, run_id: int) -> None:
    try:
        client.cancel_run(run_id)
        print(f"cancelled stalled macOS ARM64 run {run_id}")
    except Exception as exc:  # noqa: BLE001 - never block fallback on cancel error
        print(f"warning: failed to cancel run {run_id}: {exc}", file=sys.stderr)


def run_dispatch(
    client: Any,
    config: DispatchConfig,
    *,
    clock: Callable[[], float] = time.monotonic,
    sleep_fn: Callable[[float], None] = time.sleep,
    artifact_downloader: Callable[[str, int, str, str], bool] = download_artifact_via_gh,
    failure_downloader: Callable[[str, int, str, str], bool] = download_artifact_via_gh,
) -> DispatchOutcome:
    """Execute the ARM64 dispatch, queue watchdog, execution monitor, and fallback state machine."""
    inputs = {
        "mode": config.mode,
        "ref": config.ref,
        "runner": config.runner,
        "correlation_id": config.correlation_id,
        "rune_rev": config.rune_rev,
    }
    try:
        client.dispatch_workflow(config.workflow, config.dispatch_ref, inputs)
    except ApiError as err:
        if err.status_code == 422 and config.dispatch_ref != config.default_branch:
            print(
                f"dispatch ref {config.dispatch_ref!r} rejected (422); retrying with {config.default_branch!r}"
            )
            try:
                client.dispatch_workflow(config.workflow, config.default_branch, inputs)
            except ApiError as retry_err:
                reason = f"http_{retry_err.status_code}" if retry_err.status_code else "dispatch_error"
                print(f"warning: dispatch unavailable ({retry_err}); falling back to Intel cross-compile")
                return DispatchOutcome(0, True, "dispatch_unavailable", reason)
        else:
            reason = f"http_{err.status_code}" if err.status_code else "dispatch_error"
            print(f"warning: dispatch unavailable ({err}); falling back to Intel cross-compile")
            return DispatchOutcome(0, True, "dispatch_unavailable", reason)

    # 2. Discover the dispatched run by its unique correlation ID.
    discover_start = clock()
    run_id: int | None = None
    html_url = ""
    run: dict[str, Any] = {}
    while run_id is None:
        try:
            runs = client.list_workflow_runs(config.workflow)
        except ApiError as err:
            print(f"warning: transient error listing runs: {err}", file=sys.stderr)
            runs = []
        for candidate in runs:
            haystack = f"{candidate.get('display_title', '')} {candidate.get('name', '')}"
            if config.correlation_id in haystack:
                run_id = int(candidate["id"])
                html_url = str(candidate.get("html_url") or "")
                run = candidate
                break
        if run_id is not None:
            break
        if clock() - discover_start >= config.discovery_timeout_secs:
            print(
                f"warning: dispatched ARM64 run with id {config.correlation_id!r} not found in "
                f"{config.discovery_timeout_secs}s; falling back to Intel cross-compile"
            )
            return DispatchOutcome(0, True, "discovery_timeout", "run_not_found")
        sleep_fn(config.poll_interval_secs)

    print(f"tracking macOS ARM64 run {run_id}: {html_url}")

    # 3 & 4. Watch queue timeout and execution timeout.
    queue_start = clock()
    run_start: float | None = None
    while True:
        status = str(run.get("status") or "").lower()
        conclusion = str(run.get("conclusion") or "").lower()
        html_url = str(run.get("html_url") or html_url)

        if status == "completed":
            if conclusion == "success":
                if config.download_artifact:
                    ok = artifact_downloader(
                        config.repo, run_id, config.download_artifact, config.download_dir
                    )
                    if not ok:
                        return DispatchOutcome(
                            0,
                            True,
                            "artifact_download_failed",
                            "arm64_artifact_download_failed",
                            str(run_id),
                            html_url,
                        )
                return DispatchOutcome(0, False, "success", "", str(run_id), html_url)

            if conclusion in INFRA_CONCLUSIONS:
                print(
                    f"warning: macOS ARM64 run {run_id} ended with infra conclusion {conclusion!r}; "
                    "falling back to Intel cross-compile"
                )
                return DispatchOutcome(
                    0, True, conclusion, f"arm64_{conclusion}", str(run_id), html_url
                )

            # Genuine code/build/test failure on macOS ARM64: never hide it with Intel fallback.
            if config.failure_artifact and config.failure_log_dir:
                failure_downloader(
                    config.repo, run_id, config.failure_artifact, config.failure_log_dir
                )
            _write_failure_summary(client, config, run_id, html_url, conclusion or "failure")
            print(f"error: macOS ARM64 run {run_id} failed ({conclusion or 'failure'}): {html_url}", file=sys.stderr)
            return DispatchOutcome(1, False, conclusion or "failure", "", str(run_id), html_url)

        if status in QUEUED_STATUSES:
            if clock() - queue_start >= config.queue_timeout_secs:
                print(
                    f"warning: macOS ARM64 run {run_id} remained {status!r} for "
                    f">= {config.queue_timeout_secs}s; cancelling and falling back to Intel cross-compile"
                )
                _try_cancel(client, run_id)
                return DispatchOutcome(
                    0,
                    True,
                    "queued_timeout",
                    "arm64_queue_timeout",
                    str(run_id),
                    html_url,
                )
        else:
            if run_start is None:
                run_start = clock()
            if clock() - run_start >= config.run_timeout_secs:
                print(
                    f"warning: macOS ARM64 run {run_id} exceeded execution timeout "
                    f"({config.run_timeout_secs}s); cancelling and falling back to Intel cross-compile"
                )
                _try_cancel(client, run_id)
                return DispatchOutcome(
                    0,
                    True,
                    "run_timeout",
                    "arm64_run_timeout",
                    str(run_id),
                    html_url,
                )

        sleep_fn(config.poll_interval_secs)
        try:
            run = client.get_run(run_id)
        except ApiError as err:
            print(f"warning: transient error polling run {run_id}: {err}", file=sys.stderr)


def write_github_output(path: str, outcome: DispatchOutcome) -> None:
    """Append key=value outputs to `$GITHUB_OUTPUT` when provided."""
    if not path:
        return
    with pathlib.Path(path).open("a", encoding="utf-8") as fh:
        fh.write(f"fallback={'true' if outcome.fallback else 'false'}\n")
        fh.write(f"arm_status={outcome.arm_status}\n")
        fh.write(f"fallback_reason={outcome.fallback_reason}\n")
        fh.write(f"arm_run_id={outcome.arm_run_id}\n")
        fh.write(f"arm_run_url={outcome.arm_run_url}\n")


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="Dispatch macOS ARM64 worker with Intel fallback")
    parser.add_argument("--repo", required=True)
    parser.add_argument("--workflow", default="macos-arm-worker.yml")
    parser.add_argument("--mode", choices=["ci", "release", "canary"], required=True)
    parser.add_argument("--ref", required=True)
    parser.add_argument("--dispatch-ref", required=True)
    parser.add_argument("--default-branch", default="main")
    parser.add_argument("--runner", default="macos-15")
    parser.add_argument("--correlation-id", required=True)
    parser.add_argument("--rune-rev", default="")
    parser.add_argument("--queue-timeout-secs", type=int, default=480)
    parser.add_argument("--discovery-timeout-secs", type=int, default=90)
    parser.add_argument("--run-timeout-secs", type=int, default=3600)
    parser.add_argument("--poll-interval-secs", type=int, default=15)
    parser.add_argument("--download-artifact", default="")
    parser.add_argument("--download-dir", default="")
    parser.add_argument("--failure-artifact", default="")
    parser.add_argument("--failure-log-dir", default="")
    parser.add_argument("--github-output", default="")
    return parser


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    token = os.environ.get("GH_TOKEN") or os.environ.get("GITHUB_TOKEN") or ""
    if not token:
        outcome = DispatchOutcome(0, True, "dispatch_unavailable", "missing_token")
        print("warning: GH_TOKEN/GITHUB_TOKEN missing; falling back to Intel cross-compile")
        write_github_output(args.github_output, outcome)
        return outcome.exit_code

    config = DispatchConfig(
        repo=args.repo,
        workflow=args.workflow,
        mode=args.mode,
        ref=args.ref,
        dispatch_ref=args.dispatch_ref,
        default_branch=args.default_branch,
        runner=args.runner,
        correlation_id=args.correlation_id,
        rune_rev=args.rune_rev,
        queue_timeout_secs=args.queue_timeout_secs,
        discovery_timeout_secs=args.discovery_timeout_secs,
        run_timeout_secs=args.run_timeout_secs,
        poll_interval_secs=args.poll_interval_secs,
        download_artifact=args.download_artifact,
        download_dir=args.download_dir,
        failure_artifact=args.failure_artifact,
        failure_log_dir=args.failure_log_dir,
    )
    client = GitHubApiClient(args.repo, token)
    outcome = run_dispatch(client, config)
    write_github_output(args.github_output, outcome)
    print(
        f"dispatch outcome: exit={outcome.exit_code} fallback={outcome.fallback} "
        f"status={outcome.arm_status} reason={outcome.fallback_reason}"
    )
    return outcome.exit_code


if __name__ == "__main__":
    raise SystemExit(main())
