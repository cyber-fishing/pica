//! Headless runtime and projection tests for `crate::view`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[allow(unused_imports)]
use super::{blocks::*, chrome_tabs::*, document::*, launcher::*, leaves::*, *};

use rune::{ElementInfo, Env, Key, KeyEvent, Mods, Runtime};
use std::fs;
use tempfile::TempDir;

use crate::state::WorkbenchState;

fn workspace() -> (TempDir, WorkbenchState) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("workspace");
    fs::create_dir(&root).unwrap();
    let state = WorkbenchState::open_for_tests(&root).unwrap();
    (temp, state)
}

fn write(temp: &TempDir, relative: &str, contents: &str) {
    let path = temp.path().join("workspace").join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, contents).unwrap();
}

fn runtime(state: WorkbenchState) -> Runtime<WorkbenchState> {
    let mut runtime = Runtime::new(state, view, (900.0, 650.0), Env::new(true, 1.0));
    runtime.frame(0.0);
    runtime
}

fn element(runtime: &Runtime<WorkbenchState>, key: &str) -> ElementInfo {
    runtime
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("missing element {key:?}"))
}

fn has_key(runtime: &Runtime<WorkbenchState>, key: &str) -> bool {
    runtime
        .elements()
        .iter()
        .any(|element| element.key.as_deref() == Some(key))
}

#[test]
fn empty_workspace_invites_writing() {
    let (_temp, state) = workspace();
    let runtime = runtime(state);
    assert!(
        !has_key(&runtime, "app-header"),
        "titlebar should not display redundant brand text"
    );
    assert!(has_key(&runtime, crate::window::TITLEBAR_SIDEBAR_KEY));
    assert_eq!(
        element(&runtime, "empty-title").text.as_deref(),
        Some("A clear page, when you’re ready")
    );
    assert_eq!(
        element(&runtime, "empty-message").text.as_deref(),
        Some("Open a Markdown document from the workspace to start writing.")
    );
}

#[test]
fn semantic_tabs_switch_and_close_with_pointer_events_preserving_unicode() {
    let (temp, mut state) = workspace();
    write(&temp, "第一篇.md", "# 第一篇\r\n\r\n你好，Rune！🦀🙂\r\n");
    write(
        &temp,
        "nested/second.markdown",
        "# Second\n\nNested 中文 🙂\n",
    );
    let first = state.open_markdown("第一篇.md").unwrap();
    let second = state.open_markdown("nested/second.markdown").unwrap();
    let mut runtime = runtime(state);
    assert_eq!(element(&runtime, &tab_key(second)).role, "tab");
    assert_eq!(
        element(&runtime, &close_key(second)).label.as_deref(),
        Some("Close nested/second.markdown")
    );
    assert!(has_key(&runtime, &block_key(second, 0)));
    assert!(element(&runtime, EDITOR_KEY).focusable);

    runtime.click(&tab_key(first));
    assert_eq!(runtime.state.active_document(), Some(first));
    assert!(element(&runtime, EDITOR_KEY).focused);
    assert!(has_key(&runtime, &block_key(first, 0)));
    let removed = block_key(second, 0);
    assert!(runtime.find(&removed).is_none());
    assert!(
        runtime
            .elements()
            .iter()
            .filter(|element| element.key.as_deref() == Some(removed.as_str()))
            .all(|element| element.exiting && element.inert)
    );
    runtime.settle_all();
    runtime.frame(1.0 / 60.0);
    assert!(!has_key(&runtime, &removed));

    runtime.click(&close_key(first));
    assert_eq!(runtime.state.active_document(), Some(second));
    runtime.settle_all();
    runtime.frame(1.0 / 60.0);
    assert!(!has_key(&runtime, &tab_key(first)));
    assert_eq!(
        runtime.state.document_text(second).as_deref(),
        Some("# Second\n\nNested 中文 🙂\n")
    );
    runtime.click(&close_key(second));
    assert_eq!(runtime.state.active_document(), None);
    assert_eq!(
        element(&runtime, "empty-title").text.as_deref(),
        Some("A clear page, when you’re ready")
    );
}

#[test]
fn dirty_close_keeps_tab_and_surfaces_save_direction() {
    let (temp, mut state) = workspace();
    // Ask about unsaved tabs rather than silently autosaving before prompt.
    state
        .windows
        .get_mut(crate::state::MAIN_WINDOW_KEY)
        .unwrap()
        .settings_panel
        .set_auto_save_mode(pica_settings::AutoSaveMode::Off);
    assert!(
        state
            .windows
            .get_mut(crate::state::MAIN_WINDOW_KEY)
            .unwrap()
            .settings_panel
            .save()
    );
    write(&temp, "draft.md", "draft");
    let id = state.open_markdown("draft.md").unwrap();
    state.insert_text("edited");
    let mut runtime = runtime(state);
    runtime.click(&close_key(id));
    assert_eq!(runtime.state.active_document(), Some(id));
    assert_eq!(
        element(&runtime, "status-message").text.as_deref(),
        Some("save changes before closing: draft.md")
    );
    assert_eq!(element(&runtime, "document-status").role, "status");
    assert!(
        runtime.state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .unsaved_prompt
            .is_some(),
        "dirty tab close must open the Save / Don't Save / Cancel prompt"
    );
}

#[test]
fn command_palette_shortcut_filters_and_executes_in_the_originating_window() {
    let (temp, mut state) = workspace();
    write(&temp, "note.md", "first 中文🙂");
    let id = state.open_markdown("note.md").unwrap();
    let mut runtime =
        crate::window::app(state).headless_runtime((900.0, 650.0), Env::new(true, 1.0));
    runtime.frame(0.0);
    runtime.key(KeyEvent {
        key: Key::Command('p'),
        mods: Mods {
            cmd: true,
            ctrl: !cfg!(any(target_os = "macos", target_os = "ios")),
            shift: true,
            ..Mods::default()
        },
    });
    runtime.frame(1.0 / 60.0);
    assert!(has_key(&runtime, crate::commands::PALETTE_KEY));
    assert!(element(&runtime, crate::commands::QUERY_KEY).focused);

    runtime.key(Key::Text("实时".to_owned()).into());
    runtime.frame(1.0 / 60.0);
    runtime.key(KeyEvent::from(Key::Enter));
    runtime.settle_all();
    runtime.frame(1.0 / 60.0);
    assert_eq!(
        runtime.state.projection(),
        Some(ProjectionPolicy::LiveWysiwyg)
    );
    assert_eq!(
        runtime.state.document_text(id).as_deref(),
        Some("first 中文🙂")
    );
}

#[test]
fn palette_quit_command_checks_shared_dirty_windows_before_quitting() {
    let (temp, mut state) = workspace();
    state
        .windows
        .get_mut(crate::state::MAIN_WINDOW_KEY)
        .unwrap()
        .settings_panel
        .set_auto_save_mode(pica_settings::AutoSaveMode::Off);
    assert!(
        state
            .windows
            .get_mut(crate::state::MAIN_WINDOW_KEY)
            .unwrap()
            .settings_panel
            .save()
    );
    write(&temp, "note.md", "before");
    state.open_markdown("note.md").unwrap();
    state.insert_text("draft ");
    let mut runtime =
        crate::window::app(state).headless_runtime((900.0, 650.0), Env::new(true, 1.0));
    runtime.frame(0.0);
    runtime.click(crate::window::COMMANDS_KEY);
    runtime.frame(1.0 / 60.0);
    runtime.key(Key::Text("退出".to_owned()).into());
    runtime.frame(1.0 / 60.0);
    runtime.click(&crate::commands::row_key(crate::commands::CommandId::Quit));
    runtime.settle_all();
    runtime.frame(1.0 / 60.0);
    assert!(!runtime.quitted());
    assert!(runtime.state.is_dirty());
    // A refused quit surfaces through the window's close notice and opens the
    // Save / Don't Save / Cancel modal.
    assert_eq!(
        element(&runtime, "status-message").text.as_deref(),
        Some("Save unsaved changes in note.md before closing this window."),
        "quit command did not preserve the dirty-close notice; palette state: {:#?}",
        runtime
            .elements()
            .into_iter()
            .map(|element| element.key)
            .collect::<Vec<_>>()
    );
    assert_eq!(
        runtime.shell_request, None,
        "a refused quit must not issue a quit request"
    );
    assert!(has_key(&runtime, "unsaved-prompt-cancel"));
    runtime.click("unsaved-prompt-cancel");
    runtime.frame(1.0 / 60.0);

    runtime.state.save_active().unwrap();
    runtime.click(crate::window::COMMANDS_KEY);
    runtime.frame(1.0 / 60.0);
    runtime.key(Key::Text("退出".to_owned()).into());
    runtime.frame(1.0 / 60.0);
    runtime.click(&crate::commands::row_key(crate::commands::CommandId::Quit));
    runtime.settle_all();
    runtime.frame(1.0 / 60.0);
    // `Tx::quit` leaves a pending quit request for the native driver to
    // consume; the headless runtime exposes it rather than completing the
    // quit itself.
    assert_eq!(runtime.shell_request, Some(rune::el::Shell::Quit));
}

#[test]
fn live_projection_control_uses_the_pica_projection() {
    let (temp, mut state) = workspace();
    write(&temp, "live.md", "before *强调🙂* after");
    state.open_markdown("live.md").unwrap();
    let mut runtime = runtime(state);
    assert_eq!(
        runtime.state.projection(),
        Some(ProjectionPolicy::RawSource)
    );
    runtime.click("projection-live");
    assert_eq!(
        runtime.state.projection(),
        Some(ProjectionPolicy::LiveWysiwyg)
    );
    assert_eq!(
        element(&runtime, "projection-live").label.as_deref(),
        Some("Live preview, selected")
    );
    assert!(has_key(&runtime, EDITOR_CARET));
}

