//! Background media import pipeline for clipboard images, file pickers, and
//! external OS file drops (`on_drop_files`).
//!
//! Files are copied & content-hashed into `.pica-assets/{images,audio,video}/` off
//! the UI thread via `pica_workspace::AssetStore`, with `DocumentSession::track`
//! anchoring the insertion range across concurrent user edits and undo/redo.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};

use pica_buffer::{SelectionSet, TextEdit, Timestamp, Transaction, TransactionOrigin};
use pica_editor::{DocumentSession, PaneId, TrackId};
use pica_workspace::{
    AssetError, AssetImportMeta, AssetOrigin, AssetStore, DocumentId, ImportHooks, StoredAsset,
    WorkspacePath, WorkspaceSession, is_importable_media_path,
};
use rune::Waker;

/// Minimum file size (8 MiB) before reporting byte-level progress updates.
pub(crate) const PROGRESS_MIN_BYTES: u64 = 8 * 1024 * 1024;

/// Cancellable flag shared between the UI task center and a media import worker.
#[derive(Clone, Debug, Default)]
pub(crate) struct ImportCancel(Arc<AtomicBool>);

impl ImportCancel {
    /// Creates a new uncancelled handle.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }

    /// Signals cancellation.
    pub(crate) fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    /// Whether cancellation was requested.
    #[must_use]
    pub(crate) fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// Classified desktop file drop against a Markdown document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PartitionedDrop {
    /// Media files to import into the workspace asset directory.
    pub media: Vec<PathBuf>,
    /// Non-media workspace files to insert as relative Markdown links.
    pub workspace_links: Vec<String>,
    /// Files outside the workspace (non-media) that were skipped.
    pub skipped: Vec<PathBuf>,
}

/// Partitions externally dropped desktop paths into media imports, relative
/// workspace links, and skipped external non-media files.
#[must_use]
pub(crate) fn partition_dropped_files(
    workspace: &WorkspaceSession,
    document: &WorkspacePath,
    paths: &[PathBuf],
    note_media_enabled: bool,
) -> PartitionedDrop {
    let mut out = PartitionedDrop {
        media: Vec::new(),
        workspace_links: Vec::new(),
        skipped: Vec::new(),
    };
    for path in paths {
        if note_media_enabled && is_importable_media_path(path) {
            out.media.push(path.clone());
        } else if let Some(link) = workspace.file_link(document, path) {
            out.workspace_links.push(link);
        } else {
            out.skipped.push(path.clone());
        }
    }
    out
}

/// Message sent from an import worker back to the UI thread.
#[derive(Debug)]
pub(crate) enum ImportEvent {
    /// Byte progress tick for a large file in the batch.
    Progress,
    /// Batch finished (possibly partially when cancelled or some items failed).
    Finished(ImportBatchResult),
}

/// Result of one background media import batch.
#[derive(Debug)]
pub(crate) struct ImportBatchResult {
    /// Job identity.
    pub job_id: u64,
    /// Target document identity.
    pub document: DocumentId,
    /// Target pane identity.
    pub pane: PaneId,
    /// Tracked insertion selection in the document session.
    pub track: TrackId,
    /// Successfully stored assets whose Markdown references should be inserted.
    pub stored: Vec<StoredAsset>,
    /// Non-fatal per-file errors.
    pub errors: Vec<String>,
}

/// Host managing background media import batches for a window.
pub(crate) struct MediaImportHost {
    next_id: u64,
    tx: mpsc::Sender<ImportEvent>,
    rx: mpsc::Receiver<ImportEvent>,
    waker: Option<Waker>,
    active_cancel: Option<(u64, ImportCancel)>,
    /// All background media import jobs (both clipboard PNGs and dropped/picked files)
    /// currently running off the UI thread, mapped to their target [`DocumentId`].
    in_flight_jobs: BTreeMap<u64, DocumentId>,
    pending_insertions: Vec<ImportBatchResult>,
}

impl Default for MediaImportHost {
    fn default() -> Self {
        Self::new()
    }
}

