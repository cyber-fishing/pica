//! Route search hits to the current workspace or a dedicated comparison pane.
//! Loading can finish later, after a different tab, query, or pane wins focus.
use super::mode_dock::{DocumentClose, close_document_in_slot, close_split_pane_unchecked};
use super::{STAGED_OPEN_THRESHOLD_BYTES, activate_pane_tab, attach_document_in_slot, preview};
use crate::dock::{PaneSlotId, PaneTab};
use crate::state::{WindowHost, WindowState, WorkbenchError, WorkbenchState};
use crate::workspace_search::OpenRequest;
use pica_workspace::{DocumentId, OpenStart};
use rune::Tx;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Pair {
    pub(crate) source: PaneSlotId,
    pub(crate) peer: PaneSlotId,
}

pub(crate) struct SearchHit {
    id: DocumentId,
    pane: pica_editor::PaneId,
    revision: pica_buffer::Revision,
    highlights: pica_editor::FindHighlights,
}

impl WindowState {
    /// Open only the matching fold while the exact search selection survives.
    /// User selections, edits, and independent panes do not inherit this state.
    pub(crate) fn search_highlights(
        &self,
        id: DocumentId,
        slot: Option<PaneSlotId>,
        pane: &pica_editor::PaneState,
        revision: pica_buffer::Revision,
    ) -> pica_editor::FindHighlights {
        if !self.find.is_open()
            && let Some(hit) = &self.search_hit
            && hit.id == id
            && hit.revision == revision
            && Some(hit.pane) == self.pane_id_for_slot(slot, id)
            && hit.highlights.active_range() == Some(&pane.selections().primary().range())
        {
            return hit.highlights.clone();
        }
        self.find.highlights(pane, revision)
    }

    pub(crate) fn comparison_pair(&self) -> Option<Pair> {
        self.comparison.filter(|pair| {
            self.sub.dock.panes.contains_key(&pair.source)
                && self.sub.dock.panes.contains_key(&pair.peer)
        })
    }
}

pub(super) struct Request {
    focused: PaneSlotId,
    doc: Option<DocumentId>,
    alongside: bool,
    pair: Option<Pair>,
    search: u64,
    target: OpenRequest,
}

impl Request {
    // Discard obsolete worker results before they enter the document registry.
    pub(super) fn current(&self, w: &WindowState) -> bool {
        (w.search_open
            || (!w.sub.sidebar_collapsed && w.sub.sidebar_tab == super::SidebarTab::Search))
            && w.search_host.search().search_generation() == self.search
            && w.active_document_id() == self.doc
            && w.sub.dock.active_pane == self.focused
            && w.comparison_pair() == self.pair
            && (!self.alongside
                || self.pair.is_some()
                || (self.doc.is_some() && w.sub.dock.can_split()))
    }

    fn reveal(&self, state: &mut WorkbenchState, key: &str, id: DocumentId, tx: &mut Tx) {
        let Some(range) = &self.target.range else {
            return;
        };
        super::unfold_enclosing_at_offset(state, key, id, range.start);
        state.route(key, |w| {
            if w.window.find.is_open() {
                w.close_find();
            }
            w.select_buffer_range(range.clone(), false);
            if let Some(pane) = w.window.active_pane_id(id)
                && let Some(doc) = w.workspace.document(id)
                && doc
                    .pane(pane)
                    .is_some_and(|p| p.selections().primary().range() == *range)
            {
                w.window.search_hit = Some(SearchHit {
                    id,
                    pane,
                    revision: doc.revision(),
                    highlights: pica_editor::FindHighlights::single(range.clone()),
                });
            }
        });
        crate::view::scroll_to_caret_smooth(state, key, tx);
    }

    pub(super) fn attach(
        &self,
        state: &mut WorkbenchState,
        key: &str,
        id: DocumentId,
        tx: &mut Tx,
    ) -> Result<(), WorkbenchError> {
        let Some(w) = state.windows.get_mut(key) else {
            return Ok(());
        };
        if !self.alongside {
            let attached = w.pane.tabs().contains(id);
            super::finish_attaching_markdown_doc(
                state,
                key,
                id,
                &self.target.path,
                false,
                attached,
                true,
                self.target.range.is_none(),
                tx,
            )?;
            self.reveal(state, key, id, tx);
            return Ok(());
        }
        let previous =
            self.pair.and_then(
                |pair| match w.sub.dock.panes.get(&pair.peer)?.active_tab()? {
                    PaneTab::Document(id) => Some((pair.peer, *id)),
                    _ => None,
                },
            );
        let pair = if let Some(pair) = self.pair {
            pair
        } else {
            let edge = if w.sub.viewport_width - w.sub.sidebar_width < 900. {
                rune_kit::DockEdge::Bottom
            } else {
                rune_kit::DockEdge::Right
            };
            let Some(peer) = w.sub.dock.split_pane(self.focused, edge) else {
                return Err(WorkbenchError::Host(crate::i18n::tr("shell.pane_limit")));
            };
            Pair {
                source: self.focused,
                peer,
            }
        };
        if let Err(err) = attach_document_in_slot(
            state,
            key,
            pair.peer,
            id,
            Some(pica_editor::ProjectionPolicy::Reading),
        ) {
            if self.pair.is_none() {
                state.with_window_mut(key, |w| {
                    w.sub.dock.close_pane(pair.peer);
                    w.sub.dock.active_pane = self.focused;
                });
            }
            if state
                .workspace
                .document(id)
                .is_some_and(|d| d.pane_ids().next().is_none() && !d.is_dirty())
            {
                state.workspace.close_document(id);
            }
            return Err(err);
        }
        let tab = PaneTab::Document(id);
        state.with_window_mut(key, |w| {
            w.comparison = Some(pair);
            w.search_host.search_mut().did_compare();
        });
        if let Some((slot, old)) = previous
            && old != id
        {
            super::capture_outgoing_doc_scroll(state, key, slot, old, tx);
        }
        preview::open_tab(state, key, pair.peer, tab.clone(), true);
        activate_pane_tab(state, key, pair.peer, &tab, tx);
        if self.focused != pair.peer {
            super::restore_shown_pane_scroll(&state.windows[key], self.focused, tx);
        }
        if self.target.range.is_none() && previous != Some((pair.peer, id)) {
            super::restore_incoming_doc_scroll(state, key, pair.peer, id, tx);
        }
        self.reveal(state, key, id, tx);
        Ok(())
    }
}

