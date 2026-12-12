//! Per-window workspace sidecar coordinator bridging `pica_workspace::SidecarStore`
//! into desktop table/block presentation overlays and W3C `TextQuoteSelector`
//! comment threads.
//!
//! Enforces C-1..C-4 (zero `.md` byte mutation), single-file zero-pollution
//! (strictly disabled outside [`WindowSessionMode::Workspace`]), and Invariant
//! C-9 (background disk reloads use [`TaskSlot`] with zero sync `Waker` in `poll`).

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash as _, Hasher as _};
use std::ops::Range;
use std::path::Path;

use pica_buffer::{BufferOffset, Revision, TextSource as _};
use pica_editor::DocumentSession;
use pica_markdown::SyntaxKind;
use pica_workspace::{
    AnchorMatch, BlockPresentation, CellMerge, CommentStatus, CommentThread, DocumentId,
    DocumentPresentationRecord, FoldBlockKind, NewCommentInput, NewReplyInput,
    PruneStalePresentationReport, ResolvedCommentThread, ResolvedDocumentSidecar, SidecarError,
    SidecarStore, SidecarWorkspaceMode, TablePresentation, compute_document_fingerprints_from_tree,
    relocate_selector, resolve_presentation, sha1_hex,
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

#[derive(Clone, Debug)]
pub(crate) struct ActiveDocSidecar {
    pub doc_id: DocumentId,
    pub doc_rel: String,
    pub revision: Revision,
    raw_presentation: DocumentPresentationRecord,
    raw_threads: Vec<CommentThread>,
    pub resolved: ResolvedDocumentSidecar,
    pub tables_sig: u64,
    pub blocks_sig: u64,
    pub comments_sig: u64,
}

impl ActiveDocSidecar {
    #[must_use]
    pub(crate) fn table_for_range(
        &self,
        r: &Range<BufferOffset>,
    ) -> Option<TableOverlayLookup<'_>> {
        let (s, e) = (r.start.get(), r.end.get());
        let tables = &self.resolved.fingerprints.tables;
        let fp = tables
            .iter()
            .find(|t| t.byte_range.start == s)
            .or_else(|| {
                tables
                    .iter()
                    .find(|t| t.byte_range.start < e && t.byte_range.end > s)
            })?;
        Some(TableOverlayLookup {
            table_key: &fp.table_key,
            presentation: self
                .resolved
                .presentation
                .table(&fp.table_key)
                .map(|x| &x.presentation),
        })
    }

    #[must_use]
    pub(crate) fn fold_for_range(
        &self,
        r: &Range<BufferOffset>,
        kinds: &[FoldBlockKind],
    ) -> Option<FoldOverlayLookup<'_>> {
        let (s, e) = (r.start.get(), r.end.get());
        let matches = |f: &&pica_workspace::FoldFingerprint| kinds.contains(&f.kind);
        let folds = &self.resolved.fingerprints.folds;
        let fp = folds
            .iter()
            .filter(matches)
            .find(|f| f.byte_range.start == s)
            .or_else(|| {
                folds
                    .iter()
                    .filter(matches)
                    .find(|f| f.byte_range.start <= s && f.byte_range.end >= e)
            })
            .or_else(|| {
                folds
                    .iter()
                    .filter(matches)
                    .find(|f| f.byte_range.start < e && f.byte_range.end > s)
            })?;
        Some(FoldOverlayLookup {
            fold_key: &fp.fold_key,
            presentation: self
                .resolved
                .presentation
                .block(&fp.fold_key)
                .map(|x| &x.presentation),
        })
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
    presentation: DocumentPresentationRecord,
    threads: Vec<CommentThread>,
}

/// Per-window workspace sidecar coordinator.
pub(crate) struct SidecarHost {
    store: Option<SidecarStore>,
    active: Option<ActiveDocSidecar>,
    disk_dirty: bool,
    waker: WakerSlot,
    reload_slot: TaskSlot<Result<DiskDocSidecar, String>>,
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

    #[cfg(test)]
    #[must_use]
    pub(crate) const fn is_enabled(&self) -> bool {
        self.store.is_some()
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
        if let Some(Ok(disk)) = self.reload_slot.poll()
            && let Some(t) = target
            && disk.doc_rel == t.doc_rel
        {
            self.install_resolved(t, disk.presentation, disk.threads);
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
                    load_disk_sidecar(&store_clone, &rel_owned).map_err(|e| e.to_string())
                });
            }
        }

        if self
            .active
            .as_ref()
            .is_some_and(|c| c.revision != t.doc.revision())
            && let Some(prev) = self.active.take()
        {
            self.install_resolved(t, prev.raw_presentation, prev.raw_threads);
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
        let disk = load_disk_sidecar(store, target.doc_rel)?;
        self.install_resolved(target, disk.presentation, disk.threads);
        Ok(())
    }

    /// Prunes mismatched table/fold sidecar keys after an external disk `.md` reload.
    pub(crate) fn on_external_md_reloaded(
        &mut self,
        target: SidecarDocRef<'_>,
    ) -> Option<PruneStalePresentationReport> {
        let store = self.store.as_mut()?;
        let doc_text = target.doc.text().to_string();
        let report = store
            .prune_stale_presentation(target.doc_rel, &doc_text)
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
                        && m.row + m.row_span <= row_count
                        && m.col + m.col_span <= column_count =>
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
        let out = op(store)?;
        self.reload_now(target)?;
        Ok(out)
    }

    fn install_resolved(
        &mut self,
        target: SidecarDocRef<'_>,
        raw_presentation: DocumentPresentationRecord,
        raw_threads: Vec<CommentThread>,
    ) {
        let doc_text = target.doc.text().to_string();
        let fingerprints = compute_document_fingerprints_from_tree(target.doc.syntax(), &doc_text);
        let presentation = resolve_presentation(&raw_presentation, &fingerprints);
        let comments: Vec<ResolvedCommentThread> = raw_threads
            .iter()
            .map(|thread| ResolvedCommentThread {
                anchor: relocate_selector(&doc_text, &thread.selector),
                thread: thread.clone(),
            })
            .collect();
        let (tables_sig, blocks_sig, comments_sig) = hash_sidecar_sigs(&presentation, &comments);
        let resolved = ResolvedDocumentSidecar {
            doc_rel_path: target.doc_rel.to_owned(),
            fingerprints,
            presentation,
            comments,
        };
        self.active = Some(ActiveDocSidecar {
            doc_id: target.doc_id,
            doc_rel: target.doc_rel.to_owned(),
            revision: target.doc.revision(),
            raw_presentation,
            raw_threads,
            resolved,
            tables_sig,
            blocks_sig,
            comments_sig,
        });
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
    for i in 0..idx {
        let cur = syntax.top_level_kind(i);
        if cur == Some(SyntaxKind::Heading)
            && let Some(r) = syntax.top_level_range(i)
        {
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
        if cur == Some(kind) {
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

fn load_disk_sidecar(store: &SidecarStore, doc_rel: &str) -> Result<DiskDocSidecar, SidecarError> {
    Ok(DiskDocSidecar {
        doc_rel: doc_rel.to_owned(),
        presentation: store.get_document_presentation(doc_rel)?,
        threads: store.list_comments(doc_rel)?,
    })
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
