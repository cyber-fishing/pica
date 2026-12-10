//! Layer 1 isolated background plugin sandbox host, declarative native UI
//! protocol (`PluginUiNode`), observable metrics, watchdog/fuel circuit
//! breaker, and built-in reference plugins.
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

use std::collections::{BTreeMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use pica_buffer::{BufferOffset, Revision, TextEdit, Transaction, TransactionOrigin, UndoPolicy};
use pica_settings::PluginSettings;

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

/// Stable ID of the built-in Layer 1 reference fenced-block renderer plugin.
pub const SAMPLE_CALLOUT_CARD_ID: &str = "pica.sample.callout-card";
/// Stable ID of the built-in Layer 1 reference document statistics panel plugin.
pub const SAMPLE_DOC_STATS_ID: &str = "pica.sample.doc-stats";

/// Resource limits and circuit-breaker thresholds enforced for a Layer 1 plugin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecutionLimits {
    /// Maximum fuel units per invocation.
    pub max_fuel: u64,
    /// Slow-call warning threshold in milliseconds (default 100 ms).
    pub warning_ms: u64,
    /// Hard wall-clock timeout in milliseconds (clamped to [`HARD_TIMEOUT_CEILING_MS`]).
    pub timeout_ms: u64,
    /// Hard memory ceiling per plugin instance in bytes (default 16 MiB).
    pub memory_limit_bytes: usize,
    /// Consecutive failures/timeouts before auto-pausing (default 3).
    pub max_consecutive_failures: u32,
}

impl Default for ExecutionLimits {
    fn default() -> Self {
        Self {
            max_fuel: DEFAULT_MAX_FUEL,
            warning_ms: 100,
            timeout_ms: DEFAULT_WATCHDOG_TIMEOUT_MS,
            memory_limit_bytes: DEFAULT_MEMORY_LIMIT_BYTES,
            max_consecutive_failures: DEFAULT_MAX_CONSECUTIVE_FAILURES,
        }
    }
}

impl ExecutionLimits {
    /// Effective wall-clock timeout clamped to `[10 ms, 1000 ms]`.
    #[must_use]
    pub fn effective_timeout(self) -> Duration {
        Duration::from_millis(self.timeout_ms.clamp(10, HARD_TIMEOUT_CEILING_MS))
    }
}

/// Capabilities declared by a Layer 1 sandbox plugin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SandboxPluginManifest {
    /// Stable reverse-DNS plugin identifier.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Version string.
    pub version: String,
    /// Short user-facing description.
    pub description: String,
    /// Architecture tier (`1` for sandboxed Layer 1 plugins).
    pub layer: u8,
    /// Fenced code block info strings handled by this plugin (e.g. `callout-card`).
    pub fenced_languages: Vec<String>,
    /// Optional sidebar panel title contributed by this plugin.
    pub panel_title: Option<String>,
    /// Explicit permission scopes (e.g. `doc.read`, `ui.panel`, `doc.propose_edit`).
    pub permissions: Vec<String>,
    /// Enforced resource limits.
    pub limits: ExecutionLimits,
}

/// Read-only snapshot of a document passed to background plugins.
///
/// Plugins never receive a mutable handle or hold any main-thread lock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentSnapshot {
    /// Workspace-relative or logical document path.
    pub path: String,
    /// Exact buffer revision from which `text` was captured.
    pub revision: Revision,
    /// Immutable UTF-8 text snapshot shared across worker invocations.
    pub text: Arc<str>,
    /// Optional document title or frontmatter title.
    pub title: Option<String>,
}

impl DocumentSnapshot {
    /// Constructs a new read-only snapshot from any string-like text.
    #[must_use]
    pub fn new(path: impl Into<String>, revision: Revision, text: impl Into<Arc<str>>) -> Self {
        Self {
            path: path.into(),
            revision,
            text: text.into(),
            title: None,
        }
    }
}

/// Structured edit proposal produced by a Layer 1 plugin against a snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginEditProposal {
    /// Originating plugin identifier.
    pub plugin_id: String,
    /// Snapshot revision the edits were computed against.
    pub base_revision: Revision,
    /// Short user-facing description of the proposed edit.
    pub summary: String,
    /// Non-overlapping edits in pre-edit byte coordinates.
    pub edits: Vec<TextEdit>,
}

impl PluginEditProposal {
    /// Checks whether the proposal still matches the document's live revision.
    ///
    /// # Errors
    ///
    /// Returns [`PluginHostError::StaleRevision`] when the document moved on
    /// while the background plugin was running.
    pub fn validate_revision(&self, current: Revision) -> Result<(), PluginHostError> {
        if self.base_revision != current {
            return Err(PluginHostError::StaleRevision {
                plugin_id: self.plugin_id.clone(),
                expected: self.base_revision,
                actual: current,
            });
        }
        Ok(())
    }

    /// Converts this proposal into an atomic [`Transaction`] attributed to
    /// [`TransactionOrigin::Plugin`].
    #[must_use]
    pub fn into_transaction(&self) -> Transaction {
        Transaction::new(self.edits.clone())
            .with_undo_policy(UndoPolicy::Boundary)
            .with_origin(TransactionOrigin::Plugin {
                plugin_id: self.plugin_id.clone(),
            })
    }
}

/// Semantic visual tone mapped to Pica's native Rune theme tokens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum UiTone {
    /// Primary body ink.
    #[default]
    Default,
    /// Muted secondary ink.
    Muted,
    /// Active workbench accent color.
    Accent,
    /// Positive / saved tone.
    Success,
    /// Caution / slow-plugin warning tone.
    Warning,
    /// Error / circuit-breaker danger tone.
    Danger,
}

