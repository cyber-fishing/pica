use pica_export::RuntimeStatus;
use pica_settings::{
    AiPromptsSettings, FONT_SIZE_DEFAULT, FONT_SIZE_MAX, FONT_SIZE_MIN, LEAF_SPACING_MAX,
    LEAF_SPACING_MIN, LETTER_SPACING_MAX, LETTER_SPACING_MIN, LINE_HEIGHT_MAX, LINE_HEIGHT_MIN,
    MAX_LINE_WIDTH_MAX, MAX_LINE_WIDTH_MIN, PAGE_MARGIN_MAX, PAGE_MARGIN_MIN,
    PARAGRAPH_SPACING_MAX, PARAGRAPH_SPACING_MIN, PromptTemplate, Settings, ThemeSetting,
    TypographySettings,
};
use rune::{TextEdit, TextStyle};
use rune_kit::NumberFieldState;

use crate::setting_item::NumericSpec;
use crate::theme::WorkbenchTheme;

use super::AUTO_SAVE_DELAY_SPEC;
use super::panel_actions::parse_csv_list;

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

    pub(super) fn value(self, typography: &TypographySettings) -> f32 {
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

    pub(super) fn set(self, typography: &mut TypographySettings, value: f32) {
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
    pub(super) fn parse(self, text: &str) -> Result<f32, String> {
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
    pub(super) fn from_settings(typography: &TypographySettings) -> Self {
        Self {
            font_family: TextEdit::new(typography.font_family.clone().unwrap_or_default()),
            mono_font_family: TextEdit::new(
                typography.mono_font_family.clone().unwrap_or_default(),
            ),
            numbers: TypographyField::ALL
                .map(|field| number_state_for(field.spec(), f64::from(field.value(typography)))),
        }
    }

    pub(super) fn sync(&mut self, typography: &TypographySettings) {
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

/// Typed form fields for General, Files, and Feishu plugin configuration.
pub(crate) struct CoreSettingsForm {
    pub inbox_directory: TextEdit,
    pub auto_save_delay: NumberFieldState,
    pub feishu_cli_path: TextEdit,
    pub spell_dict_input: TextEdit,
}

impl CoreSettingsForm {
    pub(super) fn from_settings(settings: &Settings) -> Self {
        Self {
            inbox_directory: TextEdit::new(settings.general.inbox_directory.clone()),
            auto_save_delay: number_state_for(
                AUTO_SAVE_DELAY_SPEC,
                f64::from(settings.files.auto_save_delay_ms),
            ),
            feishu_cli_path: TextEdit::new(settings.feishu.cli_path.clone()),
            spell_dict_input: TextEdit::default(),
        }
    }

    pub(super) fn sync(&mut self, settings: &Settings) {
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
    pub(super) fn from_prompts(prompts: &AiPromptsSettings) -> Self {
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

    pub(super) fn sync(&mut self, prompts: &AiPromptsSettings) {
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

    pub(super) fn to_template(&self) -> PromptTemplate {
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

/// Quick-action navigation requested from the Settings → Export page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExportQuickAction {
    Document,
    Site,
    Publish,
}

/// Pending host actions requested by interactive Settings cards and drained by `workbench_host::poll`.
#[derive(Default)]
pub(crate) struct SettingsHostRequests {
    pub stats_refresh: bool,
    pub media_vault_gc: bool,
    pub clean_empty_dirs: bool,
    pub media_collect: Option<pica_workspace::CollectDisposition>,
    pub open_syntax_studio: Option<crate::syntax_studio::StudioLaunchTarget>,
    pub export_command: Option<ExportQuickAction>,
    pub spell_dict_add: Option<String>,
    pub spell_dict_remove: Option<String>,
}

pub(super) fn number_state_for(spec: NumericSpec, value: f64) -> NumberFieldState {
    let mut state = NumberFieldState::empty();
    sync_number_state(&mut state, spec, value);
    state
}

pub(super) fn sync_number_state(state: &mut NumberFieldState, spec: NumericSpec, value: f64) {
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
    theme.chrome_scale = chrome_scale;
    let scale_style = |base: TextStyle| {
        let size = base.size * chrome_scale;
        let lh = base.line_px() * chrome_scale;
        TextStyle {
            size,
            ..base.lh(lh)
        }
    };
    theme.title = scale_style(theme.title);
    theme.heading_md = scale_style(theme.heading_md);
    theme.heading_sm = scale_style(theme.heading_sm);
    theme.ui = scale_style(theme.ui);
    theme.ui_strong = scale_style(theme.ui_strong);
    theme.label_sm = scale_style(theme.label_sm);
    theme.detail = scale_style(theme.detail);
    theme.caption = scale_style(theme.caption);
    theme.caption_strong = scale_style(theme.caption_strong);
    theme.micro = scale_style(theme.micro);
    theme.mono_sm = scale_style(theme.mono_sm);
    theme.mono_xs = scale_style(theme.mono_xs);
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

#[cfg(test)]
#[must_use]
pub(crate) fn workbench_theme(settings: &Settings, system_dark: bool) -> WorkbenchTheme {
    workbench_theme_with_override(settings, None, system_dark)
}
