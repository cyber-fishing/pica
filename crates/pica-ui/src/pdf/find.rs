//! Searching inside a PDF (cmd-f). The bar is private to the view and does
//! not share state with the editor's find bar. Pages are searched in order on
//! the background executor in small batches, so results appear while a long
//! document is still being read and typing never waits for the whole file.

use std::ops::Range;

use std::time::Duration;

use gpui::{AppContext, Context, Entity, Subscription, Task, Window};
use pica_pdf::find_all;

use super::matches::MatchSet;
use super::{PAGE_MARGIN, PdfView, hit};
use crate::components::{TextInput, TextInputEvent};
use crate::i18n;

/// Pages searched per background task.
const BATCH_PAGES: usize = 4;
/// Typing pauses this long before a search starts.
const DEBOUNCE: Duration = Duration::from_millis(150);

/// The find bar's state while it is open.
pub(super) struct PdfFind {
    pub(super) input: Entity<TextInput>,
    pub(super) matches: MatchSet,
    pub(super) current: Option<usize>,
    /// Pages searched so far for the current query.
    pub(super) searched: usize,
    pub(super) running: bool,
    pub(super) generation: u64,
    /// The page the scan began at; the first match after it is the first
    /// shown.
    start_page: usize,
    /// Next was pressed on the last match found while pages remain unread.
    pending_advance: bool,
    /// Dropping a task cancels it, so a new query replaces both.
    debounce: Option<Task<()>>,
    scan: Option<Task<()>>,
    _subscription: Subscription,
}

