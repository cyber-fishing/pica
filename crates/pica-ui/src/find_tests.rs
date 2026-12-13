#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;

use pica_buffer::{
    BufferOffset, Revision, Selection, SelectionSet, TextEdit as BufferEdit, TextSource, Timestamp,
    Transaction,
};
use pica_editor::PaneId;
use pica_workspace::DocumentId;
use rune::{Cx, ElementInfo, Env, Key, KeyEvent, Mods, Runtime, Tx};
use tempfile::TempDir;

use super::*;
use crate::state::WorkbenchState;

fn document(text: &str) -> (TempDir, WorkbenchState, DocumentId, PaneId) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("workspace");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("note.md"), text).unwrap();
    let mut state = WorkbenchState::open_for_tests(&root).unwrap();
    let id = state.open_markdown("note.md").unwrap();
    let pane = state
        .workspace
        .document(id)
        .unwrap()
        .pane_ids()
        .next()
        .unwrap();
    (temp, state, id, pane)
}

fn with_panel<R>(
    state: &mut WorkbenchState,
    id: DocumentId,
    pane_id: PaneId,
    panel: &mut FindPanel,
    run: impl FnOnce(&mut FindPanel, &mut PaneState, &Rope, Revision) -> R,
) -> R {
    let document = state.workspace.document_mut(id).unwrap();
    let revision = document.revision();
    let text = document.text().clone();
    let pane = document.pane_mut(pane_id).unwrap();
    run(panel, pane, &text, revision)
}

fn submit(state: &mut WorkbenchState, id: DocumentId, pane_id: PaneId) -> Revision {
    let document = state.workspace.document_mut(id).unwrap();
    let revision = document.revision();
    let transaction = Transaction::new(vec![BufferEdit::replace(
        BufferOffset::ZERO..BufferOffset::ZERO,
        "🙂 ",
    )]);
    document
        .commit(
            Some(pane_id),
            &transaction,
            Some(revision),
            Timestamp::from_millis(1),
        )
        .unwrap();
    document.revision()
}

#[test]
fn search_finds_cjk_emoji_and_crlf_with_exact_utf8_offsets() {
    let source = "# 标题\r\n\r\n你好，旅程 🙂\r\n第二行 🙂 end\r\n";
    let (_temp, mut state, id, pane_id) = document(source);
    let mut panel = FindPanel::new();
    *panel.query_edit() = TextEdit::new("🙂");
    let range = with_panel(
        &mut state,
        id,
        pane_id,
        &mut panel,
        |panel, pane, text, revision| panel.search(pane, text, revision, BufferOffset::ZERO),
    )
    .unwrap();
    assert_eq!(panel.total(), 2);
    assert_eq!(panel.active(), Some(1));
    let document = state.workspace.document(id).unwrap();
    assert_eq!(document.text().slice(range), "🙂");
    let text = document.text();
    assert_eq!(text.to_string().matches("\r\n").count(), 4);
    assert!(!text.to_string().replace("\r\n", "").contains('\n'));
    for found in document.pane(pane_id).unwrap().find().matches() {
        assert_eq!(text.slice(found.clone()), "🙂");
    }
    assert_eq!(
        document.pane(pane_id).unwrap().find().searched_revision(),
        Some(document.revision())
    );
}

#[test]
fn next_and_previous_wrap_in_document_order() {
    let (_temp, mut state, id, pane_id) = document("a a a");
    let mut panel = FindPanel::new();
    *panel.query_edit() = TextEdit::new("a");
    let first = with_panel(
        &mut state,
        id,
        pane_id,
        &mut panel,
        |panel, pane, text, revision| panel.search(pane, text, revision, BufferOffset::ZERO),
    )
    .unwrap();
    assert_eq!(first, BufferOffset::ZERO..BufferOffset::new(1));
    let second = with_panel(
        &mut state,
        id,
        pane_id,
        &mut panel,
        |panel, pane, text, revision| panel.next(pane, text, revision, first.end),
    )
    .unwrap();
    assert_eq!(second, BufferOffset::new(2)..BufferOffset::new(3));
    let third = with_panel(
        &mut state,
        id,
        pane_id,
        &mut panel,
        |panel, pane, text, revision| panel.next(pane, text, revision, second.end),
    )
    .unwrap();
    assert_eq!(third, BufferOffset::new(4)..BufferOffset::new(5));
    assert_eq!(panel.active(), Some(3));
    let wrapped = with_panel(
        &mut state,
        id,
        pane_id,
        &mut panel,
        |panel, pane, text, revision| panel.next(pane, text, revision, third.end),
    )
    .unwrap();
    assert_eq!(wrapped, first);
    assert_eq!(panel.active(), Some(1));
    let back = with_panel(
        &mut state,
        id,
        pane_id,
        &mut panel,
        |panel, pane, text, revision| panel.previous(pane, text, revision, first.start),
    )
    .unwrap();
    assert_eq!(back, third);
    assert_eq!(panel.active(), Some(3));
}

