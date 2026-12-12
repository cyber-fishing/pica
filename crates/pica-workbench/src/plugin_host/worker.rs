use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, mpsc};
use std::thread;

use super::backend::{
    DormantEventBuffer, DormantLifecycleState, PluginBackend, TransactionalExecutionOptions,
};
use super::protocol::{
    ExecutionLimits, PluginRequest, PluginResponse, PluginUiNode, SandboxAbort, SandboxContext,
    SandboxPluginManifest,
};
use super::telemetry::{PluginMetrics, PluginRuntimeStatus, compute_p95};
use super::{LATENCY_WINDOW_CAP, PLUGIN_CHANNEL_CAPACITY};

pub(super) struct WorkerJob {
    pub(super) request: PluginRequest,
    pub(super) options: TransactionalExecutionOptions,
    pub(super) limits: ExecutionLimits,
    pub(super) cancelled: Arc<AtomicBool>,
    pub(super) reply: mpsc::SyncSender<Result<PluginResponse, SandboxAbort>>,
}

pub(super) struct WorkerHandle {
    pub(super) tx: mpsc::SyncSender<WorkerJob>,
}

impl WorkerHandle {
    pub(super) fn spawn(backend: Arc<dyn PluginBackend>, id: &str) -> Result<Self, String> {
        let (tx, rx) = mpsc::sync_channel::<WorkerJob>(PLUGIN_CHANNEL_CAPACITY);
        let thread_name = format!("pica-plugin-{id}");
        thread::Builder::new()
            .name(thread_name)
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    let ctx = SandboxContext::new(job.limits, Arc::clone(&job.cancelled));
                    let outcome = match catch_unwind(AssertUnwindSafe(|| {
                        if !backend.is_warm() {
                            backend.wake()?;
                        }
                        backend.invoke_backend(&job.request, &job.options, &ctx)
                    })) {
                        Ok(Ok(mut response)) => {
                            if ctx.is_cancelled() {
                                Err(SandboxAbort::Cancelled)
                            } else if let Some(ui) = &response.ui
                                && let Err(err) = ui.validate()
                            {
                                Err(err)
                            } else {
                                let ui_bytes = response
                                    .ui
                                    .as_ref()
                                    .map_or(0, PluginUiNode::estimated_bytes);
                                let total_bytes = response
                                    .memory_bytes
                                    .max(ctx.tracked_memory_bytes().saturating_add(ui_bytes));
                                if total_bytes > job.limits.memory_limit_bytes {
                                    Err(SandboxAbort::MemoryLimitExceeded {
                                        used: total_bytes,
                                        limit: job.limits.memory_limit_bytes,
                                    })
                                } else {
                                    response.memory_bytes = total_bytes;
                                    Ok(response)
                                }
                            }
                        }
                        Ok(Err(abort)) => Err(abort),
                        Err(_) => Err(SandboxAbort::RuntimeError(
                            "plugin panicked inside sandbox worker".to_owned(),
                        )),
                    };
                    let _ = job.reply.try_send(outcome);
                }
            })
            .map_err(|err| format!("failed to spawn plugin worker: {err}"))?;
        Ok(Self { tx })
    }
}

pub(super) struct RegisteredPlugin {
    pub(super) manifest: SandboxPluginManifest,
    pub(super) backend: Arc<dyn PluginBackend>,
    pub(super) worker: Option<WorkerHandle>,
    pub(super) lifecycle: DormantLifecycleState,
    pub(super) dormant_queue: DormantEventBuffer,
    pub(super) metrics: PluginMetrics,
    pub(super) total_call_ms: f64,
    pub(super) recent_durations: VecDeque<f64>,
    pub(super) last_response: Option<PluginResponse>,
}

impl RegisteredPlugin {
    pub(super) fn record_duration(&mut self, elapsed_ms: f64) {
        self.metrics.call_count = self.metrics.call_count.saturating_add(1);
        self.total_call_ms += elapsed_ms;
        self.metrics.avg_call_ms = self.total_call_ms / (self.metrics.call_count as f64);
        if elapsed_ms > self.metrics.max_call_ms {
            self.metrics.max_call_ms = elapsed_ms;
        }
        if elapsed_ms > (self.manifest.limits.warning_ms as f64) {
            self.metrics.slow_call_count = self.metrics.slow_call_count.saturating_add(1);
        }
        if self.recent_durations.len() >= LATENCY_WINDOW_CAP {
            self.recent_durations.pop_front();
        }
        self.recent_durations.push_back(elapsed_ms);
        self.metrics.p95_call_ms = compute_p95(&self.recent_durations);
    }

    pub(super) fn record_failure(&mut self, is_timeout: bool, reason: String) {
        if is_timeout {
            self.metrics.timeout_count = self.metrics.timeout_count.saturating_add(1);
        } else {
            self.metrics.failure_count = self.metrics.failure_count.saturating_add(1);
        }
        self.metrics.consecutive_failures = self.metrics.consecutive_failures.saturating_add(1);
        let limit = self.manifest.limits.max_consecutive_failures.max(1);
        if self.metrics.consecutive_failures >= limit {
            self.backend.reclaim();
            self.worker = None;
            self.last_response = None;
            self.dormant_queue.clear();
            self.metrics.memory_bytes = 0;
            let pause_reason = format!(
                "auto-paused after {} consecutive failures/timeouts ({reason})",
                self.metrics.consecutive_failures
            );
            self.lifecycle = DormantLifecycleState::Paused {
                reason: pause_reason.clone(),
            };
            self.metrics.status = PluginRuntimeStatus::Paused {
                reason: pause_reason,
            };
        }
    }

    pub(super) fn release_runtime_state(&mut self) {
        self.backend.reclaim();
        self.worker = None;
        self.last_response = None;
        self.dormant_queue.clear();
        self.metrics.memory_bytes = 0;
    }
}