/// Drives frames until `probe` holds or the deadline passes. Background
/// search/outline workers report through each frame's poll.
fn wait_for(
    runtime: &mut Runtime<WorkbenchState>,
    probe: impl Fn(&Runtime<WorkbenchState>) -> bool,
) -> bool {
    for _ in 0..1000 {
        runtime.frame(1.0 / 60.0);
        if probe(runtime) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    false
}

fn wait_for_window(
    runtime: &mut Runtime<WorkbenchState>,
    key: &str,
    probe: impl Fn(&Runtime<WorkbenchState>, &str) -> bool,
) -> bool {
    for _ in 0..1000 {
        let done = runtime
            .with_window(key, |window| {
                window.frame(1.0 / 60.0);
                probe(window, key)
            })
            .unwrap_or(false);
        if done {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    false
}

#[test]
fn palette_workspace_search_opens_the_panel_and_results_jump_to_the_hit() {
    let (temp, mut state) = workspace();
    write(&temp, "第一篇.md", "# 第一篇\r\n\r\n你好 RUNE🙂\r\n");
    write(
        &temp,
        "nested/second.md",
        "# Second\r\n\r\nRUNE elsewhere\r\n",
    );
    let first = state.open_markdown("第一篇.md").unwrap();
    let mut runtime =
        crate::window::app(state).headless_runtime((900.0, 650.0), Env::new(true, 1.0));
    runtime.frame(0.0);
    runtime.click(crate::window::COMMANDS_KEY);
    runtime.frame(1.0 / 60.0);
    runtime.key(Key::Text("workspace".to_owned()).into());
    runtime.frame(1.0 / 60.0);
    runtime.key(KeyEvent::from(Key::Enter));
    runtime.settle_all();
    runtime.frame(1.0 / 60.0);
    // The palette command opened this window's search section and focused
    // its native query field.
    assert!(runtime.state.windows[crate::state::MAIN_WINDOW_KEY].search_open);
    assert!(has_key(&runtime, crate::workspace_search::SEARCH_KEY));
    assert!(element(&runtime, crate::workspace_search::SEARCH_FIELD_KEY).focused);

    // Typing schedules a worker; its result publishes through the poll.
    runtime.key(Key::Text("RUNE".to_owned()).into());
    let ready = wait_for(&mut runtime, |runtime| {
        element(runtime, crate::workspace_search::SEARCH_STATUS_KEY)
            .text
            .as_deref()
            == Some("2 matches in 2 files")
    });
    assert!(ready, "search results did not publish");

    // Activating a hit opens its document at the captured UTF-8 range.
    let hit_key = runtime
        .elements()
        .into_iter()
        .filter_map(|element| element.key)
        .find(|key| key.starts_with("search-hit-"))
        .expect("a rendered search hit");
    runtime.click(&hit_key);
    runtime.frame(1.0 / 60.0);
    let active = runtime.state.active_document().unwrap();
    assert_ne!(active, first);
    assert_eq!(
        runtime
            .state
            .document_path(active)
            .map(pica_workspace::WorkspacePath::as_str),
        Some("nested/second.md")
    );
    assert_eq!(runtime.state.selected_text().as_deref(), Some("RUNE"));
    assert!(element(&runtime, EDITOR_KEY).focused);
}

#[test]
fn outline_tracks_the_active_document_and_jumps_to_heading_targets() {
    let (temp, mut state) = workspace();
    write(
        &temp,
        "outline.md",
        "# 标题 🙂\r\n\r\n## 计划\r\n\r\n正文\r\n",
    );
    let id = state.open_markdown("outline.md").unwrap();
    let mut runtime =
        crate::window::app(state).headless_runtime((900.0, 650.0), Env::new(true, 1.0));
    runtime.frame(0.0);
    // The poll schedules the outline worker; entries render once it
    // publishes on a later frame.
    let ready = wait_for(&mut runtime, |runtime| {
        has_key(runtime, &crate::workspace_search::outline_entry_key(0))
    });
    assert!(ready, "outline entries did not publish");
    assert_eq!(
        element(&runtime, crate::workspace_search::OUTLINE_COUNT_KEY)
            .text
            .as_deref(),
        Some("2")
    );

    runtime.click(&crate::workspace_search::outline_entry_key(1));
    runtime.frame(1.0 / 60.0);
    let (_, pane) = runtime.state.document_and_pane(id).unwrap();
    let selection = pane.selections().primary();
    assert!(selection.is_empty());
    let text = runtime.state.document_text(id).unwrap();
    assert!(
        text.get(selection.head.get()..)
            .is_some_and(|rest| rest.starts_with("计划")),
        "the caret lands at the second heading's title start"
    );
    assert!(element(&runtime, EDITOR_KEY).focused);
}

#[test]
fn escape_closes_workspace_search_and_returns_focus_to_the_editor() {
    let (temp, mut state) = workspace();
    write(&temp, "note.md", "alpha RUNE\n");
    state.open_markdown("note.md").unwrap();
    let mut runtime =
        crate::window::app(state).headless_runtime((900.0, 650.0), Env::new(true, 1.0));
    runtime.frame(0.0);
    runtime.click(crate::window::COMMANDS_KEY);
    runtime.frame(1.0 / 60.0);
    runtime.key(Key::Text("workspace".to_owned()).into());
    runtime.frame(1.0 / 60.0);
    runtime.key(KeyEvent::from(Key::Enter));
    runtime.settle_all();
    runtime.frame(1.0 / 60.0);
    assert!(element(&runtime, crate::workspace_search::SEARCH_FIELD_KEY).focused);

    runtime.key(KeyEvent::from(Key::Escape));
    runtime.frame(1.0 / 60.0);
    assert!(!runtime.state.windows[crate::state::MAIN_WINDOW_KEY].search_open);
    assert!(element(&runtime, EDITOR_KEY).focused);
    runtime.settle_all();
    runtime.frame(1.0 / 60.0);
    assert!(!has_key(&runtime, crate::workspace_search::SEARCH_KEY));
}

#[test]
fn workspace_search_runs_per_window_over_the_shared_workspace() {
    let (temp, mut state) = workspace();
    write(&temp, "第一篇.md", "# 第一篇\r\n\r\n你好 RUNE🙂\r\n");
    write(&temp, "second.md", "second\r\n");
    let first = state.open_markdown("第一篇.md").unwrap();
    let mut runtime =
        crate::window::app(state).headless_runtime((900.0, 650.0), Env::new(true, 1.0));
    runtime.frame(0.0);
    runtime.click(crate::window::NEW_WINDOW_KEY);
    runtime.frame(1.0 / 60.0);
    let key = "workspace-1".to_owned();
    runtime.with_window(&key, |window| {
        window.click(crate::window::COMMANDS_KEY);
        window.frame(1.0 / 60.0);
        window.key(Key::Text("workspace".to_owned()).into());
        window.frame(1.0 / 60.0);
        window.key(KeyEvent::from(Key::Enter));
        window.frame(1.0 / 60.0);
        assert!(window.state.view(Some(&key)).unwrap().window.search_open);
        window.key(Key::Text("RUNE".to_owned()).into());
    });
    // Only the secondary window's search panel opened.
    assert!(!runtime.state.windows[crate::state::MAIN_WINDOW_KEY].search_open);

    // The secondary window's worker publishes through its own poll.
    let ready = wait_for_window(&mut runtime, &key, |window, key| {
        window
            .state
            .view(Some(key))
            .unwrap()
            .window
            .search_host
            .search()
            .phase()
            == &crate::workspace_search::SearchPhase::Ready { hits: 1, files: 1 }
    });
    assert!(ready, "the secondary window's search did not publish");
    // The main window's search stayed idle and its tab stayed active.
    assert_eq!(
        runtime.state.windows[crate::state::MAIN_WINDOW_KEY]
            .search_host
            .search()
            .phase(),
        &crate::workspace_search::SearchPhase::Idle
    );
    assert_eq!(runtime.state.active_document(), Some(first));
}

/// Opens the settings page through the palette's `Settings` command.
fn open_settings(runtime: &mut Runtime<WorkbenchState>) {
    runtime.click(crate::window::COMMANDS_KEY);
    runtime.frame(1.0 / 60.0);
    runtime.key(Key::Text("settings".to_owned()).into());
    runtime.frame(1.0 / 60.0);
    runtime.key(KeyEvent::from(Key::Enter));
    runtime.settle_all();
    runtime.frame(1.0 / 60.0);
}

/// Runs queued handlers, then lets colour and layout springs settle so
/// assertions see the presented end state instead of a transition frame.
fn settle(runtime: &mut Runtime<WorkbenchState>) {
    runtime.frame(1.0 / 60.0);
    runtime.settle_all();
    runtime.frame(1.0 / 60.0);
}

#[test]
fn palette_settings_opens_the_page_and_escape_closes_it() {
    let (temp, mut state) = workspace();
    write(&temp, "note.md", "# Note\n\nbody\n");
    let id = state.open_markdown("note.md").unwrap();
    let mut runtime =
        crate::window::app(state).headless_runtime((900.0, 650.0), Env::new(false, 1.0));
    runtime.frame(0.0);
    open_settings(&mut runtime);
    // The page replaces the document in the window's content area.
    assert!(
        runtime.state.windows[crate::state::MAIN_WINDOW_KEY]
            .settings_panel
            .is_open()
    );
    assert!(has_key(&runtime, crate::settings::PANEL_KEY));
    assert!(runtime.find(&block_key(id, 0)).is_none());

    // Focus a control inside the page; Escape still arrives through the
    // preview walk and returns focus to the editor.
    runtime.click(crate::settings::THEME_DARK_KEY);
    settle(&mut runtime);
    assert!(element(&runtime, crate::settings::THEME_DARK_KEY).focused);
    runtime.key(KeyEvent::from(Key::Escape));
    runtime.frame(1.0 / 60.0);
    assert!(
        !runtime.state.windows[crate::state::MAIN_WINDOW_KEY]
            .settings_panel
            .is_open()
    );
    assert!(element(&runtime, EDITOR_KEY).focused);
    settle(&mut runtime);
    assert!(!has_key(&runtime, crate::settings::PANEL_KEY));
    // The document came back. Closing the page is not Cancel: the Dark
    // preview stays applied until Cancel or window close releases it.
    assert!(has_key(&runtime, &block_key(id, 0)));
    assert_eq!(
        element(&runtime, "workbench").fill,
        crate::theme::WorkbenchTheme::new(true).canvas
    );
}

#[test]
fn settings_preview_repaints_every_surface_and_save_persists() {
    let (temp, root) = {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir(&root).unwrap();
        (temp, root)
    };
    write(&temp, "note.md", "# Note\n\nbody\n");
    let settings_path = temp.path().join("settings.json");
    let session = crate::settings::session_at(&settings_path);
    let mut state = WorkbenchState::open_with_settings_for_tests(&root, session).unwrap();
    state.open_markdown("note.md").unwrap();
    let mut runtime =
        crate::window::app(state).headless_runtime((900.0, 650.0), Env::new(false, 1.0));
    runtime.frame(0.0);
    open_settings(&mut runtime);
    assert_eq!(
        element(&runtime, "workbench").fill,
        crate::theme::WorkbenchTheme::new(false).canvas
    );

    // Preview Dark: every surface repaints immediately, nothing persists.
    runtime.click(crate::settings::THEME_DARK_KEY);
    settle(&mut runtime);
    assert_eq!(
        element(&runtime, "workbench").fill,
        crate::theme::WorkbenchTheme::new(true).canvas
    );
    assert_eq!(
        element(&runtime, crate::settings::PANEL_KEY).fill,
        crate::theme::WorkbenchTheme::new(true).canvas
    );
    assert!(
        !settings_path.exists(),
        "a preview never writes the settings file"
    );

    // Cancel releases the preview and repaints light again.
    runtime.click(crate::settings::CANCEL_KEY);
    settle(&mut runtime);
    assert_eq!(
        element(&runtime, "workbench").fill,
        crate::theme::WorkbenchTheme::new(false).canvas
    );

    // Preview Dark again and Save: the file now holds the choice and the
    // page stays dark from the committed value.
    runtime.click(crate::settings::THEME_DARK_KEY);
    settle(&mut runtime);
    runtime.click(crate::settings::SAVE_KEY);
    settle(&mut runtime);
    assert_eq!(
        element(&runtime, "workbench").fill,
        crate::theme::WorkbenchTheme::new(true).canvas
    );
    let reloaded = crate::settings::session_at(&settings_path);
    let committed = reloaded.borrow().settings().clone();
    assert_eq!(
        committed.appearance.theme,
        pica_settings::ThemeSetting::Dark
    );
}

#[test]
fn settings_preview_is_shared_and_noted_in_the_other_window() {
    let (temp, mut state) = workspace();
    write(&temp, "note.md", "# Note\n\nbody\n");
    state.open_markdown("note.md").unwrap();
    let mut runtime =
        crate::window::app(state).headless_runtime((900.0, 650.0), Env::new(false, 1.0));
    runtime.frame(0.0);
    // The main window previews Dark.
    open_settings(&mut runtime);
    runtime.click(crate::settings::THEME_DARK_KEY);
    runtime.frame(1.0 / 60.0);

    // The second window sees the same applied preview and explains its
    // owner instead of offering it as its own draft.
    runtime.click(crate::window::NEW_WINDOW_KEY);
    runtime.frame(1.0 / 60.0);
    let key = "workspace-1".to_owned();
    runtime.with_window(&key, |window| {
        window.click(crate::window::COMMANDS_KEY);
        window.frame(1.0 / 60.0);
        window.key(Key::Text("settings".to_owned()).into());
        window.frame(1.0 / 60.0);
        window.key(KeyEvent::from(Key::Enter));
        window.settle_all();
        window.frame(1.0 / 60.0);
        let panel = window
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(crate::settings::PANEL_KEY))
            .expect("settings page mounted in the second window");
        assert_eq!(panel.fill, crate::theme::WorkbenchTheme::new(true).canvas);
        let note = window
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(crate::settings::PREVIEW_NOTE_KEY))
            .expect("preview note shown while another window owns the preview");
        assert_eq!(
            note.text.as_deref(),
            Some("Another window is previewing unsaved settings. Save here to replace it.")
        );
    });

    // Releasing the owner's preview (the window-drop path uses the same
    // cancel) repaints the second window's page without any save. The
    // state is shared, so this mutates it in place.
    runtime
        .state
        .windows
        .get_mut(crate::state::MAIN_WINDOW_KEY)
        .expect("main window state exists")
        .settings_panel
        .reload();
    let mut light = false;
    runtime.with_window(&key, |window| {
        window.frame(1.0 / 60.0);
        window.settle_all();
        window.frame(1.0 / 60.0);
        light = window.elements().into_iter().any(|element| {
            element.key.as_deref() == Some(crate::settings::PANEL_KEY)
                && element.fill == crate::theme::WorkbenchTheme::new(false).canvas
        });
    });
    assert!(light, "releasing the owner's preview repaints the page");
}

#[test]
fn titlebar_clears_macos_traffic_lights_and_collapses_in_fullscreen() {
    let (_temp, state) = workspace();
    let mut runtime = runtime(state);
    let mut mac_insets = rune::ChromeInsets::default();
    mac_insets.height = crate::window::TITLEBAR_HEIGHT;
    mac_insets.leading = 78.0;
    runtime.set_chrome_insets(mac_insets);
    runtime.frame(1.0 / 60.0);
    runtime.settle_all();
    runtime.frame(1.0 / 60.0);
    let windowed_x = element(&runtime, crate::window::TITLEBAR_SIDEBAR_KEY).rect[0];
    assert!(
        windowed_x >= 78.0,
        "sidebar toggle must clear macOS traffic-light inset (got x={windowed_x})"
    );

    runtime.set_chrome_insets(rune::ChromeInsets::default());
    runtime.frame(1.0 / 60.0);
    runtime.settle_all();
    runtime.frame(1.0 / 60.0);
    let fullscreen_x = element(&runtime, crate::window::TITLEBAR_SIDEBAR_KEY).rect[0];
    assert!(
        fullscreen_x < 24.0,
        "sidebar toggle returns to leading edge when traffic lights hide in fullscreen (got x={fullscreen_x})"
    );
}

#[test]
fn titlebar_keeps_full_height_when_macos_fullscreen_top_inset_reveals() {
    let (temp, mut state) = workspace();
    write(&temp, "note.md", "# Note\n");
    state.open_markdown("note.md").unwrap();
    let mut runtime = runtime(state);

    let mut fs_revealed = rune::ChromeInsets::default();
    fs_revealed.height = crate::window::TITLEBAR_HEIGHT;
    fs_revealed.top = 28.0;
    runtime.set_chrome_insets(fs_revealed);
    runtime.frame(1.0 / 60.0);
    runtime.settle_all();
    runtime.frame(1.0 / 60.0);

    let bar = element(&runtime, "workspace-titlebar").rect;
    let expected_h = crate::window::TITLEBAR_HEIGHT + 28.0;
    assert!(
        (bar[3] - expected_h).abs() <= 0.5,
        "fullscreen titlebar band must expand to base + top inset ({expected_h}), got {bar:?}"
    );
    for key in [
        crate::window::TITLEBAR_SIDEBAR_KEY,
        crate::window::COMMANDS_KEY,
    ] {
        let r = element(&runtime, key).rect;
        assert!(
            r[1] >= 28.0 && r[3] >= 24.0 && r[1] + r[3] <= bar[1] + bar[3] + 0.5,
            "titlebar control {key} must stay unclipped below 28pt detached fullscreen bar, got {r:?} inside {bar:?}"
        );
    }

    // Collapsing the detached macOS fullscreen bar restores the 40pt height cleanly.
    let mut fs_hidden = rune::ChromeInsets::default();
    fs_hidden.height = crate::window::TITLEBAR_HEIGHT;
    runtime.set_chrome_insets(fs_hidden);
    runtime.frame(1.0 / 60.0);
    runtime.settle_all();
    runtime.frame(1.0 / 60.0);
    let collapsed = element(&runtime, "workspace-titlebar").rect;
    assert!(
        (collapsed[3] - crate::window::TITLEBAR_HEIGHT).abs() <= 0.5,
        "titlebar returns to 40pt once fullscreen top inset hides, got {collapsed:?}"
    );
}

#[test]
fn caret_blink_and_movement_never_jitter_text_layout() {
    let (temp, mut state) = workspace();
    write(
        &temp,
        "jitter.md",
        "第一段包含中文和 English 混合排版内容，用于验证光标闪烁与移动不会引起文字抖动。\n\n第二段位置必须完全稳定。\n",
    );
    state.open_markdown("jitter.md").unwrap();
    let mut runtime = runtime(state);
    runtime.frame(1.0 / 60.0);
    runtime.settle_all();
    runtime.frame(1.0 / 60.0);

    let leaves: Vec<(String, [f32; 4])> = runtime
        .elements()
        .into_iter()
        .filter_map(|el| {
            let key = el.key?;
            key.starts_with("leaf-").then_some((key, el.rect))
        })
        .collect();
    assert!(
        leaves.len() >= 2,
        "expected two paragraph leaves, got {leaves:?}"
    );
    let (first_leaf_key, first_rect_on) = leaves[0].clone();
    let (second_leaf_key, second_rect_on) = leaves[1].clone();
    let caret_on = element(&runtime, EDITOR_CARET);
    assert_eq!(caret_on.rect[2], 2.0, "caret bar keeps 2 pt width");
    assert!(caret_on.rect[3] >= 16.0, "caret bar has visible height");
    assert_ne!(
        caret_on.fill,
        Color::TRANSPARENT,
        "caret visible on blink-on"
    );

    // Toggle blink off: leaf geometry, sibling y-position, and caret box must stay identical.
    runtime
        .state
        .windows
        .get_mut(crate::state::MAIN_WINDOW_KEY)
        .unwrap()
        .caret_blink_visible = false;
    runtime.invalidate();
    runtime.settle_all();
    runtime.frame(1.0 / 60.0);
    assert_eq!(
        element(&runtime, &first_leaf_key).rect,
        first_rect_on,
        "blinking caret off must not shift first leaf bounds"
    );
    assert_eq!(
        element(&runtime, &second_leaf_key).rect,
        second_rect_on,
        "blinking caret off must not shift following paragraph"
    );
    let caret_off = element(&runtime, EDITOR_CARET);
    assert_eq!(
        caret_off.rect, caret_on.rect,
        "caret geometry remains anchored during blink-off"
    );
    if !rune::is_headless() {
        assert_eq!(
            caret_off.fill,
            Color::TRANSPARENT,
            "blink-off hides caret via transparent fill rather than unmounting"
        );
    }

    // Move caret into the middle of the paragraph and also test unfocused (no caret):
    // line height and sibling paragraph position must remain bit-for-bit identical.
    let main = runtime
        .state
        .windows
        .get_mut(crate::state::MAIN_WINDOW_KEY)
        .unwrap();
    main.caret_blink_visible = true;
    runtime.click(EDITOR_KEY);
    runtime.key(KeyEvent::from(Key::Right));
    runtime.key(KeyEvent::from(Key::Right));
    runtime.key(KeyEvent::from(Key::Right));
    runtime.frame(1.0 / 60.0);
    let caret_moved = element(&runtime, EDITOR_CARET);
    assert!(
        caret_moved.rect[0] > caret_on.rect[0],
        "caret advances horizontally across glyphs"
    );
    assert_eq!(
        element(&runtime, &first_leaf_key).rect,
        first_rect_on,
        "moving caret inside paragraph must not alter paragraph height or width"
    );
    assert_eq!(
        element(&runtime, &second_leaf_key).rect,
        second_rect_on,
        "moving caret inside paragraph must not shift following paragraph"
    );

    // Unfocus editor (removes caret inline slot completely): paragraph height & sibling y
    // still stay identical because zero-width TextCenter slot never inflated line metrics.
    runtime
        .state
        .windows
        .get_mut(crate::state::MAIN_WINDOW_KEY)
        .unwrap()
        .editor_focused = false;
    runtime.invalidate();
    runtime.settle_all();
    runtime.frame(1.0 / 60.0);
    assert!(
        runtime.find(EDITOR_CARET).is_none(),
        "unfocused editor omits caret"
    );
    assert_eq!(
        element(&runtime, &first_leaf_key).rect,
        first_rect_on,
        "unfocusing editor must not change paragraph height"
    );
    assert_eq!(
        element(&runtime, &second_leaf_key).rect,
        second_rect_on,
        "unfocusing editor must not shift following paragraph"
    );
}

#[test]
fn open_folder_command_requests_folder_dialog_and_switches_workspace() {
    let (_temp_a, state) = workspace();
    let temp_b = tempfile::tempdir().unwrap();
    let root_b = temp_b.path().join("other_workspace");
    std::fs::create_dir(&root_b).unwrap();
    std::fs::write(root_b.join("picked.md"), "# Picked\n").unwrap();

    let mut runtime = runtime(state);
    runtime.update(|s, tx| {
        crate::workbench_host::dispatch_command_effect(
            s,
            crate::state::MAIN_WINDOW_KEY,
            crate::commands::CommandEffect::OpenFolder,
            tx,
        );
    });
    runtime.frame(1.0 / 60.0);
    let dialog = runtime
        .file_dialog()
        .expect("OpenFolder must queue a native folder picker dialog");
    assert_eq!(dialog.0, rune::FileDialogKind::Folder);

    runtime
        .resolve_file_dialog(Some(root_b.clone()))
        .expect("resolve folder picker");
    runtime.frame(1.0 / 60.0);
    runtime.settle_all();
    runtime.frame(1.0 / 60.0);

    let canonical_b = std::fs::canonicalize(&root_b).unwrap();
    assert_eq!(
        runtime.state.workspace.root(),
        canonical_b.as_path(),
        "resolving OpenFolder must switch workspace to the picked directory"
    );
    let has_picked = runtime
        .state
        .windows
        .get(crate::state::MAIN_WINDOW_KEY)
        .unwrap()
        .sub
        .files_panel
        .rows()
        .iter()
        .any(|row| row.entry.path.as_str() == "picked.md");
    assert!(
        has_picked,
        "Files panel refreshes to show picked folder entries"
    );
}

#[test]
fn caret_blink_uses_live_fill_without_dirtying_poll_and_keys_inline_slot() {
    let (temp, mut state) = workspace();
    write(&temp, "blink.md", "正文包含公式 $x + y$ 和中文。\n");
    state.open_markdown("blink.md").unwrap();
    let mut rt = Runtime::new(state, view, (900.0, 650.0), Env::new(true, 1.0));
    rt.poll = Some(crate::state::poll);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);

    // Keyed caret wrapper prevents unkeyed sibling shifts alongside inline math widgets.
    assert!(
        has_key(&rt, "editor-caret-slot"),
        "caret inline wrapper must carry a stable key"
    );
    assert!(has_key(&rt, EDITOR_CARET), "caret bar must be mounted");

    // Advance past multiple blink periods: caret_fill toggles via Live<Color>,
    // while poll returns false (zero idle view rebuilds).
    for _ in 0..40 {
        rt.frame(0.56);
    }
    let main = rt.state.windows.get(crate::state::MAIN_WINDOW_KEY).unwrap();
    assert!(main.caret_onscreen.get());

    // After 60s idle, caret returns to solid accent fill.
    rt.frame(45.0);
    let main = rt.state.windows.get(crate::state::MAIN_WINDOW_KEY).unwrap();
    assert!(
        main.caret_blink_visible,
        "caret stops blinking and stays solid after 60s idle"
    );
    assert_ne!(
        main.caret_fill.get(),
        Color::TRANSPARENT,
        "solid idle caret keeps visible accent fill"
    );
}