#[test]
fn stale_matches_are_recomputed_after_an_edit() {
    let (_temp, mut state, id, pane_id) = document("🙂 one");
    let mut panel = FindPanel::new();
    *panel.query_edit() = TextEdit::new("🙂");
    with_panel(
        &mut state,
        id,
        pane_id,
        &mut panel,
        |panel, pane, text, revision| panel.search(pane, text, revision, BufferOffset::ZERO),
    )
    .unwrap();
    assert_eq!(panel.total(), 1);

    let edited = submit(&mut state, id, pane_id);
    let found = with_panel(
        &mut state,
        id,
        pane_id,
        &mut panel,
        |panel, pane, text, revision| {
            assert_eq!(revision, edited);
            panel.next(pane, text, revision, BufferOffset::new(3))
        },
    )
    .unwrap();
    assert_eq!(panel.total(), 2);
    assert_eq!(
        state.workspace.document(id).unwrap().text().slice(found),
        "🙂"
    );
}

#[test]
fn replace_active_commits_through_the_one_rope_and_undoes() {
    let source = "第一行 🙂\r\n第二行 🙂\r\n转折 end\r\n";
    let (_temp, mut state, id, pane_id) = document(source);
    let mut panel = FindPanel::new();
    *panel.query_edit() = TextEdit::new("🙂");
    *panel.replacement_edit() = TextEdit::new("🦀");
    with_panel(
        &mut state,
        id,
        pane_id,
        &mut panel,
        |panel, pane, text, revision| panel.search(pane, text, revision, BufferOffset::ZERO),
    )
    .unwrap();

    let edit = with_panel(
        &mut state,
        id,
        pane_id,
        &mut panel,
        |panel, pane, text, revision| {
            panel.replacement_request(pane, text, revision, ReplaceScope::Active)
        },
    )
    .unwrap();
    assert_eq!(
        edit.revision,
        state.workspace.document(id).unwrap().revision()
    );
    let document = state.workspace.document_mut(id).unwrap();
    document
        .commit_bulk(
            Some(pane_id),
            edit.prepare(document.syntax(), || false).unwrap().unwrap(),
            edit.revision,
        )
        .unwrap();
    let replaced = document.text().to_string();
    assert_eq!(replaced, "第一行 🦀\r\n第二行 🙂\r\n转折 end\r\n");
    assert_eq!(replaced.matches("\r\n").count(), 3);
    assert!(!replaced.replace("\r\n", "").contains('\n'));
    document.undo(Some(pane_id)).unwrap();
    assert_eq!(document.text().to_string(), source);
}

#[test]
fn replace_all_is_one_undo_step() {
    let source = "🙂 and 🙂 and 🙂\r\n";
    let (_temp, mut state, id, pane_id) = document(source);
    let mut panel = FindPanel::new();
    *panel.query_edit() = TextEdit::new("🙂");
    *panel.replacement_edit() = TextEdit::new("旅程");
    with_panel(
        &mut state,
        id,
        pane_id,
        &mut panel,
        |panel, pane, text, revision| panel.search(pane, text, revision, BufferOffset::ZERO),
    )
    .unwrap();
    let edit = with_panel(
        &mut state,
        id,
        pane_id,
        &mut panel,
        |panel, pane, text, revision| {
            panel.replacement_request(pane, text, revision, ReplaceScope::All)
        },
    )
    .unwrap();
    let document = state.workspace.document_mut(id).unwrap();
    document
        .commit_bulk(
            Some(pane_id),
            edit.prepare(document.syntax(), || false).unwrap().unwrap(),
            edit.revision,
        )
        .unwrap();
    assert_eq!(document.text().to_string(), "旅程 and 旅程 and 旅程\r\n");

    let revision = document.revision();
    let text = document.text().clone();
    let found = panel.search(
        document.pane_mut(pane_id).unwrap(),
        &text,
        revision,
        BufferOffset::ZERO,
    );
    assert_eq!(found, None);
    assert_eq!(panel.total(), 0);
    assert_eq!(panel.status_text(), "No results");

    document.undo(Some(pane_id)).unwrap();
    assert_eq!(document.text().to_string(), source);
}

