//! Dormant-first external `rune-psychoscript` plugin runtime, `@rune/ui` native
//! panel rendering, live hot reload, circuit breaker, and transactional command
//! dispatch (Issue #502).
//!
//! # Key Invariants
//! 1. **Zero-VM cold start**: [`ExternalPluginRuntime::discover`] parses ONLY
//!    `plugin.toml` statically — `active_vm_count() == 0`, `total_memory_bytes() == 0`.
//! 2. **Non-reactive dormant queue**: [`ExternalPluginRuntime::push_event`] takes
//!    `&self` and writes into a `RefCell<DormantEventBuffer>` (`<= 64 KiB`),
//!    waking zero VMs and causing zero spurious UI redraws.
//! 3. **Hard guardrails + 3-strike circuit breaker**: every `Script` runs with
//!    `time_limit(SLICE_MS = 50 ms)` (`Clock::ThreadCpu`) and
//!    `memory_limit(MAX_HEAP_BYTES = 4 MiB)`. Three consecutive errors/timeouts
//!    pause the plugin and drop its VM (`memory_bytes = 0`).
//! 4. **Zero-crash hot reload**: `Script::reload` / `Script::watch` preserve
//!    state via `saveHotState`/`loadHotState`, retain the last-good VM on
//!    broken reloads, and surface a non-intrusive error card with Reload/Disable.

pub(crate) mod backend;
pub(crate) mod bridge;
mod bridge_ops;
mod graph_guard;
pub(crate) mod http_proxy;
mod panel_ops;
pub(crate) mod ui_bridge;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(test)]
use pica_settings::discover_external_plugins_in_dir;
use pica_settings::{
    DiscoveredExternalPlugin, ExternalPluginCommand, ExternalPluginLoadIssue, ExternalPluginSource,
    PluginSettings, discover_external_plugins,
};
use pica_workbench::plugin_contract::{
    CONTRACT_MAX_CONSECUTIVE_FAILURES, MAX_HEAP_BYTES, permission_spec, requires_content_hash_trust,
};
use pica_workbench::plugin_host::{
    DormantEventBuffer, DormantLifecycleState, PluginMetrics, PluginRuntimeStatus,
};
use pica_workbench::plugin_security::{
    ManifestPermissionRequest, PluginApprovalStore, SecretVault, TrustDecision, hash_plugin_dir,
};
use pica_workbench::state_graph::plugin_graph::PluginLifecycleNode;
use pica_workbench::state_graph::{StoreAccess, StoreId, StoreOp, TransitionTrace};
use rune::Tx;
use rune_psychoscript::{Data, Script};

use crate::plugin_approval_ui::PluginApprovalModalState;

use self::bridge::{BridgeShared, PanelSnapshotContext};
use self::http_proxy::{KeyringSecretVault, PluginHttpTransport};

/// Default idle duration before an inactive external plugin VM is reclaimed.
pub(crate) const DEFAULT_IDLE_RECLAIM_SECS: u64 = 300;

/// Result returned by [`ExternalPluginRuntime::invoke_command`].
#[derive(Clone, Debug)]
#[allow(dead_code)]
pub(crate) struct ExternalCommandOutcome {
    /// JSON-compatible value returned by the plugin's `runCommand`.
    pub(crate) result: Data,
    /// Workspace-relative paths atomically committed (empty on `dry_run`).
    pub(crate) committed_docs: Vec<String>,
    /// Total edits merged into atomic `TransactionOrigin::Plugin` steps.
    pub(crate) committed_edit_count: usize,
    /// Whether the command ran in `dry_run` preview mode.
    pub(crate) dry_run: bool,
    /// Logs emitted via `__print` (hard-capped at `2 MiB`).
    pub(crate) print_logs: Vec<String>,
    /// `true` if `__print` hit the `2 MiB` ceiling and was truncated.
    pub(crate) print_truncated: bool,
}

/// Errors raised by [`ExternalPluginRuntime`] operations.
#[derive(Debug)]
pub(crate) enum ExternalPluginRuntimeError {
    /// No discovered external plugin has this ID.
    UnknownPlugin(String),
    /// Plugin is currently disabled.
    Disabled(String),
    /// Plugin was auto-paused by the 3-strike circuit breaker.
    Paused { plugin_id: String, reason: String },
    /// High-risk permissions or modified script hash require `DecisionCard` approval.
    ApprovalRequired(Box<PluginApprovalModalState>),
    /// Script boot, query, timeout, memory limit, or commit failed (all staged edits rolled back).
    ExecutionFailed {
        plugin_id: String,
        message: String,
        rolled_back: bool,
        tripped_breaker: bool,
    },
}

