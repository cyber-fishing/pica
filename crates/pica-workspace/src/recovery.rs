//! Versioned local crash drafts. Drafts are recovery input, never a second
//! runtime source of truth, and restoring one never writes the document file.

use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use pica_buffer::{BufferOffset, Revision, TextEdit, TextSource, Timestamp, Transaction};
use serde::{Deserialize, Serialize};

use crate::{DocumentId, WorkspaceError, WorkspacePath, WorkspaceSession};

/// The current recovery file schema.
pub const RECOVERY_VERSION: u32 = 1;
const DEFAULT_MAX_DRAFTS: usize = 64;
const DEFAULT_MAX_DRAFT_BYTES: usize = 16 << 20;

/// Content and metadata of the disk version on which a draft was based.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecoveryBase {
    /// Byte length, including a UTF-8 BOM when present.
    pub len: u64,
    /// Stable content checksum. It detects changes; it is not a security MAC.
    pub checksum: u64,
    /// Modification time in milliseconds since the Unix epoch, when available.
    pub modified_ms: Option<u64>,
}

impl RecoveryBase {
    /// Fingerprints exact file bytes and optional metadata.
    #[must_use]
    pub fn of(bytes: &[u8], metadata: Option<&std::fs::Metadata>) -> Self {
        Self {
            len: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
            checksum: fnv64(bytes),
            modified_ms: metadata
                .and_then(|metadata| metadata.modified().ok())
                .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
                .and_then(|duration| u64::try_from(duration.as_millis()).ok()),
        }
    }

    /// Compare a regular file without holding a second copy of its contents.
    /// Checking the byte count as well catches truncation or growth during I/O.
    pub(crate) fn matches_reader(self, mut reader: impl Read) -> std::io::Result<bool> {
        let mut buffer = [0u8; 32 * 1024];
        let mut hash = fnv64(&[]);
        let mut remaining = self.len;
        loop {
            let count = match reader.read(&mut buffer) {
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                result => result?,
            };
            if count == 0 {
                return Ok(remaining == 0 && hash == self.checksum);
            }
            let Some(left) = remaining.checked_sub(count as u64) else {
                return Ok(false);
            };
            remaining = left;
            hash = fnv64_with(hash, &buffer[..count]);
        }
    }

    /// Whether exact bytes still have the content this draft started from.
    #[must_use]
    pub fn same_content(self, bytes: &[u8]) -> bool {
        self.len == bytes.len() as u64 && self.checksum == fnv64(bytes)
    }
}

/// One recoverable dirty document, encoded as exact UTF-8 Rope text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecoveryDraft {
    /// Recovery schema version.
    pub version: u32,
    /// Canonical workspace root when the draft was captured.
    pub workspace: PathBuf,
    /// Workspace-relative document path.
    #[serde(with = "workspace_path_serde")]
    pub path: WorkspacePath,
    /// The disk state the editing session started from.
    pub base: RecoveryBase,
    /// Whether the document had a UTF-8 BOM (the Rope body excludes it).
    pub has_bom: bool,
    /// Revision at capture, for diagnostics and user-visible metadata only.
    pub revision: Revision,
    /// Saved revision at capture; dirty state is recomputed after restoration.
    pub saved_revision: Revision,
    /// Capture time in milliseconds since the Unix epoch.
    pub updated_at_ms: u64,
    /// Exact Rope body, including CRLF, CJK, emoji and all Markdown bytes.
    pub content: String,
}

impl RecoveryDraft {
    /// Check the content that was decoded into this particular document.
    /// A stale recovery action cannot replace a different note, local edits,
    /// or the content of a newer disk revision.
    #[must_use]
    pub fn matches_clean_document(&self, session: &WorkspaceSession, id: DocumentId) -> bool {
        let Some(open) = session.registry.get(id) else {
            return false;
        };
        let loaded = open.fingerprint.recovery_base();
        self.workspace == session.root()
            && self.path == open.path
            && !open.session.is_dirty()
            && open.session.metadata().has_bom == self.has_bom
            && loaded.len == self.base.len
            && loaded.checksum == self.base.checksum
    }

