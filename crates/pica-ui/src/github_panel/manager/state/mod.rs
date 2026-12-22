mod events;
mod sites_files;
mod sync_git;
mod sync_plan;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use pica_git::{
    BranchInfo, CancelToken, CommitSummary, MergePreview, OverwritePreview, PushCommand,
    RemotePublishedSite, WorkspaceGitStatus,
};
use pica_github::{BranchSummary, FileContent, Repo, RepoTree};
use rune::{TextEdit, Waker};
use rune_kit::ComboboxState;

use crate::async_slot::EventChannel;

use super::super::DOCS_REPO_NAME;
use super::super::service::{AccountError, GitHubService};
use super::super::state::GitHubHostAction;
use super::look::LookState;
use super::unpublish::OverviewBuilder;
use super::{
    ManagerBanner, ManagerEvent, ManagerLaunchContext, ManagerTab, PagesRepoSummary,
    PendingConfirm, SyncPanel,
};

/// State machine for the unified GitHub Manager dialog.
pub(crate) struct GitHubManagerState {
    pub(super) open: bool,
    pub(super) tab: ManagerTab,
    pub(super) generation: u64,
    pub(super) context: Option<ManagerLaunchContext>,
    pub(super) local_target: Option<PathBuf>,

    pub(in crate::github_panel) busy: bool,
    pub(super) cancel: CancelToken,
    pub(in crate::github_panel) banner: Option<ManagerBanner>,
    pub(in crate::github_panel) confirm: Option<PendingConfirm>,
    /// Key of the one open "more" menu, if any.
    pub(super) open_menu: Option<String>,
    pub(super) folder_picker: ComboboxState,
    pub(super) branch_picker: ComboboxState,
    pub(super) repo_picker: ComboboxState,
    pub(super) repo_branch_picker: ComboboxState,
    pub(super) sites_picker: ComboboxState,

    // Account-wide repository catalog (shared by Files & Sites).
    pub(in crate::github_panel) repos: Vec<Repo>,
    pub(in crate::github_panel) repos_loaded: bool,
    pub(super) repos_loading: bool,

    // Published Sites.
    pub(super) sites_repo_owner: String,
    pub(super) sites_repo_name: String,
    pub(super) sites_pages: Option<PagesRepoSummary>,
    pub(super) sites: Vec<RemotePublishedSite>,
    pub(super) selected_site: Option<usize>,
    pub(super) sites_loading: bool,
    pub(in crate::github_panel) look: LookState,

    // Repository Files.
    pub(in crate::github_panel) selected_repo: Option<usize>,
    pub(super) branches: Vec<BranchSummary>,
    pub(super) selected_branch: Option<String>,
    pub(super) tree: Option<RepoTree>,
    pub(super) file_search: TextEdit,
    pub(super) expanded_dirs: BTreeSet<String>,
    pub(in crate::github_panel) selected_file_path: Option<String>,
    pub(in crate::github_panel) loaded_file: Option<FileContent>,
    /// Editor text as last loaded or saved; anything else is an unsaved draft.
    pub(super) editor_baseline: String,
    /// Text handed to the save in flight.
    pub(super) saving_text: Option<String>,
    pub(super) new_file_mode: bool,
    pub(super) new_file_path: TextEdit,
    pub(in crate::github_panel) file_editor: TextEdit,
    pub(super) file_commit_msg: TextEdit,
    pub(super) files_loading: bool,

    // Sync: any local folder.
    pub(in crate::github_panel) sync_panel: SyncPanel,
    /// Changed files the user unchecked (everything is included by default).
    pub(in crate::github_panel) sync_excluded: BTreeSet<String>,
    pub(in crate::github_panel) is_git_repo: Option<bool>,
    pub(in crate::github_panel) git_status: Option<WorkspaceGitStatus>,
    pub(in crate::github_panel) git_branches: Vec<BranchInfo>,
    pub(in crate::github_panel) git_log: Vec<CommitSummary>,
    /// Repository each known folder is backed up to, once read.
    pub(in crate::github_panel) folder_repos: BTreeMap<PathBuf, Option<String>>,
    pub(super) selected_diff_file: Option<String>,
    pub(super) diff_preview: Option<String>,
    pub(in crate::github_panel) sync_commit_msg: TextEdit,
    pub(in crate::github_panel) overwrite_preview: Option<OverwritePreview>,
    pub(in crate::github_panel) overwrite_confirm_branch: TextEdit,
    pub(super) new_branch_name: TextEdit,
    pub(in crate::github_panel) merge_preview: Option<MergePreview>,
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
            tab: ManagerTab::default(),
            generation: 0,
            context: None,
            local_target: None,
            busy: false,
            cancel: CancelToken::new(),
            banner: None,
            confirm: None,
            open_menu: None,
            folder_picker: ComboboxState::default(),
            branch_picker: ComboboxState::default(),
            repo_picker: ComboboxState::default(),
            repo_branch_picker: ComboboxState::default(),
            sites_picker: ComboboxState::default(),
            repos: Vec::new(),
            repos_loaded: false,
            repos_loading: false,
            sites_repo_owner: String::new(),
            sites_repo_name: DOCS_REPO_NAME.to_owned(),
            sites_pages: None,
            sites: Vec::new(),
            selected_site: None,
            sites_loading: false,
            look: LookState::default(),
            selected_repo: None,
            branches: Vec::new(),
            selected_branch: None,
            tree: None,
            file_search: TextEdit::default(),
            expanded_dirs: BTreeSet::new(),
            selected_file_path: None,
            loaded_file: None,
            editor_baseline: String::new(),
            saving_text: None,
            new_file_mode: false,
            new_file_path: TextEdit::default(),
            file_editor: TextEdit::default(),
            file_commit_msg: TextEdit::default(),
            files_loading: false,
            sync_panel: SyncPanel::default(),
            sync_excluded: BTreeSet::new(),
            is_git_repo: None,
            git_status: None,
            git_branches: Vec::new(),
            git_log: Vec::new(),
            folder_repos: BTreeMap::new(),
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
        self.saving_text = None;
        self.close_popups();
        self.show_sync_panel(SyncPanel::Changes);