impl MediaImportHost {
    /// Creates an idle media import host.
    #[must_use]
    pub(crate) fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            next_id: 1,
            tx,
            rx,
            waker: None,
            active_cancel: None,
            in_flight_jobs: BTreeMap::new(),
            pending_insertions: Vec::new(),
        }
    }

    /// Installs the Rune waker so completed imports wake `poll`.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    /// Whether any background media import or deferred insertion is currently pending.
    #[must_use]
    pub(crate) fn is_busy(&self) -> bool {
        !self.in_flight_jobs.is_empty() || !self.pending_insertions.is_empty()
    }

    /// Whether `document` has an in-flight media import or deferred reference insertion
    /// that has not yet been committed into its buffer.
    #[must_use]
    pub(crate) fn has_pending_for(&self, document: DocumentId) -> bool {
        self.in_flight_jobs.values().any(|&doc| doc == document)
            || self
                .pending_insertions
                .iter()
                .any(|batch| batch.document == document)
    }

    /// Registers a synthetic in-flight media import job for `document` in tests.
    #[cfg(test)]
    pub(crate) fn register_in_flight_for_tests(&mut self, document: DocumentId) -> u64 {
        let job_id = self.allocate_job();
        self.in_flight_jobs.insert(job_id, document);
        job_id
    }

    /// Clears a synthetic test in-flight job.
    #[cfg(test)]
    pub(crate) fn clear_in_flight_for_tests(&mut self, job_id: u64) {
        self.in_flight_jobs.remove(&job_id);
    }

    /// Cancels the currently active import batch, if any.
    pub(crate) fn cancel_active(&mut self) {
        if let Some((_, cancel)) = &self.active_cancel {
            cancel.cancel();
        }
    }

    /// Imports raw PNG bytes (from clipboard paste) off the UI thread.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn import_png_bytes(
        &mut self,
        workspace: &WorkspaceSession,
        document: DocumentId,
        pane: PaneId,
        doc_path: WorkspacePath,
        asset_dir: &str,
        track: TrackId,
        png_bytes: Vec<u8>,
    ) -> Result<u64, AssetError> {
        let pane_editable = workspace
            .document(document)
            .and_then(|d| d.pane(pane))
            .is_some_and(|p| !p.projection().is_read_only());
        if !pane_editable {
            return Err(AssetError::Cancelled);
        }
        let store = AssetStore::new(workspace.root(), asset_dir)?;
        let job_id = self.allocate_job();
        self.in_flight_jobs.insert(job_id, document);
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        if let Err(source) = rune::task::spawn("pica-import-png", move || {
            let mut stored = Vec::new();
            let mut errors = Vec::new();
            let meta = AssetImportMeta {
                origin: AssetOrigin::Clipboard,
                original_name: None,
            };
            match store.import_bytes_with_meta(&doc_path, &png_bytes, &meta) {
                Ok(asset) => stored.push(asset),
                Err(error) => errors.push(error.to_string()),
            }
            let _ = tx.send(ImportEvent::Finished(ImportBatchResult {
                job_id,
                document,
                pane,
                track,
                stored,
                errors,
            }));
            if let Some(waker) = waker {
                waker();
            }
        }) {
            self.in_flight_jobs.remove(&job_id);
            return Err(AssetError::Workspace(pica_workspace::WorkspaceError::Io {
                path: workspace.root().to_path_buf(),
                source,
            }));
        }
        Ok(job_id)
    }

    /// Imports one or more media files off the UI thread with progress, cancellation,
    /// and provenance origin tracking (`FileDrop` vs `FilePicker`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn import_files(
        &mut self,
        workspace: &WorkspaceSession,
        document: DocumentId,
        pane: PaneId,
        doc_path: WorkspacePath,
        asset_dir: &str,
        track: TrackId,
        files: Vec<PathBuf>,
        origin: AssetOrigin,
    ) -> Result<(u64, ImportCancel), AssetError> {
        let pane_editable = workspace
            .document(document)
            .and_then(|d| d.pane(pane))
            .is_some_and(|p| !p.projection().is_read_only());
        if !pane_editable {
            return Err(AssetError::Cancelled);
        }
        let store = AssetStore::new(workspace.root(), asset_dir)?;
        let job_id = self.allocate_job();
        let cancel = ImportCancel::new();
        self.active_cancel = Some((job_id, cancel.clone()));
        self.in_flight_jobs.insert(job_id, document);
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        let worker_cancel = cancel.clone();
        if let Err(source) = rune::task::spawn("pica-import-files", move || {
            let mut stored = Vec::new();
            let mut errors = Vec::new();
            for file in &files {
                if worker_cancel.is_cancelled() {
                    break;
                }
                let tx_progress = tx.clone();
                let waker_progress = waker.clone();
                let progress_cb = move |_done: u64, total: u64| {
                    if total >= PROGRESS_MIN_BYTES {
                        let _ = tx_progress.send(ImportEvent::Progress);
                        if let Some(w) = &waker_progress {
                            w();
                        }
                    }
                };
                let hooks = ImportHooks {
                    cancel: Some(&worker_cancel.0),
                    progress: Some(&progress_cb),
                };
                let meta = AssetImportMeta {
                    origin,
                    original_name: file.file_name().and_then(|n| n.to_str()).map(str::to_owned),
                };
                match store.import_file_with_meta(&doc_path, file, hooks, &meta) {
                    Ok(asset) => stored.push(asset),
                    Err(AssetError::Cancelled) => {
                        break;
                    }
                    Err(error) => {
                        errors.push(format!("{}: {error}", display_name(file)));
                    }
                }
            }
            let _ = tx.send(ImportEvent::Finished(ImportBatchResult {
                job_id,
                document,
                pane,
                track,
                stored,
                errors,
            }));
            if let Some(waker) = waker {
                waker();
            }
        }) {
            self.in_flight_jobs.remove(&job_id);
            if self
                .active_cancel
                .as_ref()
                .is_some_and(|(id, _)| *id == job_id)
            {
                self.active_cancel = None;
            }
            return Err(AssetError::Workspace(pica_workspace::WorkspaceError::Io {
                path: workspace.root().to_path_buf(),
                source,
            }));
        }
        Ok((job_id, cancel))
    }

    fn allocate_job(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        id
    }

    /// Drains worker events without blocking.
    pub(crate) fn drain(&mut self) -> Vec<ImportEvent> {
        let mut out = Vec::new();
        while let Ok(event) = self.rx.try_recv() {
            if let ImportEvent::Finished(ref res) = event {
                self.in_flight_jobs.remove(&res.job_id);
                if self
                    .active_cancel
                    .as_ref()
                    .is_some_and(|(id, _)| *id == res.job_id)
                {
                    self.active_cancel = None;
                }
            }
            out.push(event);
        }
        out
    }

    /// Queues a finished import whose insertion was deferred during IME composition.
    pub(crate) fn defer_insertion(&mut self, result: ImportBatchResult) {
        self.pending_insertions.push(result);
    }

    /// Takes deferred insertions once IME composition ends.
    pub(crate) fn take_deferred(&mut self) -> Vec<ImportBatchResult> {
        std::mem::take(&mut self.pending_insertions)
    }
}

