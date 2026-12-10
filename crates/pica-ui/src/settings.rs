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

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};

use pica_export::{ExportRuntime, RuntimeStatus};
use pica_lark::{CancelToken as LarkCancelToken, FeishuMarkdownCli, LarkEnv, LarkTransport as _};
use pica_release::UpdateCheck;
use pica_settings::{
    AccentPalette, AiPromptsSettings, AutoSaveMode, BlockExportStrategySetting,
    CustomBlockKindSetting, CustomBlockRuleSetting, CustomInlineRuleSetting, FONT_SIZE_DEFAULT,
    FileOpenGesture, FileOpenLocation, InlineExportStrategySetting, Language, LaunchBehavior,
    MarkdownViewMode, PromptTemplate, Settings, SettingsChange, SettingsError, SettingsNotice,
    SettingsStore, StylePresetId, StyleSnippet, SyntaxStylesSettings, ThemeSetting,
    TypographySettings, is_valid_color_spec,
};
use pica_workbench::actions::rebindable_actions;
use pica_workbench::keybindings::KeyChord;
use pica_workbench::plugin_host::{PluginHost, PluginSummary};
use pica_workbench::plugin_packs::PackRegistry;
use rune::{
    Color, Cx, El, InputMode, LiveRegion, Orientation, ScrollSpec, ShortcutError, TextEdit,
    TextStyle, Waker, col, el, icon, row, text, text_input,
};
use rune_kit::{Button, ButtonVariant, ControlSize, ShortcutRecorderState, glyphs};

use crate::keybindings::{KeybindingsHost, RebindError, SharedKeybindings, chord_to_rune_shortcut};
use crate::plugins::PluginTransition;
use crate::settings_sections::SettingsSection;
use crate::theme::{WorkbenchTheme, focus_color};

const SETTINGS_PANEL_KEY: &str = "settings-panel";
const SETTINGS_BODY_KEY: &str = "settings-body";
const SETTINGS_MESSAGE_KEY: &str = "settings-message";
const SETTINGS_PREVIEW_NOTE_KEY: &str = "settings-preview-note";
const SETTINGS_LOAD_NOTICE_KEY: &str = "settings-load-notice";
const SETTINGS_SAVE_KEY: &str = "settings-save";
const SETTINGS_CANCEL_KEY: &str = "settings-cancel";
const SETTINGS_CLOSE_KEY: &str = "settings-close";
const THEME_GROUP_KEY: &str = "settings-theme-group";
const TYPOGRAPHY_SAMPLE_KEY: &str = "settings-typography-sample";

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
/// The dark theme radio's stable key, shared with the host's tests.
#[cfg(test)]
pub(crate) const THEME_DARK_KEY: &str = THEME_CHOICES[2].1;

const TYPOGRAPHY_SAMPLE: &str =
    "潮水退去后，石阶露出了一行水印。At low tide the steps reappear. 🙂";

/// Theme choices in display order, with their stable element keys and i18n keys.
const THEME_CHOICES: [(ThemeSetting, &str, &str); 3] = [
    (
        ThemeSetting::System,
        "settings-theme-system",
        "settings.system",
    ),
    (
        ThemeSetting::Light,
        "settings-theme-light",
        "settings.light",
    ),
    (ThemeSetting::Dark, "settings-theme-dark", "settings.dark"),
];

/// The shared handle installed once per application and cloned into panels.
pub(crate) type SharedSettings = Rc<RefCell<SettingsSession>>;

/// Creates the application's shared session from the platform user config.
///
/// Load warnings stay non-destructive: they surface through
/// [`SettingsSession::notice`] and nothing is written until Save.
pub(crate) fn user_settings() -> SharedSettings {
    Rc::new(RefCell::new(SettingsSession::user()))
}

/// A test session over one explicit settings file, so tests never touch the
/// platform user configuration.
#[cfg(test)]
pub(crate) fn session_at(path: impl Into<std::path::PathBuf>) -> SharedSettings {
    Rc::new(RefCell::new(SettingsSession::load(path)))
}

/// An isolated session without a durable file, for UI tests and benchmarks.
pub(crate) fn in_memory_session() -> SharedSettings {
    Rc::new(RefCell::new(SettingsSession::in_memory()))
}

/// The committed settings store plus the one applied but unsaved preview.
///
/// The application owns one session and shares a [`SharedSettings`] handle with
/// every window's panel. Only [`Self::save`] persists; previews are validated
/// in memory and never create or modify the settings file.
pub(crate) struct SettingsSession {
    store: SettingsStore,
    preview: Option<Preview>,
    revision: u64,
    async_layout_io: bool,
    layout_writer: Option<std::sync::mpsc::Sender<(std::path::PathBuf, Settings)>>,
}

/// One validated preview and the Rune window key that applied it.
struct Preview {
    owner: String,
    settings: Settings,
}

impl SettingsSession {
    fn user() -> Self {
        let mut session = Self::from_store(SettingsStore::user());
        session.async_layout_io = true;
        session
    }

    #[cfg(test)]
    fn load(path: impl Into<std::path::PathBuf>) -> Self {
        Self::from_store(SettingsStore::load(path))
    }

    fn in_memory() -> Self {
        Self::from_store(SettingsStore::in_memory())
    }

    fn from_store(store: SettingsStore) -> Self {
        Self {
            store,
            preview: None,
            revision: 1,
            async_layout_io: false,
            layout_writer: None,
        }
    }

    /// Monotonic counter incremented whenever the effective applied settings change.
    #[must_use]
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    /// The committed, already persisted settings.
    pub(crate) fn settings(&self) -> &Settings {
        self.store.settings()
    }

    /// The settings currently in effect: the preview when one is applied.
    pub(crate) fn applied(&self) -> &Settings {
        self.preview
            .as_ref()
            .map_or_else(|| self.store.settings(), |preview| &preview.settings)
    }

    /// The window key owning the applied preview, if any.
    pub(crate) fn preview_owner(&self) -> Option<&str> {
        self.preview.as_ref().map(|preview| preview.owner.as_str())
    }

    /// The non-destructive load warning from the store, if any.
    pub(crate) fn notice(&self) -> Option<&SettingsNotice> {
        self.store.notice()
    }

    /// Validates `next` with `pica-settings` and applies it in memory only.
    ///
    /// The latest preview takes ownership, including one from another window;
    /// only that owner can release it. Previewing the committed values applies
    /// nothing and releases any previous preview.
    ///
    /// # Errors
    ///
    /// Returns the store's validation failure without changing the applied
    /// settings.
    pub(crate) fn preview(
        &mut self,
        owner: impl Into<String>,
        next: Settings,
    ) -> Result<(), SettingsError> {
        next.validate()?;
        if next == *self.store.settings() {
            if self.preview.take().is_some() {
                self.revision = self.revision.wrapping_add(1);
            }
            return Ok(());
        }
        self.preview = Some(Preview {
            owner: owner.into(),
            settings: next,
        });
        self.revision = self.revision.wrapping_add(1);
        Ok(())
    }

    /// Releases this owner's preview and restores the committed settings.
    ///
    /// Another window's preview is left untouched and `false` is returned.
    pub(crate) fn cancel_preview(&mut self, owner: &str) -> bool {
        if self.preview_owner() != Some(owner) {
            return false;
        }
        self.preview = None;
        self.revision = self.revision.wrapping_add(1);
        true
    }

    /// Atomically persists `next` through [`SettingsStore::save`], the only
    /// validation and write path. On failure the committed value, the applied
    /// preview and the file stay untouched.
    ///
    /// # Errors
    ///
    /// Returns the store's validation or persistence failure.
    pub(crate) fn save(&mut self, next: Settings) -> Result<SettingsChange, SettingsError> {
        let change = self.store.save(next)?;
        self.preview = None;
        self.revision = self.revision.wrapping_add(1);
        Ok(change)
    }

    /// Reloads committed settings from disk when this session is file-backed,
    /// discarding any active unsaved preview so CLI edits take effect live.
    pub(crate) fn reload_from_disk(&mut self) -> Result<bool, SettingsError> {
        let Some(path) = self.store.path().map(std::path::Path::to_path_buf) else {
            return Ok(false);
        };
        let raw = std::fs::read_to_string(&path).map_err(|source| SettingsError::Io {
            action: "read",
            path: path.clone(),
            source,
        })?;
        let next = Settings::from_toml(&raw)?;
        let changed = next != *self.store.settings() || self.preview.is_some();
        self.store.set_runtime(next)?;
        self.preview = None;
        if changed {
            self.revision = self.revision.wrapping_add(1);
        }
        Ok(changed)
    }

    /// Applies a validated external settings snapshot directly (used by live IPC
    /// reload when running an in-memory settings session).
    pub(crate) fn apply_external_settings(&mut self, next: Settings) -> Result<(), SettingsError> {
        next.validate()?;
        self.store.set_runtime(next)?;
        self.preview = None;
        self.revision = self.revision.wrapping_add(1);
        Ok(())
    }

    /// Whether this session is backed by a durable on-disk `settings.toml` path.
    #[must_use]
    pub(crate) fn has_disk_path(&self) -> bool {
        self.store.path().is_some()
    }

    /// Persists sidebar geometry into `Settings.layout` without discarding any
    /// unrelated unsaved preview draft. Writes off the main thread in interactive
    /// sessions so sidebar drag/collapse handlers never stall the UI thread.
    pub(crate) fn persist_layout(&mut self, sidebar_width: f32, sidebar_collapsed: bool) {
        let clamped = sidebar_width.clamp(
            pica_settings::SIDEBAR_WIDTH_MIN,
            pica_settings::SIDEBAR_WIDTH_MAX,
        );
        let current = self.store.settings();
        if (current.layout.sidebar_width - clamped).abs() < 0.5
            && current.layout.sidebar_collapsed == sidebar_collapsed
        {
            return;
        }
        let mut next = current.clone();
        next.layout.sidebar_width = clamped;
        next.layout.sidebar_collapsed = sidebar_collapsed;
        if self.async_layout_io
            && let Some(path) = self.store.path().map(std::path::Path::to_path_buf)
        {
            let _ = self.store.set_runtime(next.clone());
            if self.layout_writer.is_none() {
                let (tx, rx) = std::sync::mpsc::channel::<(std::path::PathBuf, Settings)>();
                let _ = rune::task::spawn("pica-settings-layout-io", move || {
                    while let Ok((dest, latest)) = rx.recv() {
                        let mut final_dest = dest;
                        let mut final_settings = latest;
                        while let Ok((d, s)) = rx.try_recv() {
                            final_dest = d;
                            final_settings = s;
                        }
                        let mut disk = SettingsStore::load(&final_dest);
                        let _ = disk.save(final_settings);
                    }
                });
                self.layout_writer = Some(tx);
            }
            if let Some(tx) = &self.layout_writer {
                let _ = tx.send((path, next));
            }
        } else {
            let _ = self.store.save(next);
        }
        if let Some(preview) = &mut self.preview {
            preview.settings.layout.sidebar_width = clamped;
            preview.settings.layout.sidebar_collapsed = sidebar_collapsed;
        }
        self.revision = self.revision.wrapping_add(1);
    }

    /// Persists page margin and reading column width into `Settings.typography` off the
    /// main thread during interactive sessions so margin-drag handles never block UI frames.
    pub(crate) fn persist_page_geometry(&mut self, page_margin: f32, max_line_width: f32) {
        let clamped_margin = page_margin.clamp(
            pica_settings::PAGE_MARGIN_MIN,
            pica_settings::PAGE_MARGIN_MAX,
        );
        let clamped_width = max_line_width.clamp(
            pica_settings::MAX_LINE_WIDTH_MIN,
            pica_settings::MAX_LINE_WIDTH_MAX,
        );
        let current = self.store.settings();
        if (current.typography.page_margin - clamped_margin).abs() < 0.5
            && (current.typography.max_line_width - clamped_width).abs() < 0.5
        {
            return;
        }
        let mut next = current.clone();
        next.typography.page_margin = clamped_margin;
        next.typography.max_line_width = clamped_width;
        if self.async_layout_io
            && let Some(path) = self.store.path().map(std::path::Path::to_path_buf)
        {
            let _ = self.store.set_runtime(next.clone());
            if self.layout_writer.is_none() {
                let (tx, rx) = std::sync::mpsc::channel::<(std::path::PathBuf, Settings)>();
                let _ = rune::task::spawn("pica-settings-layout-io", move || {
                    while let Ok((dest, latest)) = rx.recv() {
                        let mut final_dest = dest;
                        let mut final_settings = latest;
                        while let Ok((d, s)) = rx.try_recv() {
                            final_dest = d;
                            final_settings = s;
                        }
                        let mut disk = SettingsStore::load(&final_dest);
                        let _ = disk.save(final_settings);
                    }
                });
                self.layout_writer = Some(tx);
            }
            if let Some(tx) = &self.layout_writer {
                let _ = tx.send((path, next));
            }
        } else {
            let _ = self.store.save(next);
        }
        if let Some(preview) = &mut self.preview {
            preview.settings.typography.page_margin = clamped_margin;
            preview.settings.typography.max_line_width = clamped_width;
        }
        self.revision = self.revision.wrapping_add(1);
    }
}

/// The persisted typography values this page edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NumberField {
    /// Body font size in logical pixels.
    FontSize,
    /// Line height as a multiple of the font size.
    LineHeight,
    /// Space after top-level blocks.
    ParagraphSpacing,
    /// Space between leaves of one block.
    LeafSpacing,
    /// Extra advance between grapheme clusters.
    LetterSpacing,
    /// Horizontal inner margin between editor border and text column.
    PageMargin,
    /// Maximum reading column width in logical pixels.
    MaxLineWidth,
}

impl NumberField {
    /// Every typography field, in reading order.
    pub(crate) const ALL: [Self; 7] = [
        Self::FontSize,
        Self::LineHeight,
        Self::ParagraphSpacing,
        Self::LeafSpacing,
        Self::LetterSpacing,
        Self::PageMargin,
        Self::MaxLineWidth,
    ];

    /// Stable index into a panel's fields row.
    fn index(self) -> usize {
        match self {
            Self::FontSize => 0,
            Self::LineHeight => 1,
            Self::ParagraphSpacing => 2,
            Self::LeafSpacing => 3,
            Self::LetterSpacing => 4,
            Self::PageMargin => 5,
            Self::MaxLineWidth => 6,
        }
    }

    /// Stable Rune element key.
    fn key(self) -> &'static str {
        match self {
            Self::FontSize => "settings-font-size",
            Self::LineHeight => "settings-line-height",
            Self::ParagraphSpacing => "settings-paragraph-spacing",
            Self::LeafSpacing => "settings-leaf-spacing",
            Self::LetterSpacing => "settings-letter-spacing",
            Self::PageMargin => "settings-page-margin",
            Self::MaxLineWidth => "settings-max-line-width",
        }
    }

    /// Localized human-readable label.
    fn label(self) -> String {
        crate::i18n::tr(match self {
            Self::FontSize => "settings.body_font_size",
            Self::LineHeight => "settings.line_height",
            Self::ParagraphSpacing => "settings.paragraph_spacing",
            Self::LeafSpacing => "settings.leaf_spacing",
            Self::LetterSpacing => "settings.letter_spacing",
            Self::PageMargin => "settings.page_margin",
            Self::MaxLineWidth => "settings.max_line_width",
        })
    }

    /// Dotted name used by `pica-settings` errors.
    fn path(self) -> &'static str {
        match self {
            Self::FontSize => "typography.font_size",
            Self::LineHeight => "typography.line_height",
            Self::ParagraphSpacing => "typography.paragraph_spacing",
            Self::LeafSpacing => "typography.leaf_spacing",
            Self::LetterSpacing => "typography.letter_spacing",
            Self::PageMargin => "typography.page_margin",
            Self::MaxLineWidth => "typography.max_line_width",
        }
    }

    fn value(self, typography: &TypographySettings) -> f32 {
        match self {
            Self::FontSize => typography.font_size,
            Self::LineHeight => typography.line_height,
            Self::ParagraphSpacing => typography.paragraph_spacing,
            Self::LeafSpacing => typography.leaf_spacing,
            Self::LetterSpacing => typography.letter_spacing,
            Self::PageMargin => typography.page_margin,
            Self::MaxLineWidth => typography.max_line_width,
        }
    }

    fn set(self, typography: &mut TypographySettings, value: f32) {
        match self {
            Self::FontSize => typography.font_size = value,
            Self::LineHeight => typography.line_height = value,
            Self::ParagraphSpacing => typography.paragraph_spacing = value,
            Self::LeafSpacing => typography.leaf_spacing = value,
            Self::LetterSpacing => typography.letter_spacing = value,
            Self::PageMargin => typography.page_margin = value,
            Self::MaxLineWidth => typography.max_line_width = value,
        }
    }

    /// Parses short numeric text. Range and finiteness remain the store's
    /// validation; this only rejects text that is not a number at all.
    fn parse(self, text: &str) -> Result<f32, String> {
        text.trim()
            .parse::<f32>()
            .map_err(|_| format!("{} must be a number, got “{}”", self.path(), text.trim()))
    }
}

