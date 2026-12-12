//! Native Rune windows over one shared Pica workspace.
//!
//! Every window has independent tabs, panes and transient input state, while
//! canonical documents, undo and dirty revisions remain in one `WorkspaceSession`.
//! Rune's window key selects the routed state; it is never a document identity.

use std::time::Instant;

use pica_workbench::quit::{QuitAttempt, QuitDecision, QuitInput};
use rune::{
    App, AppSpec, CloseResponse, El, Key, KeyEvent, QuitReason, QuitResponse, SharedWindowSpec, Tx,
    icon, text,
};
use rune_kit::{ControlSize, IconButton, IconButtonVariant, glyphs};

use crate::commands::CommandEffect;
use crate::menus::MenuCommand;
use crate::state::{MAIN_WINDOW_KEY, WindowHost, WorkbenchState};
use crate::theme::WorkbenchTheme;
use crate::ui_kit::button_base;
use crate::workbench_host::{dispatch_action_id, dispatch_command_effect, dispatch_menu_command};
use crate::{input, view};

/// Default full workbench window size in logical points.
pub(crate) const WORKBENCH_DEFAULT_SIZE: (f32, f32) = (1200.0, 800.0);
/// Minimum full workbench window size in logical points.
pub(crate) const WORKBENCH_MIN_SIZE: (f32, f32) = (640.0, 420.0);
/// Independent default normal window size for Quick Note & Single-File notebook mode.
pub(crate) const NOTEBOOK_DEFAULT_SIZE: (f32, f32) = (900.0, 640.0);
/// Minimum notebook window size in logical points.
pub(crate) const NOTEBOOK_MIN_SIZE: (f32, f32) = (560.0, 400.0);
/// Compact initial startup Launcher window size in logical points (Spotlight / JetBrains style).
pub(crate) const LAUNCHER_WINDOW_SIZE: (f32, f32) = (560.0, 500.0);
/// Minimum compact Launcher window size in logical points.
pub(crate) const LAUNCHER_MIN_SIZE: (f32, f32) = (460.0, 360.0);

/// Active native OS window sizing profile for the primary window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum WindowSizeProfile {
    /// Compact keyboard-first Launcher (`560×500`).
    Launcher,
    /// Independent normal-sized Notebook window for Quick Note & Single-File (`900×640`).
    Notebook,
    /// Full Workspace Workbench (or Settings / Syntax Studio) (`1200×800` / user frame).
    #[default]
    Workbench,
}

/// Recorded window-policy transition details exposed to headless regression tests.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct WindowPolicyTransition {
    pub(crate) from: WindowSizeProfile,
    pub(crate) to: WindowSizeProfile,
    pub(crate) target_size: (f32, f32),
    pub(crate) exited_full_screen: bool,
    pub(crate) requested_unmaximize: bool,
}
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
pub(crate) const TITLEBAR_OPEN_LAUNCHER_KEY: &str = "titlebar-open-launcher";
pub(crate) const INSPECTOR_TOGGLE_KEY: &str = "toggle-outline-inspector";
pub(crate) const COMMENTS_TOGGLE_KEY: &str = "toggle-comments-inspector";

static ICON_COMMENTS: rune::Icon = rune::Icon {
    name: "pica-titlebar-comments",
    view: 16.0,
    body: r#"<path d="M3 3.5H13C13.6 3.5 14 3.9 14 4.5V10.5C14 11.1 13.6 11.5 13 11.5H7.2L4.2 13.8V11.5H3C2.4 11.5 2 11.1 2 10.5V4.5C2 3.9 2.4 3.5 3 3.5Z" stroke="currentColor" stroke-linejoin="round"/>"#,
};

/// Clamps a logical window size `(w, h)` to `[min, work_area]`, respecting small displays
/// so the window never overflows the primary display's usable work area.
#[must_use]
pub(crate) fn clamp_size_to_work_area(
    size: (f32, f32),
    min: (f32, f32),
    work_area_logical: Option<(f32, f32)>,
) -> (f32, f32) {
    let raw_w = if size.0.is_finite() { size.0 } else { min.0 };
    let raw_h = if size.1.is_finite() { size.1 } else { min.1 };
    if let Some((wa_w, wa_h)) = work_area_logical
        && wa_w.is_finite()
        && wa_h.is_finite()
        && wa_w > 0.0
        && wa_h > 0.0
    {
        let cap_w = wa_w.clamp(320.0, 3840.0);
        let cap_h = wa_h.clamp(240.0, 2160.0);
        let floor_w = min.0.min(cap_w);
        let floor_h = min.1.min(cap_h);
        (raw_w.clamp(floor_w, cap_w), raw_h.clamp(floor_h, cap_h))
    } else {
        (raw_w.clamp(min.0, 3840.0), raw_h.clamp(min.1, 2160.0))
    }
}