impl std::fmt::Display for ExternalPluginRuntimeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownPlugin(id) => write!(f, "unknown external plugin '{id}'"),
            Self::Disabled(id) => write!(f, "external plugin '{id}' is disabled"),
            Self::Paused { plugin_id, reason } => {
                write!(f, "external plugin '{plugin_id}' is auto-paused: {reason}")
            }
            Self::ApprovalRequired(modal) => {
                write!(
                    f,
                    "external plugin '{}' requires user permission approval",
                    modal.plugin_id
                )
            }
            Self::ExecutionFailed {
                plugin_id,
                message,
                rolled_back,
                tripped_breaker,
            } => {
                write!(f, "external plugin '{plugin_id}' failed: {message}")?;
                if *rolled_back {
                    write!(f, " (rolled back)")?;
                }
                if *tripped_breaker {
                    write!(f, " (paused by circuit breaker)")?;
                }
                Ok(())
            }
        }
    }
}

/// Per-plugin runtime slot (starts strictly dormant with `script: None`).
pub(crate) struct ExternalPluginSlot {
    pub(crate) discovered: DiscoveredExternalPlugin,
    pub(crate) enabled: bool,
    pub(crate) lifecycle: DormantLifecycleState,
    pub(crate) script: Option<Script>,
    pub(crate) bridge: Rc<RefCell<BridgeShared>>,
    pub(crate) last_used: Option<Instant>,
    pub(crate) last_good_render_ok: bool,
    pub(crate) last_error: Option<String>,
    pub(crate) content_hash: Option<String>,
    pub(crate) metrics: PluginMetrics,
    pub(crate) watching: bool,
}

impl ExternalPluginSlot {
    fn new_dormant(discovered: DiscoveredExternalPlugin, enabled: bool) -> Self {
        let kv_store = Rc::new(RefCell::new(BTreeMap::new()));
        let bridge = Rc::new(RefCell::new(BridgeShared::new(
            discovered.manifest.id.clone(),
            discovered.manifest.permissions.clone(),
            Rc::clone(&kv_store),
        )));
        let (lifecycle, status) = if enabled {
            (DormantLifecycleState::Dormant, PluginRuntimeStatus::Enabled)
        } else {
            (
                DormantLifecycleState::Disabled,
                PluginRuntimeStatus::Disabled,
            )
        };
        let metrics = PluginMetrics {
            load_ms: 0.0,
            call_count: 0,
            avg_call_ms: 0.0,
            p95_call_ms: 0.0,
            max_call_ms: 0.0,
            slow_call_count: 0,
            memory_bytes: 0,
            memory_limit_bytes: MAX_HEAP_BYTES,
            timeout_count: 0,
            failure_count: 0,
            consecutive_failures: 0,
            status,
        };
        Self {
            discovered,
            enabled,
            lifecycle,
            script: None,
            bridge,
            last_used: None,
            last_good_render_ok: false,
            last_error: None,
            content_hash: None,
            metrics,
            watching: false,
        }
    }

    /// True iff a PsychoScript VM is currently resident in memory.
    #[must_use]
    pub(crate) fn is_awake(&self) -> bool {
        self.script.is_some()
    }

    fn record_failure(&mut self, msg: String, is_timeout: bool) -> bool {
        self.last_error = Some(msg.clone());
        if is_timeout {
            self.metrics.timeout_count = self.metrics.timeout_count.saturating_add(1);
        } else {
            self.metrics.failure_count = self.metrics.failure_count.saturating_add(1);
        }
        self.metrics.consecutive_failures = self.metrics.consecutive_failures.saturating_add(1);
        if self.metrics.consecutive_failures >= CONTRACT_MAX_CONSECUTIVE_FAILURES {
            self.script = None;
            self.watching = false;
            self.metrics.memory_bytes = 0;
            self.lifecycle = DormantLifecycleState::Paused {
                reason: msg.clone(),
            };
            self.metrics.status = PluginRuntimeStatus::Paused { reason: msg };
            return true;
        }
        false
    }

