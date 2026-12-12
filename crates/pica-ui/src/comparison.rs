//! Read-only Disk Conflict & Crash Recovery comparison dialog powered by
//! [`crate::diff_ui::VirtualDiffState`] (`similar` + `El::virtual_rows`, 100% `Send`)
//! with 3,500-character chunking for giant single-line files and off-thread
//! [`crate::diff_ui::BackgroundDiffWorker`] dispatch for very large documents.
//!
//! Destructive resolutions (`KeepMine`, `ReloadDisk`, `SaveCopy`) are strictly
//! pinned to the exact `(DocumentId, Revision)` captured when opened.

use pica_buffer::Revision;
use pica_workspace::DocumentId;
use rune::{El, Tx, Waker, col, el, row, text};
use rune_kit::{Button, ButtonVariant};

use crate::diff_ui::{
    DiffLayoutMode, VirtualDiffFile, VirtualDiffState, diff_mode_toggle, virtual_diff_view,
};
use crate::i18n::tr;
use crate::theme::WorkbenchTheme;
use crate::ui_kit::mount_dialog;

/// Maximum UTF-8 characters per comparison page for pathological single-line files.
pub(crate) const PAGE_CHAR_LIMIT: usize = 3_500;
/// Multi-line payloads above this byte threshold compute off-thread via `BackgroundDiffWorker`.
const ASYNC_DIFF_THRESHOLD_BYTES: usize = 128 * 1024;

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

/// Stateful read-only comparison dialog hosting a virtualized [`VirtualDiffState`].
pub(crate) struct ComparisonDialog {
    open: bool,
    kind: Option<ComparisonKind>,
    path_label: String,
    pages: Vec<VirtualDiffFile>,
    page: usize,
    diff_state: VirtualDiffState,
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
            diff_state: VirtualDiffState::default(),
        }
    }

    /// Attaches the UI runtime waker for background diff jobs.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.diff_state.set_waker(waker);
    }

    /// Polls for any completed background diff update.
    pub(crate) fn poll(&mut self) -> bool {
        self.diff_state.poll_background()
    }

    /// Whether the dialog is open.
    #[must_use]
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    /// Opens the comparison dialog comparing `disk_text` (Old) vs `mine_text` (New).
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
        self.page = 0;

        if has_pathological_single_line(disk_text) || has_pathological_single_line(mine_text) {
            let disk_chunks = chunk_chars(disk_text, PAGE_CHAR_LIMIT);
            let mine_chunks = chunk_chars(mine_text, PAGE_CHAR_LIMIT);
            let count = disk_chunks.len().max(mine_chunks.len()).max(1);
            self.pages = (0..count)
                .map(|i| {
                    let old = disk_chunks.get(i).map_or("", String::as_str);
                    let new = mine_chunks.get(i).map_or("", String::as_str);
                    VirtualDiffFile::from_texts(&self.path_label, old, new, 3)
                })
                .collect();
            self.rebuild_page_diff();
        } else if disk_text.len() + mine_text.len() >= ASYNC_DIFF_THRESHOLD_BYTES {
            self.pages.clear();
            self.diff_state.set_files(Vec::new());
            self.diff_state.request_background(
                self.path_label.clone(),
                disk_text.to_owned(),
                mine_text.to_owned(),
                3,
            );
        } else {
            self.pages = vec![VirtualDiffFile::from_texts(
                &self.path_label,
                disk_text,
                mine_text,
                3,
            )];
            self.rebuild_page_diff();
        }
    }

    /// Closes the dialog.
    pub(crate) fn close(&mut self) {
        self.open = false;
        self.kind = None;
        self.pages.clear();
        self.diff_state.set_files(Vec::new());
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
    pub(crate) fn set_mode(&mut self, mode: DiffLayoutMode) {
        self.diff_state.set_mode(mode);
    }

    fn rebuild_page_diff(&mut self) {
        let files = self.pages.get(self.page).cloned().into_iter().collect();
        self.diff_state.set_files(files);
    }
}

fn has_pathological_single_line(text: &str) -> bool {
    text.lines().any(|line| line.len() > 32_768)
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

/// Mounts the comparison dialog into `overlays` when open.
pub(crate) fn view<S: 'static>(
    _state: &S,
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

    let (mode_mut, prev_mut, next_mut, close_mut) =
        (get_mut.clone(), get_mut.clone(), get_mut.clone(), get_mut);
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
        .child(diff_mode_toggle(
            "comparison-diff-mode",
            dialog.diff_state.mode(),
            &kit,
            move |s: &mut S, mode, _tx| mode_mut(s).set_mode(mode),
        ));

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

    let diff_el = col()
        .key("comparison-diff-view")
        .w_full()
        .h(420.0)
        .radius(6.0)
        .border(1.0, theme.rule)
        .clip_rounded(6.0)
        .child(virtual_diff_view(
            "comparison-diff-scroll",
            "comparison-diff-rows",
            &dialog.diff_state,
            theme,
            &kit,
            move |s: &S| &get(s).diff_state,
            None,
        ));

    let (reload_label, mine_label) = match &kind {
        ComparisonKind::DiskConflict { .. } => (tr("shell.load_disk"), tr("git.keep_local")),
        ComparisonKind::CrashRecovery { .. } => (tr("shell.discard"), tr("shell.restore")),
    };

    let (k_reload, k_copy, k_mine) = (kind.clone(), kind.clone(), kind);
    let (r_reload, r_copy, r_mine) = (on_resolve.clone(), on_resolve.clone(), on_resolve);

    let footer = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            Button::new(tr("shell.save_as"))
                .variant(ButtonVariant::Outline)
                .on_press(move |s: &mut S, tx: &mut Tx| {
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
                        .on_press(move |s: &mut S, tx: &mut Tx| {
                            r_reload(s, ComparisonResolution::ReloadDisk(k_reload.clone()), tx);
                        })
                        .build(&kit)
                        .key("comparison-reload-disk"),
                )
                .child(
                    Button::new(mine_label)
                        .variant(ButtonVariant::Submit)
                        .on_press(move |s: &mut S, tx: &mut Tx| {
                            r_mine(s, ComparisonResolution::KeepMine(k_mine.clone()), tx);
                        })
                        .build(&kit)
                        .key("comparison-keep-mine"),
                ),
        );

    mount_dialog(
        "comparison-dialog",
        &title,
        None,
        820.0,
        None,
        col()
            .w_full()
            .gap(10.0)
            .child(toolbar)
            .child(el().w_full().h(1.0).fill(theme.rule))
            .child(diff_el),
        footer,
        move |s: &mut S| close_mut(s).close(),
        &kit,
        overlays,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff_ui::{LineDiffKind, VirtualDiffRow};

    #[test]
    fn chunks_giant_single_line_files_and_builds_virtual_diff() {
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
        dlg.set_mode(DiffLayoutMode::Split);
        assert_eq!(dlg.diff_state.mode(), DiffLayoutMode::Split);

        // Large aligned diff: inserting 40 lines at the top of a file must keep
        // tail edits aligned without fabricating bogus diffs in the shared middle.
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
        let file = dlg.pages.last().expect("diff file");
        assert!(
            file.rows().iter().any(|r| matches!(
                r,
                VirtualDiffRow::Line {
                    kind: LineDiffKind::Insert,
                    text,
                    ..
                } if text.contains("tail: new value")
            )),
            "aligned virtual diff must isolate the true tail edit"
        );
    }
}
