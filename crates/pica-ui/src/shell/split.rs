//! The horizontal pane topology: how many panes there can be, opening a new
//! one beside another, and what dropping a file or a tab on a pane does.

use gpui::{AppContext, Context, Window};
use pica_workspace::WorkspacePath;

use super::split_zones::{DropZone, Side};
use super::tab_bar::DraggedTab;
use super::{EditorPane, Open, PaneTab, ShellError, WorkbenchView};

/// The most horizontal panes a window holds.
pub(crate) const MAX_PANES: usize = 4;

/// The narrowest a pane may be dragged to.
pub(crate) const MIN_PANE_WIDTH: f32 = 160.0;

/// Where a file lands in a pane's tab strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TabSlot {
    /// Right after the active tab, like opening from the tree.
    AfterActive,
    /// Right before this tab.
    Before(PaneTab),
    /// Last.
    End,
}

impl Open {
    /// Whether one more pane fits.
    pub(crate) fn can_split(&self) -> bool {
        self.panes.len() < MAX_PANES
    }
}

impl WorkbenchView {
    /// Opens the active Markdown document or PDF in a new pane right of the
    /// active one, or moves focus to the next pane once the window holds
    /// [`MAX_PANES`]. Markdown editors share their session; PDF views keep
    /// independent scroll positions.
    pub fn split_right(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        let Some(tab) = open.active().all_tabs.active() else {
            return;
        };
        // Window-level pages each own one entity; splitting would only paint
        // the same state twice. They can still move between existing panes.
        if tab.is_window_page() {
            return;
        }
        if !open.can_split() {
            self.focus_next_pane(window, cx);
            return;
        }
        let pdf_path = match tab {
            PaneTab::Pdf(id) => open.pdf_path(id, cx),
            PaneTab::Document(_)
            | PaneTab::Resource(_)
            | PaneTab::Settings
            | PaneTab::Review
            | PaneTab::Folders
            | PaneTab::Problems => None,
        };
        let resource = match tab {
            PaneTab::Resource(id) => open.resource_path(id, cx).map(|path| {
                let position = open
                    .active_resource()
                    .and_then(|(_, view)| view.read(cx).position());
                (path, position)
            }),
            _ => None,
        };
        let source = open.active_pane;
        let Some(pane) = self.insert_pane(source, Side::Right, cx) else {
            return;
        };
        let result = match tab {
            PaneTab::Document(doc) => self
                .attach_editor_in(pane, doc, window, cx)
                .map(|()| self.activate_in_pane(pane, doc, window, cx)),
            PaneTab::Pdf(_) => match pdf_path {
                Some(path) => self.open_pdf_in_pane(pane, &path, None, window, cx),
                None => Err(ShellError::Path {
                    path: "PDF".into(),
                    reason: "the PDF is no longer open".to_owned(),
                }),
            },
            PaneTab::Resource(_) => match resource {
                Some((path, position)) => self.open_resource_in_pane(
                    pane,
                    &path,
                    TabSlot::AfterActive,
                    true,
                    super::resources::OpenSource::Split,
                    position,
                    window,
                    cx,
                ),
                None => Err(ShellError::Path {
                    path: "resource".into(),
                    reason: "the resource is no longer open".to_owned(),
                }),
            },
            // Returned above; window-level pages are never split.
            PaneTab::Settings | PaneTab::Review | PaneTab::Folders | PaneTab::Problems => return,
        };
        if let Err(error) = result {
            self.discard_pane(pane, cx);
            self.report(
                crate::i18n::text(
                    "documents.cannot_split",
                    &[("error".to_owned(), error.to_string())],
                    &format!("Cannot split the editor: {error}"),
                ),
                cx,
            );
        }
    }

