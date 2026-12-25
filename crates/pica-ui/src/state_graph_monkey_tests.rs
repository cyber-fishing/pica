//! Live headless Layer 3 + 4 + 5 SCC state-graph testing suite (`#573`):
//!
//! - **L3 Refinement Oracle (`ShadowModel`)**: tracks expected `G1`–`G6` and
//!   `S1`–`S7` contracts in lockstep with real headless `TestRuntime` /
//!   `WorkbenchState` + real filesystem (`TempDir`) + real `ExternalPluginRuntime`.
//! - **L4 Coverage-Guided Stateful Monkey + Fault & Crash Injection**:
//!   reuses [`pica_workbench::state_graph::harness::CoverageGuidedScheduler`] to
//!   hunt deep compound states across `G1`–`G6`, injecting real external disk
//!   modifications, disk conflicts, zombie IME commits, drag-autoscroll edges,
//!   Agent safety-lock violations, plugin 3-strike circuit breakers, and full
//!   cold crash-restart session recovery (`SessionState` + `RecoveryController`).
//!   Any failure is automatically minimized via Delta-Debugging
//!   ([`pica_workbench::state_graph::harness::shrink_minimal`]) into a minimal
//!   reproducible `Vec<MonkeyOp>`.
//! - **L5 Render & Geometry Health Audit**: periodically invokes
//!   [`crate::interaction_audit_tests::assert_workbench_invariants`] to verify
//!   Rune panic-free execution, retained-region integrity, finite/non-negative
//!   layout rects, unique element keys/paths, valid UTF-8 selections, and scroll
//!   offset bounds.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use pica_buffer::Timestamp;
use pica_editor::ProjectionPolicy;
use pica_settings::ExternalPluginSource;
use pica_workbench::plugin_host::PluginRuntimeStatus;
use pica_workbench::state_graph::DEFAULT_TRACE_CAPACITY;
use pica_workbench::state_graph::catalog::{
    g1_window_surface_spec, g2_overlay_focus_spec, g3_editor_interaction_spec,
    g4_doc_persistence_spec, g5_agent_review_spec,
};
use pica_workbench::state_graph::harness::{
    CoverageGuidedScheduler, DeterministicRng, shrink_minimal,
};
use pica_workspace::DocumentId;
use rune::Key;

use crate::commands::CommandEffect;
use crate::interaction_audit_tests::{InvariantOptions, assert_workbench_invariants};
use crate::persistence::RecoveryController;
use crate::state::{
    MAIN_WINDOW_KEY, WindowHost as _, WorkbenchRead as _, WorkbenchState,
    build_state_graph_status_json,
};
use crate::test_support::{TestRuntime, TestWorkbench, cmd_key, cmd_shift_key};
use crate::workbench_host::{
    ActiveSurface, capture_session_state, dispatch_command_effect, handle_cli_command,
    reconcile_open_documents, restore_session_state, save_active_document_with_feedback,
    toggle_agent_read_only,
};

const WALK_DOC: &str = "walk.md";
const OTHER_DOC: &str = "other.md";
const MONKEY_PLUGIN_ID: &str = "ext.monkey";

const INITIAL_WALK_CONTENT: &str = "\
# State Graph Monkey

Alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa quebec romeo sierra tango uniform victor whiskey.

| ColA | ColB |
| --- | --- |
| one | two |

```rust
fn sample() -> usize { 42 }
```
";

/// Closed, serializable/reproducible operation alphabet driving live `pica-ui`
/// across all 6 subgraphs (`G1`–`G6`), real disk I/O, faults, and cold restarts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MonkeyOp {
    // G1: Surface, Projection & Split Pane
    SetProjectionLive,
    SetProjectionRaw,
    SetProjectionReading,
    OpenTasksSurface,
    ToggleSettings,
    OpenSyntaxStudio,
    ReturnToWalkDoc,
    SwitchToOtherDoc,
    SplitOrFocusPane,
    CloseAndReopenActiveTab,
    // G2: Overlay Stack & Z-Order Escape Peeling
    ToggleCommandPalette,
    ToggleQuickOpen,
    ToggleFindBar,
    OpenExportDrawer,
    ToggleNotifications,
    OpenLocalHistory,
    CloseDirtyTabAttempt,
    PressEscape,
    // G3: Editor Micro-Interactions, IME, Drag Autoscroll & Motion
    TypeText(u8),
    TypeRichMarkdown(u8),
    EditInSplitPeerPane(u8),
    Undo,
    Redo,
    ImePreedit,
    ImeCommit,
    ImeCancelAndZombieCommit,
    PointerDragEdgeStart,
    PointerRelease,
    CaretMotion(u8),
    CopySelection,
    CutSelection,
    PasteClipboard,
    FormatDocument,
    // G4: Real Disk Save, External Disk Conflict, Multi-Window & Cold Crash Recovery
    SaveActiveDoc,
    StagedOpenLargeFileAndInterrupt(u8),
    FaultExternalDiskEdit(u8),
    ResolveConflictKeepMine,
    ResolveConflictReloadDisk,
    OpenOrCloseAuxWindow,
    FaultCorruptPersistedFiles,
    FaultCrashAndColdRestart,
    // G5: Agent Read-Only Lock, CLI Write & Inline Review
    ToggleAgentReadOnly,
    AgentCliDocWrite(u8),
    AgentInlineKeepAll,
    AgentInlineRevertAll,
    // G6: Real PsychoScript Plugin Write-Gate & 3-Strike Circuit Breaker
    PluginInvokeWrite,
    PluginInjectFaultStrike,
    PluginResetBreaker,
    // Global Bounded Recovery Probe
    PeelToSafeBase,
}

const ALL_OPS: [MonkeyOp; 49] = [
    MonkeyOp::SetProjectionLive,
    MonkeyOp::SetProjectionRaw,
    MonkeyOp::SetProjectionReading,
    MonkeyOp::OpenTasksSurface,
    MonkeyOp::ToggleSettings,
    MonkeyOp::OpenSyntaxStudio,
    MonkeyOp::ReturnToWalkDoc,
    MonkeyOp::SwitchToOtherDoc,
    MonkeyOp::SplitOrFocusPane,
    MonkeyOp::CloseAndReopenActiveTab,
    MonkeyOp::ToggleCommandPalette,
    MonkeyOp::ToggleQuickOpen,
    MonkeyOp::ToggleFindBar,
    MonkeyOp::OpenExportDrawer,
    MonkeyOp::ToggleNotifications,
    MonkeyOp::OpenLocalHistory,
    MonkeyOp::CloseDirtyTabAttempt,
    MonkeyOp::PressEscape,
    MonkeyOp::TypeText(0),
    MonkeyOp::TypeRichMarkdown(0),
    MonkeyOp::EditInSplitPeerPane(0),
    MonkeyOp::Undo,
    MonkeyOp::Redo,
    MonkeyOp::ImePreedit,
    MonkeyOp::ImeCommit,
    MonkeyOp::ImeCancelAndZombieCommit,
    MonkeyOp::PointerDragEdgeStart,
    MonkeyOp::PointerRelease,
    MonkeyOp::CaretMotion(0),
    MonkeyOp::CopySelection,
    MonkeyOp::CutSelection,
    MonkeyOp::PasteClipboard,
    MonkeyOp::FormatDocument,
    MonkeyOp::SaveActiveDoc,
    MonkeyOp::StagedOpenLargeFileAndInterrupt(0),
    MonkeyOp::FaultExternalDiskEdit(0),
    MonkeyOp::ResolveConflictKeepMine,
    MonkeyOp::ResolveConflictReloadDisk,
    MonkeyOp::OpenOrCloseAuxWindow,
    MonkeyOp::FaultCorruptPersistedFiles,
    MonkeyOp::FaultCrashAndColdRestart,
    MonkeyOp::ToggleAgentReadOnly,
    MonkeyOp::AgentCliDocWrite(0),
    MonkeyOp::AgentInlineKeepAll,
    MonkeyOp::AgentInlineRevertAll,
    MonkeyOp::PluginInvokeWrite,
    MonkeyOp::PluginInjectFaultStrike,
    MonkeyOp::PluginResetBreaker,
    MonkeyOp::PeelToSafeBase,
];

/// Illegal-write probe candidates used for explicit 10% illegal-edge probing.
const ILLEGAL_WRITE_OPS: [MonkeyOp; 5] = [
    MonkeyOp::TypeText(13),
    MonkeyOp::Undo,
    MonkeyOp::ImeCommit,
    MonkeyOp::PluginInvokeWrite,
    MonkeyOp::AgentCliDocWrite(17),
];

type SiblingDocSnapshot = (pica_buffer::Revision, String, bool, Vec<(usize, usize)>);

