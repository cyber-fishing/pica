//! Bundled official plugin catalog shared by GPUI and Rune hosts.
//!
//! Every plugin ID matches the persisted key in [`pica_settings::PluginSettings`],
//! and every `title_key` / `description_key` / `use_hint_key` exists in
//! `crates/pica-ui/locales/ui.yml`.

use pica_settings::PluginSettings;

/// Primary category under which a bundled plugin is grouped in Settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PluginCategory {
    /// Formatting, highlighting, Mermaid, math, tables, and Markdown checks.
    Writing,
    /// PDF, standalone media preview, embedded note media, and workspace tools.
    Browse,
    /// Single-document export and static site publishing.
    Publishing,
    /// Git, GitHub, and Feishu sync.
    Connections,
    /// Live MCP server and Agent Review Center.
    Agents,
}

impl PluginCategory {
    /// Categories in display order.
    pub const ALL: [Self; 5] = [
        Self::Writing,
        Self::Browse,
        Self::Publishing,
        Self::Connections,
        Self::Agents,
    ];

    /// Language-pack key for this category header.
    #[must_use]
    pub const fn title_key(self) -> &'static str {
        match self {
            Self::Writing => "settings.plugins_category_writing",
            Self::Browse => "settings.plugins_category_browse",
            Self::Publishing => "settings.plugins_category_publishing",
            Self::Connections => "settings.plugins_category_connections",
            Self::Agents => "settings.plugins_category_agents",
        }
    }
}

/// Logical sidebar / workspace panel owned by the workbench or a plugin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WorkbenchPanel {
    /// File tree (always available; never owned by a plugin).
    Files,
    /// Document heading outline (`workspace_tools`).
    Outline,
    /// Cross-file workspace search (`workspace_tools`).
    Search,
    /// Workspace problems page (`markdown_checks`).
    Problems,
    /// Agent Review Center (`agent_review`).
    Review,
    /// Git source control sidebar (`git`).
    Git,
    /// Static site publish targets sidebar (`site_publishing`).
    Publish,
}

/// Stable plugin identifiers persisted in [`PluginSettings`].
pub mod ids {
    /// Markdown document formatter.
    pub const FORMATTER: &str = "formatter";
    /// Fenced code syntax highlighting.
    pub const CODE_HIGHLIGHTING: &str = "code_highlighting";
    /// Mermaid diagrams.
    pub const MERMAID: &str = "mermaid";
    /// Feishu online document sync.
    pub const FEISHU: &str = "feishu";
    /// Built-in PDF reader.
    pub const PDF_READER: &str = "pdf_reader";
    /// Single-document Pandoc/Typst export.
    pub const DOCUMENT_EXPORT: &str = "document_export";
    /// Static site export, visibility, and publishing.
    pub const SITE_PUBLISHING: &str = "site_publishing";
    /// Inline and block LaTeX math preview.
    pub const MATH_PREVIEW: &str = "math_preview";
    /// Standalone image/audio/video tabs.
    pub const MEDIA_PREVIEW: &str = "media_preview";
    /// Live 2D table structure menu.
    pub const TABLE_OPERATIONS: &str = "table_operations";
    /// Markdown lints, diagnostics, and Problems page.
    pub const MARKDOWN_CHECKS: &str = "markdown_checks";
    /// Note-embedded media import and playback.
    pub const NOTE_MEDIA: &str = "note_media";
    /// Workspace Git panel.
    pub const GIT: &str = "git";
    /// GitHub account, repository creation, and HTTPS auth.
    pub const GITHUB: &str = "github";
    /// Live-Attached MCP socket server.
    pub const LIVE_MCP: &str = "live_mcp";
    /// Agent Review Center and live edit highlights.
    pub const AGENT_REVIEW: &str = "agent_review";
    /// Workspace search, outline, frontmatter card, and draft toggle.
    pub const WORKSPACE_TOOLS: &str = "workspace_tools";
}

/// Immutable descriptor for one official bundled plugin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PluginDescriptor {
    /// Stable key stored in `settings.toml`.
    pub id: &'static str,
    /// Localized title key.
    pub title_key: &'static str,
    /// Localized description key.
    pub description_key: &'static str,
    /// Settings category.
    pub category: PluginCategory,
    /// Localized usage hint key.
    pub use_hint_key: &'static str,
    /// Panels owned by this plugin.
    pub panels: &'static [WorkbenchPanel],
    /// Action IDs owned by this plugin.
    pub actions: &'static [&'static str],
}

impl PluginDescriptor {
    /// Whether this plugin is enabled in `settings`.
    #[must_use]
    pub fn enabled(&self, settings: &PluginSettings) -> bool {
        settings.enabled(self.id)
    }
}

