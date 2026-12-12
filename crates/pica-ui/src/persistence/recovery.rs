//! Draft scheduling, recovery discovery and serial disk writes.

use super::RECOVERY_DEBOUNCE;
use crate::async_slot::TaskSlot;
use pica_workspace::{
    DocumentId, RecoveryDraft, RecoveryReport, RecoveryStore, WorkspacePath, WorkspaceSession,
};
use rune::Waker;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Instant;

enum RecoveryJob {
    Save(RecoveryDraft),
    Discard(PathBuf, WorkspacePath),
}

/// Debounced crash-recovery draft controller backed by [`RecoveryStore`].
pub(crate) struct RecoveryController {
    dir: Option<PathBuf>,
    store: Option<RecoveryStore>,
    pending: BTreeMap<DocumentId, Instant>,
    startup_report: Option<RecoveryReport>,
    async_io: bool,
    worker: Option<mpsc::Sender<RecoveryJob>>,
    scan_task: TaskSlot<Option<RecoveryReport>>,
    scan_started: bool,
    scan_notified: bool,
}

impl Default for RecoveryController {
    fn default() -> Self {
        Self::disabled()
    }
}

impl RecoveryController {
    /// Creates a disabled recovery controller (used in isolated unit tests).
    #[must_use]
    pub(crate) fn disabled() -> Self {
        Self {
            dir: None,
            store: None,
            pending: BTreeMap::new(),
            startup_report: None,
            async_io: false,
            worker: None,
            scan_task: TaskSlot::new(),
            scan_started: true,
            scan_notified: true,
        }
    }