/// Layer 3 lockstep shadow oracle verified against real `WorkbenchState` after
/// every single operation.
#[derive(Clone, Debug, Default)]
struct ShadowModel {
    agent_read_only_locked: bool,
    external_edit_seq: u32,
    crash_restarts: usize,
    disk_conflicts_triggered: usize,
    plugin_breaker_trips: usize,
    sibling_isolation_checks: usize,
    illegal_probes_blocked: usize,
    aux_window_ops: usize,
    corrupt_file_checks: usize,
    unique_legal_edges: BTreeSet<(String, &'static str)>,
    unique_illegal_edges: BTreeSet<(String, &'static str)>,
    seen_g1: BTreeSet<String>,
    seen_g2: BTreeSet<String>,
    seen_g3: BTreeSet<String>,
    seen_g4: BTreeSet<String>,
    seen_g5: BTreeSet<String>,
    seen_g6_statuses: BTreeSet<String>,
    geometry_audits_passed: usize,
    cst_isomorphism_checks: usize,
    staged_open_interrupts: usize,
}

fn op_label(op: MonkeyOp) -> &'static str {
    match op {
        MonkeyOp::SetProjectionLive => "SetProjectionLive",
        MonkeyOp::SetProjectionRaw => "SetProjectionRaw",
        MonkeyOp::SetProjectionReading => "SetProjectionReading",
        MonkeyOp::OpenTasksSurface => "OpenTasksSurface",
        MonkeyOp::ToggleSettings => "ToggleSettings",
        MonkeyOp::OpenSyntaxStudio => "OpenSyntaxStudio",
        MonkeyOp::ReturnToWalkDoc => "ReturnToWalkDoc",
        MonkeyOp::SwitchToOtherDoc => "SwitchToOtherDoc",
        MonkeyOp::SplitOrFocusPane => "SplitOrFocusPane",
        MonkeyOp::CloseAndReopenActiveTab => "CloseAndReopenActiveTab",
        MonkeyOp::ToggleCommandPalette => "ToggleCommandPalette",
        MonkeyOp::ToggleQuickOpen => "ToggleQuickOpen",
        MonkeyOp::ToggleFindBar => "ToggleFindBar",
        MonkeyOp::OpenExportDrawer => "OpenExportDrawer",
        MonkeyOp::ToggleNotifications => "ToggleNotifications",
        MonkeyOp::OpenLocalHistory => "OpenLocalHistory",
        MonkeyOp::CloseDirtyTabAttempt => "CloseDirtyTabAttempt",
        MonkeyOp::PressEscape => "PressEscape",
        MonkeyOp::TypeText(_) => "TypeText",
        MonkeyOp::TypeRichMarkdown(_) => "TypeRichMarkdown",
        MonkeyOp::EditInSplitPeerPane(_) => "EditInSplitPeerPane",
        MonkeyOp::Undo => "Undo",
        MonkeyOp::Redo => "Redo",
        MonkeyOp::ImePreedit => "ImePreedit",
        MonkeyOp::ImeCommit => "ImeCommit",
        MonkeyOp::ImeCancelAndZombieCommit => "ImeCancelAndZombieCommit",
        MonkeyOp::PointerDragEdgeStart => "PointerDragEdgeStart",
        MonkeyOp::PointerRelease => "PointerRelease",
        MonkeyOp::CaretMotion(_) => "CaretMotion",
        MonkeyOp::CopySelection => "CopySelection",
        MonkeyOp::CutSelection => "CutSelection",
        MonkeyOp::PasteClipboard => "PasteClipboard",
        MonkeyOp::FormatDocument => "FormatDocument",
        MonkeyOp::SaveActiveDoc => "SaveActiveDoc",
        MonkeyOp::StagedOpenLargeFileAndInterrupt(_) => "StagedOpenLargeFileAndInterrupt",
        MonkeyOp::FaultExternalDiskEdit(_) => "FaultExternalDiskEdit",
        MonkeyOp::ResolveConflictKeepMine => "ResolveConflictKeepMine",
        MonkeyOp::ResolveConflictReloadDisk => "ResolveConflictReloadDisk",
        MonkeyOp::OpenOrCloseAuxWindow => "OpenOrCloseAuxWindow",
        MonkeyOp::FaultCorruptPersistedFiles => "FaultCorruptPersistedFiles",
        MonkeyOp::FaultCrashAndColdRestart => "FaultCrashAndColdRestart",
        MonkeyOp::ToggleAgentReadOnly => "ToggleAgentReadOnly",
        MonkeyOp::AgentCliDocWrite(_) => "AgentCliDocWrite",
        MonkeyOp::AgentInlineKeepAll => "AgentInlineKeepAll",
        MonkeyOp::AgentInlineRevertAll => "AgentInlineRevertAll",
        MonkeyOp::PluginInvokeWrite => "PluginInvokeWrite",
        MonkeyOp::PluginInjectFaultStrike => "PluginInjectFaultStrike",
        MonkeyOp::PluginResetBreaker => "PluginResetBreaker",
        MonkeyOp::PeelToSafeBase => "PeelToSafeBase",
    }
}

struct CatalogSets {
    g1: BTreeSet<String>,
    g2: BTreeSet<String>,
    g3: BTreeSet<String>,
    g4: BTreeSet<String>,
    g5: BTreeSet<String>,
}

impl CatalogSets {
    fn build() -> Self {
        let ids = |spec: pica_workbench::state_graph::GraphSpec| -> BTreeSet<String> {
            spec.nodes.into_iter().map(|n| n.id).collect()
        };
        Self {
            g1: ids(g1_window_surface_spec()),
            g2: ids(g2_overlay_focus_spec()),
            g3: ids(g3_editor_interaction_spec()),
            g4: ids(g4_doc_persistence_spec()),
            g5: ids(g5_agent_review_spec()),
        }
    }
}

fn install_monkey_plugin(plugins_dir: &Path, rt: &mut TestRuntime) {
    let dir = plugins_dir.join("monkey");
    fs::create_dir_all(&dir).unwrap();
    let manifest = format!(
        "id = \"{MONKEY_PLUGIN_ID}\"\n\
         name = \"Monkey Sandbox Plugin\"\n\
         version = \"1.0.0\"\n\
         layer = 1\n\
         permissions = [\"doc.read\", \"doc.write_tx\"]\n\
         [[commands]]\n\
         id = \"write_note\"\n\
         title = \"Write Note\"\n\
         [[commands]]\n\
         id = \"fault\"\n\
         title = \"Inject Fault\"\n"
    );
    let script = format!(
        r#"module.exports = {{
  runCommand(cmd) {{
    const doc = JSON.parse(__pica("doc.read", JSON.stringify({{ path: "{WALK_DOC}" }})));
    if (typeof doc.text !== "string") {{
      throw new Error("missing doc.text from doc.read");
    }}
    __pica("doc.apply_edits", JSON.stringify({{
      path: "{WALK_DOC}",
      expected_revision: doc.revision,
      edits: [{{ start: 0, end: 0, replacement: "[p] " }}]
    }}));
    if (cmd === "fault") {{
      throw new Error("monkey injected fault");
    }}
    return {{ ok: true }};
  }}
}};"#
    );
    fs::write(dir.join("plugin.toml"), manifest).unwrap();
    fs::write(dir.join("init.js"), script).unwrap();
    rt.state
        .windows
        .get_mut(MAIN_WINDOW_KEY)
        .unwrap()
        .sub
        .external_plugins
        .discover_from_dir(plugins_dir, ExternalPluginSource::Workspace, true);
}

const CORRUPT_STATE_BYTES: &str = "recents = [[[";
const CORRUPT_SESSION_BYTES: &str = "panes = [[[";
const CORRUPT_USAGE_BYTES: &str = "{corrupt usage json kept verbatim";

struct LiveMonkeyEnv {
    rt: TestRuntime,
    plugins_dir: tempfile::TempDir,
    recovery_dir: tempfile::TempDir,
    corrupt_guard_dir: tempfile::TempDir,
    catalog: CatalogSets,
    shadow: ShadowModel,
}

impl LiveMonkeyEnv {
    fn boot() -> Self {
        let plugins_dir = tempfile::tempdir().unwrap();
        let recovery_dir = tempfile::tempdir().unwrap();
        let corrupt_guard_dir = tempfile::tempdir().unwrap();
        fs::write(
            corrupt_guard_dir.path().join("state.toml"),
            CORRUPT_STATE_BYTES,
        )
        .unwrap();
        fs::write(
            corrupt_guard_dir.path().join("session.toml"),
            CORRUPT_SESSION_BYTES,
        )
        .unwrap();
        fs::write(
            corrupt_guard_dir.path().join("usage_stats.json"),
            CORRUPT_USAGE_BYTES,
        )
        .unwrap();
        let wb = TestWorkbench::new()
            .unwatched()
            .enable_all_plugins()
            .with_files(&[
                (WALK_DOC, INITIAL_WALK_CONTENT),
                (OTHER_DOC, "# Other\n\nSecondary tab content.\n"),
            ])
            .auto_save(pica_settings::AutoSaveMode::Off)
            .open_markdown(WALK_DOC);
        let (temp, mut state, _) = wb.into_state_and_ids();
        state.windows.get_mut(MAIN_WINDOW_KEY).unwrap().sub.recovery =
            RecoveryController::open(recovery_dir.path().to_path_buf());
        let mut rt = TestRuntime::boot_app(Some(temp), state, (1240., 780.), false, false);
        install_monkey_plugin(plugins_dir.path(), &mut rt);
        Self {
            rt,
            plugins_dir,
            recovery_dir,
            corrupt_guard_dir,
            catalog: CatalogSets::build(),
            shadow: ShadowModel::default(),
        }
    }

    fn walk_doc_id(&self) -> Option<DocumentId> {
        let rel = self.rt.state.workspace.resolve(WALK_DOC).ok()?;
        self.rt
            .state
            .workspace
            .open_documents()
            .find_map(|(id, p)| (p == &rel).then_some(id))
    }

    fn other_doc_id(&self) -> Option<DocumentId> {
        let rel = self.rt.state.workspace.resolve(OTHER_DOC).ok()?;
        self.rt
            .state
            .workspace
            .open_documents()
            .find_map(|(id, p)| (p == &rel).then_some(id))
    }

    /// Bit-for-bit snapshot of untouched sibling document `other.md` (revision,
    /// full text, dirty flag, and every attached pane selection).
    fn snapshot_other_doc(&self) -> Option<SiblingDocSnapshot> {
        let id = self.other_doc_id()?;
        let doc = self.rt.state.workspace.document(id)?;
        let sels: Vec<(usize, usize)> = doc
            .pane_ids()
            .filter_map(|pid| doc.pane(pid))
            .flat_map(|p| {
                p.selections()
                    .iter()
                    .map(|s| (s.anchor.get(), s.head.get()))
            })
            .collect();
        Some((doc.revision(), doc.text().to_string(), doc.is_dirty(), sels))
    }

    fn walk_text(&self) -> String {
        self.walk_doc_id()
            .and_then(|id| self.rt.state.workspace.document(id))
            .map(|d| d.text().to_string())
            .unwrap_or_default()
    }

    fn walk_is_dirty(&self) -> bool {
        self.walk_doc_id()
            .and_then(|id| self.rt.state.document_is_dirty(id))
            .unwrap_or(false)
    }

    fn current_fingerprint(&self) -> (String, u8) {
        let status = build_state_graph_status_json(&self.rt.state, MAIN_WINDOW_KEY);
        let g1 = status["nodes"]["g1"].as_str().unwrap_or("?");
        let g2 = status["nodes"]["g2"].as_str().unwrap_or("?");
        let g3 = status["nodes"]["g3"].as_str().unwrap_or("?");
        let g4 = status["nodes"]["g4"].as_str().unwrap_or("?");
        let g5 = status["nodes"]["g5"].as_str().unwrap_or("?");
        let g6 = self.plugin_status_label();
        let depth = u8::from(g1 != "WorkspaceDocLive")
            + u8::from(g2 != "BaseSurface")
            + u8::from(g3 != "Idle")
            + u8::from(g4 != "Clean")
            + u8::from(g5 != "IdleWritable")
            + u8::from(g6 != "Dormant");
        // Sub-stage-enriched fingerprint so deep preconditions explore naturally without magic weights.
        let win = self.rt.main_win();
        let panes = win.sub.dock.pane_count().min(2);
        let active_walk =
            u8::from(self.rt.state.active_doc_id(MAIN_WINDOW_KEY) == self.walk_doc_id());
        let has_aux = u8::from(!self.rt.shared_window_keys().is_empty());
        let has_inline = u8::from(self.rt.state.app.inline_review.total_count() > 0);
        let conflicted = u8::from(
            self.walk_doc_id()
                .is_some_and(|id| win.sub.autosave.is_conflicted(id)),
        );
        let ov_depth = self.current_host_write_ctx().overlays.active_count().min(3);
        (
            format!(
                "{g1}|{g2}|{g3}|{g4}|{g5}|{g6}|p={panes}|ov={ov_depth}|w={active_walk}|ir={has_inline}|cf={conflicted}|aux={has_aux}"
            ),
            depth,
        )
    }

