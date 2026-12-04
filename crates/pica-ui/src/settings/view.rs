use std::path::PathBuf;

use gpui::{
    AnyElement, App, AppContext, Context, Entity, EventEmitter, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Subscription, Task,
    Window, div, px,
};
use pica_settings::{
    FONT_SIZE_MAX, FONT_SIZE_MIN, FileOpenGesture, FileOpenLocation, FilesSettings,
    LEAF_SPACING_MAX, LEAF_SPACING_MIN, LETTER_SPACING_MAX, LETTER_SPACING_MIN, LINE_HEIGHT_MAX,
    LINE_HEIGHT_MIN, Language, PARAGRAPH_SPACING_MAX, PARAGRAPH_SPACING_MIN, Settings,
    SettingsError, ThemeSetting, TypographySettings,
};

use super::SettingsManager;
use super::preview::TypographyPreview;
use crate::components::{
    Button, ButtonKind, ListRow, NumberInput, NumberInputEvent, SegmentedControl, Slider,
    SliderEvent, TextInput, TextInputEvent, test_target,
};
use crate::i18n;
use crate::official_plugins::PLUGINS;
use crate::theme::Theme;

mod about;
mod auto_save;
mod export_runtime;
mod feishu;
mod guidance;
mod keybindings;
mod mcp;
mod mcp_credentials;
mod plugins;
mod push_command;
mod states;

use keybindings::KeybindingsState;
use states::guidance_lines;

pub use guidance::{BuildInfo, STATUS_PAGE_URL};
pub use mcp::MCP_GUIDE_URL;

/// What the settings page asks its workbench to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsPanelEvent {
    /// Close the page after cancellation.
    Close,
    /// The current workspace’s saved site destination was cleared.
    SitePublishRecordCleared,
}

/// A navigation destination for preferences or capability information.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsSection {
    /// Language and future launch preferences (`[general]`).
    #[default]
    General,
    /// Theme (`[appearance]`).
    Appearance,
    /// Document text layout (`[typography]`).
    Typography,
    /// Editor behaviour (`[editor]`).
    Editor,
    /// File behaviour (`[files]`).
    Files,
    /// Git behaviour (`[git]`).
    Git,
    /// The bundled document and site export tools.
    Export,
    /// User key bindings for registered commands (`keybindings.toml`).
    Keybindings,
    /// Agent review behaviour (`[agent]`).
    Agent,
    /// MCP transport behaviour (`[mcp]`).
    Mcp,
    /// Official plugin switches and their connection settings (`[plugins]`).
    Plugins,
    /// Product information, not a persisted settings table.
    About,
}

impl SettingsSection {
    const ALL: [Self; 12] = [
        Self::General,
        Self::Appearance,
        Self::Typography,
        Self::Editor,
        Self::Files,
        Self::Git,
        Self::Export,
        Self::Keybindings,
        Self::Agent,
        Self::Mcp,
        Self::Plugins,
        Self::About,
    ];

    fn title(self) -> SharedString {
        i18n::tr(match self {
            Self::General => "settings.section_general",
            Self::Appearance => "settings.section_appearance",
            Self::Typography => "settings.section_typography",
            Self::Editor => "settings.section_editor",
            Self::Files => "settings.section_files",
            Self::Git => "settings.section_git",
            Self::Export => "settings.section_export",
            Self::Keybindings => "keybindings.section_title",
            Self::Agent => "settings.section_agent",
            Self::Mcp => "settings.section_mcp",
            Self::Plugins => "settings.section_plugins",
            Self::About => "settings.section_about",
        })
    }

