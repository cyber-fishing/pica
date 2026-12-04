//! Back and forward: the places the user has been in this window, recorded as
//! they move between documents and PDFs and make large jumps inside one.
//!
//! A place is a file and a position in it (caret and line, or PDF page).
//! Caret offsets are not mapped through later edits; going back clamps the
//! stored offset to the document as it is then.

use std::time::Duration;

use gpui::{Context, Entity, InteractiveElement, MouseButton, NavigationDirection, Window};
use pica_buffer::{BufferOffset, Rope, SelectionSet};
use pica_workspace::{DocumentId, WorkspacePath};

use super::WorkbenchView;
use super::closed_tabs::ClosedTab;
use super::history::{CLOSED_CAP, ClosedStack, HISTORY_CAP, History, Place};
use crate::editor::EditorView;
use crate::keymap::{GoBack, GoForward, ReopenClosedTab};
use crate::pdf::PdfView;

/// A caret move of more than this many lines is a place of its own.
const BIG_JUMP_LINES: u32 = 10;

/// Where in a file a place is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Spot {
    /// A caret in a Markdown document.
    Caret {
        offset: BufferOffset,
        /// The zero-based line of `offset` when the place was recorded.
        line: u32,
    },
    /// A one-based PDF page.
    Page(usize),
    /// A read-only resource. Only media has a meaningful position; playback
    /// ticks never create history entries of their own.
    Resource { position: Option<Duration> },
}

/// A file and a position in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Location {
    pub(super) path: WorkspacePath,
    pub(super) spot: Spot,
}

impl Place for Location {
    fn same_place(&self, other: &Self) -> bool {
        self.path == other.path
            && match (self.spot, other.spot) {
                (Spot::Caret { line: a, .. }, Spot::Caret { line: b, .. }) => a == b,
                (Spot::Page(a), Spot::Page(b)) => a == b,
                (Spot::Resource { .. }, Spot::Resource { .. }) => true,
                _ => false,
            }
    }
}

/// A writing position tracked through edits while a proposal is open.
pub(super) struct ReviewOrigin {
    pub(super) pane: u64,
    pub(super) place: Location,
    pub(super) track: Option<(DocumentId, pica_editor::TrackId)>,
}

/// Everything the workbench remembers to navigate by.
pub(super) struct Navigation {
    pub(super) review_origin: Option<ReviewOrigin>,
    pub(super) history: History<Location>,
    pub(super) closed: ClosedStack<ClosedTab>,
    /// The file the tree last followed, so unrelated retargets (a link click,
    /// a pane closing) leave the tree as the user has it.
    followed: Option<WorkspacePath>,
    /// Going back or forward is moving the view; nothing it causes is a new
    /// place.
    pub(super) replaying: bool,
}

impl Navigation {
    /// Points every remembered place under `from` at `to` after a rename.
    pub(super) fn rebase(&mut self, from: &WorkspacePath, to: &WorkspacePath) {
        let moved = |path: &mut WorkspacePath| {
            if let Some(rebased) = path.rebase(from, to) {
                *path = rebased;
            }
        };
        if let Some(origin) = &mut self.review_origin {
            moved(&mut origin.place.path);
        }
        self.history.edit_places(|place| moved(&mut place.path));
        self.closed
            .edit_items(|closed| moved(&mut closed.place.path));
        if let Some(path) = self.followed.as_mut() {
            moved(path);
        }
    }

    pub(super) fn new() -> Self {
        Self {
            history: History::new(HISTORY_CAP),
            closed: ClosedStack::new(CLOSED_CAP),
            followed: None,
            review_origin: None,
            replaying: false,
        }
    }
}

/// Wires the navigation actions and the mouse's back and forward buttons onto
/// the workbench root.
pub(super) fn handle_navigation<E: InteractiveElement>(
    root: E,
    cx: &mut Context<WorkbenchView>,
) -> E {
    root.on_action(cx.listener(|this, _: &GoBack, window, cx| this.go_back(window, cx)))
        .on_action(cx.listener(|this, _: &GoForward, window, cx| this.go_forward(window, cx)))
        .on_action(cx.listener(|this, _: &ReopenClosedTab, window, cx| {
            this.reopen_closed_tab(window, cx);
        }))
        .on_mouse_down(
            MouseButton::Navigate(NavigationDirection::Back),
            cx.listener(|this, _, window, cx| this.go_back(window, cx)),
        )
        .on_mouse_down(
            MouseButton::Navigate(NavigationDirection::Forward),
            cx.listener(|this, _, window, cx| this.go_forward(window, cx)),
        )
}

/// The zero-based line of `offset`.
fn line_of(text: &Rope, offset: BufferOffset) -> u32 {
    text.offset_to_point(offset.min(text.end())).row
}