    fn plugin_status_label(&self) -> &'static str {
        let Some(slot) = self
            .rt
            .main_win()
            .sub
            .external_plugins
            .slot(MONKEY_PLUGIN_ID)
        else {
            return "Missing";
        };
        if !slot.enabled {
            return "Disabled";
        }
        match slot.metrics.status {
            PluginRuntimeStatus::Paused { .. } => "PausedCircuitBreaker",
            _ if slot.is_awake() => "AwakeIdle",
            _ => "Dormant",
        }
    }

    fn current_host_write_ctx(&self) -> pica_workbench::state_graph::g2_runtime::HostWriteContext {
        let win = self.rt.main_win();
        let surface_is_doc =
            crate::workbench_chrome::effective_surface(win) == ActiveSurface::Document;
        let read_only = self
            .rt
            .state
            .active_doc_id(MAIN_WINDOW_KEY)
            .is_some_and(|id| {
                win.active_pane_id(id).is_some_and(|pane_id| {
                    self.rt
                        .state
                        .workspace
                        .document(id)
                        .and_then(|d| d.pane(pane_id))
                        .is_some_and(|p| p.projection().is_read_only())
                })
            });
        let github_owns = self.rt.state.app.github.has_dialog()
            && self
                .rt
                .state
                .app
                .github
                .owns_window(MAIN_WINDOW_KEY, |k| self.rt.state.windows.contains_key(k));
        win.host_write_context(surface_is_doc, read_only, github_owns)
    }

    fn wait_saves_done(&mut self) {
        let _ = self
            .rt
            .settle_until(3000, 2, |r| !r.state.app.save_flow.has_in_flight());
        self.rt.settle();
    }

    fn apply_op(&mut self, op: MonkeyOp, step_idx: usize) -> Result<(), String> {
        let status_before = build_state_graph_status_json(&self.rt.state, MAIN_WINDOW_KEY);
        let write_allowed_before = status_before["doc_write_allowed"]
            .as_bool()
            .unwrap_or(false);
        let text_before = self.walk_text();
        let dirty_before = self.walk_is_dirty();
        let walk_disk_before = fs::read(self.rt.root().join(WALK_DOC)).ok();
        let active_is_walk = self.rt.state.active_doc_id(MAIN_WINDOW_KEY) == self.walk_doc_id();
        let other_before = self.snapshot_other_doc();
        let is_walk_only_op = matches!(
            op,
            MonkeyOp::FaultExternalDiskEdit(_)
                | MonkeyOp::AgentCliDocWrite(_)
                | MonkeyOp::PluginInvokeWrite
                | MonkeyOp::PluginInjectFaultStrike
                | MonkeyOp::StagedOpenLargeFileAndInterrupt(_)
        ) || (active_is_walk
            && matches!(
                op,
                MonkeyOp::TypeText(_)
                    | MonkeyOp::TypeRichMarkdown(_)
                    | MonkeyOp::EditInSplitPeerPane(_)
                    | MonkeyOp::Undo
                    | MonkeyOp::Redo
                    | MonkeyOp::ImePreedit
                    | MonkeyOp::ImeCommit
                    | MonkeyOp::ImeCancelAndZombieCommit
                    | MonkeyOp::SaveActiveDoc
            ));
        let is_illegal_probe = (!write_allowed_before
            && matches!(
                op,
                MonkeyOp::TypeText(_)
                    | MonkeyOp::TypeRichMarkdown(_)
                    | MonkeyOp::Undo
                    | MonkeyOp::Redo
                    | MonkeyOp::ImePreedit
                    | MonkeyOp::ImeCommit
                    | MonkeyOp::PluginInvokeWrite
            ))
            || (self.shadow.agent_read_only_locked && matches!(op, MonkeyOp::AgentCliDocWrite(_)));
        let before_key = format!(
            "{}|{}|{}|{}",
            status_before["nodes"]["g1"].as_str().unwrap_or("?"),
            status_before["nodes"]["g2"].as_str().unwrap_or("?"),
            status_before["nodes"]["g4"].as_str().unwrap_or("?"),
            status_before["nodes"]["g5"].as_str().unwrap_or("?"),
        );
        if is_illegal_probe {
            self.shadow
                .unique_illegal_edges
                .insert((before_key, op_label(op)));
        } else {
            self.shadow
                .unique_legal_edges
                .insert((before_key, op_label(op)));
        }

        match op {
            MonkeyOp::SetProjectionLive => {
                self.rt.state.route(MAIN_WINDOW_KEY, |w| {
                    let _ = w.set_projection(ProjectionPolicy::LiveWysiwyg);
                });
            }
            MonkeyOp::SetProjectionRaw => {
                self.rt.state.route(MAIN_WINDOW_KEY, |w| {
                    let _ = w.set_projection(ProjectionPolicy::RawSource);
                });
            }
            MonkeyOp::SetProjectionReading => {
                self.rt.state.route(MAIN_WINDOW_KEY, |w| {
                    let _ = w.set_projection(ProjectionPolicy::Reading);
                });
            }
            MonkeyOp::OpenTasksSurface => {
                if self.rt.find("status-tasks").is_some() {
                    self.rt.click_settle("status-tasks");
                }
            }
            MonkeyOp::ToggleSettings => {
                self.rt.press(cmd_key(','));
            }
            MonkeyOp::OpenSyntaxStudio => {
                self.rt.with_tx(|s, tx| {
                    dispatch_command_effect(
                        s,
                        MAIN_WINDOW_KEY,
                        CommandEffect::OpenSyntaxStudio,
                        tx,
                    );
                });
            }
            MonkeyOp::ReturnToWalkDoc => {
                if let Some(id) = self.walk_doc_id() {
                    self.rt.with_tx(|s, tx| {
                        let slot = s.windows[MAIN_WINDOW_KEY].sub.dock.active_pane;
                        let tab = crate::dock::PaneTab::Document(id);
                        crate::workbench_host::activate_pane_tab(
                            s,
                            MAIN_WINDOW_KEY,
                            slot,
                            &tab,
                            tx,
                        );
                    });
                } else {
                    self.rt.state.route(MAIN_WINDOW_KEY, |w| {
                        let _ = w.open_markdown(WALK_DOC);
                    });
                }
            }
            MonkeyOp::SwitchToOtherDoc => {
                self.rt.state.route(MAIN_WINDOW_KEY, |w| {
                    let _ = w.open_markdown(OTHER_DOC);
                });
            }
            MonkeyOp::SplitOrFocusPane => {
                if self.rt.main_win().sub.dock.pane_count() < 2 {
                    self.rt.press_cmd('\\');
                } else {
                    self.rt.with_tx(|s, tx| {
                        dispatch_command_effect(
                            s,
                            MAIN_WINDOW_KEY,
                            CommandEffect::FocusNextPane,
                            tx,
                        );
                    });
                }
            }
            MonkeyOp::CloseAndReopenActiveTab => {
                // Only close/reopen when document is clean and unobstructed so we test
                // clean tab lifecycle without leaving an orphaned modal behind.
                if !dirty_before
                    && self.rt.main_win().sub.dock.pane_count() == 2
                    && !self.rt.main_win().has_blocking_overlay()
                    && self.rt.state.active_doc_id(MAIN_WINDOW_KEY).is_some()
                {
                    self.rt.press_cmd('w');
                    self.rt.settle();
                    self.rt.press(cmd_shift_key('t'));
                    self.rt.settle_frames(4);
                    self.rt.settle();
                }
            }
            MonkeyOp::ToggleCommandPalette => self.rt.press(cmd_key('k')),
            MonkeyOp::ToggleQuickOpen => self.rt.press(cmd_key('p')),
            MonkeyOp::ToggleFindBar => self.rt.press(cmd_key('f')),
            MonkeyOp::OpenExportDrawer => {
                self.rt.with_tx(|s, tx| {
                    dispatch_command_effect(s, MAIN_WINDOW_KEY, CommandEffect::ExportDocument, tx);
                });
            }
            MonkeyOp::ToggleNotifications => {
                self.rt.with_tx(|s, tx| {
                    dispatch_command_effect(
                        s,
                        MAIN_WINDOW_KEY,
                        CommandEffect::ToggleNotifications,
                        tx,
                    );
                });
            }
            MonkeyOp::OpenLocalHistory => {
                self.rt.with_tx(|s, tx| {
                    dispatch_command_effect(s, MAIN_WINDOW_KEY, CommandEffect::LocalHistory, tx);
                });
            }
            MonkeyOp::CloseDirtyTabAttempt => {
                if dirty_before && !self.rt.main_win().has_blocking_overlay() {
                    self.rt.press_cmd('w');
                }
            }
            MonkeyOp::PressEscape => self.rt.press_key(Key::Escape),
            MonkeyOp::TypeText(n) => {
                let ch = (b'a' + (n % 26)) as char;
                self.rt.press_key(Key::Text(ch.to_string()));
                if !write_allowed_before && self.walk_text() != text_before {
                    return Err(format!(
                        "step #{step_idx} TypeText: S1 mutated while doc_write_allowed == false (status_before={status_before})"
                    ));
                }
            }
            MonkeyOp::TypeRichMarkdown(n) => {
                const RICH_SNIPPETS: [&str; 6] = [
                    "\n| 列A | 列B 🙂 |\n| --- | --- |\n| 1 | 2 |\n",
                    "\n```rust\nlet x = \"中文\";\n```\n",
                    "\n$$\n\\frac{a+b}{c}\n$$\n",
                    "\n> [!NOTE] 提示\n> 段落内容\n",
                    " **粗体** $x^2$ ~~删~~ [a](b.md) ",
                    "🚀中文\n",
                ];
                if n.is_multiple_of(7) {
                    self.rt.press_key(Key::Backspace);
                } else {
                    let snippet = RICH_SNIPPETS[(n as usize) % RICH_SNIPPETS.len()];
                    self.rt.press_key(Key::Text(snippet.to_owned()));
                }
                if !write_allowed_before && self.walk_text() != text_before {
                    return Err(format!(
                        "step #{step_idx} TypeRichMarkdown: S1 mutated while doc_write_allowed == false"
                    ));
                }
            }
            MonkeyOp::EditInSplitPeerPane(n) => {
                if self.rt.main_win().sub.dock.pane_count() == 2
                    && !self.rt.main_win().has_blocking_overlay()
                {
                    self.rt.with_tx(|s, tx| {
                        dispatch_command_effect(
                            s,
                            MAIN_WINDOW_KEY,
                            CommandEffect::FocusNextPane,
                            tx,
                        );
                    });
                    self.rt.settle();
                    if self.rt.state.active_doc_id(MAIN_WINDOW_KEY) == self.walk_doc_id() {
                        let proj = if n.is_multiple_of(2) {
                            ProjectionPolicy::RawSource
                        } else {
                            ProjectionPolicy::LiveWysiwyg
                        };
                        self.rt.state.route(MAIN_WINDOW_KEY, |w| {
                            let _ = w.set_projection(proj);
                        });
                        if n.is_multiple_of(3) {
                            self.rt.press(cmd_key('z'));
                        } else {
                            self.rt.press_key(Key::Text(format!("分屏{n}")));
                        }
                    }
                }
            }
            MonkeyOp::Undo => {
                self.rt.press(cmd_key('z'));
                if !write_allowed_before && self.walk_text() != text_before {
                    return Err(format!(
                        "step #{step_idx} Undo: S1 mutated while doc_write_allowed == false"
                    ));
                }
            }
            MonkeyOp::Redo => {
                self.rt.press(cmd_shift_key('z'));
                if !write_allowed_before && self.walk_text() != text_before {
                    return Err(format!(
                        "step #{step_idx} Redo: S1 mutated while doc_write_allowed == false"
                    ));
                }
            }
            MonkeyOp::ImePreedit => {
                self.rt.state.route(MAIN_WINDOW_KEY, |w| {
                    w.ime_preedit("拼音".to_owned());
                });
                if !write_allowed_before && self.walk_text() != text_before {
                    return Err(format!(
                        "step #{step_idx} ImePreedit: S1 mutated while doc_write_allowed == false"
                    ));
                }
            }
            MonkeyOp::ImeCommit => {
                self.rt.state.route(MAIN_WINDOW_KEY, |w| {
                    w.ime_commit("字".to_owned());
                });
                if !write_allowed_before && self.walk_text() != text_before {
                    return Err(format!(
                        "step #{step_idx} ImeCommit: S1 mutated while doc_write_allowed == false"
                    ));
                }
            }
            MonkeyOp::ImeCancelAndZombieCommit => {
                self.rt.state.route(MAIN_WINDOW_KEY, |w| {
                    w.ime_preedit("组合".to_owned());
                    w.ime_cancel();
                });
                let after_cancel = self.walk_text();
                self.rt.state.route(MAIN_WINDOW_KEY, |w| {
                    w.ime_commit("ZOMBIE_LEAK".to_owned());
                });
                let after_zombie = self.walk_text();
                if after_zombie != after_cancel {
                    return Err(format!(
                        "step #{step_idx} ImeCancelAndZombieCommit: stale zombie IME commit leaked into S1"
                    ));
                }
            }
            MonkeyOp::PointerDragEdgeStart => {
                self.rt.state.route(MAIN_WINDOW_KEY, |w| {
                    let win = &mut *w.window;
                    if crate::workbench_chrome::effective_surface(win) == ActiveSurface::Document
                        && !win.has_blocking_overlay()
                    {
                        win.pointer_pressing = true;
                        win.pointer_drag_scroll =
                            Some(crate::pointer_autoscroll::PointerDragScroll {
                                scroll_key: win.active_scroll_key(),
                                pane_prefix: win.active_pane_key_prefix(),
                                pane_slot: Some(win.sub.dock.active_pane),
                                last_window_point: [120.0, 900.0],
                                last_step_clock: 0.0,
                                last_observed_scroll_y: win.editor_scroll_y.get(),
                                stalled_ticks: 0,
                                active: true,
                                in_edge_zone: true,
                            });
                    }
                });
            }
            MonkeyOp::PointerRelease => {
                self.rt.state.route(MAIN_WINDOW_KEY, |w| {
                    w.window.clear_pointer_gesture();
                });
            }
            MonkeyOp::CaretMotion(dir) => {
                let key = match dir % 4 {
                    0 => Key::Down,
                    1 => Key::Up,
                    2 => Key::Home,
                    _ => Key::End,
                };
                self.rt.press_key(key);
            }
            MonkeyOp::CopySelection => {
                self.rt.press(cmd_key('c'));
            }
            MonkeyOp::CutSelection => {
                self.rt.press(cmd_key('x'));
            }
            MonkeyOp::PasteClipboard => {
                self.rt.press(cmd_key('v'));
                for req in self.rt.take_paste_requests() {
                    let _ = self.rt.complete_paste(req.id, None);
                }
            }
            MonkeyOp::FormatDocument => {
                self.rt.with_tx(|s, tx| {
                    let _ =
                        crate::commands::execute(s, tx, crate::commands::CommandId::FormatDocument);
                });
            }
            MonkeyOp::SaveActiveDoc => {
                self.rt.with_tx(|s, tx| {
                    save_active_document_with_feedback(s, MAIN_WINDOW_KEY, tx);
                });
                self.wait_saves_done();
                if let Some(id) = self.walk_doc_id()
                    && !self.rt.state.document_is_dirty(id).unwrap_or(true)
                    && !self.rt.main_win().sub.autosave.is_conflicted(id)
                {
                    let disk =
                        fs::read_to_string(self.rt.root().join(WALK_DOC)).unwrap_or_default();
                    let mem = self.walk_text();
                    if disk != mem {
                        return Err(format!(
                            "step #{step_idx} SaveActiveDoc: clean doc S1 != S2 on disk (mem_len={}, disk_len={})",
                            mem.len(),
                            disk.len()
                        ));
                    }
                }
            }
            MonkeyOp::StagedOpenLargeFileAndInterrupt(n) => {
                if !self.rt.main_win().has_blocking_overlay() {
                    let large_path = self.rt.root().join("large-staged.md");
                    if !large_path.exists() {
                        let mut big = String::with_capacity(145_000);
                        big.push_str("# 大文件分阶段加载 🙂\n\n");
                        for i in 0..1600 {
                            big.push_str(&format!(
                                "## 章节 {i}\n\n正文段落 $x_{i}^2$ 与 **粗体** 内容。\n\n"
                            ));
                        }
                        fs::write(&large_path, big).unwrap();
                    }
                    self.rt.state.route(MAIN_WINDOW_KEY, |w| {
                        let _ = w.open_markdown("large-staged.md");
                    });
                    match n % 3 {
                        0 => {
                            if let Some(id) = self.walk_doc_id() {
                                self.rt.with_tx(|s, tx| {
                                    let slot = s.windows[MAIN_WINDOW_KEY].sub.dock.active_pane;
                                    let tab = crate::dock::PaneTab::Document(id);
                                    crate::workbench_host::activate_pane_tab(
                                        s,
                                        MAIN_WINDOW_KEY,
                                        slot,
                                        &tab,
                                        tx,
                                    );
                                });
                            }
                        }
                        1 => {
                            self.rt.press(cmd_key('k'));
                            self.rt.frame(0.016);
                            self.rt.press_key(Key::Escape);
                        }
                        _ => {
                            let _ = self.rt.settle_until(3000, 2, |r| {
                                r.state.windows[MAIN_WINDOW_KEY]
                                    .sub
                                    .staged_open
                                    .active_path()
                                    .is_none()
                            });
                            self.rt.frame(0.016);
                            if let Some(id) = self.walk_doc_id() {
                                self.rt.with_tx(|s, tx| {
                                    let slot = s.windows[MAIN_WINDOW_KEY].sub.dock.active_pane;
                                    let tab = crate::dock::PaneTab::Document(id);
                                    crate::workbench_host::activate_pane_tab(
                                        s,
                                        MAIN_WINDOW_KEY,
                                        slot,
                                        &tab,
                                        tx,
                                    );
                                });
                            }
                        }
                    }
                    self.shadow.staged_open_interrupts += 1;
                }
            }
            MonkeyOp::FaultExternalDiskEdit(tag) => {
                self.shadow.external_edit_seq += 1;
                let seq = self.shadow.external_edit_seq;
                let ext =
                    format!("{INITIAL_WALK_CONTENT}\n<!-- external-disk-v{seq}-tag{tag} -->\n");
                fs::write(self.rt.root().join(WALK_DOC), &ext).unwrap();
                self.rt.with_tx(|s, tx| {
                    reconcile_open_documents(s, MAIN_WINDOW_KEY, tx);
                });
                self.rt.settle();
                if dirty_before {
                    // I2 Data-Safety Law: external disk edit MUST NEVER silently overwrite dirty S1!
                    if self.walk_text() != text_before {
                        return Err(format!(
                            "step #{step_idx} FaultExternalDiskEdit: dirty local S1 was silently overwritten by disk!"
                        ));
                    }
                    if let Some(id) = self.walk_doc_id()
                        && self.rt.main_win().sub.autosave.is_conflicted(id)
                    {
                        self.shadow.disk_conflicts_triggered += 1;
                    }
                }
            }
            MonkeyOp::ResolveConflictKeepMine => {
                if let Some(id) = self.walk_doc_id()
                    && self.rt.main_win().sub.autosave.is_conflicted(id)
                {
                    if self.rt.find("disk-conflict-compare").is_some() {
                        self.rt.click_frame("disk-conflict-compare");
                        let _ = self.rt.settle_until(2000, 2, |r| {
                            crate::test_support::has_live_key(r, "comparison-keep-mine")
                        });
                    }
                    if crate::test_support::has_live_key(&self.rt, "comparison-keep-mine") {
                        self.rt.click_frame("comparison-keep-mine");
                        self.wait_saves_done();
                    }
                }
            }
            MonkeyOp::ResolveConflictReloadDisk => {
                if let Some(id) = self.walk_doc_id()
                    && self.rt.main_win().sub.autosave.is_conflicted(id)
                {
                    if self.rt.find("disk-conflict-compare").is_some() {
                        self.rt.click_frame("disk-conflict-compare");
                        let _ = self.rt.settle_until(2000, 2, |r| {
                            crate::test_support::has_live_key(r, "comparison-reload-disk")
                        });
                    }
                    if crate::test_support::has_live_key(&self.rt, "comparison-reload-disk") {
                        self.rt.click_frame("comparison-reload-disk");
                        self.wait_saves_done();
                    }
                }
            }
            MonkeyOp::OpenOrCloseAuxWindow => {
                let aux_key = self
                    .rt
                    .shared_window_keys()
                    .first()
                    .map(|k| (*k).to_owned());
                if let Some(aux_key) = aux_key {
                    let _ = self.rt.request_close_window(&aux_key);
                } else {
                    self.rt.with_tx(|s, tx| {
                        dispatch_command_effect(s, MAIN_WINDOW_KEY, CommandEffect::NewWindow, tx);
                    });
                }
                self.shadow.aux_window_ops += 1;
            }
            MonkeyOp::FaultCorruptPersistedFiles => {
                let state_path = self.corrupt_guard_dir.path().join("state.toml");
                let session_path = self.corrupt_guard_dir.path().join("session.toml");
                let usage_path = self.corrupt_guard_dir.path().join("usage_stats.json");
                let mut app_state = pica_settings::AppState::load(&state_path);
                app_state.push_recent(
                    self.rt.root().to_path_buf(),
                    pica_settings::RecentKind::Folder,
                );
                let _ = app_state.save(&state_path);
                let session = pica_settings::SessionState::load(&session_path);
                let _ = session.save(&session_path);
                {
                    let mut tracker =
                        crate::usage_stats::AppUsageTracker::load_at(usage_path.clone());
                    tracker.record_edit_delta(1, 5);
                }
                if fs::read_to_string(&state_path).unwrap_or_default() != CORRUPT_STATE_BYTES {
                    return Err(format!(
                        "step #{step_idx} FaultCorruptPersistedFiles: corrupt state.toml was overwritten!"
                    ));
                }
                if fs::read_to_string(&session_path).unwrap_or_default() != CORRUPT_SESSION_BYTES {
                    return Err(format!(
                        "step #{step_idx} FaultCorruptPersistedFiles: corrupt session.toml was overwritten!"
                    ));
                }
                if fs::read_to_string(&usage_path).unwrap_or_default() != CORRUPT_USAGE_BYTES {
                    return Err(format!(
                        "step #{step_idx} FaultCorruptPersistedFiles: corrupt usage_stats.json was overwritten!"
                    ));
                }
                self.shadow.corrupt_file_checks += 1;
            }
            MonkeyOp::FaultCrashAndColdRestart => {
                self.run_crash_and_cold_restart(step_idx)?;
            }
            MonkeyOp::ToggleAgentReadOnly => {
                self.rt.with_tx(|s, tx| {
                    toggle_agent_read_only(s, MAIN_WINDOW_KEY, tx);
                });
                self.shadow.agent_read_only_locked = !self.shadow.agent_read_only_locked;
            }
            MonkeyOp::AgentCliDocWrite(tag) => {
                let mut res_err: Option<String> = None;
                let rev = if self.shadow.agent_read_only_locked {
                    0
                } else {
                    self.rt
                        .state
                        .workspace
                        .mcp_mut()
                        .execute_command(
                            "monkey-agent",
                            "doc_read",
                            serde_json::json!({ "path": WALK_DOC }),
                            None,
                        )
                        .ok()
                        .and_then(|v| v["revision"].as_u64())
                        .unwrap_or(0)
                };
                let end = self.walk_text().len();
                let args = serde_json::json!({
                    "path": WALK_DOC,
                    "expected_revision": rev,
                    "edits": [{ "range": { "start": end, "end": end }, "replacement": format!("\nagent-edit-{tag}\n") }]
                });
                self.rt.with_tx(|s, tx| {
                    if let Err((code, _)) = handle_cli_command(
                        s,
                        MAIN_WINDOW_KEY,
                        None,
                        "doc_apply_edits",
                        args,
                        Some("monkey-agent"),
                        Some("inline-review"),
                        tx,
                    ) {
                        res_err = Some(code);
                    }
                });
                if self.shadow.agent_read_only_locked {
                    if res_err.as_deref() != Some("write_forbidden") {
                        return Err(format!(
                            "step #{step_idx} AgentCliDocWrite: expected write_forbidden under ReadOnlyLocked, got {res_err:?}"
                        ));
                    }
                    if self.walk_text() != text_before {
                        return Err(format!(
                            "step #{step_idx} AgentCliDocWrite: S1 mutated under G5::ReadOnlyLocked"
                        ));
                    }
                }
            }
            MonkeyOp::AgentInlineKeepAll => {
                let s = &mut self.rt.state;
                let _ = s.app.inline_review.keep_all(&mut s.workspace);
            }
            MonkeyOp::AgentInlineRevertAll => {
                let s = &mut self.rt.state;
                let _ = s.app.inline_review.revert_all(
                    &mut s.workspace,
                    Timestamp::from_millis(step_idx as u64 + 1),
                );
            }
            MonkeyOp::PluginInvokeWrite => {
                let walk_id = self.walk_doc_id();
                let host_ctx = self.current_host_write_ctx();
                let s = &mut self.rt.state;
                let win = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
                let res = win.sub.external_plugins.invoke_command_checked(
                    MONKEY_PLUGIN_ID,
                    "write_note",
                    &mut s.workspace,
                    walk_id,
                    false,
                    Some(host_ctx),
                );
                if !write_allowed_before && res.is_ok() {
                    return Err(format!(
                        "step #{step_idx} PluginInvokeWrite: plugin Write(S1) succeeded while doc_write_allowed == false"
                    ));
                }
                if !write_allowed_before && self.walk_text() != text_before {
                    return Err(format!(
                        "step #{step_idx} PluginInvokeWrite: plugin mutated S1 under blocked write gate"
                    ));
                }
            }
            MonkeyOp::PluginInjectFaultStrike => {
                let walk_id = self.walk_doc_id();
                let host_ctx = self.current_host_write_ctx();
                let s = &mut self.rt.state;
                let win = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
                let res = win.sub.external_plugins.invoke_command_checked(
                    MONKEY_PLUGIN_ID,
                    "fault",
                    &mut s.workspace,
                    walk_id,
                    false,
                    Some(host_ctx),
                );
                if res.is_ok() {
                    return Err(format!(
                        "step #{step_idx} PluginInjectFaultStrike: throwing plugin unexpectedly returned Ok"
                    ));
                }
                // Transactional rollback invariant: throwing plugin must NEVER leak partial S1 edits!
                if self.walk_text() != text_before {
                    return Err(format!(
                        "step #{step_idx} PluginInjectFaultStrike: failed plugin leaked partial S1 mutation"
                    ));
                }
                if self.plugin_status_label() == "PausedCircuitBreaker" {
                    self.shadow.plugin_breaker_trips += 1;
                    if self.rt.main_win().sub.external_plugins.active_vm_count() != 0 {
                        return Err(format!(
                            "step #{step_idx} PluginInjectFaultStrike: tripped breaker kept VM alive"
                        ));
                    }
                }
            }
            MonkeyOp::PluginResetBreaker => {
                let win = self.rt.state.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
                let _ = win
                    .sub
                    .external_plugins
                    .set_enabled(MONKEY_PLUGIN_ID, false);
                let _ = win.sub.external_plugins.set_enabled(MONKEY_PLUGIN_ID, true);
            }
            MonkeyOp::PeelToSafeBase => {
                self.verify_bounded_peel_to_safe_base(step_idx)?;
            }
        }

        self.rt.settle();
        // Global blast-radius bound on illegal write probes: zero S2 disk mutation.
        if is_illegal_probe {
            let walk_disk_after = fs::read(self.rt.root().join(WALK_DOC)).ok();
            if walk_disk_after != walk_disk_before {
                return Err(format!(
                    "step #{step_idx} ({op:?}) blast-radius violated: illegal probe mutated S2 on disk"
                ));
            }
            self.shadow.illegal_probes_blocked += 1;
        }
        // Global sibling-isolation invariant: operations targeting only walk.md must NEVER
        // mutate untouched sibling document `other.md` (revision, text, dirty flag, or selections).
        if is_walk_only_op && other_before.is_some() {
            let other_after = self.snapshot_other_doc();
            if other_after != other_before {
                return Err(format!(
                    "step #{step_idx} ({op:?}) sibling isolation violated: untouched other.md changed while operating on walk.md"
                ));
            }
            self.shadow.sibling_isolation_checks += 1;
        }
        self.assert_step_invariants(step_idx, op)?;
        Ok(())
    }

    fn verify_bounded_peel_to_safe_base(&mut self, step_idx: usize) -> Result<(), String> {
        for _ in 0..8 {
            let status = build_state_graph_status_json(&self.rt.state, MAIN_WINDOW_KEY);
            if status["nodes"]["g2"] == "BaseSurface" {
                break;
            }
            self.rt.press_key(Key::Escape);
            self.rt.settle();
        }
        self.rt.state.route(MAIN_WINDOW_KEY, |w| {
            w.ime_cancel();
            w.window.clear_pointer_gesture();
        });
        self.rt.settle();
        let after = build_state_graph_status_json(&self.rt.state, MAIN_WINDOW_KEY);
        if after["nodes"]["g2"] != "BaseSurface" {
            return Err(format!(
                "step #{step_idx} I3 No-Trap violated: 8x Escape left G2 at {}",
                after["nodes"]["g2"]
            ));
        }
        if !matches!(
            after["nodes"]["g3"].as_str(),
            Some("Idle" | "ImeCancelledDrain")
        ) {
            return Err(format!(
                "step #{step_idx} I3 No-Trap violated: G3 failed to unwind ({})",
                after["nodes"]["g3"]
            ));
        }
        let win = self.rt.main_win();
        if win.pointer_pressing || win.pointer_drag_scroll.is_some() {
            return Err(format!(
                "step #{step_idx} I3 No-Trap violated: pointer gesture / autoscroll leaked after unwind"
            ));
        }
        Ok(())
    }

    fn run_crash_and_cold_restart(&mut self, step_idx: usize) -> Result<(), String> {
        self.wait_saves_done();
        let saved_session = capture_session_state(&self.rt.state, MAIN_WINDOW_KEY);
        let saved_mcp_mode = self
            .rt
            .state
            .applied_settings(MAIN_WINDOW_KEY)
            .mcp
            .write_mode;
        let expected_disk = fs::read_to_string(self.rt.root().join(WALK_DOC)).unwrap_or_default();
        let walk_id_before = self.walk_doc_id();
        let expected_clean = walk_id_before.is_some() && !self.walk_is_dirty();
        let expected_proj = walk_id_before.and_then(|id| {
            let pid = self.rt.main_win().active_pane_id(id)?;
            Some(
                self.rt
                    .state
                    .workspace
                    .document(id)?
                    .pane(pid)?
                    .projection(),
            )
        });
        let root_path = self.rt.root().to_path_buf();

        // Simulate abrupt process termination: drop active runtime, keep workspace dir + persisted S6 settings.
        let mut fresh_state = WorkbenchState::open_unwatched_for_tests(&root_path)
            .map_err(|e| format!("step #{step_idx} crash cold-boot failed: {e}"))?;
        let fresh_win = fresh_state.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        fresh_win.sub.recovery = RecoveryController::open(self.recovery_dir.path().to_path_buf());
        fresh_win
            .settings_panel
            .set_auto_save_mode(pica_settings::AutoSaveMode::Off);
        fresh_win.settings_panel.set_mcp_write_mode(saved_mcp_mode);
        fresh_state
            .app
            .sync_g5_write_mode(saved_mcp_mode, false, false);
        let mcp_mode = match saved_mcp_mode {
            pica_settings::McpWriteMode::ReadOnly => pica_mcp::WriteMode::ReadOnly,
            pica_settings::McpWriteMode::ReviewRequired => pica_mcp::WriteMode::ReviewRequired,
            pica_settings::McpWriteMode::InlineReview => pica_mcp::WriteMode::InlineReview,
            pica_settings::McpWriteMode::AutoApply => pica_mcp::WriteMode::AutoApply,
        };
        fresh_state.workspace.mcp_mut().set_mode(mcp_mode);

        // Keep the TempDir alive by swapping only the Runtime while transferring the TempDir guard.
        let mut next_rt = TestRuntime::boot_app(None, fresh_state, (1240., 780.), false, false);
        install_monkey_plugin(self.plugins_dir.path(), &mut next_rt);
        next_rt.with_tx(|s, tx| restore_session_state(s, MAIN_WINDOW_KEY, &saved_session, tx));
        next_rt.settle();

        // Keep old TestRuntime alive solely for TempDir drop safety by moving next_rt only after checks,
        // wait: TestRuntime owns `temp: Option<TempDir>`. Swap the `TempDir` ownership cleanly!
        let old_rt = std::mem::replace(&mut self.rt, next_rt);
        // Move the TempDir handle into the new TestRuntime so `root_path` outlives `old_rt`.
        self.rt.adopt_temp_from(old_rt);

        // Verify I4 Crash Consistency invariants on the freshly cold-booted workbench.
        if expected_clean {
            let restored_id = self.walk_doc_id();
            let restored_text = self.walk_text();
            if restored_text != expected_disk {
                return Err(format!(
                    "step #{step_idx} I4 Crash Consistency: restored clean text diverged from disk (before_id={walk_id_before:?}, restored_id={restored_id:?}, restored_len={}, disk_len={}, saved_panes={:?})",
                    restored_text.len(),
                    expected_disk.len(),
                    saved_session.panes,
                ));
            }
        }
        if let Some(want_proj) = expected_proj
            && let Some(id) = self.walk_doc_id()
            && let Some(pid) = self.rt.main_win().active_pane_id(id)
            && let Some(got_proj) = self
                .rt
                .state
                .workspace
                .document(id)
                .and_then(|d| d.pane(pid))
                .map(pica_editor::PaneState::projection)
            && got_proj != want_proj
        {
            return Err(format!(
                "step #{step_idx} I4 Crash Consistency: restored projection {got_proj:?} != {want_proj:?}"
            ));
        }
        self.shadow.crash_restarts += 1;
        Ok(())
    }

    fn assert_step_invariants(&mut self, step_idx: usize, op: MonkeyOp) -> Result<(), String> {
        let status = build_state_graph_status_json(&self.rt.state, MAIN_WINDOW_KEY);
        let g1 = status["nodes"]["g1"].as_str().unwrap_or("");
        let g2 = status["nodes"]["g2"].as_str().unwrap_or("");
        let g3 = status["nodes"]["g3"].as_str().unwrap_or("");
        let g4 = status["nodes"]["g4"].as_str().unwrap_or("");
        let g5 = status["nodes"]["g5"].as_str().unwrap_or("");

        // I1: Catalog membership & lockstep ShadowModel alignment.
        if !self.catalog.g1.contains(g1)
            || !self.catalog.g2.contains(g2)
            || !self.catalog.g3.contains(g3)
            || !self.catalog.g4.contains(g4)
            || !self.catalog.g5.contains(g5)
        {
            return Err(format!(
                "step #{step_idx} ({op:?}) I1 violated: unknown node tuple ({g1}, {g2}, {g3}, {g4}, {g5})"
            ));
        }

        let win = self.rt.main_win();
        if win.graph_trace.len() > DEFAULT_TRACE_CAPACITY
            || self.rt.state.app.graph_trace.len() > DEFAULT_TRACE_CAPACITY
        {
            return Err(format!(
                "step #{step_idx} ({op:?}) I1 violated: TransitionTrace exceeded ring capacity"
            ));
        }

        let expected_g5_locked = self.shadow.agent_read_only_locked;
        let actual_g5_locked = g5 == "ReadOnlyLocked";
        if actual_g5_locked != expected_g5_locked {
            return Err(format!(
                "step #{step_idx} ({op:?}) L3 ShadowModel drift: G5 lock actual={actual_g5_locked} shadow={expected_g5_locked} (g5={g5})"
            ));
        }

        // I2: Unified G1 + G2 write-gate parity.
        let doc_write_allowed = status["doc_write_allowed"].as_bool().unwrap_or(false);
        let active_proj = self
            .rt
            .state
            .active_doc_id(MAIN_WINDOW_KEY)
            .and_then(|id| {
                let pid = win.active_pane_id(id)?;
                self.rt.state.workspace.document(id)?.pane(pid)
            })
            .map(pica_editor::PaneState::projection);
        if (active_proj == Some(ProjectionPolicy::Reading) || win.has_blocking_overlay())
            && doc_write_allowed
        {
            return Err(format!(
                "step #{step_idx} ({op:?}) I2 violated: doc_write_allowed=true under Reading/blocking overlay (g1={g1}, g2={g2})"
            ));
        }

        // Cross-Graph Law 2: leaving Document surface or mounting a blocking overlay
        // must never leave active pointer drag / edge autoscroll or IME preedit alive.
        let is_doc_surface = matches!(
            g1,
            "WorkspaceDocLive"
                | "WorkspaceDocRaw"
                | "WorkspaceDocReadOnly"
                | "SingleFileDoc"
                | "QuickNoteInbox"
        );
        if (!is_doc_surface || win.has_blocking_overlay())
            && (win.pointer_pressing || win.pointer_drag_scroll.is_some())
        {
            return Err(format!(
                "step #{step_idx} ({op:?}) Law 2 violated: pointer drag/autoscroll survived non-doc/blocking state (g1={g1}, g2={g2})"
            ));
        }
        if !doc_write_allowed && win.composition_doc().is_some() {
            return Err(format!(
                "step #{step_idx} ({op:?}) Law 2 violated: active IME composition survived blocked state (g1={g1}, g2={g2})"
            ));
        }

        // Record live subgraph coverage.
        self.shadow.seen_g1.insert(g1.to_owned());
        self.shadow.seen_g2.insert(g2.to_owned());
        self.shadow.seen_g3.insert(g3.to_owned());
        self.shadow.seen_g4.insert(g4.to_owned());
        self.shadow.seen_g5.insert(g5.to_owned());
        self.shadow
            .seen_g6_statuses
            .insert(self.plugin_status_label().to_owned());

        // I5: Selection UTF-8/bounds, Incremental CST vs Full Reparse Isomorphism Oracle,
        // & scroll finiteness checked on EVERY step.
        for (doc_id, _) in self.rt.state.workspace.open_documents() {
            if let Some(doc) = self.rt.state.workspace.document(doc_id) {
                let text = doc.text().to_string();
                if text.len() <= 32_768 {
                    let live_tree = doc.syntax();
                    let fresh_tree =
                        pica_markdown::SyntaxTree::parse(doc.text(), live_tree.dialect());
                    let live_dump = pica_markdown::debug_tree(&live_tree.root(), doc.text());
                    let fresh_dump = pica_markdown::debug_tree(&fresh_tree.root(), doc.text());
                    if live_dump != fresh_dump {
                        return Err(format!(
                            "step #{step_idx} ({op:?}) CST ISOMORPHISM VIOLATION on {doc_id:?} (len={})!\n--- LIVE ---\n{live_dump}\n--- FRESH ---\n{fresh_dump}",
                            text.len()
                        ));
                    }
                    self.shadow.cst_isomorphism_checks += 1;
                }
                for pid in doc.pane_ids() {
                    if let Some(pane) = doc.pane(pid) {
                        for sel in pane.selections().iter() {
                            let a = sel.anchor.get();
                            let h = sel.head.get();
                            if a > text.len()
                                || h > text.len()
                                || !text.is_char_boundary(a)
                                || !text.is_char_boundary(h)
                            {
                                return Err(format!(
                                    "step #{step_idx} ({op:?}) I5 violated: invalid selection ({a}, {h}) for len {}",
                                    text.len()
                                ));
                            }
                        }
                    }
                }
            }
        }
        let scroll_y = self.rt.main_win().editor_scroll_y.get();
        if !scroll_y.is_finite() || scroll_y < 0.0 {
            return Err(format!(
                "step #{step_idx} ({op:?}) I5 violated: non-finite/negative scroll_y={scroll_y}"
            ));
        }

        // L5 full Rune layout & retained-region audit every 20 steps.
        if step_idx % 20 == 19 {
            let label = format!("monkey-step-{step_idx}-{op:?}");
            let opts = InvariantOptions {
                clean_gestures_when_not_pressing: !self.rt.main_win().pointer_pressing
                    && self.rt.main_win().composition_doc().is_none(),
                ..InvariantOptions::default()
            };
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                assert_workbench_invariants(&mut self.rt, opts, &label);
            }));
            if let Err(payload) = res {
                let msg = payload
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                    .unwrap_or_else(|| "assert_workbench_invariants panicked".to_owned());
                return Err(format!(
                    "step #{step_idx} ({op:?}) L5 geometry audit failed: {msg}"
                ));
            }
            self.shadow.geometry_audits_passed += 1;
        }
        Ok(())
    }
}