#[test]
fn virtualized_large_doc_uses_scrollbar_keys_sidebar_and_keeps_wide_tables_non_overlapping() {
    let (temp, mut state) = workspace();
    let mut md = String::from(
        "# ABI Reference\n\n| A | B | C | D | E | F |\n| --- | --- | --- | --- | --- | --- |\n| `0x00007fffffffe000` | `%rdi` | `%rsi` | `%rdx` | `%rcx` | Long ABI register description |\n\n",
    );
    for i in 0..80 {
        md.push_str(&format!(
            "## Section {i}\n\nParagraph {i} with inline code `%rsp` and math $x_{i} + 1$.\n\n"
        ));
    }
    write(&temp, "large-abi.md", &md);
    state.open_markdown("large-abi.md").unwrap();
    let mut rt = Runtime::new(state, view, (1280.0, 800.0), Env::new(false, 1.0));
    rt.frame(0.0);

    // Unified viewport + scrollbar + location-bar title/projection + virtual rows.
    assert!(has_key(&rt, "document-scroll"));
    assert!(has_key(&rt, "document-scrollbar"));
    assert!(has_key(&rt, "document-title"));
    assert!(has_key(&rt, "projection-control"));
    assert!(has_key(&rt, "document-virtual-blocks"));
    assert!(has_key(&rt, "workspace-main"));
    assert!(has_key(&rt, "navigation-column"));

    // Toggling sidebar collapse swaps cleanly to keyed placeholder without sibling shifts.
    rt.click("activity-files");
    rt.frame(1.0 / 60.0);
    assert!(has_key(&rt, "navigation-column-collapsed"));
    assert!(has_key(&rt, "workspace-main"));

    // Switch to Live preview via the location-bar control so the 2D table island mounts.
    rt.click("projection-live");
    rt.frame(1.0 / 60.0);

    // Verify adjacent cells in row 1 do not horizontally overlap each other.
    let c0 = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref().is_some_and(|k| k.ends_with("-r1-c0")))
        .expect("row 1 col 0");
    let c1 = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref().is_some_and(|k| k.ends_with("-r1-c1")))
        .expect("row 1 col 1");
    assert!(
        c0.rect[0] + c0.rect[2] <= c1.rect[0] + 0.5,
        "table columns must not overlap: c0={:?}, c1={:?}",
        c0.rect,
        c1.rect
    );
}

#[test]
fn tabs_never_overlap_and_left_close_buttons_align_for_rapid_closing() {
    let (temp, mut state) = workspace();
    let names = [
        "01-系统引导与内核启动流程详解.md",
        "02-x86-64 汇编、过程与 ABI.md",
        "03-虚拟内存页表与 TLB 缓存分析.md",
        "04-concurrency-and-lock-free-rings.md",
    ];
    let mut ids = Vec::new();
    for name in names {
        write(&temp, name, &format!("# {name}\n"));
        ids.push(state.open_markdown(name).unwrap());
    }
    let mut rt = Runtime::new(state, view, (1280.0, 800.0), Env::new(false, 1.0));
    rt.frame(0.0);

    // Verify adjacent tabs never horizontally overlap and every close button sits
    // to the LEFT of its tab title button.
    let mut rects = Vec::new();
    for &id in &ids {
        let item = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(tab_item_key(id).as_str()))
            .expect("tab item mounted");
        let close = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(close_key(id).as_str()))
            .expect("tab close button mounted");
        let tab = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(tab_key(id).as_str()))
            .expect("tab title button mounted");
        assert!(
            close.rect[0] + close.rect[2] <= tab.rect[0] + 0.5,
            "close button must sit cleanly to the left of tab title: close={:?}, tab={:?}",
            close.rect,
            tab.rect
        );
        rects.push(item.rect);
    }
    for pair in rects.windows(2) {
        assert!(
            pair[0][0] + pair[0][2] <= pair[1][0] + 0.5,
            "adjacent tabs must never overlap: left={:?}, right={:?}",
            pair[0],
            pair[1]
        );
    }

    // Rapid-click close test: clicking close on tab 0 moves tab 1's close button
    // to the exact same screen coordinate so the user can click repeatedly in place.
    let first_close = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(close_key(ids[0]).as_str()))
        .expect("first close");
    let cx = first_close.rect[0] + first_close.rect[2] * 0.5;
    let cy = first_close.rect[1] + first_close.rect[3] * 0.5;
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);

    let next_close = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(close_key(ids[1]).as_str()))
        .expect("second tab shifted into first slot");
    assert!(
        (next_close.rect[0] - first_close.rect[0]).abs() <= 0.5
            && (next_close.rect[1] - first_close.rect[1]).abs() <= 0.5,
        "next tab close button must land directly under the cursor: first={:?}, next={:?}",
        first_close.rect,
        next_close.rect
    );
}

