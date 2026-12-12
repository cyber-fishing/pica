use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use pica_pdf::{PageText, PdfDocument, find_all};
use rune::{Latest, TextEdit, Waker};

use crate::i18n::{tr, tr_fmt};

use super::FIND_DEBOUNCE;

/// Ordered match collection across pages.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct MatchSet {
    pages: Vec<(usize, Vec<Range<usize>>)>,
    total: usize,
}

impl MatchSet {
    fn clear(&mut self) {
        self.pages.clear();
        self.total = 0;
    }

    fn push_page(&mut self, page: usize, ranges: Vec<Range<usize>>) {
        if ranges.is_empty() {
            return;
        }
        let idx = self.pages.partition_point(|(p, _)| *p < page);
        self.total += ranges.len();
        self.pages.insert(idx, (page, ranges));
    }

    fn total(&self) -> usize {
        self.total
    }

    fn get(&self, ordinal: usize) -> Option<(usize, Range<usize>)> {
        let mut rest = ordinal;
        for (page, ranges) in &self.pages {
            if rest < ranges.len() {
                return Some((*page, ranges[rest].clone()));
            }
            rest -= ranges.len();
        }
        None
    }

    fn on_page(&self, page: usize) -> Option<(usize, &[Range<usize>])> {
        let mut before = 0;
        for (p, ranges) in &self.pages {
            if *p == page {
                return Some((before, ranges));
            }
            before += ranges.len();
        }
        None
    }

    fn first_from_page(&self, page: usize) -> Option<usize> {
        let mut before = 0;
        for (p, ranges) in &self.pages {
            if *p >= page {
                return Some(before);
            }
            before += ranges.len();
        }
        None
    }

    fn next(&self, current: usize) -> Option<usize> {
        (self.total > 0).then(|| (current + 1) % self.total)
    }

    fn previous(&self, current: usize) -> Option<usize> {
        (self.total > 0).then(|| current.checked_sub(1).unwrap_or(self.total - 1))
    }
}

struct PdfSearchResult {
    generation: u64,
    start_page: usize,
    searched_pages: usize,
    total_pages: usize,
    cancelled: bool,
    matches: Vec<(usize, Vec<Range<usize>>)>,
}

/// Runs page search using [`pica_pdf::find_all`] (with optional case-sensitive matching).
fn find_matches_on_page(page: &PageText, query: &str, case_sensitive: bool) -> Vec<Range<usize>> {
    if !case_sensitive {
        return find_all(page, query);
    }
    let needle = collapse_query_case_sensitive(query);
    if needle.is_empty() {
        return Vec::new();
    }
    let mut found = Vec::new();
    for line in page.lines() {
        let hay: Vec<char> = page.chars()[line.range.clone()]
            .iter()
            .map(|c| c.ch)
            .collect();
        let mut at = 0;
        while at + needle.len() <= hay.len() {
            if hay[at..at + needle.len()] == needle[..] {
                found.push(line.range.start + at..line.range.start + at + needle.len());
                at += needle.len();
            } else {
                at += 1;
            }
        }
    }
    found
}

fn collapse_query_case_sensitive(query: &str) -> Vec<char> {
    let mut out = Vec::new();
    for ch in query.chars() {
        let normalized = if ch.is_whitespace() { ' ' } else { ch };
        if normalized == ' ' && out.last().is_none_or(|&last| last == ' ') {
            continue;
        }
        out.push(normalized);
    }
    if out.last() == Some(&' ') {
        out.pop();
    }
    out
}

/// Per-tab in-PDF Find state powered by `rune::Latest` and `pica_pdf::find_all`.
pub(crate) struct PdfFindState {
    open: bool,
    pub(super) query: TextEdit,
    case_sensitive: bool,
    matches: MatchSet,
    active: Option<usize>,
    searched_pages: usize,
    total_pages: usize,
    searching: bool,
    generation: u64,
    cancel: Option<Arc<AtomicBool>>,
    worker: Latest<PdfSearchResult>,
}

impl Default for PdfFindState {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for PdfFindState {
    fn drop(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.worker.cancel();
    }
}

impl PdfFindState {
    /// Creates a closed find state with default debounced `Latest` worker.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::with_debounce(FIND_DEBOUNCE)
    }

    /// Creates a closed find state with an explicit debounce duration.
    #[must_use]
    pub(crate) fn with_debounce(debounce: Duration) -> Self {
        Self {
            open: false,
            query: TextEdit::new(""),
            case_sensitive: false,
            matches: MatchSet::default(),
            active: None,
            searched_pages: 0,
            total_pages: 0,
            searching: false,
            generation: 0,
            cancel: None,
            worker: Latest::default().debounce(debounce),
        }
    }

