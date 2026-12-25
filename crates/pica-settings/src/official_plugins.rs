//! Single-source catalog of Pica's 18 official bundled plugins shared by
//! `pica-workbench`, `pica-ui`, and `pica-cli`.
//!
//! Every plugin ID matches the persisted key in [`crate::PluginSettings`], and
//! every `title_key` / `description_key` / `use_hint_key` is validated against
//! `crates/pica-workbench/locales/ui.yml` by `pica-workbench` tests.

use crate::PluginSettings;

/// Primary category under which a bundled plugin is grouped in Settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PluginCategory {
    /// Formatting, highlighting, Mermaid, math, tables, and Markdown checks.
    Writing,
    /// PDF, standalone media preview, embedded note media, and workspace tools.
    Browse,
    /// Single-document export and static site publishing.
    Publishing,
    /// GitHub account, backup/sync, and Feishu online document sync.
    Connections,
    /// Agent Review Center and AI Publish Templates.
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

    /// Stable lowercase slug used by CLI and JSON output.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Writing => "writing",
            Self::Browse => "browse",
            Self::Publishing => "publishing",
            Self::Connections => "connections",
            Self::Agents => "agents",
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
    /// Note-embedded media import and playback.
    pub const NOTE_MEDIA: &str = "note_media";
    /// Live 2D table structure menu.
    pub const TABLE_OPERATIONS: &str = "table_operations";
    /// Markdown lints, diagnostics, and Problems page.
    pub const MARKDOWN_CHECKS: &str = "markdown_checks";
    /// Content-addressed automatic backup and 3-way workspace sync (`pica-sync`).
    pub const BACKUP_SYNC: &str = "backup_sync";
    /// GitHub account, repository creation, and HTTPS auth.
    pub const GITHUB: &str = "github";
    /// GitHub Manager for published docs sites, repo files, sync overwrites, and Git branches.
    pub const GITHUB_MANAGER: &str = "github_manager";
    /// Agent Review Center and live edit highlights.
    pub const AGENT_REVIEW: &str = "agent_review";
    /// AI Markdown publish templates and writing prompts (`pica prompt` / `pica artifact`).
    pub const AI_PROMPTS: &str = "ai_prompts";
    /// Workspace search, outline, frontmatter card, and draft toggle.
    pub const WORKSPACE_TOOLS: &str = "workspace_tools";
}

/// Unified contribution point slots shared by all 18 official built-in plugins
/// and Layer 1 third-party sandbox plugins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ContributionPoint {
    /// Menu bar or context menu entries.
    Menu,
    /// Command palette / keyboard-invokable actions.
    CommandPalette,
    /// Sidebar / workbench dock panel.
    SidebarPanel,
    /// Custom fenced code block or inline syntax renderer.
    FencedBlockRenderer,
    /// Dedicated Settings section or inline configuration card.
    SettingsSection,
    /// Background read-only document analyzer / diagnostics provider.
    DocumentAnalyzer,
    /// External CLI / export / publish adapter (Layer 2 bridge).
    ExternalAdapter,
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
    /// Concise English summary used by headless CLI output.
    pub cli_description: &'static str,
    /// Settings category.
    pub category: PluginCategory,
    /// Localized usage hint key.
    pub use_hint_key: &'static str,
    /// Whether this official plugin is enabled by default when unconfigured.
    pub default_enabled: bool,
    /// Panels owned by this plugin.
    pub panels: &'static [WorkbenchPanel],
    /// Action IDs owned by this plugin.
    pub actions: &'static [&'static str],
    /// Unified contribution points this plugin attaches to.
    pub contributions: &'static [ContributionPoint],
}

impl PluginDescriptor {
    /// Whether this plugin is enabled in `settings`.
    #[must_use]
    pub fn enabled(&self, settings: &PluginSettings) -> bool {
        settings
            .explicit_enabled(self.id)
            .unwrap_or(self.default_enabled)
    }
}