#[test]
fn sidebar_and_outline_drag_handles_track_cursor_linearly_via_live_width() {
    let (temp, mut state) = workspace();
    write(&temp, "doc.md", "# Heading\n\nParagraph text.\n");
    state.open_markdown("doc.md").unwrap();
    let mut rt = Runtime::new(state, view, (1280.0, 800.0), Env::new(false, 1.0));
    rt.check_live_only(false);
    rt.frame(0.0);
    // Let the initial 1200 -> 1280 viewport layout pass settle before measuring drag commits.
    rt.frame(1.0 / 60.0);

    let initial_sidebar = rt
        .state
        .windows
        .get(crate::state::MAIN_WINDOW_KEY)
        .unwrap()
        .sub
        .sidebar_width;
    let handle = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("sidebar-resize-handle"))
        .expect("sidebar resize handle");
    let hx = handle.rect[0] + handle.rect[2] * 0.5;
    let hy = handle.rect[1] + handle.rect[3] * 0.5;

    let commits_before_drag = rt.stats.commits;
    rt.pointer_down(hx, hy);
    rt.frame(1.0 / 60.0);
    for step in 1..=5 {
        rt.pointer_move(hx + step as f32 * 8.0, hy);
        rt.frame(1.0 / 60.0);
    }
    let commits_during_drag = rt.stats.commits;
    assert_eq!(
        commits_during_drag, commits_before_drag,
        "live_width drag moves must incur zero full view() commits"
    );
    let live_after_moves = rt
        .state
        .windows
        .get(crate::state::MAIN_WINDOW_KEY)
        .unwrap()
        .sidebar_width_live
        .get();
    assert!(
        (live_after_moves - (initial_sidebar + 40.0)).abs() <= 1.0,
        "sidebar live width must track total drag linearly (+40pt), not quadratically: init={initial_sidebar}, got={live_after_moves}"
    );
    rt.pointer_up(hx + 40.0, hy);
    rt.frame(1.0 / 60.0);
    let committed = rt
        .state
        .windows
        .get(crate::state::MAIN_WINDOW_KEY)
        .unwrap()
        .sub
        .sidebar_width;
    assert!(
        (committed - (initial_sidebar + 40.0)).abs() <= 1.0,
        "committed sidebar width must match final drag (+40pt): init={initial_sidebar}, got={committed}"
    );

    // Now verify right Outline inspector drag tracks `-drag.dx` linearly with zero mid-drag commits.
    let initial_outline = rt
        .state
        .windows
        .get(crate::state::MAIN_WINDOW_KEY)
        .unwrap()
        .outline_inspector_width;
    let out_handle = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("outline-resize-handle"))
        .expect("outline resize handle");
    let ox = out_handle.rect[0] + out_handle.rect[2] * 0.5;
    let oy = out_handle.rect[1] + out_handle.rect[3] * 0.5;

    let commits_before_out = rt.stats.commits;
    rt.pointer_down(ox, oy);
    rt.frame(1.0 / 60.0);
    for step in 1..=5 {
        rt.pointer_move(ox - step as f32 * 6.0, oy);
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        rt.stats.commits, commits_before_out,
        "outline inspector live_width drag moves must incur zero full view() commits"
    );
    rt.pointer_up(ox - 30.0, oy);
    rt.frame(1.0 / 60.0);
    let committed_out = rt
        .state
        .windows
        .get(crate::state::MAIN_WINDOW_KEY)
        .unwrap()
        .outline_inspector_width;
    assert!(
        (committed_out - (initial_outline + 30.0)).abs() <= 1.0,
        "committed outline width must increase linearly by +30pt when dragged left: init={initial_outline}, got={committed_out}"
    );
}

fn enable_all_plugins_and_live(state: &mut WorkbenchState) {
    let w = state
        .windows
        .get_mut(crate::state::MAIN_WINDOW_KEY)
        .unwrap();
    let all = pica_workbench::plugins::all_plugins_enabled();
    for plugin in pica_workbench::plugins::OFFICIAL_PLUGINS {
        w.settings_panel
            .set_plugin_enabled(plugin.id, all.enabled(plugin.id));
    }
    assert!(w.settings_panel.save());
    let _ = state.route(crate::state::MAIN_WINDOW_KEY, |w| {
        w.set_projection(ProjectionPolicy::LiveWysiwyg);
    });
}

fn cached_doc_meta(
    rt: &Runtime<WorkbenchState>,
    id: DocumentId,
) -> crate::state::CachedDocMetadata {
    let w = &rt.state.windows[crate::state::MAIN_WINDOW_KEY];
    let pid = w.active_pane_id(id).expect("active pane");
    let map = w.snapshot_cache.borrow();
    map.get(&pid)
        .expect("snapshot cache entry")
        .doc_meta
        .borrow()
        .clone()
        .expect("populated doc_meta")
}

