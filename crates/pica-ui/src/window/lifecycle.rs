//! Primary application builder (`app`), multi-window creation, OS file/URL/reopen hooks,
//! and dirty-guarded window-close / quit lifecycle handlers.

use std::time::Instant;

use pica_workbench::quit::{QuitAttempt, QuitDecision, QuitInput};
use rune::{App, AppSpec, CloseResponse, QuitReason, QuitResponse, SharedWindowSpec, Tx};

use super::geometry::{
    LAUNCHER_MIN_SIZE, LAUNCHER_WINDOW_SIZE, NOTEBOOK_MIN_SIZE, TITLEBAR_HEIGHT,
    WORKBENCH_DEFAULT_SIZE, WORKBENCH_MIN_SIZE, WindowSizeProfile, clamp_size_to_work_area,
    desired_window_size_profile, primary_display_work_area_logical, restore_normal_notebook_window,
    saved_notebook_window_size, saved_workbench_window_size,
};
use super::key_capture::command_key_capture;
use crate::state::{MAIN_WINDOW_KEY, WindowHost, WorkbenchState};
use crate::{input, view};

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
    let ipc_handle_slot = state
        .app
        .single_instance
        .as_ref()
        .and_then(crate::ipc_mcp_host::SingleInstanceHost::app_handle_slot);
    let start_background =
        state.app.host_mode == crate::workbench_host::DesktopHostMode::Background;
    let enable_keep_running = state.should_keep_running_on_close();
    if start_background {
        state.app.main_window_visible = false;
        state.app.dock_icon_visible = false;
    }
    // Linux uses the in-window menu. Rune only accepts a native application
    // menu on macOS and Windows, plus scripted headless runs.
    let menu_items = if cfg!(any(target_os = "macos", target_os = "windows")) || rune::is_headless()
    {
        let snapshot = crate::workbench_host::build_menu_snapshot(&state, MAIN_WINDOW_KEY);
        state.app.last_menu_signature = Some(crate::workbench_host::menu_snapshot_signature(
            &state,
            MAIN_WINDOW_KEY,
            &snapshot,
        ));
        crate::menus::native_menu_items(&snapshot, &state.app.keybindings.borrow())
    } else {
        Vec::new()
    };
    let initial_profile = desired_window_size_profile(&state, MAIN_WINDOW_KEY);
    let (initial_size, initial_min_size) = match initial_profile {
        WindowSizeProfile::Launcher => (
            clamp_size_to_work_area(
                LAUNCHER_WINDOW_SIZE,
                LAUNCHER_MIN_SIZE,
                primary_display_work_area_logical(),
            ),
            LAUNCHER_MIN_SIZE,
        ),
        WindowSizeProfile::Notebook => (saved_notebook_window_size(&state), NOTEBOOK_MIN_SIZE),
        WindowSizeProfile::Workbench => (saved_workbench_window_size(&state), WORKBENCH_MIN_SIZE),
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
        .window_options(rune::WindowOptions::default().min_size(initial_min_size))
        .wide_color_depth(rune::WideColorDepth::Compact)
        .centered()
        .titlebar(rune::Titlebar::new(TITLEBAR_HEIGHT))
        // Critically damped analytic spring preserves velocity across continuous wheel
        // ticks for seamless, uninterrupted scrolling without ease-in-out hiccups.
        .wheel_glide(true)
        .wheel_curve(rune::WheelCurve::FastStart)
        .trim_c_heap_at_rest(true)
        .on_active_trim(active_trim)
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
        .on_modifiers(launcher_modifiers)
        .on_focus(launcher_focus)
        .on_key_capture(command_key_capture)
        .on_open_files(handle_open_files)
        .on_open_url(handle_open_url)
        .on_close_request(close_request)
        .on_close(primary_window_closed)
        .on_reopen(reopen_request)
        .on_quit_request_with_reason(quit_request);
    if start_background {
        app = app
            .windowless()
            .keep_running()
            .release_gpu_when_closed()
            .accessory();
    } else if enable_keep_running {
        app = app.keep_running().release_gpu_when_closed();
    }
    if register_global_hotkey {
        app = app.global_shortcut_named(
            "alt+shift+n",
            "pica.quick_note",
            "New Pica Quick Note",
            handle_global_quick_note,
        );
    }
    for item in menu_items {
        app = app.menu_item(item);
    }
    let handle = app.handle();
    if let Some(slot) = ipc_handle_slot
        && let Ok(mut guard) = slot.lock()
    {
        *guard = Some(handle.clone());
    }
    *app_handle_slot.borrow_mut() = Some(handle);
    app
}