/// The Rune palette for a resolved theme preference and the committed or
/// previewed typography.
///
/// Chrome type scales with the body size relative to [`FONT_SIZE_DEFAULT`];
/// document source text uses the configured size, line height and letter
/// spacing. This is a direct derivation from the Rune tokens in
/// [`WorkbenchTheme`], not a GPUI theme translation.
#[cfg(test)]
#[must_use]
pub(crate) fn workbench_theme(settings: &Settings, system_dark: bool) -> WorkbenchTheme {
    workbench_theme_with_override(settings, None, system_dark)
}

#[must_use]
pub(crate) fn workbench_theme_with_override(
    settings: &Settings,
    theme_override: Option<ThemeSetting>,
    system_dark: bool,
) -> WorkbenchTheme {
    let dark = resolved_dark(
        theme_override.unwrap_or(settings.appearance.theme),
        system_dark,
    );
    let mut theme = WorkbenchTheme::with_accent(dark, settings.appearance.accent);
    let typography = &settings.typography;
    let scale = typography.font_size / FONT_SIZE_DEFAULT;
    let chrome_scale = scale.clamp(0.85, 1.25);
    theme.title = TextStyle::new(23.0 * chrome_scale, 520.0).lh(31.0 * chrome_scale);
    theme.ui = TextStyle::new(13.0 * chrome_scale, 480.0).lh(19.0 * chrome_scale);
    theme.detail = TextStyle::new(12.0 * chrome_scale, 400.0).lh(18.0 * chrome_scale);
    theme.body = TextStyle::new(typography.font_size, 400.0)
        .lh((typography.font_size * typography.line_height).round())
        .tracking(typography.letter_spacing);
    theme.source = TextStyle::new(typography.font_size, 400.0)
        .lh(typography.font_size * typography.line_height)
        .tracking(typography.letter_spacing)
        .mono();
    theme
}

/// Resolves the persisted theme choice against the host's current appearance.
///
/// An explicit Light or Dark choice ignores the system; System follows it.
#[must_use]
pub(crate) fn resolved_dark(preference: ThemeSetting, system_dark: bool) -> bool {
    match preference {
        ThemeSetting::Light => false,
        ThemeSetting::Dark => true,
        ThemeSetting::System => system_dark,
    }
}

/// Health-check state for the bundled Pandoc/Typst export runtime.
#[derive(Clone, Debug, Default)]
pub(crate) enum ExportHealthState {
    /// Not yet checked in this session.
    #[default]
    Unchecked,
    /// Verification running on a background worker.
    Checking,
    /// Verification finished.
    Checked(RuntimeStatus),
}

/// Manual GitHub release check state (`pica-release`).
#[derive(Clone, Debug, Default)]
pub(crate) enum UpdateCheckState {
    /// No check requested yet.
    #[default]
    Idle,
    /// Checking GitHub Releases off-thread.
    Checking,
    /// Check finished.
    Done(Result<UpdateCheck, String>),
}

/// Feishu `lark-cli` connection probe state.
#[derive(Clone, Debug, Default)]
pub(crate) enum FeishuProbeState {
    /// No probe requested yet.
    #[default]
    Idle,
    /// Probe running off-thread.
    Checking,
    /// Probe finished with version string or error.
    Done(Result<String, String>),
}

enum SettingsAsyncMessage {
    ExportHealth(RuntimeStatus),
    UpdateCheck(Result<UpdateCheck, String>),
    FeishuProbe(Result<String, String>),
}

/// One window's editable settings draft covering all 10 Settings sections.
///
/// The draft starts from the committed settings. A draft edit is validated and
/// previewed through the shared session; Save persists it atomically and
/// Cancel (or [`Self::reload`]) restores the committed value and releases only
/// this panel's preview.
pub(crate) struct SettingsPanel {
    owner: String,
    session: SharedSettings,
    /// Whether this window currently shows the settings page.
    open: bool,
    draft: Settings,
    selected_syntax_target: crate::style_customizer::SyntaxStyleTarget,
    style_hex_fg: TextEdit,
    style_hex_bg: TextEdit,
    style_hex_accent: TextEdit,
    style_hex_error: Option<String>,
    style_toml_open: bool,
    style_toml_input: TextEdit,
    style_toml_error: Option<String>,
    font_family: TextEdit,
    mono_font_family: TextEdit,
    numbers: [TextEdit; 7],
    search: TextEdit,
    active_section: Option<SettingsSection>,
    auto_save_delay: TextEdit,
    inbox_directory: TextEdit,
    feishu_cli_path: TextEdit,
    selected_prompt_id: Option<String>,
    prompt_id_edit: TextEdit,
    prompt_name_edit: TextEdit,
    prompt_desc_edit: TextEdit,
    prompt_output_dir_edit: TextEdit,
    prompt_filename_edit: TextEdit,
    prompt_frontmatter_edit: TextEdit,
    prompt_headings_edit: TextEdit,
    prompt_body_edit: TextEdit,
    prompt_error: Option<String>,
    selected_custom_rule: Option<(bool, usize)>,
    cs_id_edit: TextEdit,
    cs_name_edit: TextEdit,
    cs_start_edit: TextEdit,
    cs_end_edit: TextEdit,
    cs_pattern_edit: TextEdit,
    cs_color_edit: TextEdit,
    cs_bg_edit: TextEdit,
    cs_icon_edit: TextEdit,
    cs_fence_type_edit: TextEdit,
    cs_border_color_edit: TextEdit,
    cs_margin_y_edit: TextEdit,
    cs_padding_x_edit: TextEdit,
    cs_padding_y_edit: TextEdit,
    cs_max_width_edit: TextEdit,
    cs_columns_edit: TextEdit,
    cs_test_preview: TextEdit,
    keybindings: SharedKeybindings,
    recorders: BTreeMap<String, ShortcutRecorderState>,
    recorders_generation: u64,
    pending_conflict: Option<(String, KeyChord, String)>,
    expanded_plugin: Option<&'static str>,
    pack_registry: PackRegistry,
    plugin_host: PluginHost,
    export_health: ExportHealthState,
    update_check: UpdateCheckState,
    feishu_probe: FeishuProbeState,
    feishu_probe_cancel: Option<LarkCancelToken>,
    last_publish_summary: Option<String>,
    usage_insights: crate::usage_stats::UsageInsightsSnapshot,
    stats_refresh_requested: bool,
    media_vault_gc_requested: bool,
    empty_dirs_clean_requested: bool,
    media_collect_keep_originals: bool,
    media_collect_requested: Option<pica_workspace::CollectDisposition>,
    style_sidebar_requested: bool,
    async_tx: Sender<SettingsAsyncMessage>,
    async_rx: Receiver<SettingsAsyncMessage>,
    waker: Option<Waker>,
    last_plugin_transition: Option<PluginTransition>,
    error: Option<String>,
    status: Option<String>,
}

impl SettingsPanel {
    /// Creates a draft for the Rune window key `owner`.
    #[cfg(test)]
    pub(crate) fn new(owner: impl Into<String>, session: SharedSettings) -> Self {
        let keybindings = if cfg!(test) {
            KeybindingsHost::shared_in_memory()
        } else {
            KeybindingsHost::shared_user()
        };
        Self::new_with_keybindings(owner, session, keybindings)
    }

    /// Creates a draft sharing a process-wide [`SharedKeybindings`] handle across all windows.
    pub(crate) fn new_with_keybindings(
        owner: impl Into<String>,
        session: SharedSettings,
        keybindings: SharedKeybindings,
    ) -> Self {
        let committed = { session.borrow().settings().clone() };
        let numbers = NumberField::ALL
            .map(|field| TextEdit::new(number_text(field.value(&committed.typography))));
        let font_family =
            TextEdit::new(committed.typography.font_family.clone().unwrap_or_default());
        let mono_font_family = TextEdit::new(
            committed
                .typography
                .mono_font_family
                .clone()
                .unwrap_or_default(),
        );
        let target = crate::style_customizer::SyntaxStyleTarget::default();
        let (hex_fg, hex_bg, hex_accent) = target_hex_strings(target, &committed.styles);
        let auto_save_delay = TextEdit::new(committed.files.auto_save_delay_ms.to_string());
        let inbox_directory = TextEdit::new(committed.general.inbox_directory.clone());
        let feishu_cli_path = TextEdit::new(committed.feishu.cli_path.clone());
        let initial_prompt = committed.ai_prompts.templates.first().cloned();
        let selected_prompt_id = initial_prompt.as_ref().map(|t| t.id.clone());
        let (
            prompt_id_edit,
            prompt_name_edit,
            prompt_desc_edit,
            prompt_output_dir_edit,
            prompt_filename_edit,
            prompt_frontmatter_edit,
            prompt_headings_edit,
            prompt_body_edit,
        ) = prompt_template_text_edits(initial_prompt.as_ref());
        let initial_custom_rule = if !committed.custom_syntax.inline.is_empty() {
            Some((true, 0))
        } else if !committed.custom_syntax.block.is_empty() {
            Some((false, 0))
        } else {
            None
        };
        let (recorders, recorders_generation) = {
            let kb = keybindings.borrow();
            (build_recorders(&kb), kb.generation())
        };
        let mut pack_registry = PackRegistry::new();
        if !cfg!(test) {
            let _ = pack_registry.reload(None, None, &committed.plugins);
        }
        let plugin_host = PluginHost::with_builtin_samples(&committed.plugins);
        let (async_tx, async_rx) = mpsc::channel();
        let mut panel = Self {
            owner: owner.into(),
            session,
            open: false,
            draft: committed,
            selected_syntax_target: target,
            style_hex_fg: TextEdit::new(hex_fg),
            style_hex_bg: TextEdit::new(hex_bg),
            style_hex_accent: TextEdit::new(hex_accent),
            style_hex_error: None,
            style_toml_open: false,
            style_toml_input: TextEdit::default(),
            style_toml_error: None,
            font_family,
            mono_font_family,
            numbers,
            search: TextEdit::default(),
            active_section: None,
            auto_save_delay,
            inbox_directory,
            feishu_cli_path,
            selected_prompt_id,
            prompt_id_edit,
            prompt_name_edit,
            prompt_desc_edit,
            prompt_output_dir_edit,
            prompt_filename_edit,
            prompt_frontmatter_edit,
            prompt_headings_edit,
            prompt_body_edit,
            prompt_error: None,
            selected_custom_rule: initial_custom_rule,
            cs_id_edit: TextEdit::default(),
            cs_name_edit: TextEdit::default(),
            cs_start_edit: TextEdit::default(),
            cs_end_edit: TextEdit::default(),
            cs_pattern_edit: TextEdit::default(),
            cs_color_edit: TextEdit::default(),
            cs_bg_edit: TextEdit::default(),
            cs_icon_edit: TextEdit::default(),
            cs_fence_type_edit: TextEdit::default(),
            cs_border_color_edit: TextEdit::default(),
            cs_margin_y_edit: TextEdit::default(),
            cs_padding_x_edit: TextEdit::default(),
            cs_padding_y_edit: TextEdit::default(),
            cs_max_width_edit: TextEdit::default(),
            cs_columns_edit: TextEdit::default(),
            cs_test_preview: TextEdit::new(
                "示例正文包含 @@重点标记@@、**粗体**、$a^2 + b^2$ 与 `@@代码内跳过@@`。\n\n:::fold 展开详情\n折叠块中的正文，含 @@子重点@@。\n:::\n\n:::card 信息卡片\n自定义排版块内容。\n:::"
                    .to_owned(),
            ),
            keybindings,
            recorders,
            recorders_generation,
            pending_conflict: None,
            expanded_plugin: None,
            pack_registry,
            plugin_host,
            export_health: ExportHealthState::Unchecked,
            update_check: UpdateCheckState::Idle,
            feishu_probe: FeishuProbeState::Idle,
            feishu_probe_cancel: None,
            last_publish_summary: None,
            usage_insights: crate::usage_stats::UsageInsightsSnapshot::default(),
            stats_refresh_requested: false,
            media_vault_gc_requested: false,
            empty_dirs_clean_requested: false,
            media_collect_keep_originals: false,
            media_collect_requested: None,
            style_sidebar_requested: false,
            async_tx,
            async_rx,
            waker: None,
            last_plugin_transition: None,
            error: None,
            status: None,
        };
        panel.sync_custom_rule_fields();
        panel
    }

    /// Latest read-only usage & workspace statistics snapshot for the Statistics section.
    pub(crate) fn usage_insights(&self) -> &crate::usage_stats::UsageInsightsSnapshot {
        &self.usage_insights
    }

    /// Replaces the displayed usage & workspace statistics snapshot, returning
    /// `true` only when visible content changed.
    pub(crate) fn set_usage_insights(
        &mut self,
        snapshot: crate::usage_stats::UsageInsightsSnapshot,
    ) -> bool {
        if self.usage_insights == snapshot {
            return false;
        }
        self.usage_insights = snapshot;
        true
    }

    /// Flags that the user clicked Refresh inside Settings → Statistics.
    pub(crate) fn request_stats_refresh(&mut self) {
        self.stats_refresh_requested = true;
    }

    /// Consumes a pending Statistics refresh request, if any.
    pub(crate) fn take_stats_refresh_requested(&mut self) -> bool {
        std::mem::take(&mut self.stats_refresh_requested)
    }

    /// Flags that the user clicked Clean Up Unreferenced Media in Settings → Statistics.
    pub(crate) fn request_media_vault_gc(&mut self) {
        self.media_vault_gc_requested = true;
    }

    /// Consumes a pending Media Vault orphan GC request, if any.
    pub(crate) fn take_media_vault_gc_requested(&mut self) -> bool {
        std::mem::take(&mut self.media_vault_gc_requested)
    }

    /// Flags that the user clicked Clean Up Empty Folders in Settings → Statistics.
    pub(crate) fn request_clean_empty_dirs(&mut self) {
        self.empty_dirs_clean_requested = true;
    }

    /// Consumes a pending empty-folder cleanup request, if any.
    pub(crate) fn take_clean_empty_dirs_requested(&mut self) -> bool {
        std::mem::take(&mut self.empty_dirs_clean_requested)
    }

    /// Toggles whether consolidating scattered media keeps original files instead of moving them to Trash.
    pub(crate) fn toggle_media_collect_keep_originals(&mut self) {
        self.media_collect_keep_originals = !self.media_collect_keep_originals;
        self.usage_insights.media_collect_keep_originals = self.media_collect_keep_originals;
    }

    /// Whether scattered-media consolidation should keep original files untouched.
    #[must_use]
    pub(crate) const fn media_collect_keep_originals(&self) -> bool {
        self.media_collect_keep_originals
    }

    /// Flags that the user clicked Consolidate Scattered Media inside Settings → Statistics.
    pub(crate) fn request_media_collect(&mut self) {
        let disposition = if self.media_collect_keep_originals {
            pica_workspace::CollectDisposition::KeepOriginals
        } else {
            pica_workspace::CollectDisposition::TrashOriginals
        };
        self.media_collect_requested = Some(disposition);
    }

