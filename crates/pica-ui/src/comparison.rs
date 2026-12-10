//! Read-only Disk Conflict & Crash Recovery comparison dialog powered by
//! `rune_kit::diff::DiffView` (Myers word-level Unified / Split diff) with
//! 3,500-character page chunking so giant single-line files never freeze the UI.
//!
//! Destructive resolutions (`KeepMine`, `ReloadDisk`, `SaveCopy`) are strictly
//! pinned to the exact `(DocumentId, Revision)` captured when opened.

use pica_buffer::Revision;
use pica_workspace::DocumentId;
use rune::{El, Tx, col, el, row, text};
use rune_kit::diff::{DiffMode, DiffState, DiffView, FileDiff};
use rune_kit::{Button, ButtonVariant, Dialog, SegmentedControl};

use crate::i18n::tr;
use crate::theme::WorkbenchTheme;

/// Maximum UTF-8 characters per comparison page (matches GPUI).
pub(crate) const PAGE_CHAR_LIMIT: usize = 3_500;

/// Origin of a comparison dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ComparisonKind {
    /// Open document diverged from the file on disk.
    DiskConflict {
        /// Canonical document ID.
        document: DocumentId,
        /// Revision pinned at dialog open time.
        revision: Revision,
    },
    /// Startup crash-recovery draft differs from disk.
    #[allow(dead_code)]
    CrashRecovery {
        /// Workspace-relative path of the draft.
        path: String,
    },
}

/// Resolution chosen by the user in the comparison dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ComparisonResolution {
    /// Overwrite disk with the local/recovered version.
    KeepMine(ComparisonKind),
    /// Discard local/recovered edits and reload from disk.
    ReloadDisk(ComparisonKind),
    /// Save local/recovered version to a new copy, keeping disk intact.
    SaveCopy(ComparisonKind),
    /// Close without changing disk or buffer.
    #[allow(dead_code)]
    Dismiss,
}

/// Stateful read-only comparison dialog hosting a paged `rune_kit::diff::DiffState`.
pub(crate) struct ComparisonDialog {
    open: bool,
    kind: Option<ComparisonKind>,
    path_label: String,
    pages: Vec<FileDiff>,
    page: usize,
    diff_state: DiffState,
}

impl Default for ComparisonDialog {
    fn default() -> Self {
        Self::new()
    }
}

impl ComparisonDialog {
    /// Creates a closed comparison dialog.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            open: false,
            kind: None,
            path_label: String::new(),
            pages: Vec::new(),
            page: 0,
            diff_state: DiffState::new(Vec::new()),
        }
    }

    /// Whether the dialog is open.
    #[must_use]
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    /// Opens the comparison dialog comparing `disk_text` (Old) vs `mine_text` (New),
    /// computing an aligned full-document diff first and paginating aligned hunks/lines
    /// so line insertions on Page 1 never desynchronize Page 2+.
    pub(crate) fn open(
        &mut self,
        kind: ComparisonKind,
        path_label: String,
        disk_text: &str,
        mine_text: &str,
    ) {
        self.open = true;
        self.kind = Some(kind);
        self.path_label = path_label;
        self.pages = build_aligned_diff_pages(&self.path_label, disk_text, mine_text);
        self.page = 0;
        self.rebuild_page_diff();
    }

    /// Closes the dialog.
    pub(crate) fn close(&mut self) {
        self.open = false;
        self.kind = None;
        self.pages.clear();
    }

    /// Number of comparison pages.
    #[must_use]
    pub(crate) fn page_count(&self) -> usize {
        self.pages.len().max(1)
    }

    /// Navigates to page `index` (0-based, clamped).
    pub(crate) fn set_page(&mut self, index: usize) {
        let clamped = index.min(self.page_count().saturating_sub(1));
        if clamped != self.page {
            self.page = clamped;
            self.rebuild_page_diff();
        }
    }

    /// Switches Unified vs Split diff mode.
    pub(crate) fn set_mode(&mut self, mode: DiffMode) {
        self.diff_state.set_mode(mode);
    }

    fn rebuild_page_diff(&mut self) {
        let mode = self.diff_state.mode();
        let files = self
            .pages
            .get(self.page)
            .cloned()
            .into_iter()
            .collect::<Vec<_>>();
        self.diff_state = DiffState::new(files);
        self.diff_state.set_mode(mode);
    }
}

