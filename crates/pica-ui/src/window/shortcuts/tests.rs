#![allow(clippy::unwrap_used)]
use super::*;
use crate::commands::{CommandId, READ_ONLY_REASON, availability};
use crate::test_support::{TestRuntime, TestWorkbench, cmd_key, has_live_key};
use crate::view::EDITOR_KEY;

fn note() -> TestRuntime {
    TestWorkbench::new()
        .enable_all_plugins()
        .with_files(&[("first.md", "# First"), ("second.md", "# Second")])
        .auto_save(pica_settings::AutoSaveMode::Off)
        .open_markdown("first.md")
        .boot_strict((1200., 760.), false)
}

fn palette_command(rt: &mut TestRuntime, id: CommandId) {
    rt.press(cmd_key('k'));
    rt.settle();
    assert!(rt.element(crate::commands::QUERY_KEY).focused);
    rt.press_key(Key::Text(id.id().to_owned()));
    rt.press_key(Key::Enter);
    rt.settle();
}

#[test]
fn quick_open_owns_navigation_and_returns_to_its_origin() {
    let mut rt = note();
    rt.click_settle("desk-focus");
    rt.press(cmd_key('p'));
    assert!(rt.settle_until(3000, 10, |r| has_live_key(r, "quick-open-row-1")));
    for key in ['n', 'p'] {
        rt.press(KeyEvent {
            key: Key::Command(key),
            mods: rune::Mods {
                ctrl: true,
                ..Default::default()
            },
        });
        rt.settle();
        assert!(rt.main_win().sub.quick_open.is_open());
        assert_eq!(rt.main_win().pane.tabs().tabs().len(), 1);
        assert_eq!(
            std::fs::read_dir(rt.root())
                .unwrap()
                .filter_map(Result::ok)
                .filter(|e| e.path().extension().is_some_and(|x| x == "md"))
                .count(),
            2
        );
    }
    rt.press(cmd_key('k'));
    rt.settle();
    assert!(rt.main_win().palette.is_open());
    assert!(!rt.main_win().sub.quick_open.is_open());
    rt.press(cmd_key('p'));
    rt.settle();
    assert!(!rt.main_win().palette.is_open());
    assert!(rt.main_win().sub.quick_open.is_open());
    rt.press_key(Key::Escape);
    rt.settle();
    assert!(rt.main_win().focus_writing);
    assert!(rt.element(EDITOR_KEY).focused);
    rt.press_key(Key::Escape);
    rt.settle();
    assert!(!rt.main_win().focus_writing);
    rt.press(cmd_key(','));
    rt.settle();
    rt.press(cmd_key('k'));
    rt.settle();
    rt.press_key(Key::Escape);
    rt.settle();
    assert!(rt.element("settings-search").focused);
}

#[test]
fn utility_tabs_and_reading_mode_never_edit_a_background_note() {
    let mut rt = note();
    let id = rt.active_doc();
    rt.state.insert_text("draft ");
    let before = rt.doc_text(id);
    rt.click_settle("status-tasks");
    for cmd in [
        CommandId::Undo,
        CommandId::ToggleDraft,
        CommandId::FormatDocument,
        CommandId::LocalHistory,
        CommandId::InsertMedia,
    ] {
        assert!(availability(&rt.state, cmd).is_err());
    }
    rt.with_tx(|state, tx| {
        crate::workbench_host::dispatch_menu_command(
            state,
            crate::state::MAIN_WINDOW_KEY,
            crate::menus::MenuCommand::Undo,
            tx,
        );
    });
    assert_eq!(rt.doc_text(id), before);
    palette_command(&mut rt, CommandId::CloseTab);
    assert_eq!(rt.active_doc(), id);
    assert_eq!(rt.doc_text(id), before);
    palette_command(&mut rt, CommandId::ReadingProjection);
    assert!(rt.element(EDITOR_KEY).focused);
    rt.press(cmd_key('f'));
    rt.settle();
    assert!(rt.element(crate::find::QUERY_KEY).focused);
    assert!(!rt.has_key(crate::find::REPLACEMENT_KEY));
    rt.press_key(Key::Escape);
    rt.settle();
    for cmd in [
        CommandId::Undo,
        CommandId::ToggleDraft,
        CommandId::FormatDocument,
        CommandId::ToggleBold,
    ] {
        assert_eq!(availability(&rt.state, cmd), Err(READ_ONLY_REASON));
    }
    palette_command(&mut rt, CommandId::Find);
    assert!(rt.has_key(crate::find::QUERY_KEY));
    assert!(!rt.has_key(crate::find::REPLACEMENT_KEY));
    rt.press_key(Key::Escape);
    rt.settle();
    palette_command(&mut rt, CommandId::CloseTab);
    assert!(rt.has_key("unsaved-prompt-cancel"));
    rt.press(cmd_key('k'));
    rt.settle();
    assert!(!rt.main_win().palette.is_open());
    rt.click_settle("unsaved-prompt-cancel");
    assert_eq!(rt.doc_text(id), before);
    assert_eq!(
        std::fs::read_to_string(rt.root().join("first.md")).unwrap(),
        "# First"
    );
}