/// Inserts Markdown references for `stored` assets at `track`'s current mapped
/// position in `document`, returning a user notice on failure (assets stay saved).
pub(crate) fn commit_imported_references(
    document: &mut DocumentSession,
    pane: PaneId,
    track: TrackId,
    stored: &[StoredAsset],
    timestamp: Timestamp,
) -> Result<bool, String> {
    if stored.is_empty() {
        document.untrack(track);
        return Ok(false);
    }
    let pane_editable = document
        .pane(pane)
        .is_some_and(|p| !p.projection().is_read_only());
    if !pane_editable {
        document.untrack(track);
        return Ok(false);
    }
    let Some(tracked) = document.tracked(track).cloned() else {
        document.untrack(track);
        return Err(
            "Media saved to assets, but the document was replaced before insertion.".to_owned(),
        );
    };
    document.untrack(track);
    let range = tracked.primary().range();
    let snippet = stored
        .iter()
        .map(|asset| asset.markdown.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let end = range.start + snippet.len();
    let tx = Transaction::new(vec![TextEdit::replace(range, snippet)])
        .with_selection(SelectionSet::caret(end))
        .with_origin(TransactionOrigin::User);
    document
        .commit(Some(pane), &tx, Some(document.revision()), timestamp)
        .map(|_| true)
        .map_err(|error| format!("Media saved, but reference insertion failed: {error}"))
}

fn display_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .map_or_else(|| path.display().to_string(), ToOwned::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pica_buffer::{BufferMetadata, BufferOffset, Rope, Selection};
    use pica_workspace::WorkspaceConfig;

    #[test]
    fn tracked_insertion_survives_concurrent_edits_and_inserts_references() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("note.md"), "hello world").expect("write");
        let ws = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("open");
        let doc_path = ws.resolve("note.md").expect("path");

        let mut doc = DocumentSession::new(
            Rope::from("hello world"),
            BufferMetadata::default(),
            WorkspaceConfig::default().dialect,
        );
        let pane = doc.attach_pane();
        let track = doc.track(SelectionSet::single(Selection::caret(BufferOffset::new(
            11,
        ))));

        // User inserts at beginning while import runs in background.
        let edit = Transaction::new(vec![TextEdit::insert(BufferOffset::ZERO, "前缀 ")])
            .with_origin(TransactionOrigin::User);
        doc.commit(
            Some(pane),
            &edit,
            Some(doc.revision()),
            Timestamp::from_millis(1),
        )
        .expect("concurrent edit");

        let stored = vec![StoredAsset {
            path: doc_path,
            destination: "assets/pica-abc.png".to_owned(),
            markdown: "![](assets/pica-abc.png)".to_owned(),
            kind: pica_workspace::AssetKind::Image,
            dimensions: Some((1, 1)),
            bytes: 67,
            reused: false,
        }];
        let inserted =
            commit_imported_references(&mut doc, pane, track, &stored, Timestamp::from_millis(2))
                .expect("commit");
        assert!(inserted);
        assert_eq!(
            doc.text().to_string(),
            "前缀 hello world![](assets/pica-abc.png)"
        );
    }

    #[test]
    fn issue_438_media_import_host_and_commit_reject_read_only_pane() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("note.md"), "正文 🙂\n").expect("write");
        let img_path = dir.path().join("pic.png");
        let tiny_png: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00,
            0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        std::fs::write(&img_path, tiny_png).expect("write png");

        let mut ws = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("open");
        let doc_path = ws.resolve("note.md").expect("path");
        let doc_id = ws.open_document(&doc_path).expect("open doc");
        let pane = ws.document_mut(doc_id).expect("doc").attach_pane();
        ws.document_mut(doc_id)
            .expect("doc")
            .pane_mut(pane)
            .expect("pane")
            .set_projection(pica_editor::ProjectionPolicy::Reading);
        let track = ws
            .document_mut(doc_id)
            .expect("doc")
            .track(SelectionSet::single(Selection::caret(BufferOffset::ZERO)));

        let mut host = MediaImportHost::new();
        assert!(matches!(
            host.import_files(
                &ws,
                doc_id,
                pane,
                doc_path.clone(),
                pica_workspace::MANAGED_MEDIA_DIR,
                track,
                vec![img_path],
                AssetOrigin::FileDrop,
            ),
            Err(AssetError::Cancelled)
        ));
        assert!(matches!(
            host.import_png_bytes(
                &ws,
                doc_id,
                pane,
                doc_path.clone(),
                pica_workspace::MANAGED_MEDIA_DIR,
                track,
                tiny_png.to_vec(),
            ),
            Err(AssetError::Cancelled)
        ));
        assert!(
            !dir.path().join(pica_workspace::MANAGED_MEDIA_DIR).exists(),
            "read-only import launch must never create .pica-assets/"
        );

        let stored = vec![StoredAsset {
            path: doc_path,
            destination: ".pica-assets/images/pica-abc.png".to_owned(),
            markdown: "![](.pica-assets/images/pica-abc.png)".to_owned(),
            kind: pica_workspace::AssetKind::Image,
            dimensions: Some((1, 1)),
            bytes: 67,
            reused: false,
        }];
        let doc = ws.document_mut(doc_id).expect("doc");
        let before_rev = doc.revision();
        let committed =
            commit_imported_references(doc, pane, track, &stored, Timestamp::from_millis(2))
                .expect("clean skip");
        assert!(!committed);
        assert_eq!(doc.text().to_string(), "正文 🙂\n");
        assert_eq!(doc.revision(), before_rev);
        assert!(!doc.can_undo());
        assert!(doc.tracked(track).is_none());
    }
}
