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

use pica_export::{ExportRuntime, RuntimeStatus};
use pica_github::release::UpdateCheck;
use pica_lark::{CancelToken as LarkCancelToken, FeishuMarkdownCli, LarkEnv, LarkTransport as _};
use pica_settings::{
    AUTO_SAVE_DELAY_MAX, AUTO_SAVE_DELAY_MIN, AccentPalette, AiPromptsSettings, AutoSaveMode,
    BlockExportStrategySetting, CustomBlockKindSetting, CustomBlockRuleSetting,
    CustomInlineRuleSetting, FONT_SIZE_DEFAULT, FONT_SIZE_MAX, FONT_SIZE_MIN, FileOpenGesture,
    FileOpenLocation, InlineExportStrategySetting, LEAF_SPACING_MAX, LEAF_SPACING_MIN,
    LETTER_SPACING_MAX, LETTER_SPACING_MIN, LINE_HEIGHT_MAX, LINE_HEIGHT_MIN, Language,
    LaunchBehavior, MAX_LINE_WIDTH_MAX, MAX_LINE_WIDTH_MIN, MarkdownViewMode, PAGE_MARGIN_MAX,
    PAGE_MARGIN_MIN, PARAGRAPH_SPACING_MAX, PARAGRAPH_SPACING_MIN, PromptTemplate, Settings,
    SettingsChange, SettingsError, SettingsNotice, SettingsStore, StylePresetId, StyleSnippet,
    SyntaxStylesSettings, ThemeSetting, TypographySettings, is_valid_color_spec,
};
use pica_workbench::actions::rebindable_actions;
use pica_workbench::keybindings::KeyChord;
use pica_workbench::plugin_host::{PluginHost, PluginSummary};
use pica_workbench::plugin_packs::PackRegistry;
use rune::{
    Cx, El, InputMode, LiveRegion, ScrollSpec, ShortcutError, TextEdit, TextStyle, Waker, col, el,
    icon, row, text, text_input,
};
use rune_kit::{
    Button, ButtonVariant, ControlSize, NumberFieldState, ShortcutRecorderState, glyphs,
};

use crate::async_slot::{TaskSlot, WakerSlot};
use crate::i18n::tr_fmt;
use crate::keybindings::{KeybindingsHost, RebindError, SharedKeybindings, chord_to_rune_shortcut};
use crate::plugins::PluginTransition;
use crate::setting_item::{self, NumericSpec, SettingItemMeta};
use crate::settings_sections::SettingsSection;
use crate::theme::WorkbenchTheme;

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
/// The dark theme segment's stable path key inside `settings-theme-group`, shared with tests.
#[cfg(test)]
pub(crate) const THEME_DARK_KEY: &str = "settings-theme-group/segment2";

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

/// The persisted numeric typography values edited on Settings → Typography.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TypographyField {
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

impl TypographyField {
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