    /// Consumes a pending scattered-media consolidation request, if any.
    pub(crate) fn take_media_collect_requested(
        &mut self,
    ) -> Option<pica_workspace::CollectDisposition> {
        self.media_collect_requested.take()
    }

    /// Installs the Rune waker for background health, update, and Feishu probes.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    /// Drains background Export health, Update check, and Feishu probe replies,
    /// and keeps shortcut recorders synchronized with cross-window keybinding edits.
    pub(crate) fn poll(&mut self) -> bool {
        let mut changed = false;
        let kb_gen = self.keybindings.borrow().generation();
        if kb_gen != self.recorders_generation {
            let kb = self.keybindings.borrow();
            self.recorders = build_recorders(&kb);
            self.recorders_generation = kb_gen;
            changed = true;
        }
        while let Ok(msg) = self.async_rx.try_recv() {
            changed = true;
            match msg {
                SettingsAsyncMessage::ExportHealth(status) => {
                    self.export_health = ExportHealthState::Checked(status);
                }
                SettingsAsyncMessage::UpdateCheck(result) => {
                    self.update_check = UpdateCheckState::Done(result);
                }
                SettingsAsyncMessage::FeishuProbe(result) => {
                    self.feishu_probe_cancel = None;
                    self.feishu_probe = FeishuProbeState::Done(result);
                }
            }
        }
        changed
    }

    /// Takes the most recent committed plugin transition so the host can react.
    pub(crate) fn take_plugin_transition(&mut self) -> Option<PluginTransition> {
        self.last_plugin_transition.take()
    }

    /// Requests closing the Settings surface and docking the interactive Style Studio
    /// sidebar alongside the live document canvas.
    pub(crate) fn request_open_style_sidebar(&mut self) {
        self.set_open(false);
        self.style_sidebar_requested = true;
    }

    /// Drains a pending Style Studio sidebar open request from [`Self::request_open_style_sidebar`].
    pub(crate) fn take_style_sidebar_request(&mut self) -> bool {
        std::mem::take(&mut self.style_sidebar_requested)
    }

    /// Whether this window shows the settings page instead of its document.
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    /// Shows or hides the settings page. Closing auto-persists a valid dirty draft
    /// so previewed choices are never silently lost on app exit, while keeping
    /// invalid drafts in memory for correction on reopen.
    pub(crate) fn set_open(&mut self, open: bool) {
        let was_open = self.open;
        self.open = open;
        if was_open && !open && self.dirty() && self.error.is_none() {
            let _ = self.save();
        }
    }

    /// Returns `true` while any keybinding recorder box is actively capturing a chord.
    #[must_use]
    pub(crate) fn is_recording_shortcut(&self) -> bool {
        self.recorders
            .values()
            .any(ShortcutRecorderState::is_recording)
    }

    /// The committed settings as the shared session holds them now, so a save
    /// from another window is visible immediately.
    fn committed(&self) -> Settings {
        self.session.borrow().settings().clone()
    }

    /// The draft settings, including edits not yet saved.
    pub(crate) fn draft(&self) -> &Settings {
        &self.draft
    }

    /// Live search query text.
    pub(crate) fn search_query(&self) -> &str {
        &self.search.text
    }

    /// Mutable search query `TextEdit`.
    pub(crate) fn search_edit(&mut self) -> &mut TextEdit {
        &mut self.search
    }

    /// Currently focused section filter (`None` shows all matching sections).
    pub(crate) fn active_section(&self) -> Option<SettingsSection> {
        self.active_section
    }

    /// Switches the focused section filter.
    pub(crate) fn set_active_section(&mut self, section: Option<SettingsSection>) {
        self.active_section = section;
    }

    /// Auto-save delay text model.
    pub(crate) fn auto_save_delay_text(&self) -> &TextEdit {
        &self.auto_save_delay
    }

    /// Mutable auto-save delay text model.
    pub(crate) fn auto_save_delay_edit(&mut self) -> &mut TextEdit {
        &mut self.auto_save_delay
    }

    /// Quick Note inbox directory text model.
    pub(crate) fn inbox_directory_text(&self) -> &TextEdit {
        &self.inbox_directory
    }

    /// Mutable Quick Note inbox directory text model.
    pub(crate) fn inbox_directory_edit(&mut self) -> &mut TextEdit {
        &mut self.inbox_directory
    }

    /// Feishu CLI executable path text model.
    pub(crate) fn feishu_cli_path_text(&self) -> &TextEdit {
        &self.feishu_cli_path
    }

    /// Mutable Feishu CLI executable path text model.
    pub(crate) fn feishu_cli_path_edit(&mut self) -> &mut TextEdit {
        &mut self.feishu_cli_path
    }

