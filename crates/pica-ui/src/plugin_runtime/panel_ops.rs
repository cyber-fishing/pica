//! Transactional command execution, native `@rune/ui` panel rendering, and live
//! hot-reload operations for [`ExternalPluginRuntime`].

use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use pica_buffer::Timestamp;
use pica_workbench::plugin_contract::{MAX_HEAP_BYTES, SLICE_MS};
use pica_workbench::plugin_host::{DormantLifecycleState, PluginRuntimeStatus};
use pica_workbench::plugin_security::hash_plugin_dir;
use pica_workbench::state_graph::g2_runtime::{HostWriteContext, check_doc_write_allowed};
use pica_workbench::state_graph::plugin_graph::PluginLifecycleNode;
use pica_workbench::state_graph::{StoreAccess, StoreId, StoreOp};
use pica_workspace::{DocumentId, WorkspaceSession};
use rune::{El, Tx, col};
use rune_psychoscript::{Data, Script, ScriptOptions};

use crate::theme::WorkbenchTheme;

use super::backend::load_plugin_sources;
#[cfg(test)]
use super::bridge::PanelSnapshotContext;
use super::bridge::{TransactionBridge, install_three_primitives};
use super::ui_bridge::{
    install_pica_ui_nodes, render_empty_plugin_panel, render_panel_error_card,
    render_plugin_panel_frame,
};
use super::{
    ExternalCommandOutcome, ExternalPluginRuntime, ExternalPluginRuntimeError, is_timeout_error,
};

impl ExternalPluginRuntime {
    /// Lazily boots `plugin_id`'s `Script` VM with contract guardrails (`50 ms`
    /// `Clock::ThreadCpu` slice, `4 MiB` heap ceiling, 3 primitives, and
    /// `@rune/ui` host nodes when it contributes a panel).
    pub(crate) fn ensure_booted(
        &mut self,
        plugin_id: &str,
    ) -> Result<String, ExternalPluginRuntimeError> {
        let (root_dir, entry_rel, bytecode_path, is_panel, bridge_shared) = {
            let slot = self
                .slots
                .get(plugin_id)
                .ok_or_else(|| ExternalPluginRuntimeError::UnknownPlugin(plugin_id.to_owned()))?;
            if !slot.enabled {
                return Err(ExternalPluginRuntimeError::Disabled(plugin_id.to_owned()));
            }
            if let PluginRuntimeStatus::Paused { reason } = &slot.metrics.status {
                return Err(ExternalPluginRuntimeError::Paused {
                    plugin_id: plugin_id.to_owned(),
                    reason: reason.clone(),
                });
            }
            (
                slot.discovered.root_dir.clone(),
                slot.discovered.manifest.entry.clone(),
                slot.discovered.bytecode_path.clone(),
                slot.discovered.manifest.has_panel_slot(),
                Rc::clone(&slot.bridge),
            )
        };

        let live_hash = hash_plugin_dir(&root_dir).map_err(|err| {
            ExternalPluginRuntimeError::ExecutionFailed {
                plugin_id: plugin_id.to_owned(),
                message: format!("failed hashing plugin bundle: {err}"),
                rolled_back: false,
                tripped_breaker: false,
            }
        })?;
        if let Some(modal) = self.evaluate_trust_for_modal(plugin_id, None, None)? {
            self.record_g6(
                plugin_id,
                PluginLifecycleNode::Dormant,
                "request_high_risk",
                PluginLifecycleNode::AwaitingApproval,
                Vec::new(),
                None,
            );
            return Err(ExternalPluginRuntimeError::ApprovalRequired(Box::new(
                modal,
            )));
        }

        let needs_boot = self
            .slots
            .get(plugin_id)
            .is_some_and(|s| s.script.is_none());
        if needs_boot {
            let start = Instant::now();
            let sources = load_plugin_sources(&root_dir, &entry_rel, bytecode_path.as_deref())
                .map_err(|msg| ExternalPluginRuntimeError::ExecutionFailed {
                    plugin_id: plugin_id.to_owned(),
                    message: msg,
                    rolled_back: false,
                    tripped_breaker: false,
                })?;

            let mut options = ScriptOptions::new()
                .time_limit(Duration::from_millis(SLICE_MS))
                .memory_limit(MAX_HEAP_BYTES)
                .with_ui(is_panel)
                .setup(move |host| install_three_primitives(host, Rc::clone(&bridge_shared)));
            if is_panel {
                options = install_pica_ui_nodes(options);
            }

            let script = Script::with_options(plugin_id, sources, options);
            let load_ms = start.elapsed().as_secs_f64() * 1000.0;
            if let Some(err) = script.error() {
                let is_timeout = is_timeout_error(&err.message);
                let tripped = self
                    .slots
                    .get_mut(plugin_id)
                    .is_some_and(|s| s.record_failure(err.message.clone(), is_timeout));
                return Err(ExternalPluginRuntimeError::ExecutionFailed {
                    plugin_id: plugin_id.to_owned(),
                    message: err.message,
                    rolled_back: false,
                    tripped_breaker: tripped,
                });
            }
            if let Some(slot) = self.slots.get_mut(plugin_id) {
                slot.metrics.load_ms = load_ms;
                slot.metrics.memory_bytes = script.memory();
                slot.lifecycle = DormantLifecycleState::Active;
                slot.content_hash = Some(live_hash.clone());
                slot.last_used = Some(Instant::now());
                slot.script = Some(script);
            }
            self.record_g6(
                plugin_id,
                PluginLifecycleNode::Dormant,
                "wake_low_risk",
                PluginLifecycleNode::AwakeIdle,
                Vec::new(),
                None,
            );
            self.drain_dormant_events_into_vm(plugin_id);
        } else if let Some(slot) = self.slots.get_mut(plugin_id) {
            slot.content_hash = Some(live_hash.clone());
        }
        Ok(live_hash)
    }

