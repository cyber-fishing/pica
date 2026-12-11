use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{
    AccentPalette, AiPromptsSettings, CustomSyntaxSettings, GlossarySettings, SettingsError,
    SyntaxStylesSettings,
};

/// The current on-disk schema version.
pub const SETTINGS_VERSION: u32 = 18;
/// Minimum persisted sidebar width in logical pixels.
pub const SIDEBAR_WIDTH_MIN: f32 = 180.0;
/// Maximum persisted sidebar width in logical pixels.
pub const SIDEBAR_WIDTH_MAX: f32 = 600.0;
/// Default sidebar width in logical pixels.
pub const SIDEBAR_WIDTH_DEFAULT: f32 = 260.0;
/// Minimum body text size in logical pixels.
pub const FONT_SIZE_MIN: f32 = 10.0;
/// Maximum body text size in logical pixels.
pub const FONT_SIZE_MAX: f32 = 32.0;
/// The font size a fresh installation starts with and "Actual Size" returns to.
pub const FONT_SIZE_DEFAULT: f32 = 16.0;
/// Minimum line-height multiplier.
pub const LINE_HEIGHT_MIN: f32 = 1.2;
/// Maximum line-height multiplier.
pub const LINE_HEIGHT_MAX: f32 = 2.2;
/// Minimum paragraph spacing in logical pixels.
pub const PARAGRAPH_SPACING_MIN: f32 = 0.0;
/// Maximum paragraph spacing in logical pixels.
pub const PARAGRAPH_SPACING_MAX: f32 = 32.0;
/// Minimum spacing between leaves of one block in logical pixels.
pub const LEAF_SPACING_MIN: f32 = 0.0;
/// Maximum spacing between leaves of one block in logical pixels.
pub const LEAF_SPACING_MAX: f32 = 32.0;
/// Minimum extra advance between grapheme clusters in logical pixels.
pub const LETTER_SPACING_MIN: f32 = 0.0;
/// Maximum extra advance between grapheme clusters in logical pixels.
pub const LETTER_SPACING_MAX: f32 = 4.0;
/// Minimum horizontal inner page margin in logical pixels.
pub const PAGE_MARGIN_MIN: f32 = 12.0;
/// Maximum horizontal inner page margin in logical pixels.
pub const PAGE_MARGIN_MAX: f32 = 180.0;
/// Default horizontal inner page margin in logical pixels.
pub const PAGE_MARGIN_DEFAULT: f32 = 44.0;
/// Minimum maximum reading column width in logical pixels.
pub const MAX_LINE_WIDTH_MIN: f32 = 480.0;
/// Maximum reading column width in logical pixels (`>= 2000` spans full pane width).
pub const MAX_LINE_WIDTH_MAX: f32 = 2400.0;
/// Default maximum reading column width in logical pixels.
pub const MAX_LINE_WIDTH_DEFAULT: f32 = 880.0;

const fn default_page_margin() -> f32 {
    PAGE_MARGIN_DEFAULT
}

const fn default_max_line_width() -> f32 {
    MAX_LINE_WIDTH_DEFAULT
}

const fn current_version() -> u32 {
    SETTINGS_VERSION
}

/// The complete persisted user settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// The schema version. Missing version zero is migrated to the current one.
    #[serde(default = "current_version")]
    pub version: u32,
    /// Application-wide preferences such as the interface language.
    pub general: GeneralSettings,
    /// Appearance preferences, kept separate from document typography.
    pub appearance: AppearanceSettings,
    /// Text layout settings shared by all editor panes.
    pub typography: TypographySettings,
    /// Per-syntax block and inline style overrides (`[styles.*]`).
    #[serde(skip_serializing_if = "SyntaxStylesSettings::is_empty")]
    pub styles: SyntaxStylesSettings,
    /// User-defined custom Markdown syntax rules (`[custom_syntax]`).
    #[serde(default, skip_serializing_if = "CustomSyntaxSettings::is_empty")]
    pub custom_syntax: CustomSyntaxSettings,
    /// Global workbench layout preferences.
    pub layout: LayoutSettings,
    /// Editor behaviour. New fields are validated by this section alone.
    pub editor: EditorSettings,
    /// File handling behaviour.
    pub files: FilesSettings,
    /// How Pica works with Git repositories.
    pub git: GitSettings,
    /// Built-in MCP server behaviour.
    pub mcp: McpSettings,
    /// Local CLI configuration for the Feishu connection.
    pub feishu: FeishuSettings,
    /// Configurable AI Markdown publish templates and prompt specifications (`[ai_prompts]`).
    #[serde(default, skip_serializing_if = "AiPromptsSettings::is_default")]
    pub ai_prompts: AiPromptsSettings,
    /// Standalone local & global glossary vault preferences (`[glossary]`).
    #[serde(default, skip_serializing_if = "GlossarySettings::is_default")]
    pub glossary: GlossarySettings,
    /// Which official desktop plugins are enabled.
    pub plugins: PluginSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: SETTINGS_VERSION,
            general: GeneralSettings::default(),
            appearance: AppearanceSettings::default(),
            typography: TypographySettings::default(),
            styles: SyntaxStylesSettings::default(),
            custom_syntax: CustomSyntaxSettings::default(),
            layout: LayoutSettings::default(),
            editor: EditorSettings::default(),
            files: FilesSettings::default(),
            git: GitSettings::default(),
            mcp: McpSettings::default(),
            feishu: FeishuSettings::default(),
            ai_prompts: AiPromptsSettings::default(),
            glossary: GlossarySettings::default(),
            plugins: PluginSettings::default(),
        }
    }
}

impl Settings {
    /// Rejects unsupported versions, non-finite numbers and unsafe ranges.
    pub fn validate(&self) -> Result<(), SettingsError> {
        if self.version != SETTINGS_VERSION {
            return Err(SettingsError::UnsupportedVersion(self.version.to_string()));
        }
        self.general.validate()?;
        self.appearance.validate()?;
        self.typography.validate()?;
        self.styles.validate()?;
        self.custom_syntax.validate()?;
        self.layout.validate()?;
        self.editor.validate()?;
        self.files.validate()?;
        self.git.validate()?;
        self.mcp.validate()?;
        self.feishu.validate()?;
        self.ai_prompts.validate()?;
        self.glossary.validate()
    }