#[test]
fn comment_draft_follows_its_document_across_quick_open() {
    let mut rt = note();
    let first = rt.active_doc();
    rt.click_settle("desk-comment");
    rt.press_key(Key::Text("Check source".into()));
    rt.settle();
    assert_eq!(
        rt.main_win().sub.comments_panel.composer_body.text,
        "Check source"
    );
    for (path, returning) in [("second.md", false), ("first.md", true)] {
        rt.press(cmd_key('p'));
        rt.settle();
        rt.press_key(Key::Text(path.into()));
        rt.press_key(Key::Enter);
        assert!(rt.settle_until(5000, 10, |r| {
            r.state
                .active_doc_id(crate::state::MAIN_WINDOW_KEY)
                .is_some_and(|id| (id == first) == returning)
        }));
        rt.settle();
        let panel = &rt.main_win().sub.comments_panel;
        assert_eq!(
            panel.composer_body.text,
            if returning { "Check source" } else { "" }
        );
        assert_eq!(panel.composer_anchor.is_some(), returning);
    }
}

#[test]
fn settings_search_can_be_reached_and_dismissed() {
    let mut rt = note();
    rt.press(cmd_key(','));
    rt.settle();
    palette_command(&mut rt, CommandId::WorkspaceSearch);
    assert!(
        rt.element(crate::workspace_search::SEARCH_FIELD_KEY)
            .focused
    );
    rt.press_key(Key::Escape);
    rt.settle();
    assert!(rt.element("settings-search").focused);
    assert!(!rt.main_win().settings_panel.show_files);
}

#[test]
fn empty_glossary_has_no_dead_filters_and_escape_returns_to_writing() {
    let mut rt = note();
    palette_command(&mut rt, CommandId::OpenGlossaryBrowser);
    assert!(rt.has_key("glossary-browser-empty"));
    assert!(!rt.has_key("glossary-browser-search"));
    rt.press_key(Key::Escape);
    rt.settle();
    assert!(rt.element(EDITOR_KEY).focused);
}

#[test]
fn closing_the_last_resource_clears_the_active_view_and_allows_reopening() {
    use crate::test_support::{MINIMAL_PDF_BYTES, MINIMAL_PNG_BYTES, cmd_shift_key};
    use crate::workbench_host::ActiveSurface;
    for (name, data) in [
        ("map.png", MINIMAL_PNG_BYTES),
        ("guide.pdf", MINIMAL_PDF_BYTES),
    ] {
        let mut rt = TestWorkbench::new()
            .enable_all_plugins()
            .with_file(name, data)
            .boot_strict((1070., 680.), false);
        rt.with_tx(|s, tx| {
            crate::workbench_host::open_workspace_path(
                s,
                crate::state::MAIN_WINDOW_KEY,
                name,
                false,
                tx,
            )
            .unwrap();
        });
        rt.settle();
        let shown = rt.main_win().sub.active_surface.clone();
        assert!(matches!(
            shown,
            ActiveSurface::Resource(_) | ActiveSurface::Pdf(_)
        ));
        rt.press(cmd_key('w'));
        rt.settle();
        let sub = &rt.main_win().sub;
        assert!(sub.dock.active_tab().is_none());
        assert_eq!(sub.active_surface, ActiveSurface::Document, "{name}");
        assert!(sub.resource_tabs.is_empty());
        assert!(sub.pdf_tabs.is_empty());
        rt.press(cmd_shift_key('t'));
        rt.settle();
        assert_eq!(rt.main_win().sub.active_surface, shown);
    }
}