#[test]
fn issue_464_doc_meta_cache_invalidates_custom_protected_and_term_refs() {
    let syntax_toml = r##"
[[inline]]
id = "focus-tag"
name = "Focus"
start = "@@"
end = "@@"
color = "#B45309"
background = "#FEF3C7"
icon_prefix = "★ "
bold = true
export = "bold"

[[block]]
id = "fold-block"
name = "Fold"
kind = "fenced"
fence_type = "fold"
background = "amber"
border_color = "amber"
accent_bar_color = "amber"
collapsible = true
default_collapsed = true
export = "html_details"
"##;

    // 1. Custom block + protected ranges + glossary term_refs across prefix edits,
    //    same-paragraph replacement, CJK/emoji/CRLF, and Live -> Reading -> Live.
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("workspace");
    fs::create_dir(&root).unwrap();
    fs::write(root.join(".pica-syntax.toml"), syntax_toml).unwrap();
    fs::write(
        root.join(".pica-glossary.md"),
        "*[Rust]: 内存安全系统编程语言 🦀\r\n*[Python]: 动态解释型语言 🐍\r\n",
    )
    .unwrap();
    fs::write(
        root.join("meta.md"),
        "前段段落 🙂\r\n\r\n这里引用 [[term:Rust]] 并保护 `@@代码内@@` 与 @@生效@@。\r\n\r\n:::fold 标题\r\n正文\r\n:::\r\n",
    )
    .unwrap();

    let mut state = WorkbenchState::open_unwatched_for_tests(&root).unwrap();
    let id = state.open_markdown("meta.md").unwrap();
    enable_all_plugins_and_live(&mut state);
    let mut rt = Runtime::new(state, view, (1080.0, 800.0), Env::new(true, 1.0));
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);

    let meta0 = cached_doc_meta(&rt, id);
    assert_eq!(meta0.custom_blocks.len(), 1);
    assert_eq!(meta0.custom_blocks[0].start_block_index, 4);
    assert_eq!(meta0.glossary.term_refs.len(), 1);
    assert_eq!(meta0.glossary.term_refs[0].term, "Rust");
    assert_eq!(meta0.protected_ranges.len(), 1);
    let initial_fold_byte_start = meta0.custom_blocks[0].byte_range.start;
    let initial_prot_start = meta0.protected_ranges[0].start;

    // Insert a brand-new preceding paragraph with CJK + emoji + CRLF: shifts block index & byte ranges.
    let prefix = "新增前段 😀\r\n\r\n";
    rt.update(|s, _| {
        s.select_buffer_range(BufferOffset::ZERO..BufferOffset::ZERO, false);
        assert!(s.insert_text(prefix));
    });
    rt.frame(1.0 / 60.0);

    let meta1 = cached_doc_meta(&rt, id);
    assert_eq!(
        meta1.custom_blocks[0].start_block_index, 6,
        "custom block start_block_index must advance after preceding paragraph insert"
    );
    assert_eq!(
        meta1.custom_blocks[0].byte_range.start,
        initial_fold_byte_start + prefix.len(),
        "custom block byte_range must reflect shifted offset"
    );
    assert_eq!(
        meta1.protected_ranges[0].start,
        initial_prot_start + prefix.len(),
        "protected_ranges must shift after preceding edit"
    );
    assert!(
        has_key(&rt, "custom-syntax-card-6"),
        "rendered custom block card must mount at the new block index 6"
    );

    // Same-paragraph replacement: `[[term:Rust]]` -> `[[term:Python]]`.
    let text_now = rt.state.document_text(id).unwrap();
    let rust_start = text_now.find("[[term:Rust]]").unwrap();
    let rust_end = rust_start + "[[term:Rust]]".len();
    rt.update(|s, _| {
        s.select_buffer_range(
            BufferOffset::new(rust_start)..BufferOffset::new(rust_end),
            false,
        );
        assert!(s.insert_text("[[term:Python]]"));
    });
    rt.frame(1.0 / 60.0);

    let meta2 = cached_doc_meta(&rt, id);
    assert_eq!(meta2.glossary.term_refs.len(), 1);
    assert_eq!(
        meta2.glossary.term_refs[0].term, "Python",
        "term_refs must immediately update to Python instead of reusing stale Rust entry"
    );

    // Protected range edit: remove backticks around `@@代码内@@` so it is no longer protected.
    let text_now = rt.state.document_text(id).unwrap();
    let code_start = text_now.find("`@@代码内@@`").unwrap();
    let code_end = code_start + "`@@代码内@@`".len();
    rt.update(|s, _| {
        s.select_buffer_range(
            BufferOffset::new(code_start)..BufferOffset::new(code_end),
            false,
        );
        assert!(s.insert_text("@@代码内@@"));
    });
    rt.frame(1.0 / 60.0);

    let meta3 = cached_doc_meta(&rt, id);
    assert!(
        meta3.protected_ranges.is_empty(),
        "removing the only inline code span must clear protected_ranges immediately"
    );

    // Live -> Reading -> Live preserves valid up-to-date metadata.
    rt.update(|s, _| {
        assert!(s.set_projection(ProjectionPolicy::Reading));
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(
        cached_doc_meta(&rt, id).glossary.term_refs[0].term,
        "Python"
    );
    rt.update(|s, _| {
        assert!(s.set_projection(ProjectionPolicy::LiveWysiwyg));
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(
        cached_doc_meta(&rt, id).glossary.term_refs[0].term,
        "Python"
    );

    // 2. Verify genuine O(1) reuse still works for safe plain-leaf typing with workspace glossary loaded.
    fs::write(root.join("plain.md"), "第一段内容\n\n第二段内容\n").unwrap();
    let mut plain_id_opt = None;
    rt.update(|s, _| {
        plain_id_opt = Some(s.open_markdown("plain.md").unwrap());
        assert!(s.set_projection(ProjectionPolicy::LiveWysiwyg));
    });
    let plain_id = plain_id_opt.unwrap();
    rt.frame(1.0 / 60.0);

    let plain_meta_before = cached_doc_meta(&rt, plain_id);
    assert!(plain_meta_before.custom_blocks.is_empty());
    assert!(plain_meta_before.protected_ranges.is_empty());
    assert!(plain_meta_before.glossary.term_refs.is_empty());
    assert_eq!(plain_meta_before.glossary.entries.len(), 2);

    rt.update(|s, _| {
        s.select_buffer_range(BufferOffset::ZERO..BufferOffset::ZERO, false);
        assert!(s.insert_text("普通输入 "));
    });
    rt.frame(1.0 / 60.0);

    let plain_meta_after = cached_doc_meta(&rt, plain_id);
    assert!(
        std::rc::Rc::ptr_eq(&plain_meta_before.glossary, &plain_meta_after.glossary),
        "safe plain-leaf typing must preserve O(1) CachedDocMetadata reuse"
    );
    assert_eq!(plain_meta_after.glossary.entries.len(), 2);
}

#[test]
fn issue_465_memoized_heading_badge_and_footnote_jump_hit_live_offsets() {
    for is_virtual in [false, true] {
        let mut md = String::from(
            "前段 🙂\r\n\r\n## 目标标题\r\n\r\n引用 [^a] 与 术语。\r\n\r\n[^a]: 注释正文 😀\r\n\r\n*[术语]: 术语解释\r\n",
        );
        if is_virtual {
            for i in 0..70 {
                md.push_str(&format!("\r\n填充段落 {i}\r\n"));
            }
        }
        let (temp, mut state) = workspace();
        write(&temp, "offsets.md", &md);
        let id = state.open_markdown("offsets.md").unwrap();
        enable_all_plugins_and_live(&mut state);

        let mut rt = Runtime::new(state, view, (1120.0, 900.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        if is_virtual {
            assert!(
                has_key(&rt, "document-virtual-blocks"),
                "large doc must exercise virtualized memo path"
            );
        }

        // Keep caret at offset 0 so blocks 2 (`## 目标标题`) and 4 (`引用 [^a] 与 术语。`) are memoized.
        rt.update(|s, _| {
            s.select_buffer_range(BufferOffset::ZERO..BufferOffset::ZERO, false);
        });
        rt.frame(1.0 / 60.0);

        // Insert multibyte CJK + emoji text at start of paragraph 0, shifting all later offsets
        // without changing the hashes of blocks 2 or 4.
        let inserted = "追加中文前缀😀 ";
        rt.update(|s, _| {
            assert!(s.insert_text(inserted));
        });
        rt.frame(1.0 / 60.0);

        let text_after_insert = rt.state.document_text(id).unwrap();
        let expected_heading_start = text_after_insert.find("## 目标标题").unwrap();
        let expected_fn_def_start = text_after_insert.find("[^a]:").unwrap();
        let expected_term_def_start = text_after_insert.find("*[术语]:").unwrap();

        // 1. Click memoized heading badge -> caret must land at NEW heading start!
        rt.click("heading-level-2-0");
        rt.frame(1.0 / 60.0);
        let caret_after_heading = rt
            .state
            .document_and_pane(id)
            .unwrap()
            .1
            .selections()
            .primary()
            .head
            .get();
        assert_eq!(
            caret_after_heading, expected_heading_start,
            "heading badge (virtual={is_virtual}) must jump to current shifted offset"
        );

        // Move caret back to 0 so block 4 stays unrevealed/memoized, then click footnote chip.
        rt.update(|s, _| {
            s.select_buffer_range(BufferOffset::ZERO..BufferOffset::ZERO, false);
        });
        rt.frame(1.0 / 60.0);

        rt.click("footnote-ref-b4-l0-0");
        rt.frame(1.0 / 60.0);
        let pop = rt.state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .definition_popover
            .clone()
            .expect("footnote popover must open");
        match pop.kind {
            crate::definitions::DefinitionPopoverKind::Footnote {
                id: fid,
                def_offset,
                ..
            } => {
                assert_eq!(fid, "a");
                assert_eq!(
                    def_offset,
                    Some(BufferOffset::new(expected_fn_def_start)),
                    "footnote chip (virtual={is_virtual}) must resolve live shifted def_offset"
                );
            }
            other => panic!("expected Footnote popover, got {other:?}"),
        }

        // Click glossary trigger on block 4 -> must resolve live shifted glossary def_offset!
        rt.click("glossary-term-b4-l0-0");
        rt.frame(1.0 / 60.0);
        let gpop = rt.state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .definition_popover
            .clone()
            .expect("glossary popover must open");
        match gpop.kind {
            crate::definitions::DefinitionPopoverKind::GlossaryTerm {
                term, def_offset, ..
            } => {
                assert_eq!(term, "术语");
                assert_eq!(
                    def_offset,
                    Some(BufferOffset::new(expected_term_def_start)),
                    "glossary trigger (virtual={is_virtual}) must resolve live shifted def_offset"
                );
            }
            other => panic!("expected GlossaryTerm popover, got {other:?}"),
        }

        // Now delete the prefix we inserted and verify heading badge tracks backward shift too.
        rt.update(|s, _| {
            s.select_buffer_range(BufferOffset::ZERO..BufferOffset::new(inserted.len()), false);
            assert!(s.insert_text(""));
        });
        rt.frame(1.0 / 60.0);
        let text_after_delete = rt.state.document_text(id).unwrap();
        let expected_heading_after_del = text_after_delete.find("## 目标标题").unwrap();
        rt.click("heading-level-2-0");
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state
                .document_and_pane(id)
                .unwrap()
                .1
                .selections()
                .primary()
                .head
                .get(),
            expected_heading_after_del,
            "heading badge (virtual={is_virtual}) must track deletion shift too"
        );
    }
}

#[test]
fn issue_466_live_to_reading_invalidates_table_memo_and_hides_ops() {
    for is_virtual in [false, true] {
        let mut md = String::from("前言段落\n\n| 列A | 列B |\n| --- | --- |\n| 值1 | 值2 |\n");
        if is_virtual {
            for i in 0..70 {
                md.push_str(&format!("\n段落 {i}\n"));
            }
        }
        let (temp, mut state) = workspace();
        write(&temp, "table_mode.md", &md);
        let id = state.open_markdown("table_mode.md").unwrap();
        enable_all_plugins_and_live(&mut state);

        let mut rt = Runtime::new(state, view, (1120.0, 860.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        if is_virtual {
            assert!(has_key(&rt, "document-virtual-blocks"));
        }

        // Caret stays at offset 0 (outside the table) so the table block is memoized in Live.
        rt.update(|s, _| {
            s.select_buffer_range(BufferOffset::ZERO..BufferOffset::ZERO, false);
        });
        rt.frame(1.0 / 60.0);

        let corner_ops_key = rt
            .elements()
            .into_iter()
            .filter_map(|e| (!e.exiting).then_some(e.key).flatten())
            .find(|k| k.ends_with("-corner-ops"))
            .expect("Live mode table must render corner-ops button");

        // Open the table ops menu in Live, then switch directly Live -> Reading without editing.
        rt.click(&corner_ops_key);
        rt.frame(1.0 / 60.0);
        assert!(
            rt.state.windows[crate::state::MAIN_WINDOW_KEY]
                .sub
                .table_menu
                .open,
            "Live click on corner-ops must open table menu"
        );

        let before_rev = rt.state.workspace.document(id).unwrap().revision();
        rt.update(|s, _| {
            assert!(s.set_projection(ProjectionPolicy::Reading));
        });
        rt.settle_all();
        rt.frame(1.0 / 60.0);

        assert!(
            !rt.state.windows[crate::state::MAIN_WINDOW_KEY]
                .sub
                .table_menu
                .open,
            "switching Live -> Reading (virtual={is_virtual}) must close open table menu"
        );
        let remaining_corner_ops = rt
            .elements()
            .into_iter()
            .any(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k.ends_with("-corner-ops")));
        assert!(
            !remaining_corner_ops,
            "Reading mode (virtual={is_virtual}) must invalidate table memo and hide corner-ops controls"
        );

        // Even if a table callback is invoked directly in Reading, it must neither open menu nor mutate doc.
        let cbs = make_table_callbacks(crate::state::MAIN_WINDOW_KEY, id);
        let table_start = md.find("| 列A").unwrap();
        let table_end = md.find("值2 |").unwrap() + "值2 |".len();
        rt.update(|s, tx| {
            (cbs.on_toggle_menu)(
                s,
                BufferOffset::new(table_start)..BufferOffset::new(table_end),
                (0, 0),
                tx,
            );
            (cbs.on_apply_op)(
                s,
                BufferOffset::new(table_start)..BufferOffset::new(table_end),
                pica_editor::TableOp::InsertRow { at: 1 },
                tx,
            );
        });
        rt.frame(1.0 / 60.0);
        assert!(
            !rt.state.windows[crate::state::MAIN_WINDOW_KEY]
                .sub
                .table_menu
                .open,
            "on_toggle_menu must be ignored in Reading mode"
        );
        assert_eq!(
            rt.state.workspace.document(id).unwrap().revision(),
            before_rev,
            "Reading mode must never mutate the table document"
        );

        // Switch Reading -> Live -> corner-ops returns cleanly.
        rt.update(|s, _| {
            assert!(s.set_projection(ProjectionPolicy::LiveWysiwyg));
        });
        rt.settle_all();
        rt.frame(1.0 / 60.0);
        let restored_corner_ops = rt
            .elements()
            .into_iter()
            .any(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k.ends_with("-corner-ops")));
        assert!(
            restored_corner_ops,
            "Live mode after Reading -> Live (virtual={is_virtual}) must restore corner-ops controls"
        );
    }
}

#[test]
fn issue_467_virtualized_custom_block_fold_toggle_updates_immediately() {
    let syntax_toml = r##"
[[block]]
id = "fold-block"
name = "折叠详情"
kind = "fenced"
fence_type = "fold"
background = "amber"
border_color = "amber"
accent_bar_color = "amber"
collapsible = true
default_collapsed = true
export = "html_details"
"##;
    let mut md = String::from(
        "开篇段落 🙂\n\n:::fold 第一个折叠块 😀\n第一个隐藏正文内容_UNIQUE_ONE\n:::\n",
    );
    for i in 0..70 {
        md.push_str(&format!("\n普通虚拟化段落 {i}\n"));
    }
    md.push_str("\n:::fold 第二个折叠块\n第二个隐藏正文内容_UNIQUE_TWO\n:::\n");

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("workspace");
    fs::create_dir(&root).unwrap();
    fs::write(root.join(".pica-syntax.toml"), syntax_toml).unwrap();
    fs::write(root.join("vfold.md"), &md).unwrap();

    let mut state = WorkbenchState::open_unwatched_for_tests(&root).unwrap();
    let id = state.open_markdown("vfold.md").unwrap();
    enable_all_plugins_and_live(&mut state);

    let mut rt = Runtime::new(state, view, (1120.0, 860.0), Env::new(true, 1.0));
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    assert!(
        has_key(&rt, "document-virtual-blocks"),
        "document with > 64 blocks must use virtual_rows"
    );
    assert!(has_key(&rt, "custom-syntax-card-2"));

    let has_body_text = |rt: &Runtime<WorkbenchState>, needle: &str| {
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains(needle)))
    };
    let has_chevron = |rt: &Runtime<WorkbenchState>, glyph: &str| {
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.text.as_deref() == Some(glyph))
    };

    // Initially collapsed (`default_collapsed = true`): chevron `▸`, body absent.
    assert!(has_chevron(&rt, "▸"));
    assert!(!has_body_text(&rt, "第一个隐藏正文内容_UNIQUE_ONE"));

    // Click the collapsible header button (`label == "第一个折叠块 😀"`) to expand!
    let toggle_btn = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.role == "button" && e.label.as_deref() == Some("第一个折叠块 😀"))
        .expect("fold toggle button must be rendered");
    let tx = toggle_btn.rect[0] + toggle_btn.rect[2] * 0.5;
    let ty = toggle_btn.rect[1] + toggle_btn.rect[3] * 0.5;
    rt.pointer_down(tx, ty);
    rt.pointer_up(tx, ty);
    rt.frame(1.0 / 60.0);

    assert!(
        rt.state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .toggled_custom_blocks
            .contains(&(id, 2)),
        "toggled_custom_blocks must record toggle on block 2"
    );
    assert!(
        has_chevron(&rt, "▾") && has_body_text(&rt, "第一个隐藏正文内容_UNIQUE_ONE"),
        "virtualized custom block must immediately render expanded chevron AND body"
    );

    // Scroll far down and back up -> expanded state must persist across off-screen unmount/remount.
    let (sx, sy) = rt.find("document-scroll").unwrap();
    for _ in 0..12 {
        rt.wheel(sx, sy, -300.0);
        rt.frame(1.0 / 60.0);
    }
    for _ in 0..14 {
        rt.wheel(sx, sy, 300.0);
        rt.frame(1.0 / 60.0);
    }
    assert!(
        has_chevron(&rt, "▾") && has_body_text(&rt, "第一个隐藏正文内容_UNIQUE_ONE"),
        "expanded state must survive scrolling off-screen and back in virtualized doc"
    );

    // Click again to collapse back.
    let toggle_btn2 = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.role == "button" && e.label.as_deref() == Some("第一个折叠块 😀"))
        .expect("fold toggle button after scroll");
    let tx2 = toggle_btn2.rect[0] + toggle_btn2.rect[2] * 0.5;
    let ty2 = toggle_btn2.rect[1] + toggle_btn2.rect[3] * 0.5;
    rt.pointer_down(tx2, ty2);
    rt.pointer_up(tx2, ty2);
    rt.frame(1.0 / 60.0);
    assert!(
        has_chevron(&rt, "▸") && !has_body_text(&rt, "第一个隐藏正文内容_UNIQUE_ONE"),
        "second click must immediately collapse chevron AND hide body"
    );

    // Edit preceding paragraph to insert a new block before the fold block: custom block must track new index.
    rt.update(|s, _| {
        s.select_buffer_range(BufferOffset::ZERO..BufferOffset::ZERO, false);
        assert!(s.insert_text("插入前段\n\n"));
    });
    rt.frame(1.0 / 60.0);
    assert!(
        has_key(&rt, "custom-syntax-card-4"),
        "virtualized custom block must update cleanly after preceding block insertion"
    );

    // External rule change (`default_collapsed = false`) must immediately expand virtualized custom block.
    rt.update(|s, _| {
        let w = s.windows.get_mut(crate::state::MAIN_WINDOW_KEY).unwrap();
        for rule in &mut w.sub.workspace_custom_syntax.block {
            if rule.id == "fold-block" {
                rule.default_collapsed = Some(false);
            }
        }
    });
    rt.frame(1.0 / 60.0);
    assert!(
        has_chevron(&rt, "▾") && has_body_text(&rt, "第一个隐藏正文内容_UNIQUE_ONE"),
        "external rule change must immediately update virtualized custom block rendering"
    );
}