    fn record_success(&mut self, elapsed_ms: f64) {
        self.metrics.call_count = self.metrics.call_count.saturating_add(1);
        let n = self.metrics.call_count as f64;
        self.metrics.avg_call_ms = ((self.metrics.avg_call_ms * (n - 1.0)) + elapsed_ms) / n;
        if elapsed_ms > self.metrics.max_call_ms {
            self.metrics.max_call_ms = elapsed_ms;
        }
        if elapsed_ms > 100.0 {
            self.metrics.slow_call_count = self.metrics.slow_call_count.saturating_add(1);
        }
        self.metrics.p95_call_ms = self.metrics.max_call_ms;
        self.metrics.consecutive_failures = 0;
        self.metrics.memory_bytes = self.script.as_ref().map_or(0, Script::memory);
        self.last_used = Some(Instant::now());
        self.last_error = None;
    }
}

/// Host manager for all discovered external Layer 1/2 PsychoScript plugins.
pub(crate) struct ExternalPluginRuntime {
    slots: BTreeMap<String, ExternalPluginSlot>,
    /// Strictly non-reactive dormant event buffers (`<= 64 KiB` each).
    dormant_events: BTreeMap<String, RefCell<DormantEventBuffer>>,
    discovery_issues: Vec<ExternalPluginLoadIssue>,
    approvals: PluginApprovalStore,
    vault: Arc<dyn SecretVault>,
    http_transport: Option<Arc<PluginHttpTransport>>,
    idle_timeout: Duration,
    active_panel_id: Option<String>,
    panel_snapshot: PanelSnapshotContext,
    graph_trace: TransitionTrace,
}

impl Default for ExternalPluginRuntime {
    fn default() -> Self {
        Self::new_in_memory()
    }
}

impl ExternalPluginRuntime {
    fn with_approvals(approvals: PluginApprovalStore) -> Self {
        Self {
            slots: BTreeMap::new(),
            dormant_events: BTreeMap::new(),
            discovery_issues: Vec::new(),
            approvals,
            vault: Arc::new(KeyringSecretVault::new()),
            http_transport: None,
            idle_timeout: Duration::from_secs(DEFAULT_IDLE_RECLAIM_SECS),
            active_panel_id: None,
            panel_snapshot: PanelSnapshotContext::default(),
            graph_trace: TransitionTrace::default(),
        }
    }

    /// Creates an empty runtime backed by the default persistent approval store
    /// and OS keyring secret vault (zero VMs spawned), preserving corrupt files.
    #[must_use]
    pub(crate) fn new_persistent() -> Self {
        let path = pica_settings::user_data_dir().join("plugin-approvals.json");
        match PluginApprovalStore::load(&path) {
            Ok(approvals) => Self::with_approvals(approvals),
            Err(err) => {
                let mut rt = Self::with_approvals(PluginApprovalStore::in_memory());
                let reason = format!("corrupt plugin-approvals.json preserved untouched: {err}");
                rt.discovery_issues.push(ExternalPluginLoadIssue {
                    path,
                    source: ExternalPluginSource::UserConfig,
                    reason,
                });
                rt
            }
        }
    }

    /// Creates an isolated in-memory runtime (ideal for tests and isolated windows).
    #[must_use]
    pub(crate) fn new_in_memory() -> Self {
        Self::with_approvals(PluginApprovalStore::in_memory())
    }

    /// Replaces the secret vault (e.g. injecting an in-memory vault in tests).
    #[cfg(test)]
    pub(crate) fn set_vault(&mut self, vault: Arc<dyn SecretVault>) {
        self.vault = vault;
    }

    /// Installs a custom host HTTP transport (e.g. deterministic mock in tests).
    #[cfg(test)]
    pub(crate) fn set_http_transport(&mut self, transport: Arc<PluginHttpTransport>) {
        self.http_transport = Some(transport);
    }

    /// Configures the idle VM reclamation timeout.
    #[cfg(test)]
    pub(crate) fn set_idle_timeout(&mut self, timeout: Duration) {
        self.idle_timeout = timeout;
    }

    /// Mutable access to the persistent SHA-256 trust approval store.
    pub(crate) fn approvals_mut(&mut self) -> &mut PluginApprovalStore {
        &mut self.approvals
    }

