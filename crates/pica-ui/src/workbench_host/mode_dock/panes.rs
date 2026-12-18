//! Splitting duplicates an independent view. Only dragging moves a tab.

use pica_workbench::plugins::ids as plugin_ids;
use rune::Tx;

use super::dock_tabs::{attach_document_in_slot, close_split_pane_unchecked};
use crate::dock::{PaneSlotId, PaneTab};
use crate::state::WorkbenchState;
use crate::workbench_host::{
    SavedDocScroll, WindowSubsystems, activate_pane_tab, capture_outgoing_doc_scroll,
    mark_session_dirty, restore_incoming_doc_scroll, restore_shown_pane_scroll,
};

impl WindowSubsystems {
    /// Transfer the tab, its viewer and remembered viewport together.
    pub(in crate::workbench_host) fn transfer_tab(
        &mut self,
        tab: &PaneTab,
        from: crate::dock::PaneSlotId,
        to: crate::dock::PaneSlotId,
    ) -> bool {
        let visible_y = self
            .dock
            .panes
            .get(&from)
            .filter(|pane| pane.active_tab() == Some(tab))
            .map(|pane| pane.scroll_y.get());
        if !self.dock.move_tab(tab.clone(), from, to) {
            return false;
        }
        match tab {
            PaneTab::Pdf(path) => self.move_pdf_tab(from, to, path),
            PaneTab::Resource(path) => self.move_resource_tab(from, to, path),
            PaneTab::Document(id) => {
                let stored = self.saved_doc_scroll_anchors.remove(&(from, *id));
                let shown = visible_y.map(|fallback_y| SavedDocScroll {
                    virtual_anchor: None,
                    fallback_y,
                });
                if let Some(saved) = shown.or(stored) {
                    self.saved_doc_scroll_anchors.insert((to, *id), saved);
                }
            }
            _ => {}
        }
        true
    }
}

/// A duplicate in the destination already has its own caret, scroll and mode.
/// Focus that copy without destroying either viewer.
pub(crate) fn move_tab(
    state: &mut WorkbenchState,
    key: &str,
    from: PaneSlotId,
    tab: PaneTab,
    to: PaneSlotId,
    tx: &mut Tx,
) {
    let Some(w) = state.windows.get(key) else {
        return;
    };
    let dock = &w.sub.dock;
    if from == to || !dock.panes.get(&from).is_some_and(|p| p.contains(&tab)) {
        return;
    }
    let Some(dest) = dock.panes.get(&to) else {
        return;
    };
    if dest.contains(&tab) {
        activate_pane_tab(state, key, to, &tab, tx);
        return;
    }
    let active = dock.active_pane;
    let leaving = dock.panes[&from].active_tab() == Some(&tab);
    if let Some(PaneTab::Document(id)) = dest.active_tab() {
        capture_outgoing_doc_scroll(state, key, to, *id, tx);
    }
    let Some(w) = state.windows.get_mut(key) else {
        return;
    };
    if !w.sub.transfer_tab(&tab, from, to) {
        return;
    }
    if w.sub.dock.panes[&from].tab_count() == 0 {
        close_split_pane_unchecked(state, key, from, false);
        if let Some(w) = state.windows.get(key) {
            for &pane_slot in w.sub.dock.panes.keys() {
                restore_shown_pane_scroll(w, pane_slot, tx);
            }
        }
    } else if leaving && let Some(&PaneTab::Document(id)) = w.sub.dock.panes[&from].active_tab() {
        restore_incoming_doc_scroll(state, key, from, id, tx);
    }
    activate_pane_tab(state, key, to, &tab, tx);
    if active != to && !(active == from && leaving) {
        restore_shown_pane_scroll(&state.windows[key], active, tx);
    }
    if let PaneTab::Document(id) = tab {
        restore_incoming_doc_scroll(state, key, to, id, tx);
    }
    mark_session_dirty(state, key);
}

pub(crate) fn split_tab_right(
    state: &mut WorkbenchState,
    key: &str,
    slot: PaneSlotId,
    tab: &PaneTab,
    tx: &mut Tx,
) {
    let Some(w) = state.windows.get_mut(key) else {
        return;
    };
    let previous = w.sub.dock.active_pane;
    let Some(source) = w.sub.dock.panes.get(&slot).filter(|p| p.contains(tab)) else {
        return;
    };
    if tab.is_singleton() {
        return;
    }
    let shown = source.active_tab() == Some(tab);
    let y = if shown {
        source.scroll_y.get()
    } else if let PaneTab::Document(id) = tab {
        w.sub
            .saved_doc_scroll_anchors
            .get(&(slot, *id))
            .map_or(0., |s| s.fallback_y)
    } else {
        0.
    };
    let Some(new_slot) = w.sub.dock.split_pane(slot, rune_kit::DockEdge::Right) else {
        state.toast_info(key, crate::i18n::tr("shell.pane_limit"), tx);
        return;
    };
    match tab {
        PaneTab::Document(id) => {
            let source = w.pane_id_for_slot(Some(slot), *id);
            let copy = source
                .and_then(|pid| state.workspace.document(*id)?.pane(pid))
                .map(|pane| (pane.projection(), pane.selections().clone()));
            let result =
                attach_document_in_slot(state, key, new_slot, *id, copy.as_ref().map(|p| p.0));
            let pid = match result {
                Ok(pid) => pid,
                Err(err) => {
                    state.with_window_mut(key, |w| {
                        w.sub.dock.close_pane(new_slot);
                        w.sub.dock.active_pane = previous;
                    });
                    state.toast_error(key, err.to_string(), tx);
                    return;
                }
            };
            if let Some((_, selections)) = copy
                && let Some(pane) = state
                    .workspace
                    .document_mut(*id)
                    .and_then(|doc| doc.pane_mut(pid))
            {
                pane.set_selections(selections);
            }
            state.with_window_mut(key, |w| {
                if source.is_some_and(|p| w.sub.expanded_frontmatter.contains(&(*id, p))) {
                    w.sub.expanded_frontmatter.insert((*id, pid));
                }
            });
        }
        PaneTab::Pdf(path) => {
            let root = state.workspace.root().to_path_buf();
            w.sub.split_pdf_to_slot(
                slot,
                new_slot,
                root,
                path.clone(),
                &state.app.islands.budget,
            );
        }
        PaneTab::Resource(path) => {
            let root = state.workspace.root().to_path_buf();
            let ws_cfg = *state.workspace.config();
            let media_enabled = w
                .settings_panel
                .applied_settings()
                .plugins
                .enabled(plugin_ids::MEDIA_PREVIEW);
            w.sub
                .split_resource_to_slot(new_slot, root, ws_cfg, path.clone(), media_enabled);
        }
        _ => {}
    }
    state.with_window_mut(key, |w| {
        if let Some(pane) = w.sub.dock.panes.get_mut(&new_slot) {
            pane.open_tab(tab.clone(), false, None);
            pane.scroll_y.set(y);
        }
        // Activate through the same path as a click so both viewport keys
        // and any active composition follow the selected view.
        w.sub.dock.active_pane = previous;
    });
    activate_pane_tab(state, key, new_slot, tab, tx);
    mark_session_dirty(state, key);
}

#[cfg(test)]
mod tests;