impl PdfView {
    /// Opens the find bar, or refocuses it with its text selected.
    pub(super) fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.document.is_none() {
            return;
        }
        if self.find.is_none() {
            let input = cx.new(|cx| {
                TextInput::new(window, cx)
                    .placeholder(i18n::tr("find.placeholder_find"), window, cx)
                    .aria_label(i18n::tr("find.placeholder_find"))
            });
            let subscription =
                cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
                    TextInputEvent::Changed => this.search_soon(cx),
                    TextInputEvent::Submitted { reverse } => {
                        this.step_match(if *reverse { -1 } else { 1 }, cx);
                    }
                    TextInputEvent::Cancelled => this.close_find(window, cx),
                });
            self.find = Some(PdfFind {
                input,
                matches: MatchSet::default(),
                current: None,
                searched: 0,
                running: false,
                generation: 0,
                start_page: 0,
                pending_advance: false,
                debounce: None,
                scan: None,
                _subscription: subscription,
            });
        }
        if let Some(find) = &self.find {
            find.input.update(cx, |field, cx| {
                field.focus(window, cx);
                field.select_all(cx);
            });
        }
        cx.notify();
    }

    /// Closes the bar, dropping its matches, and returns focus to the pages.
    pub(super) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.take().is_some() {
            window.focus(&self.focus_handle.clone(), cx);
            cx.notify();
        }
    }

    /// Restarts the search once typing pauses.
    fn search_soon(&mut self, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_mut() else {
            return;
        };
        find.debounce = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DEBOUNCE).await;
            this.update(cx, |view, cx| view.start_search(cx)).ok();
        }));
    }

    /// Searches the whole document for the bar's text, replacing the matches.
    /// Pages are read from the current one onwards, then from the start.
    pub(super) fn start_search(&mut self, cx: &mut Context<Self>) {
        let start = self.current_page;
        let (Some(find), Some(document)) = (self.find.as_mut(), self.document.clone()) else {
            return;
        };
        find.generation = find.generation.wrapping_add(1);
        let generation = find.generation;
        find.matches = MatchSet::default();
        find.current = None;
        find.searched = 0;
        find.start_page = start;
        find.pending_advance = false;
        find.scan = None;
        let query = find.input.read(cx).value(cx).to_string();
        find.running = !query.trim().is_empty();
        cx.notify();
        if !find.running {
            return;
        }
        let count = document.page_count();
        let order: Vec<usize> = (start..count).chain(0..start.min(count)).collect();
        find.scan = Some(cx.spawn(async move |this, cx| {
            let mut done = 0;
            for chunk in order.chunks(BATCH_PAGES) {
                let (document, query, pages) = (document.clone(), query.clone(), chunk.to_vec());
                let batch = cx
                    .background_executor()
                    .spawn(async move {
                        pages
                            .into_iter()
                            .filter_map(|page| {
                                let text = document.page_text(page).ok()?;
                                Some((page, find_all(&text, &query)))
                            })
                            .collect::<Vec<_>>()
                    })
                    .await;
                done += chunk.len();
                let live = this
                    .update(cx, |view, cx| {
                        view.search_batch(generation, done, batch, cx)
                    })
                    .unwrap_or(false);
                if !live {
                    return;
                }
            }
        }));
    }

    /// Merges one batch of results. Returns whether the search is still the
    /// current one.
    fn search_batch(
        &mut self,
        generation: u64,
        searched: usize,
        batch: Vec<(usize, Vec<Range<usize>>)>,
        cx: &mut Context<Self>,
    ) -> bool {
        let page_count = self.page_count().unwrap_or(0);
        let Some(find) = self.find.as_mut().filter(|f| f.generation == generation) else {
            return false;
        };
        for (page, ranges) in batch {
            let added = ranges.len();
            if let Some(at) = find.matches.push_page(page, ranges)
                && let Some(current) = find.current.as_mut()
                && *current >= at
            {
                *current += added;
            }
        }
        find.searched = searched;
        find.running = searched < page_count;
        let target = match find.current {
            None => find
                .matches
                .first_from_page(find.start_page)
                .or_else(|| (!find.running && find.matches.total() > 0).then_some(0)),
            Some(current) if find.pending_advance => {
                if current + 1 < find.matches.total() {
                    Some(current + 1)
                } else if !find.running {
                    find.matches.next(current)
                } else {
                    None
                }
            }
            Some(_) => None,
        };
        if let Some(ordinal) = target {
            find.current = Some(ordinal);
            find.pending_advance = false;
            self.reveal_match(ordinal, cx);
        }
        cx.notify();
        true
    }

    /// Moves to the next (`1`) or previous (`-1`) match. Wrapping happens
    /// only once every page has been read: until then Next on the last match
    /// found waits for more, and Previous on the first does nothing.
    pub(super) fn step_match(&mut self, direction: i32, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_mut() else {
            return;
        };
        let total = find.matches.total();
        let target = match find.current {
            Some(current) if direction < 0 => {
                if find.running && current == 0 {
                    None
                } else {
                    find.matches.previous(current)
                }
            }
            Some(current) => {
                if find.running && current + 1 >= total {
                    find.pending_advance = true;
                    None
                } else {
                    find.matches.next(current)
                }
            }
            None => find.matches.first_from_page(0),
        };
        if let Some(ordinal) = target {
            find.current = Some(ordinal);
            self.reveal_match(ordinal, cx);
            cx.notify();
        }
    }

    /// The one-based active match and the number found so far, for tests.
    #[must_use]
    pub fn find_counts(&self) -> Option<(Option<usize>, usize)> {
        let find = self.find.as_ref()?;
        Some((find.current.map(|index| index + 1), find.matches.total()))
    }

    /// Whether a search is still reading pages, for tests.
    #[must_use]
    pub fn is_searching(&self) -> bool {
        self.find.as_ref().is_some_and(|find| find.running)
    }

    /// The find field, for tests.
    #[must_use]
    pub fn find_field(&self) -> Option<&Entity<TextInput>> {
        self.find.as_ref().map(|find| &find.input)
    }

    /// Scrolls so match `ordinal` is visible, extracting its page first when
    /// the cache no longer holds it.
    fn reveal_match(&mut self, ordinal: usize, cx: &mut Context<Self>) {
        let Some((page, range)) = self
            .find
            .as_ref()
            .and_then(|find| find.matches.get(ordinal))
        else {
            return;
        };
        let Some(document) = self.document.clone() else {
            return;
        };
        if let Some(text) = document.cached_page_text(page) {
            self.scroll_to_rect(page, text.range_rects(range).first().copied(), cx);
            return;
        }
        let generation = self.load_generation;
        let find_generation = self.find.as_ref().map(|find| find.generation);
        cx.spawn(async move |this, cx| {
            let text = cx
                .background_executor()
                .spawn(async move { document.page_text(page) })
                .await;
            if let Ok(text) = text {
                this.update(cx, |view, cx| {
                    let still_current = view.find.as_ref().is_some_and(|find| {
                        Some(find.generation) == find_generation && find.current == Some(ordinal)
                    });
                    if view.load_generation == generation && still_current {
                        view.scroll_to_rect(page, text.range_rects(range).first().copied(), cx);
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    /// Centres `rect` (page space) when it is not fully in the viewport.
    fn scroll_to_rect(
        &mut self,
        page: usize,
        rect: Option<pica_pdf::TextRect>,
        cx: &mut Context<Self>,
    ) {
        let (Some(rect), Some(document)) = (rect, self.document.as_ref()) else {
            return;
        };
        let Some((x, y, width, height)) = hit::to_viewport(
            &self.layout,
            document.pages(),
            self.page_origin_x,
            self.scroll_top,
            page,
            rect,
        ) else {
            return;
        };
        let (viewport_width, viewport_height) = self.viewport;
        let margin = PAGE_MARGIN;
        let scroll_y = if y < margin || y + height > viewport_height - margin {
            self.scroll_top + y + height / 2.0 - viewport_height / 2.0
        } else {
            self.scroll_top
        };
        let scroll_x = if x < 0.0 || x + width > viewport_width {
            self.scroll_x + x + width / 2.0 - viewport_width / 2.0
        } else {
            self.scroll_x
        };
        self.scroll_by_to((scroll_x, scroll_y), cx);
    }
}
