//! Unified account-wide GitHub Manager (`github_manager` plugin):
//!
//! 1. **Sync** (`ManagerTab::Sync`, default): pick a local folder, choose changed
//!    files, and follow one state-driven primary action (commit & push / pull /
//!    push). Branches, history, and protected overwrites are secondary panels.
//! 2. **Repository Files** (`ManagerTab::Files`): browse any repository as a
//!    folder tree and edit a file, with unsaved drafts guarded.
//! 3. **Published Sites** (`ManagerTab::Sites`): inspect & manage GitHub Pages, and
//!    choose the name and theme of the docs home and every site.

mod file_tree;
mod look;
mod look_view;
mod ops;
mod state;
mod sync_panels;
mod sync_toolbar;
mod tab_files;
mod tab_sites;
mod tab_sync;
mod unpublish;
mod view;
mod widgets;

use std::path::PathBuf;

use pica_export::DocsAppearance;
use pica_git::{
    BranchInfo, CommitSummary, MergeOutcome, MergePreview, OverwritePreview, OverwriteResult,
    PushCommand, RemotePublishedSite, WorkspaceGitStatus,
};
use pica_github::{BranchSummary, FileCommitResult, FileContent, Pages, Repo, RepoTree};

use crate::i18n;

use super::service::AccountError;
use look::LookOutcome;
pub(in crate::github_panel) use look::SitePanel;
pub(crate) use unpublish::OverviewBuilder;
use unpublish::Unpublished;

/// Overlay dialog key exposed for focus, accessibility, and headless tests.
pub(crate) const GITHUB_MANAGER_DIALOG_KEY: &str = "github-manager-dialog";

/// The primary views inside the unified GitHub Manager, most used first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ManagerTab {
    #[default]
    Sync,
    Files,
    Sites,
}

impl ManagerTab {
    pub(crate) const ALL: [Self; 3] = [Self::Sync, Self::Files, Self::Sites];

    #[must_use]
    pub(crate) fn index(self) -> usize {
        Self::ALL.iter().position(|tab| *tab == self).unwrap_or(0)
    }

    #[must_use]
    pub(crate) fn from_index(index: usize) -> Self {
        Self::ALL.get(index).copied().unwrap_or_default()
    }

    #[must_use]
    pub(crate) fn label(self) -> String {
        match self {
            Self::Sync => i18n::tr("github_manager.tab_sync"),
            Self::Files => i18n::tr("github_manager.tab_files"),
            Self::Sites => i18n::tr("github_manager.tab_sites"),
        }
    }
}

/// What the Sync tab shows below its toolbar. Everything except `Changes` is
/// reached from the "more" menu and has a back button.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::github_panel) enum SyncPanel {
    #[default]
    Changes,
    Branches,
    History,
    Overwrite,
}

/// The single next step offered by the Sync tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::github_panel) enum SyncPrimary {
    /// Commit the chosen files; also push when nothing has to be pulled first.
    Commit {
        push: bool,
    },
    Pull,
    Push,
    UpToDate,
    /// Conflicts must be resolved before anything else.
    ResolveConflicts,
    /// The repository has no GitHub remote yet.
    NoRemote,
    /// HEAD is detached, so there is no branch to sync.
    NoBranch,
}

/// Where the user was heading when an unsaved remote-file draft stopped them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::github_panel) enum DraftExit {
    Repo { owner: String, name: String },
    Branch(String),
    File(String),
    NewFile,
}

/// Launch context provided by the workbench when opening the GitHub Manager.
#[derive(Clone, Debug)]
pub(crate) struct ManagerLaunchContext {
    /// Currently open workspace folder, if in Workspace mode.
    pub active_workspace: Option<PathBuf>,
    /// All known local workspace folders (active + pinned + recent) for
    /// unified multi-workspace Git management.
    pub known_workspaces: Vec<PathBuf>,
    /// Configured push command (`git push` or `git send-pack`).
    pub push_command: PushCommand,
    /// Whether the `site_publishing` plugin is enabled.
    pub site_publishing_enabled: bool,
    /// Private Git cache directory used by `pica_git::Publisher`.
    pub cache_dir: PathBuf,
    /// Renders the docs overview page again after a site is removed.
    pub overview: OverviewBuilder,
}

impl ManagerLaunchContext {
    /// Creates a launch context for a single workspace with production cache dir.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn for_test(workspace: PathBuf, cache_dir: PathBuf) -> Self {
        Self {
            active_workspace: Some(workspace.clone()),
            known_workspaces: vec![workspace],
            push_command: PushCommand::Push,
            site_publishing_enabled: true,
            cache_dir,
            overview: OverviewBuilder::new(|_, _, _| Ok(Vec::new())),
        }
    }
}

