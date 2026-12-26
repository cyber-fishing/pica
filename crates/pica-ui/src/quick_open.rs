//! Quick Open (`Mod+P`) powered by Rune's `Latest` latest-wins background
//! worker, frosted backdrop blur, spring entrance/exit transitions, and
//! zero-match fallback into Workspace Search.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use pica_settings::{RecentEntry, RecentKind};
use pica_workspace::{MarkdownSummary, ScanCancel, WorkspacePath, WorkspaceSession};

mod index;
use crate::async_slot::EventChannel;
use index::{Matches, NoteIndex, Query};
use rune::{
    El, InputMode, Key, KeyEvent, Latest, ScrollSpec, Span, TextEdit, Tx, Waker, col, el, rich,
    row, text, text_input,
};

use crate::i18n::tr;
use crate::theme::{WorkbenchTheme, focus_color};
use crate::ui_kit::{SpotlightConfig, SpotlightDismiss, button_base, spotlight_modal};

/// Root key of the Quick Open overlay.
pub(crate) const QUICK_OPEN_KEY: &str = "quick-open";
/// Key of the Quick Open search input.
pub(crate) const QUICK_OPEN_QUERY_KEY: &str = "quick-open-query";
/// Maximum rows rendered in the palette.
pub(crate) const ROW_LIMIT: usize = 50;

/// Scope filter tab inside unified Quick Open (`Mod+P`, #598 M1.3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum QuickOpenTab {
    /// Files, headings, and full-text body matches combined.
    #[default]
    All,
    /// Filenames, paths, titles, and section headings only.
    FilesAndHeadings,
    /// Full-text body matches with line snippets only.
    FullText,
}

/// One ranked file, heading, or full-text match row in Quick Open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct QuickOpenRow {
    /// Workspace-relative `/`-separated path.
    pub path: String,
    /// File name component.
    pub name: String,
    /// Parent directory component (empty for root files).
    pub directory: String,
    /// Extracted H1/frontmatter title, if any.
    pub title: Option<String>,
    /// Section heading that matched the current query, if any.
    pub matched_heading: Option<String>,
    /// Full-text body match `(1-based line, trimmed snippet)`, if any (#598 M1.3).
    pub matched_snippet: Option<(usize, String)>,
    /// Character indices inside `path` matched by the fuzzy query.
    pub positions: Vec<usize>,
    /// Whether this row is a PDF resource.
    pub is_pdf: bool,
    /// Whether this row is starred in the current workspace.
    pub is_starred: bool,
    /// Whether this row came from recent files.
    pub is_recent: bool,
}

/// Outcome emitted when the user confirms a Quick Open entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum QuickOpenAction {
    /// Open a workspace-relative path (Markdown, PDF, or resource).
    OpenPath(String),
    /// Navigate to a section when it supplied the match.
    OpenHeading { path: String, heading: String },
    /// Navigate directly to a 1-based line matched by full-text search (#598 M1.3).
    OpenMatch { path: String, line: usize },
    /// Fall back to full-text Workspace Search with the current query.
    SearchWorkspace(String),
}

impl QuickOpenRow {
    fn action(&self) -> QuickOpenAction {
        if let Some(heading) = &self.matched_heading {
            QuickOpenAction::OpenHeading {
                path: self.path.clone(),
                heading: heading.clone(),
            }
        } else if let Some((line, _)) = &self.matched_snippet {
            QuickOpenAction::OpenMatch {
                path: self.path.clone(),
                line: *line,
            }
        } else {
            QuickOpenAction::OpenPath(self.path.clone())
        }
    }
}

struct WalkResult {
    generation: u64,
    files: Vec<WorkspacePath>,
}

struct RankResult {
    generation: u64,
    matches: Matches,
}

/// Per-window Quick Open state with Rune [`Latest`] async listing and ranking.
pub(crate) struct QuickOpen {
    open: bool,
    query: TextEdit,
    all_files: Arc<Vec<WorkspacePath>>,
    recents: Vec<String>,
    starred: Vec<String>,
    meta: HashMap<String, MarkdownSummary>,
    index: Option<Arc<NoteIndex>>,
    rank_cancel: Option<ScanCancel>,
    rank_generation: u64,
    early: EventChannel<RankResult>,
    ranking: bool,
    pending_confirm: Option<bool>,
    rows: Vec<QuickOpenRow>,
    tab: QuickOpenTab,
    selected: usize,
    loading: bool,
    generation: u64,
    walk_cancel: Option<ScanCancel>,
    walk_worker: Latest<WalkResult>,
    rank_worker: Latest<RankResult>,
}

impl Default for QuickOpen {
    fn default() -> Self {
        Self::new()
    }
}

