//! Comprehensive regression, H9 Fitts, L6 Dual-Route Differential Simulator,
//! and Agent Visual Co-Pilot test suite for Issue #598 (Milestones 1–3).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_editor::ProjectionPolicy;
use pica_settings::McpWriteMode;
use pica_workbench::ui_mirror::{CANONICAL_UI_MIRROR, lookup_control_by_key};
use rune::Key;
use serde_json::json;

use crate::copilot_spotlight::COPILOT_SPOTLIGHT_KEY;
use crate::layout_audit::control_hygiene::compute_fitts_metrics;
use crate::layout_audit::{audit_runtime, key_of};
use crate::quick_open::{QuickOpenAction, QuickOpenTab};
use crate::starter_guide::INTERACTIVE_STARTER_GUIDE_FILENAME;
use crate::state::{MAIN_WINDOW_KEY, build_state_graph_status_json};
use crate::syntax_studio::RuleProvenance;
use crate::test_support::{FRAME_DT, TestRuntime, TestWorkbench};
use crate::workbench_host::{
    ActiveSurface, SidebarTab, handle_cli_command, is_zero_redraw_probe_command,
};

fn center_of_key(rt: &TestRuntime, key: &str) -> [f32; 2] {
    let els = rt.elements();
    let el = els
        .iter()
        .find(|e| !e.exiting && e.opacity > 0.01 && key_of(e) == key)
        .unwrap_or_else(|| panic!("expected visible element with key `{key}`"));
    assert!(
        el.rect[2] >= 12.0 && el.rect[3] >= 12.0,
        "element `{key}` has collapsed rect {:?}",
        el.rect
    );
    [el.rect[0] + el.rect[2] * 0.5, el.rect[1] + el.rect[3] * 0.5]
}

fn click_real_rect(rt: &mut TestRuntime, key: &str) {
    let [x, y] = center_of_key(rt, key);
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(FRAME_DT);
    rt.settle();
}

fn run_cli(
    rt: &mut TestRuntime,
    cmd: &str,
    args: serde_json::Value,
) -> Result<serde_json::Value, (String, String)> {
    let mut out = None;
    rt.with_tx(|s, tx| {
        out = Some(handle_cli_command(
            s,
            MAIN_WINDOW_KEY,
            None,
            cmd,
            args,
            Some("agent"),
            None,
            tx,
        ));
    });
    out.unwrap()
}

#[test]
fn m1_1_reading_mode_folding_visible_cue_and_memory_fallback() {
    let doc = "# Overview\n\n## Collapsible Section <!-- fold -->\n\nSecret alpha paragraph.\n\n## Normal Section\n\nAlways visible paragraph.\n\n:::fold Builtin Fold\nHidden fold body.\n:::\n";
    let mut rt = TestWorkbench::new()
        .unwatched()
        .with_file("notes/fold.md", doc)
        .open_markdown("notes/fold.md")
        .reading()
        .boot_strict((1280.0, 820.0), false);

    // Disable sidecar explicitly to simulate read-only / non-writable sidecar fallback.
    rt.with_tx(|s, _| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.sub.sidecar.disable_for_test();
    });
    rt.settle();

    // Reading mode exposes a visible heading-fold toggle even on expanded headings.
    let fold_keys: Vec<String> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting && e.opacity > 0.01 && key_of(e).starts_with("heading-fold-"))
        .filter_map(|e| e.key)
        .collect();
    assert!(
        !fold_keys.is_empty(),
        "Reading mode must expose visible heading-fold-* toggles"
    );
    audit_runtime(&rt).assert_clean("m1-1-reading-initial");

    // Clicking the expanded heading toggle collapses it using window-local fallback state,
    // and clicking it a second time expands it cleanly back to the full document.
    let target_fold = fold_keys
        .iter()
        .find(|k| !k.contains("slot"))
        .cloned()
        .unwrap();
    let before_toggles = rt.state.windows[MAIN_WINDOW_KEY]
        .sub
        .toggled_heading_sections
        .len();
    click_real_rect(&mut rt, &target_fold);
    let after_toggles = rt.state.windows[MAIN_WINDOW_KEY]
        .sub
        .toggled_heading_sections
        .len();
    assert_ne!(
        before_toggles, after_toggles,
        "clicking heading fold in Reading mode with disabled sidecar must fall back to memory state"
    );
    audit_runtime(&rt).assert_clean("m1-1-reading-after-heading-fold");

    // Re-expand the top heading so the trailing :::fold card is visible again.
    click_real_rect(&mut rt, &target_fold);
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .toggled_heading_sections
            .len(),
        before_toggles
    );

    // Clicking built-in :::fold card header also toggles cleanly in Reading mode.
    let custom_toggle = rt
        .elements()
        .into_iter()
        .filter(|e| {
            !e.exiting && e.opacity > 0.01 && key_of(e).contains("custom-syntax-card-toggle-")
        })
        .filter_map(|e| e.key)
        .next()
        .expect("expected built-in :::fold toggle card");
    let before_custom = rt.state.windows[MAIN_WINDOW_KEY]
        .sub
        .toggled_custom_blocks
        .len();
    click_real_rect(&mut rt, &custom_toggle);
    let after_custom = rt.state.windows[MAIN_WINDOW_KEY]
        .sub
        .toggled_custom_blocks
        .len();
    assert_ne!(
        before_custom, after_custom,
        "clicking :::fold in Reading mode must toggle via window-local fallback"
    );
    audit_runtime(&rt).assert_clean("m1-1-reading-after-custom-fold");
}