fn replay_ops(ops: &[MonkeyOp]) -> Result<ShadowModel, String> {
    let mut env = LiveMonkeyEnv::boot();
    for (idx, &op) in ops.iter().enumerate() {
        env.apply_op(op, idx)?;
    }
    env.verify_bounded_peel_to_safe_base(ops.len())?;
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        assert_workbench_invariants(
            &mut env.rt,
            InvariantOptions::default(),
            "monkey-final-audit",
        );
    }));
    if let Err(payload) = res {
        let msg = payload
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_owned()))
            .unwrap_or_else(|| "monkey-final-audit panicked".to_owned());
        return Err(format!("final L5 geometry audit failed: {msg}"));
    }
    env.shadow.geometry_audits_passed += 1;
    Ok(env.shadow)
}

fn run_coverage_guided_seed(
    seed: u64,
    steps: usize,
    scheduler: &mut CoverageGuidedScheduler,
) -> (ShadowModel, Vec<MonkeyOp>) {
    let mut rng = DeterministicRng::new(seed);
    let mut env = LiveMonkeyEnv::boot();
    let mut executed = Vec::with_capacity(steps);

    for step in 0..steps {
        let (fp, depth) = env.current_fingerprint();
        scheduler.observe_state(&fp, depth);

        // Per `graph-harness` 02/03: pick an orthogonal subgraph uniformly (zero magic weights),
        // with 10% explicit illegal-write probing whenever write-gates or locks are active.
        let status = build_state_graph_status_json(&env.rt.state, MAIN_WINDOW_KEY);
        let write_blocked = !status["doc_write_allowed"].as_bool().unwrap_or(false)
            || env.shadow.agent_read_only_locked;
        let mut op = if write_blocked && (rng.next_u64() % 100) < 10 {
            ILLEGAL_WRITE_OPS[rng.next_usize(ILLEGAL_WRITE_OPS.len())]
        } else {
            let target_graph = rng.next_usize(6);
            let win = env.rt.main_win();
            let blocking = win.has_blocking_overlay();
            let floating_open = status["nodes"]["g2"] != "BaseSurface";
            let settings_open = win.settings_panel.is_open();
            let studio_open = win.syntax_studio.is_open();
            let g2_peel = target_graph == 1 && blocking && floating_open && rng.next_bool();
            let g1_exit_surface = target_graph == 0
                && !floating_open
                && (settings_open || studio_open)
                && rng.next_bool();
            let mask: Vec<u64> = ALL_OPS
                .iter()
                .map(|cand| {
                    let in_graph = match target_graph {
                        0 => {
                            if g1_exit_surface {
                                (settings_open && matches!(cand, MonkeyOp::ToggleSettings))
                                    || (studio_open && matches!(cand, MonkeyOp::PressEscape))
                            } else {
                                matches!(
                                    cand,
                                    MonkeyOp::SetProjectionLive
                                        | MonkeyOp::SetProjectionRaw
                                        | MonkeyOp::SetProjectionReading
                                        | MonkeyOp::OpenTasksSurface
                                        | MonkeyOp::ToggleSettings
                                        | MonkeyOp::OpenSyntaxStudio
                                        | MonkeyOp::ReturnToWalkDoc
                                        | MonkeyOp::SwitchToOtherDoc
                                        | MonkeyOp::SplitOrFocusPane
                                        | MonkeyOp::CloseAndReopenActiveTab
                                )
                            }
                        }
                        1 => {
                            if g2_peel {
                                matches!(cand, MonkeyOp::PressEscape | MonkeyOp::PeelToSafeBase)
                            } else {
                                matches!(
                                    cand,
                                    MonkeyOp::ToggleCommandPalette
                                        | MonkeyOp::ToggleQuickOpen
                                        | MonkeyOp::ToggleFindBar
                                        | MonkeyOp::OpenExportDrawer
                                        | MonkeyOp::ToggleNotifications
                                        | MonkeyOp::OpenLocalHistory
                                        | MonkeyOp::CloseDirtyTabAttempt
                                        | MonkeyOp::PressEscape
                                )
                            }
                        }
                        2 => matches!(
                            cand,
                            MonkeyOp::TypeText(_)
                                | MonkeyOp::TypeRichMarkdown(_)
                                | MonkeyOp::EditInSplitPeerPane(_)
                                | MonkeyOp::Undo
                                | MonkeyOp::Redo
                                | MonkeyOp::ImePreedit
                                | MonkeyOp::ImeCommit
                                | MonkeyOp::ImeCancelAndZombieCommit
                                | MonkeyOp::PointerDragEdgeStart
                                | MonkeyOp::PointerRelease
                                | MonkeyOp::CaretMotion(_)
                                | MonkeyOp::CopySelection
                                | MonkeyOp::CutSelection
                                | MonkeyOp::PasteClipboard
                                | MonkeyOp::FormatDocument
                        ),
                        3 => matches!(
                            cand,
                            MonkeyOp::SaveActiveDoc
                                | MonkeyOp::StagedOpenLargeFileAndInterrupt(_)
                                | MonkeyOp::FaultExternalDiskEdit(_)
                                | MonkeyOp::ResolveConflictKeepMine
                                | MonkeyOp::ResolveConflictReloadDisk
                                | MonkeyOp::OpenOrCloseAuxWindow
                                | MonkeyOp::FaultCorruptPersistedFiles
                                | MonkeyOp::FaultCrashAndColdRestart
                        ),
                        4 => matches!(
                            cand,
                            MonkeyOp::ToggleAgentReadOnly
                                | MonkeyOp::AgentCliDocWrite(_)
                                | MonkeyOp::AgentInlineKeepAll
                                | MonkeyOp::AgentInlineRevertAll
                        ),
                        _ => matches!(
                            cand,
                            MonkeyOp::PluginInvokeWrite
                                | MonkeyOp::PluginInjectFaultStrike
                                | MonkeyOp::PluginResetBreaker
                        ),
                    };
                    u64::from(in_graph)
                })
                .collect();
            let idx = scheduler.pick_op(&fp, &mask, &mut rng);
            ALL_OPS[idx]
        };
        // Materialize deterministic payload tag for parameterized ops so replay/shrink is exact.
        op = match op {
            MonkeyOp::TypeText(_) => MonkeyOp::TypeText((rng.next_u64() & 0xFF) as u8),
            MonkeyOp::TypeRichMarkdown(_) => {
                MonkeyOp::TypeRichMarkdown((rng.next_u64() & 0xFF) as u8)
            }
            MonkeyOp::EditInSplitPeerPane(_) => {
                MonkeyOp::EditInSplitPeerPane((rng.next_u64() & 0xFF) as u8)
            }
            MonkeyOp::CaretMotion(_) => MonkeyOp::CaretMotion((rng.next_u64() & 0xFF) as u8),
            MonkeyOp::StagedOpenLargeFileAndInterrupt(_) => {
                MonkeyOp::StagedOpenLargeFileAndInterrupt((rng.next_u64() & 0xFF) as u8)
            }
            MonkeyOp::FaultExternalDiskEdit(_) => {
                MonkeyOp::FaultExternalDiskEdit((rng.next_u64() & 0xFF) as u8)
            }
            MonkeyOp::AgentCliDocWrite(_) => {
                MonkeyOp::AgentCliDocWrite((rng.next_u64() & 0xFF) as u8)
            }
            other => other,
        };
        executed.push(op);

        if let Err(err) = env.apply_op(op, step) {
            let minimal = shrink_minimal(&executed, 160, |cand| replay_ops(cand).is_err());
            let snap = build_state_graph_status_json(&env.rt.state, MAIN_WINDOW_KEY);
            panic!(
                "SCC monkey invariant failure on seed={seed:#x} step={step}/{steps}!\n\
                 Error: {err}\n\
                 Shrunk minimal repro ({} ops from {}): {minimal:#?}\n\
                 Reproduce with: PICA_MONKEY_SEED={seed} PICA_MONKEY_STEPS={steps} \
                 cargo test --locked -p pica-ui --lib state_graph_monkey_tests::scc_monkey_stress_from_env -- --ignored --nocapture\n\
                 Live state_graph snapshot: {snap}",
                minimal.len(),
                executed.len()
            );
        }
    }

    if let Err(err) = env.verify_bounded_peel_to_safe_base(steps) {
        let minimal = shrink_minimal(&executed, 120, |cand| replay_ops(cand).is_err());
        panic!("SCC monkey final peel failed on seed={seed:#x}: {err}\nminimal={minimal:#?}");
    }
    assert_workbench_invariants(&mut env.rt, InvariantOptions::default(), "monkey-seed-end");
    crate::layout_audit::audit_runtime(&env.rt).assert_clean("monkey-seed-end-layout-hierarchy");
    env.shadow.geometry_audits_passed += 1;
    (env.shadow, executed)
}