impl WorkbenchView {
    /// The place of an open editor.
    fn editor_location(
        &self,
        doc: DocumentId,
        editor: &Entity<EditorView>,
        cx: &gpui::App,
    ) -> Option<Location> {
        let model = self.open.as_ref()?.model.read(cx);
        let path = model.session().document_path(doc)?.clone();
        let offset = editor.read(cx).selections(cx).primary().head;
        let line = line_of(model.document(doc)?.text(), offset);
        Some(Location {
            path,
            spot: Spot::Caret { offset, line },
        })
    }

    /// The place of a PDF view. While the file is still loading it has no
    /// page yet; the page the history already holds for it stands in.
    fn pdf_location(&self, pdf: &Entity<PdfView>, cx: &gpui::App) -> Option<Location> {
        let pdf = pdf.read(cx);
        let path = pdf.path().clone();
        let remembered = match self.nav.history.current() {
            Some(Location {
                path: known,
                spot: Spot::Page(page),
            }) if *known == path => Some(*page),
            _ => None,
        };
        Some(Location {
            path,
            spot: Spot::Page(pdf.current_page().or(remembered).unwrap_or(1)),
        })
    }

    /// The place of a standalone resource. Binary and image pages retain no
    /// position; a media page remembers its latest paused/playing position.
    fn resource_location(
        &self,
        resource: &Entity<crate::resource::ResourceView>,
        cx: &gpui::App,
    ) -> Option<Location> {
        let resource = resource.read(cx);
        Some(Location {
            path: resource.path().clone(),
            spot: Spot::Resource {
                position: resource.position(),
            },
        })
    }

    /// Where the user is now: the active tab's file and position. `None` for
    /// the settings tab and when nothing is open.
    pub(super) fn current_location(&self, cx: &gpui::App) -> Option<Location> {
        let open = self.open.as_ref()?;
        if let Some(doc) = open.active_document() {
            return self.editor_location(doc, open.active_editor()?, cx);
        }
        if let Some((_, resource)) = open.active_resource() {
            return self.resource_location(resource, cx);
        }
        self.pdf_location(open.active_pdf()?.1, cx)
    }

    /// The live position in `path`: in pane `pane` when given, otherwise
    /// wherever it is open, preferring the active pane.
    pub(super) fn live_location(
        &self,
        path: &WorkspacePath,
        pane: Option<usize>,
        cx: &gpui::App,
    ) -> Option<Location> {
        let open = self.open.as_ref()?;
        if let Some(doc) = open.model.read(cx).session().find_open(path) {
            let editor = match pane {
                Some(pane) => open.panes.get(pane)?.editors.get(&doc),
                None => open.editor(doc),
            };
            if let Some(editor) = editor {
                return self.editor_location(doc, editor, cx);
            }
        }
        if let Some(id) = open.resource_paths.get(path) {
            let resource = match pane {
                Some(pane) => open.panes.get(pane)?.resources.get(id),
                None => open.panes.iter().find_map(|pane| pane.resources.get(id)),
            };
            if let Some(resource) = resource {
                return self.resource_location(resource, cx);
            }
        }
        let id = open.pdf_paths.get(path)?;
        let pdf = match pane {
            Some(pane) => open.panes.get(pane)?.pdfs.get(id)?,
            None => open.panes.iter().find_map(|pane| pane.pdfs.get(id))?,
        };
        self.pdf_location(pdf, cx)
    }

    /// Runs after the active tab may have changed: records the arrival as a
    /// place and lets the file tree follow.
    pub(super) fn on_active_tab_changed(&mut self, cx: &mut Context<Self>) {
        self.autosave_on_focus_move(cx);
        self.note_location(cx);
        let path = self.current_location(cx).map(|place| place.path);
        if path.is_none() || path == self.nav.followed {
            return;
        }
        if let Some(open) = &self.open {
            open.files
                .update(cx, |files, cx| files.follow(path.as_ref(), cx));
        }
        self.nav.followed = path;
    }

    pub(super) fn note_location(&mut self, cx: &gpui::App) {
        if self.active_is_preview() {
            return;
        }
        let Some(now) = self.current_location(cx) else {
            return;
        };
        if self.nav.replaying {
            self.nav.history.update_current(now);
            return;
        }
        match self.nav.history.current().cloned() {
            Some(current) if current.path == now.path => self.nav.history.update_current(now),
            current => {
                if let Some(left) =
                    current.and_then(|place| self.live_location(&place.path, None, cx))
                {
                    self.nav.history.update_current(left);
                }
                self.nav.history.visit(now);
            }
        }
    }