impl QuickOpen {
    /// Creates a closed Quick Open palette.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            open: false,
            query: TextEdit::new(""),
            all_files: Arc::default(),
            recents: Vec::new(),
            starred: Vec::new(),
            meta: HashMap::new(),
            index: None,
            rank_cancel: None,
            rank_generation: 0,
            early: EventChannel::new(),
            ranking: false,
            pending_confirm: None,
            rows: Vec::new(),
            tab: QuickOpenTab::All,
            selected: 0,
            loading: false,
            generation: 0,
            walk_cancel: None,
            walk_worker: Latest::default(),
            rank_worker: Latest::default().debounce(Duration::from_millis(30)),
        }
    }

    /// Attaches the runtime waker so background listing/ranking wakes `poll`.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.early.install_waker(waker.clone());
        self.walk_worker.set_waker(waker.clone());
        self.rank_worker.set_waker(waker);
    }

    /// Whether the palette is open.
    #[must_use]
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    /// Ranked rows currently displayed.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn rows(&self) -> &[QuickOpenRow] {
        &self.rows
    }

    /// Opens Quick Open with workspace starred notes ranked first on empty query,
    /// plus off-thread H1 title, `##` heading, and opening-lines preview indexing.
    pub(crate) fn open_with_starred(
        &mut self,
        workspace: &WorkspaceSession,
        recent_entries: &[RecentEntry],
        starred_paths: &[String],
    ) {
        self.close();
        self.open = true;
        self.tab = QuickOpenTab::All;
        self.query = TextEdit::new("");
        self.selected = 0;
        self.generation = self.generation.saturating_add(1);
        self.recents = filter_recent_files(workspace, recent_entries);
        self.starred = starred_paths.to_vec();
        self.index = Some(Arc::new(NoteIndex::new(workspace)));
        self.loading = true;
        let cancel = ScanCancel::new();
        self.walk_cancel = Some(cancel.clone());
        let lister = workspace.file_lister();
        self.walk_worker.request(
            (lister, cancel, self.generation),
            |(lister, cancel, generation)| WalkResult {
                generation,
                files: lister.list_cancellable(&cancel),
            },
        );
    }

    /// Closes Quick Open and cancels any in-flight scan.
    pub(crate) fn close(&mut self) {
        self.open = false;
        self.pending_confirm = None;
        self.ranking = false;
        self.rows.clear();
        self.all_files = Arc::default();
        self.meta.clear();
        self.index = None;
        self.cancel_ranking();
        self.loading = false;
        if let Some(cancel) = self.walk_cancel.take() {
            cancel.cancel();
        }
        self.walk_worker.cancel();
    }

    /// Drains finished background walk and fuzzy-rank tasks; returns `true` if
    /// visible rows or loading state changed.
    pub(crate) fn poll(&mut self) -> bool {
        let mut changed = false;
        if let Some(walk) = self.walk_worker.take()
            && self.open
            && walk.generation == self.generation
        {
            self.all_files = Arc::new(walk.files);
            self.loading = false;
            self.schedule_rank();
            changed = true;
        }
        while let Some(early) = self.early.try_recv() {
            if self.open && self.ranking && early.generation == self.rank_generation {
                self.show_matches(early.matches);
                changed = true;
            }
        }
        if let Some(ranked) = self.rank_worker.take()
            && self.open
            && ranked.generation == self.rank_generation
        {
            self.ranking = false;
            self.show_matches(ranked.matches);
            changed = true;
        }
        changed
    }

    fn show_matches(&mut self, matches: Matches) {
        // A later batch can enrich results. Never move an explicit selection
        // to a different file merely because the ordering changed.
        let selected = self.rows.get(self.selected).map(|row| &row.path);
        self.selected = selected
            .and_then(|path| matches.rows.iter().position(|row| &row.path == path))
            .unwrap_or(0);
        self.rows = matches.rows;
        self.meta = matches.meta;
    }

    #[cfg(test)]
    pub(crate) fn set_query(&mut self, query: &str) {
        self.query = TextEdit::new(query);
        self.schedule_rank();
    }

    fn cancel_ranking(&mut self) {
        self.rank_generation = self.rank_generation.wrapping_add(1);
        if let Some(cancel) = self.rank_cancel.take() {
            cancel.cancel();
        }
        self.rank_worker.cancel();
        self.ranking = false;
        while self.early.try_recv().is_some() {}
    }

    fn schedule_rank(&mut self) {
        self.cancel_ranking();
        self.rows.clear();
        self.meta.clear();
        self.selected = 0;
        if self.loading || self.all_files.is_empty() {
            return;
        }
        self.ranking = true;
        let cancel = ScanCancel::new();
        self.rank_cancel = Some(cancel.clone());
        let generation = self.rank_generation;
        let early = self.early.sender();
        let payload = (
            Arc::clone(&self.all_files),
            self.recents.clone(),
            self.starred.clone(),
            self.index.clone(),
            self.query.text.clone(),
        );
        self.rank_worker
            .request(payload, move |(files, recents, starred, index, query)| {
                let task = Query {
                    files: &files,
                    recents: &recents,
                    starred: &starred,
                    index: index.as_deref(),
                    query: &query,
                    cancel: &cancel,
                };
                let matches = task.run(|matches| {
                    if !cancel.is_cancelled() {
                        early.send(RankResult {
                            generation,
                            matches,
                        });
                    }
                });
                RankResult {
                    generation,
                    matches,
                }
            });
    }

    /// Switches the active Quick Open result filter tab (`All` / `Files` / `FullText`).
    pub(crate) fn set_tab(&mut self, tab: QuickOpenTab) {
        if self.tab != tab {
            self.tab = tab;
            self.selected = 0;
        }
    }

    /// Returns rows matching the active [`QuickOpenTab`].
    #[must_use]
    pub(crate) fn visible_rows(&self) -> Vec<&QuickOpenRow> {
        self.rows
            .iter()
            .filter(|r| match self.tab {
                QuickOpenTab::All => true,
                QuickOpenTab::FilesAndHeadings => r.matched_snippet.is_none(),
                QuickOpenTab::FullText => r.matched_snippet.is_some(),
            })
            .collect()
    }

    /// Moves selection up or down with wrap-around.
    pub(crate) fn move_selection(&mut self, delta: isize) {
        let len = self.visible_rows().len();
        if len == 0 {
            self.selected = 0;
            return;
        }
        self.selected = (self.selected as isize + delta).rem_euclid(len as isize) as usize;
    }

    fn busy(&self) -> bool {
        (self.ranking && self.rows.is_empty()) || self.loading
    }

    // Enter can arrive before the initial directory walk or a debounced rank.
    // The next edit or dismissal cancels that intent.
    fn submit(&mut self, search: bool) -> Option<QuickOpenAction> {
        if self.busy() {
            self.pending_confirm = Some(search);
            return None;
        }
        self.confirm(search)
    }

    pub(crate) fn take_ready_action(&mut self) -> Option<QuickOpenAction> {
        if !self.open || self.busy() {
            return None;
        }
        let search = self.pending_confirm.take()?;
        self.confirm(search)
    }

    /// Confirms the highlighted row, or falls back to Workspace Search if empty.
    #[must_use]
    pub(crate) fn confirm(&self, allow_workspace_search: bool) -> Option<QuickOpenAction> {
        if self.busy() {
            return None;
        }
        let visible = self.visible_rows();
        if let Some(row) = visible.get(self.selected) {
            return Some(row.action());
        }
        let query = self.query.text.trim();
        if allow_workspace_search && !query.is_empty() {
            return Some(QuickOpenAction::SearchWorkspace(query.to_owned()));
        }
        None
    }
}