/// Complete catalog of all 17 bundled official plugins.
pub const OFFICIAL_PLUGINS: &[PluginDescriptor] = &[
    PluginDescriptor {
        id: ids::FORMATTER,
        title_key: "settings.plugin_formatter",
        description_key: "settings.plugin_formatter_description",
        category: PluginCategory::Writing,
        use_hint_key: "settings.plugin_formatter_use",
        panels: &[],
        actions: &[crate::actions::FORMAT_DOCUMENT_ID],
    },
    PluginDescriptor {
        id: ids::CODE_HIGHLIGHTING,
        title_key: "settings.plugin_code_highlighting",
        description_key: "settings.plugin_code_highlighting_description",
        category: PluginCategory::Writing,
        use_hint_key: "settings.plugin_code_highlighting_use",
        panels: &[],
        actions: &[],
    },
    PluginDescriptor {
        id: ids::MERMAID,
        title_key: "settings.plugin_mermaid",
        description_key: "settings.plugin_mermaid_description",
        category: PluginCategory::Writing,
        use_hint_key: "settings.plugin_mermaid_use",
        panels: &[],
        actions: &[],
    },
    PluginDescriptor {
        id: ids::MATH_PREVIEW,
        title_key: "settings.plugin_math_preview",
        description_key: "settings.plugin_math_preview_description",
        category: PluginCategory::Writing,
        use_hint_key: "settings.plugin_math_preview_use",
        panels: &[],
        actions: &[],
    },
    PluginDescriptor {
        id: ids::TABLE_OPERATIONS,
        title_key: "settings.plugin_table_operations",
        description_key: "settings.plugin_table_operations_description",
        category: PluginCategory::Writing,
        use_hint_key: "settings.plugin_table_operations_use",
        panels: &[],
        actions: &[crate::actions::TABLE_OPERATIONS_ID],
    },
    PluginDescriptor {
        id: ids::MARKDOWN_CHECKS,
        title_key: "settings.plugin_markdown_checks",
        description_key: "settings.plugin_markdown_checks_description",
        category: PluginCategory::Writing,
        use_hint_key: "settings.plugin_markdown_checks_use",
        panels: &[WorkbenchPanel::Problems],
        actions: &[],
    },
    PluginDescriptor {
        id: ids::PDF_READER,
        title_key: "settings.plugin_pdf_reader",
        description_key: "settings.plugin_pdf_reader_description",
        category: PluginCategory::Browse,
        use_hint_key: "settings.plugin_pdf_reader_use",
        panels: &[],
        actions: &[crate::actions::INSERT_PDF_PAGE_LINK_ID],
    },
    PluginDescriptor {
        id: ids::MEDIA_PREVIEW,
        title_key: "settings.plugin_media_preview",
        description_key: "settings.plugin_media_preview_description",
        category: PluginCategory::Browse,
        use_hint_key: "settings.plugin_media_preview_use",
        panels: &[],
        actions: &[],
    },
    PluginDescriptor {
        id: ids::NOTE_MEDIA,
        title_key: "settings.plugin_note_media",
        description_key: "settings.plugin_note_media_description",
        category: PluginCategory::Browse,
        use_hint_key: "settings.plugin_note_media_use",
        panels: &[],
        actions: &[crate::actions::INSERT_MEDIA_ID],
    },
    PluginDescriptor {
        id: ids::WORKSPACE_TOOLS,
        title_key: "settings.plugin_workspace_tools",
        description_key: "settings.plugin_workspace_tools_description",
        category: PluginCategory::Browse,
        use_hint_key: "settings.plugin_workspace_tools_use",
        panels: &[WorkbenchPanel::Outline, WorkbenchPanel::Search],
        actions: &[
            crate::actions::WORKSPACE_SEARCH_ID,
            crate::actions::TOGGLE_DRAFT_ID,
        ],
    },
    PluginDescriptor {
        id: ids::DOCUMENT_EXPORT,
        title_key: "settings.plugin_document_export",
        description_key: "settings.plugin_document_export_description",
        category: PluginCategory::Publishing,
        use_hint_key: "settings.plugin_document_export_use",
        panels: &[],
        actions: &[crate::actions::EXPORT_DOCUMENT_ID],
    },
    PluginDescriptor {
        id: ids::SITE_PUBLISHING,
        title_key: "settings.plugin_site_publishing",
        description_key: "settings.plugin_site_publishing_description",
        category: PluginCategory::Publishing,
        use_hint_key: "settings.plugin_site_publishing_use",
        panels: &[WorkbenchPanel::Publish],
        actions: &[
            crate::actions::SITE_PUBLISH_ID,
            crate::actions::SITE_PUBLISH_GITHUB_DOCS_ID,
            crate::actions::SITE_TOGGLE_VISIBILITY_ID,
        ],
    },
    PluginDescriptor {
        id: ids::GIT,
        title_key: "settings.plugin_git",
        description_key: "settings.plugin_git_description",
        category: PluginCategory::Connections,
        use_hint_key: "settings.plugin_git_use",
        panels: &[WorkbenchPanel::Git],
        actions: &[],
    },
    PluginDescriptor {
        id: ids::GITHUB,
        title_key: "settings.plugin_github",
        description_key: "settings.plugin_github_description",
        category: PluginCategory::Connections,
        use_hint_key: "settings.plugin_github_use",
        panels: &[],
        actions: &[
            crate::actions::GITHUB_SIGN_IN_ID,
            crate::actions::GITHUB_SIGN_OUT_ID,
            crate::actions::GITHUB_CREATE_REPOSITORY_ID,
        ],
    },
    PluginDescriptor {
        id: ids::FEISHU,
        title_key: "settings.plugin_feishu",
        description_key: "settings.plugin_feishu_description",
        category: PluginCategory::Connections,
        use_hint_key: "settings.plugin_feishu_use",
        panels: &[],
        actions: &[
            crate::actions::FEISHU_IMPORT_ID,
            crate::actions::FEISHU_SYNC_ID,
            crate::actions::FEISHU_UNLINK_ID,
            crate::actions::FEISHU_LINK_ID,
            crate::actions::FEISHU_DIFF_ID,
            crate::actions::FEISHU_CREATE_ID,
        ],
    },
    PluginDescriptor {
        id: ids::LIVE_MCP,
        title_key: "settings.plugin_live_mcp",
        description_key: "settings.plugin_live_mcp_description",
        category: PluginCategory::Agents,
        use_hint_key: "settings.plugin_live_mcp_use",
        panels: &[],
        actions: &[],
    },
    PluginDescriptor {
        id: ids::AGENT_REVIEW,
        title_key: "settings.plugin_agent_review",
        description_key: "settings.plugin_agent_review_description",
        category: PluginCategory::Agents,
        use_hint_key: "settings.plugin_agent_review_use",
        panels: &[WorkbenchPanel::Review],
        actions: &[],
    },
];

