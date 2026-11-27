//! Following the links a PDF page carries: hit testing, the pointing-hand
//! cursor and activation by a click that is not a text-selection drag.
//!
//! The annotations are parsed by `pica-pdf`. A press that lands on a link
//! still starts a text selection, so a drag selects; only a release close to
//! the press, with no selection made, follows the link.

use pica_pdf::{LinkTarget, PdfLink};

use super::hit;
use super::{PdfEvent, PdfView};
use gpui::Context;

/// How far the pointer may move, in logical pixels, between press and release
/// for the gesture to still count as a click.
const CLICK_SLOP: f32 = 4.0;

/// A press on a link, waiting for its release.
#[derive(Clone, Debug)]
struct Press {
    link: PdfLink,
    at: (f32, f32),
}

/// Link state of one view.
#[derive(Default)]
pub(super) struct LinkState {
    over_link: bool,
    press: Option<Press>,
}

impl LinkState {
    pub(super) fn is_over_link(&self) -> bool {
        self.over_link
    }

    /// Whether a press is waiting for its release.
    pub(super) fn is_pressed(&self) -> bool {
        self.press.is_some()
    }
}

impl PdfView {
    /// The link under `local` (viewport coordinates), once the page's links
    /// are parsed. Links parsed first win where regions overlap.
    fn link_at(&self, local: (f32, f32)) -> Option<PdfLink> {
        let document = self.document.as_ref()?;
        let hit = hit::locate(
            &self.layout,
            document.pages(),
            self.page_origin_x,
            self.scroll_top,
            local,
        )?;
        document
            .cached_page_links(hit.page)?
            .iter()
            .find(|link| link.contains(hit.point))
            .cloned()
    }

    /// Updates the pointing hand for a pointer that merely hovers.
    pub(super) fn track_link_hover(
        &mut self,
        local: (f32, f32),
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        let over = hovered && self.bars().hit(local).is_none() && self.link_at(local).is_some();
        if over != self.links.over_link {
            self.links.over_link = over;
            cx.notify();
        }
    }

    /// Remembers a single press on a link; a double or triple click selects
    /// text instead.
    pub(super) fn begin_link_press(&mut self, local: (f32, f32), click_count: usize) {
        self.links.press = (click_count <= 1)
            .then(|| self.link_at(local))
            .flatten()
            .map(|link| Press { link, at: local });
    }

    /// Cancels the press once the pointer travels like a drag.
    pub(super) fn move_link_press(&mut self, local: (f32, f32), dragging: bool) {
        let moved =
            self.links.press.as_ref().is_some_and(|press| {
                (local.0 - press.at.0).hypot(local.1 - press.at.1) > CLICK_SLOP
            });
        if moved || !dragging {
            self.links.press = None;
        }
    }

    /// Forgets the press: the content moved under the pointer, so the link
    /// that was pressed is no longer the one under it.
    pub(super) fn cancel_link_press(&mut self) {
        self.links.press = None;
    }

    /// Follows the pressed link when the button is released within the click
    /// slop. Jitter that selected a character is part of the click, so the
    /// selection is dropped.
    pub(super) fn finish_link_press(&mut self, cx: &mut Context<Self>) {
        let Some(press) = self.links.press.take() else {
            return;
        };
        self.select.selection = None;
        self.follow_link(&press.link.target, cx);
        cx.notify();
    }

    /// Carries out a link: scroll to an internal destination, or hand an
    /// external address to the workbench, which decides whether it may open.
    fn follow_link(&mut self, target: &LinkTarget, cx: &mut Context<Self>) {
        match target {
            LinkTarget::Page { page, y } => {
                let Some(from) = self.current_page() else {
                    return;
                };
                self.show_page_at(page + 1, *y, cx);
                cx.emit(PdfEvent::Jumped { from });
            }
            LinkTarget::Uri(uri) => cx.emit(PdfEvent::OpenUrl(uri.clone())),
        }
    }

    /// Whether the pointer rests on a link, primarily for integration tests.
    #[must_use]
    pub fn is_over_link(&self) -> bool {
        self.links.is_over_link()
    }
}
