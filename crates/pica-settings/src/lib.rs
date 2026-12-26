//! Versioned user settings, validation, migration and atomic persistence.
//!
//! This crate is deliberately free of GPUI. `pica-ui` owns the shared entity
//! and change events; this crate owns values, parsing and durable storage.

mod custom_syntax;
/// Static discovery and schema validation for external Layer 1/2 plugins (`plugin.toml`).
pub mod external_plugins;
/// Declarative `[state_graph]` manifest schema for external plugins.
pub mod external_plugins_graph;
mod files;
mod frame;
mod geometry;
mod glossary;
mod guard;
mod keybindings;
mod model;
/// Single-source catalog of the 6 official bundled plugins.
pub mod official_plugins;
/// Layer 0 declarative TOML extension pack schema, actions, and discovery.
pub mod packs;
mod palette;
mod prompts;
mod session;
mod site_css;
mod site_publish;
mod state;
mod store;
mod styles;
mod typography;
mod versioned;
mod zoom;

pub use custom_syntax::{
    BlockExportStrategySetting, CUSTOM_BLOCK_MARGIN_Y_MAX, CUSTOM_BLOCK_MAX_WIDTH_MAX,
    CUSTOM_BLOCK_MAX_WIDTH_MIN, CUSTOM_BLOCK_PADDING_X_MAX, CUSTOM_BLOCK_PADDING_Y_MAX,
    CUSTOM_BLOCK_RADIUS_MAX, CUSTOM_INLINE_FONT_SCALE_MAX, CUSTOM_INLINE_FONT_SCALE_MIN,
    CUSTOM_INLINE_RADIUS_MAX, CUSTOM_RULE_ICON_MAX_BYTES, CUSTOM_RULE_ID_MAX_BYTES,
    CUSTOM_RULE_NAME_MAX_BYTES, CUSTOM_RULE_PATTERN_MAX_BYTES, CustomBlockKindSetting,
    CustomBlockRuleSetting, CustomInlineRuleSetting, CustomSyntaxSettings,
    InlineExportStrategySetting,
};
pub use external_plugins::{
    DiscoveredExternalPlugin, EXTERNAL_PLUGIN_DEFAULT_ENTRY, EXTERNAL_PLUGIN_MANIFEST_FILE,
    EXTERNAL_PLUGIN_MAX_MANIFEST_BYTES, EXTERNAL_PLUGINS_MAX_PER_DIR, ExternalPluginCommand,
    ExternalPluginDiscoveryResult, ExternalPluginError, ExternalPluginLoadIssue,
    ExternalPluginManifest, ExternalPluginSource, discover_external_plugins,
    discover_external_plugins_in_dir, load_external_plugin_dir, user_plugins_dir,
    workspace_plugins_dir,
};
pub use external_plugins_graph::{PluginGraphEdgeDecl, PluginGraphNodeDecl, PluginStateGraphDecl};
pub use frame::{Rect, WindowFrame, WindowMode};
pub use geometry::GeometryUpdate;
pub use glossary::{GLOSSARY_GLOBAL_DIR_MAX_BYTES, GlossarySettings};
pub use guard::{
    ENV_ALLOW_USER_DATA, ENV_CONFIG_DIR, ENV_DATA_DIR, GuardTrigger, ProfileGuardConfig,
    ProfileGuardError, check_profile_guard,
};
pub use keybindings::{KeybindingsIssue, KeybindingsStore, user_keybindings_path};
pub use model::{
    AUTO_SAVE_DELAY_DEFAULT, AUTO_SAVE_DELAY_MAX, AUTO_SAVE_DELAY_MIN, AppearanceSettings,
    AutoSaveMode, EditorSettings, FONT_FAMILY_MAX_BYTES, FONT_SIZE_DEFAULT, FONT_SIZE_MAX,
    FONT_SIZE_MIN, FeishuSettings, FileOpenGesture, FileOpenLocation, FilesSettings,
    GeneralSettings, GitSettings, HeadingBadgeMode, ImeIndicatorMode, ImeIndicatorPosition,
    LEAF_SPACING_MAX, LEAF_SPACING_MIN, LETTER_SPACING_MAX, LETTER_SPACING_MIN, LINE_HEIGHT_MAX,
    LINE_HEIGHT_MIN, Language, LaunchBehavior, LayoutSettings, LiveLineNumbersMode,
    MAX_LINE_WIDTH_DEFAULT, MAX_LINE_WIDTH_MAX, MAX_LINE_WIDTH_MIN, MarkdownViewMode, McpSettings,
    McpWriteMode, PAGE_MARGIN_DEFAULT, PAGE_MARGIN_MAX, PAGE_MARGIN_MIN, PARAGRAPH_SPACING_MAX,
    PARAGRAPH_SPACING_MIN, PluginSettings, PushCommand, SETTINGS_VERSION, SIDEBAR_WIDTH_DEFAULT,
    SIDEBAR_WIDTH_MAX, SIDEBAR_WIDTH_MIN, Settings, SettingsSectionModel, SpellCheckLevel,
    ThemeSetting, TypographySettings,
};
pub use official_plugins::{
    ContributionPoint, OFFICIAL_PLUGINS, PluginCategory, PluginDescriptor, WorkbenchPanel,
    action_available, all_plugins_enabled, default_enabled_for_plugin, ids as official_plugin_ids,
    panel_available, plugin_by_id,
};
pub use packs::{
    ACTION_MANIFEST_FILE, ActionContext, ActionManifest, DiscoveredPack,
    LAYER0_ALLOWED_PERMISSIONS, PACK_ACTION_DEFAULT_TIMEOUT_MS, PACK_ACTION_MAX_ARGV,
    PACK_ACTION_MAX_ENV, PACK_ACTION_MAX_TIMEOUT_MS, PACK_ACTION_MIN_TIMEOUT_MS,
    PACK_ALLOWED_EXPORT_FORMATS, PACK_MANIFEST_FILE, PACK_MAX_ACTIONS, PACK_MAX_FILE_BYTES,
    PACK_MAX_PER_DIR, PackAction, PackDiscoveryResult, PackError, PackExportPreset, PackLoadIssue,
    PackManifest, PackSnippet, PackSource, PackTemplate, PackThemeOverride, WhenPredicate,
    WorkspaceMode, discover_pack_manifests, ensure_contained_pack_path, user_packs_dir,
    validate_action_argv, workspace_packs_dir,
};
pub use palette::rose_oklch;
pub use prompts::{
    AiPromptsSettings, PROMPT_TEMPLATE_BODY_MAX_BYTES, PROMPT_TEMPLATE_DESC_MAX_BYTES,
    PROMPT_TEMPLATE_ID_MAX_BYTES, PROMPT_TEMPLATE_NAME_MAX_BYTES, PROMPT_TEMPLATE_PATH_MAX_BYTES,
    PROMPT_TEMPLATE_RULE_ITEM_MAX_BYTES, PromptTemplate, default_prompt_templates,
};
pub use session::{
    PaneSession, PdfPosition, PdfZoom, ResourcePosition, SessionState, TabSession, TextPosition,
    ViewPosition, session_path,
};
pub use site_publish::SitePublishRecord;
pub use state::{AppState, RECENT_LIMIT, RecentEntry, RecentKind, user_state_path};
pub use store::{
    SettingsChange, SettingsNotice, SettingsNoticeKind, SettingsStore, default_user_config_dir,
    default_user_data_dir, site_render_cache_dir, user_config_path, user_data_dir,
    user_dictionary_path, write_atomic,
};
pub use styles::{
    AccentPalette, BLOCK_BORDER_BOTTOM_MAX, BLOCK_BORDER_LEFT_MAX, BLOCK_FONT_SCALE_MAX,
    BLOCK_FONT_SCALE_MIN, BLOCK_LINE_HEIGHT_MAX, BLOCK_LINE_HEIGHT_MIN, BLOCK_MARGIN_MAX,
    BLOCK_PADDING_X_MAX, BLOCK_PADDING_Y_MAX, BLOCK_RADIUS_MAX, BlockStyleOverride,
    FONT_WEIGHT_MAX, FONT_WEIGHT_MIN, INLINE_FONT_SCALE_MAX, INLINE_FONT_SCALE_MIN,
    INLINE_RADIUS_MAX, InlineStyleOverride, SEMANTIC_COLOR_TOKENS, StylePresetId, StyleSnippet,
    SyntaxStylesSettings, is_valid_color_spec,
};