fn primary_display_work_area_logical() -> Option<(f32, f32)> {
    let list = rune::displays();
    let display = list.iter().find(|d| d.primary).or_else(|| list.first())?;
    let (_, (px_w, px_h)) = display.work_area();
    if px_w == 0 || px_h == 0 {
        return None;
    }
    let scale = if display.scale.is_finite() && display.scale > 0.0 {
        display.scale as f32
    } else {
        1.0
    };
    Some((px_w as f32 / scale, px_h as f32 / scale))
}

/// Resolves the target full workbench window size from persisted `AppState`,
/// falling back cleanly to [`WORKBENCH_DEFAULT_SIZE`] and clamping to display work area.
pub(crate) fn saved_workbench_window_size(state: &WorkbenchState) -> (f32, f32) {
    let raw = state
        .windows
        .get(MAIN_WINDOW_KEY)
        .and_then(|w| w.sub.session_persistence.app_state.window)
        .filter(|f| {
            f.rect.width.is_finite()
                && f.rect.height.is_finite()
                && f.rect.width >= WORKBENCH_MIN_SIZE.0
                && f.rect.height >= WORKBENCH_MIN_SIZE.1
        })
        .map_or(WORKBENCH_DEFAULT_SIZE, |f| (f.rect.width, f.rect.height));
    clamp_size_to_work_area(raw, WORKBENCH_MIN_SIZE, primary_display_work_area_logical())
}

/// Resolves the independent normal window size for Quick Note / Single-File notebook mode,
/// falling back to [`NOTEBOOK_DEFAULT_SIZE`] (`900×640`) and clamping to display work area.
pub(crate) fn saved_notebook_window_size(state: &WorkbenchState) -> (f32, f32) {
    let raw = state
        .windows
        .get(MAIN_WINDOW_KEY)
        .and_then(|w| w.sub.session_persistence.notebook_window_size)
        .filter(|(w, h)| {
            w.is_finite() && h.is_finite() && *w >= NOTEBOOK_MIN_SIZE.0 && *h >= NOTEBOOK_MIN_SIZE.1
        })
        .unwrap_or(NOTEBOOK_DEFAULT_SIZE);
    clamp_size_to_work_area(raw, NOTEBOOK_MIN_SIZE, primary_display_work_area_logical())
}

/// Computes the desired [`WindowSizeProfile`] for `window_key`.
#[must_use]
pub(crate) fn desired_window_size_profile(
    state: &WorkbenchState,
    window_key: &str,
) -> WindowSizeProfile {
    let Some(w) = state.windows.get(window_key) else {
        return WindowSizeProfile::Workbench;
    };
    let settings_open = w.settings_panel.is_open();
    let studio_open = w.syntax_studio.is_open();
    if !state.has_workspace && !settings_open && !studio_open {
        WindowSizeProfile::Launcher
    } else if settings_open || studio_open {
        WindowSizeProfile::Workbench
    } else if !w.sub.session_mode.is_workspace() {
        WindowSizeProfile::Notebook
    } else {
        WindowSizeProfile::Workbench
    }
}

