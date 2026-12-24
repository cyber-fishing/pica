//! Per-window workspace sidecar coordinator bridging `pica_workspace::SidecarStore`
//! into desktop table/block presentation overlays and W3C `TextQuoteSelector`
//! comment threads.
//!
//! Enforces C-1..C-4 (zero `.md` byte mutation), single-file zero-pollution
//! (strictly disabled outside [`WindowSessionMode::Workspace`]), and Invariant
//! C-9 (background disk reloads use [`TaskSlot`] with zero sync `Waker` in `poll`).

mod bookmarks;

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash as _, Hasher as _};
use std::ops::Range;
use std::path::Path;

use pica_buffer::{BufferOffset, Revision, TextSource as _};
use pica_editor::DocumentSession;
use pica_markdown::SyntaxKind;
use pica_workspace::{
    AnchorMatch, BlockPresentation, CellMerge, CommentStatus, CommentThread, DocumentId,
    DocumentPresentationRecord, FoldBlockKind, NewCommentInput, NewReplyInput, PresentationIndex,
    PruneStalePresentationReport, ResolvedCommentThread, ResolvedDocumentPresentation,
    SidecarError, SidecarStore, SidecarWorkspaceMode, TablePresentation, sha1_hex,
};
use rune::Waker;

use crate::async_slot::{TaskSlot, WakerSlot};
use crate::workbench_host::WindowSessionMode;

pub(crate) const TABLE_COL_WIDTH_MIN: f32 = 64.0;
pub(crate) const TABLE_COL_WIDTH_MAX: f32 = 720.0;

#[derive(Clone, Copy)]
pub(crate) struct SidecarDocRef<'a> {
    pub doc_id: DocumentId,
    pub doc_rel: &'a str,
    pub doc: &'a DocumentSession,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum TableOverlayOp {
    SetWidth { col: usize, width: Option<f32> },
    ToggleNowrap { col: usize },
    AddMerge(CellMerge),
    UnmergeCell { row: usize, col: usize },
    Reset,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CommentHighlight {
    pub thread_id: String,
    pub range: Range<BufferOffset>,
    pub resolved: bool,
    pub selected: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct TableOverlayLookup<'a> {
    pub table_key: &'a str,
    pub presentation: Option<&'a TablePresentation>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct FoldOverlayLookup<'a> {
    pub fold_key: &'a str,
    pub presentation: Option<&'a BlockPresentation>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ResolvedOverlays {
    pub presentation: ResolvedDocumentPresentation,
    pub comments: Vec<ResolvedCommentThread>,
}

#[derive(Clone, Debug)]
pub(crate) struct ActiveDocSidecar {
    pub doc_id: DocumentId,
    pub doc_rel: String,
    pub revision: Revision,
    raw_presentation: DocumentPresentationRecord,
    index: PresentationIndex,
    pub resolved: ResolvedOverlays,
    pub tables_sig: u64,
    pub blocks_sig: u64,
    pub comments_sig: u64,
    pub bookmarks: Vec<pica_workspace::ResolvedBookmark>,
    pub bookmarks_sig: u64,
    pub comments_error: Option<String>,
    pub presentation_error: Option<String>,
}

impl ActiveDocSidecar {
    #[must_use]
    pub(crate) fn table_for_range(
        &self,
        r: &Range<BufferOffset>,
    ) -> Option<TableOverlayLookup<'_>> {
        let table_key = self.index.table_key(r.start.get()..r.end.get())?;
        Some(TableOverlayLookup {
            table_key,
            presentation: self
                .resolved
                .presentation
                .table(table_key)
                .map(|x| &x.presentation),
        })
    }

    #[must_use]
    pub(crate) fn fold_for_range(
        &self,
        r: &Range<BufferOffset>,
        kinds: &[FoldBlockKind],
    ) -> Option<FoldOverlayLookup<'_>> {
        let fold_key = self.index.fold_key(r.start.get()..r.end.get(), kinds)?;
        Some(FoldOverlayLookup {
            fold_key,
            presentation: self
                .resolved
                .presentation
                .block(fold_key)
                .map(|x| &x.presentation),
        })
    }

    fn refresh(&mut self, doc: &DocumentSession) {
        self.index.update(doc.syntax(), &doc.text().reader());
        self.resolved.presentation = self.index.resolve(&self.raw_presentation);
        ResolvedCommentThread::relocate_all(&mut self.resolved.comments, doc.text());
        self.bookmarks =
            pica_workspace::resolve_bookmarks(&self.raw_presentation.live_bookmarks(), doc.text());
        self.bookmarks_sig = crate::bookmarks::bookmarks_signature(&self.bookmarks);
        (self.tables_sig, self.blocks_sig, self.comments_sig) =
            hash_sidecar_sigs(&self.resolved.presentation, &self.resolved.comments);
        self.revision = doc.revision();
    }

    #[must_use]
    pub(crate) fn comment_highlights(&self, selected_id: Option<&str>) -> Vec<CommentHighlight> {
        self.resolved
            .comments
            .iter()
            .filter_map(|item| {
                let r = item.anchor.range()?;
                (r.start < r.end).then(|| CommentHighlight {
                    thread_id: item.thread.id.clone(),
                    range: BufferOffset::new(r.start)..BufferOffset::new(r.end),
                    resolved: item.thread.status == CommentStatus::Resolved,
                    selected: selected_id == Some(item.thread.id.as_str()),
                })
            })
            .collect()
    }

    #[must_use]
    pub(crate) fn open_comment_count(&self) -> usize {
        self.resolved
            .comments
            .iter()
            .filter(|c| c.thread.status == CommentStatus::Open)
            .count()
    }
}

