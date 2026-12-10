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