    /// Moves keyboard focus to the next pane, wrapping around.
    pub fn focus_next_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        if open.panes.len() > 1 {
            let next = (open.active_pane + 1) % open.panes.len();
            self.focus_pane(next, window, cx);
        }
    }

    /// Inserts an empty pane on `side` of pane `beside` and returns its index,
    /// or `None` at the pane cap. The active pane stays the one it was; the
    /// panes start over from equal widths.
    pub(super) fn insert_pane(
        &mut self,
        beside: usize,
        side: Side,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        let open = self.open.as_mut()?;
        if !open.can_split() || beside >= open.panes.len() {
            return None;
        }
        let index = match side {
            Side::Left => beside,
            Side::Right => beside + 1,
        };
        open.panes.insert(index, EditorPane::new());
        if open.active_pane >= index {
            open.active_pane += 1;
        }
        open.pane_resize = cx.new(|_| crate::components::ResizableState::default());
        Some(index)
    }

    /// Closes `pane` when it has no tab left and other panes remain; the last
    /// pane may stay empty.
    pub(super) fn close_pane_if_empty(
        &mut self,
        pane: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let emptied = self
            .open
            .as_ref()
            .and_then(|open| open.panes.get(pane))
            .is_some_and(|target| target.all_tabs.is_empty());
        if emptied {
            self.close_pane_now(pane, window, cx);
        }
    }

    /// Removes a pane that never got its content (a failed open), without any
    /// question: it holds no document.
    pub(super) fn discard_pane(&mut self, pane: usize, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        if open.panes.len() <= 1 || pane >= open.panes.len() {
            return;
        }
        open.panes.remove(pane);
        open.active_pane = match open.active_pane {
            active if active > pane => active - 1,
            active if active == pane => pane.saturating_sub(1),
            active => active,
        }
        .min(open.panes.len() - 1);
        open.pane_resize = cx.new(|_| crate::components::ResizableState::default());
        self.retarget_panels(cx);
        cx.notify();
    }

    /// Opens the file at `path` in `pane` the way the tree opens it, with the
    /// tab at `slot`. A file already open in that pane is activated and moved.
    ///
    /// # Errors
    ///
    /// Returns the workspace or editor error when the file cannot be opened.
    pub(crate) fn open_in_pane(
        &mut self,
        pane: usize,
        path: &WorkspacePath,
        slot: TabSlot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), ShellError> {
        if path.is_pdf() {
            self.open_pdf_in_pane(pane, path, None, window, cx)?;
        } else if path.is_markdown() {
            let open = self.open.as_ref().ok_or(ShellError::NoWorkspace)?;
            let model = open.model.clone();
            let doc = model.update(cx, |model, _| model.session_mut().open_document(path))?;
            self.attach_editor_in(pane, doc, window, cx)?;
            self.activate_in_pane(pane, doc, window, cx);
        } else {
            self.open_resource_in_pane(
                pane,
                path,
                slot,
                true,
                super::resources::OpenSource::DragDrop,
                None,
                window,
                cx,
            )?;
            cx.notify();
            return Ok(());
        }
        if let Some(open) = self.open.as_mut()
            && let Some(target) = open.panes.get_mut(pane)
            && let Some(tab) = target.all_tabs.active()
        {
            match slot {
                TabSlot::AfterActive => {}
                TabSlot::Before(before) => target.move_tab_before(tab, Some(before)),
                TabSlot::End => target.move_tab_before(tab, None),
            }
        }
        cx.notify();
        Ok(())
    }

    /// Opens a file dropped on the tab strip of `pane`.
    pub(crate) fn open_dropped_file(
        &mut self,
        path: &WorkspacePath,
        pane: usize,
        slot: TabSlot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(error) = self.open_in_pane(pane, path, slot, window, cx) {
            self.report_cannot_open(path, &error, cx);
        }
    }

    /// Opens a file dropped on the body of `pane`: in the pane itself for the
    /// centre, in a new pane on its side for an edge.
    pub(crate) fn open_dropped_file_on_body(
        &mut self,
        path: &WorkspacePath,
        pane: usize,
        zone: DropZone,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(side) = zone.side() else {
            self.open_dropped_file(path, pane, TabSlot::AfterActive, window, cx);
            return;
        };
        let Some(created) = self.insert_pane(pane, side, cx) else {
            self.open_dropped_file(path, pane, TabSlot::AfterActive, window, cx);
            return;
        };
        if let Err(error) = self.open_in_pane(created, path, TabSlot::AfterActive, window, cx) {
            self.discard_pane(created, cx);
            self.report_cannot_open(path, &error, cx);
        }
    }

    /// Moves a dragged tab onto the body of `pane`: into the pane for the
    /// centre, into a new pane on its side for an edge.
    pub(super) fn drop_tab_on_body(
        &mut self,
        dragged: &DraggedTab,
        pane: usize,
        zone: DropZone,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(side) = zone.side() else {
            if dragged.pane != pane {
                self.move_tab(dragged.pane, dragged.tab, pane, None, window, cx);
            }
            return;
        };
        let Some(open) = self.open.as_ref() else {
            return;
        };
        let Some(source) = open.panes.get(dragged.pane).map(|source| source.id) else {
            return;
        };
        let alone = open.panes[dragged.pane].all_tabs.tabs().len() <= 1;
        if alone && dragged.pane == pane {
            return;
        }
        let Some(created) = self.insert_pane(pane, side, cx) else {
            return;
        };
        let Some(created_id) = self
            .open
            .as_ref()
            .and_then(|open| open.panes.get(created))
            .map(|created| created.id)
        else {
            return;
        };
        let from = self
            .open
            .as_ref()
            .and_then(|open| open.pane_index(source))
            .unwrap_or(dragged.pane);
        self.move_tab(from, dragged.tab, created, None, window, cx);
        // Moving the last tab out closes its pane, which can shift the new
        // pane's index; follow it by identity. It stays empty only when the
        // move failed.
        let unused = self.open.as_ref().and_then(|open| {
            let index = open.pane_index(created_id)?;
            open.panes[index].all_tabs.is_empty().then_some(index)
        });
        if let Some(index) = unused {
            self.discard_pane(index, cx);
        }
    }

    pub(super) fn report_cannot_open(
        &mut self,
        path: &WorkspacePath,
        error: &ShellError,
        cx: &mut Context<Self>,
    ) {
        self.report(
            crate::i18n::text(
                "documents.cannot_open",
                &[
                    ("path".to_owned(), path.to_string()),
                    ("error".to_owned(), error.to_string()),
                ],
                &format!("Cannot open {path}: {error}"),
            ),
            cx,
        );
    }
}
