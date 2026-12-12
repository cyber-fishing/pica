//! Workspace-aware entry points for search and statistics.

use pica_buffer::TextSource;

use super::*;

/// Keep an arbitrary long selection or a regex from turning into a surprise query.
pub(crate) fn selection_query(
    doc: &pica_editor::DocumentSession,
    pane: &pica_editor::PaneState,
) -> Option<String> {
    let sel = pane.selections().primary();
    if sel.is_empty() || sel.end().get() - sel.start().get() > 1024 {
        return None;
    }
    let selected = doc.text().slice(sel.range());
    let query = selected.trim();
    (!query.is_empty() && !query.contains(['\r', '\n'])).then(|| query.to_owned())
}

impl WorkbenchState {
    /// True when the workbench has an open workspace AND `window_key` is in full Workspace mode.
    #[must_use]
    pub(crate) fn is_workspace_session(&self, window_key: &str) -> bool {
        self.has_workspace
            && self
                .windows
                .get(window_key)
                .is_some_and(|w| w.sub.session_mode.is_workspace())
    }

    pub(super) fn open_workspace_search(&mut self, window_key: &str, tx: &mut Tx) {
        self.show_workspace_search(window_key, None, tx);
    }

    pub(super) fn show_workspace_search(
        &mut self,
        window_key: &str,
        literal: Option<String>,
        tx: &mut Tx,
    ) {
        if !self.is_workspace_session(window_key) {
            return;
        }
        if self
            .with_window(window_key, |w| w.syntax_studio.is_open())
            .unwrap_or(false)
        {
            self.toast_info(
                window_key,
                crate::i18n::tr("status.search_outside_studio"),
                tx,
            );
            return;
        }
        self.with_window_ctx(window_key, |ctx| {
            if let Some(query) = literal {
                let search = ctx.window.search_host.search_mut();
                search.set_options(Default::default());
                search.set_query(query);
                ctx.window.search_host.schedule_search(ctx.workspace);
            } else if ctx.window.sub.active_surface == ActiveSurface::Document
                && let Some(id) = ctx.active_doc_id()
                && let Some(pid) = ctx.window.active_pane_id(id)
                && let Some(doc) = ctx.workspace.document(id)
                && let Some(pane) = doc.pane(pid)
                && let Some(query) = selection_query(doc, pane)
            {
                let search = ctx.window.search_host.search_mut();
                if search.options().regex {
                    search.toggle_regex();
                }
                search.set_query(query);
                ctx.window.search_host.schedule_search(ctx.workspace);
            }
            if ctx.window.settings_panel.is_open() {
                ctx.window.settings_panel.show_files = true;
            }
            ctx.window.focus_writing = false;
            ctx.window.search_open = true;
            ctx.window.sub.sidebar_collapsed = false;
            ctx.window.sub.sidebar_tab = SidebarTab::Search;
            ctx.window.sub.sync_visibility(ctx.workspace);
        });
        tx.focus(crate::workspace_search::SEARCH_FIELD_KEY, false);
    }
}

/// Opens Settings directly to the Usage & Workspace Statistics section and
/// scans only a folder workspace, reusing an existing snapshot.
pub(crate) fn open_statistics_section(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) {
    tx.focus_when_shown("settings-nav-statistics", false);
    state.app.usage_tracker.tick_activity(Instant::now(), true);
    state.with_window_ctx(window_key, |ctx| {
        ctx.window.sub.notifications.set_open(false);
        ctx.window.sub.tasks.set_page_visible(false);
        if ctx.window.sub.session_mode.is_workspace() {
            ctx.window.sub.workspace_stats.ensure_scanned();
        }
        let active_id = ctx.active_doc_id();
        let active_doc_name = active_id
            .and_then(|id| ctx.workspace.document_path(id))
            .map(|p| p.file_name().to_owned());
        let active_doc_stats = active_id.and_then(|id| {
            let doc = ctx.workspace.document(id)?;
            Some(
                ctx.window
                    .sub
                    .doc_word_stats
                    .get_or_compute_rope(id, doc.revision(), doc.text()),
            )
        });
        let snap = ctx.app.usage_tracker.snapshot(
            ctx.window.sub.workspace_stats.latest().cloned(),
            ctx.window.sub.workspace_stats.is_scanning(),
            ctx.window.sub.workspace_stats.is_gc_running(),
            ctx.window.sub.workspace_stats.is_collect_running(),
            ctx.window.sub.workspace_stats.is_empty_clean_running(),
            ctx.window.sub.workspace_stats.collect_progress().cloned(),
            ctx.window.settings_panel.media_collect_keep_originals(),
            active_doc_name,
            active_doc_stats,
        );
        ctx.window.settings_panel.set_usage_insights(snap);
        ctx.window
            .settings_panel
            .set_active_section(crate::settings_sections::SettingsSection::Statistics);
        ctx.window.settings_panel.set_open(true);
        ctx.window.sub.active_surface = ActiveSurface::Settings;
        ctx.window.sub.dock.open_singleton(PaneTab::Settings);
    });
}
