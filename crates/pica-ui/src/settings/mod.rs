//! Rune-native settings page and the per-window draft behind it.
//!
//! The durable model is `pica-settings`: this module never copies its ranges,
//! defaults or validation. A panel keeps a per-window draft; the shared
//! [`SettingsSession`] holds the committed store plus at most one validated
//! preview. The preview's owner is the Rune window key that applied it, so
//! another window's reload cannot discard it. Only Save calls
//! [`SettingsStore::save`], which validates again and writes atomically; every
//! other edit is a preview that disappears when its owner reloads.
//!
//! Colours stay Rune-native: [`workbench_theme`] resolves the built-in
//! light/dark/system choice against the host appearance and maps document
//! typography onto the Rune [`WorkbenchTheme`]. There is no GPUI adapter.
//!
//! The host installs one [`SharedSettings`] per application (start with
//! [`user_settings`]), gives each window a [`SettingsPanel`], and mounts
//! [`view`] through `crate::settings_host`, which owns the window toggle and
//! the window-keyed panel lookup. Every other workbench surface should paint
//! with [`workbench_theme`] instead of `WorkbenchTheme::new`.

mod forms;
mod panel;
mod panel_actions;
mod panel_plugins;
mod session;
mod typography_rail;
mod updates;
mod view;

use pica_settings::{AUTO_SAVE_DELAY_MAX, AUTO_SAVE_DELAY_MIN, ThemeSetting};

use crate::setting_item::NumericSpec;

const SETTINGS_PANEL_KEY: &str = "settings-panel";
pub(crate) const SETTINGS_BODY_KEY: &str = "settings-body";
const SETTINGS_MESSAGE_KEY: &str = "settings-message";
const SETTINGS_PREVIEW_NOTE_KEY: &str = "settings-preview-note";
const SETTINGS_LOAD_NOTICE_KEY: &str = "settings-load-notice";
const SETTINGS_SAVE_KEY: &str = "settings-save";
const SETTINGS_CANCEL_KEY: &str = "settings-cancel";
const SETTINGS_CLOSE_KEY: &str = "settings-close";
const THEME_GROUP_KEY: &str = "settings-theme-group";
const TYPOGRAPHY_SAMPLE_KEY: &str = "settings-typography-sample";

const TYPOGRAPHY_SAMPLE: &str =
    "潮水退去后，石阶露出了一行水印。At low tide the steps reappear. 🙂";

/// Theme choices in display order, paired with their i18n keys.
const THEME_CHOICES: [(ThemeSetting, &str); 3] = [
    (ThemeSetting::System, "settings.system"),
    (ThemeSetting::Light, "settings.light"),
    (ThemeSetting::Dark, "settings.dark"),
];

/// Declarative numeric constraints for `files.auto_save_delay_ms`.
pub(crate) const AUTO_SAVE_DELAY_SPEC: NumericSpec = NumericSpec::integer(
    AUTO_SAVE_DELAY_MIN as f64,
    AUTO_SAVE_DELAY_MAX as f64,
    500.0,
)
.page_step(2000.0)
.unit("ms");

#[cfg(test)]
#[allow(unused_imports)]
pub(crate) use self::forms::workbench_theme;
#[allow(unused_imports)]
pub(crate) use self::forms::{
    CoreSettingsForm, ExportHealthState, ExportQuickAction, FeishuProbeState, PromptEditorForm,
    SettingsHostRequests, TypographyField, TypographyForm, resolved_dark,
    workbench_theme_with_override,
};
#[allow(unused_imports)]
pub(crate) use self::panel::SettingsPanel;
#[allow(unused_imports)]
pub(crate) use self::session::session_at;
#[allow(unused_imports)]
pub(crate) use self::session::{SettingsSession, SharedSettings, in_memory_session, user_settings};
pub(crate) use self::updates::{DownloadState, UpdateCheckState, UpdateNotice};
#[cfg(test)]
#[allow(unused_imports)]
pub(crate) use self::view::view;
#[allow(unused_imports)]
pub(crate) use self::view::{PanelLens, view_with_plugin_cards};

/// Stable keys of the page's controls, shared with the host's tests.
#[cfg(test)]
pub(crate) const PANEL_KEY: &str = SETTINGS_PANEL_KEY;
/// The Save control's stable key, shared with the host's tests.
#[cfg(test)]
pub(crate) const SAVE_KEY: &str = SETTINGS_SAVE_KEY;
/// The Cancel control's stable key, shared with the host's tests.
#[cfg(test)]
pub(crate) const CANCEL_KEY: &str = SETTINGS_CANCEL_KEY;
/// The preview note's stable key, shared with the host's tests.
#[cfg(test)]
pub(crate) const PREVIEW_NOTE_KEY: &str = SETTINGS_PREVIEW_NOTE_KEY;
/// The dark theme segment's stable path key inside `settings-theme-group`, shared with tests.
#[cfg(test)]
pub(crate) const THEME_DARK_KEY: &str = "settings-theme-group/segment2";

#[cfg(test)]
#[allow(unused_imports)]
use {
    crate::i18n::tr_fmt,
    crate::keybindings::{KeybindingsHost, RebindError, SharedKeybindings},
    crate::plugins::PluginTransition,
    crate::setting_item::{self, SettingItemMeta},
    crate::settings_sections::SettingsSection,
    crate::theme::WorkbenchTheme,
    pica_export::{ExportRuntime, RuntimeStatus},
    pica_settings::{
        AccentPalette, AiPromptsSettings, AutoSaveMode, FONT_SIZE_DEFAULT, FONT_SIZE_MAX,
        FONT_SIZE_MIN, FileOpenGesture, FileOpenLocation, LEAF_SPACING_MAX, LEAF_SPACING_MIN,
        LETTER_SPACING_MAX, LETTER_SPACING_MIN, LINE_HEIGHT_MAX, LINE_HEIGHT_MIN, Language,
        LaunchBehavior, MAX_LINE_WIDTH_MAX, MAX_LINE_WIDTH_MIN, MarkdownViewMode, PAGE_MARGIN_MAX,
        PAGE_MARGIN_MIN, PARAGRAPH_SPACING_MAX, PARAGRAPH_SPACING_MIN, PromptTemplate, Settings,
        SettingsChange, SettingsError, SettingsNotice, SettingsStore, SpellCheckLevel,
        TypographySettings,
    },
    pica_workbench::keybindings::KeyChord,
    pica_workbench::plugin_host::{PluginHost, PluginSummary},
    pica_workbench::plugin_packs::PackRegistry,
    rune::{
        Cx, El, InputMode, LiveRegion, ScrollSpec, ShortcutError, TextEdit, TextStyle, Waker, col,
        el, icon, row, text, text_input,
    },
    rune_kit::{
        Button, ButtonVariant, ControlSize, NumberFieldState, ShortcutRecorderState, glyphs,
    },
    std::cell::RefCell,
    std::collections::BTreeMap,
    std::rc::Rc,
};

#[cfg(test)]
#[path = "../settings_tests.rs"]
mod tests;
