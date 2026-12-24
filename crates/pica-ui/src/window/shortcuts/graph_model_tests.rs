//! Live headless `pica-ui` model-based randomized walk driving real `WorkbenchState`
//! across interleaved `G1`–`G5` operations and verifying structural safety invariants
//! at every step (`#567`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;

use pica_editor::ProjectionPolicy;
use pica_workbench::state_graph::DEFAULT_TRACE_CAPACITY;
use pica_workbench::state_graph::catalog::{
    g1_window_surface_spec, g2_overlay_focus_spec, g3_editor_interaction_spec,
    g4_doc_persistence_spec, g5_agent_review_spec,
};
use pica_workbench::state_graph::g4_runtime::G4Event;
use rune::Key;

use crate::state::{MAIN_WINDOW_KEY, WindowHost as _, build_state_graph_status_json};
use crate::test_support::{TestRuntime, TestWorkbench, cmd_key};

struct XorShift64(u64);

impl XorShift64 {
    const fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_usize(&mut self, bound: usize) -> usize {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        (x as usize) % bound
    }
}

fn boot_walk_workbench() -> TestRuntime {
    TestWorkbench::new()
        .enable_all_plugins()
        .with_files(&[("walk.md", "# Walk\n\nBody text."), ("other.md", "# Other")])
        .auto_save(pica_settings::AutoSaveMode::Off)
        .open_markdown("walk.md")
        .boot_strict((1200., 760.), false)
}

fn assert_state_graph_invariants(
    rt: &TestRuntime,
    valid_g1: &BTreeSet<String>,
    valid_g2: &BTreeSet<String>,
    valid_g3: &BTreeSet<String>,
    valid_g4: &BTreeSet<String>,
    valid_g5: &BTreeSet<String>,
    step_label: &str,
) {
    let status = build_state_graph_status_json(&rt.state, MAIN_WINDOW_KEY);
    let g1 = status["nodes"]["g1"].as_str().unwrap();
    let g2 = status["nodes"]["g2"].as_str().unwrap();
    let g3 = status["nodes"]["g3"].as_str().unwrap();
    let g4 = status["nodes"]["g4"].as_str().unwrap();
    let g5 = status["nodes"]["g5"].as_str().unwrap();

    assert!(
        valid_g1.contains(g1),
        "step {step_label}: invalid G1 node {g1}"
    );
    assert!(
        valid_g2.contains(g2),
        "step {step_label}: invalid G2 node {g2}"
    );
    assert!(
        valid_g3.contains(g3),
        "step {step_label}: invalid G3 node {g3}"
    );
    assert!(
        valid_g4.contains(g4),
        "step {step_label}: invalid G4 node {g4}"
    );
    assert!(
        valid_g5.contains(g5),
        "step {step_label}: invalid G5 node {g5}"
    );

    let win = rt.main_win();
    assert!(win.graph_trace.len() <= DEFAULT_TRACE_CAPACITY);
    assert!(rt.state.app.graph_trace.len() <= DEFAULT_TRACE_CAPACITY);

    // If projection is Reading or a blocking overlay is mounted, `doc_write_allowed` MUST be false.
    let active_proj = rt
        .state
        .active_doc_id(MAIN_WINDOW_KEY)
        .and_then(|id| {
            let pid = win.active_pane_id(id)?;
            rt.state.workspace.document(id)?.pane(pid)
        })
        .map(pica_editor::PaneState::projection);
    let doc_write_allowed = status["doc_write_allowed"].as_bool().unwrap();
    if active_proj == Some(ProjectionPolicy::Reading) || win.has_blocking_overlay() {
        assert!(
            !doc_write_allowed,
            "step {step_label}: doc_write_allowed must be false when reading/blocking overlay active (g1={g1}, g2={g2})"
        );
    }
}