/// Finds a bundled plugin descriptor by its stable ID.
#[must_use]
pub fn plugin_by_id(id: &str) -> Option<&'static PluginDescriptor> {
    OFFICIAL_PLUGINS.iter().find(|plugin| plugin.id == id)
}

/// Whether `panel` is currently available under `settings`.
#[must_use]
pub fn panel_available(panel: WorkbenchPanel, settings: &PluginSettings) -> bool {
    OFFICIAL_PLUGINS
        .iter()
        .find(|plugin| plugin.panels.contains(&panel))
        .is_none_or(|plugin| plugin.enabled(settings))
}

/// Whether action `id` is currently available under `settings`.
#[must_use]
pub fn action_available(id: &str, settings: &PluginSettings) -> bool {
    OFFICIAL_PLUGINS
        .iter()
        .find(|plugin| plugin.actions.contains(&id))
        .is_none_or(|plugin| plugin.enabled(settings))
}

/// Returns a [`PluginSettings`] with every official plugin enabled (useful for
/// parity tests and opt-in presets).
#[must_use]
pub fn all_plugins_enabled() -> PluginSettings {
    let mut settings = PluginSettings::new();
    for plugin in OFFICIAL_PLUGINS {
        settings.set_enabled(plugin.id, true);
    }
    settings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_seventeen_official_plugins_have_valid_unique_ids_and_keys() {
        assert_eq!(OFFICIAL_PLUGINS.len(), 17);
        let mut ids = std::collections::BTreeSet::new();
        for plugin in OFFICIAL_PLUGINS {
            assert!(ids.insert(plugin.id), "duplicate plugin id {}", plugin.id);
            for key in [
                plugin.title_key,
                plugin.description_key,
                plugin.use_hint_key,
            ] {
                assert!(
                    crate::i18n::try_translate(crate::i18n::ENGLISH, key).is_some(),
                    "missing en key {key}"
                );
                assert!(
                    crate::i18n::try_translate(crate::i18n::SIMPLIFIED_CHINESE, key).is_some(),
                    "missing zh-CN key {key}"
                );
            }
        }
    }

    #[test]
    fn gating_respects_all_plugins_off_contract() {
        let off = PluginSettings::new();
        assert!(panel_available(WorkbenchPanel::Files, &off));
        assert!(!panel_available(WorkbenchPanel::Search, &off));
        assert!(!panel_available(WorkbenchPanel::Git, &off));
        assert!(action_available(crate::actions::OPEN_SETTINGS_ID, &off));
        assert!(!action_available(crate::actions::EXPORT_DOCUMENT_ID, &off));

        let on = all_plugins_enabled();
        assert!(panel_available(WorkbenchPanel::Search, &on));
        assert!(action_available(crate::actions::EXPORT_DOCUMENT_ID, &on));
    }
}