#[test]
fn invalid_regex_reports_error_and_keeps_previous_matches() {
    let (_temp, mut state, id, pane_id) = document("🙂 🙂");
    let mut panel = FindPanel::new();
    *panel.query_edit() = TextEdit::new("🙂");
    with_panel(
        &mut state,
        id,
        pane_id,
        &mut panel,
        |panel, pane, text, revision| panel.search(pane, text, revision, BufferOffset::ZERO),
    )
    .unwrap();
    assert_eq!(panel.total(), 2);

    panel.toggle_regex();
    *panel.query_edit() = TextEdit::new("(");
    let found = with_panel(
        &mut state,
        id,
        pane_id,
        &mut panel,
        |panel, pane, text, revision| panel.search(pane, text, revision, BufferOffset::ZERO),
    );
    assert_eq!(found, None);
    let error = panel.error().unwrap().to_owned();
    assert!(error.contains("invalid search pattern"), "{error}");
    assert_eq!(panel.status_text(), error);
    let document = state.workspace.document(id).unwrap();
    assert_eq!(document.pane(pane_id).unwrap().find().matches().len(), 2);
    assert_eq!(document.text().to_string(), "🙂 🙂");

    *panel.query_edit() = TextEdit::new("🙂");
    let found = with_panel(
        &mut state,
        id,
        pane_id,
        &mut panel,
        |panel, pane, text, revision| panel.search(pane, text, revision, BufferOffset::ZERO),
    );
    assert!(found.is_some());
    assert_eq!(panel.error(), None);
}

#[test]
fn options_toggle_case_whole_word_and_regex() {
    let (_temp, mut state, id, pane_id) = document("cat Cat concatenate\n");
    let mut panel = FindPanel::new();
    *panel.query_edit() = TextEdit::new("cat");
    with_panel(
        &mut state,
        id,
        pane_id,
        &mut panel,
        |panel, pane, text, revision| panel.search(pane, text, revision, BufferOffset::ZERO),
    );
    assert_eq!(panel.total(), 3);

    assert!(panel.toggle_case_sensitive());
    with_panel(
        &mut state,
        id,
        pane_id,
        &mut panel,
        |panel, pane, text, revision| panel.search(pane, text, revision, BufferOffset::ZERO),
    );
    assert_eq!(panel.total(), 2);
    assert!(panel.options().case_sensitive);

    assert!(panel.toggle_whole_word());
    with_panel(
        &mut state,
        id,
        pane_id,
        &mut panel,
        |panel, pane, text, revision| panel.search(pane, text, revision, BufferOffset::ZERO),
    );
    assert_eq!(panel.total(), 1);

    panel.toggle_case_sensitive();
    panel.toggle_whole_word();
    *panel.query_edit() = TextEdit::new("C.t");
    assert!(panel.toggle_regex());
    with_panel(
        &mut state,
        id,
        pane_id,
        &mut panel,
        |panel, pane, text, revision| panel.search(pane, text, revision, BufferOffset::ZERO),
    );
    // Case-insensitive: `cat`, `Cat`, and the `cat` inside `concatenate`.
    assert_eq!(panel.total(), 3);
}

struct FindApp {
    workbench: WorkbenchState,
    panel: FindPanel,
    id: DocumentId,
    pane: PaneId,
    closed: bool,
}

fn search_action(app: &mut FindApp, _tx: &mut Tx) {
    let FindApp {
        workbench,
        panel,
        id,
        pane,
        ..
    } = app;
    let Some(document) = workbench.workspace.document_mut(*id) else {
        return;
    };
    let revision = document.revision();
    let text = document.text().clone();
    let Some(state) = document.pane_mut(*pane) else {
        return;
    };
    let caret = state.selections().primary().start();
    let found = panel.search(state, &text, revision, caret);
    if let Some(range) = found {
        state.set_selections(SelectionSet::single(Selection::new(range.start, range.end)));
    }
}