    /// Follows the caret of the active editor: small moves refine the
    /// current place, a large one starts a new place.
    pub(super) fn note_caret_moved(&mut self, editor: &Entity<EditorView>, cx: &gpui::App) {
        if self.nav.replaying || self.active_is_preview() || self.active_editor() != Some(editor) {
            return;
        }
        let Some(now) = self
            .active_document()
            .and_then(|doc| self.editor_location(doc, editor, cx))
        else {
            return;
        };
        let jumped = match (self.nav.history.current(), now.spot) {
            (
                Some(Location {
                    path,
                    spot: Spot::Caret { line: before, .. },
                }),
                Spot::Caret { line, .. },
            ) if *path == now.path => Some(line.abs_diff(*before) > BIG_JUMP_LINES),
            _ => None,
        };
        match jumped {
            Some(true) => self.nav.history.visit(now),
            Some(false) => self.nav.history.update_current(now),
            None => {}
        }
    }

    /// Records the move the user just made to a chosen spot (a heading link,
    /// an outline entry, a search hit).
    pub(super) fn note_jump(&mut self, cx: &gpui::App) {
        if self.nav.replaying {
            return;
        }
        let Some(now) = self.current_location(cx) else {
            return;
        };
        self.nav.history.visit(now);
    }

    /// Records an internal PDF link as a jump: the page left is stored as the
    /// place to go back to, the page arrived at becomes the current place.
    pub(super) fn note_pdf_jump(&mut self, pdf: &Entity<PdfView>, from: usize, cx: &gpui::App) {
        if self.nav.replaying || self.active_pdf() != Some(pdf) {
            return;
        }
        let Some(now) = self.pdf_location(pdf, cx) else {
            return;
        };
        if self
            .nav
            .history
            .current()
            .is_some_and(|place| place.path == now.path)
        {
            self.nav.history.update_current(Location {
                path: now.path.clone(),
                spot: Spot::Page(from),
            });
        }
        self.nav.history.visit(now);
    }

    /// Selects `range` in the editor `open_file` just showed. When that
    /// opened a different tab the selection only refines the arrival already
    /// recorded; inside the same document it is a jump of its own.
    pub(super) fn select_opened(
        &mut self,
        range: std::ops::Range<BufferOffset>,
        arrived: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_range(range, window, cx);
        if self.nav.replaying {
            return;
        }
        match self.current_location(cx) {
            Some(now) if arrived => self.nav.history.update_current(now),
            Some(now) => self.nav.history.visit(now),
            None => {}
        }
    }

    /// Whether going to `place` can work: its file still exists.
    fn reachable(&self, place: &Location, cx: &gpui::App) -> bool {
        self.open.as_ref().is_some_and(|open| {
            open.model
                .read(cx)
                .session()
                .absolute(&place.path)
                .is_file()
        })
    }

    fn active_is_preview(&self) -> bool {
        self.open.as_ref().is_some_and(|open| {
            let pane = open.active();
            pane.preview_tab.is_some() && pane.preview_tab == pane.all_tabs.active()
        })
    }

