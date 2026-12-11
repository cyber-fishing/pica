//! Native Rune windows over one shared Pica workspace.
//!
//! Every window has independent tabs, panes and transient input state, while
//! canonical documents, undo and dirty revisions remain in one `WorkspaceSession`.
//! Rune's window key selects the routed state; it is never a document identity.

use std::time::Instant;

use pica_workbench::quit::{QuitAttempt, QuitDecision, QuitInput};
use rune::{
    App, AppSpec, CloseResponse, Cursor, El, Key, KeyEvent, QuitReason, QuitResponse,
    SharedWindowSpec, TextStyle, Tx, icon, row, text,
};
use rune_kit::{ControlSize, IconButton, IconButtonVariant, glyphs};

use crate::commands::CommandEffect;
use crate::menus::MenuCommand;
use crate::state::{MAIN_WINDOW_KEY, WindowHost, WorkbenchState};
use crate::theme::{WorkbenchTheme, focus_color};
use crate::workbench_host::{dispatch_action_id, dispatch_command_effect, dispatch_menu_command};
use crate::{input, view};

/// Default full workbench window size in logical points.
pub(crate) const WORKBENCH_DEFAULT_SIZE: (f32, f32) = (1200.0, 800.0);
/// Minimum full workbench window size in logical points.
pub(crate) const WORKBENCH_MIN_SIZE: (f32, f32) = (640.0, 420.0);
/// Compact initial startup Launcher window size in logical points (Spotlight / JetBrains style).
pub(crate) const LAUNCHER_WINDOW_SIZE: (f32, f32) = (560.0, 500.0);
/// Minimum compact Launcher window size in logical points.
pub(crate) const LAUNCHER_MIN_SIZE: (f32, f32) = (460.0, 360.0);
/// Unified titlebar band height in points (centres macOS traffic lights and
/// matches Windows/Wayland caption buttons via `App::titlebar` + `WindowTitlebar`).
pub(crate) const TITLEBAR_HEIGHT: f32 = 40.0;

/// Total height of the titlebar band in view points, including any revealed
/// macOS native full-screen top inset (`chrome_insets.top`).
///
/// `rune_kit::WindowTitlebar` uses border-box sizing (`.h(height).pt(top_pad)`),
/// so `chrome_insets.top` must be added to the base band height rather than
/// taken out of it; otherwise revealing the macOS full-screen menu bar and
/// detached titlebar crushes the tab strip to `40 - 28 = 12 pt`.
pub(crate) fn titlebar_band_height(chrome_insets: rune::ChromeInsets) -> f32 {
    let base = if chrome_insets.height > 0.0 {
        chrome_insets.height
    } else {
        TITLEBAR_HEIGHT
    };
    let top = if chrome_insets.top.is_finite() {
        chrome_insets.top.max(0.0)
    } else {
        0.0
    };
    base + top
}
pub(crate) const NEW_WINDOW_KEY: &str = "new-workspace-window";
pub(crate) const COMMANDS_KEY: &str = "open-command-palette";
pub(crate) const TITLEBAR_SIDEBAR_KEY: &str = "titlebar-toggle-sidebar";
pub(crate) const INSPECTOR_TOGGLE_KEY: &str = "toggle-outline-inspector";

/// Resolves the target full workbench window size from persisted `AppState`,
/// falling back cleanly to [`WORKBENCH_DEFAULT_SIZE`].
pub(crate) fn saved_workbench_window_size(state: &WorkbenchState) -> (f32, f32) {
    if !state.isolated {
        state
            .windows
            .get(MAIN_WINDOW_KEY)
            .and_then(|w| w.sub.session_persistence.app_state.window)
            .filter(|f| {
                f.rect.width.is_finite()
                    && f.rect.height.is_finite()
                    && f.rect.width >= WORKBENCH_MIN_SIZE.0
                    && f.rect.height >= WORKBENCH_MIN_SIZE.1
            })
            .map_or(WORKBENCH_DEFAULT_SIZE, |f| {
                (
                    f.rect.width.clamp(WORKBENCH_MIN_SIZE.0, 3840.0),
                    f.rect.height.clamp(WORKBENCH_MIN_SIZE.1, 2160.0),
                )
            })
    } else {
        WORKBENCH_DEFAULT_SIZE
    }
}

/// Synchronizes the main OS window geometry between compact Launcher dimensions
/// ([`LAUNCHER_WINDOW_SIZE`]) and full Workbench / Settings dimensions whenever
/// `has_workspace` or launcher-mode Settings visibility changes.
pub(crate) fn sync_launcher_window_size(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) {
    if window_key != MAIN_WINDOW_KEY {
        return;
    }
    let Some((was_compact, settings_open)) = state
        .windows
        .get(window_key)
        .map(|w| (w.compact_launcher_window, w.settings_panel.is_open()))
    else {
        return;
    };
    let want_compact = !state.has_workspace && !settings_open;
    if was_compact == want_compact {
        return;
    }
    if let Some(w) = state.windows.get_mut(window_key) {
        w.compact_launcher_window = want_compact;
    }
    if want_compact {
        tx.set_full_screen(false);
        tx.set_window_size_limits(Some(LAUNCHER_MIN_SIZE), None);
        tx.resize_window(LAUNCHER_WINDOW_SIZE);
        tx.center_window();
        tx.focus_when_shown(crate::view::LAUNCHER_FILTER_KEY, false);
    } else {
        let target = saved_workbench_window_size(state);
        tx.set_window_size_limits(Some(WORKBENCH_MIN_SIZE), None);
        tx.resize_window(target);
        tx.center_window();
    }
}