#[test]
fn m1_2_syntax_studio_exposes_builtin_fold_proof_customize_reset_and_b6() {
    let mut rt = TestWorkbench::new()
        .unwatched()
        .with_file("notes/doc.md", "# Studio\n\n:::fold Title\nBody.\n:::\n")
        .open_markdown("notes/doc.md")
        .live()
        .boot_strict((1280.0, 820.0), false);

    rt.with_tx(|s, tx| {
        crate::workbench_host::open_syntax_studio(
            s,
            MAIN_WINDOW_KEY,
            crate::syntax_studio::StudioLaunchTarget::Default,
            Some(tx),
        );
    });
    rt.settle();

    // Built-in :::fold and :::proof must be listed with BuiltinDefault provenance.
    {
        let studio = &rt.state.windows[MAIN_WINDOW_KEY].syntax_studio;
        let entries = studio.merged_block_entries();
        let fold = entries
            .iter()
            .find(|e| e.id == "builtin-fold")
            .expect("builtin-fold must appear in Syntax Studio");
        let proof = entries
            .iter()
            .find(|e| e.id == "builtin-proof")
            .expect("builtin-proof must appear in Syntax Studio");
        assert_eq!(fold.provenance, RuleProvenance::BuiltinDefault);
        assert_eq!(proof.provenance, RuleProvenance::BuiltinDefault);
    }

    // Customizing builtin-fold clones it into the active scope as BuiltinOverride.
    rt.with_tx(|s, _| {
        let studio = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().syntax_studio;
        assert!(studio.customize_builtin_block("builtin-fold"));
    });
    rt.settle();
    {
        let studio = &rt.state.windows[MAIN_WINDOW_KEY].syntax_studio;
        let fold = studio
            .merged_block_entries()
            .into_iter()
            .find(|e| e.id == "builtin-fold")
            .unwrap();
        assert_eq!(fold.provenance, RuleProvenance::BuiltinOverride);
    }
    audit_runtime(&rt).assert_clean("m1-2-syntax-studio-builtin-override");

    // Resetting deletes the user override and cleanly restores BuiltinDefault.
    rt.with_tx(|s, _| {
        let studio = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().syntax_studio;
        assert!(studio.delete_custom_rule_by_id(false, "builtin-fold"));
    });
    rt.settle();
    {
        let studio = &rt.state.windows[MAIN_WINDOW_KEY].syntax_studio;
        let fold = studio
            .merged_block_entries()
            .into_iter()
            .find(|e| e.id == "builtin-fold")
            .unwrap();
        assert_eq!(fold.provenance, RuleProvenance::BuiltinDefault);
    }
    audit_runtime(&rt).assert_clean("m1-2-syntax-studio-builtin-reset");
}