fn next_action(app: &mut FindApp, _tx: &mut Tx) {
    let FindApp {
        workbench,
        panel,
        id,
        pane,
        ..
    } = app;
    let Some(document) = workbench.workspace.document_mut(*id) else {
        return;
    };
    let revision = document.revision();
    let text = document.text().clone();
    let Some(state) = document.pane_mut(*pane) else {
        return;
    };
    let from = state.selections().primary().end();
    let found = panel.next(state, &text, revision, from);
    if let Some(range) = found {
        state.set_selections(SelectionSet::single(Selection::new(range.start, range.end)));
    }
}

fn previous_action(app: &mut FindApp, _tx: &mut Tx) {
    let FindApp {
        workbench,
        panel,
        id,
        pane,
        ..
    } = app;
    let Some(document) = workbench.workspace.document_mut(*id) else {
        return;
    };
    let revision = document.revision();
    let text = document.text().clone();
    let Some(state) = document.pane_mut(*pane) else {
        return;
    };
    let from = state.selections().primary().start();
    let found = panel.previous(state, &text, revision, from);
    if let Some(range) = found {
        state.set_selections(SelectionSet::single(Selection::new(range.start, range.end)));
    }
}

fn replace_action(app: &mut FindApp, _tx: &mut Tx) {
    let edit = {
        let FindApp {
            workbench,
            panel,
            id,
            pane,
            ..
        } = app;
        let Some(document) = workbench.workspace.document_mut(*id) else {
            return;
        };
        let revision = document.revision();
        let text = document.text().clone();
        document.pane_mut(*pane).and_then(|state| {
            panel.replacement_request(state, &text, revision, ReplaceScope::Active)
        })
    };
    let Some(edit) = edit else {
        return;
    };
    let document = app.workbench.workspace.document_mut(app.id).unwrap();
    if document
        .commit_bulk(
            Some(app.pane),
            edit.prepare(document.syntax(), || false).unwrap().unwrap(),
            edit.revision,
        )
        .is_err()
    {
        return;
    }
    search_action(app, _tx);
}

fn replace_all_action(app: &mut FindApp, _tx: &mut Tx) {
    let edit = {
        let FindApp {
            workbench,
            panel,
            id,
            pane,
            ..
        } = app;
        let Some(document) = workbench.workspace.document_mut(*id) else {
            return;
        };
        let revision = document.revision();
        let text = document.text().clone();
        document
            .pane_mut(*pane)
            .and_then(|state| panel.replacement_request(state, &text, revision, ReplaceScope::All))
    };
    let Some(edit) = edit else {
        return;
    };
    let document = app.workbench.workspace.document_mut(app.id).unwrap();
    if document
        .commit_bulk(
            Some(app.pane),
            edit.prepare(document.syntax(), || false).unwrap().unwrap(),
            edit.revision,
        )
        .is_err()
    {
        return;
    }
    search_action(app, _tx);
}

fn close_action(app: &mut FindApp, _tx: &mut Tx) {
    app.panel.close();
    app.closed = true;
}

fn app_view(app: &FindApp, cx: &mut Cx<FindApp>) -> El {
    let theme = WorkbenchTheme::new(cx.system_dark());
    view(
        &app.panel,
        false,
        theme,
        |app: &mut FindApp| &mut app.panel,
        FindActions::new(
            next_action,
            previous_action,
            replace_action,
            replace_all_action,
            search_action,
            close_action,
        ),
    )
}

fn runtime(source: &str) -> (TempDir, Runtime<FindApp>) {
    let (temp, state, id, pane) = document(source);
    let mut panel = FindPanel::new();
    panel.open();
    let app = FindApp {
        workbench: state,
        panel,
        id,
        pane,
        closed: false,
    };
    let mut runtime = Runtime::new(app, app_view, (640.0, 300.0), Env::new(true, 1.0));
    runtime.frame(0.0);
    (temp, runtime)
}

fn element(runtime: &Runtime<FindApp>, key: &str) -> ElementInfo {
    runtime
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(key) && !element.exiting)
        .unwrap_or_else(|| panic!("missing element {key:?}"))
}

fn selection(runtime: &Runtime<FindApp>) -> Range<BufferOffset> {
    runtime
        .state
        .workbench
        .workspace
        .document(runtime.state.id)
        .unwrap()
        .pane(runtime.state.pane)
        .unwrap()
        .selections()
        .primary()
        .range()
}