/// Builds the primary application and its shared-window lifecycle hooks.
pub(crate) fn app(mut state: WorkbenchState) -> App<WorkbenchState> {
    crate::menus::install_rune_labels();
    state.app._rest_hook_token = Some(crate::rich_islands::register_rest_hook(
        state.app.islands.clone(),
    ));
    let perf_monitor = state.app.perf_monitor.clone();
    let perf_ready = perf_monitor.clone();
    let perf_obs = perf_monitor.clone();
    let perf_gate = perf_monitor.gate();
    let first_frame_ready = std::sync::Arc::clone(&state.app.first_frame_ready);
    let app_handle_slot = std::rc::Rc::clone(&state.app.app_handle);
    let keybindings = state.app.keybindings.borrow().clone();
    let initial_snapshot = crate::workbench_host::build_menu_snapshot(&state, MAIN_WINDOW_KEY);
    state.app.last_menu_signature = Some(crate::workbench_host::menu_snapshot_signature(
        &state,
        MAIN_WINDOW_KEY,
        &initial_snapshot,
    ));
    let starts_in_launcher = !state.has_workspace;
    let initial_size = if starts_in_launcher {
        LAUNCHER_WINDOW_SIZE
    } else {
        saved_workbench_window_size(&state)
    };
    let initial_min_size = if starts_in_launcher {
        LAUNCHER_MIN_SIZE
    } else {
        WORKBENCH_MIN_SIZE
    };
    let mut spec = AppSpec::new(
        "Pica",
        initial_size,
        || unreachable!("App::init installs the opened workbench state"),
        view::view,
    );
    // Background search/outline workers wake the app through the setup waker
    // and report through each window's poll.
    spec.setup = Some(crate::state::setup);
    spec.poll = Some(crate::state::poll);
    let register_global_hotkey = !state.isolated && !rune::is_headless();
    let mut app = App::new(spec)
        .init(move || state)
        .window_options(rune::WindowOptions {
            min_size: Some(initial_min_size),
            ..rune::WindowOptions::default()
        })
        .centered()
        .titlebar(rune::Titlebar::new(TITLEBAR_HEIGHT))
        // Critically damped analytic spring preserves velocity across continuous wheel
        // ticks for seamless, uninterrupted scrolling without ease-in-out hiccups.
        .wheel_glide(true)
        .wheel_curve(rune::WheelCurve::FastStart)
        .trim_c_heap_at_rest(true)
        .on_ready(move |_window_handle| {
            first_frame_ready.store(true, std::sync::atomic::Ordering::Release);
            if let Some(age) = rune::process_age() {
                perf_ready.record_ready_ms(age.as_secs_f64() * 1000.0);
            }
        })
        .on_frame_observation_when(perf_gate, move |obs| {
            perf_obs.record_observation(obs);
        })
        .on_ime(input::ime::<WorkbenchState>)
        .on_key_capture(command_key_capture)
        .on_open_files(handle_open_files)
        .on_open_url(handle_open_url)
        .on_close_request(close_request)
        .on_quit_request_with_reason(quit_request);
    if register_global_hotkey {
        app = app.global_shortcut_named(
            "alt+shift+n",
            "pica.quick_note",
            "New Pica Quick Note",
            handle_global_quick_note,
        );
    }
    for item in crate::menus::native_menu_items::<WorkbenchState>(
        &initial_snapshot,
        &keybindings,
        |s, cmd, tx| {
            let key = WorkbenchState::event_key(tx).to_owned();
            dispatch_menu_command(s, &key, cmd, tx);
        },
    ) {
        app = app.menu_item(item);
    }
    *app_handle_slot.borrow_mut() = Some(app.handle());
    app
}

fn handle_global_quick_note(state: &mut WorkbenchState, tx: &mut Tx) {
    let key = MAIN_WINDOW_KEY;
    crate::workbench_host::start_quick_note(state, key, tx);
    tx.focus_window(key);
}

fn handle_open_files(state: &mut WorkbenchState, paths: &[std::path::PathBuf], tx: &mut Tx) {
    let key = WorkbenchState::event_key(tx).to_owned();
    for path in paths {
        crate::workbench_host::open_recent_path(state, &key, path, tx);
    }
    tx.focus_window(&key);
}

fn handle_open_url(state: &mut WorkbenchState, url: &str, tx: &mut Tx) {
    let key = WorkbenchState::event_key(tx).to_owned();
    if let Some(path) = parse_file_url_or_path(url) {
        crate::workbench_host::open_recent_path(state, &key, &path, tx);
        tx.focus_window(&key);
    }
}

pub(crate) fn parse_file_url_or_path(raw: &str) -> Option<std::path::PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix("file://") {
        let path_part = rest.strip_prefix("localhost").unwrap_or(rest);
        let decoded = percent_decode_utf8(path_part)?;
        return Some(std::path::PathBuf::from(decoded));
    }
    let path = std::path::PathBuf::from(trimmed);
    path.is_absolute().then_some(path)
}