    /// Current shared keybindings host.
    pub(crate) fn keybindings(&self) -> std::cell::Ref<'_, KeybindingsHost> {
        self.keybindings.borrow()
    }

    /// Snapshot of one action's `ShortcutRecorderState`.
    pub(crate) fn recorder_state(&self, action_id: &str) -> ShortcutRecorderState {
        self.recorders.get(action_id).cloned().unwrap_or_default()
    }

    /// Mutable access to one action's `ShortcutRecorderState`.
    pub(crate) fn recorder_state_mut(&mut self, action_id: &str) -> &mut ShortcutRecorderState {
        self.recorders.entry(action_id.to_owned()).or_default()
    }

    /// Pending rebindable-action conflict awaiting Replace/Cancel confirmation.
    pub(crate) fn pending_keybinding_conflict(&self) -> Option<(&str, &KeyChord, &str)> {
        self.pending_conflict
            .as_ref()
            .map(|(a, c, b)| (a.as_str(), c, b.as_str()))
    }

    /// Attempts to rebind `action_id` to `chord`.
    pub(crate) fn rebind_action(
        &mut self,
        action_id: &str,
        chord: KeyChord,
    ) -> Result<(), ShortcutError> {
        let res = self
            .keybindings
            .borrow_mut()
            .rebind(action_id, chord.clone(), false);
        match res {
            Ok(()) => {
                self.pending_conflict = None;
                let kb = self.keybindings.borrow();
                self.recorders = build_recorders(&kb);
                self.recorders_generation = kb.generation();
                drop(kb);
                self.error = None;
                self.status = Some(crate::i18n::text(
                    "settings.kb_updated",
                    &[("action".to_owned(), action_id.to_owned())],
                    &format!("Updated shortcut for {action_id}."),
                ));
                Ok(())
            }
            Err(RebindError::RebindableConflict {
                action_id: conflict_id,
            }) => {
                self.pending_conflict = Some((action_id.to_owned(), chord, conflict_id));
                Err(ShortcutError::Conflict)
            }
            Err(RebindError::BuiltinConflict { owner }) => {
                self.reject(format!(
                    "Shortcut is reserved by built-in command “{owner}”."
                ));
                Err(ShortcutError::Conflict)
            }
            Err(RebindError::InvalidChord(err)) => {
                let message = format!("{err:?}");
                self.reject(message.clone());
                Err(ShortcutError::InvalidAccelerator(message))
            }
            Err(RebindError::Persist(err)) => {
                self.reject(err.to_string());
                Err(ShortcutError::PermissionDenied)
            }
        }
    }

    /// Confirms replacing the pending rebindable conflict.
    pub(crate) fn confirm_keybinding_conflict(&mut self) {
        let Some((action_id, chord, _)) = self.pending_conflict.take() else {
            return;
        };
        let res = self
            .keybindings
            .borrow_mut()
            .rebind(&action_id, chord, true);
        match res {
            Ok(()) => {
                let kb = self.keybindings.borrow();
                self.recorders = build_recorders(&kb);
                self.recorders_generation = kb.generation();
                drop(kb);
                self.error = None;
                self.status = Some(crate::i18n::text(
                    "settings.kb_reassigned",
                    &[("action".to_owned(), action_id.clone())],
                    &format!("Reassigned shortcut to {action_id}."),
                ));
            }
            Err(err) => self.reject(format!("Failed to update shortcut: {err:?}")),
        }
    }

    /// Clears any pending conflict banner.
    pub(crate) fn clear_keybinding_conflict(&mut self) {
        self.pending_conflict = None;
    }

    /// Unbinds `action_id`.
    pub(crate) fn unbind_action(&mut self, action_id: &str) -> Result<(), SettingsError> {
        self.keybindings.borrow_mut().unbind(action_id)?;
        let kb = self.keybindings.borrow();
        self.recorders = build_recorders(&kb);
        self.recorders_generation = kb.generation();
        drop(kb);
        self.pending_conflict = None;
        self.status = Some(crate::i18n::text(
            "settings.kb_cleared",
            &[("action".to_owned(), action_id.to_owned())],
            &format!("Cleared shortcut for {action_id}."),
        ));
        Ok(())
    }

    /// Resets `action_id` to its default shortcut.
    pub(crate) fn reset_action_binding(&mut self, action_id: &str) {
        let res = self.keybindings.borrow_mut().reset(action_id);
        if let Err(err) = res {
            self.reject(err.to_string());
            return;
        }
        let kb = self.keybindings.borrow();
        self.recorders = build_recorders(&kb);
        self.recorders_generation = kb.generation();
        drop(kb);
        self.pending_conflict = None;
        self.status = Some(crate::i18n::text(
            "settings.kb_reset_one",
            &[("action".to_owned(), action_id.to_owned())],
            &format!("Reset shortcut for {action_id}."),
        ));
    }

    /// Resets every custom keybinding back to defaults.
    pub(crate) fn reset_all_keybindings(&mut self) {
        let res = self.keybindings.borrow_mut().reset_all();
        if let Err(err) = res {
            self.reject(err.to_string());
            return;
        }
        let kb = self.keybindings.borrow();
        self.recorders = build_recorders(&kb);
        self.recorders_generation = kb.generation();
        drop(kb);
        self.pending_conflict = None;
        self.status = Some(crate::i18n::tr("settings.kb_reset_all_done"));
    }

    /// Currently expanded plugin config card ID, if any.
    pub(crate) fn expanded_plugin(&self) -> Option<&'static str> {
        self.expanded_plugin
    }

    /// Toggles an inline plugin configuration card.
    pub(crate) fn toggle_expanded_plugin(&mut self, id: &'static str) {
        self.expanded_plugin = if self.expanded_plugin == Some(id) {
            None
        } else {
            Some(id)
        };
    }

    /// Persists sidebar width and collapsed state into `Settings.layout`.
    pub(crate) fn persist_layout(&mut self, sidebar_width: f32, sidebar_collapsed: bool) {
        let clamped = sidebar_width.clamp(
            pica_settings::SIDEBAR_WIDTH_MIN,
            pica_settings::SIDEBAR_WIDTH_MAX,
        );
        self.draft.layout.sidebar_width = clamped;
        self.draft.layout.sidebar_collapsed = sidebar_collapsed;
        self.session
            .borrow_mut()
            .persist_layout(clamped, sidebar_collapsed);
    }

    /// Last recorded static-site publish summary shown in Settings → Git.
    pub(crate) fn last_publish_summary(&self) -> Option<&str> {
        self.last_publish_summary.as_deref()
    }

    /// Updates the last recorded static-site publish summary shown in Settings → Git.
    pub(crate) fn set_last_publish_summary(&mut self, summary: Option<String>) {
        self.last_publish_summary = summary;
    }

    /// Export runtime health state.
    pub(crate) fn export_health(&self) -> &ExportHealthState {
        &self.export_health
    }

    /// Starts an asynchronous bundled Pandoc/Typst runtime digest check.
    pub(crate) fn start_export_health_check(&mut self) {
        self.export_health = ExportHealthState::Checking;
        let tx = self.async_tx.clone();
        let waker = self.waker.clone();
        let _ = rune::task::spawn("pica-settings-export-health", move || {
            let status = ExportRuntime::installed().status();
            let _ = tx.send(SettingsAsyncMessage::ExportHealth(status));
            if let Some(wake) = waker {
                wake();
            }
        });
    }

    /// Release update check state.
    pub(crate) fn update_check(&self) -> &UpdateCheckState {
        &self.update_check
    }

    /// Starts a user-initiated GitHub latest-release check via `pica-release`.
    pub(crate) fn start_update_check(&mut self) {
        self.update_check = UpdateCheckState::Checking;
        let tx = self.async_tx.clone();
        let waker = self.waker.clone();
        let _ = rune::task::spawn("pica-settings-update-check", move || {
            let result = pica_release::check_latest().map_err(|err| err.to_string());
            let _ = tx.send(SettingsAsyncMessage::UpdateCheck(result));
            if let Some(wake) = waker {
                wake();
            }
        });
    }

    /// Feishu CLI connection probe state.
    pub(crate) fn feishu_probe(&self) -> &FeishuProbeState {
        &self.feishu_probe
    }

    /// Starts an asynchronous `lark-cli --version` + account verification probe.
    pub(crate) fn start_feishu_probe(&mut self) {
        if let Some(prev) = self.feishu_probe_cancel.take() {
            prev.cancel();
        }
        let cancel = LarkCancelToken::new();
        self.feishu_probe_cancel = Some(cancel.clone());
        self.feishu_probe = FeishuProbeState::Checking;
        let cli_path = self.feishu_cli_path.text.trim().to_owned();
        let tx = self.async_tx.clone();
        let waker = self.waker.clone();
        let _ = rune::task::spawn("pica-settings-feishu-probe", move || {
            let mut cli = if cli_path.is_empty() {
                FeishuMarkdownCli::system()
            } else {
                FeishuMarkdownCli::new(cli_path, LarkEnv::from_process())
            };
            let result = cli.check_version(&cancel).and_then(|version| {
                let account = cli.current_account(&cancel)?;
                Ok(format!("{version} · {}", account.as_str()))
            });
            let result = result.map_err(|err| err.to_string());
            let _ = tx.send(SettingsAsyncMessage::FeishuProbe(result));
            if let Some(wake) = waker {
                wake();
            }
        });
    }

    /// Cancels an in-flight Feishu CLI connection & account probe.
    pub(crate) fn cancel_feishu_probe(&mut self) {
        if let Some(cancel) = self.feishu_probe_cancel.take() {
            cancel.cancel();
        }
        self.feishu_probe = FeishuProbeState::Idle;
    }

    /// Whether the draft differs from the committed settings on any section this
    /// page edits, including values another window saved since this panel last
    /// refreshed.
    pub(crate) fn dirty(&self) -> bool {
        let committed = self.committed();
        self.draft.general != committed.general
            || self.draft.appearance != committed.appearance
            || self.draft.typography != committed.typography
            || self.draft.styles != committed.styles
            || self.draft.custom_syntax != committed.custom_syntax
            || self.draft.editor != committed.editor
            || self.draft.files != committed.files
            || self.draft.git != committed.git
            || self.draft.mcp != committed.mcp
            || self.draft.feishu != committed.feishu
            || self.draft.ai_prompts != committed.ai_prompts
            || self.draft.plugins != committed.plugins
    }

    /// The last rejected draft or save, if any.
    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The last successful save notice, if any.
    pub(crate) fn status(&self) -> Option<&str> {
        self.status.as_deref()
    }

    /// The short-text model for one typography field. These are chrome
    /// fields, never document buffers.
    pub(crate) fn number_edit(&mut self, field: NumberField) -> &mut TextEdit {
        &mut self.numbers[field.index()]
    }

    fn number_text(&self, field: NumberField) -> &str {
        &self.numbers[field.index()].text
    }

    fn number_edit_text(&self, field: NumberField) -> &TextEdit {
        &self.numbers[field.index()]
    }

    /// The settings currently applied, including this or another window's
    /// preview.
    pub(crate) fn applied_settings(&self) -> Settings {
        self.session.borrow().applied().clone()
    }

    /// Borrows the currently applied settings without cloning.
    pub(crate) fn with_applied<R>(&self, f: impl FnOnce(&Settings) -> R) -> R {
        let session = self.session.borrow();
        f(session.applied())
    }

    /// Monotonic revision of the currently applied settings for O(1) cache keys.
    #[must_use]
    pub(crate) fn applied_revision(&self) -> u64 {
        self.session.borrow().revision()
    }

    /// A short explanation of the applied preview, if any.
    pub(crate) fn preview_note(&self) -> Option<String> {
        let session = self.session.borrow();
        session.preview_owner().map(|owner| {
            if owner == self.owner {
                crate::i18n::tr("settings.previewing_unsaved")
            } else {
                crate::i18n::tr("settings.previewing_other_window")
            }
        })
    }

    /// The store's non-destructive load warning, if any.
    pub(crate) fn notice(&self) -> Option<SettingsNotice> {
        self.session.borrow().notice().cloned()
    }

    /// Selects an interface language and previews the draft.
    pub(crate) fn set_language(&mut self, language: Language) -> bool {
        self.draft.general.language = language;
        self.preview_draft()
    }

    /// Selects the startup / wake behavior when launched without an explicit path.
    pub(crate) fn set_launch_behavior(&mut self, behavior: LaunchBehavior) -> bool {
        self.draft.general.launch_behavior = behavior;
        self.preview_draft()
    }

    /// Updates the Quick Note inbox directory path from a folder picker and previews.
    pub(crate) fn set_inbox_directory(&mut self, path: Option<String>) -> bool {
        let value = path.unwrap_or_default();
        self.inbox_directory = TextEdit::new(value.clone());
        self.draft.general.inbox_directory = value;
        self.preview_draft()
    }

    /// Toggles the OS menu bar / system tray quick-summon icon.
    pub(crate) fn set_show_tray_icon(&mut self, enabled: bool) -> bool {
        self.draft.general.show_tray_icon = enabled;
        self.preview_draft()
    }

    /// Selects a theme choice and validates the whole draft as a preview.
    pub(crate) fn set_theme(&mut self, theme: ThemeSetting) -> bool {
        self.draft.appearance.theme = theme;
        self.preview_draft()
    }

    /// Selects a workbench accent palette and previews the draft live.
    pub(crate) fn set_accent(&mut self, accent: AccentPalette) -> bool {
        self.draft.appearance.accent = accent;
        self.preview_draft()
    }

    /// Returns which syntax element is currently selected in the style customizer.
    pub(crate) fn selected_syntax_target(&self) -> crate::style_customizer::SyntaxStyleTarget {
        self.selected_syntax_target
    }

    /// Switches the active syntax block/inline target in Settings → Typography.
    pub(crate) fn select_syntax_target(
        &mut self,
        target: crate::style_customizer::SyntaxStyleTarget,
    ) {
        self.selected_syntax_target = target;
        self.sync_style_hex_fields();
    }

    /// Mutates the draft's `[styles]` table and previews immediately.
    pub(crate) fn update_styles(&mut self, mutate: impl FnOnce(&mut SyntaxStylesSettings)) -> bool {
        mutate(&mut self.draft.styles);
        let ok = self.preview_draft();
        self.sync_style_hex_fields();
        ok
    }

    /// Applies one built-in non-green [`StylePresetId`] to the draft and previews live.
    pub(crate) fn apply_style_preset(&mut self, preset: StylePresetId) -> bool {
        preset.apply_to(&mut self.draft);
        for field in [NumberField::LineHeight, NumberField::ParagraphSpacing] {
            self.numbers[field.index()] =
                TextEdit::new(number_text(field.value(&self.draft.typography)));
        }
        let ok = self.preview_draft();
        self.sync_style_hex_fields();
        self.style_toml_error = None;
        ok
    }

    /// Custom HEX / semantic color text model for one slot of the selected syntax target.
    pub(crate) fn style_hex_text(
        &self,
        slot: crate::style_customizer::StyleColorSlot,
    ) -> &TextEdit {
        match slot {
            crate::style_customizer::StyleColorSlot::Foreground => &self.style_hex_fg,
            crate::style_customizer::StyleColorSlot::Background => &self.style_hex_bg,
            crate::style_customizer::StyleColorSlot::Accent => &self.style_hex_accent,
        }
    }

    /// Mutable custom HEX / semantic color text model for one slot of the selected syntax target.
    pub(crate) fn style_hex_edit(
        &mut self,
        slot: crate::style_customizer::StyleColorSlot,
    ) -> &mut TextEdit {
        self.style_hex_error = None;
        match slot {
            crate::style_customizer::StyleColorSlot::Foreground => &mut self.style_hex_fg,
            crate::style_customizer::StyleColorSlot::Background => &mut self.style_hex_bg,
            crate::style_customizer::StyleColorSlot::Accent => &mut self.style_hex_accent,
        }
    }

    /// Last inline HEX validation error, if any.
    pub(crate) fn style_hex_error(&self) -> Option<&str> {
        self.style_hex_error.as_deref()
    }

    /// Validates and applies the custom HEX/token text entered for `slot` on the
    /// currently selected syntax element. Empty text resets that color slot to Default.
    pub(crate) fn apply_custom_style_color(
        &mut self,
        slot: crate::style_customizer::StyleColorSlot,
    ) -> bool {
        let raw = self.style_hex_text(slot).text.trim().to_owned();
        let next_val = if raw.is_empty() {
            None
        } else if is_valid_color_spec(&raw) {
            Some(raw)
        } else {
            self.style_hex_error = Some(crate::i18n::tr("settings.style_hex_invalid"));
            return false;
        };
        self.style_hex_error = None;
        let target = self.selected_syntax_target;
        self.update_styles(|s| {
            if let Some(i) = target.inline_mut(s) {
                match slot {
                    crate::style_customizer::StyleColorSlot::Foreground => i.color = next_val,
                    crate::style_customizer::StyleColorSlot::Background => i.background = next_val,
                    crate::style_customizer::StyleColorSlot::Accent => {}
                }
            } else if let Some(b) = target.block_mut(s) {
                match slot {
                    crate::style_customizer::StyleColorSlot::Foreground => b.color = next_val,
                    crate::style_customizer::StyleColorSlot::Background => b.background = next_val,
                    crate::style_customizer::StyleColorSlot::Accent => b.accent_color = next_val,
                }
            }
        })
    }

    /// Serializes the draft's accent + `[styles]` as a portable TOML snippet.
    pub(crate) fn export_style_toml(&self) -> String {
        StyleSnippet::from_settings(&self.draft)
            .to_toml()
            .unwrap_or_default()
    }

    /// Records a localized Style Studio status message in the Settings footer.
    pub(crate) fn set_status_message(&mut self, message: String) {
        self.error = None;
        self.status = Some(message);
    }

    /// Whether the inline Style TOML import drawer is expanded.
    pub(crate) fn is_style_toml_open(&self) -> bool {
        self.style_toml_open
    }

    /// Toggles the inline Style TOML import drawer.
    pub(crate) fn toggle_style_toml_drawer(&mut self) {
        self.style_toml_open = !self.style_toml_open;
        if self.style_toml_open && self.style_toml_input.text.trim().is_empty() {
            self.style_toml_input = TextEdit::new(self.export_style_toml());
        }
        self.style_toml_error = None;
    }

    /// Style TOML import box text model.
    pub(crate) fn style_toml_text(&self) -> &TextEdit {
        &self.style_toml_input
    }

    /// Mutable Style TOML import box text model.
    pub(crate) fn style_toml_edit(&mut self) -> &mut TextEdit {
        self.style_toml_error = None;
        &mut self.style_toml_input
    }

    /// Last TOML snippet parse/validation error, if any.
    pub(crate) fn style_toml_error(&self) -> Option<&str> {
        self.style_toml_error.as_deref()
    }

    /// Parses and previews the TOML snippet currently in `style_toml_input`.
    pub(crate) fn import_style_toml(&mut self) -> bool {
        match StyleSnippet::from_toml(&self.style_toml_input.text) {
            Ok(snippet) => {
                if let Some(accent) = snippet.accent {
                    self.draft.appearance.accent = accent;
                }
                self.draft.styles = snippet.styles;
                let ok = self.preview_draft();
                self.sync_style_hex_fields();
                self.style_toml_error = None;
                if ok {
                    self.status = Some(crate::i18n::tr("settings.style_imported_toml"));
                }
                ok
            }
            Err(err) => {
                self.style_toml_error = Some(err.to_string());
                false
            }
        }
    }

    /// Body proportional font family chrome input.
    pub(crate) fn font_family_text(&self) -> &TextEdit {
        &self.font_family
    }

    /// Mutable body proportional font family chrome input.
    pub(crate) fn font_family_edit(&mut self) -> &mut TextEdit {
        &mut self.font_family
    }

    /// Monospace code font family chrome input.
    pub(crate) fn mono_font_family_text(&self) -> &TextEdit {
        &self.mono_font_family
    }

    /// Mutable monospace code font family chrome input.
    pub(crate) fn mono_font_family_edit(&mut self) -> &mut TextEdit {
        &mut self.mono_font_family
    }

    /// Sets a body proportional font family preset (or `None` for system default) and previews live.
    pub(crate) fn set_font_family(&mut self, family: Option<&str>) -> bool {
        self.font_family = TextEdit::new(family.unwrap_or("").to_owned());
        self.preview_draft()
    }

    /// Sets a monospace code font family preset (or `None` for system default) and previews live.
    pub(crate) fn set_mono_font_family(&mut self, family: Option<&str>) -> bool {
        self.mono_font_family = TextEdit::new(family.unwrap_or("").to_owned());
        self.preview_draft()
    }

    fn sync_style_hex_fields(&mut self) {
        let (fg, bg, accent) = target_hex_strings(self.selected_syntax_target, &self.draft.styles);
        self.style_hex_fg = TextEdit::new(fg);
        self.style_hex_bg = TextEdit::new(bg);
        self.style_hex_accent = TextEdit::new(accent);
        self.style_hex_error = None;
    }

    /// Mutates the draft's `[typography]` table and previews immediately.
    pub(crate) fn update_typography(
        &mut self,
        mutate: impl FnOnce(&mut pica_settings::TypographySettings),
    ) -> bool {
        mutate(&mut self.draft.typography);
        for field in NumberField::ALL {
            self.numbers[field.index()] =
                TextEdit::new(number_text(field.value(&self.draft.typography)));
        }
        self.font_family = TextEdit::new(
            self.draft
                .typography
                .font_family
                .clone()
                .unwrap_or_default(),
        );
        self.mono_font_family = TextEdit::new(
            self.draft
                .typography
                .mono_font_family
                .clone()
                .unwrap_or_default(),
        );
        self.preview_draft()
    }

    /// Updates `(page_margin, max_line_width)` on the draft + live preview, and optionally
    /// persists asynchronously to `settings.toml` when an interactive drag releases.
    pub(crate) fn set_page_column_geometry(
        &mut self,
        page_margin: f32,
        max_line_width: f32,
        commit: bool,
    ) {
        let pm = page_margin.round().clamp(
            pica_settings::PAGE_MARGIN_MIN,
            pica_settings::PAGE_MARGIN_MAX,
        );
        let mw = max_line_width.round().clamp(
            pica_settings::MAX_LINE_WIDTH_MIN,
            pica_settings::MAX_LINE_WIDTH_MAX,
        );
        self.draft.typography.page_margin = pm;
        self.draft.typography.max_line_width = mw;
        self.numbers[NumberField::PageMargin.index()] = TextEdit::new(number_text(pm));
        self.numbers[NumberField::MaxLineWidth.index()] = TextEdit::new(number_text(mw));
        let _ = self.preview_draft();
        if commit {
            self.session.borrow_mut().persist_page_geometry(pm, mw);
        }
    }

    /// Resets only the currently selected syntax element back to theme defaults.
    pub(crate) fn reset_selected_syntax_style(&mut self) -> bool {
        let target = self.selected_syntax_target;
        self.update_styles(|s| {
            if let Some(i) = target.inline_mut(s) {
                *i = Default::default();
            } else if let Some(b) = target.block_mut(s) {
                *b = Default::default();
            }
        })
    }

    /// Resets all syntax element overrides back to theme defaults.
    pub(crate) fn reset_all_syntax_styles(&mut self) -> bool {
        self.update_styles(|s| *s = SyntaxStylesSettings::default())
    }

    /// Selects the default Markdown projection mode and previews the draft.
    pub(crate) fn set_default_markdown_view(&mut self, mode: MarkdownViewMode) -> bool {
        self.draft.editor.default_markdown_view = mode;
        self.preview_draft()
    }

    /// Selects the file-tree open gesture and previews the draft.
    pub(crate) fn set_file_open_gesture(&mut self, gesture: FileOpenGesture) -> bool {
        self.draft.files.open_gesture = gesture;
        self.preview_draft()
    }

    /// Selects the file-tree open location and previews the draft.
    pub(crate) fn set_file_open_location(&mut self, location: FileOpenLocation) -> bool {
        self.draft.files.open_location = location;
        self.preview_draft()
    }

    /// Selects the auto-save mode and previews the draft.
    pub(crate) fn set_auto_save_mode(&mut self, mode: AutoSaveMode) -> bool {
        self.draft.files.auto_save = mode;
        self.preview_draft()
    }

    /// Currently selected AI publish template slug in Settings → AI Publish Templates.
    pub(crate) fn selected_prompt_id(&self) -> Option<&str> {
        self.selected_prompt_id.as_deref()
    }

    /// Inline validation or persistence error for AI publish template edits.
    pub(crate) fn prompt_error(&self) -> Option<&str> {
        self.prompt_error.as_deref()
    }

    /// Read-only handle to the selected template's slug input.
    pub(crate) fn prompt_id_text(&self) -> &TextEdit {
        &self.prompt_id_edit
    }

    /// Mutable handle to the selected template's slug input.
    pub(crate) fn prompt_id_edit(&mut self) -> &mut TextEdit {
        &mut self.prompt_id_edit
    }

    /// Read-only handle to the selected template's display name input.
    pub(crate) fn prompt_name_text(&self) -> &TextEdit {
        &self.prompt_name_edit
    }

    /// Mutable handle to the selected template's display name input.
    pub(crate) fn prompt_name_edit(&mut self) -> &mut TextEdit {
        &mut self.prompt_name_edit
    }

    /// Read-only handle to the selected template's short description input.
    pub(crate) fn prompt_desc_text(&self) -> &TextEdit {
        &self.prompt_desc_edit
    }

    /// Mutable handle to the selected template's short description input.
    pub(crate) fn prompt_desc_edit(&mut self) -> &mut TextEdit {
        &mut self.prompt_desc_edit
    }

    /// Read-only handle to the selected template's output folder pattern input.
    pub(crate) fn prompt_output_dir_text(&self) -> &TextEdit {
        &self.prompt_output_dir_edit
    }

    /// Mutable handle to the selected template's output folder pattern input.
    pub(crate) fn prompt_output_dir_edit(&mut self) -> &mut TextEdit {
        &mut self.prompt_output_dir_edit
    }

    /// Read-only handle to the selected template's filename pattern input.
    pub(crate) fn prompt_filename_text(&self) -> &TextEdit {
        &self.prompt_filename_edit
    }

    /// Mutable handle to the selected template's filename pattern input.
    pub(crate) fn prompt_filename_edit(&mut self) -> &mut TextEdit {
        &mut self.prompt_filename_edit
    }

    /// Read-only handle to the selected template's required frontmatter keys input.
    pub(crate) fn prompt_frontmatter_text(&self) -> &TextEdit {
        &self.prompt_frontmatter_edit
    }

    /// Mutable handle to the selected template's required frontmatter keys input.
    pub(crate) fn prompt_frontmatter_edit(&mut self) -> &mut TextEdit {
        &mut self.prompt_frontmatter_edit
    }

    /// Read-only handle to the selected template's required headings input.
    pub(crate) fn prompt_headings_text(&self) -> &TextEdit {
        &self.prompt_headings_edit
    }

    /// Mutable handle to the selected template's required headings input.
    pub(crate) fn prompt_headings_edit(&mut self) -> &mut TextEdit {
        &mut self.prompt_headings_edit
    }

    /// Read-only handle to the selected template's prompt body input.
    pub(crate) fn prompt_body_text(&self) -> &TextEdit {
        &self.prompt_body_edit
    }

    /// Mutable handle to the selected template's prompt body input.
    pub(crate) fn prompt_body_edit(&mut self) -> &mut TextEdit {
        &mut self.prompt_body_edit
    }

    /// Selects an existing AI publish template by slug and loads its fields into the editor.
    pub(crate) fn select_prompt_template(&mut self, id: &str) {
        if self.draft.ai_prompts.find(id).is_some() {
            self.selected_prompt_id = Some(id.to_owned());
            self.sync_prompt_template_fields();
        }
    }

    /// Creates a new custom AI publish template and saves immediately to `settings.toml`.
    pub(crate) fn create_prompt_template(&mut self) -> bool {
        let mut next = self.draft.ai_prompts.clone();
        let new_id = next.next_unique_id("custom-template");
        let tpl = PromptTemplate {
            id: new_id.clone(),
            ..PromptTemplate::default()
        };
        next.templates.push(tpl);
        if self.commit_ai_prompts_immediately(next) {
            self.selected_prompt_id = Some(new_id);
            self.sync_prompt_template_fields();
            true
        } else {
            false
        }
    }

    /// Duplicates the currently selected AI publish template and saves immediately to `settings.toml`.
    pub(crate) fn duplicate_selected_prompt_template(&mut self) -> bool {
        let Some(selected) = self.selected_prompt_id.clone() else {
            return false;
        };
        let mut next = self.draft.ai_prompts.clone();
        let Some(new_id) = next.duplicate(&selected) else {
            return false;
        };
        if self.commit_ai_prompts_immediately(next) {
            self.selected_prompt_id = Some(new_id);
            self.sync_prompt_template_fields();
            true
        } else {
            false
        }
    }

    /// Deletes the currently selected AI publish template and saves immediately to `settings.toml`.
    pub(crate) fn delete_selected_prompt_template(&mut self) -> bool {
        let Some(selected) = self.selected_prompt_id.clone() else {
            return false;
        };
        let mut next = self.draft.ai_prompts.clone();
        if !next.remove(&selected) {
            return false;
        }
        if self.commit_ai_prompts_immediately(next) {
            self.selected_prompt_id = self
                .draft
                .ai_prompts
                .templates
                .first()
                .map(|t| t.id.clone());
            self.sync_prompt_template_fields();
            true
        } else {
            false
        }
    }

    /// Restores the built-in default AI publish templates and saves immediately to `settings.toml`.
    pub(crate) fn reset_default_prompt_templates(&mut self) -> bool {
        let next = AiPromptsSettings::default();
        if self.commit_ai_prompts_immediately(next) {
            self.selected_prompt_id = self
                .draft
                .ai_prompts
                .templates
                .first()
                .map(|t| t.id.clone());
            self.sync_prompt_template_fields();
            true
        } else {
            false
        }
    }

    /// Validates the currently edited template inputs and saves immediately to `settings.toml`.
    pub(crate) fn apply_selected_prompt_edits(&mut self) -> bool {
        let Some(selected) = self.selected_prompt_id.clone() else {
            return false;
        };
        let edited = PromptTemplate {
            id: self.prompt_id_edit.text.trim().to_owned(),
            name: self.prompt_name_edit.text.trim().to_owned(),
            description: self.prompt_desc_edit.text.trim().to_owned(),
            output_dir_template: self.prompt_output_dir_edit.text.trim().to_owned(),
            filename_template: self.prompt_filename_edit.text.trim().to_owned(),
            prompt: self.prompt_body_edit.text.clone(),
            required_frontmatter: parse_csv_list(&self.prompt_frontmatter_edit.text),
            required_headings: parse_csv_list(&self.prompt_headings_edit.text),
        };
        let mut next = self.draft.ai_prompts.clone();
        let Some(slot) = next.find_mut(&selected) else {
            return false;
        };
        let new_id = edited.id.clone();
        *slot = edited;
        if self.commit_ai_prompts_immediately(next) {
            self.selected_prompt_id = Some(new_id);
            true
        } else {
            false
        }
    }

    fn commit_ai_prompts_immediately(&mut self, next_prompts: AiPromptsSettings) -> bool {
        let mut next_settings = self.committed();
        next_settings.ai_prompts = next_prompts;
        match self.session.borrow_mut().save(next_settings) {
            Ok(change) => {
                self.draft.ai_prompts = change.current.ai_prompts;
                self.prompt_error = None;
                self.error = None;
                self.status = Some(crate::i18n::tr("settings.ai_prompts_saved"));
                true
            }
            Err(err) => {
                self.prompt_error = Some(err.to_string());
                false
            }
        }
    }

    fn sync_prompt_template_fields(&mut self) {
        let current = self
            .selected_prompt_id
            .as_deref()
            .and_then(|id| self.draft.ai_prompts.find(id))
            .or_else(|| self.draft.ai_prompts.templates.first())
            .cloned();
        self.selected_prompt_id = current.as_ref().map(|t| t.id.clone());
        let (id, name, desc, out_dir, filename, fm, headings, body) =
            prompt_template_text_edits(current.as_ref());
        self.prompt_id_edit = id;
        self.prompt_name_edit = name;
        self.prompt_desc_edit = desc;
        self.prompt_output_dir_edit = out_dir;
        self.prompt_filename_edit = filename;
        self.prompt_frontmatter_edit = fm;
        self.prompt_headings_edit = headings;
        self.prompt_body_edit = body;
        self.prompt_error = None;
    }

    // --- Custom Syntax Rule editor & Conflict Checker ----------------------

    /// Currently selected custom syntax rule `(is_inline, index)`.
    #[must_use]
    pub(crate) fn selected_custom_rule(&self) -> Option<(bool, usize)> {
        self.selected_custom_rule
    }

    /// Runs the built-in Syntax Conflict & Safety Checker over the current draft rules.
    #[must_use]
    pub(crate) fn custom_syntax_check_report(&self) -> pica_markdown::SyntaxCheckReport {
        let rules = crate::custom_syntax::settings_to_rule_set(&self.draft.custom_syntax);
        pica_markdown::check_syntax_rules(&rules)
    }

    /// Read-only handle to the custom syntax live test preview input.
    pub(crate) fn cs_test_preview_text(&self) -> &TextEdit {
        &self.cs_test_preview
    }

    /// Mutable handle to the custom syntax live test preview input.
    pub(crate) fn cs_test_preview_edit(&mut self) -> &mut TextEdit {
        &mut self.cs_test_preview
    }

    /// Read-only field handles for the selected custom syntax rule editor.
    pub(crate) fn cs_id_text(&self) -> &TextEdit {
        &self.cs_id_edit
    }
    pub(crate) fn cs_id_edit(&mut self) -> &mut TextEdit {
        &mut self.cs_id_edit
    }
    pub(crate) fn cs_name_text(&self) -> &TextEdit {
        &self.cs_name_edit
    }
    pub(crate) fn cs_name_edit(&mut self) -> &mut TextEdit {
        &mut self.cs_name_edit
    }
    pub(crate) fn cs_start_text(&self) -> &TextEdit {
        &self.cs_start_edit
    }
    pub(crate) fn cs_start_edit(&mut self) -> &mut TextEdit {
        &mut self.cs_start_edit
    }
    pub(crate) fn cs_end_text(&self) -> &TextEdit {
        &self.cs_end_edit
    }
    pub(crate) fn cs_end_edit(&mut self) -> &mut TextEdit {
        &mut self.cs_end_edit
    }
    pub(crate) fn cs_pattern_text(&self) -> &TextEdit {
        &self.cs_pattern_edit
    }
    pub(crate) fn cs_pattern_edit(&mut self) -> &mut TextEdit {
        &mut self.cs_pattern_edit
    }
    pub(crate) fn cs_color_text(&self) -> &TextEdit {
        &self.cs_color_edit
    }
    pub(crate) fn cs_color_edit(&mut self) -> &mut TextEdit {
        &mut self.cs_color_edit
    }
    pub(crate) fn cs_bg_text(&self) -> &TextEdit {
        &self.cs_bg_edit
    }
    pub(crate) fn cs_bg_edit(&mut self) -> &mut TextEdit {
        &mut self.cs_bg_edit
    }
    pub(crate) fn cs_icon_text(&self) -> &TextEdit {
        &self.cs_icon_edit
    }
    pub(crate) fn cs_icon_edit(&mut self) -> &mut TextEdit {
        &mut self.cs_icon_edit
    }
    pub(crate) fn cs_fence_type_text(&self) -> &TextEdit {
        &self.cs_fence_type_edit
    }
    pub(crate) fn cs_fence_type_edit(&mut self) -> &mut TextEdit {
        &mut self.cs_fence_type_edit
    }
    pub(crate) fn cs_border_color_text(&self) -> &TextEdit {
        &self.cs_border_color_edit
    }
    pub(crate) fn cs_border_color_edit(&mut self) -> &mut TextEdit {
        &mut self.cs_border_color_edit
    }
    pub(crate) fn cs_margin_y_text(&self) -> &TextEdit {
        &self.cs_margin_y_edit
    }
    pub(crate) fn cs_margin_y_edit(&mut self) -> &mut TextEdit {
        &mut self.cs_margin_y_edit
    }
    pub(crate) fn cs_padding_x_text(&self) -> &TextEdit {
        &self.cs_padding_x_edit
    }
    pub(crate) fn cs_padding_x_edit(&mut self) -> &mut TextEdit {
        &mut self.cs_padding_x_edit
    }
    pub(crate) fn cs_padding_y_text(&self) -> &TextEdit {
        &self.cs_padding_y_edit
    }
    pub(crate) fn cs_padding_y_edit(&mut self) -> &mut TextEdit {
        &mut self.cs_padding_y_edit
    }
    pub(crate) fn cs_max_width_text(&self) -> &TextEdit {
        &self.cs_max_width_edit
    }
    pub(crate) fn cs_max_width_edit(&mut self) -> &mut TextEdit {
        &mut self.cs_max_width_edit
    }
    pub(crate) fn cs_columns_text(&self) -> &TextEdit {
        &self.cs_columns_edit
    }
    pub(crate) fn cs_columns_edit(&mut self) -> &mut TextEdit {
        &mut self.cs_columns_edit
    }

    /// Selects a custom rule and populates the rule editor fields.
    pub(crate) fn select_custom_rule(&mut self, is_inline: bool, idx: usize) {
        let valid = if is_inline {
            idx < self.draft.custom_syntax.inline.len()
        } else {
            idx < self.draft.custom_syntax.block.len()
        };
        if valid {
            self.selected_custom_rule = Some((is_inline, idx));
            self.sync_custom_rule_fields();
        }
    }

    /// Adds a preset inline rule (`@@...@@`) with a unique ID and selects it.
    pub(crate) fn add_custom_inline_preset(&mut self) {
        let id = self.draft.custom_syntax.next_unique_id("focus-tag");
        let idx = self.draft.custom_syntax.inline.len();
        self.draft
            .custom_syntax
            .inline
            .push(CustomInlineRuleSetting {
                id,
                ..CustomInlineRuleSetting::default()
            });
        self.selected_custom_rule = Some((true, idx));
        self.sync_custom_rule_fields();
        let _ = self.preview_draft();
    }

    /// Adds a preset block rule (`fold`, `card`, or `columns`) with a unique ID.
    pub(crate) fn add_custom_block_preset(&mut self, preset: &str) {
        let (base_id, mut rule) = match preset {
            "fold" => (
                "fold-block",
                CustomBlockRuleSetting {
                    name: "折叠详情".to_owned(),
                    kind: CustomBlockKindSetting::Fenced,
                    fence_type: "fold".to_owned(),
                    background: Some("amber".to_owned()),
                    border_color: Some("amber".to_owned()),
                    accent_bar_color: Some("amber".to_owned()),
                    collapsible: Some(true),
                    default_collapsed: Some(true),
                    export: BlockExportStrategySetting::HtmlDetails,
                    ..CustomBlockRuleSetting::default()
                },
            ),
            "columns" => (
                "columns-block",
                CustomBlockRuleSetting {
                    name: "多栏排版".to_owned(),
                    kind: CustomBlockKindSetting::Fenced,
                    fence_type: "columns".to_owned(),
                    background: Some("cyan".to_owned()),
                    border_color: Some("cyan".to_owned()),
                    accent_bar_color: None,
                    top_bar: Some(true),
                    columns: Some(2),
                    export: BlockExportStrategySetting::PlainBody,
                    ..CustomBlockRuleSetting::default()
                },
            ),
            _ => ("card-block", CustomBlockRuleSetting::default()),
        };
        rule.id = self.draft.custom_syntax.next_unique_id(base_id);
        let idx = self.draft.custom_syntax.block.len();
        self.draft.custom_syntax.block.push(rule);
        self.selected_custom_rule = Some((false, idx));
        self.sync_custom_rule_fields();
        let _ = self.preview_draft();
    }

    /// Enables or disables one custom syntax rule and previews when conflict-free.
    pub(crate) fn toggle_custom_rule(&mut self, is_inline: bool, idx: usize) {
        if is_inline {
            if let Some(r) = self.draft.custom_syntax.inline.get_mut(idx) {
                r.enabled = !r.enabled;
            }
        } else if let Some(r) = self.draft.custom_syntax.block.get_mut(idx) {
            r.enabled = !r.enabled;
        }
        let _ = self.preview_draft();
    }

    /// Removes one custom syntax rule from the draft.
    pub(crate) fn delete_custom_rule(&mut self, is_inline: bool, idx: usize) {
        if is_inline {
            if idx < self.draft.custom_syntax.inline.len() {
                self.draft.custom_syntax.inline.remove(idx);
            }
        } else if idx < self.draft.custom_syntax.block.len() {
            self.draft.custom_syntax.block.remove(idx);
        }
        self.selected_custom_rule = if !self.draft.custom_syntax.inline.is_empty() {
            Some((true, 0))
        } else if !self.draft.custom_syntax.block.is_empty() {
            Some((false, 0))
        } else {
            None
        };
        self.sync_custom_rule_fields();
        let _ = self.preview_draft();
    }

    /// Toggles a boolean styling/layout flag on the selected custom rule.
    pub(crate) fn toggle_selected_custom_flag(&mut self, flag: &str) {
        let Some((is_inline, idx)) = self.selected_custom_rule else {
            return;
        };
        if is_inline {
            if let Some(r) = self.draft.custom_syntax.inline.get_mut(idx) {
                match flag {
                    "bold" => r.bold = Some(!r.bold.unwrap_or(false)),
                    "italic" => r.italic = Some(!r.italic.unwrap_or(false)),
                    _ => {}
                }
            }
        } else if let Some(r) = self.draft.custom_syntax.block.get_mut(idx) {
            match flag {
                "collapsible" => r.collapsible = Some(!r.collapsible.unwrap_or(false)),
                "default_collapsed" => {
                    r.default_collapsed = Some(!r.default_collapsed.unwrap_or(false));
                }
                "top_bar" => r.top_bar = Some(!r.top_bar.unwrap_or(false)),
                _ => {}
            }
        }
        let _ = self.preview_draft();
    }

    /// Cycles the export degradation strategy on the selected custom rule.
    pub(crate) fn cycle_selected_custom_export(&mut self) {
        let Some((is_inline, idx)) = self.selected_custom_rule else {
            return;
        };
        if is_inline {
            if let Some(r) = self.draft.custom_syntax.inline.get_mut(idx) {
                r.export = match r.export {
                    InlineExportStrategySetting::PlainText => InlineExportStrategySetting::Bold,
                    InlineExportStrategySetting::Bold => InlineExportStrategySetting::Italic,
                    InlineExportStrategySetting::Italic => InlineExportStrategySetting::Code,
                    InlineExportStrategySetting::Code => InlineExportStrategySetting::Brackets,
                    InlineExportStrategySetting::Brackets => InlineExportStrategySetting::PlainText,
                };
            }
        } else if let Some(r) = self.draft.custom_syntax.block.get_mut(idx) {
            r.export = match r.export {
                BlockExportStrategySetting::Blockquote => BlockExportStrategySetting::TitledSection,
                BlockExportStrategySetting::TitledSection => BlockExportStrategySetting::PlainBody,
                BlockExportStrategySetting::PlainBody => BlockExportStrategySetting::HtmlDetails,
                BlockExportStrategySetting::HtmlDetails => BlockExportStrategySetting::Blockquote,
            };
        }
        let _ = self.preview_draft();
    }

    /// Applies edited text fields to the currently selected custom rule in `draft`,
    /// running the live conflict checker and previewing when safe.
    pub(crate) fn apply_selected_custom_rule_edits(&mut self) {
        let Some((is_inline, idx)) = self.selected_custom_rule else {
            return;
        };
        let opt_str = |s: &str| {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_owned())
        };
        if is_inline {
            let Some(r) = self.draft.custom_syntax.inline.get_mut(idx) else {
                return;
            };
            r.id = self.cs_id_edit.text.trim().to_owned();
            r.name = self.cs_name_edit.text.trim().to_owned();
            r.start = opt_str(&self.cs_start_edit.text);
            r.end = opt_str(&self.cs_end_edit.text);
            r.pattern = opt_str(&self.cs_pattern_edit.text);
            r.color = opt_str(&self.cs_color_edit.text);
            r.background = opt_str(&self.cs_bg_edit.text);
            r.icon_prefix =
                (!self.cs_icon_edit.text.is_empty()).then(|| self.cs_icon_edit.text.clone());
        } else {
            let Some(r) = self.draft.custom_syntax.block.get_mut(idx) else {
                return;
            };
            r.id = self.cs_id_edit.text.trim().to_owned();
            r.name = self.cs_name_edit.text.trim().to_owned();
            r.fence_type = self.cs_fence_type_edit.text.trim().to_owned();
            r.background = opt_str(&self.cs_bg_edit.text);
            r.border_color = opt_str(&self.cs_border_color_edit.text);
            r.margin_y = self.cs_margin_y_edit.text.trim().parse::<f32>().ok();
            r.padding_x = self.cs_padding_x_edit.text.trim().parse::<f32>().ok();
            r.padding_y = self.cs_padding_y_edit.text.trim().parse::<f32>().ok();
            r.max_width = self.cs_max_width_edit.text.trim().parse::<f32>().ok();
            r.columns = self.cs_columns_edit.text.trim().parse::<u8>().ok();
        }
        let _ = self.preview_draft();
    }

    fn sync_custom_rule_fields(&mut self) {
        let Some((is_inline, idx)) = self.selected_custom_rule else {
            self.cs_id_edit = TextEdit::default();
            self.cs_name_edit = TextEdit::default();
            self.cs_start_edit = TextEdit::default();
            self.cs_end_edit = TextEdit::default();
            self.cs_pattern_edit = TextEdit::default();
            self.cs_color_edit = TextEdit::default();
            self.cs_bg_edit = TextEdit::default();
            self.cs_icon_edit = TextEdit::default();
            self.cs_fence_type_edit = TextEdit::default();
            self.cs_border_color_edit = TextEdit::default();
            self.cs_margin_y_edit = TextEdit::default();
            self.cs_padding_x_edit = TextEdit::default();
            self.cs_padding_y_edit = TextEdit::default();
            self.cs_max_width_edit = TextEdit::default();
            self.cs_columns_edit = TextEdit::default();
            return;
        };
        if is_inline {
            if let Some(r) = self.draft.custom_syntax.inline.get(idx) {
                self.cs_id_edit = TextEdit::new(r.id.clone());
                self.cs_name_edit = TextEdit::new(r.name.clone());
                self.cs_start_edit = TextEdit::new(r.start.clone().unwrap_or_default());
                self.cs_end_edit = TextEdit::new(r.end.clone().unwrap_or_default());
                self.cs_pattern_edit = TextEdit::new(r.pattern.clone().unwrap_or_default());
                self.cs_color_edit = TextEdit::new(r.color.clone().unwrap_or_default());
                self.cs_bg_edit = TextEdit::new(r.background.clone().unwrap_or_default());
                self.cs_icon_edit = TextEdit::new(r.icon_prefix.clone().unwrap_or_default());
            }
        } else if let Some(r) = self.draft.custom_syntax.block.get(idx) {
            self.cs_id_edit = TextEdit::new(r.id.clone());
            self.cs_name_edit = TextEdit::new(r.name.clone());
            self.cs_fence_type_edit = TextEdit::new(r.fence_type.clone());
            self.cs_bg_edit = TextEdit::new(r.background.clone().unwrap_or_default());
            self.cs_border_color_edit = TextEdit::new(r.border_color.clone().unwrap_or_default());
            self.cs_margin_y_edit =
                TextEdit::new(r.margin_y.map_or_else(String::new, |v| format!("{v}")));
            self.cs_padding_x_edit =
                TextEdit::new(r.padding_x.map_or_else(String::new, |v| format!("{v}")));
            self.cs_padding_y_edit =
                TextEdit::new(r.padding_y.map_or_else(String::new, |v| format!("{v}")));
            self.cs_max_width_edit =
                TextEdit::new(r.max_width.map_or_else(String::new, |v| format!("{v}")));
            self.cs_columns_edit =
                TextEdit::new(r.columns.map_or_else(String::new, |v| v.to_string()));
        }
    }

    /// Toggles an official plugin in the draft and previews it.
    pub(crate) fn set_plugin_enabled(&mut self, id: &str, enabled: bool) -> bool {
        self.draft.plugins.set_enabled(id, enabled);
        if id == pica_workbench::plugins::ids::BACKUP_SYNC
            && !enabled
            && self.active_section == Some(SettingsSection::Backup)
        {
            self.active_section = None;
        }
        self.preview_draft()
    }

    /// Read-only view of discovered Layer 0 declarative TOML extension packs.
    pub(crate) fn pack_registry(&self) -> &PackRegistry {
        &self.pack_registry
    }

    /// Mutable access to the Layer 0 declarative pack registry.
    #[cfg(test)]
    pub(crate) fn pack_registry_mut(&mut self) -> &mut PackRegistry {
        &mut self.pack_registry
    }

    /// Reloads Layer 0 declarative packs from `<config_dir>/packs/` and
    /// optional `<workspace>/.pica-packs/`.
    pub(crate) fn reload_plugin_packs(
        &mut self,
        config_dir: Option<&std::path::Path>,
        workspace_root: Option<&std::path::Path>,
    ) {
        let _ = self
            .pack_registry
            .reload(config_dir, workspace_root, &self.draft.plugins);
    }

    /// Toggles a Layer 0 declarative pack immediately (freeing memory on
    /// disable or hot-reloading on enable) and records the toggle in `[plugins]`.
    pub(crate) fn set_pack_enabled(&mut self, id: &str, enabled: bool) -> bool {
        if let Err(err) = self.pack_registry.set_enabled(id, enabled) {
            self.reject(err.to_string());
            return false;
        }
        self.draft.plugins.set_enabled(id, enabled);
        self.preview_draft()
    }

    /// Snapshots of all registered Layer 1 sandboxed plugins with live metrics.
    pub(crate) fn sandbox_plugin_summaries(&self) -> Vec<PluginSummary> {
        self.plugin_host.summaries()
    }

    /// Most recent declarative native UI output for Layer 1 plugin `id`, if any.
    pub(crate) fn sandbox_last_ui(
        &self,
        id: &str,
    ) -> Option<&pica_workbench::plugin_host::PluginUiNode> {
        self.plugin_host
            .last_response(id)
            .and_then(|res| res.ui.as_ref())
    }

    /// Mutable access to the Layer 1 sandbox host (for tests and live invokes).
    #[cfg(test)]
    pub(crate) fn plugin_host_mut(&mut self) -> &mut PluginHost {
        &mut self.plugin_host
    }

    /// Toggles a Layer 1 sandbox plugin immediately (unloading its worker and
    /// freeing memory to `0 B` when disabled, or resetting pause state when
    /// re-enabled) and records the toggle in `[plugins]`.
    pub(crate) fn set_sandbox_plugin_enabled(&mut self, id: &str, enabled: bool) -> bool {
        if let Err(err) = self.plugin_host.set_enabled(id, enabled) {
            self.reject(err.to_string());
            return false;
        }
        self.draft.plugins.set_enabled(id, enabled);
        self.preview_draft()
    }

    /// Parses the short-text fields, sets them on the draft and validates and
    /// applies the result as a preview without writing the settings file.
    ///
    /// A non-numeric field or a value rejected by `pica-settings` leaves the
    /// applied preview and the committed settings untouched and records the
    /// error on this panel.
    pub(crate) fn preview_draft(&mut self) -> bool {
        let next = match self.draft_from_fields() {
            Ok(next) => next,
            Err(error) => {
                self.reject(error);
                return false;
            }
        };
        let owner = self.owner.clone();
        let result = self.session.borrow_mut().preview(owner, next.clone());
        match result {
            Ok(()) => {
                self.draft = next;
                self.error = None;
                self.status = None;
                true
            }
            Err(error) => {
                self.reject(error.to_string());
                false
            }
        }
    }

    /// Validates and atomically persists the draft through the shared store.
    ///
    /// Returns `true` only when the file and the committed value now hold the
    /// draft. A rejection keeps the committed value and the applied preview.
    pub(crate) fn save(&mut self) -> bool {
        let next = match self.draft_from_fields() {
            Ok(next) => next,
            Err(error) => {
                self.reject(error);
                return false;
            }
        };
        let previous_plugins = self.committed().plugins;
        // A save is a new baseline: rebuild the short-text models from the
        // persisted values rather than from stale intermediate text.
        let result = self.session.borrow_mut().save(next);
        match result {
            Ok(change) => {
                let transition =
                    PluginTransition::compute(&previous_plugins, &change.current.plugins);
                if transition.any_changed() {
                    self.last_plugin_transition = Some(transition);
                }
                self.draft = change.current;
                self.refresh_fields();
                self.error = None;
                self.status = Some(crate::i18n::tr("settings.settings_saved"));
                true
            }
            Err(error) => {
                self.reject(error.to_string());
                false
            }
        }
    }

    /// Restores this panel's draft from the committed settings and releases
    /// only this panel's preview.
    pub(crate) fn reload(&mut self) {
        let committed = self.committed();
        self.session.borrow_mut().cancel_preview(&self.owner);
        self.draft = committed;
        self.refresh_fields();
        self.error = None;
        self.status = None;
    }

    /// Synchronizes this panel's draft and chrome fields with externally reloaded
    /// committed settings without altering session state.
    pub(crate) fn sync_from_session(&mut self) {
        self.draft = self.committed();
        self.refresh_fields();
        self.error = None;
        self.status = None;
    }

    /// Validates the page's owned values on top of the settings committed
    /// right now, so a save from another window is never reverted on the
    /// sections this page does not edit (such as `layout`).
    fn draft_from_fields(&self) -> Result<Settings, String> {
        let mut next = self.committed();
        next.general = self.draft.general.clone();
        next.general.inbox_directory = self.inbox_directory.text.trim().to_owned();
        next.appearance = self.draft.appearance;
        next.styles = self.draft.styles.clone();
        next.custom_syntax = self.draft.custom_syntax.clone();
        if !next.custom_syntax.is_empty() {
            let rule_set = crate::custom_syntax::settings_to_rule_set(&next.custom_syntax);
            let check = pica_markdown::check_syntax_rules(&rule_set);
            if let Some(first_err) = check.errors().next() {
                return Err(first_err.reason.clone());
            }
        }
        next.editor = self.draft.editor;
        next.files = self.draft.files.clone();
        next.files.auto_save_delay_ms =
            self.auto_save_delay
                .text
                .trim()
                .parse::<u32>()
                .map_err(|_| {
                    format!(
                        "files.auto_save_delay_ms must be an integer, got “{}”",
                        self.auto_save_delay.text.trim()
                    )
                })?;
        next.files.asset_directory = pica_workspace::MANAGED_MEDIA_DIR.to_owned();
        next.git = self.draft.git;
        next.mcp = self.draft.mcp.clone();
        next.feishu.cli_path = self.feishu_cli_path.text.trim().to_owned();
        next.ai_prompts = self.draft.ai_prompts.clone();
        next.plugins = self.draft.plugins.clone();
        for field in NumberField::ALL {
            let value = field.parse(self.number_text(field))?;
            field.set(&mut next.typography, value);
        }
        let sans = self.font_family.text.trim();
        next.typography.font_family = (!sans.is_empty()).then(|| sans.to_owned());
        let mono = self.mono_font_family.text.trim();
        next.typography.mono_font_family = (!mono.is_empty()).then(|| mono.to_owned());
        Ok(next)
    }

    fn refresh_fields(&mut self) {
        for field in NumberField::ALL {
            let text = number_text(field.value(&self.draft.typography));
            self.numbers[field.index()] = TextEdit::new(text);
        }
        self.font_family = TextEdit::new(
            self.draft
                .typography
                .font_family
                .clone()
                .unwrap_or_default(),
        );
        self.mono_font_family = TextEdit::new(
            self.draft
                .typography
                .mono_font_family
                .clone()
                .unwrap_or_default(),
        );
        self.sync_style_hex_fields();
        self.style_toml_error = None;
        self.auto_save_delay = TextEdit::new(self.draft.files.auto_save_delay_ms.to_string());
        self.inbox_directory = TextEdit::new(self.draft.general.inbox_directory.clone());
        self.feishu_cli_path = TextEdit::new(self.draft.feishu.cli_path.clone());
        self.sync_prompt_template_fields();
        self.sync_custom_rule_fields();
    }

    fn reject(&mut self, message: String) {
        self.error = Some(message);
        self.status = None;
    }
}