    /// Stable index into [`TypographyForm::numbers`].
    pub(crate) const fn index(self) -> usize {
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
    pub(crate) const fn key(self) -> &'static str {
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
    pub(crate) fn label(self) -> String {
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
    const fn path(self) -> &'static str {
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

    /// Declarative [`NumericSpec`] sourced directly from `pica-settings` constants.
    #[must_use]
    pub(crate) const fn spec(self) -> NumericSpec {
        match self {
            Self::FontSize => {
                NumericSpec::decimal(FONT_SIZE_MIN as f64, FONT_SIZE_MAX as f64, 1.0, 1)
                    .page_step(2.0)
                    .unit("px")
            }
            Self::LineHeight => {
                NumericSpec::decimal(LINE_HEIGHT_MIN as f64, LINE_HEIGHT_MAX as f64, 0.05, 2)
                    .page_step(0.2)
                    .unit("×")
            }
            Self::ParagraphSpacing => NumericSpec::decimal(
                PARAGRAPH_SPACING_MIN as f64,
                PARAGRAPH_SPACING_MAX as f64,
                1.0,
                1,
            )
            .page_step(4.0)
            .unit("px"),
            Self::LeafSpacing => {
                NumericSpec::decimal(LEAF_SPACING_MIN as f64, LEAF_SPACING_MAX as f64, 1.0, 1)
                    .page_step(4.0)
                    .unit("px")
            }
            Self::LetterSpacing => {
                NumericSpec::decimal(LETTER_SPACING_MIN as f64, LETTER_SPACING_MAX as f64, 0.1, 2)
                    .page_step(0.5)
                    .unit("px")
            }
            Self::PageMargin => {
                NumericSpec::integer(PAGE_MARGIN_MIN as f64, PAGE_MARGIN_MAX as f64, 4.0)
                    .page_step(16.0)
                    .unit("px")
            }
            Self::MaxLineWidth => {
                NumericSpec::integer(MAX_LINE_WIDTH_MIN as f64, MAX_LINE_WIDTH_MAX as f64, 20.0)
                    .page_step(80.0)
                    .unit("px")
            }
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

    /// Parses numeric field text; integer fields reject decimal points while range
    /// and finiteness remain validated by `pica-settings`.
    fn parse(self, text: &str) -> Result<f32, String> {
        let trimmed = text.trim();
        if self.spec().is_integer() && (trimmed.contains('.') || trimmed.contains(',')) {
            return Err(format!(
                "{} must be a whole number, got “{trimmed}”",
                self.path()
            ));
        }
        trimmed
            .parse::<f32>()
            .map_err(|_| format!("{} must be a number, got “{trimmed}”", self.path()))
    }
}

/// Typed form state for Settings → Typography numeric and font-family controls.
pub(crate) struct TypographyForm {
    pub font_family: TextEdit,
    pub mono_font_family: TextEdit,
    pub numbers: [NumberFieldState; 7],
}

impl TypographyForm {
    fn from_settings(typography: &TypographySettings) -> Self {
        Self {
            font_family: TextEdit::new(typography.font_family.clone().unwrap_or_default()),
            mono_font_family: TextEdit::new(
                typography.mono_font_family.clone().unwrap_or_default(),
            ),
            numbers: TypographyField::ALL
                .map(|field| number_state_for(field.spec(), f64::from(field.value(typography)))),
        }
    }

    fn sync(&mut self, typography: &TypographySettings) {
        for field in TypographyField::ALL {
            sync_number_state(
                &mut self.numbers[field.index()],
                field.spec(),
                f64::from(field.value(typography)),
            );
        }
        self.font_family = TextEdit::new(typography.font_family.clone().unwrap_or_default());
        self.mono_font_family =
            TextEdit::new(typography.mono_font_family.clone().unwrap_or_default());
    }
}

/// Typed form state for Style Studio color/TOML inputs and the Body Font Size vertical slice.
pub(crate) struct StyleEditorForm {
    pub selected_target: crate::style_customizer::SyntaxStyleTarget,
    pub hex_fg: TextEdit,
    pub hex_bg: TextEdit,
    pub hex_accent: TextEdit,
    pub hex_error: Option<String>,
    pub toml_open: bool,
    pub toml_input: TextEdit,
    pub toml_error: Option<String>,
    pub body_font_size: NumberFieldState,
}

impl StyleEditorForm {
    fn from_settings(settings: &Settings) -> Self {
        let target = crate::style_customizer::SyntaxStyleTarget::default();
        let (fg, bg, accent) = target_hex_strings(target, &settings.styles);
        Self {
            selected_target: target,
            hex_fg: TextEdit::new(fg),
            hex_bg: TextEdit::new(bg),
            hex_accent: TextEdit::new(accent),
            hex_error: None,
            toml_open: false,
            toml_input: TextEdit::default(),
            toml_error: None,
            body_font_size: number_state_for(
                TypographyField::FontSize.spec(),
                f64::from(settings.typography.font_size),
            ),
        }
    }

    fn sync_hex(&mut self, styles: &SyntaxStylesSettings) {
        let (fg, bg, accent) = target_hex_strings(self.selected_target, styles);
        self.hex_fg = TextEdit::new(fg);
        self.hex_bg = TextEdit::new(bg);
        self.hex_accent = TextEdit::new(accent);
        self.hex_error = None;
    }
}

/// Typed form fields for General, Files, and Feishu plugin configuration.
pub(crate) struct CoreSettingsForm {
    pub inbox_directory: TextEdit,
    pub auto_save_delay: NumberFieldState,
    pub feishu_cli_path: TextEdit,
}

impl CoreSettingsForm {
    fn from_settings(settings: &Settings) -> Self {
        Self {
            inbox_directory: TextEdit::new(settings.general.inbox_directory.clone()),
            auto_save_delay: number_state_for(
                AUTO_SAVE_DELAY_SPEC,
                f64::from(settings.files.auto_save_delay_ms),
            ),
            feishu_cli_path: TextEdit::new(settings.feishu.cli_path.clone()),
        }
    }

    fn sync(&mut self, settings: &Settings) {
        self.inbox_directory = TextEdit::new(settings.general.inbox_directory.clone());
        sync_number_state(
            &mut self.auto_save_delay,
            AUTO_SAVE_DELAY_SPEC,
            f64::from(settings.files.auto_save_delay_ms),
        );
        self.feishu_cli_path = TextEdit::new(settings.feishu.cli_path.clone());
    }
}

/// Typed form state for Settings → AI Publish Templates (persists immediately on edit).
pub(crate) struct PromptEditorForm {
    pub selected_id: Option<String>,
    pub id: TextEdit,
    pub name: TextEdit,
    pub description: TextEdit,
    pub output_dir: TextEdit,
    pub filename: TextEdit,
    pub frontmatter: TextEdit,
    pub headings: TextEdit,
    pub body: TextEdit,
    pub error: Option<String>,
}

impl PromptEditorForm {
    fn from_prompts(prompts: &AiPromptsSettings) -> Self {
        let mut form = Self {
            selected_id: prompts.templates.first().map(|t| t.id.clone()),
            id: TextEdit::default(),
            name: TextEdit::default(),
            description: TextEdit::default(),
            output_dir: TextEdit::default(),
            filename: TextEdit::default(),
            frontmatter: TextEdit::default(),
            headings: TextEdit::default(),
            body: TextEdit::default(),
            error: None,
        };
        form.sync(prompts);
        form
    }

    fn sync(&mut self, prompts: &AiPromptsSettings) {
        let current = self
            .selected_id
            .as_deref()
            .and_then(|id| prompts.find(id))
            .or_else(|| prompts.templates.first())
            .cloned();
        self.selected_id = current.as_ref().map(|t| t.id.clone());
        match current {
            Some(t) => {
                self.id = TextEdit::new(t.id);
                self.name = TextEdit::new(t.name);
                self.description = TextEdit::new(t.description);
                self.output_dir = TextEdit::new(t.output_dir_template);
                self.filename = TextEdit::new(t.filename_template);
                self.frontmatter = TextEdit::new(t.required_frontmatter.join(", "));
                self.headings = TextEdit::new(t.required_headings.join(", "));
                self.body = TextEdit::new(t.prompt);
            }
            None => {
                self.id = TextEdit::default();
                self.name = TextEdit::default();
                self.description = TextEdit::default();
                self.output_dir = TextEdit::default();
                self.filename = TextEdit::default();
                self.frontmatter = TextEdit::default();
                self.headings = TextEdit::default();
                self.body = TextEdit::default();
            }
        }
        self.error = None;
    }

    fn to_template(&self) -> PromptTemplate {
        PromptTemplate {
            id: self.id.text.trim().to_owned(),
            name: self.name.text.trim().to_owned(),
            description: self.description.text.trim().to_owned(),
            output_dir_template: self.output_dir.text.trim().to_owned(),
            filename_template: self.filename.text.trim().to_owned(),
            prompt: self.body.text.clone(),
            required_frontmatter: parse_csv_list(&self.frontmatter.text),
            required_headings: parse_csv_list(&self.headings.text),
        }
    }
}

/// Typed form state for Settings → Custom Syntax Rules (kept intact until `#448`).
pub(crate) struct CustomSyntaxForm {
    pub selected_rule: Option<(bool, usize)>,
    pub id: TextEdit,
    pub name: TextEdit,
    pub start: TextEdit,
    pub end: TextEdit,
    pub pattern: TextEdit,
    pub color: TextEdit,
    pub bg: TextEdit,
    pub icon: TextEdit,
    pub fence_type: TextEdit,
    pub border_color: TextEdit,
    pub margin_y: TextEdit,
    pub padding_x: TextEdit,
    pub padding_y: TextEdit,
    pub max_width: TextEdit,
    pub columns: TextEdit,
    pub test_preview: TextEdit,
}

impl CustomSyntaxForm {
    fn from_settings(custom: &pica_settings::CustomSyntaxSettings) -> Self {
        let selected_rule = if !custom.inline.is_empty() {
            Some((true, 0))
        } else if !custom.block.is_empty() {
            Some((false, 0))
        } else {
            None
        };
        let mut form = Self {
            selected_rule,
            id: TextEdit::default(),
            name: TextEdit::default(),
            start: TextEdit::default(),
            end: TextEdit::default(),
            pattern: TextEdit::default(),
            color: TextEdit::default(),
            bg: TextEdit::default(),
            icon: TextEdit::default(),
            fence_type: TextEdit::default(),
            border_color: TextEdit::default(),
            margin_y: TextEdit::default(),
            padding_x: TextEdit::default(),
            padding_y: TextEdit::default(),
            max_width: TextEdit::default(),
            columns: TextEdit::default(),
            test_preview: TextEdit::new(
                "示例正文包含 @@重点标记@@、**粗体**、$a^2 + b^2$ 与 `@@代码内跳过@@`。\n\n:::fold 展开详情\n折叠块中的正文，含 @@子重点@@。\n:::\n\n:::card 信息卡片\n自定义排版块内容。\n:::"
                    .to_owned(),
            ),
        };
        form.sync(custom);
        form
    }

    fn sync(&mut self, custom: &pica_settings::CustomSyntaxSettings) {
        let Some((is_inline, idx)) = self.selected_rule else {
            self.clear_rule_inputs();
            return;
        };
        if is_inline {
            if let Some(r) = custom.inline.get(idx) {
                self.id = TextEdit::new(r.id.clone());
                self.name = TextEdit::new(r.name.clone());
                self.start = TextEdit::new(r.start.clone().unwrap_or_default());
                self.end = TextEdit::new(r.end.clone().unwrap_or_default());
                self.pattern = TextEdit::new(r.pattern.clone().unwrap_or_default());
                self.color = TextEdit::new(r.color.clone().unwrap_or_default());
                self.bg = TextEdit::new(r.background.clone().unwrap_or_default());
                self.icon = TextEdit::new(r.icon_prefix.clone().unwrap_or_default());
            }
        } else if let Some(r) = custom.block.get(idx) {
            self.id = TextEdit::new(r.id.clone());
            self.name = TextEdit::new(r.name.clone());
            self.fence_type = TextEdit::new(r.fence_type.clone());
            self.bg = TextEdit::new(r.background.clone().unwrap_or_default());
            self.border_color = TextEdit::new(r.border_color.clone().unwrap_or_default());
            self.margin_y = TextEdit::new(r.margin_y.map_or_else(String::new, |v| format!("{v}")));
            self.padding_x =
                TextEdit::new(r.padding_x.map_or_else(String::new, |v| format!("{v}")));
            self.padding_y =
                TextEdit::new(r.padding_y.map_or_else(String::new, |v| format!("{v}")));
            self.max_width =
                TextEdit::new(r.max_width.map_or_else(String::new, |v| format!("{v}")));
            self.columns = TextEdit::new(r.columns.map_or_else(String::new, |v| v.to_string()));
        }
    }

    fn clear_rule_inputs(&mut self) {
        self.id = TextEdit::default();
        self.name = TextEdit::default();
        self.start = TextEdit::default();
        self.end = TextEdit::default();
        self.pattern = TextEdit::default();
        self.color = TextEdit::default();
        self.bg = TextEdit::default();
        self.icon = TextEdit::default();
        self.fence_type = TextEdit::default();
        self.border_color = TextEdit::default();
        self.margin_y = TextEdit::default();
        self.padding_x = TextEdit::default();
        self.padding_y = TextEdit::default();
        self.max_width = TextEdit::default();
        self.columns = TextEdit::default();
    }

    fn apply_to(&self, custom: &mut pica_settings::CustomSyntaxSettings) {
        let Some((is_inline, idx)) = self.selected_rule else {
            return;
        };
        let opt_str = |s: &str| {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_owned())
        };
        if is_inline {
            let Some(r) = custom.inline.get_mut(idx) else {
                return;
            };
            r.id = self.id.text.trim().to_owned();
            r.name = self.name.text.trim().to_owned();
            r.start = opt_str(&self.start.text);
            r.end = opt_str(&self.end.text);
            r.pattern = opt_str(&self.pattern.text);
            r.color = opt_str(&self.color.text);
            r.background = opt_str(&self.bg.text);
            r.icon_prefix = (!self.icon.text.is_empty()).then(|| self.icon.text.clone());
        } else {
            let Some(r) = custom.block.get_mut(idx) else {
                return;
            };
            r.id = self.id.text.trim().to_owned();
            r.name = self.name.text.trim().to_owned();
            r.fence_type = self.fence_type.text.trim().to_owned();
            r.background = opt_str(&self.bg.text);
            r.border_color = opt_str(&self.border_color.text);
            r.margin_y = self.margin_y.text.trim().parse::<f32>().ok();
            r.padding_x = self.padding_x.text.trim().parse::<f32>().ok();
            r.padding_y = self.padding_y.text.trim().parse::<f32>().ok();
            r.max_width = self.max_width.text.trim().parse::<f32>().ok();
            r.columns = self.columns.text.trim().parse::<u8>().ok();
        }
    }
}

/// Pending host actions requested by interactive Settings cards and drained by `workbench_host::poll`.
#[derive(Default)]
pub(crate) struct SettingsHostRequests {
    pub stats_refresh: bool,
    pub media_vault_gc: bool,
    pub clean_empty_dirs: bool,
    pub media_collect: Option<pica_workspace::CollectDisposition>,
    pub open_style_sidebar: bool,
}

fn number_state_for(spec: NumericSpec, value: f64) -> NumberFieldState {
    let mut state = NumberFieldState::empty();
    sync_number_state(&mut state, spec, value);
    state
}

fn sync_number_state(state: &mut NumberFieldState, spec: NumericSpec, value: f64) {
    let formatted = spec.format_bound(value);
    state.set_value_formatted(Some(value), formatted);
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

/// Manual GitHub release check state (`pica-github::release`).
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

/// One window's editable settings draft covering all visible Settings sections.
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
    style_form: Box<StyleEditorForm>,
    typography_form: Box<TypographyForm>,
    core_form: Box<CoreSettingsForm>,
    prompt_form: Box<PromptEditorForm>,
    custom_syntax_form: Box<CustomSyntaxForm>,
    search: TextEdit,
    active_section: SettingsSection,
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
    media_collect_keep_originals: bool,
    requests: SettingsHostRequests,
    waker: WakerSlot,
    export_health_task: TaskSlot<RuntimeStatus>,
    update_check_task: TaskSlot<Result<UpdateCheck, String>>,
    feishu_probe_task: TaskSlot<Result<String, String>>,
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
        let style_form = Box::new(StyleEditorForm::from_settings(&committed));
        let typography_form = Box::new(TypographyForm::from_settings(&committed.typography));
        let core_form = Box::new(CoreSettingsForm::from_settings(&committed));
        let prompt_form = Box::new(PromptEditorForm::from_prompts(&committed.ai_prompts));
        let custom_syntax_form =
            Box::new(CustomSyntaxForm::from_settings(&committed.custom_syntax));
        let (recorders, recorders_generation) = {
            let kb = keybindings.borrow();
            (build_recorders(&kb), kb.generation())
        };
        let mut pack_registry = PackRegistry::new();
        if !cfg!(test) {
            let _ = pack_registry.reload(None, None, &committed.plugins);
        }
        let plugin_host = PluginHost::with_builtin_samples(&committed.plugins);
        let waker = WakerSlot::new();
        Self {
            owner: owner.into(),
            session,
            open: false,
            draft: committed,
            style_form,
            typography_form,
            core_form,
            prompt_form,
            custom_syntax_form,
            search: TextEdit::default(),
            active_section: SettingsSection::Appearance,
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
            media_collect_keep_originals: false,
            requests: SettingsHostRequests::default(),
            export_health_task: TaskSlot::with_waker(waker.clone()),
            update_check_task: TaskSlot::with_waker(waker.clone()),
            feishu_probe_task: TaskSlot::with_waker(waker.clone()),
            waker,
            last_plugin_transition: None,
            error: None,
            status: None,
        }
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

    /// Mutable access to pending host actions drained by `workbench_host::poll`.
    pub(crate) fn requests_mut(&mut self) -> &mut SettingsHostRequests {
        &mut self.requests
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
        self.requests.media_collect = Some(disposition);
    }

    /// Installs the Rune waker for background health, update, and Feishu probes.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.waker.install(waker);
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
        if let Some(status) = self.export_health_task.poll() {
            self.export_health = ExportHealthState::Checked(status);
            changed = true;
        }
        if let Some(result) = self.update_check_task.poll() {
            self.update_check = UpdateCheckState::Done(result);
            changed = true;
        }
        if let Some(result) = self.feishu_probe_task.poll() {
            self.feishu_probe_cancel = None;
            self.feishu_probe = FeishuProbeState::Done(result);
            changed = true;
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
        self.requests.open_style_sidebar = true;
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

    /// Currently active concrete Settings section (always visible; never an aggregate page).
    #[cfg(test)]
    #[must_use]
    pub(crate) const fn active_section(&self) -> SettingsSection {
        self.active_section
    }

    /// Switches to a concrete Settings section, falling back to `General` if the
    /// requested section is hidden by plugin visibility gates.
    pub(crate) fn set_active_section(&mut self, section: SettingsSection) {
        self.active_section = if section.is_visible_for(&self.draft.plugins) {
            section
        } else {
            SettingsSection::General
        };
    }

    /// Ensures `active_section` always points to a currently visible concrete section.
    fn ensure_visible_section(&mut self) {
        if !self.active_section.is_visible_for(&self.draft.plugins) {
            self.active_section = SettingsSection::General;
        }
    }

    /// Resolves the single concrete section to display for the active search query.
    ///
    /// Returns `None` only when a non-empty search query matches zero visible sections.
    /// Never flattens multiple sections into an aggregate view.
    #[must_use]
    pub(crate) fn effective_section(&self) -> Option<SettingsSection> {
        let plugins = &self.draft.plugins;
        let query = self.search.text.trim();
        let active = if self.active_section.is_visible_for(plugins) {
            self.active_section
        } else {
            SettingsSection::General
        };
        if query.is_empty() || active.matches_query(query) {
            return Some(active);
        }
        SettingsSection::ALL
            .into_iter()
            .find(|sec| sec.is_visible_for(plugins) && sec.matches_query(query))
    }

    /// Jumps `active_section` directly to the first matching visible section when
    /// a live search query no longer matches the current section.
    pub(crate) fn sync_active_section_for_search(&mut self) {
        if let Some(sec) = self.effective_section() {
            self.active_section = sec;
        }
    }

    /// Read-only access to grouped General / Files / Feishu form fields.
    pub(crate) fn core_form(&self) -> &CoreSettingsForm {
        &self.core_form
    }

    /// Mutable access to grouped General / Files / Feishu form fields.
    pub(crate) fn core_form_mut(&mut self) -> &mut CoreSettingsForm {
        &mut self.core_form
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
                self.status = Some(tr_fmt!(
                    "settings.kb_updated",
                    action => action_id;
                    "Updated shortcut."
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
                self.status = Some(tr_fmt!(
                    "settings.kb_reassigned",
                    action => action_id;
                    "Reassigned shortcut."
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
        self.status = Some(tr_fmt!(
            "settings.kb_cleared",
            action => action_id;
            "Cleared shortcut."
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
        self.status = Some(tr_fmt!(
            "settings.kb_reset_one",
            action => action_id;
            "Reset shortcut."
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
        self.export_health_task
            .spawn("pica-settings-export-health", || {
                ExportRuntime::installed().status()
            });
    }

    /// Release update check state.
    pub(crate) fn update_check(&self) -> &UpdateCheckState {
        &self.update_check
    }

    /// Starts a user-initiated GitHub latest-release check via `pica-github::release`.
    pub(crate) fn start_update_check(&mut self) {
        self.update_check = UpdateCheckState::Checking;
        self.update_check_task
            .spawn("pica-settings-update-check", || {
                pica_github::release::check_latest().map_err(|err| err.to_string())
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
        let cli_path = self.core_form.feishu_cli_path.text.trim().to_owned();
        self.feishu_probe_task
            .spawn("pica-settings-feishu-probe", move || {
                let mut cli = if cli_path.is_empty() {
                    FeishuMarkdownCli::system()
                } else {
                    FeishuMarkdownCli::new(cli_path, LarkEnv::from_process())
                };
                cli.check_version(&cancel)
                    .and_then(|version| {
                        let account = cli.current_account(&cancel)?;
                        Ok(format!("{version} · {}", account.as_str()))
                    })
                    .map_err(|err| err.to_string())
            });
    }

    /// Cancels an in-flight Feishu CLI connection & account probe.
    pub(crate) fn cancel_feishu_probe(&mut self) {
        if let Some(cancel) = self.feishu_probe_cancel.take() {
            cancel.cancel();
        }
        self.feishu_probe_task.cancel();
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

    /// Read-only `NumberFieldState` for one typography numeric field.
    pub(crate) fn number_state(&self, field: TypographyField) -> &NumberFieldState {
        &self.typography_form.numbers[field.index()]
    }

    /// Mutable `NumberFieldState` for one typography numeric field.
    pub(crate) fn number_state_mut(&mut self, field: TypographyField) -> &mut NumberFieldState {
        &mut self.typography_form.numbers[field.index()]
    }

    /// Read-only `NumberFieldState` for the Style Studio Body Font Size vertical slice.
    pub(crate) fn style_body_font_size_state(&self) -> &NumberFieldState {
        &self.style_form.body_font_size
    }

    /// Mutable `NumberFieldState` for the Style Studio Body Font Size vertical slice.
    pub(crate) fn style_body_font_size_state_mut(&mut self) -> &mut NumberFieldState {
        &mut self.style_form.body_font_size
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
        self.core_form.inbox_directory = TextEdit::new(value.clone());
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
        self.style_form.selected_target
    }

    /// Switches the active syntax block/inline target in Settings → Typography.
    pub(crate) fn select_syntax_target(
        &mut self,
        target: crate::style_customizer::SyntaxStyleTarget,
    ) {
        self.style_form.selected_target = target;
        self.style_form.sync_hex(&self.draft.styles);
    }

    /// Mutates the draft's `[styles]` table and previews immediately.
    pub(crate) fn update_styles(&mut self, mutate: impl FnOnce(&mut SyntaxStylesSettings)) -> bool {
        mutate(&mut self.draft.styles);
        let ok = self.preview_draft();
        self.style_form.sync_hex(&self.draft.styles);
        ok
    }

    /// Applies one built-in non-green [`StylePresetId`] to the draft and previews live.
    pub(crate) fn apply_style_preset(&mut self, preset: StylePresetId) -> bool {
        preset.apply_to(&mut self.draft);
        for field in [
            TypographyField::LineHeight,
            TypographyField::ParagraphSpacing,
        ] {
            sync_number_state(
                &mut self.typography_form.numbers[field.index()],
                field.spec(),
                f64::from(field.value(&self.draft.typography)),
            );
        }
        let ok = self.preview_draft();
        self.style_form.sync_hex(&self.draft.styles);
        self.style_form.toml_error = None;
        ok
    }

    /// Custom HEX / semantic color text model for one slot of the selected syntax target.
    pub(crate) fn style_hex_text(
        &self,
        slot: crate::style_customizer::StyleColorSlot,
    ) -> &TextEdit {
        match slot {
            crate::style_customizer::StyleColorSlot::Foreground => &self.style_form.hex_fg,
            crate::style_customizer::StyleColorSlot::Background => &self.style_form.hex_bg,
            crate::style_customizer::StyleColorSlot::Accent => &self.style_form.hex_accent,
        }
    }

    /// Mutable custom HEX / semantic color text model for one slot of the selected syntax target.
    pub(crate) fn style_hex_edit(
        &mut self,
        slot: crate::style_customizer::StyleColorSlot,
    ) -> &mut TextEdit {
        self.style_form.hex_error = None;
        match slot {
            crate::style_customizer::StyleColorSlot::Foreground => &mut self.style_form.hex_fg,
            crate::style_customizer::StyleColorSlot::Background => &mut self.style_form.hex_bg,
            crate::style_customizer::StyleColorSlot::Accent => &mut self.style_form.hex_accent,
        }
    }

    /// Last inline HEX validation error, if any.
    pub(crate) fn style_hex_error(&self) -> Option<&str> {
        self.style_form.hex_error.as_deref()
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
            self.style_form.hex_error = Some(crate::i18n::tr("settings.style_hex_invalid"));
            return false;
        };
        self.style_form.hex_error = None;
        let target = self.style_form.selected_target;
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
        self.style_form.toml_open
    }

    /// Toggles the inline Style TOML import drawer.
    pub(crate) fn toggle_style_toml_drawer(&mut self) {
        self.style_form.toml_open = !self.style_form.toml_open;
        if self.style_form.toml_open && self.style_form.toml_input.text.trim().is_empty() {
            self.style_form.toml_input = TextEdit::new(self.export_style_toml());
        }
        self.style_form.toml_error = None;
    }

    /// Style TOML import box text model.
    pub(crate) fn style_toml_text(&self) -> &TextEdit {
        &self.style_form.toml_input
    }

    /// Mutable Style TOML import box text model.
    pub(crate) fn style_toml_edit(&mut self) -> &mut TextEdit {
        self.style_form.toml_error = None;
        &mut self.style_form.toml_input
    }

    /// Last TOML snippet parse/validation error, if any.
    pub(crate) fn style_toml_error(&self) -> Option<&str> {
        self.style_form.toml_error.as_deref()
    }

    /// Parses and previews the TOML snippet currently in `style_toml_input`.
    pub(crate) fn import_style_toml(&mut self) -> bool {
        match StyleSnippet::from_toml(&self.style_form.toml_input.text) {
            Ok(snippet) => {
                if let Some(accent) = snippet.accent {
                    self.draft.appearance.accent = accent;
                }
                self.draft.styles = snippet.styles;
                let ok = self.preview_draft();
                self.style_form.sync_hex(&self.draft.styles);
                self.style_form.toml_error = None;
                if ok {
                    self.status = Some(crate::i18n::tr("settings.style_imported_toml"));
                }
                ok
            }
            Err(err) => {
                self.style_form.toml_error = Some(err.to_string());
                false
            }
        }
    }

    /// Body proportional font family chrome input.
    pub(crate) fn font_family_text(&self) -> &TextEdit {
        &self.typography_form.font_family
    }

    /// Mutable body proportional font family chrome input.
    pub(crate) fn font_family_edit(&mut self) -> &mut TextEdit {
        &mut self.typography_form.font_family
    }

    /// Monospace code font family chrome input.
    pub(crate) fn mono_font_family_text(&self) -> &TextEdit {
        &self.typography_form.mono_font_family
    }

    /// Mutable monospace code font family chrome input.
    pub(crate) fn mono_font_family_edit(&mut self) -> &mut TextEdit {
        &mut self.typography_form.mono_font_family
    }

    /// Sets a body proportional font family preset (or `None` for system default) and previews live.
    pub(crate) fn set_font_family(&mut self, family: Option<&str>) -> bool {
        self.typography_form.font_family = TextEdit::new(family.unwrap_or("").to_owned());
        self.preview_draft()
    }

    /// Sets a monospace code font family preset (or `None` for system default) and previews live.
    pub(crate) fn set_mono_font_family(&mut self, family: Option<&str>) -> bool {
        self.typography_form.mono_font_family = TextEdit::new(family.unwrap_or("").to_owned());
        self.preview_draft()
    }

    /// Mutates the draft's `[typography]` table and previews immediately.
    pub(crate) fn update_typography(
        &mut self,
        mutate: impl FnOnce(&mut pica_settings::TypographySettings),
    ) -> bool {
        mutate(&mut self.draft.typography);
        self.typography_form.sync(&self.draft.typography);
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
        sync_number_state(
            &mut self.typography_form.numbers[TypographyField::PageMargin.index()],
            TypographyField::PageMargin.spec(),
            f64::from(pm),
        );
        sync_number_state(
            &mut self.typography_form.numbers[TypographyField::MaxLineWidth.index()],
            TypographyField::MaxLineWidth.spec(),
            f64::from(mw),
        );
        let _ = self.preview_draft();
        if commit {
            self.session.borrow_mut().persist_page_geometry(pm, mw);
        }
    }

    /// Resets only the currently selected syntax element back to theme defaults.
    pub(crate) fn reset_selected_syntax_style(&mut self) -> bool {
        let target = self.style_form.selected_target;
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

    /// Read-only access to the grouped AI publish template form fields.
    pub(crate) fn prompt_form(&self) -> &PromptEditorForm {
        &self.prompt_form
    }

    /// Mutable access to the grouped AI publish template form fields.
    pub(crate) fn prompt_form_mut(&mut self) -> &mut PromptEditorForm {
        &mut self.prompt_form
    }

    /// Selects an existing AI publish template by slug and loads its fields into the editor.
    pub(crate) fn select_prompt_template(&mut self, id: &str) {
        if self.draft.ai_prompts.find(id).is_some() {
            self.prompt_form.selected_id = Some(id.to_owned());
            self.prompt_form.sync(&self.draft.ai_prompts);
        }
    }

    /// Creates a new custom AI publish template and saves immediately to `settings.toml`.
    pub(crate) fn create_prompt_template(&mut self) -> bool {
        let mut next = self.draft.ai_prompts.clone();
        let new_id = next.next_unique_id("custom-template");
        next.templates.push(PromptTemplate {
            id: new_id.clone(),
            ..PromptTemplate::default()
        });
        if self.commit_ai_prompts_immediately(next) {
            self.prompt_form.selected_id = Some(new_id);
            self.prompt_form.sync(&self.draft.ai_prompts);
            true
        } else {
            false
        }
    }

    /// Duplicates the currently selected AI publish template and saves immediately to `settings.toml`.
    pub(crate) fn duplicate_selected_prompt_template(&mut self) -> bool {
        let Some(selected) = self.prompt_form.selected_id.clone() else {
            return false;
        };
        let mut next = self.draft.ai_prompts.clone();
        let Some(new_id) = next.duplicate(&selected) else {
            return false;
        };
        if self.commit_ai_prompts_immediately(next) {
            self.prompt_form.selected_id = Some(new_id);
            self.prompt_form.sync(&self.draft.ai_prompts);
            true
        } else {
            false
        }
    }

    /// Deletes the currently selected AI publish template and saves immediately to `settings.toml`.
    pub(crate) fn delete_selected_prompt_template(&mut self) -> bool {
        let Some(selected) = self.prompt_form.selected_id.clone() else {
            return false;
        };
        let mut next = self.draft.ai_prompts.clone();
        if !next.remove(&selected) {
            return false;
        }
        if self.commit_ai_prompts_immediately(next) {
            self.prompt_form.selected_id = self
                .draft
                .ai_prompts
                .templates
                .first()
                .map(|t| t.id.clone());
            self.prompt_form.sync(&self.draft.ai_prompts);
            true
        } else {
            false
        }
    }

    /// Restores the built-in default AI publish templates and saves immediately to `settings.toml`.
    pub(crate) fn reset_default_prompt_templates(&mut self) -> bool {
        if self.commit_ai_prompts_immediately(AiPromptsSettings::default()) {
            self.prompt_form.selected_id = self
                .draft
                .ai_prompts
                .templates
                .first()
                .map(|t| t.id.clone());
            self.prompt_form.sync(&self.draft.ai_prompts);
            true
        } else {
            false
        }
    }

    /// Validates the currently edited template inputs and saves immediately to `settings.toml`.
    pub(crate) fn apply_selected_prompt_edits(&mut self) -> bool {
        let Some(selected) = self.prompt_form.selected_id.clone() else {
            return false;
        };
        let edited = self.prompt_form.to_template();
        let mut next = self.draft.ai_prompts.clone();
        let Some(slot) = next.find_mut(&selected) else {
            return false;
        };
        let new_id = edited.id.clone();
        *slot = edited;
        if self.commit_ai_prompts_immediately(next) {
            self.prompt_form.selected_id = Some(new_id);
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
                self.prompt_form.error = None;
                self.error = None;
                self.status = Some(crate::i18n::tr("settings.ai_prompts_saved"));
                true
            }
            Err(err) => {
                self.prompt_form.error = Some(err.to_string());
                false
            }
        }
    }

    // --- Custom Syntax Rule editor & Conflict Checker (owned by #448) ------

    /// Read-only access to the grouped Custom Syntax form fields.
    pub(crate) fn custom_syntax_form(&self) -> &CustomSyntaxForm {
        &self.custom_syntax_form
    }

    /// Mutable access to the grouped Custom Syntax form fields.
    pub(crate) fn custom_syntax_form_mut(&mut self) -> &mut CustomSyntaxForm {
        &mut self.custom_syntax_form
    }

    /// Runs the built-in Syntax Conflict & Safety Checker over the current draft rules.
    #[must_use]
    pub(crate) fn custom_syntax_check_report(&self) -> pica_markdown::SyntaxCheckReport {
        pica_markdown::check_syntax_rules(&self.draft.custom_syntax)
    }

    /// Selects a custom rule and populates the rule editor fields.
    pub(crate) fn select_custom_rule(&mut self, is_inline: bool, idx: usize) {
        let valid = if is_inline {
            idx < self.draft.custom_syntax.inline.len()
        } else {
            idx < self.draft.custom_syntax.block.len()
        };
        if valid {
            self.custom_syntax_form.selected_rule = Some((is_inline, idx));
            self.custom_syntax_form.sync(&self.draft.custom_syntax);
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
        self.custom_syntax_form.selected_rule = Some((true, idx));
        self.custom_syntax_form.sync(&self.draft.custom_syntax);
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
        self.custom_syntax_form.selected_rule = Some((false, idx));
        self.custom_syntax_form.sync(&self.draft.custom_syntax);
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
        self.custom_syntax_form.selected_rule = if !self.draft.custom_syntax.inline.is_empty() {
            Some((true, 0))
        } else if !self.draft.custom_syntax.block.is_empty() {
            Some((false, 0))
        } else {
            None
        };
        self.custom_syntax_form.sync(&self.draft.custom_syntax);
        let _ = self.preview_draft();
    }

    /// Toggles a boolean styling/layout flag on the selected custom rule.
    pub(crate) fn toggle_selected_custom_flag(&mut self, flag: &str) {
        let Some((is_inline, idx)) = self.custom_syntax_form.selected_rule else {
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
        let Some((is_inline, idx)) = self.custom_syntax_form.selected_rule else {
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
        self.custom_syntax_form
            .apply_to(&mut self.draft.custom_syntax);
        let _ = self.preview_draft();
    }

    /// Toggles an official plugin in the draft and previews it.
    pub(crate) fn set_plugin_enabled(&mut self, id: &str, enabled: bool) -> bool {
        self.draft.plugins.set_enabled(id, enabled);
        self.ensure_visible_section();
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
                self.ensure_visible_section();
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
        self.ensure_visible_section();
        self.refresh_fields();
        self.error = None;
        self.status = None;
    }

    /// Synchronizes this panel's draft and chrome fields with externally reloaded
    /// committed settings without altering session state.
    pub(crate) fn sync_from_session(&mut self) {
        self.draft = self.committed();
        self.ensure_visible_section();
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
        next.general.inbox_directory = self.core_form.inbox_directory.text.trim().to_owned();
        next.appearance = self.draft.appearance;
        next.styles = self.draft.styles.clone();
        next.custom_syntax = self.draft.custom_syntax.clone();
        if !next.custom_syntax.is_empty() {
            let check = pica_markdown::check_syntax_rules(&next.custom_syntax);
            if let Some(first_err) = check.errors().next() {
                return Err(first_err.reason.clone());
            }
        }
        next.editor = self.draft.editor;
        next.files = self.draft.files.clone();
        let delay_raw = self.core_form.auto_save_delay.text().trim();
        next.files.auto_save_delay_ms = delay_raw.parse::<u32>().map_err(|_| {
            format!("files.auto_save_delay_ms must be an integer, got “{delay_raw}”")
        })?;
        next.files.asset_directory = pica_workspace::MANAGED_MEDIA_DIR.to_owned();
        next.git = self.draft.git;
        next.mcp = self.draft.mcp.clone();
        next.feishu.cli_path = self.core_form.feishu_cli_path.text.trim().to_owned();
        next.ai_prompts = self.draft.ai_prompts.clone();
        next.plugins = self.draft.plugins.clone();
        for field in TypographyField::ALL {
            let value = field.parse(self.typography_form.numbers[field.index()].text())?;
            field.set(&mut next.typography, value);
        }
        let sans = self.typography_form.font_family.text.trim();
        next.typography.font_family = (!sans.is_empty()).then(|| sans.to_owned());
        let mono = self.typography_form.mono_font_family.text.trim();
        next.typography.mono_font_family = (!mono.is_empty()).then(|| mono.to_owned());
        Ok(next)
    }

    fn refresh_fields(&mut self) {
        self.typography_form.sync(&self.draft.typography);
        self.style_form.sync_hex(&self.draft.styles);
        self.style_form.toml_error = None;
        sync_number_state(
            &mut self.style_form.body_font_size,
            TypographyField::FontSize.spec(),
            f64::from(self.draft.typography.font_size),
        );
        self.core_form.sync(&self.draft);
        self.prompt_form.sync(&self.draft.ai_prompts);
        self.custom_syntax_form.sync(&self.draft.custom_syntax);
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
    let visible_section = panel.effective_section();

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

    match visible_section {
        Some(SettingsSection::Appearance) => {
            let theme_labels: Vec<String> = THEME_CHOICES
                .iter()
                .map(|(_, key)| crate::i18n::tr(key))
                .collect();
            let theme_selected = THEME_CHOICES
                .iter()
                .position(|(setting, _)| *setting == current_theme);
            let theme_lens = Rc::clone(&lens);
            let theme_item = setting_item::segmented_item(
                SettingItemMeta::new(THEME_GROUP_KEY, crate::i18n::tr("settings.theme"))
                    .description(crate::i18n::tr("settings.theme_description"))
                    .stacked(),
                &theme_labels,
                theme_selected,
                Some(360.0),
                theme,
                move |host: &mut S, idx, _tx| {
                    if let Some((setting, _)) = THEME_CHOICES.get(idx).copied() {
                        theme_lens(host).set_theme(setting);
                    }
                },
            );
            body = body.child(
                card(
                    col()
                        .w_full()
                        .min_w(0.0)
                        .gap(14.0)
                        .child(section_heading(
                            crate::i18n::tr("settings.section_appearance"),
                            theme,
                        ))
                        .child(theme_item)
                        .child(crate::style_customizer::accent_picker_section(
                            panel,
                            theme,
                            Rc::clone(&lens),
                        )),
                )
                .key("settings-card-appearance"),
            );
        }
        Some(SettingsSection::Typography) => {
            let mut numbers = col().w_full().min_w(0.0).gap(12.0);
            for field in TypographyField::ALL {
                let edit_lens = Rc::clone(&lens);
                let change_lens = Rc::clone(&lens);
                let commit_lens = Rc::clone(&lens);
                numbers = numbers.child(setting_item::number_item(
                    SettingItemMeta::new(field.key(), field.label()),
                    panel.number_state(field),
                    None,
                    field.spec(),
                    theme,
                    move |host| edit_lens(host).number_state_mut(field),
                    move |host, value, _tx| {
                        if value.is_some() {
                            change_lens(host).preview_draft();
                        }
                    },
                    move |host, value, _tx| {
                        if value.is_some() {
                            commit_lens(host).preview_draft();
                        }
                    },
                ));
            }
            let sample = col()
                .w_full()
                .min_w(0.0)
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
        Some(SettingsSection::CustomSyntax) => {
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
        Some(SettingsSection::General) => {
            body = body.child(
                card(crate::settings_sections::general_section(
                    panel,
                    theme,
                    Rc::clone(&lens),
                ))
                .key("settings-card-general"),
            );
        }
        Some(SettingsSection::Editor) => {
            body = body.child(
                card(crate::settings_sections::editor_section(
                    panel,
                    theme,
                    Rc::clone(&lens),
                ))
                .key("settings-card-editor"),
            );
        }
        Some(SettingsSection::Files) => {
            body = body.child(
                card(crate::settings_sections::files_section(
                    panel,
                    theme,
                    Rc::clone(&lens),
                ))
                .key("settings-card-files"),
            );
        }
        Some(SettingsSection::Backup) => {
            if let Some(backup) = backup_card {
                body = body.child(backup);
            }
        }
        Some(SettingsSection::Export) => {
            body = body.child(
                card(crate::settings_sections::export_section(
                    panel,
                    theme,
                    Rc::clone(&lens),
                ))
                .key("settings-card-export"),
            );
        }
        Some(SettingsSection::AiPrompts) => {
            body = body.child(
                card(crate::settings_sections::ai_prompts_section(
                    panel,
                    theme,
                    Rc::clone(&lens),
                ))
                .key("settings-card-ai-prompts"),
            );
        }
        Some(SettingsSection::Keybindings) => {
            body = body.child(
                card(crate::settings_sections::keybindings_section(
                    panel,
                    theme,
                    Rc::clone(&lens),
                ))
                .key("settings-card-keybindings"),
            );
        }
        Some(SettingsSection::Plugins) => {
            body = body.child(
                crate::settings_sections::plugins_section(panel, theme, Rc::clone(&lens))
                    .key("settings-card-plugins"),
            );
        }
        Some(SettingsSection::Statistics) => {
            let stats_lens = Rc::clone(&lens);
            let gc_lens = Rc::clone(&lens);
            let toggle_keep_lens = Rc::clone(&lens);
            let collect_lens = Rc::clone(&lens);
            let clean_empty_lens = Rc::clone(&lens);
            body = body.child(crate::usage_stats::statistics_section_view(
                panel.usage_insights(),
                theme,
                move |host| stats_lens(host).requests_mut().stats_refresh = true,
                move |host| gc_lens(host).requests_mut().media_vault_gc = true,
                move |host| toggle_keep_lens(host).toggle_media_collect_keep_originals(),
                move |host| collect_lens(host).request_media_collect(),
                move |host| clean_empty_lens(host).requests_mut().clean_empty_dirs = true,
            ));
        }
        Some(SettingsSection::About) => {
            body = body.child(
                card(crate::settings_sections::about_section(
                    panel,
                    theme,
                    Rc::clone(&lens),
                ))
                .key("settings-card-about"),
            );
        }
        None => {
            body = body.child(
                card(crate::ui_kit::empty_state(
                    "settings-search-empty",
                    crate::i18n::tr("settings.search_no_results"),
                    Some(crate::i18n::tr("settings.search_no_results_hint")),
                    theme,
                ))
                .key("settings-card-empty"),
            );
        }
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
    let search_chg_lens = Rc::clone(&lens);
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
        .on_edit(move |host| search_lens(host).search_edit())
        .on_input_change(move |host, _tx| {
            search_chg_lens(host).sync_active_section_for_search();
        });
    let search_box = row()
        .w(200.0)
        .min_w(140.0)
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
        .preserve_focus_on_press(true)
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
        .min_w(0.0)
        .h_full()
        .fill(theme.canvas)
        .px(24.0)
        .py(20.0)
        .gap(16.0)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(12.0)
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
                        .min_w(0.0)
                        .flex_wrap()
                        .items_center()
                        .gap(10.0)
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

fn section_heading(title: String, theme: WorkbenchTheme) -> El {
    text(title).font(theme.heading_sm).color(theme.ink)
}

fn section(title: String, description: String, theme: WorkbenchTheme) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(section_heading(title, theme))
        .child(
            text(description)
                .font(theme.detail)
                .color(theme.muted)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        )
}

#[cfg(test)]
#[path = "settings_tests.rs"]
mod tests;