    /// Read-only access to the trust approval store.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn approvals(&self) -> &PluginApprovalStore {
        &self.approvals
    }

    /// Statically discovers external plugins from `<config_dir>/plugins/` and
    /// `<workspace>/.pica-plugins/` (zero VMs spawned, zero script files read).
    pub(crate) fn discover(
        &mut self,
        config_dir: Option<&Path>,
        workspace_root: Option<&Path>,
        settings: &PluginSettings,
    ) {
        let res = discover_external_plugins(config_dir, workspace_root);
        self.discovery_issues = res.issues;
        for discovered in res.plugins {
            let enabled = settings.enabled(&discovered.manifest.id);
            self.validate_and_register(discovered, enabled);
        }
    }

    /// Statically discovers external plugins from one folder (e.g. `examples/plugins/`).
    #[cfg(test)]
    pub(crate) fn discover_from_dir(
        &mut self,
        dir: &Path,
        source: ExternalPluginSource,
        auto_enable: bool,
    ) {
        let res = discover_external_plugins_in_dir(dir, source);
        self.discovery_issues.extend(res.issues);
        for discovered in res.plugins {
            self.validate_and_register(discovered, auto_enable);
        }
    }

    /// Registers one already-discovered external plugin in strictly dormant state.
    pub(crate) fn register_discovered(
        &mut self,
        discovered: DiscoveredExternalPlugin,
        enabled: bool,
    ) {
        let id = discovered.manifest.id.clone();
        let is_panel = discovered.manifest.has_panel_slot();
        let slot = ExternalPluginSlot::new_dormant(discovered, enabled);
        slot.bridge.borrow_mut().panel_ctx = self.panel_snapshot.clone();
        self.slots.insert(id.clone(), slot);
        self.dormant_events
            .entry(id.clone())
            .or_insert_with(|| RefCell::new(DormantEventBuffer::new()));
        if enabled && is_panel && self.active_panel_id.is_none() {
            self.active_panel_id = Some(id);
        }
    }

    /// Number of discovered external plugins (dormant + awake).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn plugin_count(&self) -> usize {
        self.slots.len()
    }

    /// Number of currently instantiated PsychoScript VMs (`0` at cold start!).
    #[must_use]
    pub(crate) fn active_vm_count(&self) -> usize {
        self.slots.values().filter(|s| s.is_awake()).count()
    }

    /// Aggregate resident VM heap bytes across all external plugins (`0` when dormant!).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn total_memory_bytes(&self) -> usize {
        self.slots
            .values()
            .map(|s| s.script.as_ref().map_or(0, Script::memory))
            .sum()
    }

    /// Looks up a discovered slot by ID.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn slot(&self, plugin_id: &str) -> Option<&ExternalPluginSlot> {
        self.slots.get(plugin_id)
    }

    /// Returns static command palette entries across enabled external plugins
    /// without instantiating any VM.
    #[allow(dead_code)]
    #[must_use]
    pub(crate) fn command_entries(&self) -> Vec<(String, ExternalPluginCommand)> {
        let mut out = Vec::new();
        for slot in self.slots.values() {
            if !slot.enabled {
                continue;
            }
            for cmd in &slot.discovered.manifest.commands {
                out.push((slot.discovered.manifest.id.clone(), cmd.clone()));
            }
        }
        out
    }

    /// Whether at least one enabled external plugin contributes a sidebar panel.
    #[must_use]
    pub(crate) fn has_panel_plugins(&self) -> bool {
        self.slots
            .values()
            .any(|s| s.enabled && s.discovered.manifest.has_panel_slot())
    }

    /// Active sidebar panel plugin ID (if any enabled panel plugin exists).
    #[must_use]
    pub(crate) fn active_panel_id(&self) -> Option<&str> {
        self.active_panel_id
            .as_deref()
            .filter(|id| self.slots.get(*id).is_some_and(|s| s.enabled))
            .or_else(|| {
                self.slots
                    .values()
                    .find(|s| s.enabled && s.discovered.manifest.has_panel_slot())
                    .map(|s| s.discovered.manifest.id.as_str())
            })
    }

    /// Selects the active sidebar panel plugin.
    #[allow(dead_code)]
    pub(crate) fn set_active_panel(&mut self, plugin_id: Option<String>) {
        self.active_panel_id = plugin_id;
    }

    /// Queues an event into non-reactive `RefCell<DormantEventBuffer>` (`<= 64 KiB`)
    /// for all enabled dormant plugins subscribed to `event_id`.
    ///
    /// Takes `&self`: wakes ZERO VMs and triggers ZERO UI redraws!
    pub(crate) fn push_event(&self, event_id: &str, payload_json: &str) -> usize {
        let mut queued = 0usize;
        for (id, slot) in &self.slots {
            if !slot.enabled || slot.is_awake() {
                continue;
            }
            if !slot
                .discovered
                .manifest
                .events
                .iter()
                .any(|e| e == event_id)
            {
                continue;
            }
            if let Some(buf_cell) = self.dormant_events.get(id)
                && buf_cell.borrow_mut().push(event_id, payload_json)
            {
                queued += 1;
            }
        }
        queued
    }

    /// Number of queued dormant events waiting for `plugin_id` to wake.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn dormant_event_count(&self, plugin_id: &str) -> usize {
        self.dormant_events
            .get(plugin_id)
            .map_or(0, |c| c.borrow().len())
    }

    /// Buffered dormant event payload bytes for `plugin_id` (`<= 64 KiB`).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn dormant_event_bytes(&self, plugin_id: &str) -> usize {
        self.dormant_events
            .get(plugin_id)
            .map_or(0, |c| c.borrow().buffered_bytes())
    }

    /// Enables or disables an external plugin; disabling immediately drops its VM
    /// and releases all heap memory (`0 B`).
    pub(crate) fn set_enabled(&mut self, plugin_id: &str, enabled: bool) -> bool {
        let Some(slot) = self.slots.get_mut(plugin_id) else {
            return false;
        };
        let prev_node = match slot.lifecycle {
            DormantLifecycleState::Disabled => PluginLifecycleNode::Disabled,
            DormantLifecycleState::Paused { .. } => PluginLifecycleNode::PausedCircuitBreaker,
            DormantLifecycleState::Active => PluginLifecycleNode::AwakeIdle,
            DormantLifecycleState::Dormant | DormantLifecycleState::IdleReclaimed => {
                PluginLifecycleNode::Dormant
            }
        };
        slot.enabled = enabled;
        if enabled {
            slot.lifecycle = DormantLifecycleState::Dormant;
            slot.metrics.status = PluginRuntimeStatus::Enabled;
            slot.metrics.consecutive_failures = 0;
            slot.last_error = None;
            if slot.discovered.manifest.has_panel_slot() && self.active_panel_id.is_none() {
                self.active_panel_id = Some(plugin_id.to_owned());
            }
            let (action, effects) = if prev_node == PluginLifecycleNode::PausedCircuitBreaker {
                ("reset_breaker", Vec::new())
            } else {
                (
                    "enable_plugin",
                    vec![StoreOp::new(StoreAccess::Write, StoreId::S6SettingsSession)],
                )
            };
            self.record_g6(
                plugin_id,
                prev_node,
                action,
                PluginLifecycleNode::Dormant,
                effects,
                None,
            );
        } else {
            slot.script = None;
            slot.watching = false;
            slot.lifecycle = DormantLifecycleState::Disabled;
            slot.metrics.status = PluginRuntimeStatus::Disabled;
            slot.metrics.memory_bytes = 0;
            slot.last_error = None;
            if let Some(buf) = self.dormant_events.get(plugin_id) {
                buf.borrow_mut().clear();
            }
            self.record_g6(
                plugin_id,
                prev_node,
                "disable_plugin",
                PluginLifecycleNode::Disabled,
                Vec::new(),
                None,
            );
        }
        true
    }

    /// Evaluates SHA-256 content-hash trust for `plugin_id`, returning `Some(modal)`
    /// when a `DecisionCard` approval dialog must be shown.
    pub(crate) fn evaluate_trust_for_modal(
        &self,
        plugin_id: &str,
        now_clock: Option<f64>,
        pending_command: Option<String>,
    ) -> Result<Option<PluginApprovalModalState>, ExternalPluginRuntimeError> {
        let slot = self
            .slots
            .get(plugin_id)
            .ok_or_else(|| ExternalPluginRuntimeError::UnknownPlugin(plugin_id.to_owned()))?;
        let req = ManifestPermissionRequest::from_external_manifest(&slot.discovered.manifest);
        for perm in &req.permissions {
            if permission_spec(perm).is_none() {
                return Err(ExternalPluginRuntimeError::ExecutionFailed {
                    plugin_id: plugin_id.to_owned(),
                    message: format!("plugin manifest rejected: unknown permission '{perm}'"),
                    rolled_back: false,
                    tripped_breaker: false,
                });
            }
        }
        let needs_high_risk_trust = req
            .permissions
            .iter()
            .any(|p| requires_content_hash_trust(p))
            || !req.allowed_domains.is_empty()
            || !req.allowed_dirs.is_empty()
            || !req.allowed_commands.is_empty()
            || !req.requested_secrets.is_empty();
        if !needs_high_risk_trust {
            return Ok(None);
        }
        let hash = hash_plugin_dir(&slot.discovered.root_dir).map_err(|err| {
            ExternalPluginRuntimeError::ExecutionFailed {
                plugin_id: plugin_id.to_owned(),
                message: format!("failed hashing plugin bundle: {err}"),
                rolled_back: false,
                tripped_breaker: false,
            }
        })?;
        let decision = self.approvals.evaluate_trust(plugin_id, &req, &hash);
        match decision {
            TrustDecision::Allowed => Ok(None),
            needs @ TrustDecision::NeedsApproval { .. } => {
                Ok(PluginApprovalModalState::from_trust_decision(
                    plugin_id.to_owned(),
                    slot.discovered.manifest.name.clone(),
                    slot.discovered.manifest.description.clone(),
                    slot.discovered.root_dir.clone(),
                    req,
                    needs,
                    now_clock,
                    pending_command,
                ))
            }
            TrustDecision::Rejected { reason } => {
                Err(ExternalPluginRuntimeError::ExecutionFailed {
                    plugin_id: plugin_id.to_owned(),
                    message: format!("plugin manifest rejected: {reason}"),
                    rolled_back: false,
                    tripped_breaker: false,
                })
            }
        }
    }

    /// Synchronizes the read-only active document snapshot for all panel plugins
    /// (zero disk I/O in `view()`).
    pub(crate) fn sync_panel_snapshot(&mut self, snapshot: PanelSnapshotContext) {
        self.panel_snapshot = snapshot.clone();
        for slot in self.slots.values_mut() {
            slot.bridge.borrow_mut().panel_ctx = snapshot.clone();
        }
    }

    /// Reclaims any awake VM that has been idle longer than `self.idle_timeout`,
    /// releasing 100% of its VM heap memory (`memory_bytes = 0`).
    pub(crate) fn reclaim_idle_vms(&mut self, now: Instant) -> usize {
        let mut reclaimed_ids = Vec::new();
        for (id, slot) in &mut self.slots {
            if !slot.is_awake() {
                continue;
            }
            let idle_for = slot
                .last_used
                .map_or(Duration::ZERO, |t| now.saturating_duration_since(t));
            if idle_for >= self.idle_timeout {
                slot.script = None;
                slot.watching = false;
                slot.metrics.memory_bytes = 0;
                slot.lifecycle = DormantLifecycleState::IdleReclaimed;
                reclaimed_ids.push(id.clone());
            }
        }
        let count = reclaimed_ids.len();
        for id in reclaimed_ids {
            self.record_g6(
                &id,
                PluginLifecycleNode::AwakeIdle,
                "idle_reclaim_300s",
                PluginLifecycleNode::Dormant,
                Vec::new(),
                None,
            );
        }
        count
    }

    /// Polls ONLY awake plugin VMs (zero CPU when all plugins are dormant!) and
    /// reclaims idle VMs. Never invokes a Rune `Waker` synchronously.
    pub(crate) fn poll(&mut self, now: f64, tx: &mut Tx) -> bool {
        if self.active_vm_count() == 0 {
            return false;
        }
        let mut changed = false;
        for slot in self.slots.values_mut() {
            if let Some(script) = &slot.script
                && script.poll(now, tx)
            {
                slot.metrics.memory_bytes = script.memory();
                slot.last_used = Some(Instant::now());
                changed = true;
            }
        }
        changed | (self.reclaim_idle_vms(Instant::now()) > 0)
    }
}

fn is_timeout_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    ["time slice", "timeout", "step limit", "cpu"]
        .into_iter()
        .any(|needle| lower.contains(needle))
}