    /// Installs the Rune runtime waker so finished searches wake `poll`.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.worker.set_waker(waker);
    }

    /// Whether the find bar is visible.
    #[must_use]
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    /// Whether a background search is currently running.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn is_searching(&self) -> bool {
        self.searching
    }

    /// Mutable access to the query [`TextEdit`] for `El::on_edit`.
    pub(crate) fn query_edit(&mut self) -> &mut TextEdit {
        &mut self.query
    }

    /// Whether matching is case-sensitive.
    #[must_use]
    pub(crate) fn case_sensitive(&self) -> bool {
        self.case_sensitive
    }

    /// Opens the find bar and selects all existing query text.
    pub(crate) fn open(&mut self) {
        self.open = true;
        self.query.anchor = 0;
        self.query.focus = self.query.text.len();
    }

    /// Closes the find bar, clears matches, and cancels any in-flight search.
    pub(crate) fn close(&mut self) {
        self.open = false;
        self.cancel_in_flight();
        self.matches.clear();
        self.active = None;
        self.searched_pages = 0;
        self.total_pages = 0;
        self.searching = false;
    }

    /// Sets the query text directly (selects caret at end).
    #[cfg(test)]
    pub(crate) fn set_query(&mut self, query: &str) {
        self.query = TextEdit::new(query);
    }

    /// Toggles case sensitivity.
    pub(crate) fn toggle_case_sensitive(&mut self) {
        self.case_sensitive = !self.case_sensitive;
    }

    fn cancel_in_flight(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.worker.cancel();
    }

    /// Starts a cancellable background search over `document`, beginning from `start_page` (0-based).
    pub(crate) fn start_search(&mut self, document: Arc<PdfDocument>, start_page: usize) {
        self.cancel_in_flight();
        self.generation = self.generation.wrapping_add(1);
        self.matches.clear();
        self.active = None;
        self.searched_pages = 0;
        self.total_pages = document.page_count();
        let query = self.query.text.clone();
        if query.trim().is_empty() || self.total_pages == 0 {
            self.searching = false;
            return;
        }
        self.searching = true;
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(Arc::clone(&cancel));
        let generation = self.generation;
        let case_sensitive = self.case_sensitive;
        let total_pages = self.total_pages;
        let start = start_page.min(total_pages.saturating_sub(1));
        self.worker.request(
            (document, query, cancel, generation, start, case_sensitive),
            |(doc, query, cancel, generation, start, case_sensitive)| {
                let count = doc.page_count();
                let order = (start..count).chain(0..start.min(count));
                let mut matches = Vec::new();
                let mut searched = 0usize;
                for page in order {
                    if cancel.load(Ordering::Relaxed) {
                        return PdfSearchResult {
                            generation,
                            start_page: start,
                            searched_pages: searched,
                            total_pages: count,
                            cancelled: true,
                            matches: Vec::new(),
                        };
                    }
                    if let Ok(page_text) = doc.page_text(page) {
                        let ranges = find_matches_on_page(&page_text, &query, case_sensitive);
                        if !ranges.is_empty() {
                            matches.push((page, ranges));
                        }
                    }
                    searched += 1;
                }
                PdfSearchResult {
                    generation,
                    start_page: start,
                    searched_pages: searched,
                    total_pages: count,
                    cancelled: cancel.load(Ordering::Relaxed),
                    matches,
                }
            },
        );
    }

    /// Runs a synchronous search over `document` (useful for deterministic unit tests).
    #[cfg(test)]
    pub(crate) fn search_sync(&mut self, document: &PdfDocument, start_page: usize) {
        self.cancel_in_flight();
        self.generation = self.generation.wrapping_add(1);
        self.matches.clear();
        self.active = None;
        self.total_pages = document.page_count();
        self.searched_pages = self.total_pages;
        self.searching = false;
        let query = self.query.text.trim();
        if query.is_empty() || self.total_pages == 0 {
            return;
        }
        for page in 0..self.total_pages {
            if let Ok(page_text) = document.page_text(page) {
                let ranges = find_matches_on_page(&page_text, query, self.case_sensitive);
                self.matches.push_page(page, ranges);
            }
        }
        self.active = self
            .matches
            .first_from_page(start_page)
            .or_else(|| (self.matches.total() > 0).then_some(0));
    }

    /// Drains any completed search result. Returns `(changed, active_match)` where `active_match`
    /// is the newly selected `(page, char_range)` if one exists.
    pub(crate) fn poll(&mut self) -> (bool, Option<(usize, Range<usize>)>) {
        let Some(result) = self.worker.take() else {
            return (false, None);
        };
        if result.generation != self.generation || result.cancelled {
            return (false, None);
        }
        self.searching = false;
        self.searched_pages = result.searched_pages;
        self.total_pages = result.total_pages;
        self.matches.clear();
        for (page, ranges) in result.matches {
            self.matches.push_page(page, ranges);
        }
        self.active = self
            .matches
            .first_from_page(result.start_page)
            .or_else(|| (self.matches.total() > 0).then_some(0));
        let landed = self.active_match();
        (true, landed)
    }

    /// Advances to the next match (wrapping around).
    pub(crate) fn next_match(&mut self) -> Option<(usize, Range<usize>)> {
        let next = match self.active {
            Some(current) => self.matches.next(current),
            None => self.matches.first_from_page(0),
        }?;
        self.active = Some(next);
        self.matches.get(next)
    }

    /// Moves to the previous match (wrapping around).
    pub(crate) fn prev_match(&mut self) -> Option<(usize, Range<usize>)> {
        let prev = match self.active {
            Some(current) => self.matches.previous(current),
            None => self.matches.total().checked_sub(1),
        }?;
        self.active = Some(prev);
        self.matches.get(prev)
    }

    /// Currently active match `(0-based page, char range)`.
    #[must_use]
    pub(crate) fn active_match(&self) -> Option<(usize, Range<usize>)> {
        self.active.and_then(|ordinal| self.matches.get(ordinal))
    }

    /// Zero-based index of the active match.
    #[must_use]
    pub(crate) fn active_index(&self) -> Option<usize> {
        self.active
    }

    /// One-based ordinal of the active match.
    #[must_use]
    pub(crate) fn active_ordinal(&self) -> Option<usize> {
        self.active.map(|idx| idx + 1)
    }

    /// Total number of matches across the document.
    #[must_use]
    pub(crate) fn match_count(&self) -> usize {
        self.matches.total()
    }

    /// Matches on `page` (0-based), paired with the 0-based ordinal of the first match on that page.
    #[must_use]
    pub(crate) fn matches_on_page(&self, page: usize) -> Option<(usize, &[Range<usize>])> {
        self.matches.on_page(page)
    }

    /// Localized match status string for the Find bar.
    #[must_use]
    pub(crate) fn status_label(&self) -> String {
        if self.searching {
            return tr_fmt!("pdf_find.searching", done => self.searched_pages, pages => self.total_pages);
        }
        if self.query.text.trim().is_empty() {
            return String::new();
        }
        let total = self.matches.total();
        if total == 0 {
            return tr("find.no_results");
        }
        match self.active_ordinal() {
            Some(active) => tr_fmt!("find.of_total", active => active, total => total),
            None => tr_fmt!("find.found", total => total),
        }
    }
}

