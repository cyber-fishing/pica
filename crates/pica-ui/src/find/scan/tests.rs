#![allow(clippy::unwrap_used)]

use super::*;
use crate::state::{MAIN_WINDOW_KEY, WorkbenchRead};
use crate::test_support::{TestRuntime, TestWorkbench, cmd_key};
use pica_workbench::{
    actions::{FIND_DOCUMENT_ID, REPLACE_DOCUMENT_ID},
    keybindings::KeyChord,
};
use rune::{Key, KeyEvent};

fn runtime(text: &str) -> TestRuntime {
    TestWorkbench::new()
        .with_files(&[("note.md", text), ("other.md", "湖泊 一")])
        .auto_save(pica_settings::AutoSaveMode::Off)
        .open_markdown("note.md")
        .boot_strict((720., 600.), false)
}

fn replace_key() -> KeyEvent {
    if cfg!(target_os = "macos") {
        let mut key = cmd_key('f');
        key.mods.alt = true;
        key
    } else {
        cmd_key('h')
    }
}

#[test]
fn a_refined_query_keeps_the_first_hit_and_escape_releases_matches() {
    let mut rt = runtime("湖泊 水质 湖泊");
    let id = rt.active_doc();
    rt.press_cmd('f');
    rt.settle();
    assert!(rt.element(QUERY_KEY).focused);
    assert!(!rt.has_key(REPLACEMENT_KEY));
    rt.press_key(Key::Text("湖".into()));
    rt.press_key(Key::Text("泊".into()));
    rt.settle();
    assert_eq!(rt.selection(id), (0, 6));
    assert_eq!(rt.main_win().find.active(), Some(1));
    rt.press_key(Key::Enter);
    rt.settle();
    assert_eq!(rt.selection(id), (14, 20));
    rt.click_settle(REPLACE_TOGGLE_KEY);
    assert!(rt.element(REPLACEMENT_KEY).focused);
    rt.press_key(Key::Text("水域".into()));
    rt.press_key(Key::Enter);
    rt.settle();
    assert_eq!(rt.doc_text(id), "湖泊 水质 水域");
    assert_eq!(rt.main_win().find.total(), 1);
    assert_eq!(rt.selection(id), (0, 6));
    rt.press_key(Key::Escape);
    rt.settle();
    assert!(!rt.has_key(FIND_PANEL_KEY));
    assert!(rt.element(crate::view::EDITOR_KEY).focused);
    assert!(
        rt.state
            .document_and_pane(id)
            .unwrap()
            .1
            .find()
            .matches()
            .is_empty()
    );
    rt.press_cmd('z');
    rt.settle();
    assert_eq!(rt.doc_text(id), "湖泊 水质 湖泊");
}

#[test]
fn short_query_prefill_rebinding_and_moving_away_from_a_hit_are_safe() {
    let mut rt = runtime("cat cat\ncat");
    let id = rt.active_doc();
    rt.select_range(0..3);
    rt.press(replace_key());
    rt.settle();
    assert!(rt.element(REPLACEMENT_KEY).focused);
    assert_eq!(rt.main_win().find.query(), "cat");
    assert_eq!(rt.main_win().find.total(), 3);
    rt.press_key(Key::Text("dog".into()));
    rt.place_caret(4);
    rt.settle();
    assert_eq!(rt.main_win().find.active(), None);
    rt.click_settle(REPLACE_KEY);
    assert_eq!(rt.selection(id), (4, 7));
    assert_eq!(rt.doc_text(id), "cat cat\ncat");
    rt.click_settle(REPLACE_KEY);
    assert_eq!(rt.doc_text(id), "cat dog\ncat");
    rt.click_settle(CLOSE_KEY);
    let shortcut = if cfg!(target_os = "macos") {
        "cmd-alt-j"
    } else {
        "ctrl-alt-j"
    };
    {
        let mut host = rt.state.app.keybindings.borrow_mut();
        host.rebind(FIND_DOCUMENT_ID, KeyChord::parse(shortcut).unwrap(), false)
            .unwrap();
        host.unbind(REPLACE_DOCUMENT_ID).unwrap();
    }
    rt.press_cmd('f');
    rt.press(replace_key());
    rt.settle();
    assert!(!rt.has_key(FIND_PANEL_KEY));
    let mut other = cmd_key('j');
    other.mods.alt = true;
    rt.press(other);
    rt.settle();
    assert!(rt.element(QUERY_KEY).focused);
}