/// Declarative, WebView-free native UI tree returned by Layer 1 plugins and
/// rendered directly by Pica's Rune components.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PluginUiNode {
    /// Structured surface card with optional title, subtitle, badge, and children.
    Card {
        /// Card heading.
        title: String,
        /// Optional muted subtitle.
        subtitle: Option<String>,
        /// Optional status pill label.
        badge: Option<String>,
        /// Visual accent tone.
        tone: UiTone,
        /// Nested native UI nodes.
        children: Vec<PluginUiNode>,
    },
    /// Vertical list of child nodes.
    List {
        /// List item nodes.
        items: Vec<PluginUiNode>,
    },
    /// Horizontal row of child nodes.
    Row {
        /// Row child nodes.
        children: Vec<PluginUiNode>,
    },
    /// Plain native text span.
    Text {
        /// Text content.
        content: String,
        /// Visual tone.
        tone: UiTone,
        /// Emphasized weight.
        bold: bool,
    },
    /// Compact pill badge.
    Badge {
        /// Badge text.
        label: String,
        /// Visual tone.
        tone: UiTone,
    },
    /// Declarative action trigger button (handled by host, never raw JS).
    Button {
        /// Stable action element ID.
        id: String,
        /// Visible button text.
        label: String,
        /// Host-dispatched plugin action name.
        action: String,
    },
    /// Compact key-value metric row.
    KeyValue {
        /// Metric label.
        key: String,
        /// Formatted metric value.
        value: String,
        /// Visual tone for value.
        tone: UiTone,
    },
    /// Lightweight Markdown fragment rendered via Pica's native styling.
    MarkdownFragment {
        /// Markdown text fragment.
        markdown: String,
    },
    /// Sanitized static vector SVG markup (no `<script>`, no event handlers).
    Svg {
        /// Logical width in pixels.
        width: u32,
        /// Logical height in pixels.
        height: u32,
        /// Sanitized SVG markup.
        markup: String,
    },
}

impl PluginUiNode {
    /// Estimates heap + stack footprint in bytes for memory accounting.
    #[must_use]
    pub fn estimated_bytes(&self) -> usize {
        let base = std::mem::size_of::<Self>();
        match self {
            Self::Card {
                title,
                subtitle,
                badge,
                children,
                ..
            } => {
                base + title.capacity()
                    + subtitle.as_ref().map_or(0, String::capacity)
                    + badge.as_ref().map_or(0, String::capacity)
                    + children.iter().map(Self::estimated_bytes).sum::<usize>()
            }
            Self::List { items } => base + items.iter().map(Self::estimated_bytes).sum::<usize>(),
            Self::Row { children } => {
                base + children.iter().map(Self::estimated_bytes).sum::<usize>()
            }
            Self::Text { content, .. } => base + content.capacity(),
            Self::Badge { label, .. } => base + label.capacity(),
            Self::Button { id, label, action } => {
                base + id.capacity() + label.capacity() + action.capacity()
            }
            Self::KeyValue { key, value, .. } => base + key.capacity() + value.capacity(),
            Self::MarkdownFragment { markdown } => base + markdown.capacity(),
            Self::Svg { markup, .. } => base + markup.capacity(),
        }
    }

    /// Validates that no [`PluginUiNode::Svg`] subtree contains active script
    /// content or inline event handlers, and caps node nesting depth.
    ///
    /// # Errors
    ///
    /// Returns [`SandboxAbort::InvalidUi`] if unsafe markup or excessive depth
    /// is detected.
    pub fn validate(&self) -> Result<(), SandboxAbort> {
        self.validate_depth(0)
    }

    fn validate_depth(&self, depth: usize) -> Result<(), SandboxAbort> {
        const MAX_DEPTH: usize = 16;
        if depth > MAX_DEPTH {
            return Err(SandboxAbort::InvalidUi(
                "UI tree exceeded maximum nesting depth of 16".to_owned(),
            ));
        }
        match self {
            Self::Card { children, .. } | Self::Row { children } => {
                for child in children {
                    child.validate_depth(depth + 1)?;
                }
            }
            Self::List { items } => {
                for item in items {
                    item.validate_depth(depth + 1)?;
                }
            }
            Self::Svg { markup, .. } => {
                let lower = markup.to_ascii_lowercase();
                if lower.contains("<script")
                    || lower.contains("javascript:")
                    || lower.contains("onload=")
                    || lower.contains("onclick=")
                    || lower.contains("onerror=")
                    || lower.contains("<foreignobject")
                {
                    return Err(SandboxAbort::InvalidUi(
                        "SVG node contains forbidden script or event handler markup".to_owned(),
                    ));
                }
            }
            Self::Text { .. }
            | Self::Badge { .. }
            | Self::Button { .. }
            | Self::KeyValue { .. }
            | Self::MarkdownFragment { .. } => {}
        }
        Ok(())
    }
}

/// Request dispatched to a Layer 1 sandbox plugin on its background worker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PluginRequest {
    /// Render a custom fenced code block (e.g. ` ```callout-card `).
    RenderFencedBlock {
        /// Fenced block info language string.
        language: String,
        /// Raw body inside the fence.
        body: String,
    },
    /// Render a sidebar/workspace panel from a read-only document snapshot.
    RenderPanel {
        /// Read-only document snapshot.
        snapshot: DocumentSnapshot,
    },
    /// Handle a declarative button action emitted by a previous UI node.
    Action {
        /// Action name from [`PluginUiNode::Button::action`].
        action: String,
        /// Current read-only document snapshot.
        snapshot: DocumentSnapshot,
    },
}

/// Output returned by a Layer 1 sandbox plugin invocation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PluginResponse {
    /// Optional declarative native UI tree.
    pub ui: Option<PluginUiNode>,
    /// Optional version-checked edit proposals (`TransactionOrigin::Plugin`).
    pub proposals: Vec<PluginEditProposal>,
    /// Estimated resident memory held by the plugin after this call (bytes).
    pub memory_bytes: usize,
}