    /// Parses, migrates and validates a TOML document without writing anything.
    /// Each table deserializes independently with its own defaults. Versions
    /// zero through three stored `theme` at the root; only that section is
    /// rewritten during the version-four migration.
    pub fn from_toml(input: &str) -> Result<Self, SettingsError> {
        let mut document: toml::Value = toml::from_str(input)?;
        let version = match document.get("version") {
            None => 0,
            Some(toml::Value::Integer(version)) => match u32::try_from(*version) {
                Ok(version) => version,
                Err(_) => {
                    return Err(SettingsError::UnsupportedVersion(version.to_string()));
                }
            },
            Some(_) => {
                return Err(SettingsError::UnsupportedVersion("non-integer".to_owned()));
            }
        };
        if version > SETTINGS_VERSION {
            return Err(SettingsError::UnsupportedVersion(version.to_string()));
        }
        if version < 4
            && let Some(root) = document.as_table_mut()
        {
            let old_theme = root.remove("theme");
            if let Some(theme) = old_theme {
                let appearance = root
                    .entry("appearance")
                    .or_insert_with(|| toml::Value::Table(toml::Table::default()));
                let table =
                    appearance
                        .as_table_mut()
                        .ok_or_else(|| SettingsError::SectionMigration {
                            section: "appearance",
                            reason: "expected a TOML table".to_owned(),
                        })?;
                table.insert("theme".to_owned(), theme);
            }
        }
        if version < 7
            && let Some(root) = document.as_table_mut()
        {
            drop_export_section(root)?;
        }
        let legacy_mcp_enabled = if version < 15 {
            document
                .get_mut("mcp")
                .and_then(toml::Value::as_table_mut)
                .and_then(|mcp| mcp.remove("enabled"))
                .map(|enabled| enabled.try_into::<bool>())
                .transpose()?
        } else {
            None
        };
        let keep_feishu_enabled = version < 8 && document.get("plugins").is_none();
        if let Some(root) = document.as_table_mut() {
            // Tolerate empty legacy `[agent]` table and `[mcp]` `credentials`
            // from older `settings.toml` files without loosening `deny_unknown_fields`
            // for genuinely unknown keys.
            if root
                .get("agent")
                .and_then(toml::Value::as_table)
                .is_some_and(toml::Table::is_empty)
            {
                root.remove("agent");
            }
            if let Some(mcp) = root.get_mut("mcp").and_then(toml::Value::as_table_mut) {
                mcp.remove("credentials");
            }
        }
        let mut settings: Self = document.try_into()?;
        if keep_feishu_enabled {
            settings.plugins.set_enabled("feishu", true);
        }
        if version < 9 {
            for id in ["formatter", "code_highlighting", "mermaid"] {
                settings.plugins.0.entry(id.to_owned()).or_insert(true);
            }
        }
        if version < 10 {
            settings
                .plugins
                .0
                .entry("document_export".to_owned())
                .or_insert(true);
        }
        if version < 11 {
            settings
                .plugins
                .0
                .entry("site_publishing".to_owned())
                .or_insert(true);
        }
        if version < 12 {
            for id in ["math_preview", "table_operations", "markdown_checks"] {
                settings.plugins.0.entry(id.to_owned()).or_insert(true);
            }
        }
        if version < 13 {
            settings
                .plugins
                .0
                .entry("pdf_reader".to_owned())
                .or_insert(true);
        }
        if version < 14 {
            settings
                .plugins
                .0
                .entry("media_preview".to_owned())
                .or_insert(true);
        }
        if version < 15 {
            for id in [
                "note_media",
                "git",
                "github",
                "agent_review",
                "workspace_tools",
            ] {
                settings.plugins.0.entry(id.to_owned()).or_insert(true);
            }
            settings
                .plugins
                .0
                .entry("live_mcp".to_owned())
                .or_insert(legacy_mcp_enabled.unwrap_or(true));
        }
        if version < SETTINGS_VERSION {
            settings.version = SETTINGS_VERSION;
        }
        settings.validate()?;
        Ok(settings)
    }

    /// Validates and serializes the current schema as pretty TOML.
    pub fn to_toml(&self) -> Result<String, SettingsError> {
        self.validate()?;
        Ok(toml::to_string_pretty(self)?)
    }
}

/// Version seven removed `[export]`: Pandoc and Typst ship with Pica and no
/// user path overrides them (issue #200). The old `pandoc_path` is dropped here
/// so it can never reach a process; an `[export]` table left empty goes with it,
/// and any other key stays and is rejected like every unknown field.
fn drop_export_section(root: &mut toml::Table) -> Result<(), SettingsError> {
    let Some(export) = root.get_mut("export") else {
        return Ok(());
    };
    let table = export
        .as_table_mut()
        .ok_or_else(|| SettingsError::SectionMigration {
            section: "export",
            reason: "expected a TOML table".to_owned(),
        })?;
    table.remove("pandoc_path");
    if table.is_empty() {
        root.remove("export");
    }
    Ok(())
}

/// One independently deserialized, defaulted and validated TOML table.
pub trait SettingsSectionModel {
    /// The table's stable on-disk and error-path name.
    const KEY: &'static str;

    /// Rejects invalid values with paths rooted at [`Self::KEY`].
    fn validate(&self) -> Result<(), SettingsError> {
        Ok(())
    }
}

/// What Pica opens when launched without an explicit folder or file argument.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaunchBehavior {
    /// Open the lightweight Workspace Launcher (JetBrains-style workspace picker
    /// with one-click Quick Note).
    #[default]
    Launcher,
    /// Resume the most recently opened Workspace folder (falls back to Launcher
    /// when no recent workspace exists).
    ResumeLast,
    /// Open straight into a distraction-free Quick Note scratchpad in the Inbox.
    QuickNote,
}

const fn default_true() -> bool {
    true
}

/// Application-wide preferences that belong to no other section.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GeneralSettings {
    /// The interface language.
    pub language: Language,
    /// Startup target when launched without explicit file/folder arguments.
    pub launch_behavior: LaunchBehavior,
    /// Optional custom directory for Quick Note Inbox files (empty = platform
    /// default `~/Documents/Pica/Inbox`).
    pub inbox_directory: String,
    /// Whether to show Pica's quick-access icon in the OS menu bar / system tray.
    #[serde(default = "default_true")]
    pub show_tray_icon: bool,
}

impl Default for GeneralSettings {
    fn default() -> Self {
        Self {
            language: Language::default(),
            launch_behavior: LaunchBehavior::default(),
            inbox_directory: String::new(),
            show_tray_icon: true,
        }
    }
}

impl SettingsSectionModel for GeneralSettings {
    const KEY: &'static str = "general";

    fn validate(&self) -> Result<(), SettingsError> {
        let dir = self.inbox_directory.trim();
        if !dir.is_empty()
            && (dir.chars().any(char::is_control) || !std::path::Path::new(dir).is_absolute())
        {
            return Err(SettingsError::InvalidValue {
                field: "general.inbox_directory",
                reason: "must be empty or an absolute directory path",
            });
        }
        Ok(())
    }
}

/// Window and component appearance preferences.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppearanceSettings {
    /// The built-in colour theme, including the system-following choice.
    pub theme: ThemeSetting,
    /// The workbench accent palette (defaults to non-green `Indigo`).
    pub accent: AccentPalette,
}

