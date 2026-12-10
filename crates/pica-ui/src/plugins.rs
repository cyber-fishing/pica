//! Official plugin activation tracking and teardown coordination for `pica-ui`.
//!
//! All 17 bundled official plugins live in [`pica_workbench::plugins`]. Toggling a
//! plugin at runtime takes effect immediately without restarting the app:
//! disabled plugins close owned pages, fall back hidden sidebar panels to Files,
//! retire plugin tasks, and stop plugin renderers/services.

use pica_settings::PluginSettings;
use pica_workbench::plugin_host::{PluginUiNode, UiTone};
#[allow(unused_imports)]
pub(crate) use pica_workbench::plugins::{
    OFFICIAL_PLUGINS, PluginCategory, PluginDescriptor, WorkbenchPanel, action_available, ids,
    panel_available, plugin_by_id,
};
use rune::{Color, El, col, row, text};

use crate::theme::WorkbenchTheme;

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

/// Maps a declarative [`UiTone`] onto native Pica [`WorkbenchTheme`] tokens.
#[must_use]
pub(crate) fn plugin_tone_color(tone: UiTone, theme: WorkbenchTheme) -> Color {
    match tone {
        UiTone::Default => theme.ink,
        UiTone::Muted => theme.muted,
        UiTone::Accent => theme.accent,
        UiTone::Success => theme.saved,
        UiTone::Warning => theme.warning,
        UiTone::Danger => theme.error,
    }
}

/// Renders a Layer 1 plugin's declarative [`PluginUiNode`] tree directly into
/// native Rune UI elements — zero WebView, unified typography and theme tokens.
#[must_use]
pub(crate) fn render_plugin_ui_node(node: &PluginUiNode, theme: WorkbenchTheme) -> El {
    match node {
        PluginUiNode::Card {
            title,
            subtitle,
            badge,
            tone,
            children,
        } => {
            let accent = plugin_tone_color(*tone, theme);
            let mut header = row().w_full().items_center().justify_between().gap(8.0);
            let mut title_col = col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(text(title.clone()).font(theme.ui).color(theme.ink));
            if let Some(sub) = subtitle {
                title_col =
                    title_col.child(text(sub.clone()).font(theme.detail).color(theme.muted));
            }
            header = header.child(title_col);
            if let Some(badge_text) = badge {
                header = header.child(
                    row()
                        .px(7.0)
                        .py(2.0)
                        .radius(999.0)
                        .fill(accent.alpha(0.14))
                        .border(1.0, accent.alpha(0.4))
                        .child(text(badge_text.clone()).font(theme.detail).color(accent)),
                );
            }
            let mut card = col()
                .w_full()
                .px(12.0)
                .py(10.0)
                .gap(6.0)
                .radius(8.0)
                .fill(theme.paper)
                .border(1.0, accent.alpha(0.45))
                .child(header);
            for child in children {
                card = card.child(render_plugin_ui_node(child, theme));
            }
            card
        }
        PluginUiNode::List { items } => {
            let mut list = col().w_full().gap(4.0);
            for item in items {
                list = list.child(render_plugin_ui_node(item, theme));
            }
            list
        }
        PluginUiNode::Row { children } => {
            let mut r = row().w_full().items_center().gap(6.0);
            for child in children {
                r = r.child(render_plugin_ui_node(child, theme));
            }
            r
        }
        PluginUiNode::Text {
            content,
            tone,
            bold,
        } => {
            let font = if *bold { theme.ui } else { theme.detail };
            text(content.clone())
                .font(font)
                .color(plugin_tone_color(*tone, theme))
                .wrap_anywhere()
        }
        PluginUiNode::Badge { label, tone } => {
            let color = plugin_tone_color(*tone, theme);
            row()
                .px(7.0)
                .py(2.0)
                .radius(999.0)
                .fill(color.alpha(0.12))
                .border(1.0, color.alpha(0.35))
                .child(text(label.clone()).font(theme.detail).color(color))
        }
        PluginUiNode::Button { id, label, .. } => row()
            .key(format!("plugin-ui-btn-{id}"))
            .px(10.0)
            .py(4.0)
            .radius(6.0)
            .fill(theme.raised)
            .border(1.0, theme.rule)
            .child(text(label.clone()).font(theme.detail).color(theme.accent)),
        PluginUiNode::KeyValue { key, value, tone } => row()
            .w_full()
            .items_center()
            .justify_between()
            .gap(8.0)
            .child(text(key.clone()).font(theme.detail).color(theme.muted))
            .child(
                text(value.clone())
                    .font(theme.detail)
                    .color(plugin_tone_color(*tone, theme)),
            ),
        PluginUiNode::MarkdownFragment { markdown } => text(markdown.clone())
            .font(theme.detail)
            .color(theme.ink)
            .wrap_anywhere(),
        PluginUiNode::Svg { width, height, .. } => row()
            .px(8.0)
            .py(4.0)
            .radius(4.0)
            .fill(theme.sunken)
            .border(1.0, theme.rule)
            .child(
                text(format!("SVG {width}×{height}"))
                    .font(theme.detail)
                    .color(theme.muted),
            ),
    }
}

/// Formats a byte count cleanly for plugin observability badges (`0 B`, `4.2 KB`, `1.5 MB`).
#[must_use]
pub(crate) fn format_plugin_bytes(bytes: usize) -> String {
    if bytes == 0 {
        "0 B".to_owned()
    } else if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", (bytes as f64) / 1024.0)
    } else {
        format!("{:.2} MB", (bytes as f64) / (1024.0 * 1024.0))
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
        after.set_enabled(ids::MARKDOWN_CHECKS, false);
        after.set_enabled(ids::AGENT_REVIEW, false);

        let diff = PluginTransition::compute(&before, &after);
        assert!(diff.close_pdf_tabs);
        assert!(diff.close_problems_page);
        assert!(diff.close_review_page);
        assert!(diff.fallback_sidebar);
        assert!(!diff.clear_math_cache);
    }
}