#[test]
fn layer3_layer4_layer5_multi_seed_scc_shadow_monkey_preserves_all_invariants() {
    let mut scheduler = CoverageGuidedScheduler::default();
    let mut all_g1 = BTreeSet::new();
    let mut all_g2 = BTreeSet::new();
    let mut all_g3 = BTreeSet::new();
    let mut all_g4 = BTreeSet::new();
    let mut all_g5 = BTreeSet::new();
    let mut all_g6 = BTreeSet::new();
    let mut all_legal_edges = BTreeSet::new();
    let mut all_illegal_edges = BTreeSet::new();
    let mut total_crashes = 0usize;
    let mut total_audits = 0usize;
    let mut total_sibling_checks = 0usize;
    let mut total_illegal_blocked = 0usize;
    let mut total_aux_ops = 0usize;
    let mut total_corrupt_checks = 0usize;

    let salt = std::env::var("PICA_SEED")
        .ok()
        .and_then(|s| {
            let t = s.trim();
            t.strip_prefix("0x")
                .or_else(|| t.strip_prefix("0X"))
                .and_then(|h| u64::from_str_radix(h, 16).ok())
                .or_else(|| t.parse::<u64>().ok())
        })
        .unwrap_or(0);
    for seed in [
        0x5730_0001u64,
        0x5730_0002u64,
        0x5730_0003u64,
        0x5730_0004u64,
    ] {
        let (shadow, _) = run_coverage_guided_seed(seed ^ salt, 160, &mut scheduler);
        all_g1.extend(shadow.seen_g1);
        all_g2.extend(shadow.seen_g2);
        all_g3.extend(shadow.seen_g3);
        all_g4.extend(shadow.seen_g4);
        all_g5.extend(shadow.seen_g5);
        all_g6.extend(shadow.seen_g6_statuses);
        all_legal_edges.extend(shadow.unique_legal_edges);
        all_illegal_edges.extend(shadow.unique_illegal_edges);
        total_crashes += shadow.crash_restarts;
        total_audits += shadow.geometry_audits_passed;
        total_sibling_checks += shadow.sibling_isolation_checks;
        total_illegal_blocked += shadow.illegal_probes_blocked;
        total_aux_ops += shadow.aux_window_ops;
        total_corrupt_checks += shadow.corrupt_file_checks;
    }

    let report = scheduler.report();
    assert!(
        report.unique_states >= 45,
        "live SCC monkey should explore >= 45 distinct compound states, got {report:?}"
    );
    assert!(
        report.max_compound_depth >= 3,
        "live SCC monkey should reach >= 3-way compound depth, got {report:?}"
    );
    assert!(
        all_g1.len() >= 5,
        "live SCC monkey should visit >= 5 G1 nodes, saw {all_g1:?}"
    );
    assert!(
        all_g2.len() >= 4,
        "live SCC monkey should visit >= 4 G2 nodes, saw {all_g2:?}"
    );
    assert!(
        all_g3.len() >= 3,
        "live SCC monkey should visit >= 3 G3 nodes, saw {all_g3:?}"
    );
    assert!(
        all_g4.len() >= 2,
        "live SCC monkey should visit >= 2 G4 nodes, saw {all_g4:?}"
    );
    assert!(
        all_g5.contains("IdleWritable")
            && all_g5.contains("ReadOnlyLocked")
            && all_g5.contains("InlineReviewPending"),
        "live SCC monkey must exercise G5 writable, locked, and inline-review modes, saw {all_g5:?}"
    );
    assert!(
        all_g6.contains("AwakeIdle") || all_g6.contains("PausedCircuitBreaker"),
        "live SCC monkey must exercise live G6 plugin sandbox, saw {all_g6:?}"
    );
    assert!(
        total_sibling_checks >= 15,
        "must verify bit-for-bit sibling document isolation, got {total_sibling_checks}"
    );
    assert!(
        total_illegal_blocked >= 10 && all_illegal_edges.len() >= 5,
        "must probe illegal edges with zero blast radius, got blocked={total_illegal_blocked} unique_illegal={}",
        all_illegal_edges.len()
    );
    assert!(
        all_legal_edges.len() >= 60,
        "must explore broad legal edge coverage, got {}",
        all_legal_edges.len()
    );
    assert!(
        total_aux_ops >= 2,
        "must exercise dual-window open/close transitions, got {total_aux_ops}"
    );
    assert!(
        total_corrupt_checks >= 2,
        "must verify corrupt persisted files stay untouched, got {total_corrupt_checks}"
    );
    assert!(
        total_crashes >= 1,
        "must execute at least 1 cold crash restart"
    );
    assert!(total_audits >= 28, "must run periodic L5 geometry audits");
}

