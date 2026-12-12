#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use rune::{ElementInfo, Env, Runtime};
use tempfile::TempDir;

use super::*;
use crate::find::FindPanel;
use crate::state::{WindowView, WindowViewMut, WorkbenchState};
use crate::test_support::{TestWorkbench, write_workspace_file};

fn workspace() -> (TempDir, WorkbenchState) {
    TestWorkbench::new().into_state()
}

fn note(temp: &TempDir, contents: &str) {
    write_workspace_file(&temp.path().join("workspace"), "note.md", contents);
}

fn ids(palette: &Palette) -> Vec<CommandId> {
    palette.matches().map(|spec| spec.command).collect()
}

#[test]
fn exact_ids_and_cjk_queries_select_the_expected_commands() {
    let mut palette = Palette::default();
    palette.open();
    assert_eq!(ids(&palette), CommandId::ALL);
    for (query, expected) in [
        ("保存", CommandId::Save),
        ("关闭", CommandId::CloseTab),
        ("editor.projection.live", CommandId::LiveProjection),
        ("Find", CommandId::Find),
    ] {
        *palette.query_edit() = TextEdit::new(query);
        palette.refilter();
        assert_eq!(palette.selected_id(), Some(expected), "query {query:?}");
    }
    *palette.query_edit() = TextEdit::new("  🙂  ");
    palette.refilter();
    assert_eq!(palette.selected_id(), None);
    palette.step(true);
    *palette.query_edit() = TextEdit::new("window");
    palette.refilter();
    assert_eq!(palette.selected_id(), Some(CommandId::NewWindow));
    palette.open();
    palette.step(true);
    assert_eq!(palette.selected_id(), Some(CommandId::NewWindow));
    palette.step(false);
    assert_eq!(palette.selected_id(), Some(CommandId::Save));
    assert_eq!(CommandId::from_id("EDIT.UNDO"), Some(CommandId::Undo));
    assert_eq!(CommandId::from_id("edit.un"), None);
}