fn has_pathological_single_line(text: &str) -> bool {
    text.lines().any(|line| line.len() > 32_768)
}

fn build_aligned_diff_pages(path_label: &str, disk_text: &str, mine_text: &str) -> Vec<FileDiff> {
    if has_pathological_single_line(disk_text) || has_pathological_single_line(mine_text) {
        let disk_chunks = chunk_chars(disk_text, PAGE_CHAR_LIMIT);
        let mine_chunks = chunk_chars(mine_text, PAGE_CHAR_LIMIT);
        let count = disk_chunks.len().max(mine_chunks.len()).max(1);
        return (0..count)
            .map(|i| {
                let old = disk_chunks.get(i).map_or("", String::as_str);
                let new = mine_chunks.get(i).map_or("", String::as_str);
                FileDiff::from_texts(path_label, old, new)
            })
            .collect();
    }

    let full = FileDiff::from_texts(path_label, disk_text, mine_text);
    if full.hunks.is_empty() {
        return vec![full];
    }

    let mut pages: Vec<FileDiff> = Vec::new();
    let mut cur_hunks = Vec::new();
    let mut cur_chars = 0usize;

    for hunk in &full.hunks {
        let hunk_chars: usize = hunk.lines.iter().map(|l| l.text.chars().count() + 1).sum();
        if !cur_hunks.is_empty() && cur_chars + hunk_chars > PAGE_CHAR_LIMIT {
            let mut page_diff = full.clone();
            page_diff.hunks = std::mem::take(&mut cur_hunks);
            pages.push(page_diff);
            cur_chars = 0;
        }
        if hunk_chars <= PAGE_CHAR_LIMIT * 2 || hunk.lines.len() <= 24 {
            cur_chars += hunk_chars;
            cur_hunks.push(hunk.clone());
        } else {
            // Split oversized multi-line hunk into aligned sub-hunks preserving exact line numbers.
            let mut slice_start = 0usize;
            while slice_start < hunk.lines.len() {
                let mut acc = 0usize;
                let mut end = slice_start;
                while end < hunk.lines.len() && (end == slice_start || acc < PAGE_CHAR_LIMIT) {
                    acc += hunk.lines[end].text.chars().count() + 1;
                    end += 1;
                }
                let sub_lines = hunk.lines[slice_start..end].to_vec();
                let old_start = sub_lines
                    .iter()
                    .find_map(|l| l.old)
                    .unwrap_or(hunk.old_start);
                let new_start = sub_lines
                    .iter()
                    .find_map(|l| l.new)
                    .unwrap_or(hunk.new_start);
                let old_count = sub_lines.iter().filter(|l| l.old.is_some()).count() as u32;
                let new_count = sub_lines.iter().filter(|l| l.new.is_some()).count() as u32;
                let mut sub = hunk.clone();
                sub.old_start = old_start;
                sub.old_count = old_count;
                sub.new_start = new_start;
                sub.new_count = new_count;
                sub.lines = sub_lines;

                if !cur_hunks.is_empty() && cur_chars + acc > PAGE_CHAR_LIMIT {
                    let mut page_diff = full.clone();
                    page_diff.hunks = std::mem::take(&mut cur_hunks);
                    pages.push(page_diff);
                    cur_chars = 0;
                }
                cur_chars += acc;
                cur_hunks.push(sub);
                slice_start = end;
            }
        }
    }
    if !cur_hunks.is_empty() {
        let mut page_diff = full;
        page_diff.hunks = cur_hunks;
        pages.push(page_diff);
    }
    if pages.is_empty() {
        vec![FileDiff::from_texts(path_label, "", "")]
    } else {
        pages
    }
}

