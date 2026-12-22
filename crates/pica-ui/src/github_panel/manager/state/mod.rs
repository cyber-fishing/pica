mod events;
mod sites_files;
mod sync_git;

use std::path::PathBuf;
use std::sync::Arc;

use pica_git::{
    BranchInfo, CancelToken, CommitSummary, MergePreview, OverwritePreview, PushCommand,
    RemotePublishedSite, WorkspaceGitStatus,
};
use pica_github::{BranchSummary, FileContent, Repo, RepoTree};
use rune::{TextEdit, Waker};

use crate::async_slot::EventChannel;
use crate::i18n;

use super::super::DOCS_REPO_NAME;
use super::super::service::{AccountError, GitHubService};
use super::super::state::GitHubHostAction;
use super::{
    ManagerBanner, ManagerEvent, ManagerLaunchContext, ManagerTab, PagesRepoSummary,
    PendingConfirm, RepoVisibilityFilter,
};

/// State machine for the unified 4-tab GitHub Manager dialog.
pub(crate) struct GitHubManagerState {
    pub(super) open: bool,
    pub(super) tab: ManagerTab,
    pub(super) generation: u64,
    pub(super) context: Option<ManagerLaunchContext>,
    pub(super) local_target: Option<PathBuf>,
    pub(super) local_path_input: TextEdit,

    pub(in crate::github_panel) busy: bool,
    pub(super) cancel: CancelToken,
    pub(in crate::github_panel) banner: Option<ManagerBanner>,
    pub(super) confirm: Option<PendingConfirm>,

    // Account-wide repository catalog (shared by Tab 1 & Tab 2).
    pub(in crate::github_panel) repos: Vec<Repo>,
    pub(in crate::github_panel) repos_loaded: bool,
    pub(super) repos_loading: bool,

    // Tab 1: Published Sites.
    pub(super) sites_repo_owner: String,
    pub(super) sites_repo_name: String,
    pub(super) sites_pages: Option<PagesRepoSummary>,
    pub(super) sites: Vec<RemotePublishedSite>,
    pub(super) selected_site: Option<usize>,
    pub(super) sites_loading: bool,

    // Tab 2: Repository Files.
    pub(super) repo_filter: TextEdit,
    pub(super) repo_visibility_filter: RepoVisibilityFilter,
    pub(super) selected_repo: Option<usize>,
    pub(super) branches: Vec<BranchSummary>,
    pub(super) selected_branch: Option<String>,
    pub(super) tree: Option<RepoTree>,
    pub(super) file_search: TextEdit,
    pub(super) selected_file_path: Option<String>,
    pub(in crate::github_panel) loaded_file: Option<FileContent>,
    pub(super) new_file_mode: bool,
    pub(super) new_file_path: TextEdit,
    pub(in crate::github_panel) file_editor: TextEdit,
    pub(super) file_commit_msg: TextEdit,
    pub(super) files_loading: bool,

    // Tab 3 & Tab 4: Multi-workspace / any-folder local Git management.
    pub(in crate::github_panel) is_git_repo: Option<bool>,
    pub(in crate::github_panel) git_status: Option<WorkspaceGitStatus>,
    pub(super) git_branches: Vec<BranchInfo>,
    pub(in crate::github_panel) git_log: Vec<CommitSummary>,
    pub(super) selected_diff_file: Option<String>,
    pub(super) diff_preview: Option<String>,
    pub(super) sync_commit_msg: TextEdit,
    pub(in crate::github_panel) overwrite_preview: Option<OverwritePreview>,
    pub(in crate::github_panel) overwrite_confirm_branch: TextEdit,
    pub(super) new_branch_name: TextEdit,
    pub(super) merge_preview: Option<MergePreview>,
    pub(super) git_loading: bool,

    pub(super) events: EventChannel<ManagerEvent>,
    pub(super) auth_errors: Vec<AccountError>,
    pub(super) actions: Vec<GitHubHostAction>,
}