    fn description(self) -> SharedString {
        i18n::tr(match self {
            Self::General => "settings.section_general_description",
            Self::Appearance => "settings.section_appearance_description",
            Self::Typography => "settings.section_typography_description",
            Self::Editor => "settings.section_editor_description",
            Self::Files => "settings.section_files_description",
            Self::Git => "settings.section_git_description",
            Self::Export => "settings.section_export_description",
            Self::Keybindings => "keybindings.section_description",
            Self::Agent => "settings.section_agent_description",
            Self::Mcp => "settings.section_mcp_description",
            Self::Plugins => "settings.section_plugins_description",
            Self::About => "settings.section_about_description",
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NumericField {
    FontSize,
    LineHeight,
    ParagraphSpacing,
    LeafSpacing,
    LetterSpacing,
}

impl NumericField {
    const ALL: [Self; 5] = [
        Self::FontSize,
        Self::LineHeight,
        Self::ParagraphSpacing,
        Self::LeafSpacing,
        Self::LetterSpacing,
    ];

    fn label(self) -> SharedString {
        i18n::tr(match self {
            Self::FontSize => "settings.body_font_size",
            Self::LineHeight => "settings.line_height",
            Self::ParagraphSpacing => "settings.paragraph_spacing",
            Self::LeafSpacing => "settings.leaf_spacing",
            Self::LetterSpacing => "settings.letter_spacing",
        })
    }

    fn description(self) -> SharedString {
        i18n::tr(match self {
            Self::FontSize => "settings.body_font_size_description",
            Self::LineHeight => "settings.line_height_description",
            Self::ParagraphSpacing => "settings.paragraph_spacing_description",
            Self::LeafSpacing => "settings.leaf_spacing_description",
            Self::LetterSpacing => "settings.letter_spacing_description",
        })
    }

    fn path(self) -> &'static str {
        match self {
            Self::FontSize => "typography.font_size",
            Self::LineHeight => "typography.line_height",
            Self::ParagraphSpacing => "typography.paragraph_spacing",
            Self::LeafSpacing => "typography.leaf_spacing",
            Self::LetterSpacing => "typography.letter_spacing",
        }
    }

    fn range(self) -> (f32, f32, f32, &'static str, &'static str) {
        match self {
            Self::FontSize => (FONT_SIZE_MIN, FONT_SIZE_MAX, 1.0, "px", "settings.range_px"),
            Self::LineHeight => (
                LINE_HEIGHT_MIN,
                LINE_HEIGHT_MAX,
                0.1,
                "×",
                "settings.range_multiplier",
            ),
            Self::ParagraphSpacing => (
                PARAGRAPH_SPACING_MIN,
                PARAGRAPH_SPACING_MAX,
                1.0,
                "px",
                "settings.range_px",
            ),
            Self::LeafSpacing => (
                LEAF_SPACING_MIN,
                LEAF_SPACING_MAX,
                1.0,
                "px",
                "settings.range_px",
            ),
            Self::LetterSpacing => (
                LETTER_SPACING_MIN,
                LETTER_SPACING_MAX,
                0.1,
                "px",
                "settings.range_px",
            ),
        }
    }

    fn get(self, settings: &TypographySettings) -> f32 {
        match self {
            Self::FontSize => settings.font_size,
            Self::LineHeight => settings.line_height,
            Self::ParagraphSpacing => settings.paragraph_spacing,
            Self::LeafSpacing => settings.leaf_spacing,
            Self::LetterSpacing => settings.letter_spacing,
        }
    }

    fn get_mut(self, settings: &mut TypographySettings) -> &mut f32 {
        match self {
            Self::FontSize => &mut settings.font_size,
            Self::LineHeight => &mut settings.line_height,
            Self::ParagraphSpacing => &mut settings.paragraph_spacing,
            Self::LeafSpacing => &mut settings.leaf_spacing,
            Self::LetterSpacing => &mut settings.letter_spacing,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DraftField {
    Language,
    Theme,
    DefaultMarkdownView,
    Typography(NumericField),
    SidebarWidth,
    SidebarCollapsed,
    AssetDirectory,
    FileOpenGesture,
    FileOpenLocation,
    AutoSave,
    AutoSaveDelay,
    PushCommand,
    McpEnabled,
    McpWriteMode,
    McpAgentReview,
    Plugin(&'static str),
    FeishuCliPath,
}

impl DraftField {
    fn matches_committed(self, committed: &Settings, draft: &Settings) -> bool {
        match self {
            Self::Language => draft.general.language == committed.general.language,
            Self::Theme => draft.appearance.theme == committed.appearance.theme,
            Self::DefaultMarkdownView => draft.editor == committed.editor,
            Self::Typography(field) => {
                field.get(&draft.typography) == field.get(&committed.typography)
            }
            Self::SidebarWidth => draft.layout.sidebar_width == committed.layout.sidebar_width,
            Self::SidebarCollapsed => {
                draft.layout.sidebar_collapsed == committed.layout.sidebar_collapsed
            }
            Self::AssetDirectory => draft.files.asset_directory == committed.files.asset_directory,
            Self::FileOpenGesture => draft.files.open_gesture == committed.files.open_gesture,
            Self::FileOpenLocation => draft.files.open_location == committed.files.open_location,
            Self::AutoSave => draft.files.auto_save == committed.files.auto_save,
            Self::AutoSaveDelay => {
                draft.files.auto_save_delay_ms == committed.files.auto_save_delay_ms
            }
            Self::PushCommand => draft.git.push_command == committed.git.push_command,
            Self::McpEnabled => draft.mcp.enabled == committed.mcp.enabled,
            Self::McpWriteMode => draft.mcp.write_mode == committed.mcp.write_mode,
            Self::McpAgentReview => {
                draft.mcp.allow_agent_review == committed.mcp.allow_agent_review
            }
            Self::Plugin(id) => draft.plugins.enabled(id) == committed.plugins.enabled(id),
            Self::FeishuCliPath => draft.feishu.cli_path == committed.feishu.cli_path,
        }
    }
}

/// Three-way merges one field. Returns whether its entity-backed control
/// should be refreshed; dirty and malformed local input is never overwritten.
fn merge_draft_value<T: Clone + PartialEq>(
    field: DraftField,
    base: &T,
    committed: &T,
    local: &mut T,
    malformed_local: bool,
    conflicts: &mut Vec<DraftField>,
) -> bool {
    let dirty = malformed_local || local != base;
    if !dirty {
        let changed = local != committed;
        if changed {
            *local = committed.clone();
        }
        conflicts.retain(|candidate| *candidate != field);
        return changed;
    }
    if local == committed {
        conflicts.retain(|candidate| *candidate != field);
        return !malformed_local;
    }
    if committed != base && !conflicts.contains(&field) {
        conflicts.push(field);
    }
    false
}

struct NumberControl {
    input: Entity<NumberInput>,
    slider: Entity<Slider>,
}

impl NumberControl {
    fn new(field: NumericField, window: &mut Window, cx: &mut Context<SettingsPanel>) -> Self {
        let (min, max, step, _, _) = field.range();
        let value = f64::from(field.get(&TypographySettings::default()));
        let input = cx.new(|cx| {
            NumberInput::new(
                value,
                f64::from(min),
                f64::from(max),
                f64::from(step),
                window,
                cx,
            )
            .aria_label(field.label())
        });
        let slider =
            cx.new(|cx| Slider::new(value as f32, min, max, step, field.label(), window, cx));
        Self { input, slider }
    }

    fn set_value(&self, value: f32, window: &mut Window, cx: &mut App) {
        self.set_input(value, window, cx);
        self.slider.update(cx, |slider, cx| {
            slider.set_value(value, window, cx);
        });
    }

    fn set_input(&self, value: f32, window: &mut Window, cx: &mut App) {
        let display = value.to_string();
        let precise = display.parse::<f64>().unwrap_or(f64::from(value));
        self.input.update(cx, |input, cx| {
            input.set_display_value(precise, display, window, cx);
        });
    }

    fn refresh_label(&self, field: NumericField, cx: &mut App) {
        self.input
            .update(cx, |input, cx| input.set_label(field.label(), cx));
        self.slider.update(cx, |slider, cx| {
            slider.set_label(field.label(), cx);
        });
    }
}

/// One window's editable settings draft. The committed value is shared by the
/// application-wide [`SettingsManager`]; previews never write the settings file.
pub struct SettingsPanel {
    manager: Entity<SettingsManager>,
    /// Latest committed snapshot used to distinguish local and remote edits.
    base: Settings,
    draft: Settings,
    /// Fields changed both here and by another window since the last merge.
    conflicts: Vec<DraftField>,
    section: SettingsSection,
    search: Entity<TextInput>,
    asset_directory: Entity<TextInput>,
    feishu_cli_path: Entity<TextInput>,
    feishu_probe: feishu::Probe,
    export_runtime: export_runtime::RuntimeProbe,
    keybindings: KeybindingsState,
    query: String,
    numbers: [NumberControl; 5],
    preview: Option<TypographyPreview>,
    preview_error: Option<SharedString>,
    error: Option<SharedString>,
    status: Option<SharedString>,
    update: about::UpdateState,
    update_task: Option<Task<()>>,
    /// Canonical workspace used by this window's MCP client configurations.
    mcp_workspace: Option<PathBuf>,
    published_site: Option<crate::shell::site_publish::Publication>,
    /// The packaged CLI resolved beside this desktop executable.
    mcp_cli: Option<PathBuf>,
    /// The desktop workspace whose real Live status this panel reports.
    mcp_model: Option<Entity<crate::model::WorkspaceModel>>,
    _mcp_model_events: Option<Subscription>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SettingsPanelEvent> for SettingsPanel {}

impl SettingsPanel {
    /// Creates a draft from the committed settings and follows saved changes
    /// from other windows without overwriting another window's active draft.
    pub fn new(
        manager: Entity<SettingsManager>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder(i18n::tr("settings.search_placeholder"), window, cx)
                .aria_label(i18n::tr("settings.search"))
        });
        let asset_directory = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder(i18n::tr("settings.asset_directory_placeholder"), window, cx)
                .aria_label(i18n::tr("settings.asset_directory"))
        });
        let feishu_cli_path = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder(i18n::tr("settings.feishu_use_path"), window, cx)
                .aria_label(i18n::tr("settings.feishu_cli_path"))
        });
        let numbers = NumericField::ALL.map(|field| NumberControl::new(field, window, cx));
        let (preview, preview_error) = match TypographyPreview::new(window, cx) {
            Ok(preview) => (Some(preview), None),
            Err(error) => (
                None,
                Some(
                    i18n::text(
                        "settings.preview_unavailable",
                        &[("error".to_owned(), error.clone())],
                        &format!("Cannot create the live preview: {error}"),
                    )
                    .to_string()
                    .into(),
                ),
            ),
        };
        let mut subscriptions = vec![
            cx.subscribe_in(&manager, window, |this, _, event, window, cx| match event {
                super::SettingsEvent::Changed(change) => {
                    let committed = change.current.clone();
                    this.merge_committed(committed.clone(), window, cx);
                    let clean = this.conflicts.is_empty() && this.draft == committed;
                    this.status = clean.then(|| i18n::tr("settings.saved"));
                    if clean {
                        this.error = None;
                    }
                }
                super::SettingsEvent::Adjusted(_, change)
                | super::SettingsEvent::LayoutChanged(change)
                | super::SettingsEvent::McpCredentialsChanged(change) => {
                    // Zoom, theme toggles and layout saves are committed
                    // changes too: merge them without taking dirty fields.
                    this.merge_committed(change.current.clone(), window, cx);
                }
                super::SettingsEvent::Previewed(_) | super::SettingsEvent::PreviewCancelled(_) => {
                    cx.notify()
                }
            }),
            cx.subscribe_in(
                &search,
                window,
                |this, search, event, window, cx| match event {
                    TextInputEvent::Changed => {
                        let query = search.read(cx).value(cx).to_string();
                        this.set_query(query, cx);
                    }
                    TextInputEvent::Submitted { .. } => {}
                    TextInputEvent::Cancelled => this.cancel(window, cx),
                },
            ),
            cx.subscribe_in(
                &asset_directory,
                window,
                |this, field, event, window, cx| match event {
                    TextInputEvent::Changed => {
                        this.draft.files.asset_directory = field.read(cx).value(cx).to_string();
                        this.clear_resolved_conflicts();
                        this.status = None;
                        this.error = None;
                        cx.notify();
                    }
                    TextInputEvent::Submitted { .. } => {
                        this.save(cx);
                    }
                    TextInputEvent::Cancelled => this.cancel(window, cx),
                },
            ),
            cx.subscribe_in(
                &feishu_cli_path,
                window,
                |this, field, event, window, cx| match event {
                    TextInputEvent::Changed => {
                        let path = field.read(cx).value(cx).to_string();
                        if this.draft.feishu.cli_path != path {
                            this.feishu_probe.reset();
                            this.draft.feishu.cli_path = path;
                            this.clear_resolved_conflicts();
                            this.error = None;
                            this.status = None;
                            cx.notify();
                        }
                    }
                    TextInputEvent::Submitted { .. } => {
                        this.save(cx);
                    }
                    TextInputEvent::Cancelled => this.cancel(window, cx),
                },
            ),
        ];
        for (index, field) in NumericField::ALL.into_iter().enumerate() {
            subscriptions.push(cx.subscribe_in(
                &numbers[index].input,
                window,
                move |this, _, event, window, cx| match event {
                    NumberInputEvent::Changed(value) => {
                        this.change_number(field, *value as f32, false, window, cx);
                    }
                    NumberInputEvent::Submitted => {
                        this.save(cx);
                    }
                    NumberInputEvent::Cancelled => this.cancel(window, cx),
                },
            ));
            subscriptions.push(cx.subscribe_in(
                &numbers[index].slider,
                window,
                move |this, _, event, window, cx| match event {
                    SliderEvent::Changed(value) => {
                        this.change_number(field, *value, true, window, cx);
                    }
                },
            ));
        }
        let committed = manager.read(cx).settings().clone();
        let mut panel = Self {
            base: committed.clone(),
            draft: committed,
            conflicts: Vec::new(),
            manager,
            section: SettingsSection::default(),
            search,
            asset_directory,
            feishu_cli_path,
            feishu_probe: feishu::Probe::default(),
            export_runtime: export_runtime::RuntimeProbe::default(),
            keybindings: KeybindingsState::default(),
            query: String::new(),
            numbers,
            preview,
            preview_error,
            error: None,
            status: None,
            update: about::UpdateState::Idle,
            update_task: None,
            mcp_workspace: None,
            published_site: None,
            mcp_cli: mcp::discover_cli(),
            mcp_model: None,
            _mcp_model_events: None,
            _subscriptions: subscriptions,
        };
        let settings = panel.base.clone();
        panel.load(settings, window, cx);
        panel.sync_feishu_path(window, cx);
        panel
    }

    /// Focuses settings search, the first control in keyboard order.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.search.update(cx, |field, cx| field.focus(window, cx));
    }

    /// This window's complete draft, shared by its section components.
    #[must_use]
    pub fn draft(&self) -> &Settings {
        &self.draft
    }

    /// The draft's selected theme.
    #[must_use]
    pub fn draft_theme(&self) -> ThemeSetting {
        self.draft.appearance.theme
    }

    /// The draft's selected interface language.
    #[must_use]
    pub fn draft_language(&self) -> Language {
        self.draft.general.language
    }

    /// The selected navigation section.
    #[must_use]
    pub fn section(&self) -> SettingsSection {
        self.section
    }

    /// The current name/description filter.
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    /// The search field, first in the panel's keyboard order.
    #[must_use]
    pub fn search(&self) -> &Entity<TextInput> {
        &self.search
    }

    /// The workspace-relative directory used for imported images.
    #[must_use]
    pub fn asset_directory(&self) -> &Entity<TextInput> {
        &self.asset_directory
    }

    /// Sections with at least one setting matching the current filter.
    #[must_use]
    pub fn visible_sections(&self) -> Vec<SettingsSection> {
        SettingsSection::ALL
            .into_iter()
            .filter(|section| self.section_matches(*section))
            .collect()
    }

    /// A validation or persistence error; the committed value is unchanged.
    #[must_use]
    pub fn error(&self) -> Option<&str> {
        self.error.as_ref().map(SharedString::as_ref)
    }

    /// A successful-save indication.
    #[must_use]
    pub fn status(&self) -> Option<&str> {
        self.status.as_ref().map(SharedString::as_ref)
    }

    /// Whether another window committed a conflicting change to a dirty field.
    #[must_use]
    pub fn has_conflict(&self) -> bool {
        !self.conflicts.is_empty()
    }

    /// Selects a category without changing this window's draft.
    pub fn select_section(&mut self, section: SettingsSection, cx: &mut Context<Self>) {
        self.keybindings.cancel();
        self.section = section;
        match section {
            SettingsSection::Git => self.refresh_publish_record(cx),
            SettingsSection::Export => self.check_export_runtime(false, cx),
            _ => {}
        }
        cx.notify();
    }

    /// Filters settings by their localized name or description.
    pub fn set_query(&mut self, query: String, cx: &mut Context<Self>) {
        self.query = query;
        let visible = self.visible_sections();
        if !visible.contains(&self.section)
            && let Some(first) = visible.first()
        {
            self.select_section(*first, cx);
        }
        cx.notify();
    }

    /// Selects and previews the draft theme without persisting it.
    pub fn set_theme(&mut self, theme: ThemeSetting, cx: &mut Context<Self>) {
        self.draft.appearance.theme = theme;
        self.preview_draft(cx);
    }

    /// Selects the draft interface language. The locale itself changes on Save.
    pub fn set_language(&mut self, language: Language, cx: &mut Context<Self>) {
        self.draft.general.language = language;
        self.clear_resolved_conflicts();
        self.status = None;
        self.error = None;
        cx.notify();
    }

    /// Resets every draft field to committed settings and releases only this
    /// panel's preview; another window's preview remains applied.
    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = self.manager.read(cx).settings().clone();
        self.load(settings, window, cx);
        let owner = cx.entity_id();
        self.manager.update(cx, |manager, cx| {
            manager.cancel_preview(owner, cx);
        });
    }

