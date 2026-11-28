//! The sidebar panels: Files, Outline, Search and Problems.

use gpui::SharedString;

pub mod files;
pub mod outline;
pub mod problems;
pub mod review;
pub mod search;
pub(crate) mod visibility;

pub(crate) use files::DraggedEntry;
pub use files::{CreateKind, FileTree, FilesEvent, FilesPanel, TreeRow};
pub use outline::{OutlineEvent, OutlinePanel, OutlinePart, OutlineRow, outline_rows};
pub use problems::{ProblemRow, ProblemsEvent, ProblemsPanel, QuickFixError};
pub use review::{ReviewEvent, ReviewPanel};
pub use search::{SearchEvent, SearchPanel, SearchRow, group_hits};

/// Which panel the sidebar shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SidebarPanel {
    /// The folder tree.
    #[default]
    Files,
    /// The headings of the active document.
    Outline,
    /// Cross-file search.
    Search,
    /// Agent changes waiting for human review.
    Review,
    /// Diagnostics and QuickFixes for the active document.
    Problems,
}

impl SidebarPanel {
    /// The panels in switcher order.
    pub const ALL: [Self; 5] = [
        Self::Files,
        Self::Outline,
        Self::Search,
        Self::Review,
        Self::Problems,
    ];

    /// The switcher label in the current interface language.
    #[must_use]
    pub fn label(self) -> SharedString {
        let key = match self {
            Self::Files => "panels.files",
            Self::Outline => "panels.outline",
            Self::Search => "panels.search",
            Self::Review => "panels.agent",
            Self::Problems => "panels.problems",
        };
        crate::i18n::tr(key)
    }
}
