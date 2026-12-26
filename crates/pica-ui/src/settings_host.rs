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

use crate::state::{WindowHost, WindowView, WorkbenchRead, WorkbenchState};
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

#[derive(Clone, PartialEq)]
struct StylesheetCacheKey {
    system_dark: bool,
    env_override: Option<ThemeSetting>,
    appearance: pica_settings::AppearanceSettings,
    typography: TypographySettings,
    styles: pica_settings::SyntaxStylesSettings,
    custom_sig: u64,
}

const MAX_STYLESHEET_CACHE: usize = 8;

std::thread_local! {
    static STYLESHEET_CACHE: std::cell::RefCell<
        Vec<(StylesheetCacheKey, crate::layout_engine::DocumentStyleSheet)>
    > = const { std::cell::RefCell::new(Vec::new()) };
}

fn resolve_cached_stylesheet(
    settings: &pica_settings::Settings,
    custom_rules: &pica_markdown::CustomSyntaxRuleSet,
    custom_sig: u64,
    system_dark: bool,
) -> crate::layout_engine::DocumentStyleSheet {
    let key = StylesheetCacheKey {
        system_dark,
        env_override: env_theme_override(),
        appearance: settings.appearance,
        typography: settings.typography.clone(),
        styles: settings.styles.clone(),
        custom_sig,
    };
    STYLESHEET_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if let Some(pos) = cache.iter().position(|(k, _)| k == &key) {
            let entry = cache.remove(pos);
            let sheet = entry.1;
            cache.insert(0, entry);
            return sheet;
        }
        let theme = theme_for_settings(settings, system_dark);
        let sheet = crate::layout_engine::DocumentStyleSheet::resolve_with_custom_syntax(
            theme,
            &settings.typography,
            &settings.styles,
            custom_rules,
        );
        cache.insert(0, (key, sheet));
        cache.truncate(MAX_STYLESHEET_CACHE);
        sheet
    })
}

/// Resolves the layout-safe [`crate::layout_engine::DocumentStyleSheet`] for `settings`
/// and optional active custom syntax rules.
#[must_use]
pub(crate) fn stylesheet_for_settings(
    settings: &pica_settings::Settings,
    system_dark: bool,
) -> crate::layout_engine::DocumentStyleSheet {
    let sig = settings.custom_syntax.signature();
    resolve_cached_stylesheet(settings, &settings.custom_syntax, sig, system_dark)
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
        let bundle = crate::custom_syntax::effective_custom_syntax_bundle(
            &settings.custom_syntax,
            ws_custom,
        );
        resolve_cached_stylesheet(settings, &bundle.rules, bundle.signature, system_dark)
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

/// Close the singleton tab as well as the settings panel. Otherwise the dock
/// can still target Settings after the editor has regained focus.
pub(crate) fn close_settings(state: &mut WorkbenchState, key: &str, tx: &mut rune::Tx) {
    let Some(window) = state.windows.get_mut(key) else {
        return;
    };
    if !window.settings_panel.save_interactive(tx) {
        return;
    }
    let slot = window.sub.dock.active_pane;
    crate::workbench_host::close_pane_tab(state, key, slot, &crate::dock::PaneTab::Settings);
    crate::workbench_host::restore_after_tool(state, key, tx);
    crate::window::sync_launcher_window_size(state, key, tx);
    if state.has_workspace {
        tx.focus(state.active_editor_key(key), false);
    } else {
        tx.focus("welcome-settings-btn", false);
    }
}

pub(crate) fn panel_view_with_backup(
    state: &WindowView<'_>,
    cx: &mut Cx<WorkbenchState>,
    key: &str,
    backup_card: Option<El>,
    show_close_button: bool,
) -> El {
    let window_key = key.to_owned();
    let close_key = key.to_owned();
    el().key("settings-section")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .h_full()
        .on_key_preview(|state: &mut WorkbenchState, event: &KeyEvent, tx| {
            if event.key != rune::Key::Escape {
                return false;
            }
            let key = WorkbenchState::event_key(tx).to_owned();
            let Some(panel) = state.settings_panel_mut(&key) else {
                return false;
            };
            if panel.is_recording_shortcut() {
                return false;
            }
            if !panel.search_query().is_empty() {
                panel.clear_search_and_focus(tx);
            } else {
                close_settings(state, &key, tx);
            }
            true
        })
        .child(crate::settings::view_with_plugin_cards(
            &state.window.settings_panel,
            cx,
            backup_card,
            show_close_button,
            move |state, tx| close_settings(state, &close_key, tx),
            move |state| {
                state
                    .settings_panel_mut(&window_key)
                    .unwrap_or_else(|| unreachable!("view's Rune window exists"))
            },
        ))
}
