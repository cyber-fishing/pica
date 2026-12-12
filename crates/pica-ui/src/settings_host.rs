//! Host wiring for [`crate::settings`]: one shared session per application,
//! one draft panel per window, and the applied theme every surface paints
//! with.
//!
//! [`crate::settings`] owns the durable model, the per-window draft and the
//! settings page; this module owns the glue between them and the shell. It is
//! deliberately small: settings needs no background scheduling, only
//! ownership routing and the applied-settings derivation.
//!
//! # State ownership
//!
//! - `WorkbenchState` holds one [`crate::settings::SharedSettings`] created by
//!   [`crate::settings::user_settings`] (tests use the in-memory session, so
//!   no test touches the platform configuration).
//! - `WindowState` holds one [`crate::settings::SettingsPanel`] whose owner is
//!   the Rune window key. Dropping the window releases only its own preview;
//!   another window's preview survives.
//!
//! # The page
//!
//! The palette's `Settings` command sets the panel's `open` flag; while it is
//! set, the window's content area shows the settings page instead of the
//! document. The page's own Save/Cancel/Close controls work through the lens;
//! Escape closes it from anywhere inside through [`panel_view`]'s preview
//! handler (focused text fields skip `on_key`, so the preview walk carries the
//! key).
//!
//! # The applied theme
//!
//! Every workbench surface paints with [`applied_theme`] instead of
//! `WorkbenchTheme::new`, so a theme choice or typography preview takes effect
//! immediately in every window. [`applied_typography`] feeds the document
//! layout's block and leaf spacing.

use pica_settings::{ThemeSetting, TypographySettings};
use rune::{Cx, El, KeyEvent, el};

use crate::state::{WindowHost, WindowView, WorkbenchRead};
use crate::theme::WorkbenchTheme;

fn read_env_theme_override() -> Option<ThemeSetting> {
    match std::env::var("PICA_THEME")
        .ok()?
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "dark" => Some(ThemeSetting::Dark),
        "light" => Some(ThemeSetting::Light),
        _ => None,
    }
}

fn env_theme_override() -> Option<ThemeSetting> {
    #[cfg(test)]
    {
        read_env_theme_override()
    }
    #[cfg(not(test))]
    {
        static CACHED: std::sync::OnceLock<Option<ThemeSetting>> = std::sync::OnceLock::new();
        *CACHED.get_or_init(read_env_theme_override)
    }
}

/// The theme every workbench surface paints with: the committed or previewed
/// settings resolved against the host appearance (with optional `PICA_THEME=light|dark`
/// override matching GPUI).
///
/// A preview applied from any window is shared application state, so this
/// derivation is identical in every window until the preview is saved or
/// cancelled.
/// Resolves `settings` against `system_dark` (respecting `PICA_THEME=light|dark`).
#[must_use]
pub(crate) fn theme_for_settings(
    settings: &pica_settings::Settings,
    system_dark: bool,
) -> WorkbenchTheme {
    crate::settings::workbench_theme_with_override(settings, env_theme_override(), system_dark)
}

#[must_use]
pub(crate) fn applied_theme(state: &impl WorkbenchRead, system_dark: bool) -> WorkbenchTheme {
    state
        .window()
        .settings_panel
        .with_applied(|settings| theme_for_settings(settings, system_dark))
}

/// Resolves the layout-safe [`crate::layout_engine::DocumentStyleSheet`] for `settings`
/// and optional active custom syntax rules.
#[must_use]
pub(crate) fn stylesheet_for_settings(
    settings: &pica_settings::Settings,
    system_dark: bool,
) -> crate::layout_engine::DocumentStyleSheet {
    let theme = theme_for_settings(settings, system_dark);
    crate::layout_engine::DocumentStyleSheet::resolve_with_custom_syntax(
        theme,
        &settings.typography,
        &settings.styles,
        &settings.custom_syntax,
    )
}

/// The applied document stylesheet for the editor layout engine (typography,
/// per-syntax block & inline styles, custom syntax inline headroom, and anti-overlap metrics).
#[must_use]
pub(crate) fn applied_stylesheet(
    state: &impl WorkbenchRead,
    system_dark: bool,
) -> crate::layout_engine::DocumentStyleSheet {
    let ws_custom = if state.window().syntax_studio.is_open() {
        &state.window().syntax_studio.draft_workspace
    } else {
        &state.window().sub.workspace_custom_syntax
    };
    state.window().settings_panel.with_applied(|settings| {
        let theme = theme_for_settings(settings, system_dark);
        let merged =
            crate::custom_syntax::effective_custom_syntax(&settings.custom_syntax, ws_custom);
        crate::layout_engine::DocumentStyleSheet::resolve_with_custom_syntax(
            theme,
            &settings.typography,
            &settings.styles,
            &merged,
        )
    })
}

/// The applied document typography for the editor layout (block and leaf
/// spacing between paragraphs).
#[must_use]
pub(crate) fn applied_typography(state: &impl WorkbenchRead) -> TypographySettings {
    state
        .window()
        .settings_panel
        .with_applied(|settings| settings.typography.clone())
}

/// The applied theme preference, for surfaces with their own palettes that
/// still honor the light/dark choice (the search and outline panels).
#[must_use]
pub(crate) fn applied_theme_preference(state: &impl WorkbenchRead) -> ThemeSetting {
    env_theme_override().unwrap_or_else(|| {
        state
            .window()
            .settings_panel
            .with_applied(|settings| settings.appearance.theme)
    })
}

/// Mounts the settings page for the window `window_key`.
///
/// Escape closes the page from anywhere inside it (the typography fields are
/// text controls, so the key arrives through the preview walk, not `on_key`)
/// and returns focus to the editor. The page's own Close button and the
/// palette command use the same toggle.
/// Mounts the settings page with an optional dynamically plugged Backup & Sync
/// card when the official `backup_sync` plugin is enabled.
pub(crate) fn panel_view_with_backup<S: WindowHost>(
    state: &WindowView<'_>,
    cx: &mut Cx<S>,
    key: &str,
    backup_card: Option<El>,
) -> El {
    let window_key = key.to_owned();
    el().key("settings-section")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .h_full()
        .on_key_preview(|state: &mut S, event: &KeyEvent, tx| {
            if matches!(event.key, rune::Key::Escape) {
                let key = S::event_key(tx).to_owned();
                let recording = state
                    .view(Some(key.as_str()))
                    .is_some_and(|v| v.window.settings_panel.is_recording_shortcut());
                if recording {
                    return false;
                }
                state.route(&key, |window| {
                    window.window.settings_panel.set_open(false);
                    if window.window.sub.active_surface
                        == crate::workbench_host::ActiveSurface::Settings
                    {
                        window.window.sub.active_surface =
                            crate::workbench_host::ActiveSurface::Document;
                    }
                });
                tx.focus(crate::view::EDITOR_KEY, false);
                true
            } else {
                false
            }
        })
        .child(crate::settings::view_with_plugin_cards(
            &state.window.settings_panel,
            cx,
            backup_card,
            move |state| {
                state
                    .settings_panel_mut(&window_key)
                    .unwrap_or_else(|| unreachable!("view's Rune window exists"))
            },
        ))
}