fn active_trim(state: &mut WorkbenchState, _tx: &mut Tx) -> bool {
    state.app.islands.trim_idle_capacity();
    let _ = state.app.islands.enforce_memory_budget();
    for window in state.windows.values_mut() {
        window.sub.sync_panel.trim_idle_capacity();
    }
    false
}

fn handle_global_quick_note(state: &mut WorkbenchState, tx: &mut Tx) {
    let key = MAIN_WINDOW_KEY;
    crate::workbench_host::start_quick_note(state, key, tx);
    restore_normal_notebook_window(state, key, tx);
    state.ensure_primary_window_visible(tx);
}

fn handle_open_files(state: &mut WorkbenchState, paths: &[std::path::PathBuf], tx: &mut Tx) {
    let key = WorkbenchState::event_key(tx).to_owned();
    for path in paths {
        crate::workbench_host::open_recent_path(state, &key, path, tx);
    }
    state.ensure_primary_window_visible(tx);
    tx.focus_window(&key);
}

fn handle_open_url(state: &mut WorkbenchState, url: &str, tx: &mut Tx) {
    let key = WorkbenchState::event_key(tx).to_owned();
    if let Some(path) = parse_file_url_or_path(url) {
        crate::workbench_host::open_recent_path(state, &key, &path, tx);
        state.ensure_primary_window_visible(tx);
        tx.focus_window(&key);
    }
}

/// Runs when the primary window closes (including hiding under `App::keep_running`).
///
/// When background keep-alive or tray icon mode is active and the application is
/// not quitting, hides the macOS Dock icon once no windows remain visible and
/// keeps the single host (shared workspace, IPC, HTTP/SSE) warm for instant reopen.
pub(crate) fn primary_window_closed(state: &mut WorkbenchState, tx: &mut Tx) {
    crate::workbench_host::flush_session_now(state, MAIN_WINDOW_KEY);
    if rune::quitting() {
        return;
    }
    if state.should_keep_running_on_close() {
        state.app.main_window_visible = false;
        state.app.islands.trim_idle_capacity();
        for window in state.windows.values_mut() {
            window.sub.sync_panel.trim_idle_capacity();
        }
        let has_secondary_window = state.windows.keys().any(|k| k != MAIN_WINDOW_KEY);
        if !has_secondary_window {
            state.set_dock_icon_visible(false);
        }
        state.publish_host_event(
            "window_state",
            serde_json::json!({
                "visible": false,
                "kept_alive": true,
                "dock_icon_visible": state.app.dock_icon_visible,
            }),
        );
    } else {
        quit_app(state, tx);
    }
}

