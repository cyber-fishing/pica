//! What the export panel is about: the active Markdown document, or the
//! reason there is none.

use std::path::PathBuf;

use gpui::{Entity, WeakEntity};
use pica_workspace::DocumentId;

use crate::model::WorkspaceModel;
use crate::task_center::TaskCenter;

/// Why the active tab cannot be exported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unavailable {
    /// No folder is open or the active pane has no tab.
    NoDocument,
    /// The active tab is a PDF.
    Pdf,
    /// The active tab is a read-only media, image or binary resource.
    Resource,
    /// The active tab is the settings page.
    Settings,
}

/// The Markdown document an export reads. It names the document, not a
/// revision: the text is captured when the export starts.
#[derive(Clone)]
pub(crate) struct ExportTarget {
    pub model: Entity<WorkspaceModel>,
    pub tasks: WeakEntity<TaskCenter>,
    pub doc: DocumentId,
    /// The document's file, absolute.
    pub source: PathBuf,
}

impl ExportTarget {
    /// The directory of the document; relative image paths resolve against it
    /// and the default output goes there.
    pub(crate) fn directory(&self) -> PathBuf {
        self.source
            .parent()
            .map_or_else(PathBuf::new, PathBuf::from)
    }

    /// The document's name without its extension.
    pub(crate) fn stem(&self) -> String {
        self.source
            .file_stem()
            .map_or_else(String::new, |stem| stem.to_string_lossy().into_owned())
    }

    /// The document's file name, for display.
    pub(crate) fn name(&self) -> String {
        self.source
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
    }
}

/// The panel's subject: an exportable document or the reason there is none.
pub(crate) type TargetState = Result<ExportTarget, Unavailable>;

/// Whether two states name the same document (or the same reason).
pub(crate) fn same_target(a: &TargetState, b: &TargetState) -> bool {
    match (a, b) {
        (Ok(a), Ok(b)) => a.model == b.model && a.doc == b.doc && a.source == b.source,
        (Err(a), Err(b)) => a == b,
        _ => false,
    }
}