fn apply_window_size_profile(
    state: &mut WorkbenchState,
    window_key: &str,
    from: WindowSizeProfile,
    to: WindowSizeProfile,
    tx: &mut Tx,
) {
    if let Some(w) = state.windows.get_mut(window_key) {
        w.window_size_profile = to;
        w.last_window_size = None;
        w.sub.pending_frame_save = None;
        w.sub.pending_notebook_size_save = None;
    }
    let work_area = primary_display_work_area_logical();
    match to {
        WindowSizeProfile::Launcher => {
            let target =
                clamp_size_to_work_area(LAUNCHER_WINDOW_SIZE, LAUNCHER_MIN_SIZE, work_area);
            let unmax = tx.window_maximized();
            tx.set_full_screen(false);
            if unmax {
                tx.toggle_maximized();
            }
            tx.set_window_size_limits(Some(LAUNCHER_MIN_SIZE), None);
            tx.resize_window(target);
            tx.center_window();
            tx.focus_when_shown(crate::view::LAUNCHER_FILTER_KEY, false);
            #[cfg(test)]
            if let Some(w) = state.windows.get_mut(window_key) {
                w.last_window_policy_transition = Some(WindowPolicyTransition {
                    from,
                    to,
                    target_size: target,
                    exited_full_screen: true,
                    requested_unmaximize: unmax,
                });
            }
        }
        WindowSizeProfile::Notebook => {
            let target = saved_notebook_window_size(state);
            let unmax = tx.window_maximized();
            tx.set_full_screen(false);
            if unmax {
                tx.toggle_maximized();
            }
            tx.set_window_size_limits(Some(NOTEBOOK_MIN_SIZE), None);
            tx.resize_window(target);
            tx.center_window();
            #[cfg(test)]
            if let Some(w) = state.windows.get_mut(window_key) {
                w.last_window_policy_transition = Some(WindowPolicyTransition {
                    from,
                    to,
                    target_size: target,
                    exited_full_screen: true,
                    requested_unmaximize: unmax,
                });
            }
        }
        WindowSizeProfile::Workbench => {
            let target = saved_workbench_window_size(state);
            tx.set_window_size_limits(Some(WORKBENCH_MIN_SIZE), None);
            tx.resize_window(target);
            tx.center_window();
            #[cfg(test)]
            if let Some(w) = state.windows.get_mut(window_key) {
                w.last_window_policy_transition = Some(WindowPolicyTransition {
                    from,
                    to,
                    target_size: target,
                    exited_full_screen: false,
                    requested_unmaximize: false,
                });
            }
        }
    }
    let _ = from;
}

/// Synchronizes the main OS window geometry across compact Launcher
/// ([`LAUNCHER_WINDOW_SIZE`]), independent normal Notebook ([`NOTEBOOK_DEFAULT_SIZE`]),
/// and full Workbench ([`WORKBENCH_DEFAULT_SIZE`] / saved user frame) profiles.
pub(crate) fn sync_launcher_window_size(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) {
    if window_key != MAIN_WINDOW_KEY {
        return;
    }
    let Some(was_profile) = state.windows.get(window_key).map(|w| w.window_size_profile) else {
        return;
    };
    let want_profile = desired_window_size_profile(state, window_key);
    if was_profile == want_profile {
        return;
    }
    apply_window_size_profile(state, window_key, was_profile, want_profile, tx);
}

