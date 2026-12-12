//! Startup discovery retains no draft bodies. If a previous session's draft
//! is awaiting a decision, a later edit can use a separate bounded slot for
//! the same path without replacing the draft the user has been offered.

use super::*;

/// Metadata and storage identity of one validated recovery draft.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryEntry {
    /// Workspace to which the draft belongs.
    pub workspace: PathBuf,
    /// Workspace-relative document path.
    pub path: WorkspacePath,
    /// Capture time in milliseconds since the Unix epoch.
    pub updated_at_ms: u64,
    /// Exact UTF-8 size of the unescaped draft text.
    pub bytes: usize,
    /// Independent save location for simultaneous unsaved versions.
    pub slot: u32,
    pub(super) signature: u64,
}

/// A bounded-memory alternative to loading all draft bodies at startup.
#[derive(Default, Debug)]
pub struct RecoveryIndex {
    /// Entries ordered by capture time, oldest first.
    pub drafts: Vec<RecoveryEntry>,
    /// Invalid files, left untouched.
    pub warnings: Vec<RecoveryWarning>,
}

impl RecoveryStore {
    /// Use a separate slot for ongoing edits while an older version awaits
    /// review. Slot zero uses the original file name. All slots share the
    /// same directory-wide count and size limits.
    #[must_use]
    pub fn in_slot(&self, slot: u32) -> Self {
        Self {
            slot,
            ..self.clone()
        }
    }

    /// Select a slot from the startup index without filesystem access. Even
    /// unreadable, corrupt or newer-schema files must retain their names.
    #[must_use]
    pub fn available_slot(
        &self,
        report: &RecoveryIndex,
        root: &Path,
        path: &WorkspacePath,
    ) -> Option<u32> {
        (0..=u32::try_from(self.max_drafts).unwrap_or(u32::MAX)).find(|&slot| {
            if report
                .drafts
                .iter()
                .any(|e| e.slot == slot && e.workspace == root && e.path == *path)
            {
                return false;
            }
            if report.warnings.is_empty() {
                return true;
            }
            let candidate = self.in_slot(slot).path_for(root, path);
            !report.warnings.iter().any(|w| w.path == candidate)
        })
    }

    /// Validate one file at a time, retaining only the information needed to
    /// list, reopen and distinguish recoverable versions.
    ///
    /// # Errors
    ///
    /// Returns a recovery directory error if discovery is unavailable.
    pub fn scan_index(&self) -> Result<RecoveryIndex, RecoveryError> {
        let mut drafts = Vec::new();
        let warnings = self.scan_each(&crate::ScanCancel::new(), |draft, slot, bytes| {
            drafts.push(RecoveryEntry {
                workspace: draft.workspace,
                path: draft.path,
                updated_at_ms: draft.updated_at_ms,
                bytes: draft.content.len(),
                slot,
                signature: fnv64(bytes),
            });
        })?;
        drafts.sort_by(|a, b| {
            (a.updated_at_ms, &a.path, a.slot).cmp(&(b.updated_at_ms, &b.path, b.slot))
        });
        Ok(RecoveryIndex { drafts, warnings })
    }

    /// Load only the exact draft seen at startup.
    ///
    /// # Errors
    ///
    /// Returns an error if the file disappeared or changed in the meantime.
    pub fn load_entry(&self, entry: &RecoveryEntry) -> Result<RecoveryDraft, RecoveryError> {
        let path = self
            .in_slot(entry.slot)
            .path_for(&entry.workspace, &entry.path);
        let bytes = read_bounded(&path, self.max_draft_bytes)?;
        if fnv64(&bytes) != entry.signature {
            return Err(RecoveryError::BaseChanged);
        }
        let draft: RecoveryDraft =
            serde_json::from_slice(&bytes).map_err(|e| RecoveryError::Corrupt(e.to_string()))?;
        validate(&draft)?;
        if draft.workspace != entry.workspace || draft.path != entry.path {
            return Err(RecoveryError::WorkspaceMismatch);
        }
        Ok(draft)
    }

    pub(super) fn scan_each(
        &self,
        cancel: &crate::ScanCancel,
        mut visit: impl FnMut(RecoveryDraft, u32, &[u8]),
    ) -> Result<Vec<RecoveryWarning>, RecoveryError> {
        if cancel.is_cancelled() {
            return Err(WorkspaceError::Cancelled.into());
        }
        prepare_private_directory(&self.root)?;
        let mut warnings = Vec::new();
        let entries = std::fs::read_dir(&self.root).map_err(|source| RecoveryError::Io {
            path: self.root.clone(),
            source,
        })?;
        for entry in entries {
            if cancel.is_cancelled() {
                return Err(WorkspaceError::Cancelled.into());
            }
            let entry = entry.map_err(|source| RecoveryError::Io {
                path: self.root.clone(),
                source,
            })?;
            let path = entry.path();
            if !is_draft_file(&path) {
                continue;
            }
            let read = || {
                let bytes = read_bounded(&path, self.max_draft_bytes)?;
                let draft: RecoveryDraft = serde_json::from_slice(&bytes)
                    .map_err(|e| RecoveryError::Corrupt(e.to_string()))?;
                validate(&draft)?;
                let slot = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .and_then(|s| s.split_once('.'))
                    .and_then(|(_, n)| n.parse().ok())
                    .unwrap_or(0);
                if self.in_slot(slot).path_for(&draft.workspace, &draft.path) != path {
                    return Err(RecoveryError::Corrupt(
                        "draft identity does not match its file name".to_owned(),
                    ));
                }
                Ok((draft, slot, bytes))
            };
            match read() {
                Ok((draft, slot, bytes)) => visit(draft, slot, &bytes),
                Err(error) => warnings.push(RecoveryWarning {
                    path,
                    reason: error.to_string(),
                }),
            }
        }
        Ok(warnings)
    }
}
