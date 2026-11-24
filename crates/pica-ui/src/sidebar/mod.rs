//! The sidebar panels: Files, Outline, Search and Problems.

pub mod files;
pub mod outline;
pub mod problems;
pub mod search;

pub use files::{CreateKind, FileTree, FilesEvent, FilesPanel, TreeRow};
pub use outline::{OutlineEvent, OutlinePanel, OutlinePart, OutlineRow, outline_rows};
pub use problems::{ProblemRow, ProblemsEvent, ProblemsPanel, QuickFixError};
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
    /// Diagnostics and QuickFixes for the active document.
    Problems,
}

impl SidebarPanel {
    /// The panels in switcher order.
    pub const ALL: [Self; 4] = [Self::Files, Self::Outline, Self::Search, Self::Problems];

    /// The switcher label.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Files => "Files",
            Self::Outline => "Outline",
            Self::Search => "Search",
            Self::Problems => "Problems",
        }
    }
}