#[test]
fn view_renders_native_query_counts_and_status() {
    let (_temp, mut runtime) = runtime("旅程 🙂 和 🙂\r\n");
    assert_eq!(element(&runtime, FIND_PANEL_KEY).role, "search");
    assert_eq!(element(&runtime, QUERY_KEY).role, "textbox");
    assert!(
        !runtime
            .elements()
            .iter()
            .any(|el| el.key.as_deref() == Some(STATUS_KEY))
    );

    runtime.click(QUERY_KEY);
    runtime.frame(1.0 / 60.0);
    assert!(element(&runtime, QUERY_KEY).focused);
    runtime.key(Key::Text("🙂".to_owned()).into());
    runtime.frame(1.0 / 60.0);
    assert_eq!(runtime.state.panel.query(), "🙂");
    assert_eq!(runtime.state.panel.total(), 2);
    assert_eq!(runtime.state.panel.active(), Some(1));
    assert_eq!(
        element(&runtime, STATUS_KEY).text.as_deref(),
        Some("1 of 2")
    );
    assert_eq!(element(&runtime, STATUS_KEY).role, "status");
    let document = runtime
        .state
        .workbench
        .workspace
        .document(runtime.state.id)
        .unwrap();
    assert_eq!(document.text().slice(selection(&runtime)), "🙂");
}

#[test]
fn enter_and_shift_enter_navigate_committed_cjk_query() {
    let (_temp, mut runtime) = runtime("旅程 🙂 和 🙂 结束\r\n");
    runtime.click(QUERY_KEY);
    runtime.key(Key::Text("🙂".to_owned()).into());
    runtime.frame(1.0 / 60.0);
    assert_eq!(runtime.state.panel.active(), Some(1));

    runtime.key(KeyEvent::from(Key::Enter));
    runtime.frame(1.0 / 60.0);
    assert_eq!(runtime.state.panel.active(), Some(2));
    let document = runtime
        .state
        .workbench
        .workspace
        .document(runtime.state.id)
        .unwrap();
    assert_eq!(document.text().slice(selection(&runtime)), "🙂");
    assert_eq!(document.text().to_string().matches("\r\n").count(), 1);

    runtime.key(KeyEvent {
        key: Key::Enter,
        mods: Mods {
            shift: true,
            ..Mods::default()
        },
    });
    runtime.frame(1.0 / 60.0);
    assert_eq!(runtime.state.panel.active(), Some(1));
}

#[test]
fn escape_and_close_button_dismiss_the_panel() {
    let (_temp, mut runtime) = runtime("🙂\r\n");
    runtime.click(QUERY_KEY);
    runtime.frame(1.0 / 60.0);
    runtime.key(KeyEvent::from(Key::Escape));
    runtime.frame(1.0 / 60.0);
    assert!(runtime.state.closed);
    assert!(!runtime.state.panel.is_open());

    runtime.state.panel.open();
    runtime.state.closed = false;
    runtime.click(CLOSE_KEY);
    runtime.frame(1.0 / 60.0);
    assert!(runtime.state.closed);
    assert!(!runtime.state.panel.is_open());
}

#[test]
fn option_toggle_researches_and_replace_buttons_commit() {
    let (_temp, mut runtime) = runtime("cat CAT\r\n");
    runtime.click(QUERY_KEY);
    runtime.key(Key::Text("cat".to_owned()).into());
    runtime.frame(1.0 / 60.0);
    assert_eq!(runtime.state.panel.total(), 2);
    assert_eq!(
        element(&runtime, CASE_KEY).label.as_deref(),
        Some("Match Case, off")
    );

    runtime.click(CASE_KEY);
    runtime.frame(1.0 / 60.0);
    assert!(runtime.state.panel.options().case_sensitive);
    assert_eq!(runtime.state.panel.total(), 1);
    assert_eq!(
        element(&runtime, CASE_KEY).label.as_deref(),
        Some("Match Case, on")
    );

    assert!(
        !runtime
            .elements()
            .iter()
            .any(|e| e.key.as_deref() == Some(REPLACEMENT_KEY))
    );
    runtime.click(REPLACE_TOGGLE_KEY);
    runtime.frame(1.0 / 60.0);
    runtime.frame(1.0 / 60.0);
    assert!(element(&runtime, REPLACEMENT_KEY).focused);
    runtime.click(REPLACE_KEY);
    runtime.frame(1.0 / 60.0);
    let document = runtime
        .state
        .workbench
        .workspace
        .document(runtime.state.id)
        .unwrap();
    assert_eq!(document.text().to_string(), " CAT\r\n");
    assert!(document.text().to_string().matches("\r\n").count() == 1);
}