impl SettingsSectionModel for AppearanceSettings {
    const KEY: &'static str = "appearance";
}

/// Global workbench layout preferences. Editor split ratios are deliberately
/// excluded: they belong to one workspace session and reset when its topology
/// changes.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LayoutSettings {
    /// Width of the expanded sidebar in logical pixels (180–600).
    pub sidebar_width: f32,
    /// Whether the sidebar content is collapsed. The activity bar stays visible.
    pub sidebar_collapsed: bool,
}

impl Default for LayoutSettings {
    fn default() -> Self {
        Self {
            sidebar_width: SIDEBAR_WIDTH_DEFAULT,
            sidebar_collapsed: false,
        }
    }
}

impl SettingsSectionModel for LayoutSettings {
    const KEY: &'static str = "layout";

    fn validate(&self) -> Result<(), SettingsError> {
        let width = self.sidebar_width;
        if !width.is_finite() || !(SIDEBAR_WIDTH_MIN..=SIDEBAR_WIDTH_MAX).contains(&width) {
            return Err(SettingsError::OutOfRange {
                field: "layout.sidebar_width",
                value: width,
                min: SIDEBAR_WIDTH_MIN,
                max: SIDEBAR_WIDTH_MAX,
            });
        }
        Ok(())
    }
}

/// The initial view of a new Markdown editor tab.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarkdownViewMode {
    /// The editable live presentation.
    #[default]
    Live,
    /// The underlying Markdown source.
    Source,
    /// Locked read-only rendered presentation.
    Reading,
}

/// Editor preferences.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EditorSettings {
    /// The view selected when opening a new Markdown tab.
    pub default_markdown_view: MarkdownViewMode,
}

impl SettingsSectionModel for EditorSettings {
    const KEY: &'static str = "editor";
}
/// Shortest accepted auto-save delay, in milliseconds. It is not shorter than
/// the undo coalescing window, so a save never splits a typing run's undo step.
pub const AUTO_SAVE_DELAY_MIN: u32 = 1_000;
/// Longest accepted auto-save delay, in milliseconds.
pub const AUTO_SAVE_DELAY_MAX: u32 = 60_000;
/// The auto-save delay used until the user picks another, in milliseconds.
pub const AUTO_SAVE_DELAY_DEFAULT: u32 = 1_000;

/// When edited documents are written to their files without a save command.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoSaveMode {
    /// Only an explicit save writes a file.
    Off,
    /// A document is saved once it has been idle for the configured delay.
    #[default]
    AfterDelay,
    /// Documents are saved when the window, the tab or the pane loses focus.
    OnFocusChange,
}

/// Pointer gesture that opens files from the file tree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FileOpenGesture {
    /// A single click reuses a preview tab. A double-click keeps the file open.
    #[default]
    Preview,
    /// The first click opens a regular tab.
    SingleClick,
    /// A single click selects. The second click of a double-click opens.
    DoubleClick,
}

/// Where an explicit file-tree open is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FileOpenLocation {
    /// Open or reuse a tab in the current workbench.
    #[default]
    CurrentWindow,
    /// Open a separate workbench window for the file.
    NewWindow,
}

/// File handling and imported-resource behavior.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FilesSettings {
    /// How the file tree opens a file from a pointer click.
    pub open_gesture: FileOpenGesture,
    /// The window used by file-tree opens.
    pub open_location: FileOpenLocation,
    /// Workspace-relative directory used for imported images.
    pub asset_directory: String,
    /// When edited documents are saved without a save command.
    pub auto_save: AutoSaveMode,
    /// How long a document must be idle before [`AutoSaveMode::AfterDelay`]
    /// saves it, in milliseconds (1000–60000).
    pub auto_save_delay_ms: u32,
}

impl Default for FilesSettings {
    fn default() -> Self {
        Self {
            open_gesture: FileOpenGesture::default(),
            open_location: FileOpenLocation::default(),
            asset_directory: ".pica-assets".to_owned(),
            auto_save: AutoSaveMode::default(),
            auto_save_delay_ms: AUTO_SAVE_DELAY_DEFAULT,
        }
    }
}

impl SettingsSectionModel for FilesSettings {
    const KEY: &'static str = "files";

    fn validate(&self) -> Result<(), SettingsError> {
        if !(AUTO_SAVE_DELAY_MIN..=AUTO_SAVE_DELAY_MAX).contains(&self.auto_save_delay_ms) {
            return Err(SettingsError::InvalidValue {
                field: "files.auto_save_delay_ms",
                reason: "auto-save delay must be 1000–60000 milliseconds",
            });
        }
        let directory = &self.asset_directory;
        let invalid = |reason| {
            Err(SettingsError::InvalidValue {
                field: "files.asset_directory",
                reason,
            })
        };
        if directory.is_empty() || directory.len() > 256 {
            return invalid("asset directory must contain 1–256 UTF-8 bytes");
        }
        if directory.starts_with('/')
            || directory.contains('\\')
            || directory.contains('\0')
            || directory.chars().any(char::is_control)
        {
            return invalid(
                "asset directory must be relative and contain no backslashes or control characters",
            );
        }
        if directory
            .split('/')
            .any(|part| part.is_empty() || matches!(part, "." | ".."))
        {
            return invalid("asset directory cannot contain empty, `.` or `..` components");
        }
        Ok(())
    }
}

/// The git command that performs a push.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PushCommand {
    /// `git push`.
    #[default]
    Push,
    /// `git send-pack`, for a machine whose security software stops `git push`.
    /// It reaches SSH, `git://` and local remotes only.
    SendPack,
}

/// How Pica works with Git repositories.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GitSettings {
    /// The git command behind every push Pica makes: the Git panel, publishing
    /// a site and publishing the GitHub docs site.
    pub push_command: PushCommand,
}

impl SettingsSectionModel for GitSettings {
    const KEY: &'static str = "git";
}

/// How a Live-Attached MCP/CLI server handles agent document writes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpWriteMode {
    /// Refuse document writes.
    ReadOnly,
    /// Apply routine text edits directly into live memory for zero-friction
    /// inline Keep/Revert review; destructive renames/exports still confirm first.
    #[default]
    InlineReview,
    /// Keep each write as a pre-commit proposal until a local human accepts it.
    ReviewRequired,
    /// Apply and save each valid write immediately.
    AutoApply,
}

/// User choices keyed by stable plugin ID. The desktop selects the installed
/// plugins; settings can also round-trip choices from other builds.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PluginSettings(BTreeMap<String, bool>);

impl PluginSettings {
    /// An empty set of explicit preferences.
    #[must_use]
    pub const fn new() -> Self {
        Self(BTreeMap::new())
    }

