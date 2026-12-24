//! Bridges `pica-ui` live window/app state with `pica-workbench`'s `G1`/`G3`/`G4`/`G5`
//! state-graph runtime engines and builds the `pica status --json` `state_graph` payload (`#565`).

use pica_editor::ProjectionPolicy;
use pica_workbench::state_graph::TransitionTrace;
use pica_workbench::state_graph::g1_runtime::{
    G1Node, projection_switch_action, record_g1_transition, surface_switch_action,
};
use pica_workbench::state_graph::g3_runtime::{G3Cleanup, G3Event, G3Node, G3StepResult, step_g3};
use pica_workbench::state_graph::g4_runtime::{G4Event, G4Node, G4StepResult, step_g4};
use pica_workbench::state_graph::g5_runtime::{G5Event, G5Node, G5StepResult, step_g5};
use pica_workspace::{DocumentId, SaveOutcome, WorkspaceError};

use crate::workbench_host::{ActiveSurface, AppSubsystems, WindowSessionMode};

use super::host::WorkbenchState;
use super::types::WindowState;

impl WindowState {
    /// Projects this window's current session mode, active surface, and document
    /// projection into its canonical `G1` node.
    #[must_use]
    pub(crate) fn g1_node(
        &self,
        has_workspace: bool,
        projection: Option<ProjectionPolicy>,
    ) -> G1Node {
        if !has_workspace {
            return G1Node::Launcher;
        }
        match self.sub.session_mode {
            WindowSessionMode::SingleFile { .. } => return G1Node::SingleFileDoc,
            WindowSessionMode::QuickNote { .. } => return G1Node::QuickNoteInbox,
            WindowSessionMode::Workspace => {}
        }
        match crate::workbench_chrome::effective_surface(self) {
            ActiveSurface::Document => match projection {
                Some(ProjectionPolicy::Reading) => G1Node::WorkspaceDocReadOnly,
                Some(ProjectionPolicy::RawSource) => G1Node::WorkspaceDocRaw,
                _ => G1Node::WorkspaceDocLive,
            },
            ActiveSurface::FolderBrowser => G1Node::WorkspaceFolderBrowser,
            ActiveSurface::Pdf(_) => G1Node::WorkspacePdf,
            ActiveSurface::Resource(_) => G1Node::WorkspaceResource,
            ActiveSurface::Problems
            | ActiveSurface::Review
            | ActiveSurface::Tasks
            | ActiveSurface::Artifacts => G1Node::WorkspaceUtility,
            ActiveSurface::Settings => G1Node::WorkspaceSettings,
            ActiveSurface::SyntaxStudio => G1Node::WorkspaceSyntaxStudio,
        }
    }

    /// Projects this window's live micro-interaction flags into its canonical `G3` node.
    #[must_use]
    pub(crate) fn g3_node(&self) -> G3Node {
        if self.composition.is_some() {
            G3Node::ImeComposing
        } else if self.ime_cancelled_waiting_reset {
            G3Node::ImeCancelledDrain
        } else if self
            .pointer_drag_scroll
            .as_ref()
            .is_some_and(|ds| ds.active && ds.in_edge_zone)
        {
            G3Node::DragAutoscrolling
        } else if self.pointer_pressing
            || self
                .pointer_drag_scroll
                .as_ref()
                .is_some_and(|ds| ds.active)
        {
            G3Node::PointerSelecting
        } else if self.sub.dragging_tab.is_some() {
            G3Node::TabDragging
        } else if self.sub.table_menu.active_cell.is_some() {
            G3Node::TableCellEditing
        } else {
            G3Node::Idle
        }
    }

    /// Traces a document projection change (`Live` / `Raw` / `ReadOnly`) in `G1`.
    pub(crate) fn record_g1_projection_change(
        &mut self,
        from: ProjectionPolicy,
        to: ProjectionPolicy,
    ) {
        let map = |p: ProjectionPolicy| match p {
            ProjectionPolicy::LiveWysiwyg => G1Node::WorkspaceDocLive,
            ProjectionPolicy::RawSource => G1Node::WorkspaceDocRaw,
            ProjectionPolicy::Reading => G1Node::WorkspaceDocReadOnly,
        };
        let from_node = map(from);
        let to_node = map(to);
        if let Some(action) = projection_switch_action(from_node, to_node) {
            let _ = record_g1_transition(
                &mut self.graph_trace,
                from_node,
                action,
                to_node,
                Vec::new(),
            );
        }
    }