/// Runs on `App::on_reopen` (macOS Dock/Finder/Spotlight reopen, Linux/Windows
/// single-instance activation, or headless reopen scripts).
///
/// Explicitly restores the macOS Dock icon and re-opens the primary window even
/// when idling in accessory (`set_dock_icon(false)`) mode, returning `true` to
/// override Rune's accessory-mode skip.
pub(crate) fn reopen_request(
    state: &mut WorkbenchState,
    has_visible_windows: bool,
    tx: &mut Tx,
) -> bool {
    state.app.reopen_count = state.app.reopen_count.saturating_add(1);
    if !has_visible_windows || !state.app.main_window_visible {
        state.ensure_primary_window_visible(tx);
        state.publish_host_event(
            "window_state",
            serde_json::json!({
                "visible": true,
                "reopened": true,
                "dock_icon_visible": state.app.dock_icon_visible,
                "reopen_count": state.app.reopen_count,
            }),
        );
        true
    } else {
        tx.focus_window(MAIN_WINDOW_KEY);
        false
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

fn launcher_modifiers(s: &mut WorkbenchState, mods: rune::Mods, tx: &mut Tx) {
    if let Some(w) = s.windows.get_mut(WorkbenchState::event_key(tx)) {
        w.launcher_digits = if cfg!(target_os = "macos") {
            mods.cmd
        } else {
            mods.ctrl
        };
        w.input_modality
            .sync_modifiers(tx.key_modifier_state(), mods);
        w.input_modality.schedule_os_probe(tx.clock());
    }
}

fn launcher_focus(s: &mut WorkbenchState, focused: bool, tx: &mut Tx) {
    if let Some(w) = s.windows.get_mut(WorkbenchState::event_key(tx)) {
        w.input_modality
            .sync_modifiers(tx.key_modifier_state(), tx.mods());
        if focused {
            w.input_modality.request_os_probe();
        } else {
            w.input_modality.sync_shift(false);
        }
    }
    if !focused {
        launcher_modifiers(s, rune::Mods::default(), tx);
    }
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
    .on_mods(launcher_modifiers)
    .on_focus(launcher_focus)
    .on_key_capture(command_key_capture)
    .on_close_request(close_request)
    .on_open_failed(window_open_failed)
    .on_close(close_window)
    .poll(crate::state::poll)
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
                    .filter(|&id| state.doc_only_in_window(key, id))
                    .collect()
            })
            .unwrap_or_default()
    };
    let _ = state
        .app
        .save_flow
        .wait_for_documents(&mut state.workspace, &candidates);
    if let Some(window) = state.windows.get_mut(key) {
        let files = &window.settings_panel.applied_settings().files;
        let composing = window.composition_doc();
        let remaining = window.sub.autosave.autosave_before_prompt(
            &mut state.workspace,
            files,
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
                        state.doc_only_in_window(window_key, id)
                            && state
                                .workspace
                                .document(id)
                                .is_some_and(pica_editor::DocumentSession::is_dirty)
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    if !dirty_docs.is_empty() {
        state.with_window_ctx(window_key, |ctx| {
            ctx.prepare_modal_mount(
                crate::ui_layers::ActiveModalLayer::UnsavedPrompt,
                ctx.window.sub.unsaved_prompt.is_some(),
                None,
            );
            ctx.window.sub.unsaved_prompt = Some(crate::workbench_host::UnsavedPrompt {
                documents: dirty_docs,
                action,
            });
        });
    }
}

pub(super) fn close_request(state: &mut WorkbenchState, tx: &mut Tx) -> CloseResponse {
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
    if !rune::quitting()
        && !state.app.main_window_visible
        && state.should_keep_running_on_close()
        && state.windows.keys().all(|k| k == MAIN_WINDOW_KEY)
    {
        state.set_dock_icon_visible(false);
    }
}

// Rune can exit before detached transfer workers or window destructors run.
// Only release partial files once all save/quit prompts have been accepted.
fn cancel_update_downloads(state: &mut WorkbenchState) {
    for window in state.windows.values_mut() {
        window.settings_panel.cancel_update_download();
    }
}

/// Final step for explicit exits, which bypass Rune's native quit hook.
pub(crate) fn quit_app(state: &mut WorkbenchState, tx: &mut Tx) {
    cancel_update_downloads(state);
    tx.quit();
}

pub(super) fn quit_request(
    state: &mut WorkbenchState,
    reason: QuitReason,
    tx: &mut Tx,
) -> QuitResponse {
    // Do not cancel an OS logout or shutdown; Rune provides no later consent
    // path after a deferred session-end request.
    if reason == QuitReason::SessionEnd {
        crate::workbench_host::flush_session_now(state, MAIN_WINDOW_KEY);
        cancel_update_downloads(state);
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
        let _ = state
            .app
            .save_flow
            .wait_for_documents(&mut state.workspace, &[]);
        crate::workbench_host::flush_session_now(state, MAIN_WINDOW_KEY);
        cancel_update_downloads(state);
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
        quit_app(state, tx);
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