    /// Captures a dirty open document without changing it. Clean documents
    /// return `Ok(None)` and need no draft.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::UnknownDocument`] for a closed id.
    pub fn capture(
        session: &WorkspaceSession,
        id: DocumentId,
        updated_at_ms: u64,
    ) -> Result<Option<Self>, WorkspaceError> {
        let open = session
            .registry
            .get(id)
            .ok_or(WorkspaceError::UnknownDocument(id))?;
        if !open.session.is_dirty() {
            return Ok(None);
        }
        let text = open.session.text();
        Ok(Some(Self {
            version: RECOVERY_VERSION,
            workspace: session.root().to_path_buf(),
            path: open.path.clone(),
            base: open.fingerprint.recovery_base(),
            has_bom: open.session.metadata().has_bom,
            revision: open.session.revision(),
            saved_revision: open.session.saved_revision(),
            updated_at_ms,
            content: text.slice(BufferOffset::ZERO..text.end()).into_owned(),
        }))
    }
}

/// A corrupt or unsupported recovery file retained for diagnosis.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryWarning {
    /// The unreadable draft file.
    pub path: PathBuf,
    /// Why it was not loaded.
    pub reason: String,
}

/// The non-destructive startup scan.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecoveryReport {
    /// Valid drafts, oldest first.
    pub drafts: Vec<RecoveryDraft>,
    /// Files left in place but not offered as valid recovery data.
    pub warnings: Vec<RecoveryWarning>,
}