/// Per-tab Go-to-Page dialog state with 1-based page validation.
#[derive(Clone, Debug)]
pub(crate) struct PdfGoToState {
    open: bool,
    pub(super) input: TextEdit,
    error: Option<String>,
}

impl Default for PdfGoToState {
    fn default() -> Self {
        Self::new()
    }
}

impl PdfGoToState {
    /// Creates a closed Go-to-Page dialog state.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            open: false,
            input: TextEdit::new(""),
            error: None,
        }
    }

    /// Whether the dialog is open.
    #[must_use]
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    /// Opens the dialog prefilled with 1-based `current_page` selected.
    pub(crate) fn open(&mut self, current_page: usize) {
        self.open = true;
        let initial = current_page.max(1).to_string();
        let len = initial.len();
        self.input = TextEdit::new(initial);
        self.input.anchor = 0;
        self.input.focus = len;
        self.error = None;
    }

    /// Closes the dialog and clears any validation error.
    pub(crate) fn close(&mut self) {
        self.open = false;
        self.error = None;
    }

    /// Current raw input string.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn input_text(&self) -> &str {
        &self.input.text
    }

    /// Mutable access to the input [`TextEdit`] for `El::on_edit`.
    pub(crate) fn input_edit(&mut self) -> &mut TextEdit {
        &mut self.input
    }

    /// Replaces the input text and clears stale validation error.
    #[cfg(test)]
    pub(crate) fn set_input(&mut self, value: &str) {
        self.input = TextEdit::new(value);
        self.error = None;
    }

    /// Clears the current validation error message.
    pub(crate) fn clear_error(&mut self) {
        self.error = None;
    }

    /// Active validation error message, if any.
    #[must_use]
    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Parses a 1-based page number against `page_count` (rejects 0, out-of-range, non-ASCII digits).
    #[must_use]
    pub(crate) fn parse_page(raw: &str, page_count: usize) -> Option<usize> {
        if page_count == 0 {
            return None;
        }
        let trimmed = raw.trim();
        if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        trimmed
            .parse::<usize>()
            .ok()
            .filter(|page| (1..=page_count).contains(page))
    }

    /// Validates the current input against `page_count`, recording an error message if invalid.
    pub(crate) fn validate(&mut self, page_count: usize) -> Option<usize> {
        if let Some(page) = Self::parse_page(&self.input.text, page_count) {
            self.error = None;
            Some(page)
        } else {
            self.error = Some(tr_fmt!("pdf.goto_invalid", count => page_count));
            None
        }
    }
}
