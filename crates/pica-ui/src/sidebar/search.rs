//! The Search panel: cross-file search with grouped results.
//!
//! Capturing the immutable workspace snapshot is cheap; directory traversal,
//! disk reads and matching run on the background executor. A generation token
//! prevents an older query from replacing newer results, and a cancellation
//! flag stops the older scan itself between documents and matches. Open-document
//! revisions are rechecked before publication; a stale result is searched again
//! after a fresh debounce rather than exposing old buffer offsets or spinning.

mod preview;

use std::ops::Range;
use std::time::Duration;

use gpui::{
    AnyElement, AppContext, Context, Entity, EventEmitter, FontWeight, HighlightStyle, IntoElement,
    ParentElement, Render, Styled, StyledText, Subscription, Task, Window, div, px, uniform_list,
};
use pica_buffer::BufferOffset;
use pica_editor::FindOptions;
use pica_workspace::{SearchCancel, SearchQuery, SearchResults, WorkspacePath};

use crate::components::{
    CountBadge, EmptyState, Icon, ListRow, SectionHeader, TextInput, TextInputEvent, icon_button,
};
use crate::i18n::{self, Locale};
use crate::model::WorkspaceModel;
use crate::task_center::{Completion, Scope, TaskKind, scan::ScanTask};
use crate::theme::Theme;

pub use preview::HitPreview;

/// Quiet time after the last keystroke before the search runs.
pub const DEBOUNCE: Duration = Duration::from_millis(200);

/// Most hits one search returns.
const HIT_LIMIT: usize = 500;

/// One line of the results list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchRow {
    /// A file heading with its number of hits.
    File {
        /// The file.
        path: WorkspacePath,
        /// How many hits it has.
        count: usize,
    },
    /// One hit.
    Hit {
        /// The file.
        path: WorkspacePath,
        /// The match in the file's text.
        range: Range<BufferOffset>,
        /// The 1-based line of the match.
        line: u32,
        /// The matching line, with the range to highlight.
        preview: HitPreview,
    },
}

/// Groups hits (which arrive in path order) under one heading per file.
#[must_use]
pub fn group_hits(results: &SearchResults) -> Vec<SearchRow> {
    let mut rows: Vec<SearchRow> = Vec::new();
    let mut heading: Option<usize> = None;
    for hit in &results.hits {
        let same_file = matches!(
            heading.and_then(|index| rows.get(index)),
            Some(SearchRow::File { path, .. }) if *path == hit.path
        );
        if !same_file {
            heading = Some(rows.len());
            rows.push(SearchRow::File {
                path: hit.path.clone(),
                count: 0,
            });
        }
        if let Some(SearchRow::File { count, .. }) = heading.and_then(|index| rows.get_mut(index)) {
            *count += 1;
        }
        rows.push(SearchRow::Hit {
            path: hit.path.clone(),
            range: hit.range.clone(),
            line: hit.line.saturating_add(1),
            preview: HitPreview::of(hit),
        });
    }
    rows
}

/// What the Search panel announces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchEvent {
    /// Reuse the query to look for filenames.
    FindFile(String),
    /// The user clicked a hit (or a file heading, with no range).
    Open {
        /// The file to open.
        path: WorkspacePath,
        /// The match to select in it.
        range: Option<Range<BufferOffset>>,
    },
}

/// What the summary line reports, kept as data so it is retranslated when the
/// interface language changes instead of freezing the text of the last search.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Summary {
    /// No query yet.
    #[default]
    Idle,
    /// A search is running.
    Searching,
    Cancelled,
    /// The search failed.
    Error(String),
    /// The counts of the last search.
    Results {
        /// Matches found.
        hits: usize,
        /// Files they are in.
        files: usize,
        /// Whether the hit limit cut the list short.
        truncated: bool,
        /// Files that could not be read or are not valid UTF-8.
        skipped: usize,
    },
}