/// Abort reason raised inside a sandboxed worker execution.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SandboxAbort {
    /// Cooperative fuel budget reached zero.
    #[error("plugin exceeded fuel budget ({limit} units)")]
    FuelExhausted {
        /// Configured fuel limit.
        limit: u64,
    },
    /// Watchdog cancelled the invocation after exceeding the timeout.
    #[error("plugin cancelled by watchdog timeout")]
    Cancelled,
    /// Per-instance memory ceiling was exceeded.
    #[error("plugin exceeded memory limit ({used} > {limit} bytes)")]
    MemoryLimitExceeded {
        /// Attempted memory usage in bytes.
        used: usize,
        /// Configured ceiling in bytes.
        limit: usize,
    },
    /// Plugin returned invalid or unsafe UI markup.
    #[error("invalid plugin UI output: {0}")]
    InvalidUi(String),
    /// Plugin returned a domain/runtime error.
    #[error("plugin execution error: {0}")]
    RuntimeError(String),
}

/// Execution guardrails passed to a plugin on its background worker thread.
pub struct SandboxContext {
    cancelled: Arc<AtomicBool>,
    fuel_used: AtomicU64,
    max_fuel: u64,
    memory_used: AtomicUsize,
    memory_limit_bytes: usize,
    started_at: Instant,
    timeout: Duration,
}

impl SandboxContext {
    fn new(limits: ExecutionLimits, cancelled: Arc<AtomicBool>) -> Self {
        Self {
            cancelled,
            fuel_used: AtomicU64::new(0),
            max_fuel: limits.max_fuel,
            memory_used: AtomicUsize::new(0),
            memory_limit_bytes: limits.memory_limit_bytes,
            started_at: Instant::now(),
            timeout: limits.effective_timeout(),
        }
    }

    /// Consumes `units` of execution fuel and checks cancellation + wall-clock
    /// deadline.
    ///
    /// # Errors
    ///
    /// Returns [`SandboxAbort::Cancelled`] or [`SandboxAbort::FuelExhausted`].
    pub fn consume_fuel(&self, units: u64) -> Result<(), SandboxAbort> {
        if self.cancelled.load(Ordering::Relaxed) || self.started_at.elapsed() >= self.timeout {
            return Err(SandboxAbort::Cancelled);
        }
        let next = self.fuel_used.fetch_add(units, Ordering::Relaxed) + units;
        if next > self.max_fuel {
            return Err(SandboxAbort::FuelExhausted {
                limit: self.max_fuel,
            });
        }
        Ok(())
    }

    /// Checks whether the watchdog has requested cancellation.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed) || self.started_at.elapsed() >= self.timeout
    }

    /// Accounts for `bytes` of working memory and enforces the per-instance
    /// hard memory ceiling.
    ///
    /// # Errors
    ///
    /// Returns [`SandboxAbort::MemoryLimitExceeded`] if the ceiling is breached.
    pub fn track_allocation(&self, bytes: usize) -> Result<(), SandboxAbort> {
        let next = self.memory_used.fetch_add(bytes, Ordering::Relaxed) + bytes;
        if next > self.memory_limit_bytes {
            return Err(SandboxAbort::MemoryLimitExceeded {
                used: next,
                limit: self.memory_limit_bytes,
            });
        }
        Ok(())
    }

    /// Total memory tracked during this invocation.
    #[must_use]
    pub fn tracked_memory_bytes(&self) -> usize {
        self.memory_used.load(Ordering::Relaxed)
    }

    /// Elapsed wall-clock time since invocation start in milliseconds.
    #[must_use]
    pub fn elapsed_ms(&self) -> f64 {
        self.started_at.elapsed().as_secs_f64() * 1000.0
    }
}

/// Trait implemented by every Layer 1 sandbox plugin (whether native reference
/// prototype or future Wasmtime Component adapter).
pub trait SandboxPlugin: Send + Sync + 'static {
    /// Immutable manifest describing ID, contribution points, and resource limits.
    fn manifest(&self) -> SandboxPluginManifest;

    /// Executes one request strictly on a background worker thread.
    ///
    /// # Errors
    ///
    /// Returns [`SandboxAbort`] on fuel exhaustion, cancellation, memory limit,
    /// or domain error.
    fn handle(
        &self,
        request: &PluginRequest,
        ctx: &SandboxContext,
    ) -> Result<PluginResponse, SandboxAbort>;
}

/// Lifecycle state of a Layer 1 plugin in [`PluginHost`].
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

/// Errors returned by [`PluginHost`] invocations.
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

struct WorkerJob {
    request: PluginRequest,
    limits: ExecutionLimits,
    cancelled: Arc<AtomicBool>,
    reply: mpsc::SyncSender<Result<PluginResponse, SandboxAbort>>,
}

struct WorkerHandle {
    tx: mpsc::SyncSender<WorkerJob>,
}