    /// Cancels the draft, restores the committed preview and closes the page.
    pub fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reload(window, cx);
        cx.emit(SettingsPanelEvent::Close);
    }

    /// Loads defaults into the draft and previews them without persisting.
    pub fn restore_defaults(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut defaults = Settings::default();
        defaults.mcp.credentials = self.manager.read(cx).settings().mcp.credentials.clone();
        self.replace_draft(defaults, window, cx);
        self.preview_draft(cx);
    }

    /// Restores one typography field to its own default.
    pub fn restore_field(&mut self, field: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(field) = NumericField::ALL.get(field).copied() {
            self.change_number(
                field,
                field.get(&TypographySettings::default()),
                true,
                window,
                cx,
            );
        }
    }

    /// Validates, persists and applies the draft. Invalid visible text blocks
    /// Save rather than silently saving the last valid slider position.
    pub fn save(&mut self, cx: &mut Context<Self>) -> bool {
        for field in NumericField::ALL {
            if let Some(error) = self
                .control(field)
                .input
                .read(cx)
                .error()
                .map(ToString::to_string)
            {
                self.section = SettingsSection::Typography;
                return self.reject(format!("{}: {error}", field.path()), cx);
            }
        }
        match self
            .manager
            .update(cx, |manager, cx| manager.save(self.draft.clone(), cx))
        {
            Ok(change) => {
                self.base = change.current.clone();
                self.draft = change.current;
                self.conflicts.clear();
                self.error = None;
                self.status = Some(i18n::tr("settings.saved"));
                cx.notify();
                true
            }
            Err(error) => {
                self.locate_error(&error);
                self.reject(error.to_string(), cx)
            }
        }
    }

    /// The body-size number input.
    #[must_use]
    pub fn font_size(&self) -> &Entity<NumberInput> {
        &self.numbers[0].input
    }

    /// The line-height number input.
    #[must_use]
    pub fn line_height(&self) -> &Entity<NumberInput> {
        &self.numbers[1].input
    }

    /// The paragraph-spacing number input.
    #[must_use]
    pub fn paragraph_spacing(&self) -> &Entity<NumberInput> {
        &self.numbers[2].input
    }

    /// The intra-block spacing number input.
    #[must_use]
    pub fn leaf_spacing(&self) -> &Entity<NumberInput> {
        &self.numbers[3].input
    }

    /// The per-grapheme tracking number input.
    #[must_use]
    pub fn letter_spacing(&self) -> &Entity<NumberInput> {
        &self.numbers[4].input
    }

    /// The body-size slider.
    #[must_use]
    pub fn font_size_slider(&self) -> &Entity<Slider> {
        &self.numbers[0].slider
    }

    /// The line-height slider.
    #[must_use]
    pub fn line_height_slider(&self) -> &Entity<Slider> {
        &self.numbers[1].slider
    }

    /// The paragraph-spacing slider.
    #[must_use]
    pub fn paragraph_spacing_slider(&self) -> &Entity<Slider> {
        &self.numbers[2].slider
    }

    /// The intra-block spacing slider.
    #[must_use]
    pub fn leaf_spacing_slider(&self) -> &Entity<Slider> {
        &self.numbers[3].slider
    }

    /// The tracking slider.
    #[must_use]
    pub fn letter_spacing_slider(&self) -> &Entity<Slider> {
        &self.numbers[4].slider
    }

    /// The real editor canvas used for the typography sample.
    #[must_use]
    pub fn typography_preview(&self) -> Option<&Entity<crate::EditorView>> {
        self.preview.as_ref().map(|preview| &preview.editor)
    }

    fn control(&self, field: NumericField) -> &NumberControl {
        &self.numbers[NumericField::ALL
            .iter()
            .position(|candidate| *candidate == field)
            .unwrap_or(0)]
    }

    fn change_number(
        &mut self,
        field: NumericField,
        value: f32,
        update_input: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (min, max, _, _, _) = field.range();
        let value = value.clamp(min, max);
        *field.get_mut(&mut self.draft.typography) = value;
        let control = self.control(field);
        if update_input {
            control.set_input(value, window, cx);
        }
        control.slider.update(cx, |slider, cx| {
            slider.set_value(value, window, cx);
        });
        self.preview_draft(cx);
    }

    fn preview_draft(&mut self, cx: &mut Context<Self>) {
        self.clear_resolved_conflicts();
        self.error = None;
        self.status = None;
        let owner = cx.entity_id();
        let result = self.manager.update(cx, |manager, cx| {
            manager.preview(owner, self.draft.clone(), cx)
        });
        if let Err(error) = result {
            self.locate_error(&error);
            self.error = Some(error.to_string().into());
        }
        cx.notify();
    }

    fn locate_error(&mut self, error: &SettingsError) {
        if error
            .field()
            .is_some_and(|field| field.starts_with("typography."))
        {
            self.section = SettingsSection::Typography;
        } else if error
            .field()
            .is_some_and(|field| field.starts_with("files."))
        {
            self.section = SettingsSection::Files;
        } else if error.field().is_some_and(|field| field.starts_with("git.")) {
            self.section = SettingsSection::Git;
        } else if error
            .field()
            .is_some_and(|field| field.starts_with("feishu."))
        {
            self.section = SettingsSection::Plugins;
        }
    }

    fn reject(&mut self, error: String, cx: &mut Context<Self>) -> bool {
        self.error = Some(error.into());
        self.status = None;
        cx.notify();
        false
    }

    fn clear_resolved_conflicts(&mut self) {
        let committed = &self.base;
        let draft = &self.draft;
        self.conflicts
            .retain(|field| !field.matches_committed(committed, draft));
    }

    /// Merges a newly committed snapshot into this window's independent draft.
    /// Clean fields follow the commit; fields edited on both sides stay local
    /// and remain marked until Save, Cancel or an explicit matching edit.
    fn merge_committed(
        &mut self,
        committed: Settings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let malformed =
            NumericField::ALL.map(|field| self.control(field).input.read(cx).error().is_some());
        merge_draft_value(
            DraftField::Language,
            &self.base.general.language,
            &committed.general.language,
            &mut self.draft.general.language,
            false,
            &mut self.conflicts,
        );
        merge_draft_value(
            DraftField::Theme,
            &self.base.appearance.theme,
            &committed.appearance.theme,
            &mut self.draft.appearance.theme,
            false,
            &mut self.conflicts,
        );
        merge_draft_value(
            DraftField::DefaultMarkdownView,
            &self.base.editor.default_markdown_view,
            &committed.editor.default_markdown_view,
            &mut self.draft.editor.default_markdown_view,
            false,
            &mut self.conflicts,
        );
        let base_typography = self.base.typography;
        let committed_typography = committed.typography;
        let mut refresh_numbers = [false; 5];
        for (index, field) in NumericField::ALL.into_iter().enumerate() {
            refresh_numbers[index] = merge_draft_value(
                DraftField::Typography(field),
                &field.get(&base_typography),
                &field.get(&committed_typography),
                field.get_mut(&mut self.draft.typography),
                malformed[index],
                &mut self.conflicts,
            );
        }
        merge_draft_value(
            DraftField::SidebarWidth,
            &self.base.layout.sidebar_width,
            &committed.layout.sidebar_width,
            &mut self.draft.layout.sidebar_width,
            false,
            &mut self.conflicts,
        );
        merge_draft_value(
            DraftField::SidebarCollapsed,
            &self.base.layout.sidebar_collapsed,
            &committed.layout.sidebar_collapsed,
            &mut self.draft.layout.sidebar_collapsed,
            false,
            &mut self.conflicts,
        );
        let refresh_asset = merge_draft_value(
            DraftField::AssetDirectory,
            &self.base.files.asset_directory,
            &committed.files.asset_directory,
            &mut self.draft.files.asset_directory,
            false,
            &mut self.conflicts,
        );
        merge_draft_value(
            DraftField::FileOpenGesture,
            &self.base.files.open_gesture,
            &committed.files.open_gesture,
            &mut self.draft.files.open_gesture,
            false,
            &mut self.conflicts,
        );
        merge_draft_value(
            DraftField::FileOpenLocation,
            &self.base.files.open_location,
            &committed.files.open_location,
            &mut self.draft.files.open_location,
            false,
            &mut self.conflicts,
        );
        merge_draft_value(
            DraftField::AutoSave,
            &self.base.files.auto_save,
            &committed.files.auto_save,
            &mut self.draft.files.auto_save,
            false,
            &mut self.conflicts,
        );
        merge_draft_value(
            DraftField::AutoSaveDelay,
            &self.base.files.auto_save_delay_ms,
            &committed.files.auto_save_delay_ms,
            &mut self.draft.files.auto_save_delay_ms,
            false,
            &mut self.conflicts,
        );
        merge_draft_value(
            DraftField::PushCommand,
            &self.base.git.push_command,
            &committed.git.push_command,
            &mut self.draft.git.push_command,
            false,
            &mut self.conflicts,
        );
        merge_draft_value(
            DraftField::McpEnabled,
            &self.base.mcp.enabled,
            &committed.mcp.enabled,
            &mut self.draft.mcp.enabled,
            false,
            &mut self.conflicts,
        );
        merge_draft_value(
            DraftField::McpWriteMode,
            &self.base.mcp.write_mode,
            &committed.mcp.write_mode,
            &mut self.draft.mcp.write_mode,
            false,
            &mut self.conflicts,
        );
        merge_draft_value(
            DraftField::McpAgentReview,
            &self.base.mcp.allow_agent_review,
            &committed.mcp.allow_agent_review,
            &mut self.draft.mcp.allow_agent_review,
            false,
            &mut self.conflicts,
        );
        let feishu = crate::shell::feishu::PLUGIN.id;
        let feishu_was_enabled = self.draft.plugins.enabled(feishu);
        let mut plugins = committed.plugins.clone();
        for plugin in PLUGINS {
            let id = plugin.id;
            let mut enabled = self.draft.plugins.enabled(id);
            let committed_enabled = committed.plugins.enabled(id);
            merge_draft_value(
                DraftField::Plugin(id),
                &self.base.plugins.enabled(id),
                &committed_enabled,
                &mut enabled,
                false,
                &mut self.conflicts,
            );
            if enabled != committed_enabled {
                plugins.set_enabled(id, enabled);
            }
        }
        self.draft.plugins = plugins;
        if feishu_was_enabled && !self.draft.plugins.enabled(feishu) {
            self.feishu_probe.reset();
        }
        let refresh_feishu = merge_draft_value(
            DraftField::FeishuCliPath,
            &self.base.feishu.cli_path,
            &committed.feishu.cli_path,
            &mut self.draft.feishu.cli_path,
            false,
            &mut self.conflicts,
        );
        self.draft.mcp.credentials = committed.mcp.credentials.clone();
        // Schema and the remaining empty sections have no independent UI draft.
        self.draft.version = committed.version;
        self.draft.agent = committed.agent;
        self.base = committed;

        for (index, field) in NumericField::ALL.into_iter().enumerate() {
            if refresh_numbers[index] {
                self.control(field)
                    .set_value(field.get(&self.draft.typography), window, cx);
            }
        }
        if refresh_asset {
            self.asset_directory.update(cx, |field, cx| {
                field.set_value(self.draft.files.asset_directory.clone(), window, cx);
            });
        }
        if refresh_feishu {
            self.sync_feishu_path(window, cx);
        }
        self.refresh_labels(cx);
        cx.notify();
    }

    /// Replaces only the local draft, retaining the committed merge base.
    fn replace_draft(&mut self, settings: Settings, window: &mut Window, cx: &mut Context<Self>) {
        let refresh_feishu = self.draft.feishu.cli_path != settings.feishu.cli_path;
        self.draft = settings;
        if !self.draft.plugins.enabled(crate::shell::feishu::PLUGIN.id) {
            self.feishu_probe.reset();
        }
        if refresh_feishu {
            self.sync_feishu_path(window, cx);
        }
        for field in NumericField::ALL {
            self.control(field)
                .set_value(field.get(&self.draft.typography), window, cx);
        }
        self.asset_directory.update(cx, |field, cx| {
            field.set_value(self.draft.files.asset_directory.clone(), window, cx);
        });
        self.error = None;
        self.status = None;
        self.refresh_labels(cx);
        cx.notify();
    }

    /// Starts a clean draft from a committed snapshot.
    fn load(&mut self, settings: Settings, window: &mut Window, cx: &mut Context<Self>) {
        self.base = settings.clone();
        self.conflicts.clear();
        self.replace_draft(settings, window, cx);
    }

    fn refresh_labels(&mut self, cx: &mut App) {
        for field in NumericField::ALL {
            self.control(field).refresh_label(field, cx);
        }
        self.search.update(cx, |search, cx| {
            search.set_aria_label(i18n::tr("settings.search"), cx);
        });
        self.asset_directory.update(cx, |field, cx| {
            field.set_aria_label(i18n::tr("settings.asset_directory"), cx);
        });
        self.feishu_cli_path.update(cx, |field, cx| {
            field.set_aria_label(i18n::tr("settings.feishu_cli_path"), cx);
        });
    }

    fn section_matches(&self, section: SettingsSection) -> bool {
        let query = self.query.trim().to_lowercase();
        if query.is_empty() {
            return true;
        }
        let matches = |text: SharedString| text.to_lowercase().contains(&query);
        if self.section_text_matches(section, &query) {
            return true;
        }
        match section {
            SettingsSection::General => {
                matches(i18n::tr("settings.language"))
                    || matches(i18n::tr("settings.language_description"))
            }
            SettingsSection::Appearance => {
                matches(i18n::tr("settings.theme"))
                    || matches(i18n::tr("settings.theme_description"))
            }
            SettingsSection::Typography => NumericField::ALL
                .into_iter()
                .any(|field| matches(field.label()) || matches(field.description())),
            SettingsSection::Files => {
                matches(i18n::tr("settings.asset_directory"))
                    || matches(i18n::tr("settings.asset_directory_description"))
                    || matches(i18n::tr("settings.file_open_gesture"))
                    || matches(i18n::tr("settings.file_open_gesture_description"))
                    || matches(i18n::tr("settings.file_open_location"))
                    || matches(i18n::tr("settings.file_open_new_window"))
                    || self.auto_save_matches(&query)
            }
            SettingsSection::Git => self.push_command_matches(&query),
            SettingsSection::Keybindings => self.keybindings_match(&query),
            SettingsSection::Mcp => self.mcp_matches(&query),
            SettingsSection::Plugins => self.plugins_match(&query),
            SettingsSection::Agent => matches(i18n::tr("settings.agent_skill")),
            SettingsSection::Editor => [
                "settings.default_markdown_view",
                "settings.default_markdown_view_description",
                "settings.markdown_view_live",
                "settings.markdown_view_source",
            ]
            .into_iter()
            .any(|key| matches(i18n::tr(key))),
            SettingsSection::Export | SettingsSection::About => false,
        }
    }

    /// Whether the category's own name, description, status or planned-option
    /// text matches `query` (lower case); such a match lists all its rows.
    fn section_text_matches(&self, section: SettingsSection, query: &str) -> bool {
        [section.title(), section.description()]
            .into_iter()
            .chain(section.guidance_texts())
            .any(|text| text.to_lowercase().contains(query))
    }

    fn number_matches(&self, field: NumericField) -> bool {
        let query = self.query.trim().to_lowercase();
        query.is_empty()
            || self.section_text_matches(SettingsSection::Typography, &query)
            || field.label().to_lowercase().contains(&query)
            || field.description().to_lowercase().contains(&query)
    }
}

