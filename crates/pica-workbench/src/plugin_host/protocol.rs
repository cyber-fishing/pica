use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use pica_buffer::{Revision, TextEdit, Transaction, TransactionOrigin, UndoPolicy};

use super::telemetry::PluginHostError;
use super::{
    DEFAULT_MAX_CONSECUTIVE_FAILURES, DEFAULT_MAX_FUEL, DEFAULT_MEMORY_LIMIT_BYTES,
    DEFAULT_WATCHDOG_TIMEOUT_MS, HARD_TIMEOUT_CEILING_MS,
};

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
                super::svg_sanitize::validate_svg_markup(markup)?;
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
    pub(super) fn new(limits: ExecutionLimits, cancelled: Arc<AtomicBool>) -> Self {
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
        let mut overflowed = false;
        let mut next = 0_u64;
        let _ = self
            .fuel_used
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |cur| {
                match cur.checked_add(units) {
                    Some(sum) => {
                        overflowed = false;
                        next = sum;
                        Some(sum)
                    }
                    None => {
                        overflowed = true;
                        next = u64::MAX;
                        Some(u64::MAX)
                    }
                }
            });
        if overflowed || next > self.max_fuel {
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
        let mut overflowed = false;
        let mut next = 0_usize;
        let _ = self
            .memory_used
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |cur| {
                match cur.checked_add(bytes) {
                    Some(sum) => {
                        overflowed = false;
                        next = sum;
                        Some(sum)
                    }
                    None => {
                        overflowed = true;
                        next = usize::MAX;
                        Some(usize::MAX)
                    }
                }
            });
        if overflowed || next > self.memory_limit_bytes {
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