#[test]
fn virtual_clock_dual_boundaries_enforce_settle_guard_collision_expiry_and_vm_reclaim() {
    // 1. G2/G6 SettleGuard (450ms): must NOT settle at 449ms, MUST settle at 450ms.
    let mut guard = crate::plugin_approval_ui::SettleGuard::new(Some(10.0));
    assert!(!guard.is_settled());
    guard.tick_clock(10.449);
    assert!(
        !guard.is_settled() && guard.remaining_ms() >= 1,
        "SettleGuard fired early at 449ms!"
    );
    guard.tick_clock(10.450);
    assert!(
        guard.is_settled() && guard.remaining_ms() == 0,
        "SettleGuard failed to unlock at 450ms!"
    );

    // 2. G5 multi-agent CoW conflict lifecycle: concurrent reads never raise
    //    CollisionAlertActive; only real overlapping merge conflicts enter
    //    CollisionAlertActive, and resolving them exits back cleanly.
    let mut env = LiveMonkeyEnv::boot();
    let rev0 = env
        .rt
        .state
        .workspace
        .mcp_mut()
        .execute_command(
            "claude-code",
            "doc_read",
            serde_json::json!({ "path": WALK_DOC }),
            None,
        )
        .expect("agent A doc_read")["revision"]
        .as_u64()
        .expect("revision");
    env.rt
        .state
        .workspace
        .mcp_mut()
        .execute_command(
            "codex",
            "doc_read",
            serde_json::json!({ "path": WALK_DOC }),
            None,
        )
        .expect("agent B doc_read");
    env.rt.settle();
    assert_eq!(
        build_state_graph_status_json(&env.rt.state, MAIN_WINDOW_KEY)["nodes"]["g5"],
        "IdleWritable",
        "passive concurrent reads must not trigger G5 CollisionAlertActive"
    );

    // Two agents edit the same range from the same base revision via CoW branches ->
    // merging produces a structured merge conflict -> G5 enters CollisionAlertActive.
    let _ = env
        .rt
        .state
        .workspace
        .mcp_mut()
        .execute_command(
            "claude-code",
            "doc_apply_edits",
            serde_json::json!({
                "path": WALK_DOC,
                "expected_revision": rev0,
                "edits": [{ "range": { "start": 0, "end": 7 }, "replacement": "# Alpha" }],
                "cow": true
            }),
            Some(pica_mcp::WriteMode::InlineReview),
        )
        .expect("claude cow edit");
    let _ = env
        .rt
        .state
        .workspace
        .mcp_mut()
        .execute_command(
            "codex",
            "doc_apply_edits",
            serde_json::json!({
                "path": WALK_DOC,
                "expected_revision": rev0,
                "edits": [{ "range": { "start": 0, "end": 7 }, "replacement": "# Beta!" }],
                "cow": true
            }),
            Some(pica_mcp::WriteMode::InlineReview),
        )
        .expect("codex cow edit");
    env.rt.update(|s, tx| {
        let _ = crate::workbench_host::inline_review_merge_cow_branches(s, MAIN_WINDOW_KEY, tx)
            .expect("merge cow");
    });
    env.rt.frame(0.1);
    env.rt.frame(0.05);
    assert_eq!(
        build_state_graph_status_json(&env.rt.state, MAIN_WINDOW_KEY)["nodes"]["g5"],
        "CollisionAlertActive",
        "real overlapping CoW merge conflict must enter G5 CollisionAlertActive"
    );
    let cid = env
        .rt
        .state
        .app
        .inline_review
        .all_conflict_snapshots(&env.rt.state.workspace)
        .first()
        .expect("conflict snapshot")
        .id;
    env.rt.update(|s, _| {
        let _ = crate::workbench_host::inline_review_resolve_conflict(
            s,
            cid,
            pica_mcp::MergeChoice::KeepOurs,
        )
        .expect("resolve conflict");
    });
    env.rt.frame(0.1);
    env.rt.frame(0.05);
    assert_ne!(
        build_state_graph_status_json(&env.rt.state, MAIN_WINDOW_KEY)["nodes"]["g5"],
        "CollisionAlertActive",
        "resolving merge conflict must exit G5 CollisionAlertActive"
    );

    // 3. G6 idle VM reclaim (300s): VM stays alive at 299s, reclaimed at 301s.
    let walk_id = env.walk_doc_id();
    let host_ctx = env.current_host_write_ctx();
    let s = &mut env.rt.state;
    let win = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
    win.sub
        .external_plugins
        .invoke_command_checked(
            MONKEY_PLUGIN_ID,
            "write_note",
            &mut s.workspace,
            walk_id,
            false,
            Some(host_ctx),
        )
        .expect("plugin wakes VM");
    assert_eq!(win.sub.external_plugins.active_vm_count(), 1);
    let now = std::time::Instant::now();
    assert_eq!(
        win.sub
            .external_plugins
            .reclaim_idle_vms(now + std::time::Duration::from_secs(299)),
        0,
        "plugin VM reclaimed prematurely at 299s"
    );
    assert_eq!(win.sub.external_plugins.active_vm_count(), 1);
    assert_eq!(
        win.sub
            .external_plugins
            .reclaim_idle_vms(now + std::time::Duration::from_secs(301)),
        1,
        "plugin VM not reclaimed after 300s idle timeout"
    );
    assert_eq!(win.sub.external_plugins.active_vm_count(), 0);
}