    fn drain_dormant_events_into_vm(&mut self, plugin_id: &str) {
        let pending = self
            .dormant_events
            .get(plugin_id)
            .map(|c| c.borrow_mut().drain())
            .unwrap_or_default();
        if pending.is_empty() {
            return;
        }
        let Some(script) = self.slots.get(plugin_id).and_then(|s| s.script.as_ref()) else {
            return;
        };
        for ev in pending {
            let payload_data = serde_json::from_str::<serde_json::Value>(&ev.payload_json)
                .map(|v| Data::from_json(&v))
                .unwrap_or_else(|_| Data::String(ev.payload_json));
            let _ = script.query("onEvent", [Data::String(ev.event), payload_data]);
        }
    }

    /// Executes an external plugin's `runCommand(commandId, { dry_run })` under
    /// transactional staging, committing all staged edits as **1 atomic
    /// `TransactionOrigin::Plugin` + `UndoPolicy::Boundary` step** on success or
    /// rolling back completely on any JS exception, timeout, or heap breach.
    #[cfg(test)]
    pub(crate) fn invoke_command(
        &mut self,
        plugin_id: &str,
        command_id: &str,
        workspace: &mut WorkspaceSession,
        active_doc_id: Option<DocumentId>,
        dry_run: bool,
    ) -> Result<ExternalCommandOutcome, ExternalPluginRuntimeError> {
        self.invoke_command_checked(
            plugin_id,
            command_id,
            workspace,
            active_doc_id,
            dry_run,
            None,
        )
    }

