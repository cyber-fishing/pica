//! Official plugin activation tracking and teardown coordination for `pica-rune-ui`.
//!
//! All 17 bundled official plugins live in [`pica_workbench::plugins`]. Toggling a
//! plugin at runtime takes effect immediately without restarting the app:
//! disabled plugins close owned pages, fall back hidden sidebar panels to Files,
//! retire plugin tasks, and stop plugin renderers/services.

use pica_settings::PluginSettings;
#[allow(unused_imports)]
pub(crate) use pica_workbench::plugins::{
    OFFICIAL_PLUGINS, PluginCategory, PluginDescriptor, WorkbenchPanel, action_available, ids,
    panel_available, plugin_by_id,
};

/// Computed effects when [`PluginSettings`] transitions from `previous` to `next`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PluginTransition {
    /// Plugin IDs that changed from enabled to disabled.
    pub disabled: Vec<&'static str>,
    /// Plugin IDs that changed from disabled to enabled.
    pub enabled: Vec<&'static str>,
    /// Whether syntax-highlighting caches should be cleared.
    pub clear_syntax_cache: bool,
    /// Whether math preview caches should be cleared.
    pub clear_math_cache: bool,
    /// Whether Mermaid caches should be cleared.
    pub clear_mermaid_cache: bool,
    /// Whether embedded/standalone media players should be stopped.
    pub stop_media_players: bool,
    /// Whether PDF tabs should be closed.
    pub close_pdf_tabs: bool,
    /// Whether the Agent Review page and live annotations should be closed.
    pub close_review_page: bool,
    /// Whether the Problems page and diagnostic scans should be closed.
    pub close_problems_page: bool,
    /// Whether Live-Attached MCP sessions should be terminated.
    pub stop_live_mcp: bool,
    /// Whether sidebar panels owned by disabled plugins need fallback to Files.
    pub fallback_sidebar: bool,
}

impl PluginTransition {
    /// Diffs `previous` and `next` plugin states into concrete runtime effects.
    #[must_use]
    pub(crate) fn compute(previous: &PluginSettings, next: &PluginSettings) -> Self {
        let mut out = Self::default();
        for plugin in OFFICIAL_PLUGINS {
            let was = previous.enabled(plugin.id);
            let now = next.enabled(plugin.id);
            if was && !now {
                out.disabled.push(plugin.id);
                if !plugin.panels.is_empty() {
                    out.fallback_sidebar = true;
                }
                match plugin.id {
                    ids::CODE_HIGHLIGHTING => out.clear_syntax_cache = true,
                    ids::MATH_PREVIEW => out.clear_math_cache = true,
                    ids::MERMAID => out.clear_mermaid_cache = true,
                    ids::MEDIA_PREVIEW | ids::NOTE_MEDIA => out.stop_media_players = true,
                    ids::PDF_READER => out.close_pdf_tabs = true,
                    ids::AGENT_REVIEW => out.close_review_page = true,
                    ids::MARKDOWN_CHECKS => out.close_problems_page = true,
                    ids::LIVE_MCP => out.stop_live_mcp = true,
                    _ => {}
                }
            } else if !was && now {
                out.enabled.push(plugin.id);
            }
        }
        out
    }

    /// Whether any plugin activation state changed.
    #[must_use]
    pub(crate) fn any_changed(&self) -> bool {
        !self.disabled.is_empty() || !self.enabled.is_empty()
    }

    /// Whether `plugin_id` transitioned from enabled to disabled.
    #[must_use]
    pub(crate) fn is_disabled(&self, plugin_id: &str) -> bool {
        self.disabled.contains(&plugin_id)
    }

    /// Whether `plugin_id` transitioned from disabled to enabled.
    #[must_use]
    pub(crate) fn is_enabled(&self, plugin_id: &str) -> bool {
        self.enabled.contains(&plugin_id)
    }
}

/// Whether fenced-code syntax highlighting is compiled in AND enabled in settings.
#[must_use]
pub(crate) fn syntax_highlighting_active(settings: &PluginSettings) -> bool {
    #[cfg(feature = "syntax-highlighting")]
    {
        settings.enabled(ids::CODE_HIGHLIGHTING)
    }
    #[cfg(not(feature = "syntax-highlighting"))]
    {
        let _ = settings;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabling_plugins_produces_exact_teardown_effects() {
        let before = pica_workbench::plugins::all_plugins_enabled();
        let mut after = before.clone();
        after.set_enabled(ids::PDF_READER, false);
        after.set_enabled(ids::LIVE_MCP, false);
        after.set_enabled(ids::MARKDOWN_CHECKS, false);
        after.set_enabled(ids::AGENT_REVIEW, false);

        let diff = PluginTransition::compute(&before, &after);
        assert!(diff.close_pdf_tabs);
        assert!(diff.stop_live_mcp);
        assert!(diff.close_problems_page);
        assert!(diff.close_review_page);
        assert!(diff.fallback_sidebar);
        assert!(!diff.clear_math_cache);
    }
}