        let initial_target = context
            .active_workspace
            .clone()
            .or_else(|| context.known_workspaces.first().cloned());
        if (self.local_target.is_none() || initial_target.is_some())
            && self.local_target != initial_target
        {
            self.local_target = initial_target;
            self.forget_local_git();
        }

        if let Some(login) = signed_in_login
            && self.sites_repo_owner.is_empty()
        {
            self.sites_repo_owner = login.to_owned();
            self.sites_repo_name = DOCS_REPO_NAME.to_owned();
        }
        self.context = Some(context);

        if signed_in_login.is_some() {
            self.refresh_repos(Arc::clone(&service));
            self.reload_sites_if_shown(service);
        }
        self.load_folder_repos();
        self.refresh_local_git();
    }

    /// Loads account data once a sign-in started from the open manager succeeds.
    pub(in crate::github_panel) fn on_signed_in(
        &mut self,
        login: &str,
        service: Arc<dyn GitHubService>,
    ) {
        if !self.open {
            return;
        }
        if self.sites_repo_owner.is_empty() {
            self.sites_repo_owner = login.to_owned();
        }
        if !self.repos_loaded && !self.repos_loading {
            self.refresh_repos(Arc::clone(&service));
        }
        self.reload_sites_if_shown(service);
    }

    /// Picks up the remote that the "create repository" dialog just linked.
    pub(in crate::github_panel) fn on_repository_created(
        &mut self,
        service: Arc<dyn GitHubService>,
    ) {
        if self.open {
            self.refresh_repos(service);
            self.refresh_local_git();
        }
    }

    /// Site listings are fetched over Git, so they load only when looked at.
    fn reload_sites_if_shown(&mut self, service: Arc<dyn GitHubService>) {
        self.sites_pages = None;
        self.sites.clear();
        self.selected_site = None;
        if self.tab == ManagerTab::Sites {
            self.refresh_sites(service);
        }
    }

    fn close_popups(&mut self) {
        self.open_menu = None;
        self.folder_picker = ComboboxState::default();
        self.branch_picker = ComboboxState::default();
        self.repo_picker = ComboboxState::default();
        self.repo_branch_picker = ComboboxState::default();
        self.sites_picker = ComboboxState::default();
    }

    /// Escape, the close button, or a click outside: answers a pending
    /// confirmation with "no" first, and only then closes the manager.
    pub(in crate::github_panel) fn dismiss(&mut self) {
        if self.confirm.take().is_none() {
            self.close();
        }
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
            self.close_popups();
        }
    }

    pub(crate) fn select_tab(&mut self, tab: ManagerTab, service: Arc<dyn GitHubService>) {
        if self.tab == tab {
            return;
        }
        self.tab = tab;
        self.confirm = None;
        self.banner = None;
        self.close_popups();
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
            ManagerTab::Sync => {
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
            ManagerTab::Sync => {
                let has_remote = self
                    .git_status
                    .as_ref()
                    .is_some_and(|s| s.remote_name.is_some());
                if has_remote {
                    self.fetch_local(service);
                } else {
                    self.refresh_local_git();
                }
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

    pub(super) fn push_command(&self) -> PushCommand {
        self.context
            .as_ref()
            .map_or(PushCommand::Push, |c| c.push_command)
    }

    pub(super) fn overview_builder(&self) -> OverviewBuilder {
        self.context
            .as_ref()
            .map_or_else(OverviewBuilder::bundled, |c| c.overview.clone())
    }

    pub(super) fn cache_dir(&self) -> PathBuf {
        self.context.as_ref().map_or_else(
            || pica_settings::user_data_dir().join("github-docs"),
            |c| c.cache_dir.clone(),
        )
    }

    pub(super) fn selected_repo(&self) -> Option<&Repo> {
        self.selected_repo.and_then(|idx| self.repos.get(idx))
    }

    pub(in crate::github_panel) fn select_local_target(&mut self, folder: PathBuf) {
        if self.busy || self.local_target.as_ref() == Some(&folder) {
            return;
        }
        self.local_target = Some(folder);
        self.banner = None;
        self.confirm = None;
        self.forget_local_git();
        self.refresh_local_git();
    }

    /// Drops everything read from the previous folder, so no action can act on
    /// the new one with the old one's status.
    fn forget_local_git(&mut self) {
        self.is_git_repo = None;
        self.git_status = None;
        self.git_branches.clear();
        self.git_log.clear();
        self.sync_excluded.clear();
        self.selected_diff_file = None;
        self.diff_preview = None;
        self.sync_commit_msg = TextEdit::default();
        self.show_sync_panel(SyncPanel::Changes);
    }

    pub(super) fn show_sync_panel(&mut self, panel: SyncPanel) {
        self.sync_panel = panel;
        self.overwrite_preview = None;
        self.overwrite_confirm_branch = TextEdit::default();
        self.merge_preview = None;
    }

    /// Whether the selected folder is the workspace open in this window. Only
    /// then can the host open its files or link it to a new repository.
    pub(super) fn target_is_active_workspace(&self) -> bool {
        self.local_target.is_some()
            && self
                .context
                .as_ref()
                .and_then(|c| c.active_workspace.as_ref())
                == self.local_target.as_ref()
    }
}