#[test]
fn issue_468_adjacent_footnote_references_render_separate_chips() {
    // 1. Unit test: split runs belonging to one CST footnote token still merge, while adjacent
    //    references stay strictly separate.
    let make_run = |start: usize, end: usize, text: &str| TextRun {
        range: BufferOffset::new(start)..BufferOffset::new(end),
        style: RunStyle::FOOTNOTE_REF,
        class: TokenClass::Marker,
        link: None,
        text: text.to_owned(),
    };
    let cst_ranges = vec![
        BufferOffset::new(0)..BufferOffset::new(4),
        BufferOffset::new(4)..BufferOffset::new(8),
    ];
    let split_adjacent = vec![
        make_run(0, 2, "[^"),
        make_run(2, 3, "a"),
        make_run(3, 4, "]"),
        make_run(4, 6, "[^"),
        make_run(6, 7, "b"),
        make_run(7, 8, "]"),
    ];
    let grouped = group_footnote_ref_runs(&split_adjacent, &cst_ranges);
    assert_eq!(grouped.len(), 2);
    assert_eq!(
        grouped[0],
        (
            BufferOffset::new(0)..BufferOffset::new(4),
            "[^a]".to_owned()
        )
    );
    assert_eq!(
        grouped[1],
        (
            BufferOffset::new(4)..BufferOffset::new(8),
            "[^b]".to_owned()
        )
    );

    // 2. Full Live / Reading / RawSource integration test with adjacent, repeated, CJK/emoji/CRLF footnotes.
    let md = "正文[^a][^b]紧邻[^a][^a]结束\r\n\r\n[^a]: 第一个注释 😀\r\n[^b]: 第二个中文注释\r\n";
    let (temp, mut state) = workspace();
    write(&temp, "adjacent_fn.md", md);
    let id = state.open_markdown("adjacent_fn.md").unwrap();
    enable_all_plugins_and_live(&mut state);

    // Place caret at the very end (on `[^b]:`) so block 0 is unrevealed in Live mode.
    let end = state.workspace.document(id).unwrap().text().end();
    state.select_buffer_range(end..end, false);

    let mut rt = Runtime::new(state, view, (1080.0, 760.0), Env::new(true, 1.0));
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);

    for (idx, expected_label) in [
        (0, "Footnote [^a]"),
        (1, "Footnote [^b]"),
        (2, "Footnote [^a]"),
        (3, "Footnote [^a]"),
    ] {
        let key = format!("footnote-ref-b0-l0-{idx}");
        assert_eq!(
            element(&rt, &key).label.as_deref(),
            Some(expected_label),
            "chip {key} must have exact individual footnote ID"
        );
    }

    let expected_a_off = md.find("[^a]:").unwrap();
    let expected_b_off = md.find("[^b]:").unwrap();

    rt.click("footnote-ref-b0-l0-0");
    rt.frame(1.0 / 60.0);
    match rt.state.windows[crate::state::MAIN_WINDOW_KEY]
        .sub
        .definition_popover
        .clone()
        .expect("popover for [^a]")
        .kind
    {
        crate::definitions::DefinitionPopoverKind::Footnote {
            id: fid,
            number,
            body,
            def_offset,
        } => {
            assert_eq!(fid, "a");
            assert_eq!(number, Some(1));
            assert!(body.contains("第一个注释 😀"));
            assert_eq!(def_offset, Some(BufferOffset::new(expected_a_off)));
        }
        other => panic!("unexpected popover: {other:?}"),
    }

    rt.click("footnote-ref-b0-l0-1");
    rt.frame(1.0 / 60.0);
    match rt.state.windows[crate::state::MAIN_WINDOW_KEY]
        .sub
        .definition_popover
        .clone()
        .expect("popover for [^b]")
        .kind
    {
        crate::definitions::DefinitionPopoverKind::Footnote {
            id: fid,
            number,
            body,
            def_offset,
        } => {
            assert_eq!(fid, "b");
            assert_eq!(number, Some(2));
            assert!(body.contains("第二个中文注释"));
            assert_eq!(def_offset, Some(BufferOffset::new(expected_b_off)));
        }
        other => panic!("unexpected popover: {other:?}"),
    }

    // Reading mode preserves all 4 independent chips.
    rt.update(|s, _| {
        assert!(s.set_projection(ProjectionPolicy::Reading));
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(
        element(&rt, "footnote-ref-b0-l0-0").label.as_deref(),
        Some("Footnote [^a]")
    );
    assert_eq!(
        element(&rt, "footnote-ref-b0-l0-1").label.as_deref(),
        Some("Footnote [^b]")
    );

    // RawSource mode preserves the exact raw Markdown text.
    rt.update(|s, _| {
        assert!(s.set_projection(ProjectionPolicy::RawSource));
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.document_text(id).as_deref(), Some(md));
}

#[test]
fn issue_469_quoted_and_listed_fenced_code_production_extraction_strips_prefixes() {
    let cases = [
        (
            "quote-crlf-cjk-emoji",
            "> ```rust\r\n> fn 名() { let s = \"😀\"; }\r\n> ```\r\n",
            "fn 名() { let s = \"😀\"; }",
            "名",
        ),
        (
            "list-multiline-indent",
            "- ```rust\n  fn 主函数() {\n      let msg = \"你好 😀\";\n  }\n  ```\n",
            "fn 主函数() {\n    let msg = \"你好 😀\";\n}",
            "主函数",
        ),
        (
            "top-level-crlf",
            "```rust\r\nfn top() { let x = \"中文\"; }\r\n```\r\n",
            "fn top() { let x = \"中文\"; }",
            "top",
        ),
    ];

    for (label, md, expected_body, probe_ident) in cases {
        let (temp, mut state) = workspace();
        write(&temp, "code.md", md);
        let id = state.open_markdown("code.md").unwrap();
        let doc = state.workspace.document(id).unwrap();

        let extract_for_policy = |policy: ProjectionPolicy| {
            let vp = ViewportProjection::new(doc.text(), doc.syntax(), policy, &[], None);
            let block = block_snapshot_projected(doc, &vp, 0).expect("block 0");
            let leaf = block
                .leaves
                .iter()
                .find(|l| matches!(l.kind, LeafKind::CodeBlock { language: Some(_) }))
                .expect("code leaf");
            (
                extract_fenced_code_source(doc, 0, leaf).expect("segmented CodeSource"),
                extract_code_body_text(doc, 0, leaf),
            )
        };

        let (live_src, live_text) = extract_for_policy(ProjectionPolicy::LiveWysiwyg);
        let (raw_src, raw_text) = extract_for_policy(ProjectionPolicy::RawSource);

        assert_eq!(
            live_src.content.as_ref(),
            expected_body,
            "{label}: live production CodeSource must strip container prefixes and closing fence"
        );
        assert_eq!(
            live_src.content, raw_src.content,
            "{label}: Live and RawSource must produce identical CodeSource content & cache key"
        );
        assert_eq!(live_text, expected_body);
        assert_eq!(raw_text, expected_body);
        assert!(
            !live_src.content.contains("```") && !live_src.content.contains("> "),
            "{label}: extracted body must never contain container prefixes or closing fences"
        );

        let pos = live_src.content.find(probe_ident).unwrap();
        let mapped = live_src.map_scope(
            &(pos..pos + probe_ident.len()),
            crate::theme::CodeScope::Function,
        );
        assert_eq!(mapped.len(), 1);
        let expected_buf_start = md.find(probe_ident).unwrap();
        assert_eq!(mapped[0].range.start.get(), expected_buf_start);
        assert_eq!(
            mapped[0].range.end.get(),
            expected_buf_start + probe_ident.len()
        );
    }

    // Multiple fenced code blocks inside ONE blockquote must each map to their own CodeBody,
    // and empty / oversized quoted fenced code blocks must return `None` cleanly.
    let multi_md = "> ```rust\n> fn first() {}\n> ```\n>\n> ```rust\n> fn second() {}\n> ```\n>\n> ```rust\n> ```\n";
    let (temp, mut state) = workspace();
    write(&temp, "multi.md", multi_md);
    let id = state.open_markdown("multi.md").unwrap();
    let doc = state.workspace.document(id).unwrap();
    let vp = ViewportProjection::new(
        doc.text(),
        doc.syntax(),
        ProjectionPolicy::LiveWysiwyg,
        &[],
        None,
    );
    let block = block_snapshot_projected(doc, &vp, 0).expect("quote block");
    let code_leaves: Vec<_> = block
        .leaves
        .iter()
        .filter(|l| matches!(l.kind, LeafKind::CodeBlock { language: Some(_) }))
        .collect();
    assert_eq!(code_leaves.len(), 3);
    assert_eq!(
        extract_fenced_code_source(doc, 0, code_leaves[0])
            .expect("first")
            .content
            .as_ref(),
        "fn first() {}"
    );
    assert_eq!(
        extract_fenced_code_source(doc, 0, code_leaves[1])
            .expect("second")
            .content
            .as_ref(),
        "fn second() {}"
    );
    assert!(
        extract_fenced_code_source(doc, 0, code_leaves[2]).is_none(),
        "empty quoted fenced code block must cleanly yield None"
    );

    // Oversized line inside quoted fence must be rejected cleanly by size limits.
    let huge_line = format!(
        "> ```rust\n> let x = \"{}\";\n> ```\n",
        "a".repeat(crate::rich_islands::highlight::MAX_CODE_LINE_BYTES + 16)
    );
    write(&temp, "huge.md", &huge_line);
    let huge_id = state.open_markdown("huge.md").unwrap();
    let huge_doc = state.workspace.document(huge_id).unwrap();
    let huge_vp = ViewportProjection::new(
        huge_doc.text(),
        huge_doc.syntax(),
        ProjectionPolicy::LiveWysiwyg,
        &[],
        None,
    );
    let huge_block = block_snapshot_projected(huge_doc, &huge_vp, 0).expect("huge quote");
    let huge_leaf = huge_block
        .leaves
        .iter()
        .find(|l| matches!(l.kind, LeafKind::CodeBlock { language: Some(_) }))
        .expect("huge code leaf");
    assert!(
        extract_fenced_code_source(huge_doc, 0, huge_leaf).is_none(),
        "oversized quoted code line must be rejected cleanly"
    );
}

#[test]
fn custom_inline_leaf_display_maps_find_selection_agent_and_diagnostics_accurately() {
    use pica_buffer::{BufferMetadata, BufferOffset, Rope};
    use pica_editor::{DocumentSession, ProjectionPolicy};
    use pica_markdown::{
        CompiledSyntaxRules, CustomInlineRule, CustomSyntaxRuleSet, DiagnosticSeverity,
    };
    use pica_workspace::WorkspaceConfig;

    let make_rules = |icon: Option<&str>| -> CompiledSyntaxRules {
        let rule = CustomInlineRule {
            id: "at_tag".to_owned(),
            name: "At Tag".to_owned(),
            enabled: true,
            start: Some("@@".to_owned()),
            end: Some("@@".to_owned()),
            icon_prefix: icon.map(str::to_owned),
            ..CustomInlineRule::default()
        };
        CompiledSyntaxRules::compile(&CustomSyntaxRuleSet {
            inline: vec![rule],
            block: Vec::new(),
        })
    };

    let theme = WorkbenchTheme::new(false);
    let sheet = crate::layout_engine::DocumentStyleSheet::resolve(
        theme,
        &pica_settings::TypographySettings::default(),
        &pica_settings::SyntaxStylesSettings::default(),
    );

    // 1. Minimal repro from #462: `@@x@@ tail` without and with icon_prefix.
    for (icon, expected_text) in [(None, "x tail"), (Some("★ "), "★ x tail")] {
        let source = "@@x@@ tail";
        let mut doc = DocumentSession::new(
            Rope::from(source),
            BufferMetadata::default(),
            WorkspaceConfig::default().dialect,
        );
        let pane = doc.attach_pane();
        let snap =
            crate::document::snapshot(&doc, doc.pane(pane).unwrap(), ProjectionPolicy::LiveWysiwyg);
        let leaf = &snap.blocks[0].leaves[0];
        let compiled = make_rules(icon);
        let protected = pica_markdown::collect_protected_ranges(doc.syntax(), doc.text());

        let tail_start = source.find("tail").unwrap();
        let tail_range =
            BufferOffset::new(tail_start)..BufferOffset::new(tail_start + "tail".len());
        let x_start = source.find('x').unwrap();
        let x_range = BufferOffset::new(x_start)..BufferOffset::new(x_start + 1);
        let full_hit_range = BufferOffset::new(0)..BufferOffset::new("@@x@@".len());

        let display = leaf_display(
            leaf,
            Some(BufferOffset::new(tail_start)),
            ProjectionPolicy::LiveWysiwyg,
            &tail_range,
            &[(tail_range.clone(), true), (x_range.clone(), false)],
            std::slice::from_ref(&tail_range),
            &[(
                0,
                full_hit_range,
                DiagnosticSeverity::Warning,
                "W1",
                "warn".to_owned(),
            )],
            None,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            None,
            Some((&compiled, &protected)),
            None,
            theme,
            &sheet,
        );
        assert_eq!(display.text, expected_text);
        let expected_tail_ren = expected_text.find("tail").unwrap();
        let expected_tail_range = expected_tail_ren..(expected_tail_ren + "tail".len());
        let expected_x_ren = expected_text.find('x').unwrap();
        let expected_x_range = expected_x_ren..(expected_x_ren + 1);

        assert_eq!(display.caret_at, Some(expected_tail_ren));
        assert!(
            display
                .highlights
                .iter()
                .any(|(r, c)| *r == expected_tail_range && *c == theme.selection),
            "selection highlight must align to 'tail': {:?}",
            display.highlights
        );
        assert!(
            display
                .highlights
                .iter()
                .any(|(r, c)| *r == expected_tail_range && *c == theme.find_active),
            "active Find highlight must align to 'tail': {:?}",
            display.highlights
        );
        assert!(
            display
                .highlights
                .iter()
                .any(|(r, c)| *r == expected_x_range && *c == theme.find_match),
            "inactive Find highlight for 'x' must align strictly to 'x': {:?}",
            display.highlights
        );
        assert!(
            display
                .highlights
                .iter()
                .any(|(r, c)| *r == expected_tail_range && *c == theme.agent_highlight),
            "Agent highlight must align to 'tail': {:?}",
            display.highlights
        );
        let expected_diag_range = 0..(expected_x_ren + 1);
        assert!(
            display
                .highlights
                .iter()
                .any(|(r, _)| *r == expected_diag_range),
            "diagnostic covering full @@x@@ must cover rendered custom hit {expected_diag_range:?}: {:?}",
            display.highlights
        );

        // Reading mode must not install a caret while preserving exact highlight mapping.
        let reading_display = leaf_display(
            leaf,
            Some(BufferOffset::new(tail_start)),
            ProjectionPolicy::Reading,
            &tail_range,
            &[(tail_range.clone(), true)],
            &[],
            &[],
            None,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            None,
            Some((&compiled, &protected)),
            None,
            theme,
            &sheet,
        );
        assert_eq!(reading_display.caret_at, None);
        assert!(
            reading_display
                .highlights
                .iter()
                .any(|(r, c)| *r == expected_tail_range && *c == theme.find_active)
        );
    }

    // 2. Multiple hits + CJK/emoji + CRLF in the same run.
    let multi = "@@中文🙂@@ @@tag2@@\r\n尾部tail";
    let mut doc = DocumentSession::new(
        Rope::from(multi),
        BufferMetadata::default(),
        WorkspaceConfig::default().dialect,
    );
    let pane = doc.attach_pane();
    let snap =
        crate::document::snapshot(&doc, doc.pane(pane).unwrap(), ProjectionPolicy::LiveWysiwyg);
    let leaf = &snap.blocks[0].leaves[0];
    let compiled = make_rules(Some("★ "));
    let protected = pica_markdown::collect_protected_ranges(doc.syntax(), doc.text());
    let tail_src_start = multi.find("尾部tail").unwrap();
    let tail_src =
        BufferOffset::new(tail_src_start)..BufferOffset::new(tail_src_start + "尾部tail".len());
    let display = leaf_display(
        leaf,
        Some(tail_src.start),
        ProjectionPolicy::LiveWysiwyg,
        &tail_src,
        &[(tail_src.clone(), true)],
        &[],
        &[],
        None,
        Vec::new(),
        Vec::new(),
        Vec::new(),
        None,
        Some((&compiled, &protected)),
        None,
        theme,
        &sheet,
    );
    assert_eq!(display.text, "★ 中文🙂 ★ tag2\r\n尾部tail");
    let ren_tail_start = display.text.find("尾部tail").unwrap();
    let ren_tail = ren_tail_start..(ren_tail_start + "尾部tail".len());
    assert_eq!(display.caret_at, Some(ren_tail_start));
    assert!(
        display
            .highlights
            .iter()
            .any(|(r, c)| *r == ren_tail && *c == theme.find_active)
    );
}

#[test]
fn ime_preedit_shifts_find_agent_and_diagnostic_highlights_preserving_selection_suppression() {
    use pica_buffer::{BufferMetadata, BufferOffset, Rope};
    use pica_editor::{DocumentSession, ProjectionPolicy};
    use pica_markdown::DiagnosticSeverity;
    use pica_workspace::WorkspaceConfig;

    let theme = WorkbenchTheme::new(false);
    let sheet = crate::layout_engine::DocumentStyleSheet::resolve(
        theme,
        &pica_settings::TypographySettings::default(),
        &pica_settings::SyntaxStylesSettings::default(),
    );

    // 1. Minimal repro from #475: "abcd", Find "cd" (2..4), caret at 0, preedit "x" -> 3..5.
    let mut doc = DocumentSession::new(
        Rope::from("abcd"),
        BufferMetadata::default(),
        WorkspaceConfig::default().dialect,
    );
    let pane = doc.attach_pane();
    let snap =
        crate::document::snapshot(&doc, doc.pane(pane).unwrap(), ProjectionPolicy::LiveWysiwyg);
    let leaf = &snap.blocks[0].leaves[0];
    let cd_range = BufferOffset::new(2)..BufferOffset::new(4);
    let ab_range = BufferOffset::new(0)..BufferOffset::new(2);
    let diag_range = BufferOffset::new(1)..BufferOffset::new(4);

    let with_preedit = leaf_display(
        leaf,
        Some(BufferOffset::ZERO),
        ProjectionPolicy::LiveWysiwyg,
        &(BufferOffset::new(0)..BufferOffset::new(4)),
        &[(cd_range.clone(), true), (ab_range.clone(), false)],
        std::slice::from_ref(&cd_range),
        &[(
            0,
            diag_range.clone(),
            DiagnosticSeverity::Error,
            "E1",
            "err".to_owned(),
        )],
        None,
        Vec::new(),
        Vec::new(),
        Vec::new(),
        None,
        None,
        Some("x"),
        theme,
        &sheet,
    );
    assert_eq!(with_preedit.text, "xabcd");
    // Selection remains suppressed while preedit is active.
    assert!(
        !with_preedit
            .highlights
            .iter()
            .any(|(_, c)| *c == theme.selection),
        "selection highlight must remain suppressed during IME preedit"
    );
    // Find active (`cd`: 2..4 -> 3..5), Find inactive (`ab`: 0..2 -> 1..3), Agent (`cd`: 3..5), Diagnostic (`bcd`: 2..5).
    assert!(
        with_preedit
            .highlights
            .iter()
            .any(|(r, c)| *r == (3..5) && *c == theme.find_active),
        "active Find highlight must shift to 3..5: {:?}",
        with_preedit.highlights
    );
    assert!(
        with_preedit
            .highlights
            .iter()
            .any(|(r, c)| *r == (1..3) && *c == theme.find_match),
        "inactive Find highlight must shift to 1..3: {:?}",
        with_preedit.highlights
    );
    assert!(
        with_preedit
            .highlights
            .iter()
            .any(|(r, c)| *r == (3..5) && *c == theme.agent_highlight),
        "Agent highlight must shift to 3..5: {:?}",
        with_preedit.highlights
    );
    let sev_bg = severity_color(DiagnosticSeverity::Error, theme).alpha(0.10);
    let sev_ul = severity_color(DiagnosticSeverity::Error, theme);
    assert!(
        with_preedit
            .highlights
            .iter()
            .any(|(r, c)| *r == (2..5) && *c == sev_bg),
        "diagnostic background must shift to 2..5: {:?}",
        with_preedit.highlights
    );
    assert!(
        with_preedit
            .spans
            .iter()
            .any(|sp| sp.start == 2 && sp.end == 5 && sp.underline == Some(sev_ul)),
        "diagnostic underline span must stay aligned at 2..5"
    );

    // 2. Mid-highlight CJK/emoji preedit + CRLF: preedit inserted inside a range splits it cleanly
    //    around the preedit while ranges before stay fixed and ranges after shift by UTF-8 len.
    let crlf_src = "ab\r\ncd ef";
    let mut doc2 = DocumentSession::new(
        Rope::from(crlf_src),
        BufferMetadata::default(),
        WorkspaceConfig::default().dialect,
    );
    let pane2 = doc2.attach_pane();
    let snap2 = crate::document::snapshot(
        &doc2,
        doc2.pane(pane2).unwrap(),
        ProjectionPolicy::LiveWysiwyg,
    );
    let leaf2 = &snap2.blocks[0].leaves[0];
    let preedit_str = "中文🙂";
    let pre_len = preedit_str.len();
    let before_r = BufferOffset::new(0)..BufferOffset::new(2); // "ab"
    let straddle_r = BufferOffset::new(4)..BufferOffset::new(6); // "cd" (caret at 5 splits 'c' and 'd')
    let after_r = BufferOffset::new(7)..BufferOffset::new(9); // "ef"

    let mid = leaf_display(
        leaf2,
        Some(BufferOffset::new(5)),
        ProjectionPolicy::LiveWysiwyg,
        &(BufferOffset::ZERO..BufferOffset::ZERO),
        &[
            (before_r, false),
            (straddle_r.clone(), true),
            (after_r, false),
        ],
        &[],
        &[(
            0,
            straddle_r,
            DiagnosticSeverity::Warning,
            "W2",
            "w".to_owned(),
        )],
        None,
        Vec::new(),
        Vec::new(),
        Vec::new(),
        None,
        None,
        Some(preedit_str),
        theme,
        &sheet,
    );
    assert_eq!(mid.text, format!("ab\r\nc{preedit_str}d ef"));
    // Range before preedit (`ab`: 0..2) is unchanged.
    assert!(
        mid.highlights
            .iter()
            .any(|(r, c)| *r == (0..2) && *c == theme.find_match)
    );
    // Straddling range (`cd`: 4..6 split at 5) becomes 4..5 and (5 + pre_len)..(6 + pre_len).
    assert!(
        mid.highlights
            .iter()
            .any(|(r, c)| *r == (4..5) && *c == theme.find_active)
    );
    assert!(
        mid.highlights
            .iter()
            .any(|(r, c)| *r == ((5 + pre_len)..(6 + pre_len)) && *c == theme.find_active)
    );
    // Range after preedit (`ef`: 7..9) shifts by `pre_len`.
    assert!(
        mid.highlights
            .iter()
            .any(|(r, c)| *r == ((7 + pre_len)..(9 + pre_len)) && *c == theme.find_match)
    );
    // Cancelling preedit (`None`) restores original source mapping (`cd` at 4..6, `ef` at 7..9).
    let cancelled = leaf_display(
        leaf2,
        Some(BufferOffset::new(5)),
        ProjectionPolicy::LiveWysiwyg,
        &(BufferOffset::new(4)..BufferOffset::new(6)),
        &[(BufferOffset::new(7)..BufferOffset::new(9), true)],
        &[],
        &[],
        None,
        Vec::new(),
        Vec::new(),
        Vec::new(),
        None,
        None,
        None,
        theme,
        &sheet,
    );
    assert_eq!(cancelled.text, crlf_src);
    assert!(
        cancelled
            .highlights
            .iter()
            .any(|(r, c)| *r == (4..6) && *c == theme.selection)
    );
    assert!(
        cancelled
            .highlights
            .iter()
            .any(|(r, c)| *r == (7..9) && *c == theme.find_active)
    );
}

#[test]
fn issue_487_nested_list_keyboard_flow_tab_focus_retention_and_left_right_motion() {
    let (temp, mut state) = workspace();
    write(&temp, "list.md", "- item 1");
    let doc_id = state.open_markdown("list.md").unwrap();
    assert!(state.set_projection(ProjectionPolicy::LiveWysiwyg));
    let mut rt = runtime(state);
    // Focus the editor and move caret to end of `- item 1`.
    rt.update(|s, tx| {
        s.select_buffer_range(BufferOffset::new(8)..BufferOffset::new(8), false);
        tx.focus(EDITOR_KEY, false);
    });
    rt.frame(0.0);

    let press = |rt: &mut Runtime<WorkbenchState>, key: Key, shift: bool| {
        rt.key(KeyEvent {
            key,
            mods: Mods {
                shift,
                ..Mods::default()
            },
        });
        rt.frame(1.0 / 60.0);
    };

    // 1. Enter -> Tab nests the empty sibling immediately without losing editor focus!
    press(&mut rt, Key::Enter, false);
    assert_eq!(
        rt.state.document_text(doc_id).as_deref(),
        Some("- item 1\n- ")
    );
    assert!(rt.state.window().editor_focused);

    press(&mut rt, Key::Tab, false);
    assert_eq!(
        rt.state.document_text(doc_id).as_deref(),
        Some("- item 1\n  - ")
    );
    assert!(
        rt.state.window().editor_focused,
        "Tab on empty list item must keep EDITOR_KEY focused"
    );
    // Both level-1 `•` and level-2 `◦` bullets must render in Live Preview!
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(
        texts.iter().any(|t| t == "•"),
        "missing level-1 bullet: {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t == "◦"),
        "missing level-2 bullet: {texts:?}"
    );

    // 2. Type `sub 1`, Enter, Tab -> level 3 (`    - `) with `▪` bullet!
    press(&mut rt, Key::Text("sub 1".to_owned()), false);
    press(&mut rt, Key::Enter, false);
    press(&mut rt, Key::Tab, false);
    assert_eq!(
        rt.state.document_text(doc_id).as_deref(),
        Some("- item 1\n  - sub 1\n    - ")
    );
    assert!(rt.state.window().editor_focused);
    let texts_l3: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(
        texts_l3.iter().any(|t| t == "▪"),
        "missing level-3 bullet: {texts_l3:?}"
    );

    // 3. Type `x` then Backspace -> stays level-3 empty item, never collapses into `sub 1`.
    press(&mut rt, Key::Text("x".to_owned()), false);
    press(&mut rt, Key::Backspace, false);
    assert_eq!(
        rt.state.document_text(doc_id).as_deref(),
        Some("- item 1\n  - sub 1\n    - ")
    );

    // 4. Shift+Enter inserts a soft continuation line inside `sub 1` (no new bullet).
    press(&mut rt, Key::Backspace, false);
    // Outdent / remove empty item back to end of `sub 1` and test soft_enter cleanly.
    rt.update(|s, _| {
        s.select_buffer_range(BufferOffset::new(18)..BufferOffset::new(18), false);
    });
    rt.frame(0.0);
    press(&mut rt, Key::Enter, true);
    assert!(
        rt.state
            .document_text(doc_id)
            .as_deref()
            .is_some_and(|t| t.starts_with("- item 1\n  - sub 1\n    ")),
        "Shift+Enter inside level-2 item must insert continuation indent, got {:?}",
        rt.state.document_text(doc_id)
    );

    // 5. Pressing Tab on first item or Shift+Tab on top-level item must NOT blur EDITOR_KEY.
    rt.update(|s, tx| {
        s.select_buffer_range(BufferOffset::new(2)..BufferOffset::new(2), false);
        tx.focus(EDITOR_KEY, false);
    });
    rt.frame(0.0);
    press(&mut rt, Key::Tab, false);
    assert!(
        rt.state.window().editor_focused,
        "Tab on first list item must not steal focus from EDITOR_KEY"
    );
    press(&mut rt, Key::Tab, true);
    assert!(
        rt.state.window().editor_focused,
        "Shift+Tab on top-level list item must not steal focus from EDITOR_KEY"
    );

    // 6. Left arrow at start of first list item (`- |item 1`, offset 2) must NOT trap at invisible offset 0!
    press(&mut rt, Key::Left, false);
    let caret_after_left = rt
        .state
        .workspace
        .document(doc_id)
        .and_then(|d| d.pane(rt.state.window().active_pane_id(doc_id)?))
        .map(|p| p.selections().primary().head.get());
    assert_eq!(
        caret_after_left,
        Some(2),
        "Left at `- |item 1` must not drop onto invisible offset 0"
    );

    // 7. Right from end of `- item 1|` (offset 8) lands directly at `  - |sub 1` (offset 13),
    //    and Left from `  - |sub 1` (offset 13) returns directly to `- item 1|` (offset 8).
    rt.update(|s, _| {
        s.select_buffer_range(BufferOffset::new(8)..BufferOffset::new(8), false);
    });
    rt.frame(0.0);
    press(&mut rt, Key::Right, false);
    let after_right = rt
        .state
        .workspace
        .document(doc_id)
        .and_then(|d| d.pane(rt.state.window().active_pane_id(doc_id)?))
        .map(|p| p.selections().primary().head.get());
    assert_eq!(after_right, Some(13));

    press(&mut rt, Key::Left, false);
    let back_left = rt
        .state
        .workspace
        .document(doc_id)
        .and_then(|d| d.pane(rt.state.window().active_pane_id(doc_id)?))
        .map(|p| p.selections().primary().head.get());
    assert_eq!(back_left, Some(8));
}

#[test]
fn issue_487_code_block_tab_and_ime_tab_preserve_editor_focus() {
    let (temp, mut state) = workspace();
    write(&temp, "code.md", "```rust\nlet x = 1;\n```\n");
    let doc_id = state.open_markdown("code.md").unwrap();
    assert!(state.set_projection(ProjectionPolicy::LiveWysiwyg));
    let mut rt = rune::App::new(rune::AppSpec::new(
        "Pica issue 487 IME & Tab test",
        (900.0, 650.0),
        || unreachable!("init provides workbench fixture"),
        view,
    ))
    .init(move || state)
    .on_ime(crate::input::ime)
    .args(Vec::<String>::new())
    .headless_runtime((900.0, 650.0), Env::new(true, 1.0));
    rt.frame(0.0);
    rt.update(|s, tx| {
        s.select_buffer_range(BufferOffset::new(8)..BufferOffset::new(8), false);
        tx.focus(EDITOR_KEY, false);
    });
    rt.frame(0.0);

    // Tab inside fenced code block indents by 2 spaces and keeps focus.
    rt.key(KeyEvent::from(Key::Tab));
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.document_text(doc_id).as_deref(),
        Some("```rust\n  let x = 1;\n```\n")
    );
    assert!(rt.state.window().editor_focused);

    // Shift+Tab outdents back to column 0 and keeps focus even on second clamped Shift+Tab.
    for _ in 0..2 {
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods {
                shift: true,
                ..Mods::default()
            },
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.state.window().editor_focused);
    }
    assert_eq!(
        rt.state.document_text(doc_id).as_deref(),
        Some("```rust\nlet x = 1;\n```\n")
    );

    // Active IME composition + Tab must neither cancel composition nor blur editor.
    rt.ime(rune::Ime::Enabled);
    rt.ime(rune::Ime::Preedit(
        "中文".to_owned(),
        Some((6, 6)),
        Vec::new(),
    ));
    rt.frame(1.0 / 60.0);
    rt.key(KeyEvent::from(Key::Tab));
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.composition_text(), Some("中文"));
    assert!(rt.state.window().editor_focused);
}

