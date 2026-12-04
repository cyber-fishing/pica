//! The sidebar panels: Files, Outline, Search, Review, Problems, Git and Publish.

use gpui::SharedString;

pub mod files;
pub mod outline;
pub mod problems;
pub(crate) use problems::PLUGIN as CHECKS_PLUGIN;
pub mod publish;
pub mod review;
pub mod search;
pub(crate) mod visibility;

pub(crate) use files::DraggedEntry;
pub use files::{CreateKind, FeishuCommand, FileTree, FilesEvent, FilesPanel, TreeRow};
pub use outline::{OutlineEvent, OutlinePanel, OutlinePart, OutlineRow, outline_rows};
pub use problems::{ProblemRow, ProblemsEvent, ProblemsPanel, QuickFixError};
pub use publish::{PublishPanel, PublishPanelEvent};
pub use review::{ReviewEvent, ReviewPanel};
pub use search::{SearchEvent, SearchPanel, SearchRow, group_hits};

/// Which panel the sidebar shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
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
    /// The workspace's Git repository.
    Git,
    /// Publish targets and their last results.
    Publish,
}

impl SidebarPanel {
    /// The entries that switch sidebar content, in activity bar order.
    pub const ALL: [Self; 5] = [
        Self::Files,
        Self::Outline,
        Self::Search,
        Self::Git,
        Self::Publish,
    ];

    pub(crate) fn available(self, cx: &gpui::App) -> bool {
        crate::official_plugins::panel_available(self, cx)
    }

    /// The switcher label in the current interface language.
    #[must_use]
    pub fn label(self) -> SharedString {
        let key = match self {
            Self::Files => "panels.files",
            Self::Outline => "panels.outline",
            Self::Search => "panels.search",
            Self::Review => "panels.agent",
            Self::Problems => "panels.problems",
            Self::Git => "git.panel",
            Self::Publish => "publish_center.panel",
        };
        crate::i18n::tr(key)
    }
}