    /// Goes to the previous place.
    pub fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((pane, origin)) = self.open.as_ref().and_then(|open| {
            let pane = open.active();
            let previous = pane.preview_from?;
            (self.active_is_preview() && pane.all_tabs.contains(previous))
                .then_some((open.active_pane, previous))
        }) {
            self.cancel_tree_previews(pane, None, cx);
            self.activate_pane_tab(pane, origin, window, cx);
        } else {
            self.step_history(false, window, cx);
        }
    }

    /// Goes to the next place after going back.
    pub fn go_forward(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.step_history(true, window, cx);
    }

    fn step_history(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.open.is_none() {
            return;
        }
        self.note_location(cx);
        let target = if self.current_location(cx).is_some() {
            self.pick_step(forward, cx)
        } else {
            // Settings has no place of its own: either direction returns to
            // the last place.
            self.nav
                .history
                .current()
                .filter(|place| self.reachable(place, cx))
                .cloned()
        };
        let Some(target) = target else {
            return;
        };
        self.nav.replaying = true;
        self.show_location(&target, window, cx);
        self.nav.replaying = false;
        if let Some(now) = self.current_location(cx)
            && now.path == target.path
        {
            self.nav.history.update_current(now);
        }
    }

    fn pick_step(&mut self, forward: bool, cx: &gpui::App) -> Option<Location> {
        let open = self.open.as_ref()?;
        let model = open.model.read(cx);
        let alive = |place: &Location| model.session().absolute(&place.path).is_file();
        if forward {
            self.nav.history.forward(alive)
        } else {
            self.nav.history.back(alive)
        }
    }

    /// Shows `place`: its tab where it is open (opening it in the active
    /// pane otherwise), at its position.
    pub(super) fn show_location(
        &mut self,
        place: &Location,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        if let Spot::Caret { offset, line } = place.spot
            && !place.path.is_markdown()
        {
            let result = self.open_resource_offset_in_pane(
                open.active_pane,
                &place.path,
                offset,
                line,
                super::resources::OpenSource::Navigation,
                window,
                cx,
            );
            if let Err(error) = result {
                self.report_cannot_open(&place.path, &error, cx);
            }
            return;
        }
        let result = match place.spot {
            Spot::Page(page) => {
                let showing = open.pdf_paths.get(&place.path).and_then(|id| {
                    let active = open.active_pane;
                    (open.panes[active].pdfs.contains_key(id))
                        .then_some(active)
                        .or_else(|| {
                            open.panes
                                .iter()
                                .position(|pane| pane.pdfs.contains_key(id))
                        })
                });
                let pane = showing.unwrap_or(open.active_pane);
                self.open_pdf_in_pane(pane, &place.path, Some(page), window, cx)
            }
            Spot::Resource { position } => {
                let showing = open.resource_paths.get(&place.path).and_then(|id| {
                    let active = open.active_pane;
                    (open.panes[active].resources.contains_key(id))
                        .then_some(active)
                        .or_else(|| {
                            open.panes
                                .iter()
                                .position(|pane| pane.resources.contains_key(id))
                        })
                });
                if let Some(pane) = showing {
                    self.open_resource_in_pane(
                        pane,
                        &place.path,
                        super::split::TabSlot::AfterActive,
                        true,
                        super::resources::OpenSource::Navigation,
                        position,
                        window,
                        cx,
                    )
                } else {
                    self.open_resource_in_pane(
                        open.active_pane,
                        &place.path,
                        super::split::TabSlot::AfterActive,
                        true,
                        super::resources::OpenSource::Navigation,
                        position,
                        window,
                        cx,
                    )
                }
            }
            Spot::Caret { offset, .. } => {
                let shown = open
                    .model
                    .read(cx)
                    .session()
                    .find_open(&place.path)
                    .and_then(|doc| {
                        let active = open.active_pane;
                        let pane = open.panes[active]
                            .editors
                            .contains_key(&doc)
                            .then_some(active)
                            .or_else(|| {
                                open.panes
                                    .iter()
                                    .position(|pane| pane.editors.contains_key(&doc))
                            })?;
                        Some((pane, doc))
                    });
                let opened = match shown {
                    Some((pane, doc)) => {
                        self.activate_in_pane(pane, doc, window, cx);
                        Ok(())
                    }
                    None => self.open_file(&place.path, None, window, cx).map(|_| ()),
                };
                if opened.is_ok() {
                    self.place_caret(offset, true, window, cx);
                }
                opened
            }
        };
        if let Err(error) = result {
            self.report_cannot_open(&place.path, &error, cx);
        }
    }

    /// Puts the caret of the active editor at `offset`, clamped to the
    /// document as it is now, and scrolls it into view.
    pub(super) fn place_caret(
        &mut self,
        offset: BufferOffset,
        arrived: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        let Some(document) = open
            .active_document()
            .and_then(|doc| open.model.read(cx).document(doc))
        else {
            return;
        };
        let range = SelectionSet::caret(offset)
            .clip(document.text())
            .primary()
            .range();
        self.select_opened(range, arrived, window, cx);
    }

    /// Whether a tab closed earlier can be reopened.
    #[must_use]
    pub(crate) fn has_closed_tabs(&self) -> bool {
        !self.nav.closed.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use pica_workspace::{WorkspaceConfig, WorkspaceSession};

    use super::*;

    #[test]
    fn a_rename_moves_remembered_places_to_the_new_path() {
        let dir = tempfile::tempdir().expect("temp dir");
        let session =
            WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("workspace");
        let old = session.resolve("笔记 🙂/a.md").expect("old");
        let from = session.resolve("笔记 🙂").expect("from");
        let to = session.resolve("新 笔记").expect("to");
        let place = |path: &WorkspacePath| Location {
            path: path.clone(),
            spot: Spot::Page(1),
        };
        let mut nav = Navigation::new();
        nav.history.visit(place(&old));
        nav.closed.push(ClosedTab {
            view: None,
            pane_id: 0,
            place: place(&old),
        });
        nav.rebase(&from, &to);
        let moved = session.resolve("新 笔记/a.md").expect("moved");
        assert_eq!(nav.history.current().map(|l| &l.path), Some(&moved));
        let reopened = nav.closed.pop_usable(|_| true).expect("closed tab");
        assert_eq!(reopened.place.path, moved);
    }
}