impl WorkerHandle {
    fn spawn(plugin: Arc<dyn SandboxPlugin>, id: &str) -> Result<Self, String> {
        let (tx, rx) = mpsc::sync_channel::<WorkerJob>(PLUGIN_CHANNEL_CAPACITY);
        let thread_name = format!("pica-plugin-{id}");
        thread::Builder::new()
            .name(thread_name)
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    let ctx = SandboxContext::new(job.limits, Arc::clone(&job.cancelled));
                    let outcome = match catch_unwind(AssertUnwindSafe(|| {
                        plugin.handle(&job.request, &ctx)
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

struct RegisteredPlugin {
    manifest: SandboxPluginManifest,
    plugin: Arc<dyn SandboxPlugin>,
    worker: Option<WorkerHandle>,
    metrics: PluginMetrics,
    total_call_ms: f64,
    recent_durations: VecDeque<f64>,
    last_response: Option<PluginResponse>,
}

impl RegisteredPlugin {
    fn record_duration(&mut self, elapsed_ms: f64) {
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

    fn record_failure(&mut self, is_timeout: bool, reason: String) {
        if is_timeout {
            self.metrics.timeout_count = self.metrics.timeout_count.saturating_add(1);
        } else {
            self.metrics.failure_count = self.metrics.failure_count.saturating_add(1);
        }
        self.metrics.consecutive_failures = self.metrics.consecutive_failures.saturating_add(1);
        let limit = self.manifest.limits.max_consecutive_failures.max(1);
        if self.metrics.consecutive_failures >= limit {
            self.worker = None;
            self.last_response = None;
            self.metrics.memory_bytes = 0;
            self.metrics.status = PluginRuntimeStatus::Paused {
                reason: format!(
                    "auto-paused after {} consecutive failures/timeouts ({reason})",
                    self.metrics.consecutive_failures
                ),
            };
        }
    }

    fn release_runtime_state(&mut self) {
        self.worker = None;
        self.last_response = None;
        self.metrics.memory_bytes = 0;
    }
}

fn compute_p95(samples: &VecDeque<f64>) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut sorted: Vec<f64> = samples.iter().copied().collect();
    sorted.sort_by(f64::total_cmp);
    let idx = ((sorted.len() * 95).div_ceil(100)).saturating_sub(1);
    sorted.get(idx).copied().unwrap_or(0.0)
}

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

    /// Creates a host pre-populated with Pica's 2 built-in reference Layer 1
    /// sandbox plugins (`pica.sample.callout-card` and `pica.sample.doc-stats`),
    /// honoring `[plugins]` toggles from `settings`.
    #[must_use]
    pub fn with_builtin_samples(settings: &PluginSettings) -> Self {
        let mut host = Self::new();
        let callout_enabled = settings
            .explicit_enabled(SAMPLE_CALLOUT_CARD_ID)
            .unwrap_or(true);
        let stats_enabled = settings
            .explicit_enabled(SAMPLE_DOC_STATS_ID)
            .unwrap_or(true);
        let _ = host.register(CalloutCardPlugin::new(), callout_enabled);
        let _ = host.register(DocStatsPlugin::new(), stats_enabled);
        host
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
        let start = Instant::now();
        let manifest = plugin.manifest();
        let id = manifest.id.clone();
        let arc_plugin: Arc<dyn SandboxPlugin> = Arc::new(plugin);
        let worker = if enabled {
            Some(
                WorkerHandle::spawn(Arc::clone(&arc_plugin), &id).map_err(|reason| {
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
        let summary = PluginSummary {
            manifest: manifest.clone(),
            metrics: metrics.clone(),
        };
        self.plugins.insert(
            id,
            RegisteredPlugin {
                manifest,
                plugin: arc_plugin,
                worker,
                metrics,
                total_call_ms: 0.0,
                recent_durations: VecDeque::with_capacity(LATENCY_WINDOW_CAP),
                last_response: None,
            },
        );
        Ok(summary)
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
            entry.metrics.status = PluginRuntimeStatus::Disabled;
            return Ok(true);
        }
        let start = Instant::now();
        if entry.worker.is_none() {
            entry.worker = Some(
                WorkerHandle::spawn(Arc::clone(&entry.plugin), &entry.manifest.id).map_err(
                    |reason| PluginHostError::ExecutionFailed {
                        plugin_id: id.to_owned(),
                        reason,
                    },
                )?,
            );
            entry.metrics.load_ms = start.elapsed().as_secs_f64() * 1000.0;
        }
        entry.metrics.consecutive_failures = 0;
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
            entry.worker = Some(
                WorkerHandle::spawn(Arc::clone(&entry.plugin), &entry.manifest.id).map_err(
                    |reason| PluginHostError::ExecutionFailed {
                        plugin_id: plugin_id.to_owned(),
                        reason,
                    },
                )?,
            );
        }

        let limits = entry.manifest.limits;
        let timeout = limits.effective_timeout();
        let cancelled = Arc::new(AtomicBool::new(false));
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let job = WorkerJob {
            request,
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

/// Built-in Layer 1 Reference Plugin #1: custom `callout-card` / `stat-card`
/// fenced code block renderer returning declarative native [`PluginUiNode`]s.
pub struct CalloutCardPlugin;

impl Default for CalloutCardPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl CalloutCardPlugin {
    /// Creates the built-in callout/stat fenced-block plugin.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl SandboxPlugin for CalloutCardPlugin {
    fn manifest(&self) -> SandboxPluginManifest {
        SandboxPluginManifest {
            id: SAMPLE_CALLOUT_CARD_ID.to_owned(),
            name: "Callout & Stat Cards".to_owned(),
            version: "1.0.0".to_owned(),
            description:
                "Renders ```callout-card and ```stat-card fenced blocks into native Rune cards."
                    .to_owned(),
            layer: 1,
            fenced_languages: vec!["callout-card".to_owned(), "stat-card".to_owned()],
            panel_title: None,
            permissions: vec!["ui.fenced_block".to_owned()],
            limits: ExecutionLimits::default(),
        }
    }

    fn handle(
        &self,
        request: &PluginRequest,
        ctx: &SandboxContext,
    ) -> Result<PluginResponse, SandboxAbort> {
        let PluginRequest::RenderFencedBlock { language, body } = request else {
            return Err(SandboxAbort::RuntimeError(
                "callout-card only handles RenderFencedBlock requests".to_owned(),
            ));
        };
        ctx.consume_fuel(16)?;
        ctx.track_allocation(body.len().saturating_add(512))?;

        let mut title = if language == "stat-card" {
            "Summary".to_owned()
        } else {
            "Callout".to_owned()
        };
        let mut subtitle: Option<String> = None;
        let mut badge: Option<String> = None;
        let mut tone = UiTone::Accent;
        let mut metrics: Vec<(String, String)> = Vec::new();
        let mut markdown_lines: Vec<String> = Vec::new();

        for line in body.lines() {
            ctx.consume_fuel(8)?;
            let trimmed = line.trim();
            if let Some(val) = trimmed.strip_prefix("title:") {
                let v = val.trim();
                if !v.is_empty() {
                    title = v.to_owned();
                }
            } else if let Some(val) = trimmed.strip_prefix("subtitle:") {
                let v = val.trim();
                if !v.is_empty() {
                    subtitle = Some(v.to_owned());
                }
            } else if let Some(val) = trimmed.strip_prefix("badge:") {
                let v = val.trim();
                if !v.is_empty() {
                    badge = Some(v.to_owned());
                }
            } else if let Some(val) = trimmed.strip_prefix("tone:") {
                tone = match val.trim().to_ascii_lowercase().as_str() {
                    "muted" => UiTone::Muted,
                    "success" | "ok" => UiTone::Success,
                    "warning" | "warn" => UiTone::Warning,
                    "danger" | "error" => UiTone::Danger,
                    "default" => UiTone::Default,
                    _ => UiTone::Accent,
                };
            } else if let Some(val) = trimmed.strip_prefix("metric:")
                && let Some((k, v)) = val.split_once('=')
            {
                metrics.push((k.trim().to_owned(), v.trim().to_owned()));
            } else if !trimmed.is_empty() || !markdown_lines.is_empty() {
                markdown_lines.push(line.to_owned());
            }
        }

        let mut children = Vec::new();
        for (k, v) in metrics {
            children.push(PluginUiNode::KeyValue {
                key: k,
                value: v,
                tone,
            });
        }
        let body_md = markdown_lines.join("\n").trim().to_owned();
        if !body_md.is_empty() {
            children.push(PluginUiNode::MarkdownFragment { markdown: body_md });
        }

        let ui = PluginUiNode::Card {
            title,
            subtitle,
            badge,
            tone,
            children,
        };
        let memory_bytes = ui.estimated_bytes().saturating_add(4096);
        Ok(PluginResponse {
            ui: Some(ui),
            proposals: Vec::new(),
            memory_bytes,
        })
    }
}

/// Built-in Layer 1 Reference Plugin #2: read-only document word, CJK, heading,
/// code-block, and reading-time sidebar panel plugin.
pub struct DocStatsPlugin;

impl Default for DocStatsPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl DocStatsPlugin {
    /// Creates the built-in document statistics sidebar panel plugin.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

#[derive(Debug, Default)]
struct DocumentMetrics {
    cjk_chars: usize,
    latin_words: usize,
    headings: usize,
    code_blocks: usize,
    links: usize,
    paragraphs: usize,
    reading_minutes: usize,
}

fn analyze_markdown(text: &str, ctx: &SandboxContext) -> Result<DocumentMetrics, SandboxAbort> {
    let mut stats = DocumentMetrics::default();
    let mut in_fence = false;
    let mut in_paragraph = false;
    let mut in_latin_word = false;

    for line in text.lines() {
        ctx.consume_fuel(12)?;
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            if !in_fence {
                stats.code_blocks += 1;
            }
            in_fence = !in_fence;
            in_paragraph = false;
            continue;
        }
        if !in_fence && trimmed.starts_with('#') {
            let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
            if hashes <= 6 && trimmed.as_bytes().get(hashes) == Some(&b' ') {
                stats.headings += 1;
                in_paragraph = false;
            }
        }
        if trimmed.is_empty() {
            in_paragraph = false;
        } else if !in_fence && !in_paragraph {
            stats.paragraphs += 1;
            in_paragraph = true;
        }
        if !in_fence {
            stats.links += line.matches("](").count();
        }
        for ch in line.chars() {
            if is_cjk(ch) {
                stats.cjk_chars += 1;
                in_latin_word = false;
            } else if ch.is_alphanumeric() {
                if !in_latin_word {
                    stats.latin_words += 1;
                    in_latin_word = true;
                }
            } else {
                in_latin_word = false;
            }
        }
        in_latin_word = false;
    }

    // Standard reading pace: ~300 CJK characters/min + ~220 Latin words/min.
    let minutes_f = (stats.cjk_chars as f64) / 300.0 + (stats.latin_words as f64) / 220.0;
    stats.reading_minutes = if stats.cjk_chars == 0 && stats.latin_words == 0 {
        0
    } else {
        (minutes_f.ceil() as usize).max(1)
    };
    Ok(stats)
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0xF900..=0xFAFF | 0x3040..=0x30FF | 0xAC00..=0xD7AF
    )
}

impl SandboxPlugin for DocStatsPlugin {
    fn manifest(&self) -> SandboxPluginManifest {
        SandboxPluginManifest {
            id: SAMPLE_DOC_STATS_ID.to_owned(),
            name: "Document Reading Stats".to_owned(),
            version: "1.0.0".to_owned(),
            description:
                "Computes live CJK/word counts, headings, code blocks, and reading time in a background worker."
                    .to_owned(),
            layer: 1,
            fenced_languages: Vec::new(),
            panel_title: Some("Document Stats".to_owned()),
            permissions: vec![
                "doc.read".to_owned(),
                "ui.panel".to_owned(),
                "doc.propose_edit".to_owned(),
            ],
            limits: ExecutionLimits::default(),
        }
    }

    fn handle(
        &self,
        request: &PluginRequest,
        ctx: &SandboxContext,
    ) -> Result<PluginResponse, SandboxAbort> {
        match request {
            PluginRequest::RenderPanel { snapshot } => {
                ctx.consume_fuel(16)?;
                ctx.track_allocation(snapshot.text.len().min(65_536).saturating_add(1024))?;
                let stats = analyze_markdown(&snapshot.text, ctx)?;
                let total_units = stats.cjk_chars + stats.latin_words;
                let ui = PluginUiNode::Card {
                    title: snapshot
                        .title
                        .clone()
                        .unwrap_or_else(|| snapshot.path.clone()),
                    subtitle: Some(format!("Revision {}", snapshot.revision.get())),
                    badge: Some(format!("{} min read", stats.reading_minutes)),
                    tone: UiTone::Accent,
                    children: vec![
                        PluginUiNode::Row {
                            children: vec![
                                PluginUiNode::Badge {
                                    label: format!("{total_units} words/CJK"),
                                    tone: UiTone::Accent,
                                },
                                PluginUiNode::Badge {
                                    label: format!("{} headings", stats.headings),
                                    tone: UiTone::Muted,
                                },
                                PluginUiNode::Badge {
                                    label: format!("{} code blocks", stats.code_blocks),
                                    tone: UiTone::Muted,
                                },
                            ],
                        },
                        PluginUiNode::KeyValue {
                            key: "CJK Characters".to_owned(),
                            value: stats.cjk_chars.to_string(),
                            tone: UiTone::Default,
                        },
                        PluginUiNode::KeyValue {
                            key: "Latin Words".to_owned(),
                            value: stats.latin_words.to_string(),
                            tone: UiTone::Default,
                        },
                        PluginUiNode::KeyValue {
                            key: "Paragraphs".to_owned(),
                            value: stats.paragraphs.to_string(),
                            tone: UiTone::Default,
                        },
                        PluginUiNode::KeyValue {
                            key: "Links".to_owned(),
                            value: stats.links.to_string(),
                            tone: UiTone::Default,
                        },
                        PluginUiNode::Button {
                            id: "doc-stats-insert-reading-time".to_owned(),
                            label: "Propose reading-time note".to_owned(),
                            action: "insert_reading_time".to_owned(),
                        },
                    ],
                };
                let memory_bytes = ui.estimated_bytes().saturating_add(4096);
                Ok(PluginResponse {
                    ui: Some(ui),
                    proposals: Vec::new(),
                    memory_bytes,
                })
            }
            PluginRequest::Action { action, snapshot } => {
                if action != "insert_reading_time" {
                    return Err(SandboxAbort::RuntimeError(format!(
                        "unsupported action '{action}'"
                    )));
                }
                let stats = analyze_markdown(&snapshot.text, ctx)?;
                let banner = format!(
                    "> Reading time: ~{} min ({} words / {} CJK chars)\n\n",
                    stats.reading_minutes, stats.latin_words, stats.cjk_chars
                );
                let proposal = PluginEditProposal {
                    plugin_id: SAMPLE_DOC_STATS_ID.to_owned(),
                    base_revision: snapshot.revision,
                    summary: "Insert estimated reading time banner".to_owned(),
                    edits: vec![TextEdit::insert(BufferOffset::new(0), banner)],
                };
                Ok(PluginResponse {
                    ui: None,
                    proposals: vec![proposal],
                    memory_bytes: 4096,
                })
            }
            PluginRequest::RenderFencedBlock { .. } => Err(SandboxAbort::RuntimeError(
                "doc-stats does not render fenced blocks".to_owned(),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pica_buffer::{Rope, SelectionSet};

    struct ThreadIdProbePlugin {
        caller_thread: thread::ThreadId,
    }

    impl SandboxPlugin for ThreadIdProbePlugin {
        fn manifest(&self) -> SandboxPluginManifest {
            SandboxPluginManifest {
                id: "test.thread-probe".to_owned(),
                name: "Thread Probe".to_owned(),
                version: "0.1.0".to_owned(),
                description: "Verifies execution off the caller thread.".to_owned(),
                layer: 1,
                fenced_languages: vec!["probe".to_owned()],
                panel_title: None,
                permissions: vec!["ui.fenced_block".to_owned()],
                limits: ExecutionLimits::default(),
            }
        }

        fn handle(
            &self,
            _request: &PluginRequest,
            ctx: &SandboxContext,
        ) -> Result<PluginResponse, SandboxAbort> {
            ctx.consume_fuel(1)?;
            assert_ne!(
                thread::current().id(),
                self.caller_thread,
                "plugin must NEVER execute on the main/caller thread"
            );
            Ok(PluginResponse {
                ui: Some(PluginUiNode::Text {
                    content: "background-ok".to_owned(),
                    tone: UiTone::Success,
                    bold: false,
                }),
                proposals: Vec::new(),
                memory_bytes: 4096,
            })
        }
    }

    struct CooperativeInfiniteLoopPlugin;

    impl SandboxPlugin for CooperativeInfiniteLoopPlugin {
        fn manifest(&self) -> SandboxPluginManifest {
            SandboxPluginManifest {
                id: "test.loop-fuel".to_owned(),
                name: "Cooperative Infinite Loop".to_owned(),
                version: "0.1.0".to_owned(),
                description: "Spins consuming fuel until aborted.".to_owned(),
                layer: 1,
                fenced_languages: vec!["loop-fuel".to_owned()],
                panel_title: None,
                permissions: Vec::new(),
                limits: ExecutionLimits {
                    max_fuel: 20_000,
                    timeout_ms: 250,
                    ..ExecutionLimits::default()
                },
            }
        }

        fn handle(
            &self,
            _request: &PluginRequest,
            ctx: &SandboxContext,
        ) -> Result<PluginResponse, SandboxAbort> {
            loop {
                ctx.consume_fuel(10)?;
            }
        }
    }

    struct UncooperativeInfiniteLoopPlugin;

    impl SandboxPlugin for UncooperativeInfiniteLoopPlugin {
        fn manifest(&self) -> SandboxPluginManifest {
            SandboxPluginManifest {
                id: "test.loop-watchdog".to_owned(),
                name: "Uncooperative Infinite Loop".to_owned(),
                version: "0.1.0".to_owned(),
                description: "Ignores fuel and sleeps/loops until watchdog trips.".to_owned(),
                layer: 1,
                fenced_languages: vec!["loop-watchdog".to_owned()],
                panel_title: None,
                permissions: Vec::new(),
                limits: ExecutionLimits {
                    timeout_ms: 150,
                    max_consecutive_failures: 3,
                    ..ExecutionLimits::default()
                },
            }
        }

        fn handle(
            &self,
            _request: &PluginRequest,
            ctx: &SandboxContext,
        ) -> Result<PluginResponse, SandboxAbort> {
            // Simulate a rogue loop that ignores consume_fuel and only notices
            // cancellation eventually (so the watchdog timer MUST abort the caller).
            let deadline = Instant::now() + Duration::from_secs(3);
            while !ctx.is_cancelled() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(20));
            }
            Ok(PluginResponse::default())
        }
    }

    struct UnsafeSvgPlugin;

    impl SandboxPlugin for UnsafeSvgPlugin {
        fn manifest(&self) -> SandboxPluginManifest {
            SandboxPluginManifest {
                id: "test.unsafe-svg".to_owned(),
                name: "Unsafe SVG".to_owned(),
                version: "0.1.0".to_owned(),
                description: "Attempts to inject a script tag inside SVG.".to_owned(),
                layer: 1,
                fenced_languages: vec!["evil-svg".to_owned()],
                panel_title: None,
                permissions: Vec::new(),
                limits: ExecutionLimits::default(),
            }
        }

        fn handle(
            &self,
            _request: &PluginRequest,
            _ctx: &SandboxContext,
        ) -> Result<PluginResponse, SandboxAbort> {
            Ok(PluginResponse {
                ui: Some(PluginUiNode::Svg {
                    width: 64,
                    height: 64,
                    markup: "<svg><script>alert(1)</script></svg>".to_owned(),
                }),
                proposals: Vec::new(),
                memory_bytes: 1024,
            })
        }
    }

    #[test]
    fn plugins_execute_strictly_on_background_worker_threads() {
        let mut host = PluginHost::new();
        let summary = host
            .register(
                ThreadIdProbePlugin {
                    caller_thread: thread::current().id(),
                },
                true,
            )
            .unwrap();
        assert!(
            summary.metrics.load_ms < TARGET_LOAD_MS,
            "cold load {} ms exceeded 20ms target",
            summary.metrics.load_ms
        );
        let res = host
            .render_fenced_block("probe", "ping")
            .unwrap()
            .expect("handled");
        assert!(matches!(res.ui, Some(PluginUiNode::Text { .. })));
    }

    #[test]
    fn builtin_callout_card_and_doc_stats_plugins_produce_native_ui_and_proposals() {
        let mut host = PluginHost::with_builtin_samples(&PluginSettings::new());

        // 1. Custom fenced-block renderer plugin
        let card = host
            .render_fenced_block(
                "callout-card",
                "title: Architecture Rule\nsubtitle: Issue #422\nbadge: Layer 1\ntone: accent\nmetric: Watchdog = <= 500 ms\nMain thread stays 60 FPS.",
            )
            .unwrap()
            .expect("callout-card response");
        match card.ui.expect("card ui") {
            PluginUiNode::Card {
                title,
                subtitle,
                badge,
                children,
                ..
            } => {
                assert_eq!(title, "Architecture Rule");
                assert_eq!(subtitle.as_deref(), Some("Issue #422"));
                assert_eq!(badge.as_deref(), Some("Layer 1"));
                assert_eq!(children.len(), 2);
            }
            other => panic!("expected Card, got {other:?}"),
        }

        // 2. Document reading-stats sidebar panel plugin
        let snapshot = DocumentSnapshot::new(
            "notes/design.md",
            Revision::new(7),
            "# 插件架构设计\n\nPica uses a background worker pool with [WIT](https://example.com).\n\n```rust\nfn main() {}\n```\n",
        );
        let stats = host
            .render_panel(SAMPLE_DOC_STATS_ID, snapshot.clone())
            .unwrap();
        assert!(matches!(stats.ui, Some(PluginUiNode::Card { .. })));

        // Action emits a version-checked TransactionOrigin::Plugin proposal.
        let action_res = host
            .invoke(
                SAMPLE_DOC_STATS_ID,
                PluginRequest::Action {
                    action: "insert_reading_time".to_owned(),
                    snapshot: snapshot.clone(),
                },
            )
            .unwrap();
        assert_eq!(action_res.proposals.len(), 1);
        let proposal = &action_res.proposals[0];
        assert!(proposal.validate_revision(Revision::new(7)).is_ok());
        assert!(matches!(
            proposal.validate_revision(Revision::new(8)),
            Err(PluginHostError::StaleRevision { .. })
        ));
        let tx = proposal.into_transaction();
        assert_eq!(
            tx.origin,
            TransactionOrigin::Plugin {
                plugin_id: SAMPLE_DOC_STATS_ID.to_owned(),
            }
        );
        let rope = Rope::from(snapshot.text.as_ref());
        let (updated, _) = tx
            .apply(&rope, &SelectionSet::caret(BufferOffset::new(0)))
            .unwrap();
        assert!(updated.to_string().starts_with("> Reading time:"));

        // Disabling immediately frees resident memory.
        assert!(host.set_enabled(SAMPLE_DOC_STATS_ID, false).unwrap());
        let m = host.metrics(SAMPLE_DOC_STATS_ID).unwrap().clone();
        assert_eq!(m.memory_bytes, 0);
        assert_eq!(m.status, PluginRuntimeStatus::Disabled);
    }

    #[test]
    fn infinite_loop_watchdog_aborts_within_500ms_and_auto_pauses_after_3_strikes() {
        let mut host = PluginHost::with_builtin_samples(&PluginSettings::new());
        host.register(CooperativeInfiniteLoopPlugin, true).unwrap();
        host.register(UncooperativeInfiniteLoopPlugin, true)
            .unwrap();

        // Cooperative fuel-checked infinite loop aborts almost instantly.
        let fuel_start = Instant::now();
        let fuel_err = host
            .invoke(
                "test.loop-fuel",
                PluginRequest::RenderFencedBlock {
                    language: "loop-fuel".to_owned(),
                    body: String::new(),
                },
            )
            .unwrap_err();
        assert!(matches!(fuel_err, PluginHostError::Timeout { .. }));
        assert!(
            fuel_start.elapsed() < Duration::from_millis(200),
            "fuel loop took {:?}",
            fuel_start.elapsed()
        );

        // Uncooperative infinite loop aborts within <= 500 ms AND auto-pauses after 3 strikes!
        for strike in 1..=3 {
            let start = Instant::now();
            let err = host
                .invoke(
                    "test.loop-watchdog",
                    PluginRequest::RenderFencedBlock {
                        language: "loop-watchdog".to_owned(),
                        body: String::new(),
                    },
                )
                .unwrap_err();
            let elapsed = start.elapsed();
            assert!(
                matches!(err, PluginHostError::Timeout { .. }),
                "strike {strike}: expected Timeout, got {err:?}"
            );
            assert!(
                elapsed <= Duration::from_millis(500),
                "strike {strike}: watchdog took {elapsed:?} (> 500 ms!)"
            );
        }

        // 4th call must immediately see Paused status without blocking, and memory is freed.
        let paused_err = host
            .invoke(
                "test.loop-watchdog",
                PluginRequest::RenderFencedBlock {
                    language: "loop-watchdog".to_owned(),
                    body: String::new(),
                },
            )
            .unwrap_err();
        assert!(matches!(paused_err, PluginHostError::Paused { .. }));
        let metrics = host.metrics("test.loop-watchdog").unwrap();
        assert_eq!(metrics.timeout_count, 3);
        assert_eq!(metrics.memory_bytes, 0);
        assert_eq!(metrics.health(), PluginHealthSeverity::Paused);
        assert!(metrics.paused_reason().is_some());

        // Healthy sibling plugin remains completely unblocked and responsive!
        let healthy = host
            .render_fenced_block("callout-card", "title: Still Fast\n60 FPS intact.")
            .unwrap();
        assert!(healthy.is_some());
    }

    #[test]
    fn rejects_unsafe_svg_script_markup() {
        let mut host = PluginHost::new();
        host.register(UnsafeSvgPlugin, true).unwrap();
        let err = host.render_fenced_block("evil-svg", "").unwrap_err();
        assert!(matches!(err, PluginHostError::ExecutionFailed { .. }));
    }

    #[test]
    fn reproducible_sandbox_micro_benchmark() {
        // 1. Layer 0 declarative TOML pack load latency & memory footprint.
        let pack_toml = r###"
id = "pack.bench-editorial"
name = "Bench Editorial"
version = "1.0.0"
description = "Benchmark Layer 0 pack with theme, snippets, template, and export preset."
layer = 0
permissions = ["theme", "styles", "snippets", "templates", "export_presets"]

[theme]
base = "light"
accent = "amber"

[theme.styles.h1]
color = "#8B4513"
font_scale = 1.9

[[snippets]]
trigger = "callout"
title = "Callout"
body = "```callout-card\ntitle: Note\nBody\n```"

[[templates]]
id = "spec"
title = "Spec"
filename_pattern = "spec.md"
body = "# Spec\n\n## Goals\n"

[[export_presets]]
id = "pdf"
title = "PDF"
format = "pdf"
standalone = true
"###;
        let pack_start = Instant::now();
        let pack = pica_settings::PackManifest::parse_toml(pack_toml).unwrap();
        let pack_load_ms = pack_start.elapsed().as_secs_f64() * 1000.0;
        let pack_mem_bytes = pack.estimated_memory_bytes();
        assert!(pack_mem_bytes < 1024 * 1024);

        // 2. Layer 1 sandbox host cold load + steady-state call latency + throughput.
        let mut host = PluginHost::with_builtin_samples(&PluginSettings::new());
        let snapshot = DocumentSnapshot::new(
            "bench.md",
            Revision::new(1),
            "# 基准测试文档\n\n".to_owned()
                + &"Pica sandbox benchmark paragraph with 中文内容 and [link](https://example.com).\n\n"
                    .repeat(40),
        );
        let iterations = 200;
        let bench_start = Instant::now();
        for _ in 0..iterations {
            let res = host
                .render_panel(SAMPLE_DOC_STATS_ID, snapshot.clone())
                .unwrap();
            assert!(res.ui.is_some());
        }
        let total = bench_start.elapsed();
        let throughput = (iterations as f64) / total.as_secs_f64();
        let m = host.metrics(SAMPLE_DOC_STATS_ID).unwrap().clone();
        assert!(m.load_ms < TARGET_LOAD_MS);
        assert!(m.p95_call_ms < CALL_WARNING_MS);
        assert!(m.memory_bytes < 1024 * 1024);

        // 3. Callout card fenced-block throughput.
        let card_start = Instant::now();
        for _ in 0..iterations {
            let res = host
                .render_fenced_block(
                    "callout-card",
                    "title: Bench\nbadge: L1\nmetric: FPS = 60\nFast native Rune UI.",
                )
                .unwrap();
            assert!(res.is_some());
        }
        let card_m = host.metrics(SAMPLE_CALLOUT_CARD_ID).unwrap().clone();
        let card_throughput = (iterations as f64) / card_start.elapsed().as_secs_f64();

        // 4. Watchdog abort latency for cooperative (fuel) and uncooperative infinite loops.
        host.register(CooperativeInfiniteLoopPlugin, true).unwrap();
        host.register(UncooperativeInfiniteLoopPlugin, true)
            .unwrap();
        let fuel_start = Instant::now();
        let _ = host.invoke(
            "test.loop-fuel",
            PluginRequest::RenderFencedBlock {
                language: "loop-fuel".to_owned(),
                body: String::new(),
            },
        );
        let fuel_abort_ms = fuel_start.elapsed().as_secs_f64() * 1000.0;

        let watchdog_start = Instant::now();
        let _ = host.invoke(
            "test.loop-watchdog",
            PluginRequest::RenderFencedBlock {
                language: "loop-watchdog".to_owned(),
                body: String::new(),
            },
        );
        let watchdog_abort_ms = watchdog_start.elapsed().as_secs_f64() * 1000.0;
        assert!(watchdog_abort_ms <= 500.0);

        println!(
            "BENCH_LAYER0: load_ms={pack_load_ms:.3} mem_bytes={pack_mem_bytes}\n\
             BENCH_DOC_STATS: load_ms={:.3} avg_ms={:.3} p95_ms={:.3} max_ms={:.3} mem_bytes={} throughput_cps={throughput:.1}\n\
             BENCH_CALLOUT_CARD: load_ms={:.3} avg_ms={:.3} p95_ms={:.3} max_ms={:.3} mem_bytes={} throughput_cps={card_throughput:.1}\n\
             BENCH_WATCHDOG: fuel_abort_ms={fuel_abort_ms:.3} watchdog_abort_ms={watchdog_abort_ms:.3}",
            m.load_ms,
            m.avg_call_ms,
            m.p95_call_ms,
            m.max_call_ms,
            m.memory_bytes,
            card_m.load_ms,
            card_m.avg_call_ms,
            card_m.p95_call_ms,
            card_m.max_call_ms,
            card_m.memory_bytes,
        );
    }
}