pub use zoom::{ZoomStep, zoomed_font_size};

use std::path::PathBuf;

/// A settings load, validation or persistence failure.
#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    /// The TOML document or its known fields are malformed.
    #[error("corrupt settings: {0}")]
    Corrupt(#[from] toml::de::Error),
    /// The document was written by an unsupported schema version.
    #[error("unsupported settings version {0}")]
    UnsupportedVersion(String),
    /// One value is non-finite or outside its documented safe range.
    #[error("{field} must be finite and in {min}..={max}, got {value}")]
    OutOfRange {
        /// The dotted setting name.
        field: &'static str,
        /// The rejected value.
        value: f32,
        /// Inclusive lower bound.
        min: f32,
        /// Inclusive upper bound.
        max: f32,
    },
    /// One value is not a safe or supported representation.
    #[error("{field}: {reason}")]
    InvalidValue {
        /// The dotted setting name.
        field: &'static str,
        /// What is wrong with the value.
        reason: &'static str,
    },
    /// A per-section migration could not preserve its original value.
    #[error("cannot migrate [{section}]: {reason}")]
    SectionMigration {
        /// The section being migrated.
        section: &'static str,
        /// Why its original representation was not usable.
        reason: String,
    },
    /// TOML serialization failed.
    #[error("cannot serialize settings: {0}")]
    Serialize(#[from] toml::ser::Error),
    /// A filesystem operation failed without changing the in-memory settings.
    #[error("cannot {action} {}: {source}", path.display())]
    Io {
        /// What was being attempted.
        action: &'static str,
        /// The affected path.
        path: PathBuf,
        /// The operating-system error.
        source: std::io::Error,
    },
}

impl SettingsError {
    /// The dotted section and field responsible for a validation failure.
    #[must_use]
    pub fn field(&self) -> Option<&'static str> {
        match self {
            Self::OutOfRange { field, .. } | Self::InvalidValue { field, .. } => Some(field),
            _ => None,
        }
    }
}