fn build_recorders(kb: &KeybindingsHost) -> BTreeMap<String, ShortcutRecorderState> {
    let mut map = BTreeMap::new();
    for action in rebindable_actions() {
        let shortcut = kb.chord(action.id).and_then(chord_to_rune_shortcut);
        map.insert(action.id.to_owned(), ShortcutRecorderState::new(shortcut));
    }
    map
}

impl Drop for SettingsPanel {
    /// A closed window must not leave its preview applied with no owner left
    /// to cancel it; another window's preview is untouched.
    fn drop(&mut self) {
        if let Ok(mut session) = self.session.try_borrow_mut() {
            session.cancel_preview(&self.owner);
        }
    }
}

fn target_hex_strings(
    target: crate::style_customizer::SyntaxStyleTarget,
    styles: &SyntaxStylesSettings,
) -> (String, String, String) {
    if let Some(i) = target.inline_ref(styles) {
        (
            i.color.clone().unwrap_or_default(),
            i.background.clone().unwrap_or_default(),
            String::new(),
        )
    } else if let Some(b) = target.block_ref(styles) {
        (
            b.color.clone().unwrap_or_default(),
            b.background.clone().unwrap_or_default(),
            b.accent_color.clone().unwrap_or_default(),
        )
    } else {
        (String::new(), String::new(), String::new())
    }
}