fn range_hint(key: &str, min: f32, max: f32, unit: &str) -> SharedString {
    i18n::text(
        key,
        &[
            ("min".to_owned(), min.to_string()),
            ("max".to_owned(), max.to_string()),
        ],
        &format!("{unit}, {min}–{max}"),
    )
}

impl SettingsPanel {
    fn changed_count(&self, cx: &App) -> usize {
        let fields = [
            DraftField::Language,
            DraftField::Theme,
            DraftField::DefaultMarkdownView,
            DraftField::SidebarWidth,
            DraftField::SidebarCollapsed,
            DraftField::AssetDirectory,
            DraftField::FileOpenGesture,
            DraftField::FileOpenLocation,
            DraftField::AutoSave,
            DraftField::AutoSaveDelay,
            DraftField::PushCommand,
            DraftField::McpEnabled,
            DraftField::McpWriteMode,
            DraftField::McpAgentReview,
            DraftField::FeishuCliPath,
        ];
        fields
            .into_iter()
            .chain(PLUGINS.iter().map(|plugin| DraftField::Plugin(plugin.id)))
            .filter(|f| !f.matches_committed(&self.base, &self.draft))
            .count()
            + NumericField::ALL
                .into_iter()
                .filter(|f| {
                    !DraftField::Typography(*f).matches_committed(&self.base, &self.draft)
                        || self.control(*f).input.read(cx).error().is_some()
                })
                .count()
    }