#[test]
fn m1_3_unified_quick_open_fulltext_tabs_and_jump() {
    let mut rt = TestWorkbench::new()
        .unwatched()
        .with_file(
            "notes/alpha.md",
            "# Alpha Title\n\nIntro paragraph.\n\nUnique phrase quantum-lattice-verification lives on line 5.\n",
        )
        .with_file("notes/beta.md", "# Beta\n\nPlain body.\n")
        .open_markdown("notes/beta.md")
        .live()
        .boot_strict((1280.0, 820.0), false);

    // Open Quick Open (`Cmd+P`) and let initial file walk complete.
    rt.with_tx(|s, tx| {
        crate::workbench_host::dispatch_command_effect(
            s,
            MAIN_WINDOW_KEY,
            crate::commands::CommandEffect::QuickOpen,
            tx,
        );
    });
    for _ in 0..40 {
        rt.with_tx(|s, _| {
            s.windows
                .get_mut(MAIN_WINDOW_KEY)
                .unwrap()
                .sub
                .quick_open
                .poll();
        });
        rt.frame(FRAME_DT);
        if !rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .quick_open
            .rows()
            .is_empty()
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    // Search a body-only phrase and wait for debounced background rank.
    rt.with_tx(|s, _| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .quick_open
            .set_query("quantum-lattice-verification");
    });
    for _ in 0..60 {
        rt.with_tx(|s, _| {
            s.windows
                .get_mut(MAIN_WINDOW_KEY)
                .unwrap()
                .sub
                .quick_open
                .poll();
        });
        rt.frame(FRAME_DT);
        if rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .quick_open
            .rows()
            .iter()
            .any(|r| r.matched_snippet.is_some())
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    rt.settle();

    // `All` tab surfaces the body full-text match with line 5 immediately.
    let hit_line = {
        let qo = &rt.state.windows[MAIN_WINDOW_KEY].sub.quick_open;
        let visible = qo.visible_rows();
        let hit = visible
            .iter()
            .find(|r| r.path == "notes/alpha.md" && r.matched_snippet.is_some())
            .expect("All tab must surface body full-text match with snippet");
        hit.matched_snippet.as_ref().unwrap().0
    };
    assert_eq!(hit_line, 5);
    audit_runtime(&rt).assert_clean("m1-3-quick-open-fulltext");

    // Switching to FilesAndHeadings filters out body-only matches; FullText keeps them.
    rt.with_tx(|s, _| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.sub.quick_open.set_tab(QuickOpenTab::FilesAndHeadings);
        assert!(
            w.sub.quick_open.visible_rows().is_empty(),
            "FilesAndHeadings tab must exclude body-only snippet hits"
        );
        w.sub.quick_open.set_tab(QuickOpenTab::FullText);
        assert_eq!(w.sub.quick_open.visible_rows().len(), 1);
    });
    rt.settle();

    // Submitting OpenMatch jumps to notes/alpha.md line 5.
    rt.with_tx(|s, tx| {
        let action = s.windows[MAIN_WINDOW_KEY].sub.quick_open.confirm(true);
        assert_eq!(
            action,
            Some(QuickOpenAction::OpenMatch {
                path: "notes/alpha.md".to_owned(),
                line: 5,
            })
        );
        crate::workbench_host::dispatch_quick_open_action(s, MAIN_WINDOW_KEY, action.unwrap(), tx);
    });
    rt.settle();
    let active_path = rt
        .state
        .active_doc_id(MAIN_WINDOW_KEY)
        .and_then(|id| rt.state.workspace.document_path(id))
        .map(|p| p.as_str().to_owned());
    assert_eq!(active_path.as_deref(), Some("notes/alpha.md"));
}