#[test]
fn issue_488_nested_quotes_callouts_collapsible_toggle_and_container_hr() {
    let (temp, mut state) = workspace();
    write(
        &temp,
        "quotes.md",
        concat!(
            "> [!NOTE]- 折叠标题\n",
            "> 隐藏正文内容\n\n",
            "> 外层引用\n",
            "> > 内层嵌套引用\n\n",
            "> [!TIP]\n",
            "> > 卡片内引用\n\n",
            "> ---\n",
        ),
    );
    let doc_id = state.open_markdown("quotes.md").unwrap();
    assert!(state.set_projection(ProjectionPolicy::LiveWysiwyg));
    let mut rt = runtime(state);
    // Move caret out of the collapsible callout onto the last block so it stays collapsed by default.
    let end_off = rt.state.document_text(doc_id).unwrap().len();
    rt.update(|s, _| {
        s.select_buffer_range(
            BufferOffset::new(end_off)..BufferOffset::new(end_off),
            false,
        );
    });
    rt.frame(0.0);

    // Collapsible callout (`[!NOTE]-`) hides body by default and shows fold button.
    assert!(has_key(&rt, "callout-fold-b0"));
    assert!(
        !rt.elements().iter().any(|e| e
            .text
            .as_deref()
            .is_some_and(|t| t.contains("隐藏正文内容"))),
        "default-collapsed `[!NOTE]-` callout must hide body until expanded"
    );

    // Click fold chevron -> body expands cleanly!
    rt.click("callout-fold-b0");
    rt.frame(1.0 / 60.0);
    assert!(
        rt.elements().iter().any(|e| e
            .text
            .as_deref()
            .is_some_and(|t| t.contains("隐藏正文内容"))),
        "clicking callout fold button must reveal body"
    );

    // Nested quote leaf (`> > 内层嵌套引用`) must be indented strictly deeper than outer quote (`> 外层引用`)!
    let outer_q = rt
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref().is_some_and(|t| t.contains("外层引用")))
        .expect("outer quote leaf");
    let inner_q = rt
        .elements()
        .into_iter()
        .find(|e| {
            e.text
                .as_deref()
                .is_some_and(|t| t.contains("内层嵌套引用"))
        })
        .expect("inner quote leaf");
    assert!(
        inner_q.rect[0] > outer_q.rect[0] + 10.0,
        "nested quote x={} must be strictly indented past outer quote x={}",
        inner_q.rect[0],
        outer_q.rect[0]
    );
}