impl Summary {
    /// The truncation and skipped-file warnings under the counts.
    fn notices(&self) -> Vec<String> {
        let Self::Results {
            truncated, skipped, ..
        } = self
        else {
            return Vec::new();
        };
        let mut notices = Vec::new();
        if *truncated {
            notices.push(
                i18n::text(
                    "search_notice.truncated",
                    &[("limit".to_owned(), HIT_LIMIT.to_string())],
                    &format!("Showing the first {HIT_LIMIT} matches; refine the query"),
                )
                .to_string(),
            );
        }
        if *skipped > 0 {
            notices.push(
                i18n::text(
                    "search_notice.skipped",
                    &[("count".to_owned(), skipped.to_string())],
                    &format!("{skipped} files could not be read and were skipped"),
                )
                .to_string(),
            );
        }
        notices
    }

    fn message(&self) -> String {
        match self {
            Self::Idle => String::new(),
            Self::Cancelled => i18n::tr("tasks.cancelled").to_string(),
            Self::Searching => i18n::tr("search.searching").to_string(),
            Self::Error(error) => error.clone(),
            Self::Results {
                hits,
                files,
                truncated,
                ..
            } => {
                let more = if *truncated { "+" } else { "" };
                i18n::text(
                    "search.summary",
                    &[
                        ("hits".to_owned(), hits.to_string()),
                        ("more".to_owned(), more.to_owned()),
                        ("files".to_owned(), files.to_string()),
                    ],
                    &format!("{hits}{more} results in {files} files"),
                )
                .to_string()
            }
        }
    }
}

/// The Search panel view.
pub struct SearchPanel {
    model: Entity<WorkspaceModel>,
    field: Entity<TextInput>,
    options: FindOptions,
    rows: Vec<SearchRow>,
    summary: Summary,
    selection: Option<usize>,
    scroll: gpui::UniformListScrollHandle,
    debounce: Option<Task<()>>,
    generation: u64,
    cancel: Option<SearchCancel>,
    _field_events: Subscription,
    _locale: Subscription,
}

impl EventEmitter<SearchEvent> for SearchPanel {}

impl Drop for SearchPanel {
    fn drop(&mut self) {
        self.cancel_scan();
    }
}

impl SearchPanel {
    /// Creates the panel with an empty query.
    pub fn new(model: Entity<WorkspaceModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let owner = cx.weak_entity();
        let field = cx.new(|cx| {
            TextInput::new(window, cx)
                .on_vertical_arrow(move |down, _, cx| {
                    let _ = owner.update(cx, |this, cx| this.step_result(down, cx));
                })
                .placeholder(i18n::tr("search.in_workspace"), window, cx)
                .aria_label(i18n::tr("search.in_workspace"))
        });
        let events = cx.subscribe(&field, |this, _, event: &TextInputEvent, cx| match event {
            TextInputEvent::Changed => this.schedule(cx),
            TextInputEvent::Submitted { .. } => {
                if let Some(i) = this.selection {
                    this.click_row(i, cx);
                } else {
                    this.run(cx);
                }
            }
            TextInputEvent::Cancelled => {}
        });
        Self {
            model,
            field,
            options: FindOptions::default(),
            rows: Vec::new(),
            summary: Summary::default(),
            selection: None,
            scroll: gpui::UniformListScrollHandle::new(),
            debounce: None,
            generation: 0,
            cancel: None,
            _field_events: events,
            _locale: cx.observe_global_in::<Locale>(window, |this, window, cx| {
                let placeholder = i18n::tr("search.in_workspace");
                this.field.update(cx, |field, cx| {
                    field.set_placeholder(placeholder.clone(), window, cx);
                    field.set_aria_label(placeholder, cx);
                });
                cx.notify();
            }),
        }
    }

    /// The query field.
    #[must_use]
    pub fn field(&self) -> &Entity<TextInput> {
        &self.field
    }

    /// The results as shown.
    #[must_use]
    pub fn rows(&self) -> &[SearchRow] {
        &self.rows
    }

    /// The line under the field ("3 results in 2 files", an error, ...).
    #[must_use]
    pub fn summary(&self) -> String {
        self.summary.message()
    }

    /// The matching options.
    #[must_use]
    pub fn options(&self) -> FindOptions {
        self.options
    }

    /// Replaces the matching options and searches again.
    pub fn set_options(&mut self, options: FindOptions, cx: &mut Context<Self>) {
        self.options = options;
        self.run(cx);
    }

