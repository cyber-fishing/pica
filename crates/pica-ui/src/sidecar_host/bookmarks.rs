//! Per-line reading bookmark persistence methods on [`SidecarHost`].

use pica_workspace::{BookmarkRecord, SidecarError};

use super::{SidecarDocRef, SidecarHost};

impl SidecarHost {
    /// Persists a line bookmark for `target` in `.pica-meta` without mutating `.md`.
    pub(crate) fn set_bookmark(
        &mut self,
        target: SidecarDocRef<'_>,
        bookmark: BookmarkRecord,
    ) -> Result<(), SidecarError> {
        self.write_and_reload(target, |s| {
            s.set_bookmark(target.doc_rel, bookmark).map(|_| ())
        })
    }

    /// Tombstones a line bookmark by ID in `.pica-meta`.
    pub(crate) fn delete_bookmark(
        &mut self,
        target: SidecarDocRef<'_>,
        bookmark_id: &str,
    ) -> Result<(), SidecarError> {
        self.write_and_reload(target, |s| {
            s.delete_bookmark(target.doc_rel, bookmark_id).map(|_| ())
        })
    }

    /// Tombstones all live bookmarks for `target` in `.pica-meta`.
    pub(crate) fn clear_bookmarks(
        &mut self,
        target: SidecarDocRef<'_>,
    ) -> Result<usize, SidecarError> {
        self.write_and_reload(target, |s| s.clear_bookmarks(target.doc_rel))
    }
}