struct DiskDocSidecar {
    doc_rel: String,
    presentation: Result<DocumentPresentationRecord, String>,
    threads: Result<Vec<CommentThread>, String>,
}

/// Per-window workspace sidecar coordinator.
pub(crate) struct SidecarHost {
    store: Option<SidecarStore>,
    active: Option<ActiveDocSidecar>,
    disk_dirty: bool,
    waker: WakerSlot,
    reload_slot: TaskSlot<DiskDocSidecar>,
}

impl SidecarHost {
    #[must_use]
    pub(crate) fn new(root: &Path, mode: &WindowSessionMode, isolated: bool) -> Self {
        let waker = WakerSlot::new();
        let reload_slot = TaskSlot::with_waker(waker.clone());
        let store = mode
            .is_workspace()
            .then(|| {
                SidecarStore::open_in_mode(
                    Some(root),
                    desktop_device_id(root, isolated),
                    SidecarWorkspaceMode::Workspace,
                )
                .ok()
            })
            .flatten();
        Self {
            store,
            active: None,
            disk_dirty: false,
            waker,
            reload_slot,
        }
    }

    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.waker.install(waker);
    }

    #[must_use]
    pub(crate) const fn has_store(&self) -> bool {
        self.store.is_some()
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) const fn is_enabled(&self) -> bool {
        self.store.is_some()
    }

    #[cfg(test)]
    pub(crate) fn disable_for_test(&mut self) {
        self.store = None;
        self.active = None;
        self.disk_dirty = false;
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) const fn is_settled(&self) -> bool {
        !self.reload_slot.is_running()
    }

    pub(crate) fn mark_disk_dirty(&mut self) {
        if self.store.is_some() {
            self.disk_dirty = true;
        }
    }

    #[must_use]
    pub(crate) fn for_document(&self, doc_id: DocumentId) -> Option<&ActiveDocSidecar> {
        self.active.as_ref().filter(|c| c.doc_id == doc_id)
    }

    #[must_use]
    pub(crate) fn active(&self) -> Option<&ActiveDocSidecar> {
        self.active.as_ref()
    }

    /// Reconciles active-doc cache and drains async reloads without sync `Waker` (C-9).
    pub(crate) fn poll(&mut self, target: Option<SidecarDocRef<'_>>, prefer_sync: bool) -> bool {
        let mut changed = false;
        if let Some(disk) = self.reload_slot.poll()
            && let Some(t) = target
            && disk.doc_rel == t.doc_rel
        {
            self.install_resolved(t, disk);
            changed = true;
        }
        let (Some(_), Some(t)) = (self.store.as_ref(), target) else {
            if self.active.take().is_some() {
                self.reload_slot.cancel();
                return true;
            }
            return changed;
        };

        let switched = self
            .active
            .as_ref()
            .is_none_or(|c| c.doc_id != t.doc_id || c.doc_rel != t.doc_rel);
        if switched {
            return self.reload_now(t).is_ok() || self.active.take().is_some() || changed;
        }

        if self.disk_dirty {
            self.disk_dirty = false;
            if prefer_sync {
                return self.reload_now(t).is_ok() || changed;
            } else if let Some(store) = self.store.as_ref() {
                let store_clone = store.clone();
                let rel_owned = t.doc_rel.to_owned();
                let _ = self.reload_slot.start("pica-sidecar-reload", move || {
                    load_disk_sidecar(&store_clone, &rel_owned)
                });
            }
        }

        if let Some(active) = &mut self.active
            && active.revision != t.doc.revision()
        {
            active.refresh(t.doc);
            changed = true;
        }
        changed
    }

    pub(crate) fn reload_now(&mut self, target: SidecarDocRef<'_>) -> Result<(), SidecarError> {
        let store = self
            .store
            .as_ref()
            .ok_or(SidecarError::SingleFileModeDisallowed)?;
        self.disk_dirty = false;
        self.reload_slot.cancel();
        let disk = load_disk_sidecar(store, target.doc_rel);
        self.install_resolved(target, disk);
        Ok(())
    }

    /// Prunes mismatched table/fold sidecar keys after an external disk `.md` reload.
    pub(crate) fn on_external_md_reloaded(
        &mut self,
        target: SidecarDocRef<'_>,
    ) -> Option<PruneStalePresentationReport> {
        let store = self.store.as_mut()?;
        let report = store
            .prune_stale_presentation_in_tree(
                target.doc_rel,
                target.doc.syntax(),
                &target.doc.text().reader(),
            )
            .ok();
        let _ = self.reload_now(target);
        report
    }

    /// Applies one display-only table presentation overlay mutation without mutating `.md`.
    pub(crate) fn apply_table_op(
        &mut self,
        target: SidecarDocRef<'_>,
        table_key: &str,
        column_count: usize,
        row_count: usize,
        op: TableOverlayOp,
    ) -> Result<(), SidecarError> {
        if matches!(op, TableOverlayOp::Reset) {
            return self.write_and_reload(target, |s| {
                s.delete_table_presentation(target.doc_rel, table_key)
                    .map(|_| ())
            });
        }
        self.write_and_reload(target, |s| {
            let mut p = s
                .get_table_presentation(target.doc_rel, table_key)?
                .unwrap_or_default();
            match op {
                TableOverlayOp::SetWidth { col, width } if col < column_count => {
                    if p.widths.len() < column_count {
                        p.widths.resize(column_count, None);
                    }
                    p.widths[col] = width
                        .filter(|w| w.is_finite() && *w > 0.0)
                        .map(|w| w.clamp(TABLE_COL_WIDTH_MIN, TABLE_COL_WIDTH_MAX).round());
                }
                TableOverlayOp::ToggleNowrap { col } if col < column_count => {
                    if p.nowrap.len() < column_count {
                        p.nowrap.resize(column_count, false);
                    }
                    p.nowrap[col] = !p.nowrap[col];
                }
                TableOverlayOp::AddMerge(m)
                    if m.row_span > 0
                        && m.col_span > 0
                        && (m.row_span > 1 || m.col_span > 1)
                        && m.row
                            .checked_add(m.row_span)
                            .is_some_and(|end| end <= row_count)
                        && m.col
                            .checked_add(m.col_span)
                            .is_some_and(|end| end <= column_count) =>
                {
                    p.merges.retain(|e| !merges_overlap(e, &m));
                    p.merges.push(m);
                }
                TableOverlayOp::UnmergeCell { row, col } => {
                    p.merges.retain(|m| !merge_covers(m, row, col));
                }
                _ => return Ok(()),
            }
            let sanitized = p.sanitized_for_columns(column_count);
            if sanitized.is_empty() {
                s.delete_table_presentation(target.doc_rel, table_key)
                    .map(|_| ())
            } else {
                s.set_table_presentation(target.doc_rel, table_key, sanitized)
                    .map(|_| ())
            }
        })
    }

    /// Persists code-wrap and/or fold overlay flags for `fold_key` without mutating `.md`.
    pub(crate) fn set_block_overlay(
        &mut self,
        target: SidecarDocRef<'_>,
        fold_key: &str,
        code_wrap: Option<bool>,
        folded: Option<bool>,
    ) -> Result<(), SidecarError> {
        self.write_and_reload(target, |s| {
            let mut p = s
                .get_block_presentation(target.doc_rel, fold_key)?
                .unwrap_or_default();
            if let Some(w) = code_wrap {
                p.code_wrap = Some(w);
            }
            if let Some(f) = folded {
                p.folded = Some(f);
            }
            if p.is_empty() {
                s.delete_block_presentation(target.doc_rel, fold_key)
                    .map(|_| ())
            } else {
                s.set_block_presentation(target.doc_rel, fold_key, p)
                    .map(|_| ())
            }
        })
    }

    pub(crate) fn add_comment(
        &mut self,
        target: SidecarDocRef<'_>,
        input: NewCommentInput,
    ) -> Result<CommentThread, SidecarError> {
        self.write_and_reload(target, |s| s.add_comment(target.doc_rel, input))
    }

    pub(crate) fn reply_comment(
        &mut self,
        target: SidecarDocRef<'_>,
        thread_id: &str,
        input: NewReplyInput,
    ) -> Result<CommentThread, SidecarError> {
        self.write_and_reload(target, |s| {
            s.reply_comment(target.doc_rel, thread_id, input)
        })
    }

    pub(crate) fn set_comment_status(
        &mut self,
        target: SidecarDocRef<'_>,
        thread_id: &str,
        status: CommentStatus,
    ) -> Result<CommentThread, SidecarError> {
        self.write_and_reload(target, |s| {
            s.set_comment_status(target.doc_rel, thread_id, status)
        })
    }

    pub(crate) fn delete_comment(
        &mut self,
        target: SidecarDocRef<'_>,
        thread_id: &str,
    ) -> Result<(), SidecarError> {
        self.write_and_reload(target, |s| {
            s.delete_comment(target.doc_rel, thread_id).map(|_| ())
        })
    }

    fn write_and_reload<T>(
        &mut self,
        target: SidecarDocRef<'_>,
        op: impl FnOnce(&mut SidecarStore) -> Result<T, SidecarError>,
    ) -> Result<T, SidecarError> {
        let store = self
            .store
            .as_mut()
            .ok_or(SidecarError::SingleFileModeDisallowed)?;
        let out = op(store).inspect_err(|_| {
            // A different device may have removed a thread between the
            // last watcher tick and a reply. Reconcile even on write errors.
            self.disk_dirty = true;
        })?;
        self.reload_now(target)?;
        Ok(out)
    }

    // Comments and presentation live in separate files. Retain the last
    // readable snapshot per file, never a snapshot from a different note.
    // In particular, a failure to refresh the other file after a successful
    // post must not invite the user to post the same comment twice.
    fn install_resolved(&mut self, target: SidecarDocRef<'_>, disk: DiskDocSidecar) {
        let mut current = self
            .active
            .take()
            .filter(|prev| prev.doc_id == target.doc_id && prev.doc_rel == target.doc_rel)
            .unwrap_or_else(|| ActiveDocSidecar {
                doc_id: target.doc_id,
                doc_rel: disk.doc_rel,
                revision: target.doc.revision(),
                raw_presentation: DocumentPresentationRecord::default(),
                index: PresentationIndex::default(),
                resolved: ResolvedOverlays {
                    presentation: ResolvedDocumentPresentation::default(),
                    comments: Vec::new(),
                },
                tables_sig: 0,
                blocks_sig: 0,
                comments_sig: 0,
                bookmarks: Vec::new(),
                bookmarks_sig: 0,
                comments_error: None,
                presentation_error: None,
            });
        current.presentation_error = match disk.presentation {
            Ok(record) => {
                current.raw_presentation = record;
                None
            }
            Err(reason) => Some(reason),
        };
        current.comments_error = match disk.threads {
            Ok(threads) => {
                current.resolved.comments = threads
                    .into_iter()
                    .map(|thread| ResolvedCommentThread {
                        thread,
                        anchor: AnchorMatch::Orphaned,
                    })
                    .collect();
                None
            }
            Err(reason) => Some(reason),
        };
        current.refresh(target.doc);
        self.active = Some(current);
    }
}

