"""Unit tests for scripts/macos_arm_dispatch.py (stdlib only, fully offline)."""

from __future__ import annotations

import pathlib
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import macos_arm_dispatch as disp  # noqa: E402


class FakeClock:
    def __init__(self) -> None:
        self.now = 0.0

    def __call__(self) -> float:
        return self.now

    def sleep(self, secs: float) -> None:
        self.now += secs


class FakeClient:
    def __init__(
        self,
        *,
        dispatch_errors: list[disp.ApiError] | None = None,
        list_sequence: list[list[dict]] | None = None,
        poll_sequence: list[dict] | None = None,
        jobs: list[dict] | None = None,
    ) -> None:
        self.dispatch_calls: list[tuple[str, str, dict]] = []
        self.cancelled: list[int] = []
        self._dispatch_errors = list(dispatch_errors or [])
        self._list_sequence = list(list_sequence or [])
        self._poll_sequence = list(poll_sequence or [])
        self._jobs = list(jobs or [])

    def dispatch_workflow(self, workflow: str, dispatch_ref: str, inputs: dict[str, str]) -> None:
        self.dispatch_calls.append((workflow, dispatch_ref, inputs))
        if self._dispatch_errors:
            raise self._dispatch_errors.pop(0)

    def list_workflow_runs(self, workflow: str) -> list[dict]:
        if not self._list_sequence:
            return []
        if len(self._list_sequence) == 1:
            return self._list_sequence[0]
        return self._list_sequence.pop(0)

    def get_run(self, run_id: int) -> dict:
        if len(self._poll_sequence) == 1:
            return self._poll_sequence[0]
        return self._poll_sequence.pop(0)

    def cancel_run(self, run_id: int) -> None:
        self.cancelled.append(run_id)

    def list_jobs(self, run_id: int) -> list[dict]:
        return self._jobs


def make_config(**overrides: object) -> disp.DispatchConfig:
    base = dict(
        repo="cyber-fishing/pica",
        workflow="macos-arm-worker.yml",
        mode="ci",
        ref="deadbeef" * 5,
        dispatch_ref="main",
        default_branch="main",
        runner="macos-15",
        correlation_id="ci-123-1",
        queue_timeout_secs=60,
        discovery_timeout_secs=45,
        run_timeout_secs=120,
        poll_interval_secs=15,
    )
    base.update(overrides)
    return disp.DispatchConfig(**base)  # type: ignore[arg-type]