    /// Executes an external plugin command with optional host `G1 + G2` write
    /// gating (`#563`): read-only or `dry_run` commands always proceed, while
    /// non-empty `Write(S1)` commits are rejected and rolled back whenever the
    /// active host state forbids document writes (e.g. `ReadOnly` / modal).
    pub(crate) fn invoke_command_checked(
        &mut self,
        plugin_id: &str,
        command_id: &str,
        workspace: &mut WorkspaceSession,
        active_doc_id: Option<DocumentId>,
        dry_run: bool,
        host_write_ctx: Option<HostWriteContext>,
    ) -> Result<ExternalCommandOutcome, ExternalPluginRuntimeError> {
        let live_hash = self.ensure_booted(plugin_id)?;
        self.record_g6(
            plugin_id,
            PluginLifecycleNode::AwakeIdle,
            "invoke_command",
            PluginLifecycleNode::Executing,
            Vec::new(),
            None,
        );
        let start = Instant::now();

        let tx_bridge = TransactionBridge::capture(
            workspace,
            active_doc_id,
            self.approvals.clone(),
            live_hash,
            Arc::clone(&self.vault),
            self.http_transport.clone(),
            dry_run,
        );

        let bridge_rc = {
            let slot = self
                .slots
                .get(plugin_id)
                .ok_or_else(|| ExternalPluginRuntimeError::UnknownPlugin(plugin_id.to_owned()))?;
            let rc = Rc::clone(&slot.bridge);
            {
                let mut b = rc.borrow_mut();
                b.reset_print_budget();
                b.active_tx = Some(tx_bridge);
            }
            rc
        };

        let mut opts_map = BTreeMap::new();
        opts_map.insert("dry_run".to_owned(), Data::Bool(dry_run));
        let query_res = {
            let script = self
                .slots
                .get(plugin_id)
                .and_then(|s| s.script.as_ref())
                .ok_or_else(|| ExternalPluginRuntimeError::Disabled(plugin_id.to_owned()))?;
            script.query(
                "runCommand",
                [Data::String(command_id.to_owned()), Data::Map(opts_map)],
            )
        };

        let (taken_tx, print_logs, print_truncated) = {
            let mut b = bridge_rc.borrow_mut();
            (b.active_tx.take(), b.print_logs.clone(), b.print_truncated)
        };

        match query_res {
            Err(err) => {
                // Dropping `taken_tx` discards all staged mutations (100% rollback!).
                drop(taken_tx);
                let is_timeout = is_timeout_error(&err.message);
                let tripped = self
                    .slots
                    .get_mut(plugin_id)
                    .is_some_and(|s| s.record_failure(err.message.clone(), is_timeout));
                if tripped {
                    self.record_g6(
                        plugin_id,
                        PluginLifecycleNode::Executing,
                        "trip_3_strike_breaker",
                        PluginLifecycleNode::PausedCircuitBreaker,
                        Vec::new(),
                        None,
                    );
                } else {
                    self.record_g6(
                        plugin_id,
                        PluginLifecycleNode::Executing,
                        "fail_and_rollback",
                        PluginLifecycleNode::AwakeIdle,
                        Vec::new(),
                        None,
                    );
                }
                Err(ExternalPluginRuntimeError::ExecutionFailed {
                    plugin_id: plugin_id.to_owned(),
                    message: err.message,
                    rolled_back: true,
                    tripped_breaker: tripped,
                })
            }
            Ok(result_data) => {
                let mut committed_docs = Vec::new();
                let mut committed_edit_count = 0usize;
                if !dry_run && let Some(tx_state) = taken_tx {
                    let commits = tx_state.into_commit_batches(plugin_id);
                    if !commits.is_empty()
                        && let Some(ctx) = host_write_ctx
                        && let Err(reason) = check_doc_write_allowed(
                            ctx,
                            &format!("plugin:{plugin_id}"),
                            "commit_tx",
                            Some(&mut self.graph_trace),
                        )
                    {
                        self.record_g6(
                            plugin_id,
                            PluginLifecycleNode::Executing,
                            "fail_and_rollback",
                            PluginLifecycleNode::AwakeIdle,
                            Vec::new(),
                            None,
                        );
                        return Err(ExternalPluginRuntimeError::ExecutionFailed {
                            plugin_id: plugin_id.to_owned(),
                            message: format!("host state graph blocked document write: {reason}"),
                            rolled_back: true,
                            tripped_breaker: false,
                        });
                    }
                    let now_ms = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
                    let ts = Timestamp::from_millis(now_ms);
                    for commit in commits {
                        let doc_id = if let Some(id) = commit.doc_id {
                            id
                        } else {
                            let rel = workspace.resolve(&commit.path).map_err(|e| {
                                ExternalPluginRuntimeError::ExecutionFailed {
                                    plugin_id: plugin_id.to_owned(),
                                    message: format!("invalid commit path '{}': {e}", commit.path),
                                    rolled_back: true,
                                    tripped_breaker: false,
                                }
                            })?;
                            workspace.open_document(&rel).map_err(|e| {
                                ExternalPluginRuntimeError::ExecutionFailed {
                                    plugin_id: plugin_id.to_owned(),
                                    message: format!("failed opening '{}': {e}", commit.path),
                                    rolled_back: true,
                                    tripped_breaker: false,
                                }
                            })?
                        };
                        let atomic_tx = commit.batch.into_atomic_transaction();
                        let doc = workspace.document_mut(doc_id).ok_or_else(|| {
                            ExternalPluginRuntimeError::ExecutionFailed {
                                plugin_id: plugin_id.to_owned(),
                                message: format!("document '{}' unavailable", commit.path),
                                rolled_back: true,
                                tripped_breaker: false,
                            }
                        })?;
                        doc.commit(None, &atomic_tx, Some(commit.batch.base_revision), ts)
                            .map_err(|e| ExternalPluginRuntimeError::ExecutionFailed {
                                plugin_id: plugin_id.to_owned(),
                                message: format!("atomic commit failed for '{}': {e}", commit.path),
                                rolled_back: true,
                                tripped_breaker: false,
                            })?;
                        committed_docs.push(commit.path);
                        committed_edit_count =
                            committed_edit_count.saturating_add(commit.edit_count);
                    }
                }
                let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
                if let Some(slot) = self.slots.get_mut(plugin_id) {
                    slot.record_success(elapsed_ms);
                }
                let effects = if committed_edit_count > 0 {
                    vec![StoreOp::new(StoreAccess::Write, StoreId::S1Rope)]
                } else {
                    Vec::new()
                };
                self.record_g6(
                    plugin_id,
                    PluginLifecycleNode::Executing,
                    "commit_tx",
                    PluginLifecycleNode::AwakeIdle,
                    effects,
                    None,
                );
                Ok(ExternalCommandOutcome {
                    result: result_data,
                    committed_docs,
                    committed_edit_count,
                    dry_run,
                    print_logs,
                    print_truncated,
                })
            }
        }
    }

