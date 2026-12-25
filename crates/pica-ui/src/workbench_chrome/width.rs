//! Width and recessed-shell stage framing shared by the canvas, hit testing, and virtualized document.
use super::*;

/// Unified corner radius for the elevated document stage frame (matches `kit.radius.xl`).
pub(crate) const FRAME_RADIUS: f32 = 10.0;

/// Calm breathing inset around the elevated document stage inside the recessed shell.
pub(crate) const SHELL_INSET: f32 = 6.0;

/// Whether the left navigation sidebar fits alongside the open split columns
/// without crushing panes below `Dock::min_pane_size(240.0)`.
#[must_use]
pub(crate) fn sidebar_fits(w: &crate::state::WindowState) -> bool {
    let columns = w.sub.dock.columns();
    if columns <= 1 {
        return true;
    }
    let sidebar_w = w.sub.sidebar_width.clamp(
        pica_settings::SIDEBAR_WIDTH_MIN,
        pica_settings::SIDEBAR_WIDTH_MAX,
    );
    w.sub.viewport_width >= sidebar_w + 42.0 + (columns as f32) * 240.0
}

/// Whether the left workspace sidebar (`navigation-column`) is actually mounted.
/// Yields automatically when multiple split columns leave insufficient width.
#[must_use]
pub(crate) fn sidebar_visible(window: &crate::state::WindowState) -> bool {
    if window.syntax_studio.is_open()
        || actions::focused(window)
        || window.sub.session_mode.hide_workspace_chrome()
        || window.sub.session_mode.is_quick_note()
    {
        return false;
    }
    if window.settings_panel.is_open() {
        return window.settings_panel.show_files;
    }
    (!window.sub.sidebar_collapsed || window.search_open) && sidebar_fits(window)
}

/// Returns `(left_inset, right_inset, bottom_inset, border_px)` around the
/// elevated `document-stage-card` inside the recessed shell, shared identically
/// by `document_stage_frame` and `estimated_pane_width` so layout estimates never drift.
#[must_use]
pub(crate) fn document_stage_insets(window: &crate::state::WindowState) -> (f32, f32, f32, f32) {
    if window.settings_panel.is_open() || window.syntax_studio.is_open() {
        return (0.0, 0.0, 0.0, 0.0);
    }
    let is_quick_note = window.sub.session_mode.is_quick_note();
    let left_chrome_visible = actions::activity_visible(window)
        || (is_quick_note && !window.sub.inbox_sidebar_collapsed)
        || sidebar_visible(window);
    let right_chrome_visible = outline_inspector_visible(window);
    let inset_l = if left_chrome_visible {
        0.0
    } else {
        SHELL_INSET
    };
    let inset_r = if right_chrome_visible {
        0.0
    } else {
        SHELL_INSET
    };
    (inset_l, inset_r, SHELL_INSET, 1.0)
}

/// Wraps the main document column inside a Darkline-style recessed shell tray
/// and rounded `FRAME_RADIUS` stage card.
pub(crate) fn document_stage_frame(
    window: &crate::state::WindowState,
    theme: WorkbenchTheme,
    recovery_banner: El,
    scattered_media_banner: Option<El>,
    find_bar: El,
    surface: El,
) -> El {
    let (inset_l, inset_r, inset_b, border) = document_stage_insets(window);
    let paper_radius = if border > 0.0 { FRAME_RADIUS } else { 0.0 };
    let mut stage = col()
        .key("document-stage-card")
        .motion(rune::Spring::NONE)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .radius(paper_radius)
        .clip_rounded(paper_radius)
        .fill(theme.paper);
    if border > 0.0 {
        stage = stage.border(
            border,
            theme.rule.alpha(if theme.dark { 0.65 } else { 0.85 }),
        );
    }
    col()
        .key("workspace-main")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .pl(inset_l)
        .pr(inset_r)
        .pb(inset_b)
        .motion(rune::Spring::NONE)
        .child(
            stage
                .child(recovery_banner)
                .children(scattered_media_banner)
                .child(find_bar)
                .child(
                    col()
                        .key("main-surface-slot")
                        .motion(rune::Spring::NONE)
                        .w_full()
                        .grow(1.0)
                        .min_h(0.0)
                        .child(surface),
                ),
        )
}

pub(crate) fn estimated_pane_width(
    window: &crate::state::WindowState,
    pane_slot: Option<crate::dock::PaneSlotId>,
) -> f32 {
    let inspector_w = right_inspector_width(window);
    let activity_w = if actions::activity_visible(window) {
        42.0
    } else {
        0.0
    };
    let sidebar_w = if window.sub.session_mode.is_quick_note() {
        if window.sub.inbox_sidebar_collapsed || window.syntax_studio.is_open() {
            0.0
        } else {
            window.sub.inbox_sidebar_width
        }
    } else if sidebar_visible(window) {
        window.sub.sidebar_width.clamp(
            pica_settings::SIDEBAR_WIDTH_MIN,
            pica_settings::SIDEBAR_WIDTH_MAX,
        )
    } else {
        0.0
    };
    let (inset_l, inset_r, _, border) = document_stage_insets(window);
    let stage_chrome_x = inset_l + inset_r + border * 2.0;
    let total_main_w =
        (window.sub.viewport_width - activity_w - inspector_w - sidebar_w - stage_chrome_x)
            .max(240.0);
    window.sub.dock.slot_width(pane_slot, total_main_w)
}
