//! Quick Open (`Mod+P`) powered by Rune's `Latest` latest-wins background
//! worker, frosted backdrop blur, spring entrance/exit transitions, and
//! zero-match fallback into Workspace Search.

use std::collections::HashSet;
use std::time::Duration;

use pica_settings::{RecentEntry, RecentKind};
use pica_workspace::{ScanCancel, WorkspacePath, WorkspaceSession, rank_paths_cancellable};
use rune::{
    El, InputMode, Key, KeyEvent, Latest, ScrollSpec, Span, Spring, SpringPair, TextEdit,
    Transition, Tx, Waker, col, el, rich, row, text, text_input,
};

use crate::i18n::tr;
use crate::theme::{WorkbenchTheme, focus_color, frosted_surface};

/// Root key of the Quick Open overlay.
pub(crate) const QUICK_OPEN_KEY: &str = "quick-open";
/// Key of the Quick Open search input.
pub(crate) const QUICK_OPEN_QUERY_KEY: &str = "quick-open-query";
/// Maximum rows rendered in the palette.
pub(crate) const ROW_LIMIT: usize = 50;

/// One ranked file row in Quick Open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct QuickOpenRow {
    /// Workspace-relative `/`-separated path.
    pub path: String,
    /// File name component.
    pub name: String,
    /// Parent directory component (empty for root files).
    pub directory: String,
    /// Byte indices inside `path` matched by the fuzzy query.
    pub positions: Vec<usize>,
    /// Whether this row is a PDF resource.
    pub is_pdf: bool,
    /// Whether this row came from recent files.
    pub is_recent: bool,
}

/// Outcome emitted when the user confirms a Quick Open entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum QuickOpenAction {
    /// Open a workspace-relative path (Markdown, PDF, or resource).
    OpenPath(String),
    /// Fall back to full-text Workspace Search with the current query.
    SearchWorkspace(String),
}

struct WalkResult {
    generation: u64,
    files: Vec<WorkspacePath>,
}

struct RankResult {
    generation: u64,
    query: String,
    rows: Vec<QuickOpenRow>,
}

/// Per-window Quick Open state with Rune [`Latest`] async listing and ranking.
pub(crate) struct QuickOpen {
    open: bool,
    query: TextEdit,
    all_files: Vec<WorkspacePath>,
    recents: Vec<WorkspacePath>,
    rows: Vec<QuickOpenRow>,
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
            all_files: Vec::new(),
            recents: Vec::new(),
            rows: Vec::new(),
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

    /// Opens Quick Open, collects recent files inside `workspace`, and kicks off a
    /// cancellable background file walk via Rune's `Latest` pool.
    pub(crate) fn open(&mut self, workspace: &WorkspaceSession, recent_entries: &[RecentEntry]) {
        self.open = true;
        self.query = TextEdit::new("");
        self.selected = 0;
        self.generation = self.generation.saturating_add(1);
        self.recents = filter_recent_files(workspace, recent_entries);
        self.rows = rows_for(&self.all_files, &self.recents, "");
        self.loading = true;
        if let Some(prev) = self.walk_cancel.take() {
            prev.cancel();
        }
        let cancel = ScanCancel::new();
        self.walk_cancel = Some(cancel.clone());
        let lister = workspace.file_lister();
        let gen_id = self.generation;
        self.walk_worker
            .request((lister, cancel, gen_id), |(lister, cancel, gen_id)| {
                let files = lister.list_cancellable(&cancel);
                WalkResult {
                    generation: gen_id,
                    files,
                }
            });
    }

    /// Closes Quick Open and cancels any in-flight scan.
    pub(crate) fn close(&mut self) {
        self.open = false;
        self.loading = false;
        if let Some(cancel) = self.walk_cancel.take() {
            cancel.cancel();
        }
        self.walk_worker.cancel();
        self.rank_worker.cancel();
    }

    /// Drains finished background walk and fuzzy-rank tasks; returns `true` if
    /// visible rows or loading state changed.
    pub(crate) fn poll(&mut self) -> bool {
        let mut changed = false;
        if let Some(walk) = self.walk_worker.take()
            && walk.generation == self.generation
        {
            self.all_files = walk.files;
            self.loading = false;
            self.schedule_rank();
            changed = true;
        }
        if let Some(ranked) = self.rank_worker.take()
            && ranked.generation == self.generation
            && ranked.query == self.query.text
        {
            self.rows = ranked.rows;
            self.selected = self.selected.min(self.rows.len().saturating_sub(1));
            changed = true;
        }
        changed
    }

