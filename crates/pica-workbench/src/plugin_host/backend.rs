use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};

use pica_buffer::{
    BufferOffset, Revision, Rope, SelectionSet, TextEdit, Transaction, TransactionOrigin,
    UndoPolicy,
};

use super::protocol::{
    PluginEditProposal, PluginRequest, PluginResponse, SandboxAbort, SandboxContext,
    SandboxPluginManifest,
};
use super::telemetry::PluginHostError;
use crate::plugin_contract::DORMANT_QUEUE_MAX_BYTES;

/// Execution backend category powering a Layer 1/2 sandbox plugin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PluginBackendKind {
    /// Native Rust backend adapter (primarily for host integrations and tests).
    Builtin,
    /// Pure-Rust `rune-psychoscript` JS/TS runtime (zero `unsafe`).
    Psychoscript,
    /// Reserved pure-Rust `wasmi` interpreter ABI slot (zero `unsafe`, zero Wasmtime JIT).
    Wasmi,
}

impl PluginBackendKind {
    /// Stable lowercase backend slug matching `plugin-contract.json`.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::Psychoscript => "psychoscript",
            Self::Wasmi => "wasmi",
        }
    }
}

/// Dormant-first lifecycle state of a registered plugin backend (Issue #502).
///
/// External plugins register statically from `plugin.toml` in [`Self::Dormant`]
/// with zero VM memory/CPU overhead, wake lazily into [`Self::Active`] on first
/// trigger, and return to [`Self::IdleReclaimed`] when reclaimed after inactivity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DormantLifecycleState {
    /// Registered statically; zero VM/worker memory allocated until first trigger.
    Dormant,
    /// Worker and runtime backend are warm and serving requests.
    Active,
    /// Previously active backend reclaimed after idle timeout; wakes lazily on next call.
    IdleReclaimed,
    /// Disabled by user; all memory and queued events released.
    Disabled,
    /// Circuit-broken after consecutive timeouts or failures.
    Paused {
        /// Auto-pause reason.
        reason: String,
    },
}

/// One event buffered while a plugin backend is dormant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedPluginEvent {
    /// Event identifier matching `plugin-contract.json` (`events`).
    pub event: String,
    /// JSON-encoded event payload.
    pub payload_json: String,
}

/// Bounded non-reactive FIFO event queue for dormant plugins (capped at
/// [`DORMANT_QUEUE_MAX_BYTES`] = 64 KiB). Uses plain `VecDeque` so UI hosts can
/// wrap it in `RefCell` without triggering spurious UI redraws.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DormantEventBuffer {
    events: VecDeque<QueuedPluginEvent>,
    buffered_bytes: usize,
    max_bytes: usize,
    dropped_count: u64,
}

impl DormantEventBuffer {
    /// Creates a dormant event buffer capped at `max_bytes`.
    #[must_use]
    pub fn with_capacity_bytes(max_bytes: usize) -> Self {
        Self {
            events: VecDeque::new(),
            buffered_bytes: 0,
            max_bytes,
            dropped_count: 0,
        }
    }

    /// Creates a dormant event buffer using the contract cap (`64 KiB`).
    #[must_use]
    pub fn new() -> Self {
        Self::with_capacity_bytes(DORMANT_QUEUE_MAX_BYTES)
    }

    /// Enqueues an event if it fits within `max_bytes`; drops oversized events
    /// without allocating unbounded memory.
    pub fn push(&mut self, event: impl Into<String>, payload_json: impl Into<String>) -> bool {
        let event = event.into();
        let payload_json = payload_json.into();
        let entry_bytes = event.len().saturating_add(payload_json.len());
        if entry_bytes > self.max_bytes {
            self.dropped_count = self.dropped_count.saturating_add(1);
            return false;
        }
        while self.buffered_bytes.saturating_add(entry_bytes) > self.max_bytes {
            let Some(evicted) = self.events.pop_front() else {
                break;
            };
            self.buffered_bytes = self.buffered_bytes.saturating_sub(
                evicted
                    .event
                    .len()
                    .saturating_add(evicted.payload_json.len()),
            );
            self.dropped_count = self.dropped_count.saturating_add(1);
        }
        self.buffered_bytes = self.buffered_bytes.saturating_add(entry_bytes);
        self.events.push_back(QueuedPluginEvent {
            event,
            payload_json,
        });
        true
    }

    /// Drains all buffered events in arrival order when the VM wakes.
    pub fn drain(&mut self) -> Vec<QueuedPluginEvent> {
        self.buffered_bytes = 0;
        self.events.drain(..).collect()
    }

    /// Clears all buffered events without resetting `dropped_count`.
    pub fn clear(&mut self) {
        self.events.clear();
        self.buffered_bytes = 0;
    }

    /// Current buffered payload bytes.
    #[must_use]
    pub const fn buffered_bytes(&self) -> usize {
        self.buffered_bytes
    }