    /// Creates a recovery controller backed by `dir` and scans synchronously for existing drafts.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn open(dir: PathBuf) -> Self {
        let store = RecoveryStore::new(dir.clone());
        let report = store.scan().ok();
        Self {
            dir: Some(dir),
            store: Some(store),
            pending: BTreeMap::new(),
            startup_report: report,
            async_io: false,
            worker: None,
            scan_task: TaskSlot::new(),
            scan_started: true,
            scan_notified: false,
        }
    }

    /// Creates a recovery controller backed by `dir` without scanning disk in `main`.
    ///
    /// Call [`Self::start_async_scan`] once the Rune [`Waker`] is installed and drain
    /// results from [`Self::poll_scan`]. Subsequent draft saves and discards run in
    /// strict FIFO order on a dedicated serial background worker thread.
    #[must_use]
    pub(crate) fn open_deferred(dir: PathBuf) -> Self {
        let store = RecoveryStore::new(dir.clone());
        Self {
            dir: Some(dir),
            store: Some(store),
            pending: BTreeMap::new(),
            startup_report: None,
            async_io: true,
            worker: None,
            scan_task: TaskSlot::new(),
            scan_started: false,
            scan_notified: false,
        }
    }

    /// Starts the one-shot background scan for existing crash-recovery drafts.
    pub(crate) fn start_async_scan(&mut self, waker: Waker) {
        if self.scan_started {
            return;
        }
        self.scan_started = true;
        let Some(dir) = self.dir.clone() else {
            return;
        };
        self.scan_task.install_waker(waker);
        self.scan_task.spawn("pica-recovery-scan", move || {
            RecoveryStore::new(dir).scan().ok()
        });
    }

    /// Polls for a completed background recovery scan. Returns `true` when new drafts arrived.
    pub(crate) fn poll_scan(&mut self) -> bool {
        let Some(report) = self.scan_task.poll() else {
            return false;
        };
        let has_drafts = report.as_ref().is_some_and(|r| !r.drafts.is_empty());
        self.startup_report = report;
        has_drafts
    }

    /// Returns `true` once when non-empty recovery drafts exist for `workspace_root`
    /// and have not yet been surfaced to the Notification Center.
    pub(crate) fn take_startup_notice_pending(&mut self, workspace_root: &Path) -> bool {
        if self.scan_notified || self.drafts_for_workspace(workspace_root).is_empty() {
            return false;
        }
        self.scan_notified = true;
        true
    }

    fn enqueue_job(&mut self, job: RecoveryJob) {
        let Some(dir) = self.dir.clone() else {
            return;
        };
        if self.worker.is_none() {
            let (tx, rx) = mpsc::channel::<RecoveryJob>();
            let _ = rune::task::spawn("pica-recovery-io", move || {
                let store = RecoveryStore::new(dir);
                while let Ok(item) = rx.recv() {
                    match item {
                        RecoveryJob::Save(draft) => {
                            let _ = store.save(&draft);
                        }
                        RecoveryJob::Discard(root, path) => {
                            let _ = store.discard(&root, &path);
                        }
                    }
                }
            });
            self.worker = Some(tx);
        }
        if let Some(tx) = &self.worker {
            let _ = tx.send(job);
        }
    }

    /// Returns any non-empty startup recovery report awaiting user review.
    #[must_use]
    pub(crate) fn startup_report(&self) -> Option<&RecoveryReport> {
        self.startup_report
            .as_ref()
            .filter(|report| !report.drafts.is_empty())
    }

    /// Schedules a debounced recovery snapshot after an edit.
    pub(crate) fn schedule(&mut self, document: DocumentId, now: Instant) {
        if self.store.is_some() {
            self.pending.insert(document, now + RECOVERY_DEBOUNCE);
        }
    }

    /// Returns whether `document` has a pending debounced crash-recovery draft.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn has_pending(&self, document: DocumentId) -> bool {
        self.pending.contains_key(&document)
    }

    /// Returns whether any document has a pending debounced crash-recovery draft.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn has_any_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Flushes due recovery snapshots onto background workers without blocking the UI thread.
    pub(crate) fn flush_due(&mut self, workspace: &WorkspaceSession, now: Instant) -> usize {
        if self.store.is_none() || self.dir.is_none() {
            return 0;
        }
        let due: Vec<DocumentId> = self
            .pending
            .iter()
            .filter_map(|(&id, &deadline)| (deadline <= now).then_some(id))
            .collect();
        let mut flushed = 0;
        for id in due {
            self.pending.remove(&id);
            let Some(doc) = workspace.document(id) else {
                continue;
            };
            let Some(rel) = workspace.document_path(id).cloned() else {
                continue;
            };
            if !doc.is_dirty() {
                if self.async_io {
                    self.enqueue_job(RecoveryJob::Discard(workspace.root().to_path_buf(), rel));
                } else if let Some(store) = &self.store {
                    let _ = store.discard(workspace.root(), &rel);
                }
                continue;
            }
            let updated_at_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
            if let Ok(Some(draft)) = RecoveryDraft::capture(workspace, id, updated_at_ms) {
                if self.async_io {
                    self.enqueue_job(RecoveryJob::Save(draft));
                } else if let Some(root) = self.dir.clone() {
                    let _ = rune::task::spawn("pica-recovery-write", move || {
                        let _ = RecoveryStore::new(root).save(&draft);
                    });
                }
                flushed += 1;
            }
        }
        flushed
    }

    /// Never collect files while a previous draft may be their only reference.
    pub(crate) fn can_clean_media(&self, root: &Path) -> bool {
        self.dir.is_none()
            || self.startup_report().is_some_and(|report| {
                report.warnings.is_empty()
                    && !report.drafts.iter().any(|draft| draft.workspace == root)
            })
    }

    /// Borrow draft metadata when rendering the recovery list.
    #[must_use]
    pub(crate) fn drafts_for_workspace(&self, workspace_root: &Path) -> Vec<&RecoveryDraft> {
        let Some(report) = self.startup_report() else {
            return Vec::new();
        };
        report
            .drafts
            .iter()
            .filter(|d| d.workspace == workspace_root)
            .collect()
    }

    /// Looks up one startup recovery draft by workspace root and relative path.
    #[must_use]
    pub(crate) fn draft_for(&self, workspace_root: &Path, path: &str) -> Option<RecoveryDraft> {
        self.draft_ref(workspace_root, path).cloned()
    }

    pub(crate) fn draft_ref(&self, workspace_root: &Path, path: &str) -> Option<&RecoveryDraft> {
        self.startup_report()?
            .drafts
            .iter()
            .find(|d| d.workspace == workspace_root && d.path.as_str() == path)
    }

    /// Captures and writes an immediate recovery backup of `document` (used before
    /// destructive Load Disk so overwritten unsaved edits remain restorable).
    pub(crate) fn save_backup_now(
        &mut self,
        workspace: &WorkspaceSession,
        document: DocumentId,
    ) -> bool {
        // Cancel any pending debounced recovery check for this document so a
        // subsequent clean-buffer poll never discards the conflict backup we
        // are deliberately preserving here.
        self.pending.remove(&document);
        let Some(store) = &self.store else {
            return false;
        };
        let updated_at_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        matches!(
            RecoveryDraft::capture(workspace, document, updated_at_ms),
            Ok(Some(draft)) if store.save(&draft).is_ok()
        )
    }

    /// Discards the recovery draft for `path` after a clean save or user discard.
    pub(crate) fn discard(&mut self, workspace_root: &Path, path: &WorkspacePath) {
        if let Some(report) = &mut self.startup_report {
            report
                .drafts
                .retain(|draft| draft.workspace != workspace_root || draft.path != *path);
        }
        if self.async_io {
            self.enqueue_job(RecoveryJob::Discard(
                workspace_root.to_path_buf(),
                path.clone(),
            ));
        } else if let Some(store) = &self.store {
            let _ = store.discard(workspace_root, path);
        }
    }

    /// Removes `path` from the active startup banner without deleting on-disk storage
    /// (used right after restoring into a dirty buffer; saved/discarded later).
    pub(crate) fn dismiss_startup_draft(&mut self, workspace_root: &Path, path: &str) {
        if let Some(report) = &mut self.startup_report {
            report
                .drafts
                .retain(|draft| draft.workspace != workspace_root || draft.path.as_str() != path);
        }
    }
}