/// Computes a structural CST block path hint (`"heading:Intro/p[1]"`) for a W3C selector.
#[must_use]
pub(crate) fn compute_block_path(doc: &DocumentSession, offset: BufferOffset) -> Option<String> {
    let syntax = doc.syntax();
    let idx = syntax.top_level_index_at(offset)?;
    let kind = syntax.top_level_kind(idx)?;
    let slug = match kind {
        SyntaxKind::Heading => "h",
        SyntaxKind::Paragraph => "p",
        SyntaxKind::Table => "table",
        SyntaxKind::FencedCodeBlock | SyntaxKind::IndentedCodeBlock => "code",
        SyntaxKind::BlockQuote => "quote",
        SyntaxKind::Callout => "callout",
        SyntaxKind::List => "list",
        SyntaxKind::MathBlock => "math",
        _ => "block",
    };
    let (mut heading, mut ord) = (None, 0_usize);
    for (cur, r) in syntax.top_level_spans_from(0).take(idx) {
        if cur == SyntaxKind::Heading {
            let title: String = doc
                .text()
                .slice(r)
                .trim()
                .trim_start_matches('#')
                .trim()
                .chars()
                .take(28)
                .collect();
            if !title.is_empty() {
                heading = Some(title);
                ord = 0;
            }
        }
        if cur == kind {
            ord += 1;
        }
    }
    Some(heading.map_or_else(
        || format!("{slug}[{ord}]"),
        |h| format!("heading:{h}/{slug}[{ord}]"),
    ))
}

