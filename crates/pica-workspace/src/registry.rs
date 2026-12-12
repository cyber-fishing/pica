//! The single-instance document registry (docs §2.1).
//!
//! A file is identified by its canonical real path and, on unix, by its
//! `(dev, ino)` pair, so symlinks, hard links and differently spelled paths all
//! reach the same [`DocumentSession`].

use std::collections::{BTreeMap, HashMap};
use std::fs::Metadata;
use std::path::{Path, PathBuf};

use pica_editor::DocumentSession;

use crate::disk::Fingerprint;
use crate::path::WorkspacePath;

/// Opaque handle to an open document.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DocumentId(u64);

/// Device and inode of a file, where the platform has them.
pub(crate) type FileId = (u64, u64);

/// Returns the device and inode of `metadata` on unix, `None` elsewhere.
#[cfg(unix)]
pub(crate) fn file_id(metadata: &Metadata) -> Option<FileId> {
    use std::os::unix::fs::MetadataExt;
    Some((metadata.dev(), metadata.ino()))
}

/// Returns the device and inode of `metadata` on unix, `None` elsewhere.
#[cfg(not(unix))]
pub(crate) fn file_id(_metadata: &Metadata) -> Option<FileId> {
    None
}

/// One open document and the identity it is registered under.
pub(crate) struct OpenDocument {
    /// The path the document is addressed by.
    pub(crate) path: WorkspacePath,
    /// Canonical real path of the file; where saves are written.
    pub(crate) canonical: PathBuf,
    /// Device and inode, where available.
    pub(crate) file_id: Option<FileId>,
    /// The shared editing session.
    pub(crate) session: DocumentSession,
    /// What the file held when the document last matched it.
    pub(crate) fingerprint: Fingerprint,
    /// Whether a [`crate::SavePlan`] of this document has been handed out and
    /// not yet finished or cancelled. Other writers of the file refuse while
    /// it is set.
    pub(crate) saving: bool,
    /// The latest explicit request made while a background write is pending.
    pub(crate) queued_save: Option<Box<crate::SavePlan>>,
}

/// Open documents indexed by identity.
#[derive(Default)]
pub(crate) struct Registry {
    next: u64,
    documents: BTreeMap<DocumentId, OpenDocument>,
    by_canonical: HashMap<PathBuf, DocumentId>,
    by_file_id: HashMap<FileId, DocumentId>,
}

impl Registry {
    /// Finds the document registered for this file identity.
    ///
    /// A file-identity hit only counts if the document's current canonical path
    /// still has that identity on disk (an atomic save or an outside change
    /// gives the file a new inode); otherwise the canonical-path key decides.
    pub(crate) fn lookup(&self, canonical: &Path, file_id: Option<FileId>) -> Option<DocumentId> {
        let by_identity = file_id
            .and_then(|identity| self.by_file_id.get(&identity).map(|id| (identity, *id)))
            .filter(|(identity, id)| {
                self.documents.get(id).is_some_and(|document| {
                    std::fs::metadata(&document.canonical)
                        .ok()
                        .and_then(|meta| self::file_id(&meta))
                        == Some(*identity)
                })
            })
            .map(|(_, id)| id);
        by_identity.or_else(|| self.by_canonical.get(canonical).copied())
    }

    /// Records the file identity a document's file has now, after a save
    /// replaced it with a new inode.
    pub(crate) fn refresh_file_id(&mut self, id: DocumentId, file_id: Option<FileId>) {
        let Some(document) = self.documents.get_mut(&id) else {
            return;
        };
        if let Some(old) = document.file_id
            && self.by_file_id.get(&old) == Some(&id)
        {
            self.by_file_id.remove(&old);
        }
        document.file_id = file_id;
        if let Some(new) = file_id {
            self.by_file_id.insert(new, id);
        }
    }

    /// Registers a new document and returns its id.
    pub(crate) fn insert(&mut self, document: OpenDocument) -> DocumentId {
        let id = DocumentId(self.next);
        self.next = self.next.saturating_add(1);
        self.by_canonical.insert(document.canonical.clone(), id);
        if let Some(file_id) = document.file_id {
            self.by_file_id.insert(file_id, id);
        }
        self.documents.insert(id, document);
        id
    }

    /// Rebinds an existing session after a successful Save As, preserving its
    /// `DocumentId`, panes, selections and undo history.
    pub(crate) fn retarget(
        &mut self,
        id: DocumentId,
        path: WorkspacePath,
        canonical: PathBuf,
        file_id: Option<FileId>,
        fingerprint: Fingerprint,
    ) -> bool {
        let Some((old_canonical, old_file_id)) = self
            .documents
            .get(&id)
            .map(|document| (document.canonical.clone(), document.file_id))
        else {
            return false;
        };
        if self.by_canonical.get(&old_canonical) == Some(&id) {
            self.by_canonical.remove(&old_canonical);
        }
        if let Some(old) = old_file_id
            && self.by_file_id.get(&old) == Some(&id)
        {
            self.by_file_id.remove(&old);
        }
        let Some(document) = self.documents.get_mut(&id) else {
            return false;
        };
        document.path = path;
        document.canonical = canonical.clone();
        document.file_id = file_id;
        document.fingerprint = fingerprint;
        document.session.mark_saved();
        self.by_canonical.insert(canonical, id);
        if let Some(file_id) = file_id {
            self.by_file_id.insert(file_id, id);
        }
        true
    }

    /// Removes a document and its index entries.
    pub(crate) fn remove(&mut self, id: DocumentId) -> Option<OpenDocument> {
        let document = self.documents.remove(&id)?;
        if self.by_canonical.get(&document.canonical) == Some(&id) {
            self.by_canonical.remove(&document.canonical);
        }
        if let Some(file_id) = document.file_id
            && self.by_file_id.get(&file_id) == Some(&id)
        {
            self.by_file_id.remove(&file_id);
        }
        Some(document)
    }

    /// Returns a document.
    pub(crate) fn get(&self, id: DocumentId) -> Option<&OpenDocument> {
        self.documents.get(&id)
    }

    /// Returns a document mutably. Its identity fields must not be edited
    /// through this; use [`Registry::relocate`].
    pub(crate) fn get_mut(&mut self, id: DocumentId) -> Option<&mut OpenDocument> {
        self.documents.get_mut(&id)
    }

    /// Iterates over all documents in id order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (DocumentId, &OpenDocument)> + '_ {
        self.documents.iter().map(|(id, document)| (*id, document))
    }

    /// Ids of all open documents.
    pub(crate) fn ids(&self) -> Vec<DocumentId> {
        self.documents.keys().copied().collect()
    }

    /// Updates the addressed path and canonical path of a document after its
    /// file moved. The file identity (inode) is unchanged by a rename.
    pub(crate) fn relocate(
        &mut self,
        id: DocumentId,
        path: Option<WorkspacePath>,
        canonical: Option<PathBuf>,
    ) {
        let Some(document) = self.documents.get_mut(&id) else {
            return;
        };
        if let Some(path) = path {
            document.path = path;
        }
        if let Some(canonical) = canonical {
            self.by_canonical.remove(&document.canonical);
            document.canonical = canonical.clone();
            self.by_canonical.insert(canonical, id);
        }
    }
}