/// Metadata for the repository currently inspected in the Published Sites tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PagesRepoSummary {
    pub owner: String,
    pub name: String,
    pub clone_url: String,
    pub html_url: String,
    pub pages: Option<Pages>,
    pub branch: String,
}

/// The published sites of a branch and their names and themes.
#[derive(Debug)]
pub(super) struct SiteListing {
    pub sites: Vec<RemotePublishedSite>,
    pub looks: Result<DocsAppearance, String>,
}

/// Snapshot of a local workspace Git repository for the Sync tab.
#[derive(Clone, Debug)]
pub(super) struct LocalGitSnapshot {
    pub is_git_repo: bool,
    pub status: Option<WorkspaceGitStatus>,
    pub branches: Vec<BranchInfo>,
    pub log: Vec<CommitSummary>,
}

/// Confirmation shown in the dialog footer, where it stays visible while scrolling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::github_panel) enum PendingConfirm {
    DiscardDraft(DraftExit),
    ReplaceLocalFile {
        path: String,
    },
    DisablePages {
        owner: String,
        name: String,
    },
    DeleteSite {
        repo_url: String,
        branch: String,
        subdir: Option<String>,
        label: String,
    },
    DeleteSiteFile {
        repo_url: String,
        branch: String,
        subdir: Option<String>,
        path: String,
    },
    DeleteRepoFile {
        owner: String,
        name: String,
        branch: String,
        path: String,
        sha: String,
    },
    DeleteBranch {
        name: String,
    },
    RevertCommit {
        sha: String,
        short_sha: String,
    },
}

/// Transient status/error banner shown inside the Manager dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::github_panel) enum ManagerBanner {
    Success(String),
    Info(String),
    Warning(String),
    Error(String),
}

/// Text field that a finished Git action has consumed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ConsumedInput {
    None,
    CommitMessage,
    BranchName,
}

/// Background completions delivered into [`GitHubManagerState`].
pub(super) enum ManagerEvent {
    ReposLoaded {
        generation: u64,
        result: Result<Vec<Repo>, AccountError>,
    },
    SitesLoaded {
        generation: u64,
        summary: Option<PagesRepoSummary>,
        result: Result<SiteListing, String>,
        auth_error: Option<AccountError>,
    },
    PagesEnabled {
        generation: u64,
        result: Result<Pages, AccountError>,
    },
    PagesDisabled {
        generation: u64,
        result: Result<(), AccountError>,
    },
    LookApplied {
        generation: u64,
        pushed: bool,
        folder: Option<String>,
        looks: Box<DocsAppearance>,
        result: Result<LookOutcome, String>,
        auth_error: Option<AccountError>,
    },
    SiteDeleted {
        generation: u64,
        result: Result<Unpublished, String>,
        auth_error: Option<AccountError>,
    },
    BranchesLoaded {
        generation: u64,
        owner: String,
        name: String,
        result: Result<Vec<BranchSummary>, AccountError>,
    },
    TreeLoaded {
        generation: u64,
        owner: String,
        name: String,
        branch: String,
        result: Result<RepoTree, AccountError>,
    },
    FileLoaded {
        generation: u64,
        path: String,
        result: Result<FileContent, AccountError>,
    },
    FileSaved {
        generation: u64,
        result: Result<FileCommitResult, AccountError>,
    },
    FileDeleted {
        generation: u64,
        path: String,
        result: Result<FileCommitResult, AccountError>,
    },
    FileDownloaded {
        generation: u64,
        result: Result<PathBuf, String>,
    },
    LocalGitLoaded {
        generation: u64,
        target: PathBuf,
        result: Result<LocalGitSnapshot, String>,
    },
    /// Where each known folder is backed up; `None` when it is not.
    FolderReposLoaded {
        generation: u64,
        repos: Vec<(PathBuf, Option<String>)>,
    },
    DiffLoaded {
        generation: u64,
        path: String,
        result: Result<String, String>,
    },
    GitActionDone {
        generation: u64,
        banner: ManagerBanner,
        consumed: ConsumedInput,
        auth_error: Option<AccountError>,
    },
    OverwritePreviewed {
        generation: u64,
        result: Result<OverwritePreview, String>,
        auth_error: Option<AccountError>,
    },
    OverwriteApplied {
        generation: u64,
        result: Result<OverwriteResult, String>,
        auth_error: Option<AccountError>,
    },
    MergePreviewed {
        generation: u64,
        result: Result<MergePreview, String>,
    },
    MergeFinished {
        generation: u64,
        result: Result<MergeOutcome, String>,
    },
}

pub(crate) use self::state::GitHubManagerState;