/// Recovery persistence and restoration failures.
#[derive(Debug, thiserror::Error)]
pub enum RecoveryError {
    /// An I/O error on a recovery path.
    #[error("recovery i/o error on {}: {source}", path.display())]
    Io {
        /// The affected path.
        path: PathBuf,
        /// The operating-system failure.
        source: std::io::Error,
    },
    /// The draft uses a newer or otherwise unsupported schema.
    #[error("unsupported recovery version {0}")]
    UnsupportedVersion(u32),
    /// The draft is malformed or has invalid path/content metadata.
    #[error("invalid recovery draft: {0}")]
    Corrupt(String),
    /// The encoded draft exceeds the configured allocation/write limit.
    #[error("recovery draft exceeds the {limit}-byte limit")]
    TooLarge {
        /// The configured limit.
        limit: usize,
    },
    /// The bounded store already contains too many distinct drafts.
    #[error("recovery store already contains {limit} drafts")]
    TooMany {
        /// The configured draft count.
        limit: usize,
    },
    /// The draft belongs to another workspace.
    #[error("recovery draft belongs to another workspace")]
    WorkspaceMismatch,
    /// The document changed on disk after the draft was captured.
    #[error("the disk version changed after this recovery draft was captured")]
    BaseChanged,
    /// The open editor already has unsaved changes that recovery must not replace.
    #[error("the open document already has unsaved changes")]
    DirtyDocument,
    /// A workspace operation rejected restoration.
    #[error(transparent)]
    Workspace(#[from] WorkspaceError),
    /// The transaction could not be committed.
    #[error("cannot restore recovery draft: {0}")]
    Transaction(String),
}

/// A bounded, private directory of atomically replaced recovery drafts.
#[derive(Clone, Debug)]
pub struct RecoveryStore {
    root: PathBuf,
    max_drafts: usize,
    max_draft_bytes: usize,
}

impl RecoveryStore {
    /// A store in `root` with conservative defaults (64 drafts, 16 MiB each).
    #[must_use]
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            max_drafts: DEFAULT_MAX_DRAFTS,
            max_draft_bytes: DEFAULT_MAX_DRAFT_BYTES,
        }
    }

    /// Sets explicit bounds. A zero count or byte limit disables new writes.
    #[must_use]
    pub const fn with_limits(mut self, max_drafts: usize, max_draft_bytes: usize) -> Self {
        self.max_drafts = max_drafts;
        self.max_draft_bytes = max_draft_bytes;
        self
    }

    /// Atomically saves or replaces the draft for its workspace/path identity.
    ///
    /// # Errors
    ///
    /// Returns validation, bounds, or I/O errors. An existing valid draft is
    /// untouched when writing the replacement fails.
    pub fn save(&self, draft: &RecoveryDraft) -> Result<PathBuf, RecoveryError> {
        validate(draft)?;
        prepare_private_directory(&self.root)?;
        if draft.content.len() > self.max_draft_bytes {
            return Err(RecoveryError::TooLarge {
                limit: self.max_draft_bytes,
            });
        }
        let path = self.path_for(&draft.workspace, &draft.path);
        if !path.exists() && self.is_full()? {
            return Err(RecoveryError::TooMany {
                limit: self.max_drafts,
            });
        }
        let bytes =
            serde_json::to_vec(draft).map_err(|error| RecoveryError::Corrupt(error.to_string()))?;
        if bytes.len() > self.max_draft_bytes {
            return Err(RecoveryError::TooLarge {
                limit: self.max_draft_bytes,
            });
        }
        write_private_atomic(&path, &bytes)?;
        Ok(path)
    }

    /// Whether the store already holds `max_drafts` draft files. Only names are
    /// listed and counting stops at the limit, so a save reads no draft bodies.
    /// Corrupt drafts count: they are kept for diagnosis, not silently dropped.
    fn is_full(&self) -> Result<bool, RecoveryError> {
        let entries = std::fs::read_dir(&self.root).map_err(|source| RecoveryError::Io {
            path: self.root.clone(),
            source,
        })?;
        let mut count = 0_usize;
        for entry in entries {
            let entry = entry.map_err(|source| RecoveryError::Io {
                path: self.root.clone(),
                source,
            })?;
            if is_draft_file(&entry.path()) {
                count += 1;
                if count >= self.max_drafts {
                    return Ok(true);
                }
            }
        }
        Ok(self.max_drafts == 0)
    }

    /// Loads one exact draft by identity.
    ///
    /// # Errors
    ///
    /// Returns an error for missing, corrupt, or unsupported drafts.
    pub fn load(
        &self,
        workspace: &Path,
        path: &WorkspacePath,
    ) -> Result<RecoveryDraft, RecoveryError> {
        let file = self.path_for(workspace, path);
        let bytes = read_bounded(&file, self.max_draft_bytes)?;
        let draft: RecoveryDraft = serde_json::from_slice(&bytes)
            .map_err(|error| RecoveryError::Corrupt(error.to_string()))?;
        validate(&draft)?;
        if draft.workspace != workspace || draft.path != *path {
            return Err(RecoveryError::Corrupt(
                "draft identity does not match its file name".to_owned(),
            ));
        }
        Ok(draft)
    }

    /// Scans valid drafts and non-destructively reports invalid files.
    ///
    /// # Errors
    ///
    /// Returns directory creation/read failures. Individual bad drafts become
    /// [`RecoveryWarning`] entries and are never deleted automatically.
    pub fn scan(&self) -> Result<RecoveryReport, RecoveryError> {
        self.scan_cancellable(&crate::ScanCancel::new())
    }

    /// Scans complete drafts, stopping between files on cancellation.
    ///
    /// # Errors
    ///
    /// Returns the recovery directory or cancellation error.
    pub fn scan_cancellable(
        &self,
        cancel: &crate::ScanCancel,
    ) -> Result<RecoveryReport, RecoveryError> {
        if cancel.is_cancelled() {
            return Err(WorkspaceError::Cancelled.into());
        }
        prepare_private_directory(&self.root)?;
        let mut report = RecoveryReport::default();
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
            match read_bounded(&path, self.max_draft_bytes)
                .and_then(|bytes| {
                    serde_json::from_slice::<RecoveryDraft>(&bytes)
                        .map_err(|error| RecoveryError::Corrupt(error.to_string()))
                })
                .and_then(|draft| {
                    validate(&draft)?;
                    if self.path_for(&draft.workspace, &draft.path) != path {
                        return Err(RecoveryError::Corrupt(
                            "draft identity does not match its file name".to_owned(),
                        ));
                    }
                    Ok(draft)
                }) {
                Ok(draft) => report.drafts.push(draft),
                Err(error) => report.warnings.push(RecoveryWarning {
                    path,
                    reason: error.to_string(),
                }),
            }
        }
        report
            .drafts
            .sort_by_key(|draft| (draft.updated_at_ms, draft.path.as_str().to_owned()));
        Ok(report)
    }

    /// Removes the draft after a successful save or explicit user discard.
    /// Missing drafts are already clean.
    ///
    /// # Errors
    ///
    /// Returns an I/O error when the file exists but cannot be removed.
    pub fn discard(&self, workspace: &Path, path: &WorkspacePath) -> Result<(), RecoveryError> {
        let file = self.path_for(workspace, path);
        match std::fs::remove_file(&file) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(source) => Err(RecoveryError::Io { path: file, source }),
        }
    }

    /// Restores a draft into the shared in-memory session as one dirty undoable
    /// transaction. It refuses a changed disk base or an already-dirty open
    /// document, and never saves or deletes anything automatically.
    ///
    /// # Errors
    ///
    /// Returns [`RecoveryError::BaseChanged`], [`RecoveryError::DirtyDocument`],
    /// sandbox/workspace errors, or a transaction failure.
    pub fn restore(
        &self,
        session: &mut WorkspaceSession,
        draft: &RecoveryDraft,
    ) -> Result<DocumentId, RecoveryError> {
        validate(draft)?;
        if draft.workspace != session.root() {
            return Err(RecoveryError::WorkspaceMismatch);
        }
        if session
            .find_open(&draft.path)
            .and_then(|id| session.document(id))
            .is_some_and(|document| document.is_dirty())
        {
            return Err(RecoveryError::DirtyDocument);
        }
        let real = session.checked_real(&draft.path)?;
        let io = |source| RecoveryError::Io {
            path: real.clone(),
            source,
        };
        let on_disk = std::fs::metadata(&real).map_err(io)?.len();
        if on_disk != draft.base.len {
            return Err(RecoveryError::BaseChanged);
        }
        let mut bytes = Vec::new();
        std::fs::File::open(&real)
            .and_then(|file| {
                file.take(draft.base.len.saturating_add(1))
                    .read_to_end(&mut bytes)
            })
            .map_err(io)?;
        if !draft.base.same_content(&bytes) {
            return Err(RecoveryError::BaseChanged);
        }
        let id = session.open_document(&draft.path)?;
        let document = session
            .document_mut(id)
            .ok_or(WorkspaceError::UnknownDocument(id))?;
        if document.metadata().has_bom != draft.has_bom {
            return Err(RecoveryError::BaseChanged);
        }
        if document
            .text()
            .slice(BufferOffset::ZERO..document.text().end())
            .into_owned()
            == draft.content
        {
            return Ok(id);
        }
        let edit = TextEdit::replace(
            BufferOffset::ZERO..document.text().end(),
            draft.content.clone(),
        );
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| {
                u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
            });
        document
            .commit(
                None,
                &Transaction::new(vec![edit]),
                None,
                Timestamp::from_millis(now),
            )
            .map_err(|error| RecoveryError::Transaction(error.to_string()))?;
        Ok(id)
    }

    fn path_for(&self, workspace: &Path, path: &WorkspacePath) -> PathBuf {
        let first = fnv64_with(0xcbf29ce484222325, workspace.to_string_lossy().as_bytes());
        let first = fnv64_with(first, &[0]);
        let first = fnv64_with(first, path.as_str().as_bytes());
        let second = fnv64_with(0x84222325cbf29ce4, path.as_str().as_bytes());
        let second = fnv64_with(second, &[0]);
        let second = fnv64_with(second, workspace.to_string_lossy().as_bytes());
        self.root.join(format!("{first:016x}{second:016x}.json"))
    }
}