    /// Cancels active IME composition and clears in-flight pointer drag/autoscroll gestures
    /// before leaving the document editing surface or mounting a blocking overlay (`G3` `OnExit`).
    pub(crate) fn abort_editor_gestures(
        &mut self,
        workspace: &mut pica_workspace::WorkspaceSession,
    ) {
        self.cancel_composition_in(workspace);
        self.clear_pointer_gesture();
        if self.sub.table_menu.active_cell.is_some() {
            let _ = self.step_and_apply_g3(G3Event::ExitTableOrToRaw, false, None);
        }
    }

    /// Updates `self.sub.active_surface` and traces the canonical `G1` surface transition.
    pub(crate) fn set_active_surface_traced(&mut self, next: ActiveSurface) {
        if self.sub.active_surface == next {
            return;
        }
        if next != ActiveSurface::Document
            && (self.pointer_pressing || self.pointer_drag_scroll.is_some())
        {
            self.clear_pointer_gesture();
        }
        let from_node = self.g1_node(true, None);
        self.sub.active_surface = next;
        let to_node = self.g1_node(true, None);
        if from_node == to_node {
            return;
        }
        if let Some(action) = surface_switch_action(from_node, to_node) {
            let _ = record_g1_transition(
                &mut self.graph_trace,
                from_node,
                action,
                to_node,
                Vec::new(),
            );
        } else if let Some(to_doc) = surface_switch_action(from_node, G1Node::WorkspaceDocLive)
            && let Some(from_doc) = surface_switch_action(G1Node::WorkspaceDocLive, to_node)
        {
            // Direct surface-to-surface jump routes conceptually through WorkspaceDocLive.
            let _ = record_g1_transition(
                &mut self.graph_trace,
                from_node,
                to_doc,
                G1Node::WorkspaceDocLive,
                Vec::new(),
            );
            let _ = record_g1_transition(
                &mut self.graph_trace,
                G1Node::WorkspaceDocLive,
                from_doc,
                to_node,
                Vec::new(),
            );
        }
    }

    /// Validates and traces a `G3` editor micro-interaction step from live window state.
    pub(crate) fn step_g3(&mut self, event: G3Event, read_only: bool) -> G3StepResult {
        let current = self.g3_node();
        step_g3(current, event, read_only, Some(&mut self.graph_trace))
    }

    /// Executes mandatory [`G3Cleanup`] effects emitted by [`step_g3`] so UI cleanup
    /// state stays strictly synchronized with the single-source `G3` graph (`#569`).
    pub(crate) fn apply_g3_cleanups(
        &mut self,
        cleanups: &[G3Cleanup],
        mut workspace: Option<&mut pica_workspace::WorkspaceSession>,
    ) {
        for &cleanup in cleanups {
            match cleanup {
                G3Cleanup::ClearMarkedRange => {
                    if let Some(composition) = self.composition.take()
                        && let Some(ws) = workspace.as_deref_mut()
                        && let Some(pane) = ws
                            .document_mut(composition.document)
                            .and_then(|doc| doc.pane_mut(composition.pane))
                    {
                        pane.set_marked_range(None);
                    }
                }
                G3Cleanup::ArmZombieCommitSuppression => {
                    self.ime_cancelled_waiting_reset = true;
                }
                G3Cleanup::ClearZombieSuppression => {
                    self.ime_cancelled_waiting_reset = false;
                }
                G3Cleanup::ClearPointerGestureAndUnfreezeReveal => {
                    self.pointer_pressing = false;
                    self.pointer_anchor = None;
                    self.pointer_reveal_frozen = None;
                    self.pointer_select_mode = crate::pointer_autoscroll::PointerSelectMode::Char;
                }
                G3Cleanup::StopAutoscroll => {
                    self.pointer_drag_scroll = None;
                }
                G3Cleanup::ClearDraggingTab => {
                    self.sub.dragging_tab = None;
                }
                G3Cleanup::CloseTableMenu => {
                    self.sub.table_menu.close();
                    self.sub.table_menu.table_range = None;
                    self.sub.table_menu.active_cell = None;
                }
            }
        }
    }