    /// Updates query text and triggers ranking.
    #[cfg(test)]
    pub(crate) fn set_query(&mut self, query: &str) {
        self.query = TextEdit::new(query);
        self.selected = 0;
        self.rows = rows_for(&self.all_files, &self.recents, query);
        self.schedule_rank();
    }

    fn schedule_rank(&mut self) {
        let query = self.query.text.clone();
        if self.all_files.len() <= 2_000 {
            self.rows = rows_for(&self.all_files, &self.recents, &query);
            self.selected = self.selected.min(self.rows.len().saturating_sub(1));
            return;
        }
        let payload = (
            self.all_files.clone(),
            self.recents.clone(),
            query,
            self.generation,
        );
        self.rank_worker
            .request(payload, |(files, recents, query, gen_id)| {
                let rows = rows_for(&files, &recents, &query);
                RankResult {
                    generation: gen_id,
                    query,
                    rows,
                }
            });
    }

    /// Moves selection up or down with wrap-around.
    pub(crate) fn move_selection(&mut self, delta: isize) {
        if self.rows.is_empty() {
            self.selected = 0;
            return;
        }
        let len = self.rows.len() as isize;
        self.selected = (self.selected as isize + delta).rem_euclid(len) as usize;
    }

    /// Confirms the highlighted row, or falls back to Workspace Search if empty.
    #[must_use]
    pub(crate) fn confirm(&self, allow_workspace_search: bool) -> Option<QuickOpenAction> {
        if let Some(row) = self.rows.get(self.selected) {
            return Some(QuickOpenAction::OpenPath(row.path.clone()));
        }
        let query = self.query.text.trim();
        if allow_workspace_search && !query.is_empty() {
            return Some(QuickOpenAction::SearchWorkspace(query.to_owned()));
        }
        None
    }
}

fn filter_recent_files(
    workspace: &WorkspaceSession,
    entries: &[RecentEntry],
) -> Vec<WorkspacePath> {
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
        if let Ok(ws_path) = workspace.resolve(&normalized)
            && seen.insert(ws_path.as_str().to_owned())
        {
            out.push(ws_path);
        }
    }
    out
}

/// Ranks `files` and `recents` for `query`, capping at [`ROW_LIMIT`].
#[must_use]
pub(crate) fn rows_for(
    files: &[WorkspacePath],
    recents: &[WorkspacePath],
    query: &str,
) -> Vec<QuickOpenRow> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        let mut seen = HashSet::new();
        let mut rows = Vec::with_capacity(ROW_LIMIT);
        for path in recents {
            if files.iter().any(|f| f == path) && seen.insert(path.as_str()) {
                rows.push(make_row(path, Vec::new(), true));
                if rows.len() >= ROW_LIMIT {
                    return rows;
                }
            }
        }
        for path in files {
            if seen.insert(path.as_str()) {
                rows.push(make_row(path, Vec::new(), false));
                if rows.len() >= ROW_LIMIT {
                    break;
                }
            }
        }
        return rows;
    }

    let cancel = ScanCancel::new();
    let recent_set: HashSet<&str> = recents.iter().map(WorkspacePath::as_str).collect();
    let ranked = rank_paths_cancellable(trimmed, files, ROW_LIMIT, &cancel);
    ranked
        .into_iter()
        .filter_map(|hit| {
            let path = files.get(hit.index)?;
            Some(make_row(
                path,
                hit.matched.positions,
                recent_set.contains(path.as_str()),
            ))
        })
        .collect()
}

fn make_row(path: &WorkspacePath, positions: Vec<usize>, is_recent: bool) -> QuickOpenRow {
    let raw = path.as_str();
    let (directory, name) = match raw.rsplit_once('/') {
        Some((dir, file)) => (dir.to_owned(), file.to_owned()),
        None => (String::new(), raw.to_owned()),
    };
    QuickOpenRow {
        path: raw.to_owned(),
        name,
        directory,
        positions,
        is_pdf: path.is_pdf(),
        is_recent,
    }
}

