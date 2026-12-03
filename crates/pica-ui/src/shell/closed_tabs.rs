//! Reopening the most recently closed tab, in the pane it was closed from.

use gpui::{Context, Window};

use super::navigation::{Location, Spot};
use super::staged_open::StagedIntent;
use super::{PaneTab, WorkbenchView};
use crate::editor::ViewPosition;

#[derive(Clone, Debug)]
pub(super) enum ClosedView {
    Markdown(ViewPosition, pica_editor::ProjectionPolicy),
    Pdf(pica_settings::PdfPosition),
}

/// A tab that was closed: its pane, file and position.
#[derive(Clone, Debug)]
pub(super) struct ClosedTab {
    /// The identity of the pane it was in; indices shift as panes close.
    pub(super) pane_id: u64,
    pub(super) place: Location,
    pub(super) view: Option<ClosedView>,
}

impl WorkbenchView {
    /// Remembers `tab` of `pane` so Reopen Closed Tab can bring it back. Call
    /// it while the tab is still open, so its position is current.
    pub(super) fn remember_closed(&mut self, pane: usize, tab: PaneTab, cx: &gpui::App) {
        let Some(target) = self
            .open
            .as_ref()
            .and_then(|open| open.panes.get(pane))
            .filter(|pane| pane.preview_tab != Some(tab))
        else {
            return;
        };
        let Some(place) = self
            .tab_path(tab, cx)
            .and_then(|path| self.live_location(&path, Some(pane), cx))
        else {
            return;
        };
        let view = match tab {
            PaneTab::Document(doc) if place.path.is_markdown() => {
                target.editors.get(&doc).map(|editor| {
                    ClosedView::Markdown(
                        editor.read(cx).view_position(cx),
                        editor.read(cx).projection(cx),
                    )
                })
            }
            PaneTab::Pdf(id) => target
                .pdfs
                .get(&id)
                .map(|pdf| ClosedView::Pdf(pdf.read(cx).view_position())),
            _ => None,
        };
        self.nav.closed.push(ClosedTab {
            pane_id: target.id,
            place,
            view,
        });
    }

    /// Remembers every tab of `pane`, which is about to close with them.
    pub(super) fn remember_pane_closed(&mut self, pane: usize, cx: &gpui::App) {
        let tabs = self
            .open
            .as_ref()
            .and_then(|open| open.panes.get(pane))
            .map(|pane| pane.all_tabs.tabs().to_vec())
            .unwrap_or_default();
        for tab in tabs {
            self.remember_closed(pane, tab, cx);
        }
    }

    /// Reopens the most recently closed tab whose file still exists, in the
    /// pane it was closed from (the active pane when that is gone), at the
    /// position it had.
    pub fn reopen_closed_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        let model = open.model.read(cx);
        let reopened = self
            .nav
            .closed
            .pop_usable(|closed| model.session().absolute(&closed.place.path).is_file());
        let Some(closed) = reopened else {
            return;
        };
        let previous = open.active_pane;
        let pane = open.pane_index(closed.pane_id).unwrap_or(previous);
        let place = closed.place.clone();
        let result = match place.spot {
            Spot::Page(page) => self
                .open_pdf_in_pane(pane, &place.path, Some(page), window, cx)
                .map(|()| {
                    if let Some(ClosedView::Pdf(position)) = &closed.view
                        && let Some(pdf) = self.active_pdf().cloned()
                    {
                        pdf.update(cx, |pdf, cx| pdf.restore_view_position(position, cx));
                    }
                    self.nav.history.update_current(place.clone());
                }),
            Spot::Resource { position } => self.open_resource_in_pane(
                pane,
                &place.path,
                super::split::TabSlot::AfterActive,
                true,
                super::resources::OpenSource::ReopenClosed,
                position,
                window,
                cx,
            ),
            Spot::Caret { offset, line } if !place.path.is_markdown() => self
                .open_resource_offset_in_pane(
                    pane,
                    &place.path,
                    offset,
                    line,
                    super::resources::OpenSource::ReopenClosed,
                    window,
                    cx,
                ),
            Spot::Caret { .. } => {
                match self.open_staged(
                    pane,
                    &place.path,
                    StagedIntent::Reopen(closed.clone()),
                    window,
                    cx,
                ) {
                    Ok(true) => return,
                    Ok(false) => {
                        if let Some(open) = self.open.as_mut() {
                            open.active_pane = pane;
                        }
                        self.open_file(&place.path, None, window, cx).map(|_| {
                            self.restore_closed_markdown(&closed, window, cx);
                        })
                    }
                    Err(error) => Err(error),
                }
            }
        };
        match result {
            Ok(()) => self.note_opened(&place.path),
            Err(error) => {
                if let Some(open) = self.open.as_mut() {
                    open.active_pane = previous.min(open.panes.len().saturating_sub(1));
                }
                self.nav.closed.push(closed);
                self.report_cannot_open(&place.path, &error, cx);
            }
        }
    }

    pub(super) fn restore_closed_markdown(
        &mut self,
        closed: &ClosedTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ClosedView::Markdown(position, projection)) = &closed.view
            && let Some(editor) = self.active_editor().cloned()
        {
            editor.update(cx, |editor, cx| {
                editor.set_projection(*projection, cx);
                editor.restore_view_position(position, cx);
            });
        } else if let Spot::Caret { offset, .. } = closed.place.spot {
            self.place_caret(offset, true, window, cx);
        }
    }

    pub(super) fn remember_failed_reopen(&mut self, closed: ClosedTab) {
        self.nav.closed.push(closed);
    }
}