fn is_draft_file(path: &Path) -> bool {
    path.extension().and_then(|extension| extension.to_str()) == Some("json")
}

/// Reads a draft file of at most `limit` bytes. The size is checked from
/// metadata first and the read itself is capped, so a huge or growing file is
/// never loaded whole.
fn read_bounded(path: &Path, limit: usize) -> Result<Vec<u8>, RecoveryError> {
    let io = |source| RecoveryError::Io {
        path: path.to_path_buf(),
        source,
    };
    let too_large = || RecoveryError::TooLarge { limit };
    let wide_limit = u64::try_from(limit).unwrap_or(u64::MAX);
    let file = std::fs::File::open(path).map_err(io)?;
    if file.metadata().map_err(io)?.len() > wide_limit {
        return Err(too_large());
    }
    let mut bytes = Vec::new();
    file.take(wide_limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(io)?;
    if bytes.len() > limit {
        return Err(too_large());
    }
    Ok(bytes)
}

fn validate(draft: &RecoveryDraft) -> Result<(), RecoveryError> {
    if draft.version != RECOVERY_VERSION {
        return Err(RecoveryError::UnsupportedVersion(draft.version));
    }
    if !draft.workspace.is_absolute() || draft.path.as_str().is_empty() {
        return Err(RecoveryError::Corrupt(
            "workspace must be absolute and path nonempty".to_owned(),
        ));
    }
    let path = Path::new(draft.path.as_str());
    if path.is_absolute()
        || path
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(RecoveryError::Corrupt(
            "document path must contain only normal relative components".to_owned(),
        ));
    }
    if draft.has_bom && draft.content.starts_with('\u{feff}') {
        return Err(RecoveryError::Corrupt(
            "the Rope body must not duplicate its BOM".to_owned(),
        ));
    }
    Ok(())
}