pub(crate) fn open(
    state: &mut WorkbenchState,
    key: &str,
    target: &OpenRequest,
    alongside: bool,
    tx: &mut Tx,
) -> Result<(), WorkbenchError> {
    let Some(w) = state.windows.get_mut(key) else {
        return Ok(());
    };
    let request = Request {
        focused: w.sub.dock.active_pane,
        doc: w.active_document_id(),
        alongside: alongside || w.comparison_pair().is_some(),
        pair: w.comparison_pair(),
        search: w.search_host.search().search_generation(),
        target: target.clone(),
    };
    if !request.current(w) {
        return Ok(());
    }
    w.sub.begin_navigation();
    let id = match state.workspace.begin_open(&target.path)? {
        OpenStart::Ready(id) => id,
        OpenStart::Load(staged) => {
            if staged.byte_len() >= STAGED_OPEN_THRESHOLD_BYTES
                || (!state.isolated && !rune::is_headless())
            {
                w.sub
                    .stage_document(staged, request.alongside, false, false);
                if let Some(pending) = &mut w.sub.pending_open {
                    pending.search_request = Some(request);
                }
                return Ok(());
            }
            state.workspace.finish_open(staged.load()?)?
        }
    };
    request.attach(state, key, id, tx)
}

pub(crate) fn editor_escape(
    state: &mut WorkbenchState,
    event: &rune::KeyEvent,
    tx: &mut Tx,
) -> bool {
    if event.key != rune::Key::Escape || event.mods != rune::Mods::default() || tx.key_repeat() {
        return false;
    }
    let key = WorkbenchState::event_key(tx).to_owned();
    if state.windows.get(&key).is_some_and(|w| {
        let current = w.sub.dock.active_pane;
        w.comparison_pair()
            .is_some_and(|p| current == p.source || current == p.peer)
    }) {
        end(state, &key, tx);
        return true;
    }
    false
}

/// End only the temporary reading session. Tabs the user chose to keep, or
/// wrote in, belong to the workspace even after the comparison disappears.
pub(crate) fn end(state: &mut WorkbenchState, key: &str, tx: &mut Tx) {
    let Some(w) = state.windows.get_mut(key) else {
        return;
    };
    let Some(pair) = w.comparison_pair() else {
        return;
    };
    w.sub.begin_navigation();
    let source = &w.sub.dock.panes[&pair.source];
    let original = source.strip.active();
    let peer = &w.sub.dock.panes[&pair.peer];
    let tabs = peer.all_tabs();
    let preview = peer.preview().cloned();

    // First detach duplicate viewers and the untouched preview. A new
    // comment or agent draft also makes a document worth keeping.
    for tab in &tabs {
        let PaneTab::Document(id) = tab else { continue };
        let window = &state.windows[key];
        if window.sub.dock.panes[&pair.source].contains(tab)
            || (preview.as_ref() == Some(tab) && !preview::has_work(state, window, *id))
        {
            close_document_in_slot(state, key, pair.peer, *id, DocumentClose::ReplacePreview);
        }
    }
    state.with_window_mut(key, |w| {
        for tab in &tabs {
            w.sub.transfer_tab(tab, pair.peer, pair.source);
        }
        if let Some(handle) = original
            && let Some(pane) = w.sub.dock.panes.get_mut(&pair.source)
        {
            pane.strip.activate(handle);
        }
    });
    // All documents have now been kept or independently detached. Only
    // duplicate non-document viewers may still need ordinary cleanup.
    close_split_pane_unchecked(state, key, pair.peer, false);
    if let Some(w) = state.windows.get(key)
        && w.sub.dock.active_pane == pair.source
        && matches!(w.sub.dock.active_tab(), Some(PaneTab::Document(_)))
    {
        super::restore_shown_pane_scroll(w, pair.source, tx);
        tx.focus(w.active_editor_key(), false);
    }
}

#[cfg(test)]
mod tests;