    /// Built-in local backup (`backup_sync`) is enabled by default; other
    /// optional plugins without an explicit preference default to disabled.
    #[must_use]
    pub fn enabled(&self, id: &str) -> bool {
        self.0.get(id).copied().unwrap_or(id == "backup_sync")
    }

    /// Returns the user's explicit preference for `id`, or `None` when not
    /// explicitly configured in `settings.toml`.
    #[must_use]
    pub fn explicit_enabled(&self, id: &str) -> Option<bool> {
        self.0.get(id).copied()
    }

    /// Records a preference without changing any other plugin's choice.
    pub fn set_enabled(&mut self, id: &str, enabled: bool) {
        self.0.insert(id.to_owned(), enabled);
    }

    /// Read-only view of every explicitly stored plugin toggle.
    #[must_use]
    pub fn entries(&self) -> &BTreeMap<String, bool> {
        &self.0
    }
}

/// Feishu connection preferences. Credentials remain with the official CLI.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FeishuSettings {
    /// An absolute executable path, or an empty value to use the system PATH.
    pub cli_path: String,
}

impl SettingsSectionModel for FeishuSettings {
    const KEY: &'static str = "feishu";

    fn validate(&self) -> Result<(), SettingsError> {
        let path = &self.cli_path;
        if path.is_empty()
            || (!path.chars().any(char::is_control) && std::path::Path::new(path).is_absolute())
        {
            Ok(())
        } else {
            Err(SettingsError::InvalidValue {
                field: "feishu.cli_path",
                reason: "use an absolute executable path or leave the field empty",
            })
        }
    }
}

/// Built-in Live MCP behaviour, separate from independent Headless processes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct McpSettings {
    /// The write policy shared by every Live client of the desktop.
    pub write_mode: McpWriteMode,
    /// Whether registered Reviewers may decide proposals in review-required mode.
    pub allow_agent_review: bool,
}

impl SettingsSectionModel for McpSettings {
    const KEY: &'static str = "mcp";
}

/// The interface language. The UI resolves [`Language::System`] against the
/// operating system's preferred languages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Language {
    /// Follow the operating system, falling back to English.
    #[default]
    #[serde(rename = "system")]
    System,
    /// English.
    #[serde(rename = "en")]
    English,
    /// Simplified Chinese.
    #[serde(rename = "zh-CN")]
    SimplifiedChinese,
}

/// A built-in colour theme; the UI maps this to its semantic GPUI tokens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeSetting {
    /// Light colours.
    #[default]
    Light,
    /// Dark colours.
    Dark,
    /// Follow the operating system's current light or dark appearance.
    #[serde(rename = "system")]
    System,
}

/// Maximum byte length of a configured font family name or fallback list.
pub const FONT_FAMILY_MAX_BYTES: usize = 160;

/// Typography settings shared by every editor pane.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TypographySettings {
    /// Body font size in logical pixels (10–32).
    pub font_size: f32,
    /// Line height as a multiple of font size (1.2–2.2).
    pub line_height: f32,
    /// Space after top-level paragraphs/blocks in logical pixels (0–32).
    pub paragraph_spacing: f32,
    /// Space between nonblank leaves of one block in logical pixels (0–32).
    pub leaf_spacing: f32,
    /// Extra advance after each grapheme except the last, in logical pixels
    /// (0–4). This changes shaping, wrapping and hit-testing together.
    pub letter_spacing: f32,
    /// Horizontal inner margin between the editor pane border and text column (12–180).
    #[serde(default = "default_page_margin")]
    pub page_margin: f32,
    /// Maximum reading column width in logical pixels (480–2400).
    #[serde(default = "default_max_line_width")]
    pub max_line_width: f32,
    /// Optional preferred proportional body font family or CSS-style fallback list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
    /// Optional preferred monospace font family or CSS-style fallback list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mono_font_family: Option<String>,
}

impl Default for TypographySettings {
    fn default() -> Self {
        Self {
            font_size: FONT_SIZE_DEFAULT,
            line_height: 1.6,
            paragraph_spacing: 6.0,
            leaf_spacing: 3.0,
            letter_spacing: 0.0,
            page_margin: PAGE_MARGIN_DEFAULT,
            max_line_width: MAX_LINE_WIDTH_DEFAULT,
            font_family: None,
            mono_font_family: None,
        }
    }
}

fn validate_font_family(field: &'static str, family: &Option<String>) -> Result<(), SettingsError> {
    let Some(raw) = family.as_deref() else {
        return Ok(());
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(SettingsError::InvalidValue {
            field,
            reason: "font family must not be blank when set",
        });
    }
    if trimmed.len() > FONT_FAMILY_MAX_BYTES {
        return Err(SettingsError::InvalidValue {
            field,
            reason: "font family must be at most 160 bytes",
        });
    }
    if trimmed.chars().any(char::is_control) {
        return Err(SettingsError::InvalidValue {
            field,
            reason: "font family must not contain control characters",
        });
    }
    Ok(())
}

impl SettingsSectionModel for TypographySettings {
    const KEY: &'static str = "typography";