    /// Queries an exported JS helper function on an awake plugin VM.
    #[cfg(test)]
    pub(crate) fn query_plugin(
        &mut self,
        plugin_id: &str,
        fn_name: &str,
        args: Vec<Data>,
    ) -> Result<Data, ExternalPluginRuntimeError> {
        let _ = self.ensure_booted(plugin_id)?;
        let script = self
            .slots
            .get(plugin_id)
            .and_then(|s| s.script.as_ref())
            .ok_or_else(|| ExternalPluginRuntimeError::Disabled(plugin_id.to_owned()))?;
        script
            .query(fn_name, args)
            .map_err(|err| ExternalPluginRuntimeError::ExecutionFailed {
                plugin_id: plugin_id.to_owned(),
                message: err.message,
                rolled_back: false,
                tripped_breaker: false,
            })
    }

    /// Renders an external `@rune/ui` panel plugin, lazily booting it if dormant.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_panel<S: 'static>(
        &mut self,
        plugin_id: &str,
        dark: bool,
        theme: WorkbenchTheme,
        snapshot: Option<PanelSnapshotContext>,
        on_reload: impl Fn(&mut S, &mut Tx) + Clone + 'static,
        on_disable: impl Fn(&mut S, &mut Tx) + Clone + 'static,
    ) -> El {
        if let Some(snap) = snapshot {
            self.sync_panel_snapshot(snap);
        }
        if let Err(err) = self.ensure_booted(plugin_id) {
            let title = self
                .slots
                .get(plugin_id)
                .map_or(plugin_id, |s| s.discovered.manifest.effective_panel_title());
            return render_panel_error_card(
                plugin_id,
                title,
                &err.to_string(),
                false,
                theme,
                on_reload,
                on_disable,
            );
        }
        let render_outcome = self.try_render_script_panel::<S>(plugin_id, dark);
        match render_outcome {
            Ok(body_el) => {
                if let Some(slot) = self.slots.get_mut(plugin_id) {
                    slot.last_good_render_ok = true;
                    slot.last_used = Some(Instant::now());
                    slot.metrics.memory_bytes = slot.script.as_ref().map_or(0, Script::memory);
                }
                self.wrap_panel_with_optional_banner(
                    plugin_id, body_el, theme, on_reload, on_disable,
                )
            }
            Err(err_msg) => {
                let is_timeout = is_timeout_error(&err_msg);
                let (title, has_last_good) = if let Some(slot) = self.slots.get_mut(plugin_id) {
                    slot.record_failure(err_msg.clone(), is_timeout);
                    (
                        slot.discovered.manifest.effective_panel_title().to_owned(),
                        slot.last_good_render_ok,
                    )
                } else {
                    (plugin_id.to_owned(), false)
                };
                render_panel_error_card(
                    plugin_id,
                    &title,
                    &err_msg,
                    has_last_good,
                    theme,
                    on_reload,
                    on_disable,
                )
            }
        }
    }

    /// Read-only render path for `view()` (`outline_inspector_view`) — performs
    /// zero disk I/O and renders the active already-booted `@rune/ui` panel or
    /// non-intrusive error card.
    pub(crate) fn render_active_panel_readonly<S: 'static>(
        &self,
        dark: bool,
        theme: WorkbenchTheme,
        on_reload: impl Fn(&mut S, &mut Tx) + Clone + 'static,
        on_disable: impl Fn(&mut S, &mut Tx) + Clone + 'static,
    ) -> El {
        let Some(plugin_id) = self.active_panel_id() else {
            return render_empty_plugin_panel(theme);
        };
        let Some(slot) = self.slots.get(plugin_id) else {
            return render_empty_plugin_panel(theme);
        };
        if let Some(err) = &slot.last_error
            && slot.script.is_none()
        {
            return render_panel_error_card(
                plugin_id,
                slot.discovered.manifest.effective_panel_title(),
                err,
                slot.last_good_render_ok,
                theme,
                on_reload,
                on_disable,
            );
        }
        if slot.script.is_none() {
            return render_plugin_panel_frame(
                plugin_id,
                slot.discovered.manifest.effective_panel_title(),
                &slot.discovered.manifest.version,
                false,
                true,
                render_empty_plugin_panel(theme),
                theme,
                on_reload,
                on_disable,
            );
        }
        match self.try_render_script_panel::<S>(plugin_id, dark) {
            Ok(body_el) => self
                .wrap_panel_with_optional_banner(plugin_id, body_el, theme, on_reload, on_disable),
            Err(err_msg) => render_panel_error_card(
                plugin_id,
                slot.discovered.manifest.effective_panel_title(),
                &err_msg,
                slot.last_good_render_ok,
                theme,
                on_reload,
                on_disable,
            ),
        }
    }

    fn try_render_script_panel<S: 'static>(
        &self,
        plugin_id: &str,
        dark: bool,
    ) -> Result<El, String> {
        let slot = self
            .slots
            .get(plugin_id)
            .ok_or_else(|| format!("unknown plugin '{plugin_id}'"))?;
        let script = slot
            .script
            .as_ref()
            .ok_or_else(|| format!("plugin '{plugin_id}' is dormant"))?;
        if let Some(err) = script.error() {
            return Err(err.message);
        }
        let module = script
            .module()
            .ok_or_else(|| "plugin module exports unavailable".to_owned())?;
        let render_fn = script
            .with_ctx(|ctx| module.get_fn(ctx, "render"))
            .flatten()
            .ok_or_else(|| "panel plugin does not export render()".to_owned())?;
        match script.try_render_fn::<S>(dark, &render_fn, &[]) {
            Ok(Some(el)) => Ok(el),
            Ok(None) => Ok(rune::el()),
            Err(err) => Err(err.message),
        }
    }

    fn wrap_panel_with_optional_banner<S: 'static>(
        &self,
        plugin_id: &str,
        body_el: El,
        theme: WorkbenchTheme,
        on_reload: impl Fn(&mut S, &mut Tx) + Clone + 'static,
        on_disable: impl Fn(&mut S, &mut Tx) + Clone + 'static,
    ) -> El {
        let Some(slot) = self.slots.get(plugin_id) else {
            return body_el;
        };
        let (has_error_banner, combined) = match &slot.last_error {
            Some(err) => (
                true,
                col()
                    .w_full()
                    .min_w(0.0)
                    .gap(8.0)
                    .child(render_panel_error_card(
                        plugin_id,
                        slot.discovered.manifest.effective_panel_title(),
                        err,
                        true,
                        theme,
                        on_reload.clone(),
                        on_disable.clone(),
                    ))
                    .child(body_el),
            ),
            None => (false, body_el),
        };
        render_plugin_panel_frame(
            plugin_id,
            slot.discovered.manifest.effective_panel_title(),
            &slot.discovered.manifest.version,
            slot.is_awake(),
            !has_error_banner,
            combined,
            theme,
            on_reload,
            on_disable,
        )
    }

    /// Hot-reloads `plugin_id` from disk preserving `saveHotState` -> `loadHotState`,
    /// retaining the last-good VM on error and surfacing `slot.last_error`.
    pub(crate) fn reload_plugin(&mut self, plugin_id: &str) -> Result<(), String> {
        let (root_dir, entry_rel, bytecode_path, has_script) = {
            let slot = self
                .slots
                .get(plugin_id)
                .ok_or_else(|| format!("unknown external plugin '{plugin_id}'"))?;
            (
                slot.discovered.root_dir.clone(),
                slot.discovered.manifest.entry.clone(),
                slot.discovered.bytecode_path.clone(),
                slot.script.is_some(),
            )
        };
        if !has_script {
            return self
                .ensure_booted(plugin_id)
                .map(|_| ())
                .map_err(|e| e.to_string());
        }
        let live_hash = hash_plugin_dir(&root_dir).map_err(|e| e.to_string())?;
        if let Ok(Some(modal)) = self.evaluate_trust_for_modal(plugin_id, None, None) {
            let msg = format!(
                "reload blocked: script hash changed ({}) — re-approval required",
                modal.current_content_hash
            );
            if let Some(slot) = self.slots.get_mut(plugin_id) {
                slot.last_error = Some(msg.clone());
            }
            return Err(msg);
        }
        let sources = load_plugin_sources(&root_dir, &entry_rel, bytecode_path.as_deref())?;
        let reload_res = {
            let slot = self
                .slots
                .get(plugin_id)
                .ok_or_else(|| format!("unknown external plugin '{plugin_id}'"))?;
            let script = slot
                .script
                .as_ref()
                .ok_or_else(|| "plugin VM not awake".to_owned())?;
            script.reload(sources)
        };
        match reload_res {
            Ok(_) => {
                if let Some(slot) = self.slots.get_mut(plugin_id) {
                    slot.content_hash = Some(live_hash);
                    slot.last_error = None;
                    slot.metrics.consecutive_failures = 0;
                    slot.metrics.memory_bytes = slot.script.as_ref().map_or(0, Script::memory);
                    slot.last_used = Some(Instant::now());
                }
                Ok(())
            }
            Err(err) => {
                if let Some(slot) = self.slots.get_mut(plugin_id) {
                    slot.last_error = Some(err.message.clone());
                }
                Err(err.message)
            }
        }
    }

    /// Starts filesystem watching (`Script::watch`, 40 ms debounce) on an awake plugin.
    #[allow(dead_code)]
    pub(crate) fn enable_watch(&mut self, plugin_id: &str) -> Result<(), String> {
        let _ = self.ensure_booted(plugin_id).map_err(|e| e.to_string())?;
        let Some(slot) = self.slots.get_mut(plugin_id) else {
            return Err(format!("unknown external plugin '{plugin_id}'"));
        };
        if !slot.watching
            && let Some(script) = &slot.script
        {
            script
                .watch(&slot.discovered.root_dir)
                .map_err(|e| format!("failed watching plugin dir: {e}"))?;
            slot.watching = true;
        }
        Ok(())
    }
}