    /// Number of queued events currently waiting for wake-up.
    #[must_use]
    pub fn len(&self) -> usize {
        self.events.len()
    }

    /// Whether no events are queued.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// Total number of events dropped due to the byte cap.
    #[must_use]
    pub const fn dropped_count(&self) -> u64 {
        self.dropped_count
    }
}

/// Transactional execution options passed to [`PluginBackend::invoke_backend`]
/// and [`super::PluginHost::invoke_with_options`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TransactionalExecutionOptions {
    /// Preview staged edits without committing them to the live buffer.
    pub dry_run: bool,
    /// Optional human-readable undo group label for a single atomic `Mod+Z` step.
    pub undo_group_label: Option<String>,
    /// Optional expected buffer revision guard.
    pub expected_revision: Option<Revision>,
}

/// Result of previewing (`dry_run`) or committing a batched plugin edit
/// transaction against a live document [`Rope`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginTransactionOutcome {
    /// Originating plugin identifier.
    pub plugin_id: String,
    /// Whether this run was a non-mutating `dry_run` preview.
    pub dry_run: bool,
    /// Base revision validated before applying.
    pub base_revision: Revision,
    /// Number of individual [`TextEdit`] items merged into the single atomic undo step.
    pub edit_count: usize,
    /// Preview or committed text after applying the merged transaction.
    pub resulting_text: String,
    /// Single atomic [`Transaction`] (`UndoPolicy::Boundary` + `TransactionOrigin::Plugin`),
    /// `None` when `dry_run == true`.
    pub transaction: Option<Transaction>,
}

/// Collects one or more [`PluginEditProposal`]s emitted during a single plugin
/// invocation and merges them into ONE atomic [`Transaction`] (`UndoPolicy::Boundary`,
/// `TransactionOrigin::Plugin`) with `dry_run` preview and full rollback on any error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginTransactionBatch {
    /// Originating plugin identifier.
    pub plugin_id: String,
    /// Base document revision expected by all staged proposals.
    pub base_revision: Revision,
    /// Optional user-facing undo group description.
    pub undo_group_label: Option<String>,
    /// Staged non-overlapping edits in pre-edit byte coordinates.
    pub edits: Vec<TextEdit>,
}

impl PluginTransactionBatch {
    /// Builds a transactional batch from all proposals emitted by a plugin invocation.
    ///
    /// # Errors
    ///
    /// Returns [`PluginHostError::StaleRevision`] if any proposal's base revision
    /// disagrees with `current_revision`, or [`PluginHostError::ExecutionFailed`]
    /// if a proposal carries a mismatched `plugin_id`.
    pub fn from_proposals(
        plugin_id: impl Into<String>,
        current_revision: Revision,
        undo_group_label: Option<String>,
        proposals: &[PluginEditProposal],
    ) -> Result<Self, PluginHostError> {
        let plugin_id = plugin_id.into();
        let mut edits = Vec::new();
        for proposal in proposals {
            if proposal.plugin_id != plugin_id {
                return Err(PluginHostError::ExecutionFailed {
                    plugin_id: plugin_id.clone(),
                    reason: format!(
                        "proposal plugin_id '{}' does not match invoking plugin '{plugin_id}'",
                        proposal.plugin_id
                    ),
                });
            }
            proposal.validate_revision(current_revision)?;
            edits.extend(proposal.edits.iter().cloned());
        }
        Ok(Self {
            plugin_id,
            base_revision: current_revision,
            undo_group_label,
            edits,
        })
    }

    /// Builds a single atomic [`Transaction`] attributed to [`TransactionOrigin::Plugin`]
    /// with [`UndoPolicy::Boundary`] so `Mod+Z` reverts the entire batch in one step.
    #[must_use]
    pub fn into_atomic_transaction(&self) -> Transaction {
        Transaction::new(self.edits.clone())
            .with_undo_policy(UndoPolicy::Boundary)
            .with_origin(TransactionOrigin::Plugin {
                plugin_id: self.plugin_id.clone(),
            })
    }

    /// Previews the transactional batch against `rope` without mutating it.
    ///
    /// # Errors
    ///
    /// Returns [`PluginHostError::StaleRevision`] or [`PluginHostError::ExecutionFailed`]
    /// if the revision is stale or any edit range is invalid/overlapping.
    pub fn preview_dry_run(
        &self,
        rope: &Rope,
        current_revision: Revision,
    ) -> Result<PluginTransactionOutcome, PluginHostError> {
        if self.base_revision != current_revision {
            return Err(PluginHostError::StaleRevision {
                plugin_id: self.plugin_id.clone(),
                expected: self.base_revision,
                actual: current_revision,
            });
        }
        let tx = self.into_atomic_transaction();
        let (preview_rope, _) = tx
            .apply(rope, &SelectionSet::caret(BufferOffset::new(0)))
            .map_err(|err| PluginHostError::ExecutionFailed {
                plugin_id: self.plugin_id.clone(),
                reason: format!("dry_run rollback (invalid edit batch): {err}"),
            })?;
        Ok(PluginTransactionOutcome {
            plugin_id: self.plugin_id.clone(),
            dry_run: true,
            base_revision: self.base_revision,
            edit_count: self.edits.len(),
            resulting_text: preview_rope.to_string(),
            transaction: None,
        })
    }

