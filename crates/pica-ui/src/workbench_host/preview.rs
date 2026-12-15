//! Lifecycle of the single temporary tab in each pane.

use super::mode_dock::{DocumentClose, close_document_in_slot};
use super::{DocumentId, PaneTab, WorkbenchState};
use crate::dock::PaneSlotId;
use crate::state::WindowState;

pub(super) fn has_work(state: &WorkbenchState, w: &WindowState, id: DocumentId) -> bool {
    let sub = &w.sub;
    state
        .workspace
        .document(id)
        .is_some_and(|doc| doc.is_dirty())
        || state.workspace.is_saving(id)
        || state.app.save_flow.is_saving(id)
        || sub.autosave.is_conflicted(id)
        || sub.save_errors.contains_key(&id)
        || sub.recovery.has_pending(id)
        || sub
            .comments_panel
            .has_draft_for(id, sub.sidecar.active().map(|a| a.doc_id))
        || w.agent_instructions
            .get(&id)
            .is_some_and(|t| !t.text.is_empty())
        || state.app.inline_review.has_pending_for(id)
}

/// Replace only after a successful open, and only in the intended pane.
/// Dock tabs, the workspace and the viewer caches have different lifetimes.
pub(crate) fn open_tab(
    state: &mut WorkbenchState,
    key: &str,
    slot: PaneSlotId,
    tab: PaneTab,
    preview: bool,
) {
    let Some(w) = state.windows.get(key) else {
        return;
    };
    let Some(pane) = w.sub.dock.panes.get(&slot) else {
        return;
    };
    let protect = if preview
        && let Some(PaneTab::Document(id)) = pane.preview()
        && !pane.contains(&tab)
        && has_work(state, w, *id)
    {
        Some(*id)
    } else {
        None
    };
    let Some(w) = state.windows.get_mut(key) else {
        return;
    };
    let Some(pane) = w.sub.dock.panes.get_mut(&slot) else {
        return;
    };
    if let Some(id) = protect {
        pane.keep_preview(&PaneTab::Document(id));
    }
    match pane.open_tab(tab, preview, None) {
        Some(PaneTab::Document(id)) => {
            close_document_in_slot(state, key, slot, id, DocumentClose::ReplacePreview);
        }
        Some(PaneTab::Pdf(path)) => w.sub.remove_pdf_tab(slot, &path),
        Some(PaneTab::Resource(path)) => {
            let tab = PaneTab::Resource(path.clone());
            if !w.sub.dock.panes.values().any(|p| p.contains(&tab)) {
                w.sub.resource_tabs.remove(&path);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests;