#[test]
fn availability_and_dirty_close_use_the_real_session() {
    let (temp, mut state) = TestWorkbench::new()
        .auto_save(pica_settings::AutoSaveMode::Off)
        .into_state();
    note(&temp, "saved");
    let mut tx = Tx::default();
    assert_eq!(
        availability(&state, CommandId::Find),
        Err(NO_DOCUMENT_REASON)
    );
    assert_eq!(execute(&mut state, &mut tx, CommandId::Save), None);
    assert_eq!(state.status(), None);

    let id = state.open_markdown("note.md").unwrap();
    assert_eq!(
        availability(&state, CommandId::Undo),
        Err(NOTHING_TO_UNDO_REASON)
    );
    assert_eq!(
        execute(&mut state, &mut tx, CommandId::Find),
        Some(CommandEffect::Find)
    );
    assert!(state.insert_text("draft "));
    assert_eq!(
        availability(&state, CommandId::Redo),
        Err(NOTHING_TO_REDO_REASON)
    );
    assert_eq!(execute(&mut state, &mut tx, CommandId::Undo), None);
    assert_eq!(state.document_text(id).as_deref(), Some("saved"));
    assert_eq!(execute(&mut state, &mut tx, CommandId::Redo), None);
    assert_eq!(state.document_text(id).as_deref(), Some("draft saved"));

    // A dirty close is refused by the workbench itself: the tab survives,
    // its shared session is intact, and the usual status explains why.
    assert_eq!(
        execute(&mut state, &mut tx, CommandId::CloseTab),
        Some(CommandEffect::CloseTab)
    );
    state.command_effect(CommandEffect::CloseTab, &mut tx);
    assert_eq!(state.tabs().tabs(), &[id]);
    assert!(
        state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .unsaved_prompt
            .is_some()
    );
    crate::workbench_host::resolve_unsaved_prompt(
        &mut state,
        crate::state::MAIN_WINDOW_KEY,
        crate::workbench_host::UnsavedPromptChoice::Cancel,
        &mut tx,
    );
    assert!(
        state
            .status()
            .is_some_and(|status| status.starts_with("save changes before closing: note.md"))
    );
    assert_eq!(
        execute(&mut state, &mut tx, CommandId::LiveProjection),
        None
    );
    assert_eq!(state.projection(), Some(ProjectionPolicy::LiveWysiwyg));
    assert_eq!(
        execute(&mut state, &mut tx, CommandId::SourceProjection),
        None
    );
    assert_eq!(state.projection(), Some(ProjectionPolicy::RawSource));
    assert_eq!(execute(&mut state, &mut tx, CommandId::SelectAll), None);
    assert_eq!(state.selected_text().as_deref(), Some("draft saved"));
    assert_eq!(
        execute(&mut state, &mut tx, CommandId::NewWindow),
        Some(CommandEffect::NewWindow)
    );
    assert_eq!(
        execute(&mut state, &mut tx, CommandId::Quit),
        Some(CommandEffect::Quit)
    );

    assert_eq!(execute(&mut state, &mut tx, CommandId::Save), None);
    // CommandId::Save runs through non-blocking SaveFlow; drain its worker
    // completion via the real poll path before verifying status and close.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while state.windows[crate::state::MAIN_WINDOW_KEY]
        .sub
        .save_flow
        .has_in_flight()
        && std::time::Instant::now() < deadline
    {
        crate::workbench_host::poll_all(&mut state, crate::state::MAIN_WINDOW_KEY, 0.0, &mut tx);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    crate::workbench_host::poll_all(&mut state, crate::state::MAIN_WINDOW_KEY, 0.0, &mut tx);
    assert_eq!(state.status(), Some("Saved note.md"));
    assert_eq!(
        execute(&mut state, &mut tx, CommandId::CloseTab),
        Some(CommandEffect::CloseTab)
    );
    state.command_effect(CommandEffect::CloseTab, &mut tx);
    assert!(state.tabs().is_empty());
    assert!(state.workspace().document(id).is_none());
}

struct Harness {
    workbench: WorkbenchState,
    palette: Palette,
    effects: Vec<CommandEffect>,
}

impl WindowHost for Harness {
    fn view(&self, key: Option<&str>) -> Option<WindowView<'_>> {
        self.workbench.view(key)
    }
    fn find_mut(&mut self, key: &str) -> Option<&mut FindPanel> {
        self.workbench.find_mut(key)
    }
    fn palette_mut(&mut self, _key: &str) -> Option<&mut Palette> {
        Some(&mut self.palette)
    }
    fn search_mut(&mut self, key: &str) -> Option<&mut crate::workspace_search::WorkspaceSearch> {
        self.workbench.search_mut(key)
    }
    fn settings_panel_mut(&mut self, key: &str) -> Option<&mut crate::settings::SettingsPanel> {
        self.workbench.settings_panel_mut(key)
    }
    fn command_effect(&mut self, effect: CommandEffect, _tx: &mut Tx) {
        self.effects.push(effect);
    }
    fn route<R>(
        &mut self,
        key: &str,
        operation: impl FnOnce(&mut WindowViewMut<'_>) -> R,
    ) -> Option<R> {
        self.workbench.route(key, operation)
    }
}

fn harness_view(state: &Harness, cx: &mut Cx<Harness>) -> El {
    let mut root = col().key("harness-root");
    if state.palette.is_open() {
        root = root.child(view(
            &state.workbench,
            &state.palette,
            cx,
            |state| &mut state.palette,
            |state, effect, _tx| state.effects.push(effect),
        ));
    }
    root
}

fn runtime(mut harness: Harness) -> Runtime<Harness> {
    harness.palette.open();
    let mut runtime = Runtime::new(harness, harness_view, (900.0, 650.0), Env::new(true, 1.0));
    runtime.frame(0.0);
    runtime
}

fn live(runtime: &Runtime<Harness>, key: &str) -> Option<ElementInfo> {
    runtime
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(key) && !element.exiting)
}

#[test]
fn runtime_filters_cjk_submits_and_dirty_close_stays_refused() {
    let (temp, mut workbench) = workspace();
    note(&temp, "saved");
    let id = workbench.open_markdown("note.md").unwrap();
    workbench.insert_text("draft ");
    let mut runtime = runtime(Harness {
        workbench,
        palette: Palette::default(),
        effects: Vec::new(),
    });
    runtime.click(QUERY_KEY);
    runtime.key(KeyEvent::from(Key::Text("关闭".to_owned())));
    runtime.frame(1.0 / 60.0);
    assert_eq!(ids(&runtime.state.palette), [CommandId::CloseTab]);
    assert_eq!(
        live(&runtime, &row_key(CommandId::CloseTab)).map(|row| row.role),
        Some("option")
    );
    assert!(live(&runtime, &row_key(CommandId::Save)).is_none());

    runtime.key(KeyEvent::from(Key::Enter));
    runtime.frame(1.0 / 60.0);
    assert!(!runtime.state.palette.is_open());
    assert_eq!(runtime.state.workbench.tabs().tabs(), &[id]);
    assert_eq!(runtime.state.effects, [CommandEffect::CloseTab]);
    runtime.state.effects.clear();

    runtime.state.palette.open();
    runtime.invalidate();
    runtime.frame(1.0 / 60.0);
    runtime.click(QUERY_KEY);
    runtime.key(KeyEvent::from(Key::Escape));
    runtime.frame(1.0 / 60.0);
    assert!(!runtime.state.palette.is_open());
    assert!(live(&runtime, QUERY_KEY).is_none());
}