    /// Steps `G3` from live state and immediately applies every returned [`G3Cleanup`].
    pub(crate) fn step_and_apply_g3(
        &mut self,
        event: G3Event,
        read_only: bool,
        workspace: Option<&mut pica_workspace::WorkspaceSession>,
    ) -> G3StepResult {
        let res = self.step_g3(event, read_only);
        self.apply_g3_cleanups(&res.cleanups, workspace);
        res
    }
}

/// Borrowed workspace-scoped `G4` persistence tracker threaded through [`super::host::WindowViewMut`].
pub(crate) struct G4TrackerMut<'a> {
    pub(crate) nodes: &'a mut std::collections::BTreeMap<DocumentId, G4Node>,
    pub(crate) trace: &'a mut TransitionTrace,
}

impl G4TrackerMut<'_> {
    /// Advances `doc_id`'s workspace-scoped `G4` persistence machine and logs to `trace`.
    pub(crate) fn step(
        &mut self,
        doc_id: DocumentId,
        doc_label: &str,
        is_saving: bool,
        event: G4Event,
    ) -> G4StepResult {
        let default_node = if matches!(event, G4Event::BeginSave | G4Event::DiscardChanges) {
            G4Node::Dirty
        } else if is_saving {
            G4Node::Saving
        } else {
            G4Node::Clean
        };
        let current = self.nodes.get(&doc_id).copied().unwrap_or(default_node);
        // Edits arriving while an atomic write is already in flight do not abort
        // `Saving`; `handle_save_outcome` transitions `Saving -> Dirty` via
        // `SavedWithNewerEdits` once the worker completes.
        if current == G4Node::Saving && event == G4Event::MutateDoc {
            return G4StepResult {
                next: G4Node::Saving,
                effects: Vec::new(),
                store_ops: Vec::new(),
                allowed: true,
            };
        }
        let res = step_g4(current, event, doc_label, Some(self.trace));
        self.nodes.insert(doc_id, res.next);
        res
    }

    /// Picks `RetrySave` (from `SaveFailed`), `ForceOverwrite` (from `DiskConflict`),
    /// or `BeginSave` (from `Dirty`) when launching a save on `doc_id`.
    pub(crate) fn start_save(&mut self, doc_id: DocumentId, doc_label: &str) -> G4StepResult {
        let ev = match self.nodes.get(&doc_id).copied() {
            Some(G4Node::SaveFailed) => G4Event::RetrySave,
            Some(G4Node::DiskConflict) => G4Event::ForceOverwrite,
            _ => G4Event::BeginSave,
        };
        self.step(doc_id, doc_label, false, ev)
    }
}