#[test]
fn layer4_targeted_deep_compound_fault_and_crash_recovery_repro_sequence() {
    // Deterministic high-risk sequence hitting ALL 6 subgraphs + disk conflict +
    // plugin 3-strike breaker + zombie IME + cold crash-restart in one shot.
    let ops = vec![
        MonkeyOp::TypeText(1),
        MonkeyOp::TypeRichMarkdown(78), // Regression: GFM table enters G3::TableCellEditing; Escape must exit to Idle
        MonkeyOp::PeelToSafeBase,
        MonkeyOp::TypeText(2),
        MonkeyOp::SaveActiveDoc,
        MonkeyOp::SplitOrFocusPane,
        MonkeyOp::SetProjectionReading,
        MonkeyOp::TypeText(3),       // Must be blocked by G1 Reading
        MonkeyOp::PluginInvokeWrite, // Must be blocked by G1 Reading
        MonkeyOp::SetProjectionLive,
        MonkeyOp::ToggleCommandPalette,
        MonkeyOp::PluginInvokeWrite, // Must be blocked by G2 CommandPalette
        MonkeyOp::PressEscape,
        MonkeyOp::PluginInvokeWrite, // Allowed in Live + BaseSurface
        MonkeyOp::PluginInjectFaultStrike, // Strike 1 (rollback)
        MonkeyOp::PluginInjectFaultStrike, // Strike 2 (rollback)
        MonkeyOp::PluginInjectFaultStrike, // Strike 3 -> PausedCircuitBreaker
        MonkeyOp::TypeText(4),       // Host editing unaffected by tripped breaker
        MonkeyOp::PluginResetBreaker,
        MonkeyOp::ImeCancelAndZombieCommit,
        MonkeyOp::ImePreedit,
        MonkeyOp::OpenSyntaxStudio, // Bug #8: must cancel IME on G1 -> SyntaxStudio
        MonkeyOp::SplitOrFocusPane, // Bug #9: split pane + Syntax Studio preview must never collide on EDITOR_CARET
        MonkeyOp::SetProjectionRaw,
        MonkeyOp::ReturnToWalkDoc,
        MonkeyOp::SetProjectionLive,
        MonkeyOp::ImePreedit,
        MonkeyOp::OpenExportDrawer, // Law 2: must cancel IME on G2 -> ExportDrawer
        MonkeyOp::PressEscape,
        MonkeyOp::ImePreedit,
        MonkeyOp::OpenLocalHistory, // Law 2: must cancel IME on G2 -> LocalHistory
        MonkeyOp::PressEscape,
        MonkeyOp::PointerDragEdgeStart,
        MonkeyOp::ToggleQuickOpen,
        MonkeyOp::PeelToSafeBase,
        MonkeyOp::TypeText(5),
        MonkeyOp::CloseDirtyTabAttempt, // Mount G2::UnsavedPrompt while dirty
        MonkeyOp::TypeText(6),          // Must be blocked by UnsavedPrompt
        MonkeyOp::PressEscape,          // Dismiss UnsavedPrompt cleanly
        MonkeyOp::ToggleAgentReadOnly,
        MonkeyOp::AgentCliDocWrite(7), // Must be rejected by G5 ReadOnlyLocked
        MonkeyOp::ToggleAgentReadOnly,
        MonkeyOp::AgentCliDocWrite(8),      // Allowed when writable
        MonkeyOp::FaultExternalDiskEdit(9), // Dirty doc -> DiskConflict, S1 preserved
        MonkeyOp::ResolveConflictKeepMine,
        MonkeyOp::SaveActiveDoc,
        MonkeyOp::FaultCrashAndColdRestart,
        MonkeyOp::PeelToSafeBase,
    ];
    let shadow =
        replay_ops(&ops).expect("deep compound fault sequence must satisfy all invariants");
    assert!(shadow.plugin_breaker_trips >= 1);
    assert!(shadow.disk_conflicts_triggered >= 1);
    assert!(shadow.crash_restarts == 1);
}