#[test]
fn runtime_rows_emit_host_effects_and_skip_disabled_commands() {
    let (_temp, workbench) = workspace();
    let mut runtime = runtime(Harness {
        workbench,
        palette: Palette::default(),
        effects: Vec::new(),
    });
    runtime.click(&row_key(CommandId::Undo));
    runtime.frame(1.0 / 60.0);
    assert!(runtime.state.palette.is_open());
    assert!(runtime.state.effects.is_empty());

    runtime.state.palette.open();
    *runtime.state.palette.query_edit() = TextEdit::new("new window");
    runtime.state.palette.refilter();
    runtime.invalidate();
    runtime.frame(1.0 / 60.0);
    runtime.click(QUERY_KEY);
    runtime.key(KeyEvent::from(Key::Enter));
    runtime.frame(1.0 / 60.0);
    assert!(!runtime.state.palette.is_open());
    assert_eq!(runtime.state.effects, [CommandEffect::NewWindow]);
    assert!(runtime.state.workbench.tabs().is_empty());
}

#[test]
fn markdown_formatting_and_insert_commands_search_and_execute_end_to_end() {
    let (temp, mut state) = workspace();
    note(&temp, "hello world");
    let id = state.open_markdown("note.md").unwrap();
    let mut tx = Tx::default();

    // Bilingual EN + CJK palette search discovers new commands.
    let mut palette = Palette::default();
    for (query, expected) in [
        ("插入表格", CommandId::InsertTable),
        ("insert table", CommandId::InsertTable),
        ("二级标题", CommandId::SetHeading2),
        ("任务列表", CommandId::ToggleTaskList),
        ("引用块", CommandId::ToggleBlockquote),
        ("切换代码块语言", CommandId::SetCodeBlockLanguage),
    ] {
        palette.open();
        *palette.query_edit() = TextEdit::new(query);
        palette.refilter();
        assert_eq!(
            palette.selected_id(),
            Some(expected),
            "query {query:?} should select {expected:?}"
        );
    }

    // Execute Heading 2, Paragraph, Task List, Task Toggle, and Insert Table end-to-end.
    assert_eq!(execute(&mut state, &mut tx, CommandId::SetHeading2), None);
    assert_eq!(state.document_text(id).as_deref(), Some("## hello world"));

    assert_eq!(execute(&mut state, &mut tx, CommandId::SetParagraph), None);
    assert_eq!(state.document_text(id).as_deref(), Some("hello world"));

    assert_eq!(
        execute(&mut state, &mut tx, CommandId::ToggleTaskList),
        None
    );
    assert_eq!(
        state.document_text(id).as_deref(),
        Some("- [ ] hello world")
    );

    assert_eq!(
        execute(&mut state, &mut tx, CommandId::ToggleTaskCheckbox),
        None
    );
    assert_eq!(
        state.document_text(id).as_deref(),
        Some("- [x] hello world")
    );

    assert_eq!(execute(&mut state, &mut tx, CommandId::InsertTable), None);
    let after_table = state.document_text(id).unwrap();
    assert!(after_table.contains("| --- | --- | --- |"));

    assert_eq!(
        execute(&mut state, &mut tx, CommandId::SetCodeBlockLanguage),
        Some(CommandEffect::OpenCodeLanguagePicker)
    );

    // Read-only mode blocks mutating Markdown formatting commands cleanly.
    assert_eq!(
        execute(&mut state, &mut tx, CommandId::ReadingProjection),
        None
    );
    assert_eq!(
        availability(&state, CommandId::InsertTable),
        Err(READ_ONLY_REASON)
    );
    assert_eq!(
        availability(&state, CommandId::SetHeading1),
        Err(READ_ONLY_REASON)
    );
}