#[test]
fn m1_4_live_vs_reading_1to1_vertical_rhythm_parity() {
    let md = "# Parity Heading\n\nFirst paragraph with normal prose.\n\n## Second Section\n\nSecond paragraph after a single blank line.\n\n\nThird paragraph after double blank lines.\n";
    let mut rt = TestWorkbench::new()
        .unwatched()
        .with_file("notes/parity.md", md)
        .open_markdown("notes/parity.md")
        .live()
        .boot_strict((1280.0, 820.0), false);

    let anchors = [
        "Parity Heading",
        "First paragraph with normal prose.",
        "Second Section",
        "Second paragraph after a single blank line.",
        "Third paragraph after double blank lines.",
    ];
    let capture_anchor_ys = |rt: &TestRuntime| -> Vec<(&'static str, f32)> {
        let els = rt.elements();
        anchors
            .iter()
            .map(|&needle| {
                let y = els
                    .iter()
                    .find(|e| {
                        !e.exiting
                            && e.opacity > 0.01
                            && e.rect[3] > 2.0
                            && e.path.contains("/leaf-")
                            && e.text.as_deref().is_some_and(|t| t.contains(needle))
                    })
                    .unwrap_or_else(|| panic!("missing rendered prose `{needle}`"))
                    .rect[1];
                (needle, y)
            })
            .collect()
    };

    let live_ys = capture_anchor_ys(&rt);
    audit_runtime(&rt).assert_clean("m1-4-live-mode");

    // Switch to Reading mode and verify 1:1 vertical Y-coordinate parity.
    rt.with_tx(|s, _| {
        let doc_id = s.active_doc_id(MAIN_WINDOW_KEY).unwrap();
        let pane_id = s.windows[MAIN_WINDOW_KEY].active_pane_id(doc_id).unwrap();
        s.workspace
            .document_mut(doc_id)
            .unwrap()
            .pane_mut(pane_id)
            .unwrap()
            .set_projection(ProjectionPolicy::Reading);
    });
    rt.settle();

    let reading_ys = capture_anchor_ys(&rt);
    audit_runtime(&rt).assert_clean("m1-4-reading-mode");
    for ((lk, ly), (rk, ry)) in live_ys.iter().zip(reading_ys.iter()) {
        let delta = (ly - ry).abs();
        assert!(
            delta <= 1.5,
            "vertical rhythm drift at `{lk}` (live y={ly:.2} vs reading `{rk}` y={ry:.2}, delta={delta:.2}pt > 1.5pt)"
        );
    }
}