    fn navigation(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = Theme::current(cx).shell;
        div()
            .w(px(shell.sidebar_width / 2.0))
            .flex_none()
            .h_full()
            .p(px(shell.gap))
            .border_r_1()
            .border_color(shell.border)
            .flex()
            .flex_col()
            .gap(px(shell.space_xs / 2.0))
            .children(self.visible_sections().into_iter().map(|section| {
                ListRow::new(
                    SharedString::from(format!("settings-section-{section:?}")),
                    section.title(),
                )
                .active(self.section == section)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.select_section(section, cx);
                }))
            }))
    }

    fn general_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::current(cx);
        let changed = cx.weak_entity();
        choice_row(
            "language",
            i18n::tr("settings.language"),
            i18n::tr("settings.language_description"),
            SegmentedControl::new("settings-language")
                .option(i18n::language_label(Language::System))
                .option(i18n::language_label(Language::English))
                .option(i18n::language_label(Language::SimplifiedChinese))
                .selected(match self.draft.general.language {
                    Language::System => 0,
                    Language::English => 1,
                    Language::SimplifiedChinese => 2,
                })
                .on_change(move |index, _, cx| {
                    let language = match index {
                        1 => Language::English,
                        2 => Language::SimplifiedChinese,
                        _ => Language::System,
                    };
                    let _ = changed.update(cx, |this, cx| this.set_language(language, cx));
                })
                .into_any_element(),
            &theme,
            cx.listener(|this, _, _, cx| {
                this.set_language(Language::default(), cx);
            }),
        )
    }

    fn appearance_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::current(cx);
        let changed = cx.weak_entity();
        choice_row(
            "theme",
            i18n::tr("settings.theme"),
            i18n::tr("settings.theme_description"),
            SegmentedControl::new("settings-theme")
                .option(i18n::tr("settings.light"))
                .option(i18n::tr("settings.dark"))
                .option(i18n::tr("settings.system"))
                .selected(match self.draft.appearance.theme {
                    ThemeSetting::Light => 0,
                    ThemeSetting::Dark => 1,
                    ThemeSetting::System => 2,
                })
                .on_change(move |index, _, cx| {
                    let theme = match index {
                        0 => ThemeSetting::Light,
                        1 => ThemeSetting::Dark,
                        _ => ThemeSetting::System,
                    };
                    let _ = changed.update(cx, |this, cx| this.set_theme(theme, cx));
                })
                .into_any_element(),
            &theme,
            cx.listener(|this, _, _, cx| {
                this.set_theme(ThemeSetting::default(), cx);
            }),
        )
    }

    fn typography_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let shell = Theme::current(cx).shell;
        let mut content = div().flex().flex_col().gap(px(shell.space_md));
        for field in NumericField::ALL {
            if self.number_matches(field) {
                content = content.child(self.number_row(field, cx));
            }
        }
        if self.query.trim().is_empty()
            && let Some(preview) = &self.preview
        {
            content = content.child(
                div()
                    .mt(px(shell.space_sm))
                    .flex()
                    .flex_col()
                    .gap(px(shell.space_xs))
                    .child(
                        div()
                            .text_size(px(shell.ui_font_size_small))
                            .text_color(shell.text_muted)
                            .child(i18n::tr("settings.preview")),
                    )
                    .child(
                        div()
                            .id("settings-typography-preview")
                            .debug_selector(|| "settings-typography-preview".to_owned())
                            .h(px(shell.sidebar_width))
                            .flex_none()
                            .border_1()
                            .border_color(shell.border)
                            .rounded(px(shell.radius_md))
                            .overflow_hidden()
                            .child(preview.editor.clone()),
                    ),
            );
        }
        if self.query.trim().is_empty() && self.preview.is_none() {
            content = content.children(self.preview_error.clone().map(|error| {
                div()
                    .text_size(px(shell.ui_font_size_small))
                    .text_color(shell.danger)
                    .child(error)
            }));
        }
        content.into_any_element()
    }

    fn files_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::current(cx);
        let asset_directory = choice_row(
            "asset-directory",
            i18n::tr("settings.asset_directory"),
            i18n::tr("settings.asset_directory_description"),
            self.asset_directory.clone().into_any_element(),
            &theme,
            cx.listener(|this, _, window, cx| {
                let value = FilesSettings::default().asset_directory;
                this.asset_directory.update(cx, |field, cx| {
                    field.set_text(value, window, cx);
                });
            }),
        );
        div()
            .flex()
            .flex_col()
            .gap(px(theme.shell.space_md))
            .child(self.file_open_gesture_row(&theme, cx))
            .child(self.file_open_location_row(&theme, cx))
            .children(self.auto_save_rows(cx))
            .child(asset_directory)
            .into_any_element()
    }

    fn file_open_location_row(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let changed = cx.weak_entity();
        choice_row(
            "file-open-location",
            i18n::tr("settings.file_open_location"),
            i18n::tr("settings.file_open_location_description"),
            SegmentedControl::new("settings-file-open-location")
                .option(i18n::tr("settings.file_open_current_window"))
                .option(i18n::tr("settings.file_open_new_window"))
                .selected(usize::from(
                    self.draft.files.open_location == FileOpenLocation::NewWindow,
                ))
                .on_change(move |index, _, cx| {
                    let location = if index == 0 {
                        FileOpenLocation::CurrentWindow
                    } else {
                        FileOpenLocation::NewWindow
                    };
                    let _ =
                        changed.update(cx, |this, cx| this.set_file_open_location(location, cx));
                })
                .into_any_element(),
            theme,
            cx.listener(|this, _, _, cx| {
                this.set_file_open_location(FileOpenLocation::default(), cx)
            }),
        )
    }

    fn set_file_open_location(&mut self, location: FileOpenLocation, cx: &mut Context<Self>) {
        self.draft.files.open_location = location;
        self.clear_resolved_conflicts();
        self.status = None;
        self.error = None;
        cx.notify();
    }

    fn file_open_gesture_row(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let changed = cx.weak_entity();
        choice_row(
            "file-open-gesture",
            i18n::tr("settings.file_open_gesture"),
            i18n::tr("settings.file_open_gesture_description"),
            SegmentedControl::new("settings-file-open-gesture")
                .option(i18n::tr("settings.file_click_preview"))
                .option(i18n::tr("settings.file_double_click"))
                .option(i18n::tr("settings.file_single_click"))
                .selected(match self.draft.files.open_gesture {
                    FileOpenGesture::Preview => 0,
                    FileOpenGesture::DoubleClick => 1,
                    FileOpenGesture::SingleClick => 2,
                })
                .on_change(move |index, _, cx| {
                    if let Some(&gesture) = [
                        FileOpenGesture::Preview,
                        FileOpenGesture::DoubleClick,
                        FileOpenGesture::SingleClick,
                    ]
                    .get(index)
                    {
                        let _ =
                            changed.update(cx, |this, cx| this.set_file_open_gesture(gesture, cx));
                    }
                })
                .into_any_element(),
            theme,
            cx.listener(|this, _, _, cx| {
                this.set_file_open_gesture(FileOpenGesture::default(), cx)
            }),
        )
    }

    fn set_file_open_gesture(&mut self, gesture: FileOpenGesture, cx: &mut Context<Self>) {
        self.draft.files.open_gesture = gesture;
        self.clear_resolved_conflicts();
        self.status = None;
        self.error = None;
        cx.notify();
    }

    fn number_row(&self, field: NumericField, cx: &mut Context<Self>) -> AnyElement {
        let shell = Theme::current(cx).shell;
        let (min, max, _, unit, range_key) = field.range();
        let control = self.control(field);
        let index = NumericField::ALL
            .iter()
            .position(|candidate| *candidate == field)
            .unwrap_or(0);
        div()
            .pb(px(shell.space_md))
            .border_b_1()
            .border_color(shell.border)
            .flex()
            .flex_col()
            .gap(px(shell.space_sm))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(shell.space_sm))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .debug_selector(|| format!("settings-label-{}", field.label()))
                            .child(field.label()),
                    )
                    .child(reset_button(
                        SharedString::from(format!("settings-reset-{field:?}")),
                        cx.listener(move |this, _, window, cx| {
                            this.restore_field(index, window, cx);
                        }),
                    )),
            )
            .child(
                div()
                    .text_size(px(shell.ui_font_size_small))
                    .text_color(shell.text_muted)
                    .child(field.description()),
            )
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(shell.space_sm))
                    .child(
                        div()
                            .w(px(shell.field_height * 4.0))
                            .flex_none()
                            .child(control.input.clone()),
                    )
                    .child(div().flex_1().min_w_0().child(control.slider.clone()))
                    .child(
                        div()
                            .w(px(shell.sidebar_width / 4.0))
                            .flex_none()
                            .pt(px(shell.gap))
                            .text_size(px(shell.ui_font_size_small))
                            .text_color(shell.text_muted)
                            .child(range_hint(range_key, min, max, unit)),
                    ),
            )
            .into_any_element()
    }
}