#[test]
fn narrow_window_history_is_searchable_and_escape_returns_to_writing() {
    let mut rt = TestWorkbench::new()
        .with_file("note.md", "# 标题\n\n正文 🌊")
        .open_markdown("note.md")
        .live()
        .boot((640., 480.), true);
    rt.press(cmd_key('k'));
    rt.settle();
    rt.press_key(Key::Text("document.local_history".to_owned()));
    rt.press_key(Key::Enter);
    rt.settle();
    assert!(rt.has_key("local-history-dialog"));
    rt.press_key(Key::Escape);
    rt.settle();
    assert!(!rt.has_key("local-history-dialog"));
    assert!(rt.element(EDITOR_KEY).focused);
    assert_eq!(rt.active_text(), "# 标题\n\n正文 🌊");
}

#[test]
fn rebound_history_shortcut_opens_the_read_only_timeline_without_exposing_restore() {
    let mut rt = note();
    let mut event = cmd_key('y');
    event.mods.alt = true;
    let chord = if cfg!(target_os = "macos") {
        "cmd-alt-y"
    } else {
        "ctrl-alt-y"
    };
    rt.state
        .app
        .keybindings
        .borrow_mut()
        .rebind(
            pica_workbench::actions::LOCAL_HISTORY_ID,
            pica_workbench::keybindings::KeyChord::parse(chord).unwrap(),
            false,
        )
        .unwrap();
    let before = rt.active_text();
    rt.set_projection(pica_editor::ProjectionPolicy::Reading);
    rt.press(event);
    rt.settle();
    assert!(rt.has_key("local-history-dialog"));
    assert!(!rt.has_key("history-restore-full-btn"));
    rt.press_key(Key::Escape);
    assert_eq!(rt.active_text(), before);
}

#[test]
fn comment_binding_preserves_the_selection_and_follows_rebind_and_disable() {
    use pica_workbench::{actions::ADD_COMMENT_ID, keybindings::KeyChord};
    let mut rt = note();
    rt.select_range(2..7);
    let mut event = cmd_key('m');
    event.mods.shift = true;
    let label = rt
        .state
        .app
        .keybindings
        .borrow()
        .label(ADD_COMMENT_ID)
        .unwrap();
    rt.settle();
    assert!(rt.has_text(&label));
    rt.press(event.clone());
    rt.settle();
    let panel = &rt.main_win().sub.comments_panel;
    assert_eq!(
        panel.composer_anchor.as_ref().unwrap().selector.exact,
        "First"
    );
    assert!(rt.element("comments-composer-input").focused);
    rt.click_settle("comments-composer-cancel");
    rt.click_settle("inspector-tab-actions");
    let alt = if cfg!(target_os = "macos") {
        "cmd-alt-y"
    } else {
        "ctrl-alt-y"
    };
    rt.state
        .app
        .keybindings
        .borrow_mut()
        .rebind(ADD_COMMENT_ID, KeyChord::parse(alt).unwrap(), false)
        .unwrap();
    rt.press(event);
    rt.settle();
    assert!(!rt.has_key("comments-composer-input"));
    let mut replacement = cmd_key('y');
    replacement.mods.alt = true;
    rt.press(replacement.clone());
    rt.settle();
    assert!(rt.has_key("comments-composer-input"));
    rt.click_settle("comments-composer-cancel");
    rt.state
        .app
        .keybindings
        .borrow_mut()
        .unbind(ADD_COMMENT_ID)
        .unwrap();
    rt.press(replacement);
    rt.settle();
    assert!(!rt.has_key("comments-composer-input"));
    assert_eq!(rt.active_text(), "# First");
}

#[test]
fn switching_notes_never_shares_the_agent_instruction_or_an_old_excerpt() {
    let mut rt = note();
    let first = rt.active_doc();
    rt.select_range(2..7);
    rt.click_settle("agent-prepare");
    rt.press_key(Key::Text("For first only".into()));
    rt.click_settle("agent-back");
    rt.press_cmd('p');
    rt.settle();
    rt.press_key(Key::Text("second.md".into()));
    rt.press_key(Key::Enter);
    assert!(rt.settle_until(5000, 10, |r| {
        r.state
            .active_doc_id(crate::state::MAIN_WINDOW_KEY)
            .is_some_and(|id| id != first)
    }));
    let second = rt.active_doc();
    rt.select_range(2..8);
    rt.click_settle("agent-prepare");
    assert_eq!(rt.main_win().agent_instructions[&second].text, "");
    assert_eq!(
        rt.main_win().agent_instructions[&first].text,
        "For first only"
    );
    rt.press_key(Key::Text("For second".into()));
    rt.click_settle("agent-copy");
    let req = rt.take_copy_request().unwrap();
    assert!(req.content().text().starts_with("For second\n\n"));
    assert!(req.content().text().ends_with("\nSecond"));
    assert_eq!(
        rt.main_win().agent_instructions[&first].text,
        "For first only"
    );
}