/// Complete canonical catalog of all 18 bundled official plugins.
pub const OFFICIAL_PLUGINS: &[PluginDescriptor] = &[
    PluginDescriptor {
        id: ids::FORMATTER,
        title_key: "settings.plugin_formatter",
        description_key: "settings.plugin_formatter_description",
        cli_description: "Lossless CST Markdown document formatter",
        category: PluginCategory::Writing,
        use_hint_key: "settings.plugin_formatter_use",
        default_enabled: false,
        panels: &[],
        actions: &["editor.format_document"],
        contributions: &[ContributionPoint::CommandPalette, ContributionPoint::Menu],
    },
    PluginDescriptor {
        id: ids::CODE_HIGHLIGHTING,
        title_key: "settings.plugin_code_highlighting",
        description_key: "settings.plugin_code_highlighting_description",
        cli_description: "Background fenced code block syntax highlighting",
        category: PluginCategory::Writing,
        use_hint_key: "settings.plugin_code_highlighting_use",
        default_enabled: false,
        panels: &[],
        actions: &[],
        contributions: &[ContributionPoint::FencedBlockRenderer],
    },
    PluginDescriptor {
        id: ids::MERMAID,
        title_key: "settings.plugin_mermaid",
        description_key: "settings.plugin_mermaid_description",
        cli_description: "Native GPU vector Mermaid diagram renderer",
        category: PluginCategory::Writing,
        use_hint_key: "settings.plugin_mermaid_use",
        default_enabled: false,
        panels: &[],
        actions: &[],
        contributions: &[ContributionPoint::FencedBlockRenderer],
    },
    PluginDescriptor {
        id: ids::MATH_PREVIEW,
        title_key: "settings.plugin_math_preview",
        description_key: "settings.plugin_math_preview_description",
        cli_description: "Inline and block LaTeX math preview (RaTeX)",
        category: PluginCategory::Writing,
        use_hint_key: "settings.plugin_math_preview_use",
        default_enabled: false,
        panels: &[],
        actions: &[],
        contributions: &[ContributionPoint::FencedBlockRenderer],
    },
    PluginDescriptor {
        id: ids::TABLE_OPERATIONS,
        title_key: "settings.plugin_table_operations",
        description_key: "settings.plugin_table_operations_description",
        cli_description: "2D GFM table row/column and alignment actions",
        category: PluginCategory::Writing,
        use_hint_key: "settings.plugin_table_operations_use",
        default_enabled: false,
        panels: &[],
        actions: &["editor.table_operations"],
        contributions: &[ContributionPoint::Menu, ContributionPoint::CommandPalette],
    },
    PluginDescriptor {
        id: ids::MARKDOWN_CHECKS,
        title_key: "settings.plugin_markdown_checks",
        description_key: "settings.plugin_markdown_checks_description",
        cli_description: "Workspace Markdown diagnostics and quick fixes",
        category: PluginCategory::Writing,
        use_hint_key: "settings.plugin_markdown_checks_use",
        default_enabled: false,
        panels: &[WorkbenchPanel::Problems],
        actions: &[],
        contributions: &[
            ContributionPoint::DocumentAnalyzer,
            ContributionPoint::SidebarPanel,
        ],
    },
    PluginDescriptor {
        id: ids::PDF_READER,
        title_key: "settings.plugin_pdf_reader",
        description_key: "settings.plugin_pdf_reader_description",
        cli_description: "Read-only pure-Rust PDF viewer and #page=N links",
        category: PluginCategory::Browse,
        use_hint_key: "settings.plugin_pdf_reader_use",
        default_enabled: false,
        panels: &[],
        actions: &["editor.insert_pdf_page_link"],
        contributions: &[ContributionPoint::Menu, ContributionPoint::CommandPalette],
    },
    PluginDescriptor {
        id: ids::MEDIA_PREVIEW,
        title_key: "settings.plugin_media_preview",
        description_key: "settings.plugin_media_preview_description",
        cli_description: "Standalone image, audio, and video preview tabs",
        category: PluginCategory::Browse,
        use_hint_key: "settings.plugin_media_preview_use",
        default_enabled: false,
        panels: &[],
        actions: &[],
        contributions: &[ContributionPoint::Menu],
    },
    PluginDescriptor {
        id: ids::NOTE_MEDIA,
        title_key: "settings.plugin_note_media",
        description_key: "settings.plugin_note_media_description",
        cli_description: "Note-embedded media import and vault management",
        category: PluginCategory::Browse,
        use_hint_key: "settings.plugin_note_media_use",
        default_enabled: false,
        panels: &[],
        actions: &["editor.insert_media"],
        contributions: &[
            ContributionPoint::Menu,
            ContributionPoint::CommandPalette,
            ContributionPoint::SettingsSection,
        ],
    },
    PluginDescriptor {
        id: ids::WORKSPACE_TOOLS,
        title_key: "settings.plugin_workspace_tools",
        description_key: "settings.plugin_workspace_tools_description",
        cli_description: "Cross-file workspace search, outline, and draft tools",
        category: PluginCategory::Browse,
        use_hint_key: "settings.plugin_workspace_tools_use",
        default_enabled: false,
        panels: &[WorkbenchPanel::Outline, WorkbenchPanel::Search],
        actions: &["workspace.search", "editor.toggle_draft"],
        contributions: &[
            ContributionPoint::SidebarPanel,
            ContributionPoint::CommandPalette,
        ],
    },
    PluginDescriptor {
        id: ids::DOCUMENT_EXPORT,
        title_key: "settings.plugin_document_export",
        description_key: "settings.plugin_document_export_description",
        cli_description: "Single-document Pandoc/Typst and portable Markdown export",
        category: PluginCategory::Publishing,
        use_hint_key: "settings.plugin_document_export_use",
        default_enabled: false,
        panels: &[],
        actions: &["document.export"],
        contributions: &[
            ContributionPoint::CommandPalette,
            ContributionPoint::ExternalAdapter,
        ],
    },
    PluginDescriptor {
        id: ids::SITE_PUBLISHING,
        title_key: "settings.plugin_site_publishing",
        description_key: "settings.plugin_site_publishing_description",
        cli_description: "Static website export, preview, and Git/GitHub publishing",
        category: PluginCategory::Publishing,
        use_hint_key: "settings.plugin_site_publishing_use",
        default_enabled: false,
        panels: &[WorkbenchPanel::Publish],
        actions: &[
            "site.publish",
            "site.publish_github_docs",
            "site.toggle_visibility",
        ],
        contributions: &[
            ContributionPoint::SidebarPanel,
            ContributionPoint::CommandPalette,
            ContributionPoint::ExternalAdapter,
        ],
    },
    PluginDescriptor {
        id: ids::BACKUP_SYNC,
        title_key: "settings.plugin_backup_sync",
        description_key: "settings.plugin_backup_sync_description",
        cli_description: "Content-addressed local/S3/WebDAV backup and 3-way sync",
        category: PluginCategory::Connections,
        use_hint_key: "settings.plugin_backup_sync_use",
        default_enabled: true,
        panels: &[],
        actions: &[],
        contributions: &[ContributionPoint::SettingsSection],
    },
    PluginDescriptor {
        id: ids::GITHUB,
        title_key: "settings.plugin_github",
        description_key: "settings.plugin_github_description",
        cli_description: "GitHub device sign-in and repository creation",
        category: PluginCategory::Connections,
        use_hint_key: "settings.plugin_github_use",
        default_enabled: true,
        panels: &[],
        actions: &[
            "github.sign_in",
            "github.sign_out",
            "github.create_repository",
        ],
        contributions: &[
            ContributionPoint::CommandPalette,
            ContributionPoint::ExternalAdapter,
        ],
    },
    PluginDescriptor {
        id: ids::GITHUB_MANAGER,
        title_key: "settings.plugin_github_manager",
        description_key: "settings.plugin_github_manager_description",
        cli_description: "GitHub Manager for published docs sites, public/private repo files, protected sync overwrite, and Git branches",
        category: PluginCategory::Connections,
        use_hint_key: "settings.plugin_github_manager_use",
        default_enabled: true,
        panels: &[],
        actions: &["github.open_manager"],
        contributions: &[
            ContributionPoint::Menu,
            ContributionPoint::CommandPalette,
            ContributionPoint::ExternalAdapter,
        ],
    },
    PluginDescriptor {
        id: ids::FEISHU,
        title_key: "settings.plugin_feishu",
        description_key: "settings.plugin_feishu_description",
        cli_description: "Feishu online Docx bidirectional 3-way sync",
        category: PluginCategory::Connections,
        use_hint_key: "settings.plugin_feishu_use",
        default_enabled: false,
        panels: &[],
        actions: &[
            "feishu.import",
            "feishu.sync",
            "feishu.unlink",
            "feishu.link",
            "feishu.diff",
            "feishu.create",
        ],
        contributions: &[
            ContributionPoint::CommandPalette,
            ContributionPoint::SettingsSection,
            ContributionPoint::ExternalAdapter,
        ],
    },
    PluginDescriptor {
        id: ids::AGENT_REVIEW,
        title_key: "settings.plugin_agent_review",
        description_key: "settings.plugin_agent_review_description",
        cli_description: "Agent Review Center and edit proposal queue",
        category: PluginCategory::Agents,
        use_hint_key: "settings.plugin_agent_review_use",
        default_enabled: false,
        panels: &[WorkbenchPanel::Review],
        actions: &[],
        contributions: &[ContributionPoint::SidebarPanel],
    },
    PluginDescriptor {
        id: ids::AI_PROMPTS,
        title_key: "settings.plugin_ai_prompts",
        description_key: "settings.plugin_ai_prompts_description",
        cli_description: "AI Markdown publish templates and writing prompts for Pica CLI",
        category: PluginCategory::Agents,
        use_hint_key: "settings.plugin_ai_prompts_use",
        default_enabled: false,
        panels: &[],
        actions: &[],
        contributions: &[ContributionPoint::SettingsSection],
    },
];