#[test]
fn issue_489_math_nested_prefix_stripping_paren_inline_bracket_block_and_multi_tag() {
    use crate::rich_islands::{block_math_body_text, inline_math_spans, strip_latex_tag};

    // 1. `\(...\)` must be inline (`display == false`), while `$$ ... $$` is display (`display == true`).
    let src = "行内 \\(a + b\\) 与单行 $$ E = mc^2 $$\n";
    let rope = pica_buffer::Rope::from(src);
    let tree = pica_markdown::SyntaxTree::parse(&rope, pica_markdown::DialectFlags::pica());
    let map = pica_editor::ViewportProjection::new(
        &rope,
        &tree,
        ProjectionPolicy::LiveWysiwyg,
        &[],
        None,
    );
    let block = pica_editor::present_block(&rope, &tree, &map, 0).unwrap();
    let spans = inline_math_spans(&rope, &block.leaves[0].runs);
    assert_eq!(
        spans.len(),
        2,
        "expected both \\(...\\) and $$ ... $$ spans"
    );
    assert!(
        !spans[0].display,
        "\\(a + b\\) must be classified as inline (display == false)"
    );
    assert!(
        spans[1].display,
        "$$ E = mc^2 $$ must be classified as display (display == true)"
    );

    // 2. Blockquote-nested `$$...$$` and `\[...\]` strip all `> ` container prefixes cleanly.
    for nested_math in [
        "> $$\n> x^2 + y^2\n> = z^2\n> $$\n",
        "> \\[\n> x^2 + y^2\n> = z^2\n> \\]\n",
    ] {
        let r = pica_buffer::Rope::from(nested_math);
        let t = pica_markdown::SyntaxTree::parse(&r, pica_markdown::DialectFlags::pica());
        let m =
            pica_editor::ViewportProjection::new(&r, &t, ProjectionPolicy::LiveWysiwyg, &[], None);
        let b = pica_editor::present_block(&r, &t, &m, 0).unwrap();
        let body = block_math_body_text(&r, &b.leaves[0].runs).expect("math body");
        assert!(
            !body.contains('>'),
            "nested math body must not contain quote prefix `>`: {body:?}"
        );
        assert!(body.contains("x^2 + y^2") && body.contains("= z^2"));
    }

    // 3. Multi-`\tag{}` extraction & stripping handles every tag in multi-line align.
    let aligned = "a = b \\tag{1} \\\\\nc = d \\tag*{2a}";
    assert_eq!(extract_latex_tag(aligned).as_deref(), Some("(1), 2a"));
    let stripped = strip_latex_tag(aligned);
    assert!(
        !stripped.contains("\\tag"),
        "leftover \\tag in {stripped:?}"
    );
    assert!(stripped.contains("a = b") && stripped.contains("c = d"));

    // 4. Prefetch picks up `\(...\)` and `\[...\]` blocks that contain zero `$` characters.
    let no_dollar = "段落含 \\(\\alpha + \\beta\\)\n\n\\[\nE = mc^2\n\\]\n";
    let r = pica_buffer::Rope::from(no_dollar);
    let t = pica_markdown::SyntaxTree::parse(&r, pica_markdown::DialectFlags::pica());
    let theme = WorkbenchTheme::new(false);
    let sheet = DocumentStyleSheet::resolve(
        theme,
        &pica_settings::TypographySettings::default(),
        &pica_settings::SyntaxStylesSettings::default(),
    );
    let keys =
        crate::rich_islands::extract_math_keys_with_sheet(&r, &t, 0..10, theme, &sheet, 1.0, 16);
    assert_eq!(
        keys.len(),
        2,
        "prefetch must discover both \\(...\\) and \\[...\\] without `$`: {keys:?}"
    );
}

#[test]
fn issue_487_ordered_paren_delimiter_and_completed_task_rendering() {
    let (temp, mut state) = workspace();
    write(
        &temp,
        "tasks.md",
        "1) 第一条\n2) 第二条\n\n- [x] 已完成事项\n- [ ] 待办事项\n",
    );
    let doc_id = state.open_markdown("tasks.md").unwrap();
    assert!(state.set_projection(ProjectionPolicy::LiveWysiwyg));
    let mut rt = runtime(state);
    rt.frame(0.0);

    // Ordered `)` delimiter renders as `1)` / `2)`, not `1.` / `2.`.
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(
        texts.iter().any(|t| t == "1)"),
        "expected `1)` marker: {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t == "2)"),
        "expected `2)` marker: {texts:?}"
    );

    // Clicking the completed task checkbox toggles `[x]` -> `[ ]` and keeps focus on EDITOR_KEY.
    let cb_key = rt
        .elements()
        .into_iter()
        .find(|e| e.role == "checkbox" && e.label.as_deref() == Some("Completed task"))
        .and_then(|e| e.key)
        .expect("checked task checkbox");
    rt.click(&cb_key);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state
            .document_text(doc_id)
            .as_deref()
            .is_some_and(|t| t.contains("- [ ] 已完成事项")),
        "clicking checkbox must toggle task"
    );
    assert!(
        rt.state.window().editor_focused,
        "clicking task checkbox must refocus EDITOR_KEY"
    );
}

#[test]
fn issue_496_inline_math_uses_native_inline_image_with_bleed_and_click_reveal() {
    let (temp, mut state) = workspace();
    let src = "普通文本段落\n\n前面有文字 $x^2 + 1$ 后面有文字\n";
    write(&temp, "math.md", src);
    let doc_id = state.open_markdown("math.md").unwrap();
    assert!(state.set_projection(ProjectionPolicy::LiveWysiwyg));
    // Place caret on block 0 so block 2's `$x^2 + 1$` stays unrevealed and renders inline.
    let (sheet, scale) = {
        let view = state.view(Some(crate::state::MAIN_WINDOW_KEY)).unwrap();
        (
            crate::settings_host::applied_stylesheet(&view, false),
            view.window.display_scale.max(1.0),
        )
    };
    let math_size = sheet.inline_math_size(&LeafKind::Paragraph);
    let math_color = sheet.block_for_leaf(&LeafKind::Paragraph).color;
    assert!(
        inline_math_image_sized_mode(
            &state.app.islands.math,
            "x^2 + 1",
            false,
            math_size,
            math_color,
            scale,
            true,
        )
        .is_some(),
        "immediate inline math raster must produce an InlineImage"
    );

    let mut rt = runtime(state);
    rt.frame(0.0);
    // Single-line inline math uses native `El::inline_image` (zero `inline-math-*` child box elements).
    assert!(
        !rt.elements().iter().any(|e| {
            e.key
                .as_deref()
                .is_some_and(|k| k.starts_with("inline-math-"))
        }),
        "single-line inline math must not mount InlineBox `inline-math-*` wrapper elements"
    );
    // Its host paragraph height stays compact (bleed absorbs RASTER_MARGIN_PT).
    let plain_leaf = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("leaf-b0-0"))
        .expect("plain paragraph leaf");
    let math_leaf = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("leaf-b2-0"))
        .expect("math paragraph leaf");
    assert!(
        (math_leaf.rect[3] - plain_leaf.rect[3]).abs() <= 4.0,
        "simple inline formula `$x^2 + 1$` must not noticeably inflate paragraph line height (plain={}, math={})",
        plain_leaf.rect[3],
        math_leaf.rect[3]
    );
    // Clicking near the middle of the inline formula reveals `$x^2 + 1$` and mounts its micro-popover.
    let math_mid_x = math_leaf.rect[0] + math_leaf.rect[2] * 0.14;
    let math_mid_y = math_leaf.rect[1] + math_leaf.rect[3] * 0.5;
    rt.pointer_down(math_mid_x, math_mid_y);
    rt.pointer_up(math_mid_x, math_mid_y);
    for _ in 0..8 {
        rt.frame(1.0 / 60.0);
    }
    let head = rt
        .state
        .document_and_pane(doc_id)
        .unwrap()
        .1
        .selections()
        .primary()
        .head
        .get();
    assert!(
        head >= src.find("前面有文字").unwrap(),
        "clicking inline-math leaf must land caret inside paragraph 2, got {head}"
    );
}
