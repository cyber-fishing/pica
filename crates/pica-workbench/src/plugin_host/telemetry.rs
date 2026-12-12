use std::collections::VecDeque;

use pica_buffer::Revision;

use super::protocol::SandboxPluginManifest;
use super::{CALL_WARNING_MS, TARGET_LOAD_MS};

/// Lifecycle state of a Layer 1 plugin in [`super::PluginHost`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PluginRuntimeStatus {
    /// Running and ready to accept background invocations.
    Enabled,
    /// Disabled by user; worker stopped and resident memory released (`0 B`).
    Disabled,
    /// Automatically circuit-broken after consecutive timeouts/failures.
    Paused {
        /// Human-readable reason shown in Settings → Plugins.
        reason: String,
    },
}

/// Visual health classification derived from the 4 observable metrics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginHealthSeverity {
    /// Within all target budgets (`load < 20 ms`, `p95/max <= 100 ms`, active).
    Healthy,
    /// Exceeded soft latency or memory threshold (yellow warning in Settings).
    Warning,
    /// Circuit-broken / auto-paused after repeated failures or timeouts.
    Paused,
    /// Disabled by user (zero memory).
    Disabled,
}

/// Live observable telemetry recorded for one plugin (Issue #422 §1).
#[derive(Clone, Debug, PartialEq)]
pub struct PluginMetrics {
    /// Cold load / worker startup latency in milliseconds (target `< 20 ms`).
    pub load_ms: f64,
    /// Total number of completed or attempted calls.
    pub call_count: u64,
    /// Arithmetic mean call duration in milliseconds.
    pub avg_call_ms: f64,
    /// 95th percentile call duration across recent calls in milliseconds.
    pub p95_call_ms: f64,
    /// Maximum observed call duration in milliseconds.
    pub max_call_ms: f64,
    /// Number of calls exceeding the `100 ms` slow-call warning threshold.
    pub slow_call_count: u64,
    /// Estimated current resident memory in bytes (`0` when disabled/paused).
    pub memory_bytes: usize,
    /// Hard per-instance memory ceiling in bytes.
    pub memory_limit_bytes: usize,
    /// Total watchdog timeout or fuel exhaustion aborts.
    pub timeout_count: u64,
    /// Total runtime failures or caught panics.
    pub failure_count: u64,
    /// Current streak of consecutive failures/timeouts (resets to 0 on success).
    pub consecutive_failures: u32,
    /// Current lifecycle state.
    pub status: PluginRuntimeStatus,
}

impl PluginMetrics {
    /// Reason string when the plugin has been auto-paused by the circuit breaker.
    #[must_use]
    pub fn paused_reason(&self) -> Option<&str> {
        match &self.status {
            PluginRuntimeStatus::Paused { reason } => Some(reason.as_str()),
            PluginRuntimeStatus::Enabled | PluginRuntimeStatus::Disabled => None,
        }
    }

    /// Computes overall health severity for UI badges.
    #[must_use]
    pub fn health(&self) -> PluginHealthSeverity {
        match self.status {
            PluginRuntimeStatus::Disabled => PluginHealthSeverity::Disabled,
            PluginRuntimeStatus::Paused { .. } => PluginHealthSeverity::Paused,
            PluginRuntimeStatus::Enabled => {
                let high_memory = self.memory_limit_bytes > 0
                    && self.memory_bytes.saturating_mul(10)
                        >= self.memory_limit_bytes.saturating_mul(8);
                if self.load_ms > TARGET_LOAD_MS
                    || self.p95_call_ms > CALL_WARNING_MS
                    || self.max_call_ms > CALL_WARNING_MS
                    || self.slow_call_count > 0
                    || self.timeout_count > 0
                    || high_memory
                {
                    PluginHealthSeverity::Warning
                } else {
                    PluginHealthSeverity::Healthy
                }
            }
        }
    }
}

/// Read-only snapshot of a registered Layer 1 plugin's metadata and live metrics
/// for Settings UI and CLI inspection.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginSummary {
    /// Plugin manifest metadata.
    pub manifest: SandboxPluginManifest,
    /// Live runtime metrics.
    pub metrics: PluginMetrics,
}

/// Errors returned by [`super::PluginHost`] invocations.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum PluginHostError {
    /// No plugin is registered under `plugin_id`.
    #[error("unknown sandbox plugin '{plugin_id}'")]
    UnknownPlugin {
        /// Missing plugin ID.
        plugin_id: String,
    },
    /// Plugin is currently disabled.
    #[error("sandbox plugin '{plugin_id}' is disabled")]
    Disabled {
        /// Disabled plugin ID.
        plugin_id: String,
    },
    /// Plugin was auto-paused after consecutive failures or timeouts.
    #[error("sandbox plugin '{plugin_id}' is auto-paused: {reason}")]
    Paused {
        /// Paused plugin ID.
        plugin_id: String,
        /// Auto-pause reason.
        reason: String,
    },
    /// Bounded worker queue is saturated; request rejected without blocking UI.
    #[error("sandbox plugin '{plugin_id}' worker queue is full")]
    QueueFull {
        /// Saturated plugin ID.
        plugin_id: String,
    },
    /// Invocation exceeded the watchdog timeout or fuel budget.
    #[error("sandbox plugin '{plugin_id}' timed out after {elapsed_ms:.1} ms")]
    Timeout {
        /// Timed-out plugin ID.
        plugin_id: String,
        /// Wall-clock duration before watchdog abort.
        elapsed_ms: f64,
    },
    /// Invocation failed or panicked inside the worker thread.
    #[error("sandbox plugin '{plugin_id}' failed: {reason}")]
    ExecutionFailed {
        /// Failing plugin ID.
        plugin_id: String,
        /// Error or panic summary.
        reason: String,
    },
    /// Proposal base revision no longer matches the live document revision.
    #[error(
        "proposal from '{plugin_id}' is stale (base revision {expected:?}, current {actual:?})"
    )]
    StaleRevision {
        /// Originating plugin ID.
        plugin_id: String,
        /// Snapshot revision.
        expected: Revision,
        /// Current live revision.
        actual: Revision,
    },
}

pub(super) fn compute_p95(samples: &VecDeque<f64>) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut sorted: Vec<f64> = samples.iter().copied().collect();
    sorted.sort_by(f64::total_cmp);
    let idx = ((sorted.len() * 95).div_ceil(100)).saturating_sub(1);
    sorted.get(idx).copied().unwrap_or(0.0)
}