#[test]
fn g2_state_graph_traces_overlay_transitions_and_cross_switches() {
    let mut rt = note();
    rt.press(cmd_key('p'));
    rt.settle();
    assert!(rt.main_win().sub.quick_open.is_open());
    assert!(rt.main_win().has_blocking_overlay());

    // Cross-switch QuickOpen -> CommandPalette -> Esc back to BaseSurface.
    rt.press(cmd_key('k'));
    rt.settle();
    assert!(rt.main_win().palette.is_open());
    assert!(!rt.main_win().sub.quick_open.is_open());

    rt.press_key(Key::Escape);
    rt.settle();
    assert!(!rt.main_win().palette.is_open());
    assert!(!rt.main_win().has_blocking_overlay());

    let diag = rt.main_win().graph_trace.format_diagnostics(16);
    assert!(
        diag.contains("QuickOpen --(switch_palette)--> CommandPalette"),
        "expected G2 QuickOpen->CommandPalette trace, got:\n{diag}"
    );
    assert!(
        diag.contains("CommandPalette --(dismiss(command_palette))--> BaseSurface"),
        "expected G2 CommandPalette->BaseSurface trace, got:\n{diag}"
    );
}

#[test]
fn full_state_graph_closure_exposes_g1_to_g6_nodes_and_traces_in_status_json() {
    let mut rt = note();
    let doc_id = rt.active_doc();

    // 1. G4: document mutation moves persistence state Clean -> Dirty.
    rt.state.insert_text("hello ");
    rt.settle();

    // 2. G3: IME preedit -> commit in editable mode records G3 transitions.
    rt.state.route(crate::state::MAIN_WINDOW_KEY, |w| {
        w.ime_preedit("你好".to_owned());
        w.ime_commit("你好".to_owned());
    });
    rt.settle();

    // 3. G1: switching Live -> Reading records G1 projection transition and denies IME.
    rt.state.route(crate::state::MAIN_WINDOW_KEY, |w| {
        assert!(w.set_projection(pica_editor::ProjectionPolicy::Reading));
        w.ime_preedit("blocked".to_owned());
    });
    rt.settle();

    // 4. G5: toggling Agent Read-Only Safety Lock updates workspace G5 node & trace.
    rt.with_tx(|state, tx| {
        crate::workbench_host::toggle_agent_read_only(state, crate::state::MAIN_WINDOW_KEY, tx);
    });
    rt.settle();

    let status =
        crate::state::build_state_graph_status_json(&rt.state, crate::state::MAIN_WINDOW_KEY);
    assert_eq!(status["nodes"]["g1"], "WorkspaceDocReadOnly");
    assert_eq!(status["nodes"]["g2"], "BaseSurface");
    assert_eq!(status["nodes"]["g3"], "Idle");
    assert_eq!(status["nodes"]["g4"], "Dirty");
    assert_eq!(status["nodes"]["g5"], "ReadOnlyLocked");
    assert_eq!(status["nodes"]["g6_awake_vms"], 0);
    assert_eq!(status["doc_write_allowed"], false);

    let win_traces: Vec<&str> = status["traces"]["window_g1_g2_g3"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(
        win_traces
            .iter()
            .any(|l| l.contains("[G1]") && l.contains("to_readonly")),
        "missing G1 projection trace: {win_traces:?}"
    );
    assert!(
        win_traces
            .iter()
            .any(|l| l.contains("[G3]") && l.contains("DENIED(read-only forbids IME preedit)")),
        "missing G3 read-only IME denial trace: {win_traces:?}"
    );

    let app_traces: Vec<&str> = status["traces"]["workspace_g4_g5"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(
        app_traces
            .iter()
            .any(|l| l.contains("[G4]") && l.contains("mutate_doc")),
        "missing G4 mutate_doc trace: {app_traces:?}"
    );
    assert!(
        app_traces
            .iter()
            .any(|l| l.contains("[G5]") && l.contains("engage_readonly_lock")),
        "missing G5 read-only lock trace: {app_traces:?}"
    );
    assert!(rt.doc_text(doc_id).contains("你好"));
}