    /// Applies the full batch atomically to `rope`, returning the updated `Rope`
    /// and atomic [`Transaction`], or rolling back completely (leaving `rope`
    /// untouched) on any validation/range/overlap error.
    ///
    /// # Errors
    ///
    /// Returns [`PluginHostError::StaleRevision`] or [`PluginHostError::ExecutionFailed`].
    pub fn commit_or_rollback(
        &self,
        rope: &Rope,
        current_revision: Revision,
    ) -> Result<(Rope, PluginTransactionOutcome), PluginHostError> {
        if self.base_revision != current_revision {
            return Err(PluginHostError::StaleRevision {
                plugin_id: self.plugin_id.clone(),
                expected: self.base_revision,
                actual: current_revision,
            });
        }
        let tx = self.into_atomic_transaction();
        let (updated, _) = tx
            .apply(rope, &SelectionSet::caret(BufferOffset::new(0)))
            .map_err(|err| PluginHostError::ExecutionFailed {
                plugin_id: self.plugin_id.clone(),
                reason: format!("transaction rolled back (invalid edit batch): {err}"),
            })?;
        let outcome = PluginTransactionOutcome {
            plugin_id: self.plugin_id.clone(),
            dry_run: false,
            base_revision: self.base_revision,
            edit_count: self.edits.len(),
            resulting_text: updated.to_string(),
            transaction: Some(tx),
        };
        Ok((updated, outcome))
    }
}

/// Unified pluggable runtime backend trait implemented by built-in adapters,
/// `rune-psychoscript` (#502-PR2), and future pure-Rust `wasmi` interpreters
/// (strictly zero `unsafe`).
pub trait PluginBackend: Send + Sync + 'static {
    /// Execution engine category.
    fn kind(&self) -> PluginBackendKind;

    /// Immutable manifest read statically without instantiating any VM.
    fn manifest(&self) -> SandboxPluginManifest;

    /// Whether the underlying VM/runtime instance is currently warm in memory.
    fn is_warm(&self) -> bool;

    /// Lazily instantiates or warms the backend on first trigger.
    ///
    /// # Errors
    ///
    /// Returns [`SandboxAbort`] if the runtime fails to initialize or compile.
    fn wake(&self) -> Result<(), SandboxAbort>;

    /// Releases VM/runtime memory when idle or disabled, returning to dormant state.
    fn reclaim(&self);

    /// Invokes one request on the plugin's background worker thread with
    /// transactional options (`dry_run`, undo grouping) and resource guardrails.
    ///
    /// # Errors
    ///
    /// Returns [`SandboxAbort`] on fuel exhaustion, timeout, memory breach, or runtime error.
    fn invoke_backend(
        &self,
        request: &PluginRequest,
        options: &TransactionalExecutionOptions,
        ctx: &SandboxContext,
    ) -> Result<PluginResponse, SandboxAbort>;
}

/// Adapter bridging any [`SandboxPlugin`] implementation onto [`PluginBackend`]
/// with [`PluginBackendKind::Builtin`].
pub struct BuiltinBackendAdapter<P: SandboxPlugin> {
    plugin: P,
    warm: AtomicBool,
}

impl<P: SandboxPlugin> BuiltinBackendAdapter<P> {
    /// Wraps `plugin` as a [`PluginBackendKind::Builtin`] backend.
    #[must_use]
    pub const fn new(plugin: P) -> Self {
        Self {
            plugin,
            warm: AtomicBool::new(false),
        }
    }
}

impl<P: SandboxPlugin> PluginBackend for BuiltinBackendAdapter<P> {
    fn kind(&self) -> PluginBackendKind {
        PluginBackendKind::Builtin
    }

    fn manifest(&self) -> SandboxPluginManifest {
        self.plugin.manifest()
    }

    fn is_warm(&self) -> bool {
        self.warm.load(Ordering::Acquire)
    }

    fn wake(&self) -> Result<(), SandboxAbort> {
        self.warm.store(true, Ordering::Release);
        Ok(())
    }

    fn reclaim(&self) {
        self.warm.store(false, Ordering::Release);
    }

    fn invoke_backend(
        &self,
        request: &PluginRequest,
        _options: &TransactionalExecutionOptions,
        ctx: &SandboxContext,
    ) -> Result<PluginResponse, SandboxAbort> {
        if !self.is_warm() {
            self.wake()?;
        }
        self.plugin.handle(request, ctx)
    }
}

/// Trait implemented by every Layer 1 sandbox plugin (whether native reference
/// prototype or backend adapter).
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