class MacosArmDispatchTests(unittest.TestCase):
    def test_happy_path_release_downloads_artifact(self) -> None:
        clock = FakeClock()
        run_stub = {
            "id": 99,
            "display_title": "macOS ARM64 worker (release) [ci-123-1]",
            "status": "queued",
            "conclusion": None,
            "html_url": "https://example.invalid/runs/99",
        }
        client = FakeClient(
            list_sequence=[[run_stub]],
            poll_sequence=[
                {**run_stub, "status": "in_progress"},
                {**run_stub, "status": "completed", "conclusion": "success"},
            ],
        )
        downloaded: list[tuple[str, int, str, str]] = []
        outcome = disp.run_dispatch(
            client,
            make_config(mode="release", download_artifact="pica-macos-arm64", download_dir="/tmp/out"),
            clock=clock,
            sleep_fn=clock.sleep,
            artifact_downloader=lambda repo, rid, name, dest: (downloaded.append((repo, rid, name, dest)) or True),
        )
        self.assertEqual(outcome.exit_code, 0)
        self.assertFalse(outcome.fallback)
        self.assertEqual(outcome.arm_status, "success")
        self.assertEqual(downloaded, [("cyber-fishing/pica", 99, "pica-macos-arm64", "/tmp/out")])
        self.assertEqual(client.cancelled, [])

    def test_queue_timeout_cancels_and_falls_back(self) -> None:
        clock = FakeClock()
        run_stub = {
            "id": 77,
            "display_title": "macOS ARM64 worker (ci) [ci-123-1]",
            "status": "queued",
            "conclusion": None,
            "html_url": "https://example.invalid/runs/77",
        }
        client = FakeClient(list_sequence=[[run_stub]], poll_sequence=[run_stub])
        outcome = disp.run_dispatch(client, make_config(), clock=clock, sleep_fn=clock.sleep)
        self.assertEqual(outcome.exit_code, 0)
        self.assertTrue(outcome.fallback)
        self.assertEqual(outcome.arm_status, "queued_timeout")
        self.assertEqual(outcome.fallback_reason, "arm64_queue_timeout")
        self.assertEqual(client.cancelled, [77])

    def test_real_failure_does_not_fallback_and_writes_summary(self) -> None:
        clock = FakeClock()
        run_stub = {
            "id": 88,
            "display_title": "macOS ARM64 worker (ci) [ci-123-1]",
            "status": "in_progress",
            "conclusion": None,
            "html_url": "https://example.invalid/runs/88",
        }
        client = FakeClient(
            list_sequence=[[run_stub]],
            poll_sequence=[{**run_stub, "status": "completed", "conclusion": "failure"}],
            jobs=[{"name": "run", "conclusion": "failure", "steps": [{"name": "Run CI", "conclusion": "failure"}]}],
        )
        with tempfile.TemporaryDirectory() as tmp:
            outcome = disp.run_dispatch(
                client,
                make_config(failure_artifact="ci-failure-macos-arm64", failure_log_dir=tmp),
                clock=clock,
                sleep_fn=clock.sleep,
                failure_downloader=lambda *_args: False,
            )
            summary = pathlib.Path(tmp) / "macos-arm64-summary.log"
            self.assertTrue(summary.is_file())
            text = summary.read_text(encoding="utf-8")
            self.assertIn("Failed step: Run CI", text)
        self.assertEqual(outcome.exit_code, 1)
        self.assertFalse(outcome.fallback)
        self.assertEqual(outcome.arm_status, "failure")

    def test_infra_abort_falls_back(self) -> None:
        for concl in ("cancelled", "timed_out", "startup_failure", "stale"):
            with self.subTest(conclusion=concl):
                clock = FakeClock()
                run_stub = {
                    "id": 12,
                    "display_title": "macOS ARM64 worker (ci) [ci-123-1]",
                    "status": "completed",
                    "conclusion": concl,
                    "html_url": "https://example.invalid/runs/12",
                }
                client = FakeClient(list_sequence=[[run_stub]])
                outcome = disp.run_dispatch(client, make_config(), clock=clock, sleep_fn=clock.sleep)
                self.assertEqual(outcome.exit_code, 0)
                self.assertTrue(outcome.fallback)
                self.assertEqual(outcome.arm_status, concl)

    def test_dispatch_422_retries_default_branch_and_403_falls_back(self) -> None:
        clock = FakeClock()
        run_stub = {
            "id": 55,
            "display_title": "macOS ARM64 worker (release) [ci-123-1]",
            "status": "completed",
            "conclusion": "success",
            "html_url": "https://example.invalid/runs/55",
        }
        client = FakeClient(
            dispatch_errors=[disp.ApiError(422, "tag not found")],
            list_sequence=[[run_stub]],
        )
        outcome = disp.run_dispatch(
            client,
            make_config(dispatch_ref="v1.0.12", default_branch="main"),
            clock=clock,
            sleep_fn=clock.sleep,
        )
        self.assertEqual([c[1] for c in client.dispatch_calls], ["v1.0.12", "main"])
        self.assertFalse(outcome.fallback)
        self.assertEqual(outcome.exit_code, 0)

        denied = FakeClient(dispatch_errors=[disp.ApiError(403, "forbidden")])
        outcome2 = disp.run_dispatch(denied, make_config(), clock=clock, sleep_fn=clock.sleep)
        self.assertEqual(outcome2.exit_code, 0)
        self.assertTrue(outcome2.fallback)
        self.assertEqual(outcome2.arm_status, "dispatch_unavailable")
        self.assertEqual(outcome2.fallback_reason, "http_403")

    def test_discovery_timeout_falls_back(self) -> None:
        clock = FakeClock()
        client = FakeClient(list_sequence=[[]])
        outcome = disp.run_dispatch(client, make_config(), clock=clock, sleep_fn=clock.sleep)
        self.assertEqual(outcome.exit_code, 0)
        self.assertTrue(outcome.fallback)
        self.assertEqual(outcome.arm_status, "discovery_timeout")

    def test_artifact_download_failure_triggers_fallback(self) -> None:
        clock = FakeClock()
        run_stub = {
            "id": 66,
            "display_title": "macOS ARM64 worker (release) [ci-123-1]",
            "status": "completed",
            "conclusion": "success",
            "html_url": "https://example.invalid/runs/66",
        }
        client = FakeClient(list_sequence=[[run_stub]])
        outcome = disp.run_dispatch(
            client,
            make_config(mode="release", download_artifact="pica-macos-arm64", download_dir="/tmp/out"),
            clock=clock,
            sleep_fn=clock.sleep,
            artifact_downloader=lambda *_args: False,
        )
        self.assertEqual(outcome.exit_code, 0)
        self.assertTrue(outcome.fallback)
        self.assertEqual(outcome.arm_status, "artifact_download_failed")

    def test_write_github_output(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            out_path = pathlib.Path(tmp) / "out.txt"
            disp.write_github_output(
                str(out_path),
                disp.DispatchOutcome(0, True, "queued_timeout", "arm64_queue_timeout", "77", "https://u"),
            )
            content = out_path.read_text(encoding="utf-8")
            self.assertIn("fallback=true\n", content)
            self.assertIn("arm_status=queued_timeout\n", content)
            self.assertIn("arm_run_id=77\n", content)


if __name__ == "__main__":
    unittest.main()
