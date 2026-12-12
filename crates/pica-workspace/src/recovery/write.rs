//! One immutable revision per draft. Serialize chunks through a bounded
//! writer directly into the private temporary file, keeping the wire format
//! identical to an owned RecoveryDraft.

use serde::Serializer;
use std::io::{BufWriter, Write};

use super::*;

struct SnapshotBody(Rope);

impl Serialize for SnapshotBody {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // serde_json escapes fmt::Display fragments as a single JSON string.
        serializer.collect_str(&self.0)
    }
}

/// An immutable, cheap copy-on-write text snapshot for background recovery I/O.
pub struct RecoverySnapshot(RecoveryDraft<SnapshotBody>);

impl RecoverySnapshot {
    /// Capture the current dirty revision without copying the document body.
    ///
    /// # Errors
    ///
    /// Returns an unknown document error if the tab has already been closed.
    pub fn capture(
        session: &WorkspaceSession,
        id: DocumentId,
        updated_at_ms: u64,
    ) -> Result<Option<Self>, WorkspaceError> {
        RecoveryDraft::capture_with(session, id, updated_at_ms, |text| {
            SnapshotBody(text.clone())
        })
        .map(|draft| draft.map(Self))
    }

    /// Workspace root and document path used for coalescing queued writes.
    #[must_use]
    pub fn identity(&self) -> (&Path, &WorkspacePath) {
        (&self.0.workspace, &self.0.path)
    }
}

impl RecoveryStore {
    /// Save a captured revision while retaining the same size limit, schema,
    /// private permissions and atomic replacement as an owned draft.
    ///
    /// # Errors
    ///
    /// Returns validation, bounds or I/O errors without replacing a previous draft.
    pub fn save_snapshot(&self, snapshot: &RecoverySnapshot) -> Result<PathBuf, RecoveryError> {
        self.write_snapshot(snapshot, None)
    }

    /// Make a manual safety copy available for review without rereading the
    /// whole body. The signature is taken from the exact serialized bytes.
    ///
    /// # Errors
    ///
    /// As [Self::save_snapshot].
    pub fn save_indexed_snapshot(
        &self,
        snapshot: &RecoverySnapshot,
    ) -> Result<RecoveryEntry, RecoveryError> {
        let mut signature = fnv64(&[]);
        self.write_snapshot(snapshot, Some(&mut signature))?;
        Ok(RecoveryEntry {
            workspace: snapshot.0.workspace.clone(),
            path: snapshot.0.path.clone(),
            updated_at_ms: snapshot.0.updated_at_ms,
            bytes: snapshot.0.content.0.len(),
            slot: self.slot,
            signature,
        })
    }

    fn write_snapshot(
        &self,
        snapshot: &RecoverySnapshot,
        signature: Option<&mut u64>,
    ) -> Result<PathBuf, RecoveryError> {
        let text = &snapshot.0.content.0;
        let starts_with_bom = text
            .chunks()
            .next()
            .is_some_and(|part| part.starts_with('\u{feff}'));
        self.save_content(&snapshot.0, text.len(), starts_with_bom, signature)
    }

    pub(super) fn save_content<T: Serialize>(
        &self,
        draft: &RecoveryDraft<T>,
        len: usize,
        starts_with_bom: bool,
        signature: Option<&mut u64>,
    ) -> Result<PathBuf, RecoveryError> {
        validate_metadata(draft, starts_with_bom)?;
        if len > self.max_draft_bytes {
            return Err(RecoveryError::TooLarge {
                limit: self.max_draft_bytes,
            });
        }
        prepare_private_directory(&self.root)?;
        let path = self.path_for(&draft.workspace, &draft.path);
        if !path.exists() && self.is_full()? {
            return Err(RecoveryError::TooMany {
                limit: self.max_drafts,
            });
        }
        write_private_atomic(&path, draft, self.max_draft_bytes, signature)?;
        Ok(path)
    }
}

struct Bounded<'a, W> {
    signature: Option<&'a mut u64>,
    inner: W,
    remaining: usize,
    exceeded: bool,
}

impl<W: Write> Write for Bounded<'_, W> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > self.remaining {
            self.exceeded = true;
            return Err(std::io::Error::other("encoded draft too large"));
        }
        let written = self.inner.write(bytes)?;
        if let Some(hash) = self.signature.as_deref_mut() {
            *hash = fnv64_with(*hash, &bytes[..written]);
        }
        self.remaining -= written;
        Ok(written)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

fn write_private_atomic(
    path: &Path,
    draft: &impl Serialize,
    limit: usize,
    signature: Option<&mut u64>,
) -> Result<(), RecoveryError> {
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
    let io = |source| RecoveryError::Io {
        path: path.to_owned(),
        source,
    };
    {
        let sink = Bounded {
            signature,
            inner: temp.as_file_mut(),
            remaining: limit,
            exceeded: false,
        };
        // Check the encoded limit once per buffer, not once for every JSON
        // escape, quote and short string fragment.
        let mut writer = BufWriter::with_capacity(64 * 1024, sink);
        if let Err(error) = serde_json::to_writer(&mut writer, draft)
            .and_then(|()| writer.flush().map_err(serde_json::Error::io))
        {
            return Err(if writer.get_ref().exceeded {
                RecoveryError::TooLarge { limit }
            } else if error.is_io() {
                io(error.into())
            } else {
                RecoveryError::Corrupt(error.to_string())
            });
        }
    }
    temp.as_file()
        .sync_all()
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