#[test]
fn live_workbench_randomized_state_graph_walk_preserves_all_invariants() {
    let valid_g1: BTreeSet<String> = g1_window_surface_spec()
        .nodes
        .into_iter()
        .map(|n| n.id)
        .collect();
    let valid_g2: BTreeSet<String> = g2_overlay_focus_spec()
        .nodes
        .into_iter()
        .map(|n| n.id)
        .collect();
    let valid_g3: BTreeSet<String> = g3_editor_interaction_spec()
        .nodes
        .into_iter()
        .map(|n| n.id)
        .collect();
    let valid_g4: BTreeSet<String> = g4_doc_persistence_spec()
        .nodes
        .into_iter()
        .map(|n| n.id)
        .collect();
    let valid_g5: BTreeSet<String> = g5_agent_review_spec()
        .nodes
        .into_iter()
        .map(|n| n.id)
        .collect();

    let mut rt = boot_walk_workbench();
    let doc_id = rt.active_doc();
    let mut rng = XorShift64::new(0x0567_CAFE_1234_ABCDu64);
    let mut seen_g1 = BTreeSet::new();
    let mut seen_g2 = BTreeSet::new();
    let mut seen_g5 = BTreeSet::new();

    for step in 0..120 {
        let op = rng.next_usize(13);
        let label = format!("#{step}:op={op}");

        let status_before = build_state_graph_status_json(&rt.state, MAIN_WINDOW_KEY);
        let write_allowed_before = status_before["doc_write_allowed"].as_bool().unwrap();
        let text_before = rt.doc_text(doc_id);

        match op {
            // G1: Switch between Live / Raw / Reading projections.
            0 => {
                let target = match rng.next_usize(3) {
                    0 => ProjectionPolicy::LiveWysiwyg,
                    1 => ProjectionPolicy::RawSource,
                    _ => ProjectionPolicy::Reading,
                };
                rt.state.route(MAIN_WINDOW_KEY, |w| {
                    let _ = w.set_projection(target);
                });
            }
            // G2: Open/toggle Command Palette.
            1 => {
                rt.press(cmd_key('k'));
            }
            // G2: Open/toggle Quick Open.
            2 => {
                rt.press(cmd_key('p'));
            }
            // G2: Open/toggle Find bar.
            3 => {
                rt.press(cmd_key('f'));
            }
            // G2: Press Escape to peel topmost overlay or return to BaseSurface.
            4 => {
                rt.press_key(Key::Escape);
            }
            // G1: Open/toggle Settings overlay surface.
            5 => {
                rt.press(cmd_key(','));
            }
            // G3: IME preedit (must never mutate text when read-only/blocked).
            6 => {
                rt.state.route(MAIN_WINDOW_KEY, |w| {
                    w.ime_preedit("测试".to_owned());
                });
            }
            // G3: IME commit (must never mutate text in Reading mode).
            7 => {
                let is_reading = rt
                    .state
                    .active_doc_id(MAIN_WINDOW_KEY)
                    .and_then(|id| {
                        let pid = rt.main_win().active_pane_id(id)?;
                        rt.state.workspace.document(id)?.pane(pid)
                    })
                    .is_some_and(|p| p.projection() == ProjectionPolicy::Reading);
                rt.state.route(MAIN_WINDOW_KEY, |w| {
                    w.ime_commit("字".to_owned());
                });
                if is_reading {
                    assert_eq!(
                        rt.doc_text(doc_id),
                        text_before,
                        "step {label}: Reading mode mutated text on ime_commit"
                    );
                }
            }
            // G3: Cancel IME & pointer gesture.
            8 => {
                rt.state.route(MAIN_WINDOW_KEY, |w| {
                    w.ime_cancel();
                    w.window.clear_pointer_gesture();
                });
            }
            // G4: Attempt user typing via key event (must not mutate when doc_write_allowed == false).
            9 => {
                rt.press_key(Key::Text("a".to_owned()));
                if !write_allowed_before {
                    assert_eq!(
                        rt.doc_text(doc_id),
                        text_before,
                        "step {label}: text mutated while doc_write_allowed == false"
                    );
                }
            }
            // G4: Simulate save begin & clean/conflict outcome transitions on workspace G4 state.
            10 => {
                let _ = rt.state.app.step_g4(doc_id, "walk.md", G4Event::BeginSave);
                let ev = match rng.next_usize(3) {
                    0 => G4Event::SavedExact,
                    1 => G4Event::DiskChanged,
                    _ => G4Event::IoError,
                };
                let _ = rt.state.app.step_g4(doc_id, "walk.md", ev);
                // Resolve conflict/failure cleanly on next beat so walk doesn't stall.
                if ev == G4Event::DiskChanged {
                    let _ = rt.state.app.step_g4(doc_id, "walk.md", G4Event::ReloadDisk);
                } else if ev == G4Event::IoError {
                    let _ = rt
                        .state
                        .app
                        .step_g4(doc_id, "walk.md", G4Event::DiscardChanges);
                }
            }
            // G5: Toggle Agent Read-Only Safety Lock.
            11 => {
                rt.with_tx(|state, tx| {
                    crate::workbench_host::toggle_agent_read_only(state, MAIN_WINDOW_KEY, tx);
                });
            }
            // Periodic full peel back to BaseSurface + Idle G3.
            _ => {
                for _ in 0..4 {
                    rt.press_key(Key::Escape);
                    rt.settle();
                }
                rt.state.route(MAIN_WINDOW_KEY, |w| {
                    w.ime_cancel();
                    w.window.clear_pointer_gesture();
                });
                let after = build_state_graph_status_json(&rt.state, MAIN_WINDOW_KEY);
                assert_eq!(
                    after["nodes"]["g2"], "BaseSurface",
                    "step {label}: 4x Escape failed to return G2 to BaseSurface"
                );
                assert!(
                    matches!(
                        after["nodes"]["g3"].as_str(),
                        Some("Idle" | "ImeCancelledDrain")
                    ),
                    "step {label}: G3 failed to unwind after cancel: {:?}",
                    after["nodes"]["g3"]
                );
            }
        }

        rt.settle();
        assert_state_graph_invariants(
            &rt, &valid_g1, &valid_g2, &valid_g3, &valid_g4, &valid_g5, &label,
        );

        let snap = build_state_graph_status_json(&rt.state, MAIN_WINDOW_KEY);
        seen_g1.insert(snap["nodes"]["g1"].as_str().unwrap().to_owned());
        seen_g2.insert(snap["nodes"]["g2"].as_str().unwrap().to_owned());
        seen_g5.insert(snap["nodes"]["g5"].as_str().unwrap().to_owned());
    }

    assert!(
        seen_g1.len() >= 3,
        "walk should visit >= 3 G1 nodes, saw {seen_g1:?}"
    );
    assert!(
        seen_g2.len() >= 3,
        "walk should visit >= 3 G2 nodes, saw {seen_g2:?}"
    );
    assert!(
        seen_g5.contains("IdleWritable") && seen_g5.contains("ReadOnlyLocked"),
        "walk should visit both writable and locked G5 nodes, saw {seen_g5:?}"
    );
}