impl AppSubsystems {
    /// Returns the workspace-scoped `G4` persistence node for `doc_id`.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn g4_node_for(&self, doc_id: DocumentId, is_dirty: bool) -> G4Node {
        if let Some(&node) = self.doc_persistence_nodes.get(&doc_id) {
            return node;
        }
        if self.save_flow.is_saving(doc_id) {
            G4Node::Saving
        } else if is_dirty {
            G4Node::Dirty
        } else {
            G4Node::Clean
        }
    }

    /// Advances `doc_id`'s workspace-scoped `G4` persistence machine and logs to `graph_trace`.
    pub(crate) fn step_g4(
        &mut self,
        doc_id: DocumentId,
        doc_label: &str,
        event: G4Event,
    ) -> G4StepResult {
        let is_saving = self.save_flow.is_saving(doc_id);
        G4TrackerMut {
            nodes: &mut self.doc_persistence_nodes,
            trace: &mut self.graph_trace,
        }
        .step(doc_id, doc_label, is_saving, event)
    }

    /// Records a canonical `G4` event for `doc_id` using its workspace-relative label.
    pub(crate) fn record_g4_event(
        &mut self,
        workspace: &pica_workspace::WorkspaceSession,
        doc_id: DocumentId,
        event: G4Event,
    ) {
        let label = workspace
            .document_path(doc_id)
            .map_or_else(|| format!("{doc_id:?}"), |p| p.as_str().to_owned());
        let _ = self.step_g4(doc_id, &label, event);
    }

    /// Records `G4Event::BeginSave` (or `RetrySave` from `SaveFailed`) when a save enters flight.
    pub(crate) fn begin_g4_save(
        &mut self,
        workspace: &pica_workspace::WorkspaceSession,
        doc_id: DocumentId,
    ) {
        let label = workspace
            .document_path(doc_id)
            .map_or_else(|| format!("{doc_id:?}"), |p| p.as_str().to_owned());
        let _ = G4TrackerMut {
            nodes: &mut self.doc_persistence_nodes,
            trace: &mut self.graph_trace,
        }
        .start_save(doc_id, &label);
    }

    /// Maps a completed `SaveFlow` outcome to its exact `G4` transition trace.
    pub(crate) fn record_g4_save_outcome(
        &mut self,
        doc_id: DocumentId,
        doc_label: &str,
        outcome: &Result<SaveOutcome, WorkspaceError>,
        newer_edits: bool,
    ) -> G4StepResult {
        let event = match outcome {
            Ok(SaveOutcome::Saved) if newer_edits => G4Event::SavedWithNewerEdits,
            Ok(SaveOutcome::Saved) => G4Event::SavedExact,
            Ok(SaveOutcome::Superseded) | Err(WorkspaceError::DiskChanged { .. }) => {
                G4Event::DiskChanged
            }
            Err(_) => G4Event::IoError,
        };
        let res = step_g4(
            G4Node::Saving,
            event,
            doc_label,
            Some(&mut self.graph_trace),
        );
        self.doc_persistence_nodes.insert(doc_id, res.next);
        res
    }

    /// Drops stale `G4` persistence tracking entries for documents no longer open in `workspace`.
    pub(crate) fn prune_closed_g4_docs(&mut self, workspace: &pica_workspace::WorkspaceSession) {
        self.doc_persistence_nodes
            .retain(|&id, _| workspace.document(id).is_some() || self.save_flow.is_saving(id));
    }

    /// Traces `G5` lock transitions when `settings.mcp.write_mode` changes.
    /// Live `G5` node observation always derives directly from authoritative state
    /// via [`observe_g5_node`] (zero shadow drift).
    pub(crate) fn sync_g5_write_mode(
        &mut self,
        write_mode: pica_settings::McpWriteMode,
        has_inline_hunks: bool,
        has_proposals: bool,
    ) {
        let want_locked = write_mode == pica_settings::McpWriteMode::ReadOnly;
        if want_locked && self.agent_review_node != G5Node::ReadOnlyLocked {
            let _ = step_g5(
                G5Node::IdleWritable,
                G5Event::EngageReadOnlyLock,
                "settings",
                Some(&mut self.graph_trace),
            );
            self.agent_review_node = G5Node::ReadOnlyLocked;
        } else if !want_locked && self.agent_review_node == G5Node::ReadOnlyLocked {
            let _ = step_g5(
                G5Node::ReadOnlyLocked,
                G5Event::ReleaseReadOnlyLock,
                "settings",
                Some(&mut self.graph_trace),
            );
            self.agent_review_node = if has_inline_hunks {
                G5Node::InlineReviewPending
            } else if has_proposals {
                G5Node::ReviewRequiredQueued
            } else {
                G5Node::IdleWritable
            };
        }
    }

    /// Advances the workspace-scoped `G5` Agent review & collision state machine.
    pub(crate) fn step_g5(&mut self, event: G5Event, actor: &str) -> G5StepResult {
        let res = step_g5(
            self.agent_review_node,
            event,
            actor,
            Some(&mut self.graph_trace),
        );
        self.agent_review_node = res.next;
        res
    }
}

fn collect_trace_lines(trace: &TransitionTrace, limit: usize) -> Vec<String> {
    trace
        .format_diagnostics(limit)
        .lines()
        .map(str::to_owned)
        .collect()
}

/// Pure read-only `observe()` projection deriving canonical `G4` persistence node
/// directly from authoritative workspace & window subsystems (zero shadow drift).
#[must_use]
pub(crate) fn observe_g4_node(
    state: &WorkbenchState,
    window_key: &str,
    active_doc: Option<DocumentId>,
) -> G4Node {
    if active_doc.is_none()
        && state
            .windows
            .get(window_key)
            .is_some_and(|w| w.sub.staged_open.active_path().is_some())
    {
        return G4Node::StagedLoading;
    }
    let Some(id) = active_doc else {
        return G4Node::Clean;
    };
    if state.app.save_flow.is_saving(id) {
        G4Node::Saving
    } else if state
        .windows
        .values()
        .any(|w| w.sub.autosave.is_conflicted(id))
    {
        G4Node::DiskConflict
    } else if state
        .windows
        .values()
        .any(|w| w.sub.save_errors.contains_key(&id))
    {
        G4Node::SaveFailed
    } else if state
        .workspace
        .document(id)
        .is_some_and(pica_editor::DocumentSession::is_dirty)
    {
        G4Node::Dirty
    } else {
        G4Node::Clean
    }
}