/// Builds the frosted, spring-animated Quick Open overlay when open.
pub(crate) fn view<S: 'static>(
    panel: &QuickOpen,
    theme: WorkbenchTheme,
    allow_workspace_search: bool,
    lens: impl Fn(&mut S) -> &mut QuickOpen + Clone + 'static,
    on_action: impl Fn(&mut S, QuickOpenAction, &mut Tx) + Clone + 'static,
    on_close: impl Fn(&mut S, &mut Tx) + Clone + 'static,
) -> Option<El> {
    if !panel.is_open() {
        return None;
    }

    let query_lens = lens.clone();
    let change_lens = lens.clone();
    let key_lens = lens.clone();
    let key_action = on_action.clone();
    let key_close = on_close.clone();
    let backdrop_close = on_close.clone();

    let mut list = col()
        .key("quick-open-list")
        .w_full()
        .max_h(340.0)
        .pr(12.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .gap(2.0);

    if panel.rows.is_empty() {
        let query = panel.query.text.trim().to_owned();
        if allow_workspace_search && !query.is_empty() {
            let fallback_action = on_action.clone();
            let fallback_query = query.clone();
            list = list.child(
                row()
                    .key("quick-open-search-fallback")
                    .role("button")
                    .w_full()
                    .px(12.0)
                    .py(10.0)
                    .radius(6.0)
                    .fill(theme.active_tab)
                    .items_center()
                    .justify_between()
                    .on_press_tx(move |state: &mut S, tx| {
                        fallback_action(
                            state,
                            QuickOpenAction::SearchWorkspace(fallback_query.clone()),
                            tx,
                        );
                    })
                    .child(
                        text(format!("{} “{query}”", tr("menu.search_workspace")))
                            .font(theme.ui)
                            .color(theme.ink),
                    )
                    .child(text("Enter").font(theme.detail).color(theme.muted)),
            );
        } else {
            list = list.child(
                el().key("quick-open-empty")
                    .w_full()
                    .px(12.0)
                    .py(16.0)
                    .child(
                        text(if panel.loading {
                            tr("search.searching")
                        } else {
                            tr("quick_open.empty")
                        })
                        .font(theme.detail)
                        .color(theme.muted),
                    ),
            );
        }
    } else {
        for (index, item) in panel.rows.iter().enumerate() {
            let selected = index == panel.selected;
            let row_action = on_action.clone();
            let path = item.path.clone();
            let name_offset = item.path.len().saturating_sub(item.name.len());
            let badge = if item.is_pdf {
                "PDF"
            } else if item.is_recent {
                "Recent"
            } else {
                ""
            };
            list = list.child(
                row()
                    .key(format!("quick-open-row-{index}"))
                    .role("option")
                    .w_full()
                    .px(10.0)
                    .py(7.0)
                    .radius(6.0)
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .fill(if selected {
                        theme.active_tab
                    } else {
                        rune::Color::TRANSPARENT
                    })
                    .hover_fill(theme.hover)
                    .on_press_tx(move |state: &mut S, tx| {
                        row_action(state, QuickOpenAction::OpenPath(path.clone()), tx);
                    })
                    .child(
                        row()
                            .items_center()
                            .gap(8.0)
                            .min_w(0.0)
                            .child(highlighted_name(
                                &item.name,
                                name_offset,
                                &item.positions,
                                theme,
                            ))
                            .child(
                                text(&item.directory)
                                    .font(theme.detail)
                                    .color(theme.muted)
                                    .truncate(),
                            ),
                    )
                    .child(text(badge).font(theme.detail).color(theme.accent)),
            );
        }
    }

    let modal_transition = Transition::scale(0.97)
        .combined(Transition::opacity())
        .springs(SpringPair::new(Spring::SNAPPY, Spring::SMOOTH));

    let card = frosted_surface(
        col()
            .key("quick-open-card")
            .w(560.0)
            .max_w(620.0)
            .px(12.0)
            .py(12.0)
            .gap(8.0)
            .transition(modal_transition)
            .on_key_preview(move |state: &mut S, event: &KeyEvent, tx| {
                let ctrl_n = event.mods.ctrl
                    && (matches!(event.key, Key::Command('n'))
                        || matches!(&event.key, Key::Text(t) if t == "n"));
                let ctrl_p = event.mods.ctrl
                    && (matches!(event.key, Key::Command('p'))
                        || matches!(&event.key, Key::Text(t) if t == "p"));
                if ctrl_n {
                    key_lens(state).move_selection(1);
                    return true;
                }
                if ctrl_p {
                    key_lens(state).move_selection(-1);
                    return true;
                }
                match event.key {
                    Key::Escape => {
                        key_close(state, tx);
                        true
                    }
                    Key::Down => {
                        key_lens(state).move_selection(1);
                        true
                    }
                    Key::Up => {
                        key_lens(state).move_selection(-1);
                        true
                    }
                    Key::Enter => {
                        let action = key_lens(state).confirm(allow_workspace_search);
                        if let Some(action) = action {
                            key_action(state, action, tx);
                        }
                        true
                    }
                    _ => false,
                }
            })
            .child(
                text_input(&panel.query, theme.ui)
                    .key(QUICK_OPEN_QUERY_KEY)
                    .single_line()
                    .input_mode(InputMode::Search)
                    .placeholder(tr("quick_open.placeholder"), theme.muted)
                    .color(theme.ink)
                    .caret(theme.accent, theme.selection)
                    .autofocus()
                    .w_full()
                    .px(10.0)
                    .py(8.0)
                    .radius(6.0)
                    .fill(theme.paper)
                    .border(1.0, focus_color(theme))
                    .on_edit(move |state: &mut S| &mut query_lens(state).query)
                    .on_input_change(move |state: &mut S, _text| {
                        let panel = change_lens(state);
                        panel.selected = 0;
                        panel.schedule_rank();
                    }),
            )
            .child(
                rune_kit::scroll_bar(
                    &theme.kit(),
                    "quick-open-list",
                    "quick-open-scrollbar",
                    list,
                )
                .w_full()
                .max_h(340.0),
            ),
        theme,
        12.0,
    );

    Some(
        col()
            .key(QUICK_OPEN_KEY)
            .w_full()
            .h_full()
            .absolute(0.0, 0.0)
            .fill(theme.kit().c.scrim)
            .items_center()
            .pt(72.0)
            .on_press_tx(move |state: &mut S, tx| backdrop_close(state, tx))
            .child(card),
    )
}

fn highlighted_name(
    name: &str,
    name_offset: usize,
    positions: &[usize],
    theme: WorkbenchTheme,
) -> El {
    let mut spans = Vec::new();
    for (idx, ch) in name.char_indices() {
        let global_byte = name_offset + idx;
        if positions.contains(&global_byte)
            && let (Ok(start), Ok(end)) = (u32::try_from(idx), u32::try_from(idx + ch.len_utf8()))
        {
            spans.push(Span {
                start,
                end,
                color: Some(theme.accent),
                weight: Some(680.0),
                ..Span::default()
            });
        }
    }
    if spans.is_empty() {
        text(name).font(theme.ui).color(theme.ink)
    } else {
        rich(name, spans).font(theme.ui).color(theme.ink)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws(root: &WorkspaceSession, rel: &str) -> WorkspacePath {
        root.resolve(rel).expect("valid path")
    }

    #[test]
    fn empty_query_orders_recents_first_and_fuzzy_ranks_matches() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("alpha.md"), "# A").expect("write");
        std::fs::create_dir_all(dir.path().join("docs")).expect("mkdir");
        std::fs::write(dir.path().join("docs/guide.pdf"), b"%PDF-1.4").expect("write");
        std::fs::create_dir_all(dir.path().join("notes")).expect("mkdir");
        std::fs::write(dir.path().join("notes/周报.md"), "# 周报").expect("write");
        let session =
            WorkspaceSession::open(dir.path(), pica_workspace::WorkspaceConfig::default())
                .expect("open");

        let files = vec![
            ws(&session, "alpha.md"),
            ws(&session, "docs/guide.pdf"),
            ws(&session, "notes/周报.md"),
        ];
        let recents = vec![ws(&session, "notes/周报.md")];
        let empty = rows_for(&files, &recents, "");
        assert_eq!(empty[0].path, "notes/周报.md");
        assert!(empty[0].is_recent);
        assert!(empty.iter().any(|r| r.path == "docs/guide.pdf" && r.is_pdf));

        let filtered = rows_for(&files, &recents, "周报");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].path, "notes/周报.md");
    }

    #[test]
    fn zero_match_falls_back_to_workspace_search() {
        let mut qo = QuickOpen::new();
        qo.set_query("needle");
        assert_eq!(
            qo.confirm(true),
            Some(QuickOpenAction::SearchWorkspace("needle".to_owned()))
        );
        assert_eq!(qo.confirm(false), None);
    }
}