/// Explicitly restores the primary window into a normal (non-maximized, non-fullscreen)
/// Notebook window centered and clamped to the display work area when entering Quick Note
/// from tray/global entry or from a maximized/fullscreen window.
pub(crate) fn restore_normal_notebook_window(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) {
    if window_key != MAIN_WINDOW_KEY {
        return;
    }
    let Some(was_profile) = state.windows.get(window_key).map(|w| w.window_size_profile) else {
        return;
    };
    let want_profile = desired_window_size_profile(state, window_key);
    if want_profile != WindowSizeProfile::Notebook {
        sync_launcher_window_size(state, window_key, tx);
        return;
    }
    if was_profile != WindowSizeProfile::Notebook || tx.window_maximized() {
        apply_window_size_profile(state, window_key, was_profile, want_profile, tx);
    } else {
        tx.set_full_screen(false);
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
    let keybindings = state.app.keybindings.borrow().clone();
    let initial_snapshot = crate::workbench_host::build_menu_snapshot(&state, MAIN_WINDOW_KEY);
    state.app.last_menu_signature = Some(crate::workbench_host::menu_snapshot_signature(
        &state,
        MAIN_WINDOW_KEY,
        &initial_snapshot,
    ));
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
        .on_close(primary_window_closed)
        .on_reopen(reopen_request)
        .on_quit_request_with_reason(quit_request);
    if start_background {
        app = app.windowless().keep_running().accessory();
    } else if enable_keep_running {
        app = app.keep_running();
    }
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
    let handle = app.handle();
    if let Some(slot) = ipc_handle_slot
        && let Ok(mut guard) = slot.lock()
    {
        *guard = Some(handle.clone());
    }
    *app_handle_slot.borrow_mut() = Some(handle);
    app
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
        tx.quit();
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

    // 0a. High-risk plugin permission `DecisionCard` + `SettleGuard` keyboard gate.
    if let Some(action) = state
        .windows
        .get(&key)
        .and_then(|w| w.sub.plugin_approval_modal.as_ref())
        .map(|m| m.handle_key_preview(event))
    {
        use crate::plugin_approval_ui::ApprovalKeyAction;
        match action {
            ApprovalKeyAction::Deny => {
                state.with_window_mut(&key, |w| w.sub.plugin_approval_modal = None);
                return true;
            }
            ApprovalKeyAction::BlockedBySettleGuard => {
                // Consume Enter during the 450 ms settle window so accidental approval is impossible.
                return true;
            }
            ApprovalKeyAction::Approve => {
                let outcome = state.with_window_mut(&key, |w| {
                    let active = w.sub.plugin_approval_modal.as_ref()?;
                    match active.try_approve(w.sub.external_plugins.approvals_mut()) {
                        Ok(true) => {
                            let plugin_id = active.plugin_id.clone();
                            let pending = active.pending_command.clone();
                            w.sub.plugin_approval_modal = None;
                            Some(Ok((plugin_id, pending)))
                        }
                        Ok(false) => None,
                        Err(err) => Some(Err(err.to_string())),
                    }
                });
                match outcome.flatten() {
                    Some(Ok((plugin_id, Some(cmd_id)))) => {
                        state.invoke_external_plugin_command(&key, &plugin_id, &cmd_id, tx);
                    }
                    Some(Ok((_, None))) | None => {}
                    Some(Err(msg)) => state.toast_error(&key, msg, tx),
                }
                return true;
            }
            ApprovalKeyAction::Ignored => {}
        }
    }

    // 0. Keyboard navigation & Escape dismissal for lightweight popovers / modals.
    if !event.mods.cmd && !event.mods.ctrl && !event.mods.alt && !event.mods.logo {
        if matches!(event.key, Key::Escape)
            && let Some(w) = state.windows.get_mut(&key)
            && (w.sub.tab_context_menu.take().is_some()
                || w.sub.tab_overflow_open.take().is_some()
                || w.sub.location_siblings.take().is_some()
                || w.sub.quickfix_popover.take().is_some()
                || w.sub.spell.close_popover()
                || w.sub.definition_popover.take().is_some()
                || w.sub.code_lang_popover.take().is_some()
                || std::mem::take(&mut w.sub.glossary_browser.open)
                || w.sub.move_to_workspace_modal.take().is_some())
        {
            return true;
        }
        if matches!(event.key, Key::Escape)
            && state.windows.get(&key).is_some_and(|w| {
                w.syntax_studio.is_open()
                    && !w.palette.is_open()
                    && !w.sub.quick_open.is_open()
                    && !w.sub.export_panel.is_open()
                    && w.sub.unsaved_prompt.is_none()
            })
        {
            let had_guard = state
                .with_window_mut(&key, |w| w.syntax_studio.pending_guard.take().is_some())
                .unwrap_or(false);
            if !had_guard {
                crate::workbench_host::dispatch_studio_action(
                    state,
                    &key,
                    crate::syntax_studio::StudioHostAction::Close,
                    Some(tx),
                );
            }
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
    let chord_match =
        state
            .app
            .keybindings
            .borrow_mut()
            .match_key_event_with_tx(event, tx, Instant::now());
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
                    && !w.syntax_studio.is_open()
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
                if state
                    .windows
                    .get(&key)
                    .is_some_and(|w| w.syntax_studio.is_open())
                {
                    if !tx.key_repeat() {
                        crate::workbench_host::dispatch_studio_action(
                            state,
                            &key,
                            crate::syntax_studio::StudioHostAction::Save,
                            Some(tx),
                        );
                    }
                    return true;
                }
                if state.windows.get(&key).is_some_and(|w| {
                    !w.settings_panel.is_open()
                        && !w.syntax_studio.is_open()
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
    if !rune::quitting()
        && !state.app.main_window_visible
        && state.should_keep_running_on_close()
        && state.windows.keys().all(|k| k == MAIN_WINDOW_KEY)
    {
        state.set_dock_icon_visible(false);
    }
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

fn titlebar_icon_btn(
    key: &'static str,
    glyph: &'static rune::Icon,
    label: String,
    help: String,
    pressed: bool,
    theme: WorkbenchTheme,
    on_press: impl Fn(&mut WorkbenchState, &mut Tx) + 'static,
) -> El {
    let kit = theme.kit();
    IconButton::new(glyph)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Regular)
        .pressed(pressed)
        .label(label)
        .help(help)
        .on_press(on_press)
        .build(&kit)
        .key(key)
}

pub(crate) fn sidebar_toggle_button(open: bool, theme: WorkbenchTheme) -> El {
    let label = crate::i18n::tr("status.toggle_sidebar");
    let shortcut = if cfg!(target_os = "macos") {
        "⌘⇧B"
    } else {
        "Ctrl+Shift+B"
    };
    titlebar_icon_btn(
        TITLEBAR_SIDEBAR_KEY,
        &rune_kit::shell::SIDEBAR,
        label.clone(),
        format!("{label}  {shortcut}"),
        open,
        theme,
        |state, tx| {
            let key = WorkbenchState::event_key(tx).to_owned();
            crate::workbench_host::dispatch_status_action(
                state,
                &key,
                crate::status_chrome::StatusAction::ToggleSidebar,
                tx,
            );
        },
    )
}

/// Titlebar Workspace Launcher / workspace-switcher icon button.
///
/// Shares the same `GhostMuted` hover/press chrome as sibling titlebar controls
/// while exposing explicit Launcher / Switch Workspace label and hover help so
/// it is never confused with the sidebar file tree or a file-info button.
pub(crate) fn open_launcher_button(window_key: &crate::state::WinKey, theme: WorkbenchTheme) -> El {
    let label = crate::i18n::tr("shell.open_launcher");
    let help = crate::i18n::tr("shell.open_launcher_help");
    titlebar_icon_btn(
        TITLEBAR_OPEN_LAUNCHER_KEY,
        &glyphs::FOLDER,
        label,
        help,
        false,
        theme,
        window_key.on_tx(crate::workbench_host::show_workspace_launcher),
    )
}

pub(crate) fn comments_inspector_button(
    open_comments: bool,
    open_count: usize,
    theme: WorkbenchTheme,
) -> El {
    let label = crate::i18n::tr("panels.comments");
    let on_press = |state: &mut WorkbenchState, tx: &mut Tx| {
        let key = WorkbenchState::event_key(tx).to_owned();
        crate::workbench_host::toggle_comments_inspector(state, &key, tx);
    };
    if open_count == 0 {
        return titlebar_icon_btn(
            COMMENTS_TOGGLE_KEY,
            &ICON_COMMENTS,
            label.clone(),
            label,
            open_comments,
            theme,
            on_press,
        );
    }
    button_base(
        COMMENTS_TOGGLE_KEY,
        format!("{label} ({open_count})"),
        theme,
    )
    .help(label)
    .checked(open_comments)
    .h(26.0)
    .px(7.0)
    .gap(4.0)
    .items_center()
    .radius(6.0)
    .fill(if open_comments {
        theme.accent.alpha(if theme.dark { 0.22 } else { 0.14 })
    } else {
        rune::Color::TRANSPARENT
    })
    .on_press(on_press)
    .child(
        icon(&ICON_COMMENTS, 13.5)
            .color(if open_comments {
                theme.accent
            } else {
                theme.muted
            })
            .a11y_hidden(),
    )
    .child(
        text(open_count.to_string())
            .font(theme.mono_xs)
            .color(if open_comments {
                theme.accent
            } else {
                theme.muted
            })
            .a11y_hidden(),
    )
}

pub(crate) fn outline_inspector_button(open: bool, theme: WorkbenchTheme) -> El {
    let label = crate::i18n::tr("panels.outline");
    titlebar_icon_btn(
        INSPECTOR_TOGGLE_KEY,
        &rune_kit::shell::INSPECTOR,
        label.clone(),
        label,
        open,
        theme,
        |state, tx| {
            let key = WorkbenchState::event_key(tx).to_owned();
            if let Some(w) = state.windows.get_mut(&key) {
                w.outline_inspector_open = !w.outline_inspector_open;
            }
        },
    )
}

pub(crate) fn new_window_button(theme: WorkbenchTheme) -> El {
    titlebar_icon_btn(
        NEW_WINDOW_KEY,
        &glyphs::PLUS,
        crate::i18n::tr("shell.new_window_btn"),
        crate::i18n::tr("menu.new_window"),
        false,
        theme,
        open_workspace_window,
    )
}

/// Opens the closed command registry in the originating native window.
pub(crate) fn command_palette_button(theme: WorkbenchTheme) -> El {
    let shortcut = if cfg!(target_os = "macos") {
        "⌘K"
    } else {
        "Ctrl+K"
    };
    let label = crate::i18n::tr("command_palette.title");
    button_base(COMMANDS_KEY, label, theme)
        .help(format!(
            "{}  {shortcut}",
            crate::i18n::tr("menu.command_palette")
        ))
        .h(26.0)
        .px(8.0)
        .gap(5.0)
        .items_center()
        .radius(6.0)
        .fill(theme.hover)
        .hover(theme.active_tab)
        .press(theme.active_tab)
        .on_press(|state: &mut WorkbenchState, tx: &mut Tx| {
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
                .font(theme.mono_xs)
                .color(theme.muted)
                .a11y_hidden(),
        )
}

#[cfg(test)]
#[path = "window_tests.rs"]
mod tests;