#[test]
fn m2_h9_fitts_scoring_and_l6_dual_route_differential_simulator() {
    let mut rt = TestWorkbench::new()
        .unwatched()
        .with_file("notes/sim.md", "# Simulator\n\nBody text.\n")
        .open_markdown("notes/sim.md")
        .live()
        .boot_strict((1280.0, 820.0), false);

    // 1. H9 Fitts's Law reachability scoring over live mirrored controls.
    let els = rt.elements();
    let live: Vec<_> = els
        .iter()
        .filter(|e| !e.exiting && e.opacity > 0.01)
        .collect();
    let metrics = compute_fitts_metrics(&live, (1280.0, 820.0));
    assert!(
        metrics.len() >= 5,
        "expected >= 5 visible mirrored controls in H9 Fitts audit, found {}",
        metrics.len()
    );
    for m in &metrics {
        assert!(
            m.fitts_id.is_finite() && m.fitts_id <= 12.0,
            "H9 Fitts ID out of bounds for {}: {:.2}",
            m.key,
            m.fitts_id
        );
    }
    audit_runtime(&rt).assert_clean("l6-initial");

    // 2. L6 Dual-Route Differential Simulator: real pointer clicks on mirrored rects
    //    verified against Route A backend mirror expectations + 1-frame observability.
    assert!(lookup_control_by_key("titlebar-toggle-sidebar").is_some());
    if rt.state.windows[MAIN_WINDOW_KEY].sub.sidebar_collapsed {
        click_real_rect(&mut rt, "titlebar-toggle-sidebar");
        assert!(
            !rt.state.windows[MAIN_WINDOW_KEY].sub.sidebar_collapsed,
            "L6 differential mismatch: clicking titlebar-toggle-sidebar must expand left sidebar"
        );
        audit_runtime(&rt).assert_clean("l6-after-expand-sidebar");
    }

    assert!(lookup_control_by_key("toggle-outline-inspector").is_some());
    let inspector_before = rt.state.windows[MAIN_WINDOW_KEY].outline_inspector_open;
    click_real_rect(&mut rt, "toggle-outline-inspector");
    assert_ne!(
        rt.state.windows[MAIN_WINDOW_KEY].outline_inspector_open, inspector_before,
        "L6 differential mismatch: clicking toggle-outline-inspector must flip inspector visibility"
    );
    audit_runtime(&rt).assert_clean("l6-after-toggle-inspector");

    assert!(lookup_control_by_key("activity-search").is_some());
    click_real_rect(&mut rt, "activity-search");
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.sidebar_tab,
        SidebarTab::Search,
        "L6 differential mismatch: clicking activity-search must open Search sidebar"
    );
    audit_runtime(&rt).assert_clean("l6-after-activity-search");

    assert!(lookup_control_by_key("activity-files").is_some());
    click_real_rect(&mut rt, "activity-files");
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.sidebar_tab,
        SidebarTab::Files,
        "L6 differential mismatch: clicking activity-files must return to Files sidebar"
    );
    audit_runtime(&rt).assert_clean("l6-after-activity-files");

    assert!(lookup_control_by_key("status-tasks").is_some());
    click_real_rect(&mut rt, "status-tasks");
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.active_surface,
        ActiveSurface::Tasks,
        "L6 differential mismatch: clicking status-tasks must activate Tasks surface"
    );
    audit_runtime(&rt).assert_clean("l6-after-status-tasks");

    assert!(lookup_control_by_key("open-command-palette").is_some());
    click_real_rect(&mut rt, "open-command-palette");
    assert!(
        rt.state.windows[MAIN_WINDOW_KEY].palette.is_open(),
        "L6 differential mismatch: clicking open-command-palette must open Command Palette"
    );
    audit_runtime(&rt).assert_clean("l6-after-open-palette");
    rt.press_key(Key::Escape);
    rt.settle();
    assert!(!rt.state.windows[MAIN_WINDOW_KEY].palette.is_open());
    audit_runtime(&rt).assert_clean("l6-after-escape-palette");
}

#[test]
fn m2_5_starter_guide_and_m2_4_deidentified_80_20_telemetry() {
    let mut rt = TestWorkbench::new()
        .unwatched()
        .boot_strict((1280.0, 820.0), false);

    // Empty workspace stage mounts canonical `open-starter-guide-btn`.
    assert!(rt.has_key("open-starter-guide-btn"));
    audit_runtime(&rt).assert_clean("m2-5-empty-stage");

    click_real_rect(&mut rt, "open-starter-guide-btn");
    let active_path = rt
        .state
        .active_doc_id(MAIN_WINDOW_KEY)
        .and_then(|id| rt.state.workspace.document_path(id))
        .map(|p| p.as_str().to_owned());
    assert_eq!(
        active_path.as_deref(),
        Some(INTERACTIVE_STARTER_GUIDE_FILENAME)
    );
    let doc_text = rt
        .state
        .active_doc_id(MAIN_WINDOW_KEY)
        .and_then(|id| rt.state.workspace.document(id))
        .map(|d| d.text().to_string())
        .unwrap();
    assert!(doc_text.contains(":::fold"));
    assert!(doc_text.contains(":::proof"));
    assert!(doc_text.contains("<!-- fold -->"));
    assert!(doc_text.contains("```mermaid"));
    audit_runtime(&rt).assert_clean("m2-5-starter-guide-open");

    // De-identified 80/20 telemetry exposed cleanly in state_graph status JSON.
    let status = build_state_graph_status_json(&rt.state, MAIN_WINDOW_KEY);
    assert!(status["path_telemetry"].is_object());
    assert!(status["classification_80_20"]["hot_paths"].is_array());
    let serialized = status["path_telemetry"].to_string();
    assert!(
        !serialized.contains("Pica-Starter-Guide.md"),
        "de-identified path telemetry must never contain filenames or paths"
    );
}

