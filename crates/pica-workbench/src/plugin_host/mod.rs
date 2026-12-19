//! Layer 1 isolated background plugin sandbox host, declarative native UI
//! protocol (`PluginUiNode`), observable metrics, watchdog/fuel circuit
//! breaker, and pluggable [`PluginBackend`] lifecycle (`Psychoscript` / `Wasmi`).
//!
//! # Architectural Invariants (Issue #422)
//! 1. **Zero plugin code on the main UI thread**: every [`SandboxPlugin`]
//!    executes inside a dedicated background worker thread communicating via
//!    bounded channels.
//! 2. **Read-only document snapshots + `TransactionOrigin::Plugin` proposals**:
//!    plugins receive an immutable [`DocumentSnapshot`] and can only emit
//!    version-checked [`PluginEditProposal`] values.
//! 3. **Hard timeout / fuel watchdog + 3-strike circuit breaker**: runaway or
//!    panicking plugins are aborted within `<= 500 ms` (configurable up to the
//!    `1000 ms` hard protocol ceiling), and 3 consecutive timeouts/failures
//!    automatically pause the plugin and release its memory.
//! 4. **Zero WebView**: plugins return lightweight declarative [`PluginUiNode`]
//!    trees rendered natively by Pica's Rune UI components.

mod backend;
mod host;
mod protocol;
mod svg_sanitize;
mod telemetry;
mod worker;

pub use self::backend::{
    BuiltinBackendAdapter, DormantEventBuffer, DormantLifecycleState, PluginBackend,
    PluginBackendKind, PluginTransactionBatch, PluginTransactionOutcome, QueuedPluginEvent,
    SandboxPlugin, TransactionalExecutionOptions,
};
pub use self::host::PluginHost;
pub use self::protocol::{
    DocumentSnapshot, ExecutionLimits, PluginEditProposal, PluginRequest, PluginResponse,
    PluginUiNode, SandboxAbort, SandboxContext, SandboxPluginManifest, UiTone,
};
pub use self::telemetry::{
    PluginHealthSeverity, PluginHostError, PluginMetrics, PluginRuntimeStatus, PluginSummary,
};
pub use crate::plugin_json::{
    PayloadBudget, PayloadBudgetError, PayloadStats, validate_default_payload_budget,
    validate_payload_budget,
};

/// Default bounded message queue depth between caller and a plugin worker.
pub const PLUGIN_CHANNEL_CAPACITY: usize = 32;
/// Target upper bound for normal plugin cold load time (milliseconds).
pub const TARGET_LOAD_MS: f64 = 20.0;
/// Single-call warning threshold (milliseconds); calls above this are flagged.
pub const CALL_WARNING_MS: f64 = 100.0;
/// Hard protocol abort ceiling (milliseconds).
pub const HARD_TIMEOUT_CEILING_MS: u64 = 1000;
/// Default watchdog timeout (milliseconds), strictly `<= 500 ms`.
pub const DEFAULT_WATCHDOG_TIMEOUT_MS: u64 = 400;
/// Default per-instance memory hard limit (16 MiB).
pub const DEFAULT_MEMORY_LIMIT_BYTES: usize = 16 * 1024 * 1024;
/// Default instruction/step fuel budget per invocation.
pub const DEFAULT_MAX_FUEL: u64 = 500_000;
/// Consecutive failures/timeouts before the circuit breaker pauses a plugin.
pub const DEFAULT_MAX_CONSECUTIVE_FAILURES: u32 = 3;
/// Sliding window length for P95 latency calculation.
const LATENCY_WINDOW_CAP: usize = 256;

#[cfg(test)]
#[path = "../plugin_host_tests.rs"]
mod tests;