/// Pure read-only `observe()` projection deriving canonical `G5` Agent review node
/// directly from authoritative settings, collision banner, inline review, and MCP queue.
#[must_use]
pub(crate) fn observe_g5_node(state: &WorkbenchState, window_key: &str) -> G5Node {
    if state.applied_settings(window_key).mcp.write_mode == pica_settings::McpWriteMode::ReadOnly {
        return G5Node::ReadOnlyLocked;
    }
    if state.app.inline_review.total_conflicts() > 0 {
        return G5Node::CollisionAlertActive;
    }
    if state.app.inline_review.total_count() > 0 {
        return G5Node::InlineReviewPending;
    }
    if state.workspace.mcp().proposals().count() > 0 {
        return G5Node::ReviewRequiredQueued;
    }
    G5Node::IdleWritable
}

/// Builds the live `state_graph` diagnostic snapshot exposed by `pica status --json` (`#565`).
#[must_use]
pub(crate) fn build_state_graph_status_json(
    state: &WorkbenchState,
    window_key: &str,
) -> serde_json::Value {
    let github_owns = state.app.github.has_dialog()
        && state
            .app
            .github
            .owns_window(window_key, |k| state.windows.contains_key(k));

    let active_doc = state.active_doc_id(window_key);
    let active_proj = state.windows.get(window_key).and_then(|w| {
        let id = active_doc?;
        let pane_id = w.active_pane_id(id)?;
        state
            .workspace
            .document(id)?
            .pane(pane_id)
            .map(pica_editor::PaneState::projection)
    });

    let (
        g1_id,
        g2_id,
        g3_id,
        doc_write_allowed,
        g6_awake_vms,
        win_lines,
        plugin_lines,
        path_telemetry,
        classification_80_20,
    ) = if let Some(w) = state.windows.get(window_key) {
        let g1 = w.g1_node(state.has_workspace, active_proj);
        let overlays = w.overlay_set(github_owns);
        let g3 = w.g3_node();
        let write_ok = g1.allows_doc_write() && !overlays.blocks_editor_input();
        let counters: serde_json::Map<String, serde_json::Value> = w
            .graph_trace
            .path_telemetry()
            .iter()
            .map(|(action, c)| {
                (
                    action.clone(),
                    serde_json::json!({
                        "hit_count": c.hit_count,
                        "abandon_count": c.abandon_count,
                        "surface_bucket": c.surface_bucket,
                    }),
                )
            })
            .collect();
        let summary = w.graph_trace.classify_80_20();
        (
            g1.g1_node_id(),
            overlays.active_g2_node(),
            g3.g3_node_id(),
            write_ok,
            w.sub.external_plugins.active_vm_count(),
            collect_trace_lines(&w.graph_trace, 16),
            collect_trace_lines(w.sub.external_plugins.graph_trace(), 16),
            serde_json::Value::Object(counters),
            serde_json::json!({
                "hot_paths": summary.hot_paths,
                "cold_hidden_count": summary.cold_hidden_paths.len(),
                "cold_prominent_count": summary.cold_prominent_paths.len(),
            }),
        )
    } else {
        (
            "Launcher",
            "BaseSurface",
            "Idle",
            false,
            0,
            Vec::new(),
            Vec::new(),
            serde_json::json!({}),
            serde_json::json!({
                "hot_paths": [],
                "cold_hidden_count": 0,
                "cold_prominent_count": 0,
            }),
        )
    };

    let g4_id = observe_g4_node(state, window_key, active_doc).g4_node_id();
    let g5_id = observe_g5_node(state, window_key).g5_node_id();
    let app_lines = collect_trace_lines(&state.app.graph_trace, 16);

    serde_json::json!({
        "nodes": {
            "g1": g1_id,
            "g2": g2_id,
            "g3": g3_id,
            "g4": g4_id,
            "g5": g5_id,
            "g6_awake_vms": g6_awake_vms,
        },
        "doc_write_allowed": doc_write_allowed,
        "traces": {
            "window_g1_g2_g3": win_lines,
            "workspace_g4_g5": app_lines,
            "plugin_g6": plugin_lines,
        },
        "path_telemetry": path_telemetry,
        "classification_80_20": classification_80_20,
    })
}