impl Default for GitHubManagerState {
    fn default() -> Self {
        Self::new()
    }
}

impl GitHubManagerState {
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            open: false,
            tab: ManagerTab::Sites,
            generation: 0,
            context: None,
            local_target: None,
            local_path_input: TextEdit::default(),
            busy: false,
            cancel: CancelToken::new(),
            banner: None,
            confirm: None,
            repos: Vec::new(),
            repos_loaded: false,
            repos_loading: false,
            sites_repo_owner: String::new(),
            sites_repo_name: DOCS_REPO_NAME.to_owned(),
            sites_pages: None,
            sites: Vec::new(),
            selected_site: None,
            sites_loading: false,
            repo_filter: TextEdit::default(),
            repo_visibility_filter: RepoVisibilityFilter::All,
            selected_repo: None,
            branches: Vec::new(),
            selected_branch: None,
            tree: None,
            file_search: TextEdit::default(),
            selected_file_path: None,
            loaded_file: None,
            new_file_mode: false,
            new_file_path: TextEdit::default(),
            file_editor: TextEdit::default(),
            file_commit_msg: TextEdit::default(),
            files_loading: false,
            is_git_repo: None,
            git_status: None,
            git_branches: Vec::new(),
            git_log: Vec::new(),
            selected_diff_file: None,
            diff_preview: None,
            sync_commit_msg: TextEdit::default(),
            overwrite_preview: None,
            overwrite_confirm_branch: TextEdit::default(),
            new_branch_name: TextEdit::default(),
            merge_preview: None,
            git_loading: false,
            events: EventChannel::new(),
            auth_errors: Vec::new(),
            actions: Vec::new(),
        }
    }

    pub(crate) fn set_waker(&mut self, waker: Waker) {
        self.events.install_waker(waker);
    }

    #[must_use]
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn tab(&self) -> ManagerTab {
        self.tab
    }

    pub(crate) fn drain_auth_errors(&mut self) -> Vec<AccountError> {
        std::mem::take(&mut self.auth_errors)
    }

    pub(crate) fn drain_actions(&mut self) -> Vec<GitHubHostAction> {
        std::mem::take(&mut self.actions)
    }

    /// Opens the GitHub Manager and initiates initial background data loading.
    pub(crate) fn open(
        &mut self,
        context: ManagerLaunchContext,
        service: Arc<dyn GitHubService>,
        signed_in_login: Option<&str>,
    ) {
        self.cancel.cancel();
        self.cancel = CancelToken::new();
        self.generation = self.generation.saturating_add(1);
        self.open = true;
        self.banner = None;
        self.confirm = None;
        self.busy = false;
        self.overwrite_preview = None;
        self.overwrite_confirm_branch = TextEdit::default();
        self.merge_preview = None;

        let initial_target = context
            .active_workspace
            .clone()
            .or_else(|| context.known_workspaces.first().cloned());
        if self.local_target.is_none() || initial_target.is_some() {
            self.local_target = initial_target;
        }
        self.local_path_input = self
            .local_target
            .as_ref()
            .map(|p| TextEdit::new(p.to_string_lossy().as_ref()))
            .unwrap_or_default();

        if let Some(login) = signed_in_login
            && self.sites_repo_owner.is_empty()
        {
            self.sites_repo_owner = login.to_owned();
            self.sites_repo_name = DOCS_REPO_NAME.to_owned();
        }
        self.context = Some(context);

        if signed_in_login.is_some() {
            self.refresh_repos(Arc::clone(&service));
            self.refresh_sites(Arc::clone(&service));
        }
        self.refresh_local_git();
    }

    /// Closes the GitHub Manager and cancels in-flight background operations.
    pub(crate) fn close(&mut self) {
        if self.open {
            self.open = false;
            self.cancel.cancel();
            self.cancel = CancelToken::new();
            self.generation = self.generation.saturating_add(1);
            self.busy = false;
            self.repos_loading = false;
            self.sites_loading = false;
            self.files_loading = false;
            self.git_loading = false;
            self.confirm = None;
        }
    }

    pub(crate) fn select_tab(&mut self, tab: ManagerTab, service: Arc<dyn GitHubService>) {
        if self.tab == tab {
            return;
        }
        self.tab = tab;
        self.confirm = None;
        match tab {
            ManagerTab::Sites => {
                if self.sites_pages.is_none() && !self.sites_loading {
                    self.refresh_sites(service);
                }
            }
            ManagerTab::Files => {
                if !self.repos_loaded && !self.repos_loading {
                    self.refresh_repos(service);
                }
            }
            ManagerTab::Sync | ManagerTab::Git => {
                if self.is_git_repo.is_none() && !self.git_loading {
                    self.refresh_local_git();
                }
            }
        }
    }

    pub(crate) fn refresh_current_tab(&mut self, service: Arc<dyn GitHubService>) {
        self.banner = None;
        self.confirm = None;
        match self.tab {
            ManagerTab::Sites => {
                self.refresh_repos(Arc::clone(&service));
                self.refresh_sites(service);
            }
            ManagerTab::Files => {
                self.refresh_repos(Arc::clone(&service));
                if let Some(repo) = self.selected_repo().cloned() {
                    if let Some(branch) = self.selected_branch.clone() {
                        self.load_tree(service, repo.owner, repo.name, branch);
                    } else {
                        self.load_branches(service, repo.owner, repo.name);
                    }
                }
            }
            ManagerTab::Sync | ManagerTab::Git => {
                self.refresh_local_git();
            }
        }
    }

    pub(crate) fn poll(&mut self, service: &Arc<dyn GitHubService>) -> bool {
        let mut changed = false;
        while let Some(event) = self.events.try_recv() {
            self.apply_event(event, service);
            changed = true;
        }
        changed
    }

    fn push_command(&self) -> PushCommand {
        self.context
            .as_ref()
            .map_or(PushCommand::Push, |c| c.push_command)
    }

    fn cache_dir(&self) -> PathBuf {
        self.context.as_ref().map_or_else(
            || pica_settings::user_data_dir().join("github-docs"),
            |c| c.cache_dir.clone(),
        )
    }

    pub(super) fn selected_repo(&self) -> Option<&Repo> {
        self.selected_repo.and_then(|idx| self.repos.get(idx))
    }

    pub(super) fn filtered_repos(&self) -> Vec<(usize, &Repo)> {
        let query = self.repo_filter.text.trim().to_ascii_lowercase();
        self.repos
            .iter()
            .enumerate()
            .filter(|(_, repo)| {
                self.repo_visibility_filter.matches(repo)
                    && (query.is_empty()
                        || repo.name.to_ascii_lowercase().contains(&query)
                        || repo.owner.to_ascii_lowercase().contains(&query))
            })
            .collect()
    }

    pub(in crate::github_panel) fn select_local_target(&mut self, folder: PathBuf) {
        self.local_path_input = TextEdit::new(folder.to_string_lossy().as_ref());
        self.local_target = Some(folder);
        self.selected_diff_file = None;
        self.diff_preview = None;
        self.overwrite_preview = None;
        self.overwrite_confirm_branch = TextEdit::default();
        self.merge_preview = None;
        self.confirm = None;
        self.refresh_local_git();
    }

    pub(super) fn apply_local_path_input(&mut self) {
        let raw = self.local_path_input.text.trim();
        if raw.is_empty() {
            return;
        }
        let path = PathBuf::from(raw);
        if !path.is_dir() {
            self.banner = Some(ManagerBanner::Warning(i18n::tr(
                "github_manager.sync_not_git_repo",
            )));
            return;
        }
        self.select_local_target(path);
    }
}
