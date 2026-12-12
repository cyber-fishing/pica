//! Manual conflict resolution holds an independent version for review.
//! A later automatic write, discard or close cannot consume this backup.
use super::*;
use pica_buffer::Revision;
use pica_workspace::RecoveryBase;

pub(crate) struct Reload {
    pub document: DocumentId,
    pub revision: Revision,
    pub root: PathBuf,
    pub path: WorkspacePath,
    pub disk: Option<RecoveryBase>,
}

#[derive(Default)]
pub(super) struct Backup {
    request: Option<Reload>,
    pub(super) worker: TaskSlot<Result<RecoveryEntry, String>>,
}

impl Backup {
    pub(super) fn holds(&self, root: &Path, path: &WorkspacePath) -> bool {
        self.request
            .as_ref()
            .is_some_and(|r| r.root == root && r.path == *path)
    }
}

impl RecoveryController {
    pub(crate) fn backing_up(&self, document: DocumentId) -> bool {
        self.backup
            .request
            .as_ref()
            .is_some_and(|r| r.document == document)
    }

    /// True if ready now; false if the worker is awaiting completion.
    pub(crate) fn preserve_before_reload(
        &mut self,
        workspace: &WorkspaceSession,
        document: DocumentId,
        disk: Option<RecoveryBase>,
    ) -> Result<bool, String> {
        if self.backup.request.is_some() {
            return Err(crate::i18n::tr("recovery.busy"));
        }
        let Some(doc) = workspace.document(document) else {
            return Err(crate::i18n::tr("recovery.changed"));
        };
        let snapshot = RecoverySnapshot::capture(workspace, document, updated_at_ms())
            .map_err(|e| e.to_string())?
            .ok_or_else(|| crate::i18n::tr("recovery.changed"))?;
        let (root, path) = snapshot.identity();
        let (store, slot) = self
            .slot_for(root, path)
            .ok_or_else(|| crate::i18n::tr("recovery.unavailable"))?;
        let request = Reload {
            document,
            revision: doc.revision(),
            root: root.to_owned(),
            path: path.clone(),
            disk,
        };
        let backup = self.worker.backup(store, slot, snapshot);
        if self.async_io {
            self.backup
                .worker
                .start("pica-keep-before-reload", backup)
                .map_err(|err| err.to_string())?;
            self.backup.request = Some(request);
            self.pending.remove(&document);
            Ok(false)
        } else {
            let entry = backup()?;
            self.pending.remove(&document);
            self.protect_backup(entry);
            Ok(true)
        }
    }

    fn protect_backup(&mut self, entry: RecoveryEntry) {
        let Some(index) = self.startup_report.as_mut() else {
            return;
        };
        self.live_slots
            .remove(&(entry.workspace.clone(), entry.path.clone()));
        index.drafts.push(entry);
    }

    pub(crate) fn poll_backup(&mut self) -> Option<(Reload, Result<(), String>)> {
        let result = self.backup.worker.poll()?;
        let request = self.backup.request.take()?;
        match result {
            Ok(entry) => {
                self.protect_backup(entry);
                Some((request, Ok(())))
            }
            Err(err) => {
                self.schedule(request.document, Instant::now());
                Some((request, Err(err)))
            }
        }
    }
}
