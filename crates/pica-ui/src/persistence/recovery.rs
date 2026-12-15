//! Draft scheduling, recovery discovery and serial disk writes.

use super::RECOVERY_DEBOUNCE;
use crate::async_slot::TaskSlot;
use pica_workspace::{
    DocumentId, RecoveryDraft, RecoveryEntry, RecoveryIndex, RecoverySnapshot, RecoveryStore,
    WorkspacePath, WorkspaceSession,
};
use rune::Waker;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;
pub(crate) mod backup;
mod writer;
use backup::Backup;
use writer::{Job, Writer};

/// Debounced crash-recovery draft controller backed by [`RecoveryStore`].
pub(crate) struct RecoveryController {
    dir: Option<PathBuf>,
    store: Option<RecoveryStore>,
    pending: BTreeMap<DocumentId, Instant>,
    startup_report: Option<RecoveryIndex>,
    async_io: bool,
    worker: Writer,
    live_slots: BTreeMap<(PathBuf, WorkspacePath), u32>,
    last_failure: Option<String>,
    scan_task: TaskSlot<Result<RecoveryIndex, String>>,
    startup_issue: Option<String>,
    backup: Backup,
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
            worker: Writer::default(),
            live_slots: BTreeMap::new(),
            last_failure: None,
            scan_task: TaskSlot::new(),
            startup_issue: None,
            backup: Backup::default(),
            scan_started: true,
            scan_notified: true,
        }
    }

    /// Creates a recovery controller backed by `dir` and scans synchronously for existing drafts.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn open(dir: PathBuf) -> Self {
        let store = RecoveryStore::new(dir.clone());
        let report = store.scan_index();
        let startup_issue = report.as_ref().err().map(ToString::to_string);
        Self {
            dir: Some(dir),
            store: Some(store),
            pending: BTreeMap::new(),
            startup_report: report.ok(),
            async_io: false,
            worker: Writer::default(),
            live_slots: BTreeMap::new(),
            last_failure: None,
            scan_task: TaskSlot::new(),
            startup_issue,
            backup: Backup::default(),
            scan_started: true,
            scan_notified: false,
        }
    }

    /// Creates a recovery controller backed by `dir` without scanning disk in `main`.
    ///
    /// Call [`Self::start_async_scan`] once the Rune [`Waker`] is installed and drain
    /// results from [`Self::poll_scan`]. Subsequent draft saves and discards run in
    /// order on a serial worker, coalescing superseded edits.
    #[must_use]
    pub(crate) fn open_deferred(dir: PathBuf) -> Self {
        let store = RecoveryStore::new(dir.clone());
        Self {
            dir: Some(dir),
            store: Some(store),
            pending: BTreeMap::new(),
            startup_report: None,
            async_io: true,
            worker: Writer::default(),
            live_slots: BTreeMap::new(),
            last_failure: None,
            scan_task: TaskSlot::new(),
            startup_issue: None,
            backup: Backup::default(),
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
        self.worker.install_waker(waker.clone());
        self.backup.worker.install_waker(waker.clone());
        self.scan_task.install_waker(waker);
        if let Err(err) = self.scan_task.start("pica-recovery-scan", move || {
            RecoveryStore::new(dir)
                .scan_index()
                .map_err(|err| err.to_string())
        }) {
            self.startup_issue =
                Some(crate::i18n::tr_fmt!("recovery.scan_failed",error=>err.to_string()));
        }
    }

    /// Polls for a completed background recovery scan. Returns `true` when new drafts arrived.
    pub(crate) fn poll_scan(&mut self) -> bool {
        let Some(report) = self.scan_task.poll() else {
            return false;
        };
        match report {
            Ok(report) => {
                let changed = !report.drafts.is_empty() || !report.warnings.is_empty();
                if !report.warnings.is_empty() {
                    self.startup_issue = Some(
                        crate::i18n::tr_fmt!("recovery.unreadable",count=>report.warnings.len()),
                    );
                }
                self.startup_report = Some(report);
                changed
            }
            Err(error) => {
                self.startup_issue =
                    Some(crate::i18n::tr_fmt!("recovery.scan_failed",error=>error));
                true
            }
        }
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

    /// A completed empty scan is distinct from a failed or unfinished scan.
    #[must_use]
    pub(crate) fn startup_report(&self) -> Option<&RecoveryIndex> {
        self.startup_report.as_ref()
    }

    pub(crate) fn take_startup_issue(&mut self) -> Option<String> {
        self.startup_issue.take()
    }

    pub(crate) fn take_failure(&mut self) -> Option<String> {
        while let Some(error) = self.worker.take_error() {
            if self.last_failure.as_ref() != Some(&error) {
                self.last_failure = Some(error.clone());
                return Some(error);
            }
        }
        None
    }

    fn slot_for(&mut self, root: &Path, path: &WorkspacePath) -> Option<(RecoveryStore, u32)> {
        let store = self.store.as_ref()?;
        let report = self.startup_report.as_ref()?;
        let key = (root.to_owned(), path.clone());
        let slot = if let Some(slot) = self.live_slots.get(&key) {
            *slot
        } else {
            let Some(slot) = store.available_slot(report, root, path) else {
                self.startup_issue = Some(crate::i18n::tr("recovery.storage_full"));
                return None;
            };
            self.live_slots.insert(key, slot);
            slot
        };
        Some((store.in_slot(slot), slot))
    }

    /// Schedules a debounced recovery snapshot after an edit.
    pub(crate) fn schedule(&mut self, document: DocumentId, now: Instant) {
        if self.store.is_some() {
            self.pending.insert(document, now + RECOVERY_DEBOUNCE);
        }
    }

    pub(crate) fn request_immediate(&mut self, document: DocumentId, now: Instant) {
        if self.store.is_some() {
            self.pending.insert(document, now);
        }
    }

    /// Returns whether `document` has a pending debounced crash-recovery draft.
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

    /// Earliest pending debounced recovery snapshot deadline for `tx.wake_at(...)` (#551).
    #[must_use]
    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        if self.store.is_none() || self.startup_report.is_none() {
            return None;
        }
        self.pending
            .iter()
            .filter_map(|(&id, &deadline)| (!self.backing_up(id)).then_some(deadline))
            .min()
    }

    /// Flushes due recovery snapshots onto background workers without blocking the UI thread.
    pub(crate) fn flush_due(&mut self, workspace: &WorkspaceSession, now: Instant) -> usize {
        if self.store.is_none() || self.startup_report.is_none() {
            return 0;
        }
        let due: Vec<DocumentId> = self
            .pending
            .iter()
            .filter_map(|(&id, &deadline)| (deadline <= now).then_some(id))
            .collect();
        let mut flushed = 0;
        for id in due {
            if self.backing_up(id) {
                continue;
            }
            self.pending.remove(&id);
            let Some(doc) = workspace.document(id) else {
                continue;
            };
            let Some(rel) = workspace.document_path(id).cloned() else {
                continue;
            };
            if !doc.is_dirty() {
                self.discard(workspace.root(), &rel);
                continue;
            }
            if let Ok(Some(snapshot)) = RecoverySnapshot::capture(workspace, id, updated_at_ms())
                && let Some((store, slot)) = self.slot_for(workspace.root(), &rel)
            {
                self.worker.submit(store, slot, Job::Save(snapshot));
                flushed += 1;
            }
        }
        flushed
    }

    /// Never collect files while a previous draft may be their only reference.
    pub(crate) fn can_clean_media(&self, root: &Path) -> bool {
        self.dir.is_none()
            || self.startup_report().is_some_and(|report| {
                !self.backup.worker.is_running()
                    && report.warnings.is_empty()
                    && !report.drafts.iter().any(|draft| draft.workspace == root)
            })
    }

    /// Present the newest draft of each note. Older independent versions
    /// become visible when the current one has been resolved.
    #[must_use]
    pub(crate) fn drafts_for_workspace(&self, workspace_root: &Path) -> Vec<&RecoveryEntry> {
        let Some(report) = self.startup_report() else {
            return Vec::new();
        };
        let mut seen = std::collections::HashSet::new();
        let mut entries = report
            .drafts
            .iter()
            .rev()
            .filter(|d| d.workspace == workspace_root && seen.insert(&d.path))
            .collect::<Vec<_>>();
        entries.reverse();
        entries
    }

    pub(crate) fn draft_for(&self, root: &Path, path: &str) -> Option<RecoveryDraft> {
        self.store
            .as_ref()?
            .load_entry(self.draft_ref(root, path)?)
            .ok()
    }

    pub(crate) fn draft_ref(&self, root: &Path, path: &str) -> Option<&RecoveryEntry> {
        self.startup_report()?
            .drafts
            .iter()
            .rev()
            .find(|d| d.workspace == root && d.path.as_str() == path)
    }

    pub(crate) fn draft_source(
        &self,
        root: &Path,
        path: &str,
    ) -> Option<(RecoveryStore, RecoveryEntry)> {
        Some((self.store.clone()?, self.draft_ref(root, path)?.clone()))
    }

    #[cfg(test)]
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
        let Ok(Some(snapshot)) = RecoverySnapshot::capture(workspace, document, updated_at_ms())
        else {
            return false;
        };
        let Some((store, slot)) = self.slot_for(workspace.root(), snapshot.identity().1) else {
            return false;
        };
        self.worker
            .write_now(&store, slot, Job::Save(snapshot))
            .is_ok()
    }

    /// Clean only the version produced by this session, never a startup draft
    /// the user has not resolved yet.
    pub(crate) fn discard(&mut self, root: &Path, path: &WorkspacePath) {
        if self.backup.holds(root, path) {
            return;
        }
        let Some(store) = &self.store else {
            return;
        };
        let Some(slot) = self.live_slots.remove(&(root.to_owned(), path.clone())) else {
            return;
        };
        let store = store.in_slot(slot);
        let job = Job::Discard(root.to_owned(), path.clone());
        if self.async_io {
            self.worker.submit(store, slot, job);
        } else {
            let _ = self.worker.write_now(&store, slot, job);
        }
    }

    /// Delete only the startup version the confirmation dialog referred to.
    pub(crate) fn discard_startup_draft(&mut self, entry: &RecoveryEntry) -> bool {
        let Some(store) = self.store.as_ref() else {
            return false;
        };
        self.draft_ref(&entry.workspace, entry.path.as_str()) == Some(entry)
            && store.load_entry(entry).is_ok()
            && store
                .in_slot(entry.slot)
                .discard(&entry.workspace, &entry.path)
                .is_ok()
    }

    pub(crate) fn forget_entry(&mut self, entry: &RecoveryEntry) {
        if let Some(report) = self.startup_report.as_mut() {
            report.drafts.retain(|d| d != entry);
        }
    }

    /// Keep the restored snapshot until the document is saved or discarded.
    pub(crate) fn dismiss_startup_draft(&mut self, root: &Path, path: &str) {
        if let Some(entry) = self.draft_ref(root, path).cloned() {
            self.forget_entry(&entry);
            self.live_slots
                .insert((entry.workspace, entry.path), entry.slot);
        }
    }
}

fn updated_at_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}