    /// Rejects non-finite and out-of-range values with their dotted field name.
    fn validate(&self) -> Result<(), SettingsError> {
        for (field, value, min, max) in [
            (
                "typography.font_size",
                self.font_size,
                FONT_SIZE_MIN,
                FONT_SIZE_MAX,
            ),
            (
                "typography.line_height",
                self.line_height,
                LINE_HEIGHT_MIN,
                LINE_HEIGHT_MAX,
            ),
            (
                "typography.paragraph_spacing",
                self.paragraph_spacing,
                PARAGRAPH_SPACING_MIN,
                PARAGRAPH_SPACING_MAX,
            ),
            (
                "typography.leaf_spacing",
                self.leaf_spacing,
                LEAF_SPACING_MIN,
                LEAF_SPACING_MAX,
            ),
            (
                "typography.letter_spacing",
                self.letter_spacing,
                LETTER_SPACING_MIN,
                LETTER_SPACING_MAX,
            ),
            (
                "typography.page_margin",
                self.page_margin,
                PAGE_MARGIN_MIN,
                PAGE_MARGIN_MAX,
            ),
            (
                "typography.max_line_width",
                self.max_line_width,
                MAX_LINE_WIDTH_MIN,
                MAX_LINE_WIDTH_MAX,
            ),
        ] {
            if !value.is_finite() || value < min || value > max {
                return Err(SettingsError::OutOfRange {
                    field,
                    value,
                    min,
                    max,
                });
            }
        }
        validate_font_family("typography.font_family", &self.font_family)?;
        validate_font_family("typography.mono_font_family", &self.mono_font_family)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid_and_round_trip() {
        let settings = Settings::default();
        let encoded = settings.to_toml().expect("serialize");
        let decoded = Settings::from_toml(&encoded).expect("parse");
        assert_eq!(decoded, settings);
        assert_eq!(decoded.version, SETTINGS_VERSION);
        assert_eq!(decoded.files.asset_directory, ".pica-assets");
        assert!(!encoded.contains("[export]"), "{encoded}");
    }

    #[test]
    fn the_feishu_plugin_is_opt_in_on_fresh_installs_and_preserved_on_upgrade() {
        assert!(!Settings::default().plugins.enabled("feishu"));
        let old =
            Settings::from_toml("version = 7\n[feishu]\ncli_path = ''\n").expect("legacy settings");
        assert!(old.plugins.enabled("feishu"));
        let mut off = old;
        off.plugins.set_enabled("feishu", false);
        let saved = off.to_toml().expect("save plugin settings");
        assert_eq!(
            Settings::from_toml(&saved).expect("load plugin settings"),
            off
        );
    }

    #[test]
    fn upgrading_keeps_feishu_choices_and_previously_available_editor_plugins() {
        let defaults = Settings::default().plugins;
        let old =
            Settings::from_toml("version = 8\n[plugins]\nfeishu = false\n").expect("v8 settings");
        assert!(!old.plugins.enabled("feishu"));
        for id in ["formatter", "code_highlighting", "mermaid"] {
            assert!(!defaults.enabled(id));
            assert!(old.plugins.enabled(id));
        }
        let migrated = old.to_toml().expect("save v9 settings");
        assert_eq!(
            Settings::from_toml(&migrated).expect("load v9 settings"),
            old
        );
    }

    #[test]
    fn plugin_settings_preserve_ids_unknown_to_this_build() {
        let config = "version = 9\n[plugins]\n'example.preview' = true\nformatter = false\n";
        let loaded = Settings::from_toml(config).expect("plugin choices");
        assert!(loaded.plugins.enabled("example.preview"));
        assert!(!loaded.plugins.enabled("formatter"));
        let saved = loaded.to_toml().expect("save plugin choices");
        assert_eq!(
            Settings::from_toml(&saved).expect("load saved choices"),
            loaded
        );
    }

    #[test]
    fn document_export_is_opt_in_on_a_fresh_install_and_kept_on_upgrade() {
        assert!(!Settings::default().plugins.enabled("document_export"));
        let original =
            Settings::from_toml("version = 9\n[plugins]\nformatter = false\n").expect("v9 config");
        assert!(original.plugins.enabled("document_export"));
        assert!(!original.plugins.enabled("formatter"));
        let mut disabled = original;
        disabled.plugins.set_enabled("document_export", false);
        let saved = disabled.to_toml().expect("save plugin choice");
        assert_eq!(
            Settings::from_toml(&saved).expect("read plugin choice"),
            disabled
        );
    }

    #[test]
    fn site_publishing_is_opt_in_on_install_and_preserved_on_upgrade() {
        assert!(!Settings::default().plugins.enabled("site_publishing"));
        let upgraded = Settings::from_toml("version = 10\n[plugins]\ndocument_export = false\n")
            .expect("v10 config");
        assert!(upgraded.plugins.enabled("site_publishing"));
        assert!(!upgraded.plugins.enabled("document_export"));
        let explicit = Settings::from_toml("version = 10\n[plugins]\nsite_publishing = false\n")
            .expect("v10 config with explicit choice");
        assert!(!explicit.plugins.enabled("site_publishing"));
    }

    #[test]
    fn editing_tools_are_opt_in_on_install_and_preserved_on_upgrade() {
        let upgraded = Settings::from_toml("version = 11\n[plugins]\nmath_preview = false\n")
            .expect("v11 config");
        for id in ["math_preview", "table_operations", "markdown_checks"] {
            assert!(!Settings::default().plugins.enabled(id));
            assert_eq!(upgraded.plugins.enabled(id), id != "math_preview");
        }
    }

    #[test]
    fn pdf_reader_is_opt_in_on_install_and_preserved_on_upgrade() {
        assert!(!Settings::default().plugins.enabled("pdf_reader"));
        let upgraded = Settings::from_toml("version = 12\n[plugins]\ndocument_export = false\n")
            .expect("v12 settings");
        assert!(upgraded.plugins.enabled("pdf_reader"));
        assert!(!upgraded.plugins.enabled("document_export"));
    }

    #[test]
    fn media_preview_is_opt_in_on_install_and_preserved_on_upgrade() {
        assert!(!Settings::default().plugins.enabled("media_preview"));
        let upgraded = Settings::from_toml("version = 13\n[plugins]\npdf_reader = false\n")
            .expect("v13 settings");
        assert!(upgraded.plugins.enabled("media_preview"));
        assert!(!upgraded.plugins.enabled("pdf_reader"));
    }

    #[test]
    fn pushes_use_git_push_until_the_user_picks_send_pack() {
        assert_eq!(Settings::default().git, GitSettings::default());
        assert_eq!(GitSettings::default().push_command, PushCommand::Push);

        // A file written before the section existed keeps loading and gets the
        // default for it.
        let old =
            Settings::from_toml("version = 7\n[files]\nauto_save = 'off'\n").expect("old file");
        assert_eq!(old.git, GitSettings::default());
        assert_eq!(old.files.auto_save, AutoSaveMode::Off);

        let chosen = Settings::from_toml("[git]\npush_command = 'send-pack'\n").expect("send-pack");
        assert_eq!(chosen.git.push_command, PushCommand::SendPack);
        let encoded = chosen.to_toml().expect("serialize");
        assert!(
            encoded.contains("[git]\npush_command = \"send-pack\""),
            "{encoded}"
        );
        assert_eq!(Settings::from_toml(&encoded).expect("parse"), chosen);

        let written = Settings::from_toml("[git]\npush_command = 'push'\n").expect("push");
        assert_eq!(written.git.push_command, PushCommand::Push);
    }

    #[test]
    fn unknown_push_commands_and_git_fields_are_corrupt() {
        for input in [
            "[git]\npush_command = 'sendpack'\n",
            "[git]\npush_command = 'SendPack'\n",
            "[git]\npush_command = 'fetch'\n",
            "[git]\npush_command = 1\n",
            "[git]\nunknown = true\n",
        ] {
            assert!(
                matches!(Settings::from_toml(input), Err(SettingsError::Corrupt(_))),
                "{input}"
            );
        }
    }

    #[test]
    fn asset_directories_are_workspace_relative_and_validated() {
        let settings = Settings::from_toml("[files]\nasset_directory = '资源 files'\n")
            .expect("valid directory");
        assert_eq!(settings.files.asset_directory, "资源 files");
        for directory in ["", "/tmp", "../outside", "a//b", "a\\b", "."] {
            let mut settings = Settings::default();
            settings.files.asset_directory = directory.to_owned();
            assert!(
                matches!(
                    settings.validate(),
                    Err(SettingsError::InvalidValue {
                        field: "files.asset_directory",
                        ..
                    })
                ),
                "{directory}"
            );
        }
    }

    #[test]
    fn the_old_pandoc_path_is_dropped_and_everything_else_survives() {
        let old = Settings::from_toml(
            "version = 6\n[general]\nlanguage = 'zh-CN'\n[typography]\nfont_size = 18.0\n\
             [layout]\nsidebar_width = 300.0\n[export]\npandoc_path = '/home/用户/.local/bin/pandoc'\n",
        )
        .expect("v6 with a Pandoc path stays readable");
        assert_eq!(old.version, SETTINGS_VERSION);
        assert_eq!(old.general.language, Language::SimplifiedChinese);
        assert_eq!(old.typography.font_size, 18.0);
        assert_eq!(old.layout.sidebar_width, 300.0);
        let encoded = old.to_toml().expect("serialize");
        assert!(!encoded.contains("pandoc"), "{encoded}");
        assert!(!encoded.lines().any(|line| line == "[export]"), "{encoded}");
        assert_eq!(Settings::from_toml(&encoded).expect("reload"), old);

        // An empty path and a missing table migrate the same way.
        let mut migrated_defaults = Settings::default();
        for id in [
            "feishu",
            "formatter",
            "code_highlighting",
            "mermaid",
            "document_export",
            "site_publishing",
            "math_preview",
            "table_operations",
            "markdown_checks",
            "pdf_reader",
            "media_preview",
            "note_media",
            "git",
            "github",
            "agent_review",
            "workspace_tools",
            "live_mcp",
        ] {
            migrated_defaults.plugins.set_enabled(id, true);
        }
        for input in [
            "version = 6\n[export]\npandoc_path = ''\n",
            "version = 6\n[export]\n",
            "version = 5\n[files]\n",
        ] {
            let settings = Settings::from_toml(input).expect(input);
            assert_eq!(settings, migrated_defaults, "{input}");
        }
    }

    #[test]
    fn unknown_export_keys_and_a_current_export_table_are_still_corrupt() {
        for input in [
            "version = 6\n[export]\npandoc_path = '/x'\npdf_engine = 'typst'\n",
            "version = 6\n[export]\nextra = 1\n",
            "version = 6\nexport = 3\n",
            "version = 7\n[export]\npandoc_path = '/x'\n",
            "version = 8\n[export]\npandoc_path = '/x'\n",
        ] {
            assert!(Settings::from_toml(input).is_err(), "{input}");
        }
    }

    #[test]
    fn auto_save_is_on_after_a_second_by_default() {
        let files = FilesSettings::default();
        assert_eq!(files.auto_save, AutoSaveMode::AfterDelay);
        assert_eq!(files.auto_save_delay_ms, 1_000);
    }

    #[test]
    fn auto_save_round_trips_and_old_files_keep_loading() {
        for (name, mode) in [
            ("off", AutoSaveMode::Off),
            ("after_delay", AutoSaveMode::AfterDelay),
            ("on_focus_change", AutoSaveMode::OnFocusChange),
        ] {
            let source = format!("[files]\nauto_save = '{name}'\nauto_save_delay_ms = 2500\n");
            let settings = Settings::from_toml(&source).expect(name);
            assert_eq!(settings.files.auto_save, mode);
            assert_eq!(settings.files.auto_save_delay_ms, 2500);
            let again = Settings::from_toml(&settings.to_toml().expect("serialize")).expect(name);
            assert_eq!(again, settings);
        }
        let old = Settings::from_toml("[files]\nasset_directory = '图 1'\n").expect("old file");
        assert_eq!(old.files.asset_directory, "图 1");
        assert_eq!(old.files.auto_save, AutoSaveMode::AfterDelay);
        assert_eq!(old.files.auto_save_delay_ms, 1_000);
    }

    #[test]
    fn the_auto_save_delay_is_validated() {
        for delay in [0, 200, 999, 60_001, u32::MAX] {
            let mut settings = Settings::default();
            settings.files.auto_save_delay_ms = delay;
            assert!(
                matches!(
                    settings.validate(),
                    Err(SettingsError::InvalidValue {
                        field: "files.auto_save_delay_ms",
                        ..
                    })
                ),
                "{delay}"
            );
        }
        for delay in [1_000, 1_001, 60_000] {
            let mut settings = Settings::default();
            settings.files.auto_save_delay_ms = delay;
            assert!(settings.validate().is_ok(), "{delay}");
        }
        assert!(Settings::from_toml("[files]\nauto_save = 'sometimes'\n").is_err());
    }

    #[test]
    fn an_unversioned_document_migrates_and_fills_new_defaults() {
        let settings = Settings::from_toml("theme = 'dark'\n[typography]\nfont_size = 18.0\n")
            .expect("migrate");
        assert_eq!(settings.version, SETTINGS_VERSION);
        assert_eq!(settings.appearance.theme, ThemeSetting::Dark);
        assert_eq!(settings.typography.font_size, 18.0);
        assert_eq!(settings.typography.line_height, 1.6);
        assert_eq!(settings.typography.paragraph_spacing, 6.0);
        assert_eq!(settings.typography.leaf_spacing, 3.0);
        assert_eq!(settings.typography.letter_spacing, 0.0);
    }

    #[test]
    fn version_one_migrates_without_losing_existing_typography() {
        let settings = Settings::from_toml(
            "version = 1\ntheme = 'dark'\n[typography]\nfont_size = 21.0\nline_height = 1.7\nparagraph_spacing = 9.0\n",
        )
        .expect("migrate v1");
        assert_eq!(settings.version, SETTINGS_VERSION);
        assert_eq!(settings.typography.font_size, 21.0);
        assert_eq!(settings.typography.line_height, 1.7);
        assert_eq!(settings.typography.paragraph_spacing, 9.0);
        assert_eq!(settings.typography.leaf_spacing, 3.0);
        assert_eq!(settings.typography.letter_spacing, 0.0);
    }

    #[test]
    fn version_two_migrates_to_the_system_language() {
        let settings = Settings::from_toml(
            "version = 2\ntheme = 'dark'\n[typography]\nfont_size = 18.0\nletter_spacing = 1.0\n",
        )
        .expect("migrate v2");
        assert_eq!(settings.version, SETTINGS_VERSION);
        assert_eq!(settings.general.language, Language::System);
        assert_eq!(settings.appearance.theme, ThemeSetting::Dark);
        assert_eq!(settings.typography.font_size, 18.0);
        assert_eq!(settings.typography.letter_spacing, 1.0);
    }

    #[test]
    fn every_section_has_independent_defaults_and_its_own_toml_table() {
        let decoded =
            Settings::from_toml("version = 4\n[typography]\nfont_size = 18.0\n[editor]\n[files]\n")
                .expect("missing sections default independently");
        assert_eq!(decoded.general, GeneralSettings::default());
        assert_eq!(decoded.appearance, AppearanceSettings::default());
        assert_eq!(decoded.layout, LayoutSettings::default());
        assert_eq!(decoded.git, GitSettings::default());
        assert_eq!(decoded.mcp, McpSettings::default());
        assert_eq!(decoded.typography.font_size, 18.0);

        let encoded = decoded.to_toml().expect("serialize");
        for section in [
            "general",
            "appearance",
            "typography",
            "layout",
            "editor",
            "files",
            "git",
            "mcp",
        ] {
            assert!(encoded.contains(&format!("[{section}]")), "{encoded}");
        }
    }

    #[test]
    fn legacy_agent_and_mcp_credentials_sections_still_parse_cleanly() {
        let legacy = r#"
version = 18

[agent]

[mcp]
write_mode = "auto_apply"
allow_agent_review = true
credentials = []
"#;
        let decoded = Settings::from_toml(legacy).expect("legacy credentials array");
        assert_eq!(decoded.mcp.write_mode, McpWriteMode::AutoApply);
        assert!(decoded.mcp.allow_agent_review);

        let legacy_table = r#"
version = 18

[mcp]
write_mode = "read_only"

[[mcp.credentials]]
principal = "0123456789abcdef0123456789abcdef"
role = "author"
credential_id = "0123456789abcdef0123456789abcdef"
digest = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
"#;
        let decoded = Settings::from_toml(legacy_table).expect("legacy [[mcp.credentials]]");
        assert_eq!(decoded.mcp.write_mode, McpWriteMode::ReadOnly);

        let legacy_subtable = r#"
version = 18

[mcp.credentials]
legacy = true
"#;
        let decoded = Settings::from_toml(legacy_subtable).expect("legacy [mcp.credentials]");
        assert_eq!(decoded.mcp, McpSettings::default());
    }

    #[test]
    fn desktop_plugin_migration_preserves_mcp_choice_and_existing_plugin_overrides() {
        let settings = Settings::from_toml(
            "version = 14\n[mcp]\nenabled = false\nwrite_mode = 'auto_apply'\n[plugins]\ngit = false\n",
        )
        .expect("upgrade the previous desktop settings");
        assert!(!settings.plugins.enabled("live_mcp"));
        assert!(!settings.plugins.enabled("git"));
        assert_eq!(settings.mcp.write_mode, McpWriteMode::AutoApply);
        for id in ["note_media", "github", "agent_review", "workspace_tools"] {
            assert!(settings.plugins.enabled(id));
            assert!(!Settings::default().plugins.enabled(id));
        }
        let serialized = settings.to_toml().expect("save migrated settings");
        assert_eq!(Settings::from_toml(&serialized).expect("reload"), settings);
    }

    #[test]
    fn mcp_defaults_and_every_write_mode_round_trip() {
        let defaults = Settings::from_toml("version = 7\n[mcp]\n").expect("default MCP section");
        assert!(defaults.plugins.enabled("live_mcp"));
        assert_eq!(defaults.mcp.write_mode, McpWriteMode::InlineReview);

        for (mode, written) in [
            (McpWriteMode::ReadOnly, "read_only"),
            (McpWriteMode::InlineReview, "inline_review"),
            (McpWriteMode::ReviewRequired, "review_required"),
            (McpWriteMode::AutoApply, "auto_apply"),
        ] {
            let mut settings = Settings::default();
            settings.plugins.set_enabled("live_mcp", false);
            settings.mcp.write_mode = mode;
            let encoded = settings.to_toml().expect("serialize MCP settings");
            assert!(encoded.contains("live_mcp = false"), "{encoded}");
            assert!(
                encoded.contains(&format!("write_mode = \"{written}\"")),
                "{encoded}"
            );
            assert_eq!(Settings::from_toml(&encoded).expect("parse"), settings);
        }
    }

    #[test]
    fn version_three_moves_only_theme_into_appearance() {
        let settings = Settings::from_toml(
            "version = 3\ntheme = 'dark'\n[general]\nlanguage = 'zh-CN'\n[typography]\nfont_size = 19.0\n",
        )
        .expect("migrate v3");
        assert_eq!(settings.appearance.theme, ThemeSetting::Dark);
        assert_eq!(settings.general.language, Language::SimplifiedChinese);
        assert_eq!(settings.typography.font_size, 19.0);
        let encoded = settings.to_toml().expect("serialize");
        let document: toml::Value = toml::from_str(&encoded).expect("encoded TOML");
        assert!(document.get("theme").is_none());
        assert_eq!(
            document
                .get("appearance")
                .and_then(|section| section.get("theme"))
                .and_then(toml::Value::as_str),
            Some("dark")
        );
    }

    #[test]
    fn current_documents_reject_the_old_root_theme_and_unknown_section_fields() {
        for input in [
            "version = 4\ntheme = 'dark'\n",
            "version = 4\n[appearance]\nunknown = true\n",
            "version = 4\n[editor]\nunknown = true\n",
            "version = 4\n[files]\nunknown = true\n",
            "version = 4\n[agent]\nunknown = true\n",
            "version = 4\n[mcp]\nunknown = true\n",
        ] {
            assert!(
                matches!(Settings::from_toml(input), Err(SettingsError::Corrupt(_))),
                "{input}"
            );
        }
    }

    #[test]
    fn layout_defaults_migrate_and_custom_values_round_trip() {
        let migrated = Settings::from_toml("version = 4\n[typography]\nfont_size = 18.0\n")
            .expect("v4 remains readable");
        assert_eq!(migrated.version, SETTINGS_VERSION);
        assert_eq!(migrated.layout, LayoutSettings::default());

        let mut settings = Settings::default();
        settings.layout.sidebar_width = 384.0;
        settings.layout.sidebar_collapsed = true;
        let encoded = settings.to_toml().expect("serialize");
        assert!(encoded.contains("[layout]"), "{encoded}");
        assert_eq!(Settings::from_toml(&encoded).expect("parse"), settings);
    }

    #[test]
    fn layout_rejects_unknown_fields_and_invalid_widths() {
        assert!(matches!(
            Settings::from_toml("version = 5\n[layout]\nunknown = true\n"),
            Err(SettingsError::Corrupt(_))
        ));
        for width in [f32::NAN, 179.0, 601.0] {
            let mut settings = Settings::default();
            settings.layout.sidebar_width = width;
            assert!(matches!(
                settings.validate(),
                Err(SettingsError::OutOfRange {
                    field: "layout.sidebar_width",
                    ..
                })
            ));
        }
    }

    #[test]
    fn every_language_round_trips_by_its_written_name() {
        for (language, written) in [
            (Language::System, "system"),
            (Language::English, "en"),
            (Language::SimplifiedChinese, "zh-CN"),
        ] {
            let mut settings = Settings::default();
            settings.general.language = language;
            let encoded = settings.to_toml().expect("serialize");
            assert!(
                encoded.contains(&format!("language = \"{written}\"")),
                "{encoded}"
            );
            assert_eq!(Settings::from_toml(&encoded).expect("parse"), settings);
        }
    }

    #[test]
    fn unknown_languages_and_general_fields_are_rejected() {
        for input in [
            "version = 3\n[general]\nlanguage = 'fr'\n",
            "version = 3\n[general]\nlanguage = 'zh-TW'\n",
            "version = 3\n[general]\nlanguage = 3\n",
            "version = 3\n[general]\nunknown = true\n",
        ] {
            assert!(
                matches!(Settings::from_toml(input), Err(SettingsError::Corrupt(_))),
                "{input}"
            );
        }
    }

    #[test]
    fn unknown_versions_and_corruption_are_rejected() {
        assert!(matches!(
            Settings::from_toml("version = 99\n"),
            Err(SettingsError::UnsupportedVersion(version)) if version == "99"
        ));
        assert!(matches!(
            Settings::from_toml("version = 'later'\n"),
            Err(SettingsError::UnsupportedVersion(_))
        ));
        assert!(matches!(
            Settings::from_toml("[not toml"),
            Err(SettingsError::Corrupt(_))
        ));
        assert!(matches!(
            Settings::from_toml("version = 1\nunknown = true\n"),
            Err(SettingsError::Corrupt(_))
        ));
    }

    #[test]
    fn system_theme_round_trips_inside_appearance() {
        let mut settings = Settings::default();
        settings.appearance.theme = ThemeSetting::System;
        let encoded = settings.to_toml().expect("serialize");
        assert!(encoded.contains("theme = \"system\""));
        assert_eq!(Settings::from_toml(&encoded).expect("parse"), settings);
    }

    #[test]
    fn every_typography_range_rejects_bad_and_non_finite_values() {
        for (field, value) in [
            ("font_size", f32::NAN),
            ("font_size", 9.0),
            ("font_size", 33.0),
            ("line_height", f32::INFINITY),
            ("line_height", 1.1),
            ("line_height", 2.3),
            ("paragraph_spacing", -0.1),
            ("paragraph_spacing", 32.1),
            ("leaf_spacing", f32::NAN),
            ("leaf_spacing", -0.1),
            ("leaf_spacing", 32.1),
            ("letter_spacing", f32::INFINITY),
            ("letter_spacing", -0.1),
            ("letter_spacing", 4.1),
        ] {
            let mut settings = Settings::default();
            match field {
                "font_size" => settings.typography.font_size = value,
                "line_height" => settings.typography.line_height = value,
                "paragraph_spacing" => settings.typography.paragraph_spacing = value,
                "leaf_spacing" => settings.typography.leaf_spacing = value,
                "letter_spacing" => settings.typography.letter_spacing = value,
                _ => unreachable!("unknown test field"),
            }
            assert!(matches!(
                settings.validate(),
                Err(SettingsError::OutOfRange { field: actual, .. }) if actual == format!("typography.{field}")
            ));
        }
    }

    #[test]
    fn accent_palette_and_syntax_styles_round_trip_and_validate() {
        let mut settings = Settings::default();
        assert_eq!(settings.appearance.accent, AccentPalette::Indigo);
        assert!(settings.styles.is_empty());

        settings.appearance.accent = AccentPalette::Coral;
        settings.styles.strong.color = Some("amber".to_owned());
        settings.styles.strong.background = Some("#3b2f1d".to_owned());
        settings.styles.strong.font_scale = Some(1.04);
        settings.styles.h1.font_scale = Some(1.9);
        settings.styles.h1.margin_top = Some(28.0);
        settings.styles.h1.border_bottom = Some(1.0);
        settings.styles.quote.border_left = Some(4.0);
        settings.styles.quote.padding_x = Some(18.0);

        let encoded = settings.to_toml().expect("serialize custom styles");
        assert!(encoded.contains("accent = \"coral\""));
        assert!(encoded.contains("[styles.strong]"));
        assert!(encoded.contains("[styles.h1]"));
        assert_eq!(Settings::from_toml(&encoded).expect("parse"), settings);

        // Reject invalid color specs and out-of-range block metrics.
        let mut bad_color = Settings::default();
        bad_color.styles.strong.color = Some("not-a-color!".to_owned());
        assert!(matches!(
            bad_color.validate(),
            Err(SettingsError::InvalidValue {
                field: "styles.strong",
                ..
            })
        ));

        let mut bad_scale = Settings::default();
        bad_scale.styles.h1.font_scale = Some(9.0);
        assert!(matches!(
            bad_scale.validate(),
            Err(SettingsError::OutOfRange {
                field: "styles.h1",
                ..
            })
        ));
    }

    #[test]
    fn custom_font_families_round_trip_and_validate() {
        let mut settings = Settings::default();
        assert_eq!(settings.typography.font_family, None);
        assert_eq!(settings.typography.mono_font_family, None);
        let default_toml = settings.to_toml().expect("default toml");
        assert!(!default_toml.contains("font_family"));

        settings.typography.font_family = Some("Georgia, PingFang SC, serif".to_owned());
        settings.typography.mono_font_family = Some("JetBrains Mono, ui-monospace".to_owned());
        let encoded = settings.to_toml().expect("serialize fonts");
        assert!(encoded.contains("font_family = \"Georgia, PingFang SC, serif\""));
        assert!(encoded.contains("mono_font_family = \"JetBrains Mono, ui-monospace\""));
        assert_eq!(
            Settings::from_toml(&encoded).expect("parse fonts"),
            settings
        );

        for bad in [
            "",
            "   ",
            "Inter\nInjected",
            &"A".repeat(FONT_FAMILY_MAX_BYTES + 1),
        ] {
            let mut invalid = Settings::default();
            invalid.typography.font_family = Some(bad.to_owned());
            assert!(matches!(
                invalid.validate(),
                Err(SettingsError::InvalidValue {
                    field: "typography.font_family",
                    ..
                })
            ));
        }
    }

    #[test]
    fn backup_sync_plugin_is_enabled_by_default_and_can_be_disabled() {
        let mut settings = Settings::default();
        assert!(settings.plugins.enabled("backup_sync"));
        assert!(!settings.plugins.enabled("feishu"));

        settings.plugins.set_enabled("backup_sync", false);
        let encoded = settings.to_toml().expect("serialize");
        let decoded = Settings::from_toml(&encoded).expect("reload");
        assert!(!decoded.plugins.enabled("backup_sync"));
    }
}
