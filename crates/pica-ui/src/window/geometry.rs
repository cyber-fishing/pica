//! Native OS window sizing profiles (Launcher / Notebook / Workbench), work-area clamping,
//! and titlebar band height calculations.

use rune::Tx;

use crate::state::{MAIN_WINDOW_KEY, WorkbenchState};

/// Default full workbench window size in logical points.
pub(crate) const WORKBENCH_DEFAULT_SIZE: (f32, f32) = (1200.0, 800.0);
/// Minimum full workbench window size in logical points.
pub(super) const WORKBENCH_MIN_SIZE: (f32, f32) = (640.0, 420.0);
/// Independent default normal window size for Quick Note & Single-File notebook mode.
pub(crate) const NOTEBOOK_DEFAULT_SIZE: (f32, f32) = (900.0, 640.0);
/// Minimum notebook window size in logical points.
pub(crate) const NOTEBOOK_MIN_SIZE: (f32, f32) = (560.0, 400.0);
/// Compact initial startup Launcher window size in logical points (Spotlight / JetBrains style).
pub(crate) const LAUNCHER_WINDOW_SIZE: (f32, f32) = (560.0, 500.0);
/// Minimum compact Launcher window size in logical points.
pub(crate) const LAUNCHER_MIN_SIZE: (f32, f32) = (460.0, 360.0);
/// Unified titlebar band height in points (centres macOS traffic lights and
/// matches Windows/Wayland caption buttons via `App::titlebar` + `WindowTitlebar`).
pub(crate) const TITLEBAR_HEIGHT: f32 = 40.0;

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

pub(super) fn primary_display_work_area_logical() -> Option<(f32, f32)> {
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
pub(super) fn saved_workbench_window_size(state: &WorkbenchState) -> (f32, f32) {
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
pub(super) fn saved_notebook_window_size(state: &WorkbenchState) -> (f32, f32) {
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
pub(super) fn desired_window_size_profile(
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
