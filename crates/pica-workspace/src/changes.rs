//! What a file-watch batch says changed on disk.

use std::collections::BTreeSet;

use crate::path::WorkspacePath;

/// The paths a coalesced batch of file events touched.
///
/// Consumers update per path. A directory event names the directory itself,
/// so everything below it counts as touched too ([`FileChanges::affects`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum FileChanges {
    /// Nothing changed.
    #[default]
    None,
    /// These workspace paths changed.
    Paths(BTreeSet<WorkspacePath>),
    /// Individual paths were lost (event storm, queue overflow, backend
    /// failure, events outside the workspace): re-read everything.
    Rescan,
}

impl FileChanges {
    /// Whether nothing changed.
    #[must_use]
    pub fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    /// Whether `path` may have changed: it is one of the changed paths or
    /// lies inside a changed directory. Always true after a rescan request.
    #[must_use]
    pub fn affects(&self, path: &WorkspacePath) -> bool {
        match self {
            Self::None => false,
            Self::Paths(changed) => changed.iter().any(|changed| is_within(path, changed)),
            Self::Rescan => true,
        }
    }
}

/// Whether `path` is `ancestor` or inside it.
#[must_use]
pub(crate) fn is_within(path: &WorkspacePath, ancestor: &WorkspacePath) -> bool {
    path.rebase(ancestor, ancestor).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(text: &str) -> WorkspacePath {
        WorkspacePath::from_normalized(text.to_owned())
    }

    #[test]
    fn a_changed_directory_affects_everything_below_it_but_not_siblings() {
        let changes = FileChanges::Paths(BTreeSet::from([path("笔记 🙂")]));
        assert!(changes.affects(&path("笔记 🙂")));
        assert!(changes.affects(&path("笔记 🙂/a.md")));
        assert!(!changes.affects(&path("笔记 🙂x/a.md")));
        assert!(!FileChanges::None.affects(&path("a.md")));
        assert!(FileChanges::Rescan.affects(&path("a.md")));
    }
}