fn prepare_private_directory(root: &Path) -> Result<(), RecoveryError> {
    if std::fs::symlink_metadata(root).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
        return Err(RecoveryError::Corrupt(
            "recovery directory must not be a symlink".to_owned(),
        ));
    }
    std::fs::create_dir_all(root).map_err(|source| RecoveryError::Io {
        path: root.to_path_buf(),
        source,
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700)).map_err(
            |source| RecoveryError::Io {
                path: root.to_path_buf(),
                source,
            },
        )?;
    }
    Ok(())
}

fn write_private_atomic(path: &Path, bytes: &[u8]) -> Result<(), RecoveryError> {
    let directory = path.parent().ok_or_else(|| {
        RecoveryError::Corrupt("recovery file has no parent directory".to_owned())
    })?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".draft-").suffix(".tmp");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o600));
    }
    let mut temp = builder
        .tempfile_in(directory)
        .map_err(|source| RecoveryError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    temp.write_all(bytes)
        .and_then(|()| temp.as_file().sync_all())
        .map_err(|source| RecoveryError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    temp.persist(path).map_err(|error| RecoveryError::Io {
        path: path.to_path_buf(),
        source: error.error,
    })?;
    crate::atomic::sync_directory(directory);
    Ok(())
}

fn fnv64(bytes: &[u8]) -> u64 {
    fnv64_with(0xcbf29ce484222325, bytes)
}

fn fnv64_with(mut hash: u64, bytes: &[u8]) -> u64 {
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

mod workspace_path_serde {
    use serde::{Deserialize, Deserializer, Serializer};

    use super::{Component, Path, WorkspacePath};

    pub(super) fn serialize<S>(path: &WorkspacePath, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(path.as_str())
    }

    pub(super) fn deserialize<'de, D>(deserializer: D) -> Result<WorkspacePath, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        let path = Path::new(&value);
        if value.is_empty()
            || path.is_absolute()
            || path
                .components()
                .any(|component| !matches!(component, Component::Normal(_)))
        {
            return Err(serde::de::Error::custom(
                "workspace path must contain only normal relative components",
            ));
        }
        Ok(WorkspacePath::from_normalized(value))
    }
}