/// Splits `text` into bounded character chunks on UTF-8 boundaries, preferring
/// line boundaries when available.
#[must_use]
pub(crate) fn chunk_chars(text: &str, limit: usize) -> Vec<String> {
    if text.is_empty() {
        return vec![String::new()];
    }
    let limit = limit.max(64);
    let mut chunks = Vec::new();
    let mut start = 0_usize;
    let mut count = 0_usize;
    let mut last_newline = None;
    for (idx, ch) in text.char_indices() {
        if ch == '\n' {
            last_newline = Some(idx + 1);
        }
        count += 1;
        if count >= limit {
            let cut = last_newline
                .filter(|&nl| nl > start)
                .unwrap_or(idx + ch.len_utf8());
            chunks.push(text[start..cut].to_owned());
            start = cut;
            count = 0;
            last_newline = None;
        }
    }
    if start < text.len() {
        chunks.push(text[start..].to_owned());
    }
    chunks
}

/// Mounts the comparison [`Dialog`] into `overlays` when open.
pub(crate) fn view<S: 'static>(
    state: &S,
    dialog: &ComparisonDialog,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
    get: impl Fn(&S) -> &ComparisonDialog + Clone + 'static,
    get_mut: impl Fn(&mut S) -> &mut ComparisonDialog + Clone + 'static,
    on_resolve: impl Fn(&mut S, ComparisonResolution, &mut Tx) + Clone + 'static,
) {
    if !dialog.is_open() {
        return;
    }
    let Some(kind) = dialog.kind.clone() else {
        return;
    };
    let kit = theme.kit();
    let title = match &kind {
        ComparisonKind::DiskConflict { .. } => tr("save_state.compare_versions"),
        ComparisonKind::CrashRecovery { .. } => tr("status.notice_kind_recovery"),
    };

    let mode_idx = usize::from(dialog.diff_state.mode() == DiffMode::Split);
    let mode_mut = get_mut.clone();
    let prev_mut = get_mut.clone();
    let next_mut = get_mut.clone();
    let page = dialog.page;
    let total_pages = dialog.page_count();

    let mut toolbar = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text(&dialog.path_label)
                .font(theme.ui)
                .color(theme.ink)
                .truncate(),
        )
        .child(
            SegmentedControl::new(
                &[tr("comparison.mode_unified"), tr("comparison.mode_split")],
                Some(mode_idx),
            )
            .fit()
            .on_pick(move |s: &mut S, pick, _tx| {
                mode_mut(s).set_mode(if pick == 1 {
                    DiffMode::Split
                } else {
                    DiffMode::Unified
                });
            })
            .build(&kit),
        );

    if total_pages > 1 {
        toolbar = toolbar.child(
            row()
                .items_center()
                .gap(6.0)
                .child(
                    Button::new(tr("comparison.prev_page"))
                        .variant(ButtonVariant::Ghost)
                        .disabled(page == 0)
                        .on_press(move |s: &mut S| {
                            prev_mut(s).set_page(page.saturating_sub(1));
                        })
                        .build(&kit),
                )
                .child(
                    text(format!("{} / {}", page + 1, total_pages))
                        .font(theme.detail)
                        .color(theme.muted),
                )
                .child(
                    Button::new(tr("comparison.next_page"))
                        .variant(ButtonVariant::Ghost)
                        .disabled(page + 1 >= total_pages)
                        .on_press(move |s: &mut S| {
                            next_mut(s).set_page(page + 1);
                        })
                        .build(&kit),
                ),
        );
    }

    let diff_get = get;
    let diff_mut = get_mut.clone();
    let close_mut = get_mut;
    let diff_el = DiffView::new(
        move |s: &S| &diff_get(s).diff_state,
        move |s: &mut S| &mut diff_mut(s).diff_state,
    )
    .key("comparison-diff-view")
    .header_height(0.0)
    .look(theme.diff_look())
    .code_font(theme.source)
    .build(state, &kit)
    .w_full()
    .h(420.0);

    let (reload_label, mine_label) = match &kind {
        ComparisonKind::DiskConflict { .. } => (tr("shell.load_disk"), tr("git.keep_local")),
        ComparisonKind::CrashRecovery { .. } => (tr("shell.discard"), tr("shell.restore")),
    };

    let k_reload = kind.clone();
    let k_copy = kind.clone();
    let k_mine = kind;
    let r_reload = on_resolve.clone();
    let r_copy = on_resolve.clone();
    let r_mine = on_resolve;

    let footer = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            Button::new(tr("shell.save_as"))
                .variant(ButtonVariant::Outline)
                .on_press_tx(move |s: &mut S, tx| {
                    r_copy(s, ComparisonResolution::SaveCopy(k_copy.clone()), tx);
                })
                .build(&kit)
                .key("comparison-save-copy"),
        )
        .child(
            row()
                .items_center()
                .gap(8.0)
                .child(
                    Button::new(reload_label)
                        .variant(ButtonVariant::Neutral)
                        .on_press_tx(move |s: &mut S, tx| {
                            r_reload(s, ComparisonResolution::ReloadDisk(k_reload.clone()), tx);
                        })
                        .build(&kit)
                        .key("comparison-reload-disk"),
                )
                .child(
                    Button::new(mine_label)
                        .variant(ButtonVariant::Submit)
                        .on_press_tx(move |s: &mut S, tx| {
                            r_mine(s, ComparisonResolution::KeepMine(k_mine.clone()), tx);
                        })
                        .build(&kit)
                        .key("comparison-keep-mine"),
                ),
        );

    Dialog::new(
        "comparison-dialog",
        crate::text_bounds::soft_break_unbreakable(&title),
    )
    .open(true)
    .width(820.0)
    .child(
        col()
            .w_full()
            .gap(10.0)
            .child(toolbar)
            .child(el().w_full().h(1.0).fill(theme.rule))
            .child(diff_el),
    )
    .footer(footer)
    .on_close(move |s: &mut S| {
        close_mut(s).close();
    })
    .build(&kit, overlays);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_giant_single_line_files_and_builds_myers_diff() {
        let giant = "你".repeat(PAGE_CHAR_LIMIT * 2 + 123);
        let chunks = chunk_chars(&giant, PAGE_CHAR_LIMIT);
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks.concat(), giant);

        let mut dlg = ComparisonDialog::new();
        dlg.open(
            ComparisonKind::CrashRecovery {
                path: "note.md".to_owned(),
            },
            "note.md".to_owned(),
            "old line\nkeep",
            "new line\nkeep",
        );
        assert!(dlg.is_open());
        assert_eq!(dlg.page_count(), 1);
        dlg.set_mode(DiffMode::Split);
        assert_eq!(dlg.diff_state.mode(), DiffMode::Split);

        // Multi-page aligned diff: inserting 40 lines at the top of a large file
        // must keep tail edits aligned instead of fabricating bogus diffs on page 2.
        let shared_middle: String = (0..250)
            .map(|i| format!("unchanged shared paragraph line number {i:04}\n"))
            .collect();
        let disk_large = format!("header\n{shared_middle}tail: old value\n");
        let inserted_top: String = (0..40)
            .map(|i| format!("inserted top line {i:02}\n"))
            .collect();
        let mine_large = format!("header\n{inserted_top}{shared_middle}tail: new value\n");
        dlg.open(
            ComparisonKind::CrashRecovery {
                path: "large.md".to_owned(),
            },
            "large.md".to_owned(),
            &disk_large,
            &mine_large,
        );
        let last_hunk = dlg
            .pages
            .last()
            .and_then(|p| p.hunks.last())
            .expect("tail hunk");
        assert!(
            last_hunk
                .lines
                .iter()
                .any(|l| l.text.contains("tail: new value")),
            "last aligned hunk must isolate the true tail edit"
        );
    }
}