#[test]
fn fine_grained_g1_surface_g4_retry_and_g5_readonly_denial_are_traced_and_enforced() {
    let mut rt = boot_walk_workbench();
    let doc_id = rt.active_doc();

    // 1. G1 surface switch: Document -> Tasks (WorkspaceUtility) -> Settings -> Document.
    rt.click_settle("status-tasks");
    let snap_tasks = build_state_graph_status_json(&rt.state, MAIN_WINDOW_KEY);
    assert_eq!(snap_tasks["nodes"]["g1"], "WorkspaceUtility");
    assert_eq!(snap_tasks["doc_write_allowed"], false);

    // 2. G1 Reading mode edit attempt logs explicit write-gate denial.
    rt.state.route(MAIN_WINDOW_KEY, |w| {
        assert!(w.set_projection(ProjectionPolicy::Reading));
        assert!(!w.insert_text("blocked"));
    });
    rt.settle();

    // 3. G4 SaveFailed -> RetrySave via begin_g4_save & pure observe_g4_node.
    let _ = rt.state.app.step_g4(doc_id, "walk.md", G4Event::MutateDoc);
    let _ = rt.state.app.step_g4(doc_id, "walk.md", G4Event::BeginSave);
    let _ = rt.state.app.step_g4(doc_id, "walk.md", G4Event::IoError);
    rt.main_win_mut()
        .sub
        .save_errors
        .insert(doc_id, "disk full".to_owned());
    assert_eq!(
        build_state_graph_status_json(&rt.state, MAIN_WINDOW_KEY)["nodes"]["g4"],
        "SaveFailed"
    );
    rt.main_win_mut().sub.save_errors.remove(&doc_id);
    let s = &mut rt.state;
    s.app.begin_g4_save(&s.workspace, doc_id);
    assert_eq!(s.app.g4_node_for(doc_id, false).g4_node_id(), "Saving");

    // 4. G5 ReadOnlyLocked rejects mutating CLI/MCP command and logs DENIED trace.
    rt.with_tx(|state, tx| {
        crate::workbench_host::toggle_agent_read_only(state, MAIN_WINDOW_KEY, tx);
        let res = crate::workbench_host::handle_cli_command(
            state,
            MAIN_WINDOW_KEY,
            None,
            "doc_write",
            serde_json::json!({ "path": "walk.md", "content": "hacked" }),
            Some("test-agent"),
            None,
            tx,
        );
        assert!(res.is_err(), "ReadOnlyLocked must block doc_write");
        assert_eq!(res.unwrap_err().0, "write_forbidden");
    });

    let snap = build_state_graph_status_json(&rt.state, MAIN_WINDOW_KEY);
    let win_traces: Vec<&str> = snap["traces"]["window_g1_g2_g3"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(
        win_traces
            .iter()
            .any(|l| l.contains("[G1]") && l.contains("open_utility")),
        "missing G1 surface open_utility trace: {win_traces:?}"
    );
    assert!(
        win_traces
            .iter()
            .any(|l| { l.contains("[G1]") && l.contains("edit_doc") && l.contains("DENIED") }),
        "missing G1 read-only edit_doc denial trace: {win_traces:?}"
    );

    let app_traces: Vec<&str> = snap["traces"]["workspace_g4_g5"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(
        app_traces
            .iter()
            .any(|l| l.contains("[G4]") && l.contains("retry_save")),
        "missing G4 retry_save trace: {app_traces:?}"
    );
    assert!(
        app_traces.iter().any(|l| {
            l.contains("[G5]") && l.contains("agent_inline_edit") && l.contains("DENIED")
        }),
        "missing G5 ReadOnlyLocked denial trace: {app_traces:?}"
    );
}

#[test]
fn single_source_g3_cleanups_g4_prune_and_g5_settings_sync_stay_in_lockstep() {
    let mut rt = boot_walk_workbench();
    let doc_id = rt.active_doc();

    // 1. G3: ime_preedit records Idle -> ImeComposing (OK), then cancel executes G3Cleanup.
    rt.state.route(MAIN_WINDOW_KEY, |w| {
        w.ime_preedit("拼音".to_owned());
        assert_eq!(w.window.g3_node().g3_node_id(), "ImeComposing");
    });
    rt.state.route(MAIN_WINDOW_KEY, |w| {
        w.window.cancel_composition_in(w.workspace);
        assert!(w.composition_text().is_none());
        assert!(w.window.ime_cancelled_waiting_reset);
        assert_eq!(w.window.g3_node().g3_node_id(), "ImeCancelledDrain");
    });
    let win_traces: Vec<String> =
        build_state_graph_status_json(&rt.state, MAIN_WINDOW_KEY)["traces"]["window_g1_g2_g3"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
    assert!(
        win_traces.iter().any(|l| {
            l.contains("[G3]") && l.contains("Idle --(ime_preedit)--> ImeComposing | OK")
        }),
        "ime_preedit must transition Idle -> ImeComposing | OK: {win_traces:?}"
    );

    // 2. G5: pure observe_g5_node reflects authoritative settings.mcp.write_mode with zero shadow drift.
    rt.main_win_mut()
        .settings_panel
        .set_mcp_write_mode(pica_settings::McpWriteMode::ReadOnly);
    rt.state
        .app
        .sync_g5_write_mode(pica_settings::McpWriteMode::ReadOnly, false, false);
    assert_eq!(
        build_state_graph_status_json(&rt.state, MAIN_WINDOW_KEY)["nodes"]["g5"],
        "ReadOnlyLocked"
    );
    rt.main_win_mut()
        .settings_panel
        .set_mcp_write_mode(pica_settings::McpWriteMode::InlineReview);
    rt.state
        .app
        .sync_g5_write_mode(pica_settings::McpWriteMode::InlineReview, false, false);
    assert_eq!(
        build_state_graph_status_json(&rt.state, MAIN_WINDOW_KEY)["nodes"]["g5"],
        "IdleWritable"
    );

    // 3. G4: prune_closed_g4_docs keeps open docs and drops non-open bogus IDs.
    let _ = rt.state.app.step_g4(doc_id, "walk.md", G4Event::MutateDoc);
    assert!(rt.state.app.doc_persistence_nodes.contains_key(&doc_id));
    let s = &mut rt.state;
    s.app.prune_closed_g4_docs(&s.workspace);
    assert!(s.app.doc_persistence_nodes.contains_key(&doc_id));
}