#[must_use]
pub(crate) fn default_comment_author() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "User".to_owned())
}

#[must_use]
pub(crate) fn merge_covers(merge: &CellMerge, row: usize, col: usize) -> bool {
    row >= merge.row
        && row < merge.row.saturating_add(merge.row_span)
        && col >= merge.col
        && col < merge.col.saturating_add(merge.col_span)
}

fn load_disk_sidecar(store: &SidecarStore, doc_rel: &str) -> DiskDocSidecar {
    DiskDocSidecar {
        doc_rel: doc_rel.to_owned(),
        presentation: store
            .get_document_presentation(doc_rel)
            .map_err(|e| e.to_string()),
        threads: store.list_comments(doc_rel).map_err(|e| e.to_string()),
    }
}

fn desktop_device_id(root: &Path, isolated: bool) -> String {
    if let Ok(raw) = std::env::var("PICA_DEVICE_ID") {
        let t = raw.trim();
        if !t.is_empty()
            && t.len() <= 64
            && t.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return t.to_owned();
        }
    }
    if isolated || cfg!(test) {
        return "pica-desktop".to_owned();
    }
    let host = std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_default();
    let clean: String = host
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(24)
        .collect();
    let prefix = if clean.is_empty() { "local" } else { &clean };
    format!(
        "desktop-{prefix}-{}",
        &sha1_hex(root.to_string_lossy().as_bytes())[..10]
    )
}