fn number_text(value: f32) -> String {
    format!("{value}")
}

#[allow(clippy::type_complexity)]
fn prompt_template_text_edits(
    tpl: Option<&PromptTemplate>,
) -> (
    TextEdit,
    TextEdit,
    TextEdit,
    TextEdit,
    TextEdit,
    TextEdit,
    TextEdit,
    TextEdit,
) {
    match tpl {
        Some(t) => (
            TextEdit::new(t.id.clone()),
            TextEdit::new(t.name.clone()),
            TextEdit::new(t.description.clone()),
            TextEdit::new(t.output_dir_template.clone()),
            TextEdit::new(t.filename_template.clone()),
            TextEdit::new(t.required_frontmatter.join(", ")),
            TextEdit::new(t.required_headings.join(", ")),
            TextEdit::new(t.prompt.clone()),
        ),
        None => (
            TextEdit::default(),
            TextEdit::default(),
            TextEdit::default(),
            TextEdit::default(),
            TextEdit::default(),
            TextEdit::default(),
            TextEdit::default(),
            TextEdit::default(),
        ),
    }
}

fn parse_csv_list(raw: &str) -> Vec<String> {
    raw.split([',', '，'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Lens into one window's [`SettingsPanel`], shared with [`crate::settings_sections`].
pub(crate) type PanelLens<S> = Rc<dyn for<'a> Fn(&'a mut S) -> &'a mut SettingsPanel>;

/// Builds the Rune settings page for one window.
///
/// `lens` locates this window's panel inside the host state; it is called from
/// press and text-change handlers. The page previews through the shared
/// session and only Save persists.
#[cfg(test)]
pub(crate) fn view<S: 'static>(
    panel: &SettingsPanel,
    cx: &mut Cx<S>,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut SettingsPanel + 'static,
) -> El {
    view_with_plugin_cards(panel, cx, None, lens)
}

/// Builds the Rune settings page with dynamically plugged official plugin cards
/// (such as Backup & Sync when the `backup_sync` official plugin is enabled).
pub(crate) fn view_with_plugin_cards<S: 'static>(
    panel: &SettingsPanel,
    cx: &mut Cx<S>,
    backup_card: Option<El>,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut SettingsPanel + 'static,
) -> El {
    let lens: PanelLens<S> = Rc::new(lens);
    let applied = panel.applied_settings();
    let theme = crate::settings_host::theme_for_settings(&applied, cx.system_dark());
    let current_theme = panel.draft().appearance.theme;

    let mut choices = row()
        .key(THEME_GROUP_KEY)
        .role("radiogroup")
        .label(crate::i18n::tr("settings.theme"))
        .orientation(Orientation::Horizontal)
        .focus_group()
        .gap(2.0);
    let count = THEME_CHOICES.len();
    for (index, (setting, key, label_key)) in THEME_CHOICES.into_iter().enumerate() {
        choices = choices.child(theme_option(
            setting,
            key,
            crate::i18n::tr(label_key),
            index,
            count,
            current_theme,
            theme,
            Rc::clone(&lens),
        ));
    }

    let mut numbers = col().w_full().gap(10.0);
    for field in NumberField::ALL {
        numbers = numbers.child(number_row(field, panel, theme, Rc::clone(&lens)));
    }

    let sample = col()
        .w_full()
        .gap(applied.typography.paragraph_spacing.max(0.0))
        .child(
            text(TYPOGRAPHY_SAMPLE)
                .key(TYPOGRAPHY_SAMPLE_KEY)
                .font(theme.source)
                .color(theme.ink)
                .wrap_anywhere(),
        )
        .child(
            text(crate::i18n::tr("settings.typography_preview"))
                .font(theme.detail)
                .color(theme.muted)
                .a11y_hidden(),
        );

    let query = panel.search_query();
    let active_sec = panel.active_section();
    let draft_plugins = &panel.draft().plugins;
    let show = |sec: SettingsSection| -> bool {
        sec.is_visible_for(draft_plugins)
            && (active_sec.is_none() || active_sec == Some(sec))
            && sec.matches_query(query)
    };

    let card = |content: El| {
        col()
            .w_full()
            .min_w(0.0)
            .max_w(720.0)
            .px(20.0)
            .py(16.0)
            .gap(14.0)
            .radius(10.0)
            .fill(theme.paper)
            .border(1.0, theme.rule)
            .child(content)
    };

    let mut body = col()
        .key(SETTINGS_BODY_KEY)
        .role("region")
        .label(crate::i18n::tr("settings.title"))
        .w_full()
        .min_w(0.0)
        .grow(1.0)
        .min_h(0.0)
        .pr(12.0)
        .pb(20.0)
        .gap(14.0)
        .scroll(ScrollSpec::default());

    if show(SettingsSection::Appearance) {
        body = body.child(
            card(
                col()
                    .w_full()
                    .gap(12.0)
                    .child(section(
                        crate::i18n::tr("settings.section_appearance"),
                        crate::i18n::tr("settings.theme_description"),
                        theme,
                    ))
                    .child(choices)
                    .child(crate::style_customizer::accent_picker_section(
                        panel,
                        theme,
                        Rc::clone(&lens),
                    )),
            )
            .key("settings-card-appearance"),
        );
    }
    if show(SettingsSection::Typography) {
        let wide_typography_card = col()
            .key("settings-card-typography")
            .w_full()
            .min_w(0.0)
            .max_w(1180.0)
            .px(20.0)
            .py(18.0)
            .gap(16.0)
            .radius(10.0)
            .fill(theme.paper)
            .border(1.0, theme.rule)
            .child(section(
                crate::i18n::tr("settings.section_typography"),
                crate::i18n::tr("settings.section_typography_description"),
                theme,
            ))
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .flex_wrap()
                    .items_start()
                    .gap(20.0)
                    .child(col().grow(1.0).min_w(260.0).gap(10.0).child(numbers))
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(260.0)
                            .gap(10.0)
                            .child(crate::style_customizer::font_families_section(
                                panel,
                                theme,
                                Rc::clone(&lens),
                            ))
                            .child(sample),
                    ),
            )
            .child(crate::style_customizer::syntax_styles_section(
                panel,
                theme,
                Rc::clone(&lens),
            ));
        body = body.child(wide_typography_card);
    }
    if show(SettingsSection::CustomSyntax) {
        let custom_syntax_card = col()
            .key("settings-card-custom-syntax")
            .w_full()
            .min_w(0.0)
            .max_w(1180.0)
            .px(20.0)
            .py(18.0)
            .gap(14.0)
            .radius(10.0)
            .fill(theme.paper)
            .border(1.0, theme.rule)
            .child(crate::settings_sections::custom_syntax_section(
                panel,
                theme,
                Rc::clone(&lens),
            ));
        body = body.child(custom_syntax_card);
    }
    if show(SettingsSection::General) {
        body = body.child(
            card(crate::settings_sections::general_section(
                panel,
                theme,
                Rc::clone(&lens),
            ))
            .key("settings-card-general"),
        );
    }
    if show(SettingsSection::Editor) {
        body = body.child(
            card(crate::settings_sections::editor_section(
                panel,
                theme,
                Rc::clone(&lens),
            ))
            .key("settings-card-editor"),
        );
    }
    if show(SettingsSection::Files) {
        body = body.child(
            card(crate::settings_sections::files_section(
                panel,
                theme,
                Rc::clone(&lens),
            ))
            .key("settings-card-files"),
        );
    }
    if show(SettingsSection::Backup)
        && let Some(card) = backup_card
    {
        body = body.child(card);
    }
    if show(SettingsSection::Export) {
        body = body.child(
            card(crate::settings_sections::export_section(
                panel,
                theme,
                Rc::clone(&lens),
            ))
            .key("settings-card-export"),
        );
    }
    if show(SettingsSection::AiPrompts) {
        body = body.child(
            card(crate::settings_sections::ai_prompts_section(
                panel,
                theme,
                Rc::clone(&lens),
            ))
            .key("settings-card-ai-prompts"),
        );
    }
    if show(SettingsSection::Keybindings) {
        body = body.child(
            card(crate::settings_sections::keybindings_section(
                panel,
                theme,
                Rc::clone(&lens),
            ))
            .key("settings-card-keybindings"),
        );
    }
    if show(SettingsSection::Plugins) {
        body = body.child(
            crate::settings_sections::plugins_section(panel, theme, Rc::clone(&lens))
                .key("settings-card-plugins"),
        );
    }
    if show(SettingsSection::Statistics) {
        let stats_lens = Rc::clone(&lens);
        let gc_lens = Rc::clone(&lens);
        let toggle_keep_lens = Rc::clone(&lens);
        let collect_lens = Rc::clone(&lens);
        let clean_empty_lens = Rc::clone(&lens);
        body = body.child(crate::usage_stats::statistics_section_view(
            panel.usage_insights(),
            theme,
            move |host| stats_lens(host).request_stats_refresh(),
            move |host| gc_lens(host).request_media_vault_gc(),
            move |host| toggle_keep_lens(host).toggle_media_collect_keep_originals(),
            move |host| collect_lens(host).request_media_collect(),
            move |host| clean_empty_lens(host).request_clean_empty_dirs(),
        ));
    }
    if show(SettingsSection::About) {
        body = body.child(
            card(crate::settings_sections::about_section(
                panel,
                theme,
                Rc::clone(&lens),
            ))
            .key("settings-card-about"),
        );
    }
    if let Some(notice) = panel.notice() {
        body = body.child(
            text(notice.message)
                .key(SETTINGS_LOAD_NOTICE_KEY)
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        );
    }

    let search_lens = Rc::clone(&lens);
    let search_input = text_input(&panel.search, theme.detail)
        .key("settings-search")
        .role("searchbox")
        .label(crate::i18n::tr("settings.search"))
        .placeholder(crate::i18n::tr("settings.search_placeholder"), theme.muted)
        .single_line()
        .input_mode(InputMode::Search)
        .color(theme.ink)
        .caret(theme.accent, theme.selection)
        .grow(1.0)
        .min_w(0.0)
        .py(5.0)
        .on_edit(move |host| search_lens(host).search_edit());
    let search_box = row()
        .w(230.0)
        .h(30.0)
        .px(10.0)
        .gap(6.0)
        .items_center()
        .radius(6.0)
        .fill(theme.paper)
        .border(1.0, theme.rule)
        .child(icon(&glyphs::SEARCH, 13.0).color(theme.muted).a11y_hidden())
        .child(search_input);

    let rail = crate::settings_sections::navigation_rail(panel, theme, Rc::clone(&lens));
    let kit = theme.kit();
    let scrolled_body = rune_kit::scroll_bar(&kit, SETTINGS_BODY_KEY, "settings-scrollbar", body)
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0);
    let content_split = row()
        .w_full()
        .min_w(0.0)
        .grow(1.0)
        .min_h(0.0)
        .gap(16.0)
        .child(rail)
        .child(el().w(1.0).h_full().fill(theme.rule))
        .child(scrolled_body);

    let mut footer = col()
        .w_full()
        .pt(12.0)
        .gap(8.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule);
    if let Some(note) = panel.preview_note() {
        footer = footer.child(
            text(note)
                .key(SETTINGS_PREVIEW_NOTE_KEY)
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        );
    }
    if let Some(error) = panel.error() {
        footer = footer.child(
            text(error.to_owned())
                .key(SETTINGS_MESSAGE_KEY)
                .role("alert")
                .font(theme.detail)
                .color(theme.error)
                .wrap_anywhere(),
        );
    } else if let Some(status) = panel.status() {
        footer = footer.child(
            text(status.to_owned())
                .key(SETTINGS_MESSAGE_KEY)
                .role("status")
                .font(theme.detail)
                .color(theme.saved)
                .wrap_anywhere(),
        );
    }

    let save_lens = Rc::clone(&lens);
    let save = Button::new(crate::i18n::tr("settings.save_settings"))
        .variant(ButtonVariant::Submit)
        .control_size(ControlSize::Regular)
        .on_press_tx(move |host, tx| {
            let panel = save_lens(host);
            if panel.save() {
                tx.announce(
                    crate::i18n::tr("settings.settings_saved"),
                    LiveRegion::Polite,
                );
            } else if let Some(error) = panel.error() {
                let message = error.to_owned();
                tx.announce(message, LiveRegion::Assertive);
            }
        })
        .build(&kit)
        .key(SETTINGS_SAVE_KEY)
        .default_button();
    let cancel_lens = Rc::clone(&lens);
    let cancel = Button::new(crate::i18n::tr("components.cancel"))
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .on_press_tx(move |host, _tx| cancel_lens(host).reload())
        .build(&kit)
        .key(SETTINGS_CANCEL_KEY);
    let close_lens = Rc::clone(&lens);
    let close = Button::new(crate::i18n::tr("settings.close_settings"))
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Regular)
        .on_press_tx(move |host, _tx| close_lens(host).set_open(false))
        .build(&kit)
        .key(SETTINGS_CLOSE_KEY);

    col()
        .key(SETTINGS_PANEL_KEY)
        .role("region")
        .label(crate::i18n::tr("settings.title"))
        .w_full()
        .h_full()
        .fill(theme.canvas)
        .px(24.0)
        .py(20.0)
        .gap(16.0)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(16.0)
                .child(
                    text(crate::i18n::tr("settings.title"))
                        .key("settings-title")
                        .role("heading")
                        .level(1)
                        .font(theme.title)
                        .color(theme.ink),
                )
                .child(
                    row()
                        .items_center()
                        .gap(12.0)
                        .child(search_box)
                        .child(
                            text(if panel.dirty() {
                                crate::i18n::tr("shell.unsaved_changes")
                            } else {
                                crate::i18n::tr("shell.up_to_date")
                            })
                            .font(theme.detail)
                            .color(theme.muted)
                            .a11y_hidden(),
                        )
                        .child(close),
                ),
        )
        .child(content_split)
        .child(
            footer.child(
                row()
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .child(save)
                    .child(cancel),
            ),
        )
}

