//! Single-source catalog of Pica's 6 official bundled plugins shared by
//! `pica-workbench`, `pica-ui`, and `pica-cli`.
//!
//! Every plugin ID matches the persisted key in [`crate::PluginSettings`], and
//! every `title_key` / `description_key` / `use_hint_key` is validated against
//! `crates/pica-workbench/locales/ui.yml` by `pica-workbench` tests.

use crate::PluginSettings;

/// Primary category under which a bundled plugin is grouped in Settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PluginCategory {
    /// Static site publishing.
    Publishing,
    /// GitHub account, backup/sync, and Feishu online document sync.
    Connections,
    /// AI Publish Templates.
    Agents,
}

impl PluginCategory {
    /// Categories in display order.
    pub const ALL: [Self; 3] = [Self::Publishing, Self::Connections, Self::Agents];

    /// Language-pack key for this category header.
    #[must_use]
    pub const fn title_key(self) -> &'static str {
        match self {
            Self::Publishing => "settings.plugins_category_publishing",
            Self::Connections => "settings.plugins_category_connections",
            Self::Agents => "settings.plugins_category_agents",
        }
    }

    /// Stable lowercase slug used by CLI and JSON output.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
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
    /// Static site publish targets sidebar (`site_publishing`).
    Publish,
}

/// Stable plugin identifiers persisted in [`PluginSettings`].
pub mod ids {
    /// Feishu online document sync.
    pub const FEISHU: &str = "feishu";
    /// Static site export, visibility, and publishing.
    pub const SITE_PUBLISHING: &str = "site_publishing";
    /// Content-addressed automatic backup and 3-way workspace sync (`pica-sync`).
    pub const BACKUP_SYNC: &str = "backup_sync";
    /// GitHub account, repository creation, and HTTPS auth.
    pub const GITHUB: &str = "github";
    /// GitHub Manager for published docs sites, repo files, sync overwrites, and Git branches.
    pub const GITHUB_MANAGER: &str = "github_manager";
    /// AI Markdown publish templates and writing prompts (`pica prompt` / `pica artifact`).
    pub const AI_PROMPTS: &str = "ai_prompts";
}

/// Unified contribution point slots shared by all 6 official built-in plugins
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

/// Complete canonical catalog of all 6 bundled official plugins.
pub const OFFICIAL_PLUGINS: &[PluginDescriptor] = &[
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
/// `github` and `github_manager` are `true`; the other 3 default to `false`). External packs, actions, and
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
    fn official_catalog_has_6_unique_entries_and_the_default_on_set() {
        assert_eq!(OFFICIAL_PLUGINS.len(), 6);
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