fn percent_decode_utf8(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn shared_window(key: String) -> SharedWindowSpec<WorkbenchState> {
    SharedWindowSpec::new(
        key.clone(),
        format!("Pica — workspace {key}"),
        WORKBENCH_DEFAULT_SIZE,
        view::view,
    )
    .centered()
    .titlebar(rune::Titlebar::new(TITLEBAR_HEIGHT))
    .on_ime(input::ime::<WorkbenchState>)
    .on_key_capture(command_key_capture)
    .on_close_request(close_request)
    .on_open_failed(window_open_failed)
    .on_close(close_window)
    .poll(crate::state::poll)
}

fn command_key_capture(state: &mut WorkbenchState, event: &KeyEvent, tx: &mut Tx) -> bool {
    let key = WorkbenchState::event_key(tx).to_owned();

    // Never intercept chords or Escape while a ShortcutRecorder in Settings is recording.
    if state
        .windows
        .get(&key)
        .is_some_and(|w| w.settings_panel.is_open() && w.settings_panel.is_recording_shortcut())
    {
        return false;
    }

    // 0. Keyboard navigation & Escape dismissal for lightweight popovers / modals.
    if !event.mods.cmd && !event.mods.ctrl && !event.mods.alt && !event.mods.logo {
        if matches!(event.key, Key::Escape)
            && let Some(w) = state.windows.get_mut(&key)
            && (w.sub.tab_context_menu.take().is_some()
                || w.sub.tab_overflow_open.take().is_some()
                || w.sub.location_siblings.take().is_some()
                || w.sub.quickfix_popover.take().is_some()
                || w.sub.definition_popover.take().is_some()
                || std::mem::take(&mut w.sub.glossary_browser.open)
                || w.sub.move_to_workspace_modal.take().is_some())
        {
            return true;
        }
        if state
            .windows
            .get(&key)
            .is_some_and(|w| w.sub.location_siblings.is_some())
        {
            match event.key {
                Key::Down | Key::Up => {
                    if let Some(w) = state.windows.get_mut(&key)
                        && let Some(pop) = w.sub.location_siblings.as_mut()
                        && !pop.entries.is_empty()
                    {
                        let len = pop.entries.len();
                        pop.selected = if matches!(event.key, Key::Down) {
                            (pop.selected + 1) % len
                        } else {
                            (pop.selected + len - 1) % len
                        };
                        tx.scroll_into_view(format!("location-sibling-{}", pop.selected));
                    }
                    return true;
                }
                Key::Enter | Key::Right => {
                    let chosen = state.windows.get(&key).and_then(|w| {
                        let pop = w.sub.location_siblings.as_ref()?;
                        pop.entries
                            .get(pop.selected)
                            .map(|e| (e.rel_path.clone(), e.is_dir))
                    });
                    if let Some((rel, is_dir)) = chosen {
                        if is_dir {
                            crate::workbench_host::open_location_siblings_popover(
                                state, &key, &rel, None,
                            );
                        } else if matches!(event.key, Key::Enter) {
                            if let Some(w) = state.windows.get_mut(&key) {
                                w.sub.location_siblings = None;
                            }
                            let _ = crate::workbench_host::open_workspace_path_interactive(
                                state, &key, &rel, false, tx,
                            );
                        }
                    }
                    return true;
                }
                Key::Backspace | Key::Left => {
                    let parent = state.windows.get(&key).and_then(|w| {
                        let pop = w.sub.location_siblings.as_ref()?;
                        (!pop.dir.is_empty()).then(|| {
                            pop.dir
                                .rsplit_once('/')
                                .map_or_else(String::new, |(p, _)| p.to_owned())
                        })
                    });
                    if let Some(parent_dir) = parent {
                        crate::workbench_host::open_location_siblings_popover(
                            state,
                            &key,
                            &parent_dir,
                            None,
                        );
                    }
                    return true;
                }
                _ => {}
            }
        }
    }

    // 0b. Keyboard-first navigation (`↑`/`↓`/`Tab`/`Enter`/`Esc`) on the compact Launcher.
    if !state.has_workspace && crate::view::handle_launcher_key(state, &key, event, tx) {
        return true;
    }

    let primary = if cfg!(any(target_os = "macos", target_os = "ios")) {
        event.mods.cmd && !event.mods.ctrl
    } else {
        event.mods.ctrl
    };

    // 1. User-rebindable product actions (`keybindings.toml`, single- and multi-stroke
    //    chords) ALWAYS take precedence over built-in hardcoded shortcuts.
    let chord_match = state
        .app
        .keybindings
        .borrow_mut()
        .match_key_event(event, Instant::now());
    match chord_match {
        crate::keybindings::ChordMatch::Matched(action_id) => {
            if !tx.key_repeat() {
                dispatch_action_id(state, &key, &action_id, tx);
            }
            return true;
        }
        crate::keybindings::ChordMatch::PendingPrefix => {
            return true;
        }
        crate::keybindings::ChordMatch::None => {}
    }

    // 2. Non-primary global navigation / rename keys.
    if !primary && !event.mods.cmd && !event.mods.ctrl && !event.mods.logo {
        // Alt+Left / Alt+Right navigate history on Linux/Windows (and macOS fallback).
        if event.mods.alt && !event.mods.shift {
            match event.key {
                Key::Left => {
                    dispatch_menu_command(state, &key, MenuCommand::GoBack, tx);
                    return true;
                }
                Key::Right => {
                    dispatch_menu_command(state, &key, MenuCommand::GoForward, tx);
                    return true;
                }
                _ => {}
            }
        }
        // F2 renames the active entry when no blocking modal/palette/settings/find is open.
        if !event.mods.alt
            && !event.mods.shift
            && matches!(event.key, Key::Function(2))
            && state.windows.get(&key).is_some_and(|w| {
                !w.palette.is_open()
                    && !w.find.is_open()
                    && !w.settings_panel.is_open()
                    && !w.sub.quick_open.is_open()
                    && !w.sub.files_panel.has_active_dialog()
                    && w.sub.unsaved_prompt.is_none()
            })
        {
            if !tx.key_repeat() {
                dispatch_menu_command(state, &key, MenuCommand::RenameEntry, tx);
            }
            return true;
        }
    }

    // 3. Mod+Alt+Right -> Focus Next Split Pane.
    if primary
        && event.mods.alt
        && !event.mods.shift
        && !event.mods.logo
        && matches!(event.key, Key::Right)
    {
        dispatch_menu_command(state, &key, MenuCommand::FocusNextPane, tx);
        return true;
    }

    // Extract ASCII command char from either `Key::Command(ch)` or `Key::Text(s)` while
    // `primary` is held (platform backends vary for punctuation like `[`, `]`, `\`).
    let primary_char = match &event.key {
        Key::Command(ch) => Some(ch.to_ascii_lowercase()),
        Key::Text(s) if s.chars().count() == 1 => s.chars().next().map(|c| c.to_ascii_lowercase()),
        _ => None,
    };

    // 4. Built-in workbench global primary-modifier shortcuts.
    if primary
        && !event.mods.alt
        && !event.mods.logo
        && let Some(command) = primary_char
    {
        match (command, event.mods.shift) {
            ('p', true) | ('k', false) => {
                if tx.key_repeat() {
                    return true;
                }
                let Some(palette) = state.palette_mut(&key) else {
                    return false;
                };
                if command == 'k' && palette.is_open() {
                    palette.close();
                } else {
                    palette.open();
                    tx.focus(crate::commands::QUERY_KEY, false);
                }
                return true;
            }
            ('p', false) => {
                if !tx.key_repeat() {
                    dispatch_command_effect(state, &key, CommandEffect::QuickOpen, tx);
                }
                return true;
            }
            (',', false) => {
                if !tx.key_repeat() {
                    dispatch_command_effect(state, &key, CommandEffect::Settings, tx);
                }
                return true;
            }
            ('n', false) => {
                if !tx.key_repeat() {
                    dispatch_menu_command(state, &key, MenuCommand::NewFile, tx);
                }
                return true;
            }
            ('o', false) => {
                if !tx.key_repeat() {
                    dispatch_menu_command(state, &key, MenuCommand::OpenFolder, tx);
                }
                return true;
            }
            ('o', true) => {
                if !tx.key_repeat() {
                    dispatch_menu_command(state, &key, MenuCommand::OpenFile, tx);
                }
                return true;
            }
            ('s', false) => {
                if state.windows.get(&key).is_some_and(|w| {
                    !w.settings_panel.is_open()
                        && !w.palette.is_open()
                        && !w.sub.quick_open.is_open()
                        && !w.sub.export_panel.is_open()
                        && !w.sub.files_panel.has_active_dialog()
                }) {
                    if !tx.key_repeat() {
                        dispatch_menu_command(state, &key, MenuCommand::Save, tx);
                    }
                    return true;
                }
            }
            ('s', true) => {
                if !tx.key_repeat() {
                    dispatch_menu_command(state, &key, MenuCommand::SaveAs, tx);
                }
                return true;
            }
            ('w', false) => {
                if !tx.key_repeat() {
                    dispatch_menu_command(state, &key, MenuCommand::CloseTab, tx);
                }
                return true;
            }
            ('w', true) => {
                if !tx.key_repeat() {
                    dispatch_menu_command(state, &key, MenuCommand::ClosePane, tx);
                }
                return true;
            }
            ('q', false) => {
                if !tx.key_repeat() {
                    dispatch_menu_command(state, &key, MenuCommand::Quit, tx);
                }
                return true;
            }
            ('f', false) => {
                // Only intercept `Mod+F` globally when a PDF tab is active; Markdown
                // editor `input.rs` handles `Mod+F` directly so focus/tests stay unchanged.
                if state.windows.get(&key).is_some_and(|w| {
                    matches!(
                        w.sub.active_surface,
                        crate::workbench_host::ActiveSurface::Pdf(_)
                    )
                }) {
                    if !tx.key_repeat() {
                        dispatch_command_effect(state, &key, CommandEffect::Find, tx);
                    }
                    return true;
                }
            }
            ('b', true) => {
                if !tx.key_repeat() {
                    dispatch_command_effect(state, &key, CommandEffect::ToggleSidebar, tx);
                }
                return true;
            }
            ('n', true) => {
                if !tx.key_repeat() {
                    dispatch_command_effect(state, &key, CommandEffect::ToggleNotifications, tx);
                }
                return true;
            }
            ('t', true) => {
                if !tx.key_repeat() {
                    dispatch_command_effect(state, &key, CommandEffect::ReopenClosedTab, tx);
                }
                return true;
            }
            ('\\', false) => {
                if !tx.key_repeat() {
                    dispatch_command_effect(state, &key, CommandEffect::SplitRight, tx);
                }
                return true;
            }
            ('[', false) => {
                dispatch_menu_command(state, &key, MenuCommand::GoBack, tx);
                return true;
            }
            (']', false) => {
                dispatch_menu_command(state, &key, MenuCommand::GoForward, tx);
                return true;
            }
            ('[' | '{', true) => {
                dispatch_menu_command(state, &key, MenuCommand::PrevTab, tx);
                return true;
            }
            (']' | '}', true) => {
                dispatch_menu_command(state, &key, MenuCommand::NextTab, tx);
                return true;
            }
            ('=' | '+', false) | ('+', true) => {
                dispatch_menu_command(state, &key, MenuCommand::ZoomIn, tx);
                return true;
            }
            ('-', false) => {
                dispatch_menu_command(state, &key, MenuCommand::ZoomOut, tx);
                return true;
            }
            ('0', false) => {
                if !tx.key_repeat() {
                    dispatch_menu_command(state, &key, MenuCommand::ZoomReset, tx);
                }
                return true;
            }
            (d @ '1'..='9', false) => {
                let digit = d as u8 - b'0';
                if !state.has_workspace {
                    crate::view::activate_launcher_digit(state, &key, digit, tx);
                } else {
                    crate::workbench_host::activate_pane_digit(state, &key, digit, tx);
                }
                return true;
            }
            _ => {}
        }
    }

    false
}

fn autosave_window_before_prompt(state: &mut WorkbenchState, key: &str, all_workspace: bool) {
    let candidates: Vec<pica_workspace::DocumentId> = if all_workspace {
        state.workspace.open_documents().map(|(id, _)| id).collect()
    } else {
        state
            .windows
            .get(key)
            .map(|w| {
                w.pane
                    .tabs()
                    .tabs()
                    .iter()
                    .copied()
                    .filter(|&id| {
                        state
                            .workspace
                            .document(id)
                            .is_none_or(|doc| doc.pane_ids().count() <= 1)
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    if let Some(window) = state.windows.get_mut(key) {
        let files = window.settings_panel.applied_settings().files;
        let composing = window.composition_doc();
        let remaining = window.sub.autosave.autosave_before_prompt(
            &mut state.workspace,
            &files,
            &candidates,
            composing,
        );
        for id in candidates {
            if !remaining.contains(&id)
                && let Some(rel) = state.workspace.document_path(id).cloned()
            {
                window.sub.recovery.discard(state.workspace.root(), &rel);
            }
        }
    }
}

fn open_unsaved_modal_for_dirty(
    state: &mut WorkbenchState,
    window_key: &str,
    action: crate::workbench_host::PendingDirtyAction,
    all_workspace: bool,
) {
    let dirty_docs: Vec<pica_workspace::DocumentId> = if all_workspace {
        state
            .workspace
            .open_documents()
            .filter_map(|(id, _)| {
                state
                    .workspace
                    .document(id)
                    .is_some_and(pica_editor::DocumentSession::is_dirty)
                    .then_some(id)
            })
            .collect()
    } else {
        state
            .windows
            .get(window_key)
            .map(|w| {
                w.pane
                    .tabs()
                    .tabs()
                    .iter()
                    .copied()
                    .filter(|&id| {
                        state
                            .workspace
                            .document(id)
                            .is_some_and(pica_editor::DocumentSession::is_dirty)
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    if !dirty_docs.is_empty()
        && let Some(window) = state.windows.get_mut(window_key)
    {
        window.sub.unsaved_prompt = Some(crate::workbench_host::UnsavedPrompt {
            documents: dirty_docs,
            action,
        });
    }
}

fn close_request(state: &mut WorkbenchState, tx: &mut Tx) -> CloseResponse {
    let key = WorkbenchState::event_key(tx).to_owned();
    let is_main = key == MAIN_WINDOW_KEY;
    autosave_window_before_prompt(state, &key, is_main);
    // On Linux and Windows, closing the last primary host terminates every
    // shared host without asking their individual close guards again.
    let refuse = if is_main {
        state.refuse_unsaved_workspace_close().is_some_and(|dirty| {
            open_unsaved_modal_for_dirty(
                state,
                &dirty,
                crate::workbench_host::PendingDirtyAction::CloseWindow,
                true,
            );
            tx.focus_window(dirty);
            true
        })
    } else {
        let blocked = state.refuse_unsaved_close(&key);
        if blocked {
            open_unsaved_modal_for_dirty(
                state,
                &key,
                crate::workbench_host::PendingDirtyAction::CloseWindow,
                false,
            );
        }
        blocked
    };
    if refuse {
        CloseResponse::Defer
    } else {
        crate::workbench_host::flush_session_now(state, &key);
        CloseResponse::Close
    }
}

fn window_open_failed(state: &mut WorkbenchState, reason: &str, tx: &mut Tx) {
    state.remove_window(WorkbenchState::event_key(tx));
    state.route(MAIN_WINDOW_KEY, |window| {
        window.report(crate::state::WorkbenchError::Host(format!(
            "Could not open workspace window: {reason}"
        )));
    });
}

fn close_window(state: &mut WorkbenchState, tx: &mut Tx) {
    let key = WorkbenchState::event_key(tx).to_owned();
    crate::workbench_host::flush_session_now(state, &key);
    state.remove_window(&key);
}

fn quit_request(state: &mut WorkbenchState, reason: QuitReason, tx: &mut Tx) -> QuitResponse {
    // Do not cancel an OS logout or shutdown; Rune provides no later consent
    // path after a deferred session-end request.
    if reason == QuitReason::SessionEnd {
        crate::workbench_host::flush_session_now(state, MAIN_WINDOW_KEY);
        return QuitResponse::Quit;
    }
    if cfg!(target_os = "macos") && reason == QuitReason::User {
        let key = WorkbenchState::event_key(tx).to_owned();
        let decision = state.app.quit_confirmation.accept(
            QuitInput::KeyPress,
            QuitAttempt {
                window: Some(key.clone()),
                started: Instant::now(),
            },
        );
        if decision != QuitDecision::Quit {
            if let Some(w) = state.windows.get_mut(&key) {
                w.sub
                    .toasts
                    .push_info(crate::i18n::tr("menu.quit_again"), tx.clock(), Some(tx));
            }
            return QuitResponse::Defer;
        }
    }
    autosave_window_before_prompt(state, MAIN_WINDOW_KEY, true);
    let Some(key) = state.refuse_unsaved_workspace_close() else {
        crate::workbench_host::flush_session_now(state, MAIN_WINDOW_KEY);
        return QuitResponse::Quit;
    };
    open_unsaved_modal_for_dirty(
        state,
        &key,
        crate::workbench_host::PendingDirtyAction::QuitApp,
        true,
    );
    tx.focus_window(key);
    QuitResponse::Defer
}

pub(crate) fn request_workspace_quit(state: &mut WorkbenchState, tx: &mut Tx) {
    // Tx::quit deliberately bypasses Rune's quit hooks; first apply the same
    // all-window autosave-before-prompt + dirty guard as native quit.
    autosave_window_before_prompt(state, MAIN_WINDOW_KEY, true);
    if let Some(dirty) = state.refuse_unsaved_workspace_close() {
        open_unsaved_modal_for_dirty(
            state,
            &dirty,
            crate::workbench_host::PendingDirtyAction::QuitApp,
            true,
        );
        tx.focus_window(dirty);
    } else {
        crate::workbench_host::flush_session_now(state, MAIN_WINDOW_KEY);
        tx.quit();
    }
}

/// Opens another native window on this same folder and shared document registry.
pub(crate) fn open_workspace_window(state: &mut WorkbenchState, tx: &mut Tx) {
    open_workspace_window_with_path(state, None, tx);
}

/// Opens a new shared window over the current workspace, optionally opening
/// `initial_path` inside that newly created window.
pub(crate) fn open_workspace_window_with_path(
    state: &mut WorkbenchState,
    initial_path: Option<&str>,
    tx: &mut Tx,
) {
    let source = WorkbenchState::event_key(tx).to_owned();
    let is_ws = state.has_workspace
        && state
            .windows
            .get(&source)
            .is_some_and(|w| w.sub.session_mode.is_workspace());
    if !is_ws {
        crate::workbench_host::start_quick_note(state, &source, tx);
        return;
    }
    let key = state.allocate_window_key(&source);
    if let Err(error) = state.add_window(&key) {
        state.route(&source, |window| window.report(error));
        return;
    }
    if let Some(path) = initial_path {
        let _ = crate::workbench_host::open_workspace_path(state, &key, path, false, tx);
    }
    tx.open_shared_window(shared_window(key));
}

pub(crate) fn sidebar_toggle_button(open: bool, theme: WorkbenchTheme) -> El {
    let kit = theme.kit();
    let label = crate::i18n::tr("status.toggle_sidebar");
    let shortcut = if cfg!(target_os = "macos") {
        "⌘⇧B"
    } else {
        "Ctrl+Shift+B"
    };
    IconButton::new(&rune_kit::shell::SIDEBAR)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Regular)
        .pressed(open)
        .label(label.clone())
        .help(format!("{label}  {shortcut}"))
        .on_press_tx(|state: &mut WorkbenchState, tx| {
            let key = WorkbenchState::event_key(tx).to_owned();
            crate::workbench_host::dispatch_status_action(
                state,
                &key,
                crate::status_chrome::StatusAction::ToggleSidebar,
                tx,
            );
        })
        .build(&kit)
        .key(TITLEBAR_SIDEBAR_KEY)
}

pub(crate) fn outline_inspector_button(open: bool, theme: WorkbenchTheme) -> El {
    let kit = theme.kit();
    let label = crate::i18n::tr("panels.outline");
    IconButton::new(&rune_kit::shell::INSPECTOR)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Regular)
        .pressed(open)
        .label(label.clone())
        .help(label)
        .on_press_tx(|state: &mut WorkbenchState, tx| {
            let key = WorkbenchState::event_key(tx).to_owned();
            if let Some(w) = state.windows.get_mut(&key) {
                w.outline_inspector_open = !w.outline_inspector_open;
            }
        })
        .build(&kit)
        .key(INSPECTOR_TOGGLE_KEY)
}

pub(crate) fn new_window_button(theme: WorkbenchTheme) -> El {
    let kit = theme.kit();
    let title = crate::i18n::tr("shell.new_window_btn");
    IconButton::new(&glyphs::PLUS)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Regular)
        .label(title)
        .help(crate::i18n::tr("menu.new_window"))
        .on_press_tx(open_workspace_window)
        .build(&kit)
        .key(NEW_WINDOW_KEY)
}

/// Opens the closed command registry in the originating native window.
pub(crate) fn command_palette_button(theme: WorkbenchTheme) -> El {
    let shortcut = if cfg!(target_os = "macos") {
        "⌘K"
    } else {
        "Ctrl+K"
    };
    let label = crate::i18n::tr("command_palette.title");
    row()
        .key(COMMANDS_KEY)
        .role("button")
        .label(label)
        .help(format!(
            "{}  {shortcut}",
            crate::i18n::tr("menu.command_palette")
        ))
        .focusable(true)
        .h(26.0)
        .px(8.0)
        .gap(5.0)
        .items_center()
        .radius(6.0)
        .cursor(Cursor::Pointer)
        .fill(theme.hover)
        .hover(theme.active_tab)
        .press(theme.active_tab)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_press_tx(|state: &mut WorkbenchState, tx| {
            let key = WorkbenchState::event_key(tx).to_owned();
            if state.palette_mut(&key).is_some_and(|palette| {
                palette.open();
                true
            }) {
                tx.focus(crate::commands::QUERY_KEY, false);
            }
        })
        .child(icon(&glyphs::SEARCH, 12.0).color(theme.muted).a11y_hidden())
        .child(
            text(shortcut)
                .font(TextStyle::new(11.0, 500.0).lh(14.0).mono())
                .color(theme.muted)
                .a11y_hidden(),
        )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::fs;

    use pica_buffer::BufferOffset;
    use pica_editor::ProjectionPolicy;
    use rune::{Env, Ime, Key, QuitReason, Runtime};
    use tempfile::TempDir;

    use super::*;
    use crate::state::WorkbenchRead;

    fn workspace() -> (TempDir, WorkbenchState) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("first.md"), "first 中文🙂\r\n").unwrap();
        fs::write(root.join("second.md"), "second\r\n").unwrap();
        let mut state = WorkbenchState::open_for_tests(&root).unwrap();
        state
            .windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .settings_panel
            .set_auto_save_mode(pica_settings::AutoSaveMode::Off);
        assert!(
            state
                .windows
                .get_mut(MAIN_WINDOW_KEY)
                .unwrap()
                .settings_panel
                .save()
        );
        state.open_markdown("first.md").unwrap();
        (temp, state)
    }

    fn runtime(state: WorkbenchState) -> Runtime<WorkbenchState> {
        let mut runtime = app(state).headless_runtime(WORKBENCH_DEFAULT_SIZE, Env::new(true, 1.0));
        runtime.frame(0.0);
        runtime
    }

    fn open_second(runtime: &mut Runtime<WorkbenchState>) -> String {
        runtime.click(NEW_WINDOW_KEY);
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.shared_window_keys(), ["workspace-1"]);
        "workspace-1".to_owned()
    }

    #[test]
    fn dynamic_windows_share_document_text_but_not_panes_tabs_or_projection() {
        let (_temp, state) = workspace();
        let mut runtime = runtime(state);
        let main = runtime.state.active_document().unwrap();
        let main_pane = runtime
            .state
            .windows
            .get(MAIN_WINDOW_KEY)
            .unwrap()
            .pane
            .pane(main)
            .unwrap();
        let key = open_second(&mut runtime);
        let second = runtime.state.route_open(&key, "./first.md").unwrap();
        assert_eq!(main, second);
        assert_eq!(
            runtime
                .state
                .workspace
                .document(main)
                .unwrap()
                .pane_ids()
                .count(),
            2
        );
        let second_pane = runtime
            .state
            .windows
            .get(&key)
            .unwrap()
            .pane
            .pane(main)
            .unwrap();
        assert_ne!(main_pane, second_pane);
        runtime.with_window(&key, |window| {
            window.frame(1.0 / 60.0);
            assert!(
                window
                    .elements()
                    .into_iter()
                    .filter_map(|element| element.text)
                    .any(|text| text.contains("first 中文🙂"))
            );
        });

        runtime.click("editor");
        runtime.key(Key::Text("主窗口🙂 ".to_owned()).into());
        runtime.frame(1.0 / 60.0);
        assert_eq!(
            runtime.state.document_text(main).as_deref(),
            Some("主窗口🙂 first 中文🙂\r\n")
        );
        runtime.with_window(&key, |window| {
            window.frame(1.0 / 60.0);
            assert!(
                window
                    .elements()
                    .into_iter()
                    .filter_map(|element| element.text)
                    .any(|text| text.contains("主窗口🙂 first 中文🙂")),
                "the secondary Rune element tree must redraw the shared edit"
            );
        });
        assert_eq!(
            runtime
                .state
                .view(Some(&key))
                .unwrap()
                .document_is_dirty(main),
            Some(true)
        );
        runtime.state.route(&key, |window| {
            window.select_buffer_range(BufferOffset::new(20)..BufferOffset::new(23), false);
        });
        let peer_selection = runtime
            .state
            .view(Some(&key))
            .unwrap()
            .document_and_pane(second)
            .unwrap()
            .1
            .selections()
            .clone();
        runtime
            .state
            .route(MAIN_WINDOW_KEY, |window| {
                window.select_buffer_range(BufferOffset::new(0)..BufferOffset::new(3), false);
                window.set_projection(ProjectionPolicy::LiveWysiwyg);
            })
            .unwrap();
        assert_eq!(
            runtime.state.view(Some(&key)).unwrap().projection(),
            Some(ProjectionPolicy::RawSource)
        );
        assert_eq!(
            runtime
                .state
                .view(Some(&key))
                .unwrap()
                .document_and_pane(second)
                .unwrap()
                .1
                .selections(),
            &peer_selection
        );

        runtime.with_window(&key, |window| {
            window.click("files-row-second.md");
            window.frame(1.0 / 60.0);
        });
        let other = runtime
            .state
            .view(Some(&key))
            .unwrap()
            .active_document()
            .unwrap();
        assert_eq!(
            runtime.state.document_path(other).unwrap().as_str(),
            "second.md"
        );
        assert_eq!(runtime.state.active_document(), Some(main));
    }

    #[test]
    fn real_window_ime_and_unknown_keys_cannot_edit_another_window() {
        let (_temp, state) = workspace();
        let mut runtime = runtime(state);
        let key = open_second(&mut runtime);
        let id = runtime.state.route_open(&key, "first.md").unwrap();
        runtime.with_window(&key, |window| {
            window.click("editor");
            window.ime(Ime::Preedit("にほ".to_owned(), None, Vec::new()));
            window.frame(1.0 / 60.0);
            assert_eq!(window.state.composition_text(), None);
            assert_eq!(
                window.state.view(Some(&key)).unwrap().composition_text(),
                Some("にほ")
            );
            window.ime(Ime::Commit("日本🙂".to_owned()));
            window.frame(1.0 / 60.0);
        });
        assert_eq!(runtime.state.composition_text(), None);
        assert_eq!(
            runtime.state.document_text(id).as_deref(),
            Some("日本🙂first 中文🙂\r\n")
        );
        let before = runtime.state.document_revision(id);
        runtime.set_window_key(Some("missing"));
        runtime.update(|state, tx| {
            assert!(!input::ime(state, &Ime::Commit("wrong".to_owned()), tx));
            assert!(!input::key(
                state,
                &Key::Text("wrong".to_owned()).into(),
                tx
            ));
        });
        runtime.set_window_key(Some(MAIN_WINDOW_KEY));
        assert_eq!(runtime.state.document_revision(id), before);
    }

    #[test]
    fn native_palette_opens_and_routes_commands_per_window() {
        let (_temp, state) = workspace();
        let mut runtime = runtime(state);
        let key = open_second(&mut runtime);
        runtime.with_window(&key, |window| {
            window.click(COMMANDS_KEY);
            window.frame(1.0 / 60.0);
            assert!(
                window
                    .state
                    .view(Some(&key))
                    .unwrap()
                    .window
                    .palette
                    .is_open(),
                "the button opens only the emitting window's palette"
            );
            assert!(!window.state.windows[MAIN_WINDOW_KEY].palette.is_open());
        });
    }

    #[test]
    fn primary_close_checks_dirty_secondary_windows() {
        let (_temp, state) = workspace();
        let mut runtime = runtime(state);
        let key = open_second(&mut runtime);
        let first = runtime.state.active_document().unwrap();
        let second = runtime.state.route_open(&key, "second.md").unwrap();
        runtime.state.route(&key, |window| {
            assert!(window.insert_text("副窗口未保存🙂"));
        });
        assert_eq!(runtime.state.active_document(), Some(first));
        assert_eq!(
            runtime.state.view(Some(&key)).unwrap().active_document(),
            Some(second)
        );
        assert!(!runtime.state.window_is_dirty(MAIN_WINDOW_KEY).unwrap());
        assert!(runtime.state.window_is_dirty(&key).unwrap());
        assert_eq!(runtime.window_key(), Some(MAIN_WINDOW_KEY));
        let response = close_request(&mut runtime.state, &mut Tx::default());
        assert_eq!(runtime.window_key(), Some(MAIN_WINDOW_KEY));
        assert_eq!(response, CloseResponse::Defer);
        assert_eq!(
            runtime
                .state
                .view(Some(&key))
                .unwrap()
                .window
                .notice
                .as_deref(),
            Some("Save unsaved changes in second.md before closing this window.")
        );
        assert_eq!(runtime.request_quit(QuitReason::User), QuitResponse::Defer);
        assert!(!runtime.quitted());
        assert_eq!(
            runtime.request_quit(QuitReason::SessionEnd),
            QuitResponse::Quit
        );
        assert!(runtime.quitted());
    }

    #[test]
    fn failed_window_open_releases_its_local_window_state() {
        let (_temp, mut state) = workspace();
        let key = state.allocate_window_key(MAIN_WINDOW_KEY);
        state.add_window(&key).unwrap();
        let id = state.route_open(&key, "first.md").unwrap();
        assert_eq!(state.workspace.document(id).unwrap().pane_ids().count(), 2);
        state.remove_window(&key);
        state.route(MAIN_WINDOW_KEY, |window| {
            window.report(crate::state::WorkbenchError::Host("open failed".to_owned()));
        });
        assert!(!state.windows.contains_key(&key));
        assert_eq!(state.workspace.document(id).unwrap().pane_ids().count(), 1);
        assert_eq!(state.status(), Some("open failed"));
    }

    #[test]
    fn close_checks_inactive_dirty_tabs_and_detaches_only_the_closed_window() {
        let (temp, state) = workspace();
        let mut runtime = runtime(state);
        let key = open_second(&mut runtime);
        let first = runtime.state.route_open(&key, "first.md").unwrap();
        runtime.state.route_open(&key, "second.md").unwrap();
        assert!(runtime.state.insert_text("draft "));
        assert!(!runtime.request_close_window(&key));
        assert!(runtime.state.windows.contains_key(&key));
        assert_eq!(
            runtime.state.view(Some(&key)).unwrap().active_document(),
            Some(first)
        );
        assert!(runtime.state.workspace.document(first).is_some());
        assert!(
            runtime
                .state
                .view(Some(&key))
                .unwrap()
                .window
                .notice
                .is_some()
        );
        assert_eq!(runtime.request_quit(QuitReason::User), QuitResponse::Defer);
        assert!(!runtime.quitted());

        runtime
            .state
            .route(&key, |window| window.save_active())
            .unwrap()
            .unwrap();
        let view = runtime.state.view(Some(&key)).unwrap();
        assert_eq!(view.window.notice, None);
        assert_eq!(view.window.status.as_deref(), Some("Saved first.md"));
        assert!(runtime.request_close_window(&key));
        assert!(!runtime.state.windows.contains_key(&key));
        assert!(runtime.state.workspace.document(first).is_some());
        assert_eq!(
            runtime
                .state
                .workspace
                .document(first)
                .unwrap()
                .pane_ids()
                .count(),
            1
        );
        assert_eq!(
            fs::read_to_string(temp.path().join("workspace/first.md")).unwrap(),
            "draft first 中文🙂\r\n"
        );
        assert_eq!(runtime.request_quit(QuitReason::User), QuitResponse::Quit);
        assert!(runtime.quitted());
    }
}