fn schedule(view: &mut WindowViewMut<'_>, q: &str) {
    view.window.find.open();
    *view.window.find.query_edit() = TextEdit::new(q);
    assert!(!view.find(FindStep::Search));
    assert!(view.window.find.scan.is_running());
}

#[test]
fn long_note_results_follow_the_query_and_revision_and_never_move_a_different_tab() {
    let source = "湖泊 实验记录，继续观测。\n\n".repeat(4500);
    let mut rt = runtime(&source);
    let first = rt.active_doc();
    rt.select_range(0..source.len());
    rt.press_cmd('f');
    rt.settle();
    assert_eq!(rt.main_win().find.query(), "");
    rt.state.route(MAIN_WINDOW_KEY, |view| {
        view.select_buffer_range(BufferOffset::ZERO..BufferOffset::ZERO, false);
        schedule(view, "记录");
        schedule(view, "湖泊");
        view.find(FindStep::Next);
        view.find(FindStep::Next);
    });
    assert!(
        rt.settle_until(4000, 1, |r| r.state.windows[MAIN_WINDOW_KEY].find.total()
            == 4500)
    );
    assert_eq!(rt.main_win().find.active(), Some(3));
    let row = "湖泊 实验记录，继续观测。\n\n".len();
    assert_eq!(rt.selection(first), (row * 2, row * 2 + 6));

    rt.state.route(MAIN_WINDOW_KEY, |view| {
        schedule(view, "继续");
        view.select_buffer_range(BufferOffset::new(6)..BufferOffset::new(6), false);
    });
    assert!(
        rt.settle_until(4000, 1, |r| r.state.windows[MAIN_WINDOW_KEY].find.total()
            == 4500)
    );
    assert_eq!(rt.selection(first), (6, 6));
    rt.state.route(MAIN_WINDOW_KEY, |view| {
        schedule(view, "湖泊");
        view.insert_text(" 湖泊");
    });
    assert!(
        rt.settle_until(4000, 1, |r| r.state.windows[MAIN_WINDOW_KEY].find.total()
            == 4501)
    );
    assert_eq!(rt.selection(first), (13, 13));
    rt.state.route(MAIN_WINDOW_KEY, |view| {
        schedule(view, "记录");
        schedule(view, "湖泊");
        view.open_markdown("other.md").unwrap();
    });
    rt.settle();
    let second = rt.active_doc();
    assert_ne!(second, first);
    assert_eq!(rt.main_win().find.total(), 1);
    assert_eq!(rt.main_win().find.active(), None);
    assert_eq!(rt.selection(second), (0, 0));
    assert!(
        rt.state
            .document_and_pane(first)
            .unwrap()
            .1
            .find()
            .matches()
            .is_empty()
    );
    assert!(!rt.has_key(REPLACEMENT_KEY));
}

#[test]
fn settings_search_matches_a_displayed_shortcut_and_the_saved_binding() {
    let mut rt = runtime("cat cat");
    rt.press_cmd(',');
    rt.settle();
    let (label, spec) = {
        let kb = rt.state.app.keybindings.borrow();
        (
            kb.label(REPLACE_DOCUMENT_ID).unwrap(),
            kb.chord(REPLACE_DOCUMENT_ID).unwrap().to_spec(),
        )
    };
    for query in [label, spec] {
        rt.press_cmd('f');
        rt.settle();
        assert!(rt.element("settings-search").focused);
        rt.press_key(Key::Text(query));
        rt.settle();
        assert!(rt.has_key("settings-kb-row-editor.replace"));
        assert!(!rt.has_key("settings-kb-row-editor.find"));
        assert!(!rt.has_key(FIND_PANEL_KEY));
        rt.click_settle("settings-clear-search");
    }
}
