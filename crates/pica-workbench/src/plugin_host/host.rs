use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Instant;

use super::LATENCY_WINDOW_CAP;
use super::backend::{
    BuiltinBackendAdapter, DormantEventBuffer, DormantLifecycleState, PluginBackend,
    PluginBackendKind, QueuedPluginEvent, SandboxPlugin, TransactionalExecutionOptions,
};
use super::protocol::{DocumentSnapshot, PluginRequest, PluginResponse, SandboxAbort};
use super::telemetry::{PluginHostError, PluginMetrics, PluginRuntimeStatus, PluginSummary};
use super::worker::{RegisteredPlugin, WorkerHandle, WorkerJob};

/// Isolated background host for Layer 1 sandbox plugins.
pub struct PluginHost {
    plugins: BTreeMap<String, RegisteredPlugin>,
}

impl Default for PluginHost {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginHost {
    /// Creates an empty Layer 1 plugin host.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            plugins: BTreeMap::new(),
        }
    }

    /// Registers a Layer 1 sandbox plugin and spawns its background worker if
    /// `enabled` is `true`, recording cold load latency in `load_ms`.
    ///
    /// # Errors
    ///
    /// Returns [`PluginHostError::ExecutionFailed`] if the worker thread could
    /// not be spawned.
    pub fn register<P: SandboxPlugin>(
        &mut self,
        plugin: P,
        enabled: bool,
    ) -> Result<PluginSummary, PluginHostError> {
        self.register_backend(Arc::new(BuiltinBackendAdapter::new(plugin)), enabled)
    }

    /// Registers any pluggable [`PluginBackend`] (`Builtin`, `Psychoscript`, or
    /// `Wasmi`) and starts its background worker if `enabled` is `true`.
    ///
    /// # Errors
    ///
    /// Returns [`PluginHostError::ExecutionFailed`] if spawning the worker fails.
    pub fn register_backend(
        &mut self,
        backend: Arc<dyn PluginBackend>,
        enabled: bool,
    ) -> Result<PluginSummary, PluginHostError> {
        let start = Instant::now();
        let manifest = backend.manifest();
        let id = manifest.id.clone();
        let worker = if enabled {
            Some(
                WorkerHandle::spawn(Arc::clone(&backend), &id).map_err(|reason| {
                    PluginHostError::ExecutionFailed {
                        plugin_id: id.clone(),
                        reason,
                    }
                })?,
            )
        } else {
            None
        };
        let load_ms = start.elapsed().as_secs_f64() * 1000.0;
        let baseline_mem = if enabled {
            std::mem::size_of::<RegisteredPlugin>()
                + manifest.id.capacity()
                + manifest.name.capacity()
                + manifest.description.capacity()
                + 4096
        } else {
            0
        };
        let metrics = PluginMetrics {
            load_ms,
            call_count: 0,
            avg_call_ms: 0.0,
            p95_call_ms: 0.0,
            max_call_ms: 0.0,
            slow_call_count: 0,
            memory_bytes: baseline_mem,
            memory_limit_bytes: manifest.limits.memory_limit_bytes,
            timeout_count: 0,
            failure_count: 0,
            consecutive_failures: 0,
            status: if enabled {
                PluginRuntimeStatus::Enabled
            } else {
                PluginRuntimeStatus::Disabled
            },
        };
        let lifecycle = if enabled {
            DormantLifecycleState::Active
        } else {
            DormantLifecycleState::Disabled
        };
        let summary = PluginSummary {
            manifest: manifest.clone(),
            metrics: metrics.clone(),
        };
        self.plugins.insert(
            id,
            RegisteredPlugin {
                manifest,
                backend,
                worker,
                lifecycle,
                dormant_queue: DormantEventBuffer::new(),
                metrics,
                total_call_ms: 0.0,
                recent_durations: VecDeque::with_capacity(LATENCY_WINDOW_CAP),
                last_response: None,
            },
        );
        Ok(summary)
    }

    /// Registers a pluggable [`PluginBackend`] in [`DormantLifecycleState::Dormant`]
    /// with zero VM/worker memory or thread overhead at startup; the backend
    /// wakes lazily on its first invocation.
    pub fn register_dormant_backend(&mut self, backend: Arc<dyn PluginBackend>) -> PluginSummary {
        let manifest = backend.manifest();
        let id = manifest.id.clone();
        let metrics = PluginMetrics {
            load_ms: 0.0,
            call_count: 0,
            avg_call_ms: 0.0,
            p95_call_ms: 0.0,
            max_call_ms: 0.0,
            slow_call_count: 0,
            memory_bytes: 0,
            memory_limit_bytes: manifest.limits.memory_limit_bytes,
            timeout_count: 0,
            failure_count: 0,
            consecutive_failures: 0,
            status: PluginRuntimeStatus::Enabled,
        };
        let summary = PluginSummary {
            manifest: manifest.clone(),
            metrics: metrics.clone(),
        };
        self.plugins.insert(
            id,
            RegisteredPlugin {
                manifest,
                backend,
                worker: None,
                lifecycle: DormantLifecycleState::Dormant,
                dormant_queue: DormantEventBuffer::new(),
                metrics,
                total_call_ms: 0.0,
                recent_durations: VecDeque::with_capacity(LATENCY_WINDOW_CAP),
                last_response: None,
            },
        );
        summary
    }

    /// Reclaims an active backend's VM/worker memory after idle timeout, moving
    /// it into [`DormantLifecycleState::IdleReclaimed`] with `0 B` resident memory
    /// so it wakes cleanly on the next invocation.
    pub fn reclaim_idle(&mut self, id: &str) -> bool {
        let Some(entry) = self.plugins.get_mut(id) else {
            return false;
        };
        if !matches!(entry.metrics.status, PluginRuntimeStatus::Enabled) {
            return false;
        }
        entry.backend.reclaim();
        entry.worker = None;
        entry.metrics.memory_bytes = 0;
        entry.lifecycle = DormantLifecycleState::IdleReclaimed;
        true
    }

    /// Returns the current dormant/active lifecycle state of `plugin_id`.
    #[must_use]
    pub fn lifecycle_state(&self, plugin_id: &str) -> Option<&DormantLifecycleState> {
        self.plugins.get(plugin_id).map(|entry| &entry.lifecycle)
    }

    /// Returns the execution backend kind registered for `plugin_id`.
    #[must_use]
    pub fn backend_kind(&self, plugin_id: &str) -> Option<PluginBackendKind> {
        self.plugins
            .get(plugin_id)
            .map(|entry| entry.backend.kind())
    }

    /// Enqueues an event into a dormant plugin's bounded non-reactive queue
    /// without waking its VM.
    pub fn enqueue_dormant_event(
        &mut self,
        plugin_id: &str,
        event: impl Into<String>,
        payload_json: impl Into<String>,
    ) -> bool {
        let Some(entry) = self.plugins.get_mut(plugin_id) else {
            return false;
        };
        if !matches!(
            entry.lifecycle,
            DormantLifecycleState::Dormant | DormantLifecycleState::IdleReclaimed
        ) {
            return false;
        }
        entry.dormant_queue.push(event, payload_json)
    }

    /// Drains all buffered dormant events for `plugin_id` (e.g. upon lazy wake).
    pub fn drain_dormant_events(&mut self, plugin_id: &str) -> Vec<QueuedPluginEvent> {
        self.plugins
            .get_mut(plugin_id)
            .map_or_else(Vec::new, |entry| entry.dormant_queue.drain())
    }

    /// Enables or disables a plugin immediately.
    ///
    /// Disabling terminates the background worker, drops cached responses, and
    /// sets `memory_bytes = 0`. Re-enabling clears any circuit-breaker pause
    /// and spawns a fresh worker thread.
    ///
    /// # Errors
    ///
    /// Returns [`PluginHostError::ExecutionFailed`] if spawning the replacement
    /// worker fails.
    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> Result<bool, PluginHostError> {
        let Some(entry) = self.plugins.get_mut(id) else {
            return Ok(false);
        };
        if !enabled {
            entry.release_runtime_state();
            entry.lifecycle = DormantLifecycleState::Disabled;
            entry.metrics.status = PluginRuntimeStatus::Disabled;
            return Ok(true);
        }
        let start = Instant::now();
        if entry.worker.is_none() {
            entry.worker = Some(
                WorkerHandle::spawn(Arc::clone(&entry.backend), &entry.manifest.id).map_err(
                    |reason| PluginHostError::ExecutionFailed {
                        plugin_id: id.to_owned(),
                        reason,
                    },
                )?,
            );
            entry.metrics.load_ms = start.elapsed().as_secs_f64() * 1000.0;
        }
        entry.metrics.consecutive_failures = 0;
        entry.lifecycle = DormantLifecycleState::Active;
        entry.metrics.status = PluginRuntimeStatus::Enabled;
        if entry.metrics.memory_bytes == 0 {
            entry.metrics.memory_bytes = std::mem::size_of::<RegisteredPlugin>() + 4096;
        }
        Ok(true)
    }

    /// Invokes a registered Layer 1 plugin on its isolated background worker
    /// thread with hard timeout / fuel enforcement and 3-strike circuit breaking.
    ///
    /// # Errors
    ///
    /// Returns [`PluginHostError`] if the plugin is unknown, disabled, paused,
    /// saturated, timed out, or failed.
    pub fn invoke(
        &mut self,
        plugin_id: &str,
        request: PluginRequest,
    ) -> Result<PluginResponse, PluginHostError> {
        self.invoke_with_options(plugin_id, request, TransactionalExecutionOptions::default())
    }

    /// Invokes a registered plugin with explicit [`TransactionalExecutionOptions`]
    /// (waking a dormant backend lazily if needed).
    ///
    /// # Errors
    ///
    /// Returns [`PluginHostError`] if the plugin is unknown, disabled, paused,
    /// saturated, timed out, or failed.
    pub fn invoke_with_options(
        &mut self,
        plugin_id: &str,
        request: PluginRequest,
        options: TransactionalExecutionOptions,
    ) -> Result<PluginResponse, PluginHostError> {
        let Some(entry) = self.plugins.get_mut(plugin_id) else {
            return Err(PluginHostError::UnknownPlugin {
                plugin_id: plugin_id.to_owned(),
            });
        };
        match &entry.metrics.status {
            PluginRuntimeStatus::Disabled => {
                return Err(PluginHostError::Disabled {
                    plugin_id: plugin_id.to_owned(),
                });
            }
            PluginRuntimeStatus::Paused { reason } => {
                return Err(PluginHostError::Paused {
                    plugin_id: plugin_id.to_owned(),
                    reason: reason.clone(),
                });
            }
            PluginRuntimeStatus::Enabled => {}
        }

        if entry.worker.is_none() {
            let wake_start = Instant::now();
            entry.worker = Some(
                WorkerHandle::spawn(Arc::clone(&entry.backend), &entry.manifest.id).map_err(
                    |reason| PluginHostError::ExecutionFailed {
                        plugin_id: plugin_id.to_owned(),
                        reason,
                    },
                )?,
            );
            entry.metrics.load_ms = wake_start.elapsed().as_secs_f64() * 1000.0;
            entry.lifecycle = DormantLifecycleState::Active;
        }

        let limits = entry.manifest.limits;
        let timeout = limits.effective_timeout();
        let cancelled = Arc::new(AtomicBool::new(false));
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let job = WorkerJob {
            request,
            options,
            limits,
            cancelled: Arc::clone(&cancelled),
            reply: reply_tx,
        };

        let start = Instant::now();
        let send_res = match &entry.worker {
            Some(worker) => worker.tx.try_send(job),
            None => {
                return Err(PluginHostError::ExecutionFailed {
                    plugin_id: plugin_id.to_owned(),
                    reason: "worker unavailable".to_owned(),
                });
            }
        };
        if let Err(err) = send_res {
            return match err {
                mpsc::TrySendError::Full(_) => Err(PluginHostError::QueueFull {
                    plugin_id: plugin_id.to_owned(),
                }),
                mpsc::TrySendError::Disconnected(_) => {
                    entry.worker = None;
                    entry.record_failure(false, "worker disconnected".to_owned());
                    Err(PluginHostError::ExecutionFailed {
                        plugin_id: plugin_id.to_owned(),
                        reason: "worker disconnected".to_owned(),
                    })
                }
            };
        }

        match reply_rx.recv_timeout(timeout) {
            Ok(Ok(response)) => {
                let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
                entry.record_duration(elapsed_ms);
                entry.metrics.consecutive_failures = 0;
                entry.metrics.memory_bytes = response.memory_bytes.max(4096);
                entry.last_response = Some(response.clone());
                Ok(response)
            }
            Ok(Err(abort)) => {
                let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
                entry.record_duration(elapsed_ms);
                let is_timeout = matches!(
                    abort,
                    SandboxAbort::FuelExhausted { .. } | SandboxAbort::Cancelled
                );
                let reason = abort.to_string();
                entry.record_failure(is_timeout, reason.clone());
                if is_timeout {
                    Err(PluginHostError::Timeout {
                        plugin_id: plugin_id.to_owned(),
                        elapsed_ms,
                    })
                } else {
                    Err(PluginHostError::ExecutionFailed {
                        plugin_id: plugin_id.to_owned(),
                        reason,
                    })
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                cancelled.store(true, Ordering::SeqCst);
                let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
                entry.record_duration(elapsed_ms);
                // Retire the wedged worker thread so it never blocks subsequent
                // healthy plugin invocations.
                entry.worker = None;
                entry.record_failure(true, format!("watchdog aborted after {elapsed_ms:.1} ms"));
                Err(PluginHostError::Timeout {
                    plugin_id: plugin_id.to_owned(),
                    elapsed_ms,
                })
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
                entry.record_duration(elapsed_ms);
                entry.worker = None;
                entry.record_failure(false, "worker exited unexpectedly".to_owned());
                Err(PluginHostError::ExecutionFailed {
                    plugin_id: plugin_id.to_owned(),
                    reason: "worker exited unexpectedly".to_owned(),
                })
            }
        }
    }

    /// Finds the first enabled Layer 1 plugin claiming fenced block `language`
    /// and renders `body` in its background worker.
    ///
    /// Returns `Ok(None)` when no enabled plugin handles `language`.
    ///
    /// # Errors
    ///
    /// Returns [`PluginHostError`] if the matched plugin fails or times out.
    pub fn render_fenced_block(
        &mut self,
        language: &str,
        body: &str,
    ) -> Result<Option<PluginResponse>, PluginHostError> {
        let target = language.trim().to_ascii_lowercase();
        let matched_id = self.plugins.iter().find_map(|(id, entry)| {
            if matches!(entry.metrics.status, PluginRuntimeStatus::Enabled)
                && entry
                    .manifest
                    .fenced_languages
                    .iter()
                    .any(|lang| lang.eq_ignore_ascii_case(&target))
            {
                Some(id.clone())
            } else {
                None
            }
        });
        let Some(plugin_id) = matched_id else {
            return Ok(None);
        };
        let response = self.invoke(
            &plugin_id,
            PluginRequest::RenderFencedBlock {
                language: target,
                body: body.to_owned(),
            },
        )?;
        Ok(Some(response))
    }

    /// Renders a sidebar panel plugin using a read-only [`DocumentSnapshot`].
    ///
    /// # Errors
    ///
    /// Returns [`PluginHostError`] on failure, timeout, or disabled/paused status.
    pub fn render_panel(
        &mut self,
        plugin_id: &str,
        snapshot: DocumentSnapshot,
    ) -> Result<PluginResponse, PluginHostError> {
        self.invoke(plugin_id, PluginRequest::RenderPanel { snapshot })
    }

    /// Returns metadata and live metrics for all registered Layer 1 plugins.
    #[must_use]
    pub fn summaries(&self) -> Vec<PluginSummary> {
        self.plugins
            .values()
            .map(|entry| PluginSummary {
                manifest: entry.manifest.clone(),
                metrics: entry.metrics.clone(),
            })
            .collect()
    }

    /// Looks up live metrics for one plugin ID.
    #[must_use]
    pub fn metrics(&self, plugin_id: &str) -> Option<&PluginMetrics> {
        self.plugins.get(plugin_id).map(|entry| &entry.metrics)
    }

    /// Returns the most recent cached UI output for a plugin, if enabled.
    #[must_use]
    pub fn last_response(&self, plugin_id: &str) -> Option<&PluginResponse> {
        self.plugins
            .get(plugin_id)
            .and_then(|entry| entry.last_response.as_ref())
    }

    /// Total resident memory across all active Layer 1 plugins in bytes.
    #[must_use]
    pub fn total_memory_bytes(&self) -> usize {
        self.plugins
            .values()
            .map(|entry| entry.metrics.memory_bytes)
            .sum()
    }
}
