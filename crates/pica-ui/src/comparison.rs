//! Read-only Disk Conflict & Crash Recovery comparison dialog powered by
//! [`crate::diff_ui::VirtualDiffState`] (`similar` + `El::virtual_rows`, 100% `Send`)
//! with 3,500-character chunking for giant single-line files and off-thread
//! [`crate::diff_ui::BackgroundDiffWorker`] dispatch for very large documents.
//!
//! Destructive resolutions (`KeepMine`, `ReloadDisk`, `SaveCopy`) are strictly
//! pinned to the exact `(DocumentId, Revision)` captured when opened.

use crate::async_slot::TaskSlot;
use pica_buffer::Revision;
use pica_workspace::{DocumentId, FileLister, RecoveryBase, ScanCancel, WorkspacePath};
mod source;
use rune::{El, Tx, Waker, col, row, text};
use rune_kit::{Button, ButtonVariant};
use source::Loaded;
pub(crate) use source::Snapshot;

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
        /// Signature of the bytes shown on the left, populated after reading.
        disk: Option<RecoveryBase>,
    },
    /// Startup crash-recovery draft differs from disk.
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
    pages: Option<Loaded>,
    reader: TaskSlot<Option<Loaded>>,
    cancel: Option<ScanCancel>,
    waiting_for_diff: bool,
    blocked: Option<&'static str>,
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
            pages: None,
            reader: TaskSlot::new(),
            cancel: None,
            waiting_for_diff: false,
            blocked: None,
            page: 0,
            diff_state: VirtualDiffState::default(),
        }
    }

    /// Attaches the UI runtime waker for background diff jobs.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.reader.install_waker(waker.clone());
        self.diff_state.set_waker(waker);
    }

    /// Polls for any completed background diff update.
    pub(crate) fn poll(&mut self) -> bool {
        if let Some(loaded) = self.reader.poll() {
            self.cancel = None;
            if let Some(loaded) = loaded {
                self.show(loaded);
            } else {
                self.blocked = Some("comparison.unavailable");
            }
            return true;
        }
        if self.waiting_for_diff && self.diff_state.poll_background() {
            self.waiting_for_diff = false;
            return true;
        }
        false
    }

    /// Whether the dialog is open.
    #[must_use]
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    /// Resolve the disk version once off-thread. Closing or switching a
    /// comparison invalidates both the pending read and the resulting diff.
    pub(crate) fn open(
        &mut self,
        kind: ComparisonKind,
        path: WorkspacePath,
        lister: FileLister,
        snapshot: Snapshot,
    ) {
        self.close();
        self.open = true;
        self.kind = Some(kind);
        self.path_label = path.as_str().to_owned();
        self.page = 0;
        let cancel = ScanCancel::new();
        self.cancel = Some(cancel.clone());
        if !self.reader.spawn("pica-compare", move || {
            Loaded::read(lister, &path, snapshot, &cancel)
        }) {
            self.blocked = Some("comparison.unavailable");
        }
    }

    fn show(&mut self, loaded: Loaded) {
        self.blocked = loaded.blocked;
        if let Some(ComparisonKind::DiskConflict { disk, .. }) = &mut self.kind {
            *disk = loaded.base;
        }
        if loaded.pages.is_some() {
            self.pages = Some(loaded);
            self.rebuild_page_diff();
        } else if loaded.left.len() + loaded.right.len() >= ASYNC_DIFF_THRESHOLD_BYTES {
            self.waiting_for_diff = true;
            self.diff_state.request_background(
                self.path_label.clone(),
                loaded.left,
                loaded.right,
                3,
            );
        } else {
            self.diff_state.set_files(vec![VirtualDiffFile::from_texts(
                &self.path_label,
                &loaded.left,
                &loaded.right,
                3,
            )]);
        }
    }

    fn loading(&self) -> bool {
        self.reader.is_running() || self.waiting_for_diff
    }

    /// Closes the dialog.
    pub(crate) fn close(&mut self) {
        self.open = false;
        self.kind = None;
        self.pages = None;
        self.blocked = None;
        self.waiting_for_diff = false;
        if let Some(cancel) = self.cancel.take() {
            cancel.cancel();
        }
        self.reader.cancel();
        self.diff_state.set_files(Vec::new());
    }

    /// Number of comparison pages.
    #[must_use]
    pub(crate) fn page_count(&self) -> usize {
        self.pages.as_ref().map_or(1, Loaded::page_count)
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
        if let Some(loaded) = self.pages.as_ref() {
            let (old, new) = loaded.page(self.page);
            self.diff_state.set_files(vec![VirtualDiffFile::from_texts(
                &self.path_label,
                old,
                new,
                3,
            )]);
        }
    }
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

    let recovery = matches!(kind, ComparisonKind::CrashRecovery { .. });
    let (reload_label, mine_label) = if recovery {
        (tr("comparison.discard_draft"), tr("shell.restore"))
    } else {
        (tr("shell.load_disk"), tr("comparison.keep_mine"))
    };
    let (k_reload, k_copy, k_mine) = (kind.clone(), kind.clone(), kind);
    let (r_reload, r_copy, r_mine) = (on_resolve.clone(), on_resolve.clone(), on_resolve);

    let mut footer = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            Button::new(tr("comparison.save_copy"))
                .variant(if dialog.blocked.is_some() {
                    ButtonVariant::Submit
                } else {
                    ButtonVariant::Outline
                })
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    r_copy(s, ComparisonResolution::SaveCopy(k_copy.clone()), tx);
                })
                .build(&kit)
                .key("comparison-save-copy"),
        );
    if !dialog.loading() && dialog.blocked.is_none() {
        footer = footer.child(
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
    }
    let mut body = col().w_full().gap(10.0).child(toolbar);
    if dialog.loading() {
        body = body.child(
            text(tr("comparison.loading"))
                .key("comparison-loading")
                .font(theme.detail)
                .color(theme.muted),
        );
    } else {
        if let Some(reason) = dialog.blocked {
            body = body.child(
                text(tr(reason))
                    .key("comparison-blocked")
                    .font(theme.detail)
                    .color(theme.ink)
                    .wrap_anywhere(),
            );
        }
        if dialog.blocked != Some("comparison.unavailable") {
            body = body.child(diff_el);
        }
    }

    mount_dialog(
        "comparison-dialog",
        &title,
        None,
        820.0,
        None,
        body,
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
    fn pages_are_bounded_lossless_and_only_active_diff_is_retained() {
        let giant = format!("a\n{}🙂", "中".repeat(50_000));
        let mut dlg = ComparisonDialog::new();
        dlg.show(Loaded::new(giant.clone(), "new".into(), None, None));
        let mut joined = String::new();
        for index in 0..dlg.page_count() {
            dlg.set_page(index);
            let (before, _) = dlg.pages.as_ref().expect("pages").page(index);
            assert!(before.chars().count() <= PAGE_CHAR_LIMIT);
            joined.push_str(before);
            assert_eq!(dlg.diff_state.files().len(), 1);
        }
        assert_eq!(joined, giant);
        dlg.close();
        assert!(dlg.pages.is_none() && dlg.diff_state.files().is_empty());
    }

    #[test]
    fn chunks_giant_single_line_files_and_builds_virtual_diff() {
        let giant = "你".repeat(PAGE_CHAR_LIMIT * 2 + 123);
        let starts = source::page_starts(&giant, PAGE_CHAR_LIMIT);
        assert_eq!(starts, vec![0, PAGE_CHAR_LIMIT * 3, PAGE_CHAR_LIMIT * 6]);

        let mut dlg = ComparisonDialog::new();
        dlg.open = true;
        dlg.path_label = "note.md".to_owned();
        dlg.show(Loaded::new(
            "old line\nkeep".to_owned(),
            "new line\nkeep".to_owned(),
            None,
            None,
        ));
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
        dlg.path_label = "large.md".to_owned();
        dlg.show(Loaded::new(disk_large, mine_large, None, None));
        let file = dlg.diff_state.files().last().expect("diff file");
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