fn merges_overlap(a: &CellMerge, b: &CellMerge) -> bool {
    a.row < b.row.saturating_add(b.row_span)
        && b.row < a.row.saturating_add(a.row_span)
        && a.col < b.col.saturating_add(b.col_span)
        && b.col < a.col.saturating_add(a.col_span)
}

fn hash_sidecar_sigs(
    pres: &pica_workspace::ResolvedDocumentPresentation,
    comments: &[ResolvedCommentThread],
) -> (u64, u64, u64) {
    let (mut th, mut bh, mut ch) = (
        DefaultHasher::new(),
        DefaultHasher::new(),
        DefaultHasher::new(),
    );
    for t in &pres.tables {
        t.fingerprint.table_key.hash(&mut th);
        for w in &t.presentation.widths {
            w.map(f32::to_bits).hash(&mut th);
        }
        t.presentation.nowrap.hash(&mut th);
        for m in &t.presentation.merges {
            (m.row, m.col, m.row_span, m.col_span).hash(&mut th);
        }
    }
    for b in &pres.blocks {
        (
            &b.fingerprint.fold_key,
            b.presentation.code_wrap,
            b.presentation.folded,
        )
            .hash(&mut bh);
    }
    for c in comments {
        (&c.thread.id, c.thread.status == CommentStatus::Resolved).hash(&mut ch);
        match &c.anchor {
            AnchorMatch::Exact { range } => (1u8, range.start, range.end).hash(&mut ch),
            AnchorMatch::Fuzzy { range, score } => {
                (2u8, range.start, range.end, score.to_bits()).hash(&mut ch);
            }
            AnchorMatch::Orphaned => 3u8.hash(&mut ch),
        }
    }
    (th.finish(), bh.finish(), ch.finish())
}