#[test]
#[ignore = "long-running stress harness driven by PICA_MONKEY_SEED / PICA_MONKEY_STEPS"]
fn scc_monkey_stress_from_env() {
    let seed = std::env::var("PICA_MONKEY_SEED")
        .or_else(|_| std::env::var("PICA_SEED"))
        .ok()
        .and_then(|s| {
            let t = s.trim();
            t.strip_prefix("0x")
                .or_else(|| t.strip_prefix("0X"))
                .and_then(|h| u64::from_str_radix(h, 16).ok())
                .or_else(|| t.parse::<u64>().ok())
        })
        .unwrap_or(0xDEAD_BEEF_0573u64);
    let steps = std::env::var("PICA_MONKEY_STEPS")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(600);
    let mut scheduler = CoverageGuidedScheduler::default();
    let (shadow, _) = run_coverage_guided_seed(seed, steps, &mut scheduler);
    let report = scheduler.report();
    eprintln!(
        "SCC monkey stress PASS: seed={seed:#x} steps={steps} unique_states={} unique_edges={} max_depth={} conflicts={} breaker_trips={} crash_restarts={} l5_audits={} cst_iso={} staged_interrupts={}",
        report.unique_states,
        report.unique_edges,
        report.max_compound_depth,
        shadow.disk_conflicts_triggered,
        shadow.plugin_breaker_trips,
        shadow.crash_restarts,
        shadow.geometry_audits_passed,
        shadow.cst_isomorphism_checks,
        shadow.staged_open_interrupts,
    );
}