fn choice_row(
    name: &'static str,
    label: SharedString,
    description: SharedString,
    control: AnyElement,
    theme: &Theme,
    reset: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    // The shell tokens are applied by the parent; the control facade owns all
    // component-specific colours and keyboard behaviour.
    div()
        .id(SharedString::from(format!("settings-choice-{name}")))
        .flex()
        .flex_col()
        .gap(px(theme.shell.space_sm))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(label)
                .child(reset_button(
                    SharedString::from(format!("settings-reset-{name}")),
                    reset,
                )),
        )
        .child(
            div()
                .text_size(px(theme.shell.ui_font_size_small))
                .text_color(theme.shell.text_muted)
                .child(description),
        )
        .child(control)
        .into_any_element()
}

fn reset_button(
    id: impl Into<gpui::ElementId>,
    handler: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> Button {
    Button::new(id)
        .label(i18n::tr("settings.reset"))
        .kind(ButtonKind::Ghost)
        .small()
        .on_click(handler)
}

impl Render for SettingsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(cx);
        let shell = theme.shell;
        let notice = self
            .manager
            .read(cx)
            .store()
            .notice()
            .map(|notice| notice.message.clone());
        let section = self.section;
        let no_results = self.visible_sections().is_empty();
        let content = if no_results {
            self.no_results(cx)
        } else {
            match section {
                SettingsSection::General => self.general_section(cx),
                SettingsSection::Appearance => self.appearance_section(cx),
                SettingsSection::Typography => self.typography_section(cx),
                SettingsSection::Files => self.files_section(cx),
                SettingsSection::Git => self.git_section(cx),
                SettingsSection::Export => self.export_section(cx).into_any_element(),
                SettingsSection::Keybindings => self.keybindings_section(cx),
                SettingsSection::About => self.about_section(cx),
                SettingsSection::Editor => self.editor_section(cx),
                SettingsSection::Mcp => self.mcp_section(cx),
                SettingsSection::Plugins => self.plugins_section(cx),
                SettingsSection::Agent => div()
                    .flex()
                    .flex_col()
                    .gap(px(shell.space_md))
                    .child(Self::agent_skill_button())
                    .child(self.planned_section(section, cx))
                    .into_any_element(),
            }
        };
        div()
            .key_context("PicaSettings")
            .on_action(
                cx.listener(|this, _: &crate::keymap::CloseSettings, window, cx| {
                    this.cancel(window, cx)
                }),
            )
            .size_full()
            .bg(shell.chrome_background)
            .text_color(shell.text)
            .text_size(px(shell.ui_font_size))
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .p(px(shell.space_md))
                    .border_b_1()
                    .border_color(shell.border)
                    .flex()
                    .flex_col()
                    .gap(px(shell.space_sm))
                    .child(
                        div()
                            .text_size(px(shell.ui_font_size_title))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(i18n::tr("settings.title")),
                    )
                    .child(self.search.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.navigation(cx))
                    .child(
                        div()
                            .id("settings-content")
                            .debug_selector(|| "settings-content".to_owned())
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .overflow_y_scroll()
                            .p(px(shell.space_lg))
                            .flex()
                            .flex_col()
                            .gap(px(shell.space_md))
                            .children((!no_results).then(|| {
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(shell.space_xs))
                                    .child(
                                        div()
                                            .text_size(px(shell.ui_font_size_title))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .child(section.title()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(shell.ui_font_size_small))
                                            .text_color(shell.text_muted)
                                            .child(section.description()),
                                    )
                                    .children(guidance_lines(section, &shell))
                            }))
                            .children(notice.map(|notice| {
                                div()
                                    .text_size(px(shell.ui_font_size_small))
                                    .text_color(shell.warning)
                                    .child(notice)
                            }))
                            .child(content)
                            .children(self.has_conflict().then(|| {
                                let message = i18n::tr("settings.conflict");
                                let selector = format!("settings-conflict:{message}");
                                test_target(
                                    div()
                                        .id("settings-conflict")
                                        .debug_selector(move || selector)
                                        .text_size(px(shell.ui_font_size_small))
                                        .text_color(shell.warning)
                                        .child(message),
                                )
                            }))
                            .children(self.error.clone().map(|error| {
                                div()
                                    .id("settings-error")
                                    .text_size(px(shell.ui_font_size_small))
                                    .text_color(shell.danger)
                                    .child(error)
                            }))
                            .children(self.status.clone().map(|status| {
                                div()
                                    .id("settings-status")
                                    .text_size(px(shell.ui_font_size_small))
                                    .text_color(shell.success)
                                    .child(status)
                            })),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .p(px(shell.space_md))
                    .border_t_1()
                    .border_color(shell.border)
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(shell.space_sm))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(shell.ui_font_size_small))
                            .text_color(shell.text_muted)
                            .children(Some(self.changed_count(cx)).filter(|count| *count > 0).map(
                                |count| {
                                    i18n::text(
                                        "workbench.unsaved",
                                        &[("count".into(), count.to_string())],
                                        "Unsaved changes",
                                    )
                                },
                            )),
                    )
                    .child(
                        Button::new("settings-cancel")
                            .label(i18n::tr("settings.cancel"))
                            .on_click(cx.listener(|this, _, window, cx| this.cancel(window, cx))),
                    )
                    .child(
                        Button::new("settings-save")
                            .label(i18n::tr("settings.save"))
                            .primary()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.save(cx);
                            })),
                    ),
            )
    }
}