#[test]
fn m3_copilot_targets_spotlight_act_and_read_only_guardrail() {
    let mut rt = TestWorkbench::new()
        .unwatched()
        .with_file("notes/copilot.md", "# Co-Pilot\n\nBody.\n")
        .open_markdown("notes/copilot.md")
        .live()
        .boot_strict((1280.0, 820.0), false);

    // 1. `ui_targets` is a strict zero-redraw probe returning mirrored targets.
    assert!(is_zero_redraw_probe_command("ui_targets"));
    let targets = run_cli(&mut rt, "ui_targets", json!({})).unwrap();
    assert_eq!(
        targets["total"].as_u64().unwrap() as usize,
        CANONICAL_UI_MIRROR.len()
    );
    let status_bar_only =
        run_cli(&mut rt, "ui_targets", json!({ "region": "status_bar" })).unwrap();
    assert!(status_bar_only["total"].as_u64().unwrap() >= 3);

    // 2. `ui_spotlight` in `guide` mode mounts overlay and Esc dismisses it.
    let spot = run_cli(
        &mut rt,
        "ui_spotlight",
        json!({
            "target": "search.quick_open",
            "mode": "guide",
            "message": "Try Cmd+P unified search",
        }),
    )
    .unwrap();
    assert_eq!(spot["spotlight_active"], json!(true));
    rt.settle();
    assert!(rt.has_key(COPILOT_SPOTLIGHT_KEY));
    audit_runtime(&rt).assert_clean("m3-copilot-spotlight-guide");

    rt.press_key(Key::Escape);
    rt.settle();
    assert!(!rt.has_key(COPILOT_SPOTLIGHT_KEY));

    // 3. `ui_act` in `step` mode executes & records into TransitionTrace telemetry.
    let act_step = run_cli(
        &mut rt,
        "ui_act",
        json!({
            "target": "workbench.open_tasks",
            "visual": true,
            "mode": "step",
            "message": "Opening Task Center",
        }),
    )
    .unwrap();
    assert_eq!(act_step["executed"], json!(true));
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.active_surface,
        ActiveSurface::Tasks
    );
    let telemetry = rt.state.windows[MAIN_WINDOW_KEY]
        .graph_trace
        .path_telemetry();
    assert!(
        telemetry
            .get("workbench.open_tasks")
            .is_some_and(|c| c.hit_count >= 1),
        "ui_act must feed de-identified TransitionTrace path telemetry"
    );
    rt.settle();
    audit_runtime(&rt).assert_clean("m3-copilot-act-step");

    // 4. `ui_act` in `confirm` mode waits for human click on `copilot-spotlight-confirm`.
    let act_confirm = run_cli(
        &mut rt,
        "ui_act",
        json!({
            "target": "sidebar.search",
            "visual": true,
            "mode": "confirm",
            "message": "Switch sidebar to Search?",
        }),
    )
    .unwrap();
    assert_eq!(act_confirm["executed"], json!(false));
    assert_eq!(act_confirm["awaiting_confirmation"], json!(true));
    rt.settle();
    assert!(rt.has_key("copilot-spotlight-confirm"));
    audit_runtime(&rt).assert_clean("m3-copilot-act-confirm");
    click_real_rect(&mut rt, "copilot-spotlight-confirm");
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.sidebar_tab,
        SidebarTab::Search
    );
    assert!(!rt.has_key(COPILOT_SPOTLIGHT_KEY));

    // 5. `agent_read_only` safety lock blocks mutating `ui_act` and logs Denied telemetry.
    rt.with_tx(|s, _| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .settings_panel
            .set_mcp_write_mode(McpWriteMode::ReadOnly);
    });
    let denied = run_cli(
        &mut rt,
        "ui_act",
        json!({
            "target": "files.new_note",
            "mode": "step",
        }),
    );
    assert!(denied.is_err());
    assert_eq!(denied.unwrap_err().0, "read_only");
    let denied_counter = rt.state.windows[MAIN_WINDOW_KEY]
        .graph_trace
        .path_telemetry()
        .get("files.new_note")
        .unwrap();
    assert!(denied_counter.abandon_count >= 1);
}