fn filter_recent_files(workspace: &WorkspaceSession, entries: &[RecentEntry]) -> Vec<String> {
    let root = workspace.root();
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for entry in entries {
        if entry.kind != RecentKind::File {
            continue;
        }
        let Ok(rel) = entry.path.strip_prefix(root) else {
            continue;
        };
        let Some(rel_str) = rel.to_str() else {
            continue;
        };
        let normalized = rel_str.replace('\\', "/");
        // Only a listed path can become a row. Compare strings here and
        // avoid filesystem probes on the input thread.
        if seen.insert(normalized.clone()) {
            out.push(normalized);
        }
    }
    out
}

#[cfg(test)]
fn rows_for(files: &[WorkspacePath], recents: &[WorkspacePath], query: &str) -> Vec<QuickOpenRow> {
    let recents = recents
        .iter()
        .map(|p| p.as_str().to_owned())
        .collect::<Vec<_>>();
    Query {
        files,
        recents: &recents,
        starred: &[],
        index: None,
        query,
        cancel: &ScanCancel::new(),
    }
    .run(|_| {})
    .rows
}

fn make_row(
    path: &WorkspacePath,
    title: Option<String>,
    matched_heading: Option<String>,
    positions: Vec<usize>,
    is_starred: bool,
    is_recent: bool,
) -> QuickOpenRow {
    let raw = path.as_str();
    let (directory, name) = match raw.rsplit_once('/') {
        Some((dir, file)) => (dir.to_owned(), file.to_owned()),
        None => (String::new(), raw.to_owned()),
    };
    QuickOpenRow {
        path: raw.to_owned(),
        name,
        directory,
        title,
        matched_heading,
        matched_snippet: None,
        positions,
        is_pdf: path.is_pdf(),
        is_starred,
        is_recent,
    }
}

mod view;
pub(crate) use view::view_with_width;

#[cfg(test)]
#[path = "quick_open_tests.rs"]
mod tests;