    /// Moves keyboard focus into the query field.
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.field.update(cx, |field, cx| {
            field.focus(window, cx);
            field.select_all(cx);
        });
    }

    /// Whether a background scan is still allowed to run.
    #[must_use]
    pub fn is_scanning(&self) -> bool {
        self.cancel
            .as_ref()
            .is_some_and(|cancel| !cancel.is_cancelled())
    }

    pub(crate) fn deactivate(&mut self, cx: &mut Context<Self>) {
        self.debounce = None;
        self.cancel_scan();
        self.generation = self.generation.wrapping_add(1);
        self.selection = None;
        self.rows.clear();
        self.summary = Summary::Idle;
        cx.notify();
    }

    fn cancel_scan(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.cancel();
        }
    }

    fn schedule(&mut self, cx: &mut Context<Self>) {
        if !crate::shell::desktop_plugins::WORKSPACE_TOOLS.enabled(cx) {
            return;
        }
        self.cancel_scan();
        self.selection = None;
        self.rows.clear();
        self.summary = if self.field.read(cx).value(cx).is_empty() {
            Summary::Idle
        } else {
            Summary::Searching
        };
        cx.notify();
        self.generation = self.generation.wrapping_add(1);
        self.debounce = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DEBOUNCE).await;
            this.update(cx, |this, cx| this.run(cx)).ok();
        }));
    }

    /// Runs the search for the current query and options right now.
    pub fn run(&mut self, cx: &mut Context<Self>) {
        if !crate::shell::desktop_plugins::WORKSPACE_TOOLS.enabled(cx) {
            return;
        }
        self.debounce = None;
        self.cancel_scan();
        self.generation = self.generation.wrapping_add(1);
        self.selection = None;
        let generation = self.generation;
        let pattern = self.field.read(cx).value(cx).to_string();
        if pattern.is_empty() {
            self.rows.clear();
            self.summary = Summary::Idle;
            cx.notify();
            return;
        }
        let query = SearchQuery {
            pattern,
            options: self.options,
            limit: HIT_LIMIT,
        };
        let snapshot = self.model.read(cx).session().snapshot();
        let task = ScanTask::start(
            self.model.read(cx).task_center(),
            TaskKind::Search,
            Scope::Workspace,
            "tasks.workspace_search",
            cx,
        );
        self.cancel = Some(task.cancel.clone());
        self.rows.clear();
        self.summary = Summary::Searching;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = task
                .run(cx, move |cancel, progress| {
                    snapshot.search_with_progress(&query, cancel, |update| progress.report(update))
                })
                .await;
            let (outcome, message) = match &result {
                Ok(results) => (Completion::Succeeded, summarize(results).message()),
                Err(error) => (Completion::Failed, error.to_string()),
            };
            let cancelled = cx.update(|cx| task.finish(outcome, message, cx));
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.cancel = None;
                if cancelled {
                    this.summary = Summary::Cancelled;
                    cx.notify();
                    return;
                }
                match result {
                    Ok(results) => {
                        let stale = {
                            let model = this.model.read(cx);
                            results.open_revisions.iter().any(|(id, revision)| {
                                model
                                    .document(*id)
                                    .is_none_or(|document| document.revision() != *revision)
                            })
                        };
                        if stale {
                            this.schedule(cx);
                            return;
                        }
                        this.rows = group_hits(&results);
                        this.selection = this
                            .rows
                            .iter()
                            .position(|r| matches!(r, SearchRow::Hit { .. }));
                        this.summary = summarize(&results);
                    }
                    Err(error) => {
                        this.rows.clear();
                        this.summary = Summary::Error(error.to_string());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn step_result(&mut self, down: bool, cx: &mut Context<Self>) {
        let mut hits = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| matches!(r, SearchRow::Hit { .. }))
            .map(|(i, _)| i);
        let next = if down {
            hits.find(|i| self.selection.is_none_or(|cur| *i > cur))
        } else {
            hits.rev()
                .find(|i| self.selection.is_none_or(|cur| *i < cur))
        };
        if let Some(i) = next {
            self.selection = Some(i);
            self.scroll.scroll_to_item(i, gpui::ScrollStrategy::Nearest);
            cx.notify();
        }
    }
    pub(crate) fn selected_path(&self) -> Option<&WorkspacePath> {
        match self.rows.get(self.selection?)? {
            SearchRow::File { path, .. } | SearchRow::Hit { path, .. } => Some(path),
        }
    }

    pub(crate) fn has_selection(&self) -> bool {
        self.selected_path().is_some()
    }

    /// Handles a click on row `index`.
    pub fn click_row(&mut self, index: usize, cx: &mut Context<Self>) {
        let event = match self.rows.get(index) {
            Some(SearchRow::File { path, .. }) => SearchEvent::Open {
                path: path.clone(),
                range: None,
            },
            Some(SearchRow::Hit { path, range, .. }) => SearchEvent::Open {
                path: path.clone(),
                range: Some(range.clone()),
            },
            None => return,
        };
        self.selection = Some(index);
        cx.notify();
        cx.emit(event);
    }

    fn flip(&mut self, edit: impl FnOnce(&mut FindOptions), cx: &mut Context<Self>) {
        edit(&mut self.options);
        self.run(cx);
    }
}

/// The hit line with the match highlighted, clipped to the row width.
fn hit_text(preview: &HitPreview, theme: &Theme) -> AnyElement {
    let highlight = HighlightStyle {
        background_color: Some(theme.selection),
        font_weight: Some(FontWeight::BOLD),
        ..HighlightStyle::default()
    };
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .child(
            StyledText::new(preview.text.clone())
                .with_highlights([(preview.highlight.clone(), highlight)]),
        )
        .into_any_element()
}

fn summarize(results: &SearchResults) -> Summary {
    let files = results
        .hits
        .iter()
        .map(|hit| &hit.path)
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    Summary::Results {
        hits: results.hits.len(),
        files,
        truncated: results.truncated,
        skipped: results.skipped.len(),
    }
}

impl Render for SearchPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(cx);
        let shell = theme.shell;
        let options = self.options;
        let count = self.rows.len();
        let status = matches!(&self.summary, Summary::Results { .. }).then(|| {
            div()
                .flex()
                .flex_col()
                .text_color(theme.text_muted)
                .child(self.summary.message())
                .children(
                    self.summary
                        .notices()
                        .into_iter()
                        .map(|notice| div().child(notice)),
                )
        });
        let result_count = match &self.summary {
            Summary::Results { hits, .. } => *hits,
            _ => 0,
        };
        let header = (count > 0).then(|| {
            SectionHeader::new(i18n::tr("search.results")).count(CountBadge::new(result_count))
        });
        let empty = match &self.summary {
            Summary::Idle => Some(
                EmptyState::new(Icon::Search, i18n::tr("search.empty_title"))
                    .description(i18n::tr("search.empty_description")),
            ),
            Summary::Cancelled => Some(EmptyState::new(Icon::Search, i18n::tr("tasks.cancelled"))),
            Summary::Searching => Some(EmptyState::new(Icon::Search, i18n::tr("search.searching"))),
            Summary::Error(error) => Some(
                EmptyState::new(Icon::Warning, i18n::tr("search.failed"))
                    .description(error.clone()),
            ),
            Summary::Results { hits: 0, .. } => Some(
                EmptyState::new(Icon::Search, i18n::tr("search.no_results"))
                    .description(i18n::tr("search.no_results_description"))
                    .action(
                        crate::components::Button::new("search-find-file")
                            .label(i18n::tr("workbench.find_file"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.emit(SearchEvent::FindFile(
                                    this.field.read(cx).value(cx).to_string(),
                                ))
                            })),
                    ),
            ),
            Summary::Results { .. } => None,
        };
        let content: AnyElement = if count == 0 {
            div().flex_1().min_h_0().children(empty).into_any_element()
        } else {
            uniform_list(
                "search-results",
                count,
                cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                    let theme = Theme::current(cx);
                    let rows: Vec<_> = range
                        .filter_map(|index| this.rows.get(index).map(|row| (index, row)))
                        .map(|(index, row)| {
                            let base = match row {
                                SearchRow::File { path, count } => {
                                    ListRow::new(("search-row", index), path.as_str().to_owned())
                                        .icon(Icon::FileText)
                                        .detail(CountBadge::new(*count))
                                        .tooltip(path.as_str().to_owned())
                                }
                                SearchRow::Hit {
                                    path,
                                    line,
                                    preview,
                                    ..
                                } => ListRow::new(("search-row", index), preview.text.clone())
                                    .rich_content(hit_text(preview, &theme))
                                    .depth(1)
                                    .detail(line.to_string())
                                    .tooltip(format!("{}:{line}", path.as_str())),
                            };
                            base.active(this.selection == Some(index))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.click_row(index, cx);
                                }))
                        })
                        .collect();
                    rows
                }),
            )
            .track_scroll(&self.scroll)
            .flex_1()
            .min_h_0()
            .w_full()
            .into_any_element()
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(shell.gap))
                    .p(px(shell.panel_padding))
                    .child(self.field.clone())
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(shell.gap))
                            .child(
                                icon_button("search-regex", Icon::Regex, i18n::tr("search.regex"))
                                    .selected(options.regex)
                                    .toggled(options.regex)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.flip(|o| o.regex = !o.regex, cx);
                                    })),
                            )
                            .child(
                                icon_button(
                                    "search-case",
                                    Icon::CaseSensitive,
                                    i18n::tr("search.case"),
                                )
                                .selected(options.case_sensitive)
                                .toggled(options.case_sensitive)
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.flip(|o| o.case_sensitive = !o.case_sensitive, cx);
                                    },
                                )),
                            )
                            .child(
                                icon_button(
                                    "search-word",
                                    Icon::WholeWord,
                                    i18n::tr("search.whole_word"),
                                )
                                .selected(options.whole_word)
                                .toggled(options.whole_word)
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.flip(|o| o.whole_word = !o.whole_word, cx);
                                    },
                                )),
                            ),
                    )
                    .text_size(px(shell.ui_font_size))
                    .text_color(theme.text_muted)
                    .children(status),
            )
            .children(header)
            .child(content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pica_workspace::{SearchHit, WorkspaceConfig, WorkspaceSession};

    fn paths(names: &[&str]) -> Vec<WorkspacePath> {
        let dir = tempfile::tempdir().expect("temp dir");
        let session =
            WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("workspace");
        names
            .iter()
            .map(|name| session.resolve(name).expect("resolve"))
            .collect()
    }

    fn hit(path: &WorkspacePath, line: u32) -> SearchHit {
        SearchHit {
            path: path.clone(),
            range: BufferOffset::new(0)..BufferOffset::new(1),
            line,
            preview: format!("line {line}"),
            preview_start: 0,
            preview_cut_end: false,
            preview_match: 0..4,
            revision: None,
        }
    }

    #[test]
    fn hits_group_under_one_heading_per_file() {
        let files = paths(&["a.md", "b/c.md"]);
        let results = SearchResults {
            hits: vec![hit(&files[0], 0), hit(&files[0], 4), hit(&files[1], 1)],
            ..SearchResults::default()
        };
        let rows = group_hits(&results);
        assert_eq!(rows.len(), 5);
        assert!(matches!(&rows[0], SearchRow::File { count: 2, .. }));
        assert!(matches!(&rows[1], SearchRow::Hit { line: 1, .. }));
        assert!(matches!(&rows[2], SearchRow::Hit { line: 5, .. }));
        assert!(matches!(&rows[3], SearchRow::File { count: 1, .. }));
        assert_eq!(
            summarize(&results),
            Summary::Results {
                hits: 3,
                files: 2,
                truncated: false,
                skipped: 0
            }
        );
    }

    #[test]
    fn no_hits_give_no_rows() {
        assert!(group_hits(&SearchResults::default()).is_empty());
    }

    #[test]
    fn a_truncated_search_says_so() {
        let files = paths(&["a.md"]);
        let results = SearchResults {
            hits: vec![hit(&files[0], 0)],
            truncated: true,
            ..SearchResults::default()
        };
        assert_eq!(
            summarize(&results),
            Summary::Results {
                hits: 1,
                files: 1,
                truncated: true,
                skipped: 0
            }
        );
    }
}