/// Finds a bundled official plugin descriptor by its stable ID.
#[must_use]
pub fn plugin_by_id(id: &str) -> Option<&'static PluginDescriptor> {
    OFFICIAL_PLUGINS.iter().find(|plugin| plugin.id == id)
}

/// Returns the default activation state for `id` when no explicit override
/// exists in `settings.toml`.
///
/// Official plugins use [`PluginDescriptor::default_enabled`] (`backup_sync`,
/// `github` and `github_manager` are `true`; the other 15 default to `false`). External packs, actions, and
/// third-party plugins always default to `false` until explicitly enabled by
/// the user.
#[must_use]
pub fn default_enabled_for_plugin(id: &str) -> bool {
    if let Some(plugin) = plugin_by_id(id) {
        return plugin.default_enabled;
    }
    false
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
    use std::collections::BTreeSet;

    #[test]
    fn official_catalog_has_18_unique_entries_and_the_default_on_set() {
        assert_eq!(OFFICIAL_PLUGINS.len(), 18);
        let mut seen = BTreeSet::new();
        for plugin in OFFICIAL_PLUGINS {
            assert!(seen.insert(plugin.id), "duplicate id {}", plugin.id);
            assert!(!plugin.cli_description.trim().is_empty());
            assert!(!plugin.contributions.is_empty());
            // The manager opens from the `github` account button, so both ship on.
            let on = [ids::BACKUP_SYNC, ids::GITHUB, ids::GITHUB_MANAGER].contains(&plugin.id);
            assert_eq!(plugin.default_enabled, on, "{}", plugin.id);
            assert_eq!(default_enabled_for_plugin(plugin.id), on);
            // Settings must agree with the catalog, and an explicit choice wins.
            let mut settings = PluginSettings::default();
            assert_eq!(settings.enabled(plugin.id), on, "{}", plugin.id);
            settings.set_enabled(plugin.id, !on);
            assert_eq!(settings.enabled(plugin.id), !on, "{}", plugin.id);
        }
        // Unknown / external imported packs and plugins default to disabled.
        assert!(!default_enabled_for_plugin("pack.external-imported"));
        assert!(!default_enabled_for_plugin(
            "pica.example.heading-normalizer"
        ));
    }
}