fn section(title: String, description: String, theme: WorkbenchTheme) -> El {
    col()
        .w_full()
        .gap(4.0)
        .child(text(title).font(theme.ui).color(theme.ink))
        .child(
            text(description)
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        )
}

#[allow(clippy::too_many_arguments)]
fn theme_option<S: 'static>(
    setting: ThemeSetting,
    key: &'static str,
    label: String,
    index: usize,
    count: usize,
    current: ThemeSetting,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let selected = setting == current;
    row()
        .key(key)
        .role("radio")
        .label(label.clone())
        .checked(selected)
        .focus_selected(selected)
        .position_in_set(index + 1, count)
        .focusable(true)
        .min_h(30.0)
        .px(12.0)
        .center()
        .radius(4.0)
        .fill(if selected {
            theme.active_tab
        } else {
            Color::TRANSPARENT
        })
        .hover(theme.hover)
        .press(theme.hover)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .press_on_return()
        .on_press_tx(move |host, _tx| {
            lens(host).set_theme(setting);
        })
        .child(
            text(label)
                .font(theme.detail)
                .color(if selected { theme.ink } else { theme.muted })
                .a11y_hidden(),
        )
}

fn number_row<S: 'static>(
    field: NumberField,
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let edit_lens = Rc::clone(&lens);
    let change_lens = Rc::clone(&lens);
    let submit_lens = Rc::clone(&lens);
    let input = text_input(panel.number_edit_text(field), theme.ui)
        .key(field.key())
        .role("textbox")
        .label(field.label())
        .help("Validated when applied; invalid values are not saved.")
        .single_line()
        .input_mode(InputMode::Decimal)
        .color(theme.ink)
        .caret(theme.accent, theme.selection)
        .w(120.0)
        .px(9.0)
        .py(5.0)
        .fill(theme.paper)
        .outline(1.0, 0.0, theme.rule)
        .radius(6.0)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_edit(move |host| edit_lens(host).number_edit(field))
        .on_input_change(move |host, _tx| {
            change_lens(host).preview_draft();
        })
        .on_submit(move |host, _tx| {
            submit_lens(host).save();
        });
    row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(16.0)
        .child(text(field.label()).font(theme.detail).color(theme.ink))
        .child(input)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use rune::{ElementInfo, Env, Key, KeyEvent, Runtime};
    use tempfile::tempdir;

    use super::*;

    fn session() -> SharedSettings {
        Rc::new(RefCell::new(SettingsSession::in_memory()))
    }

    fn panel(owner: &str, session: &SharedSettings) -> SettingsPanel {
        SettingsPanel::new(owner, Rc::clone(session))
    }

    #[test]
    fn theme_preference_resolves_explicitly_and_through_the_system() {
        assert!(!resolved_dark(ThemeSetting::Light, true));
        assert!(!resolved_dark(ThemeSetting::Light, false));
        assert!(resolved_dark(ThemeSetting::Dark, true));
        assert!(resolved_dark(ThemeSetting::Dark, false));
        assert!(resolved_dark(ThemeSetting::System, true));
        assert!(!resolved_dark(ThemeSetting::System, false));
    }

    #[test]
    fn workbench_theme_uses_the_resolved_palette_and_typography() {
        let mut settings = Settings::default();
        settings.typography.font_size = 20.0;
        settings.typography.line_height = 2.0;
        settings.typography.letter_spacing = 1.5;

        let light = workbench_theme(&settings, true);
        assert_eq!(light.paper, WorkbenchTheme::new(false).paper);
        assert_eq!(light.source.size, 20.0);
        assert_eq!(light.source.line_px(), 40.0);
        assert_eq!(light.source.tracking, 1.5);
        assert_eq!(light.ui.size, 13.0 * 20.0 / FONT_SIZE_DEFAULT);

        settings.appearance.theme = ThemeSetting::Dark;
        assert_eq!(
            workbench_theme(&settings, false).canvas,
            WorkbenchTheme::new(true).canvas
        );

        settings.appearance.theme = ThemeSetting::System;
        assert_eq!(
            workbench_theme(&settings, true).canvas,
            WorkbenchTheme::new(true).canvas
        );
        assert_eq!(
            workbench_theme(&settings, false).canvas,
            WorkbenchTheme::new(false).canvas
        );
    }

    #[test]
    fn a_valid_draft_previews_and_saves_through_the_store() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("settings.toml");
        let session = Rc::new(RefCell::new(SettingsSession::load(&path)));
        let mut panel = panel("main", &session);

        panel.number_edit(NumberField::FontSize).replace_text("20");
        assert!(panel.preview_draft());
        assert_eq!(session.borrow().applied().typography.font_size, 20.0);
        assert_eq!(session.borrow().settings().typography.font_size, 16.0);
        assert_eq!(session.borrow().preview_owner(), Some("main"));
        assert!(panel.dirty());

        assert!(panel.save());
        assert_eq!(session.borrow().settings().typography.font_size, 20.0);
        assert_eq!(session.borrow().preview_owner(), None);
        assert_eq!(panel.status(), Some("Settings saved."));
        assert!(!panel.dirty());
        assert_eq!(
            SettingsStore::load(&path).settings().typography.font_size,
            20.0
        );
    }

    #[test]
    fn an_out_of_range_draft_is_rejected_by_pica_settings_validation() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("settings.toml");
        let session = Rc::new(RefCell::new(SettingsSession::load(&path)));
        let mut panel = panel("main", &session);
        let committed = session.borrow().settings().clone();

        panel.number_edit(NumberField::FontSize).replace_text("40");
        assert!(!panel.preview_draft());
        let error = panel.error().unwrap().to_owned();
        assert!(error.contains("typography.font_size"), "{error}");
        assert_eq!(session.borrow().applied(), &committed);
        assert_eq!(session.borrow().preview_owner(), None);

        assert!(!panel.save());
        assert_eq!(session.borrow().settings(), &committed);
        assert!(
            !path.exists(),
            "a rejected draft never creates the settings file"
        );
    }

    #[test]
    fn non_numeric_and_non_finite_text_are_rejected() {
        let session = session();
        let mut panel = panel("main", &session);

        panel
            .number_edit(NumberField::LineHeight)
            .replace_text("wide");
        assert!(!panel.preview_draft());
        assert!(
            panel
                .error()
                .is_some_and(|error| error.contains("typography.line_height")
                    && error.contains("must be a number"))
        );

        panel
            .number_edit(NumberField::LineHeight)
            .replace_text("NaN");
        assert!(!panel.preview_draft());
        assert!(
            panel
                .error()
                .is_some_and(|error| error.contains("typography.line_height"))
        );
        assert_eq!(session.borrow().preview_owner(), None);
    }

    #[test]
    fn preview_ownership_transfers_and_only_the_owner_can_cancel() {
        let session = session();
        let mut first = panel("workspace-1", &session);
        let mut second = panel("workspace-2", &session);

        assert!(first.set_theme(ThemeSetting::Dark));
        assert_eq!(session.borrow().preview_owner(), Some("workspace-1"));
        assert_eq!(
            session.borrow().applied().appearance.theme,
            ThemeSetting::Dark
        );

        assert!(second.set_theme(ThemeSetting::System));
        assert_eq!(session.borrow().preview_owner(), Some("workspace-2"));
        first.reload();
        assert_eq!(session.borrow().preview_owner(), Some("workspace-2"));
        assert_eq!(
            session.borrow().applied().appearance.theme,
            ThemeSetting::System
        );

        second.reload();
        assert_eq!(session.borrow().preview_owner(), None);
        assert_eq!(
            session.borrow().applied().appearance.theme,
            Settings::default().appearance.theme
        );
    }

    struct App {
        panel: SettingsPanel,
    }

    fn app_view(state: &App, cx: &mut Cx<App>) -> El {
        view(&state.panel, cx, |state| &mut state.panel)
    }

    fn runtime(panel: SettingsPanel) -> Runtime<App> {
        let mut runtime =
            Runtime::new(App { panel }, app_view, (900.0, 700.0), Env::new(true, 1.0));
        runtime.frame(0.0);
        runtime
    }

    fn element(runtime: &Runtime<App>, key: &str) -> ElementInfo {
        runtime
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key) && !element.exiting)
            .unwrap_or_else(|| panic!("missing element {key:?}"))
    }

    /// Runs queued handlers, then lets colour and layout springs settle so
    /// assertions see the presented end state instead of a transition frame.
    fn settle(runtime: &mut Runtime<App>) {
        runtime.frame(1.0 / 60.0);
        runtime.settle_all();
        runtime.frame(1.0 / 60.0);
    }

    #[test]
    fn view_selects_dark_saves_and_repaints_with_rune_tokens() {
        let session = session();
        let mut runtime = runtime(panel("main", &session));
        assert!(element(&runtime, "settings-theme-light").item_selected);
        assert_eq!(
            element(&runtime, SETTINGS_PANEL_KEY).fill,
            WorkbenchTheme::new(false).canvas
        );

        runtime.click("settings-theme-dark");
        settle(&mut runtime);
        assert_eq!(
            runtime.state.panel.draft().appearance.theme,
            ThemeSetting::Dark
        );
        assert!(element(&runtime, "settings-theme-dark").item_selected);
        assert!(!element(&runtime, "settings-theme-light").item_selected);
        assert_eq!(
            element(&runtime, SETTINGS_PANEL_KEY).fill,
            WorkbenchTheme::new(true).canvas
        );
        assert_eq!(session.borrow().preview_owner(), Some("main"));

        runtime.click("settings-save");
        settle(&mut runtime);
        assert_eq!(
            session.borrow().settings().appearance.theme,
            ThemeSetting::Dark
        );
        assert_eq!(session.borrow().preview_owner(), None);
        assert_eq!(runtime.state.panel.status(), Some("Settings saved."));
        assert_eq!(element(&runtime, SETTINGS_MESSAGE_KEY).role, "status");
    }

    #[test]
    fn view_follows_the_system_choice_and_shows_the_typography_preview() {
        let session = session();
        let mut runtime = runtime(panel("main", &session));
        runtime.click("settings-theme-system");
        settle(&mut runtime);
        assert_eq!(
            runtime.state.panel.draft().appearance.theme,
            ThemeSetting::System
        );
        assert_eq!(
            element(&runtime, SETTINGS_PANEL_KEY).fill,
            WorkbenchTheme::new(true).canvas,
            "the headless host reports a dark system appearance"
        );
        let sample = element(&runtime, TYPOGRAPHY_SAMPLE_KEY);
        assert_eq!(sample.text.as_deref(), Some(TYPOGRAPHY_SAMPLE));
        assert_eq!(
            sample.text_style.map(|style| style.size),
            Some(runtime.state.panel.applied_settings().typography.font_size)
        );
    }

    #[test]
    fn view_rejects_invalid_short_text_through_rune_events() {
        let session = session();
        let mut runtime = runtime(panel("main", &session));
        runtime
            .state
            .panel
            .number_edit(NumberField::FontSize)
            .replace_text("");
        runtime.invalidate();
        runtime.frame(0.0);

        runtime.click("settings-font-size");
        runtime.key(KeyEvent::from(Key::Text("0".to_owned())));
        settle(&mut runtime);

        let message = element(&runtime, SETTINGS_MESSAGE_KEY);
        assert_eq!(message.role, "alert");
        assert!(
            message
                .text
                .as_deref()
                .is_some_and(|text| text.contains("typography.font_size"))
        );
        assert_eq!(session.borrow().applied().typography.font_size, 16.0);
        assert_eq!(session.borrow().preview_owner(), None);

        runtime.click("settings-save");
        settle(&mut runtime);
        assert_eq!(session.borrow().settings().typography.font_size, 16.0);
        assert!(
            runtime
                .state
                .panel
                .error()
                .is_some_and(|error| error.contains("typography.font_size"))
        );
    }

    #[test]
    fn accent_palette_and_syntax_block_customizer_preview_save_and_reset() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("settings.toml");
        let session = session_at(&path);
        let mut p = panel("main", &session);

        // Pick non-green Coral accent and customize Bold + H2 block styles.
        assert!(p.set_accent(AccentPalette::Coral));
        assert_eq!(
            session.borrow().applied().appearance.accent,
            AccentPalette::Coral
        );

        p.select_syntax_target(crate::style_customizer::SyntaxStyleTarget::Strong);
        assert!(p.update_styles(|s| {
            s.strong.color = Some("coral".to_owned());
            s.strong.font_scale = Some(1.05);
        }));
        p.select_syntax_target(crate::style_customizer::SyntaxStyleTarget::H2);
        assert!(p.update_styles(|s| {
            s.h2.border_left = Some(4.0);
            s.h2.margin_top = Some(26.0);
        }));

        assert!(p.dirty());
        assert!(p.save());
        assert!(!p.dirty());

        let reloaded = SettingsStore::load(&path);
        assert_eq!(reloaded.settings().appearance.accent, AccentPalette::Coral);
        assert_eq!(
            reloaded.settings().styles.strong.color.as_deref(),
            Some("coral")
        );
        assert_eq!(reloaded.settings().styles.h2.border_left, Some(4.0));

        // Reset only H2 leaves Strong intact; Reset all restores empty overrides.
        assert!(p.reset_selected_syntax_style());
        assert!(p.draft().styles.h2.is_empty());
        assert!(!p.draft().styles.strong.is_empty());
        assert!(p.reset_all_syntax_styles());
        assert!(p.draft().styles.is_empty());
    }

    #[test]
    fn ai_prompt_templates_crud_saves_immediately_to_settings_toml() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("settings.toml");
        let session = session_at(&path);
        let mut p = panel("main", &session);

        // Starts with the 4 built-in templates and selects the first one (`daily-brief`).
        assert_eq!(p.draft().ai_prompts.templates.len(), 4);
        assert_eq!(p.selected_prompt_id(), Some("daily-brief"));

        // Create a custom template — persists immediately to settings.toml without clicking global Save.
        assert!(p.create_prompt_template());
        assert_eq!(p.selected_prompt_id(), Some("custom-template"));
        assert_eq!(
            SettingsStore::load(&path)
                .settings()
                .ai_prompts
                .templates
                .len(),
            5
        );

        // Edit fields and commit immediately.
        p.prompt_id_edit().replace_text("release-brief");
        p.prompt_name_edit().replace_text("版本发布简报");
        p.prompt_desc_edit().replace_text("发版核心变更与回滚方案");
        p.prompt_output_dir_edit().replace_text("40-发版");
        p.prompt_filename_edit().replace_text("{date}-{slug}.md");
        p.prompt_frontmatter_edit()
            .replace_text("title, date, tags");
        p.prompt_headings_edit().replace_text("核心变更, 验证清单");
        p.prompt_body_edit()
            .replace_text("按模块列出变更与验证结论。");
        assert!(p.apply_selected_prompt_edits());
        assert_eq!(p.selected_prompt_id(), Some("release-brief"));
        assert!(p.prompt_error().is_none());

        let reloaded = SettingsStore::load(&path);
        let saved_tpl = reloaded
            .settings()
            .ai_prompts
            .find("release-brief")
            .expect("saved custom template");
        assert_eq!(saved_tpl.name, "版本发布简报");
        assert_eq!(saved_tpl.output_dir_template, "40-发版");
        assert_eq!(saved_tpl.required_headings, vec!["核心变更", "验证清单"]);

        // Invalid slug surfaces inline error and leaves settings.toml intact.
        p.prompt_id_edit().replace_text("INVALID SLUG");
        assert!(!p.apply_selected_prompt_edits());
        assert!(p.prompt_error().is_some());
        assert!(
            SettingsStore::load(&path)
                .settings()
                .ai_prompts
                .find("release-brief")
                .is_some()
        );

        // Duplicate and then delete the copy.
        p.select_prompt_template("release-brief");
        assert!(p.duplicate_selected_prompt_template());
        assert_eq!(p.selected_prompt_id(), Some("release-brief-copy"));
        assert_eq!(
            SettingsStore::load(&path)
                .settings()
                .ai_prompts
                .templates
                .len(),
            6
        );
        assert!(p.delete_selected_prompt_template());
        assert_eq!(
            SettingsStore::load(&path)
                .settings()
                .ai_prompts
                .templates
                .len(),
            5
        );

        // Reset defaults restores the 4 built-in templates immediately.
        assert!(p.reset_default_prompt_templates());
        assert_eq!(
            SettingsStore::load(&path)
                .settings()
                .ai_prompts
                .templates
                .len(),
            4
        );
    }

    #[test]
    fn plugins_section_displays_layer0_packs_layer1_metrics_and_frees_memory_on_disable() {
        let session = session();
        let mut p = panel("main", &session);
        p.set_active_section(Some(SettingsSection::Plugins));

        // Load a Layer 0 declarative pack in memory and invoke both Layer 1 sample plugins.
        let pack = pica_settings::PackManifest::parse_toml(
            r#"
id = "pack.test-observability"
name = "Test Pack"
version = "1.0.0"
description = "Declarative test pack."
layer = 0
permissions = ["snippets"]

[[snippets]]
trigger = "hi"
title = "Greeting"
body = "Hello Pica"
"#,
        )
        .unwrap();
        p.pack_registry_mut().register_in_memory(
            pack,
            pica_workbench::plugin_packs::PackSource::Workspace,
            std::path::PathBuf::from("test/pica-pack.toml"),
            true,
        );
        let card_res = p
            .plugin_host_mut()
            .render_fenced_block("callout-card", "title: Metrics OK\nNative Rune card.")
            .unwrap()
            .expect("callout-card output");
        let stats_res = p
            .plugin_host_mut()
            .render_panel(
                pica_workbench::plugin_host::SAMPLE_DOC_STATS_ID,
                pica_workbench::plugin_host::DocumentSnapshot::new(
                    "note.md",
                    pica_buffer::Revision::new(1),
                    "# Hello\n\n测试正文内容\n",
                ),
            )
            .unwrap();

        // Render both declarative PluginUiNode outputs natively with Rune (zero WebView).
        let theme = WorkbenchTheme::new(false);
        let _card_el = crate::plugins::render_plugin_ui_node(card_res.ui.as_ref().unwrap(), theme);
        let _stats_el =
            crate::plugins::render_plugin_ui_node(stats_res.ui.as_ref().unwrap(), theme);

        let mut rt = runtime(p);
        let pack_metrics = element(&rt, "settings-pack-metrics-pack.test-observability");
        assert!(
            pack_metrics
                .text
                .as_deref()
                .is_some_and(|t| t.contains("1.0.0") && t.contains("ms")),
            "expected pack metrics text, got {:?}",
            pack_metrics.text
        );
        let sandbox_metrics = element(&rt, "settings-sandbox-metrics-pica.sample.callout-card");
        assert!(
            sandbox_metrics
                .text
                .as_deref()
                .is_some_and(|t| t.contains("P95") && t.contains("Timeouts 0")),
            "expected sandbox metrics text, got {:?}",
            sandbox_metrics.text
        );

        // One-click disable immediately releases memory for both Layer 0 pack and Layer 1 plugin.
        assert!(
            rt.state
                .panel
                .set_pack_enabled("pack.test-observability", false)
        );
        assert_eq!(rt.state.panel.pack_registry().total_memory_bytes(), 0);
        assert!(rt.state.panel.set_sandbox_plugin_enabled(
            pica_workbench::plugin_host::SAMPLE_CALLOUT_CARD_ID,
            false
        ));
        let disabled_summary = rt
            .state
            .panel
            .sandbox_plugin_summaries()
            .into_iter()
            .find(|s| s.manifest.id == pica_workbench::plugin_host::SAMPLE_CALLOUT_CARD_ID)
            .unwrap();
        assert_eq!(disabled_summary.metrics.memory_bytes, 0);
        assert_eq!(
            disabled_summary.metrics.status,
            pica_workbench::plugin_host::PluginRuntimeStatus::Disabled
        );
    }
}
