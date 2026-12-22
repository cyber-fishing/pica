use std::sync::Arc;

use pica_git::MergeOutcome;
use pica_github::FileContent;
use rune::TextEdit;

use crate::i18n;

use super::super::super::repo_link::explain_account_error;
use super::super::super::service::GitHubService;
use super::super::sync_toolbar::repo_label;
use super::super::unpublish::Unpublished;
use super::super::{ConsumedInput, ManagerBanner, ManagerEvent, SiteListing, SyncPanel};
use super::GitHubManagerState;

impl GitHubManagerState {
    pub(super) fn apply_event(&mut self, event: ManagerEvent, service: &Arc<dyn GitHubService>) {
        match event {
            ManagerEvent::ReposLoaded { generation, result } => {
                if generation != self.generation {
                    return;
                }
                self.repos_loading = false;
                match result {
                    Ok(repos) => {
                        // The list is ordered by activity, so the selection has to follow
                        // the repository, not its position.
                        let selected = self
                            .selected_repo()
                            .map(|r| (r.owner.clone(), r.name.clone()));
                        self.repos = repos;
                        if let Some((owner, name)) = selected {
                            self.selected_repo = self
                                .repos
                                .iter()
                                .position(|r| r.owner == owner && r.name == name);
                            if self.selected_repo.is_none() {
                                self.branches.clear();
                                self.selected_branch = None;
                                self.tree = None;
                                self.clear_editor();
                            }
                        }
                        self.repos_loaded = true;
                        if self.selected_repo.is_none() && !self.repos.is_empty() {
                            self.select_repo(0, Arc::clone(service));
                        }
                    }
                    Err(err) => {
                        self.banner = Some(ManagerBanner::Error(explain_account_error(&err)));
                        self.auth_errors.push(err);
                    }
                }
            }
            ManagerEvent::SitesLoaded {
                generation,
                summary,
                result,
                auth_error,
            } => {
                if generation != self.generation {
                    return;
                }
                if summary.as_ref().is_some_and(|s| {
                    s.owner != self.sites_repo_owner || s.name != self.sites_repo_name
                }) {
                    return;
                }
                self.sites_loading = false;
                if let Some(err) = auth_error {
                    self.auth_errors.push(err);
                }
                if let Some(summary) = summary {
                    self.sites_pages = Some(summary);
                }
                match result {
                    Ok(SiteListing { sites, looks }) => {
                        // Removing a site must not move the selection onto another's name.
                        let shown = self.look_folder().map(str::to_owned);
                        self.sites = sites;
                        if shown.is_some() {
                            self.selected_site =
                                self.sites.iter().position(|site| site.folder == shown);
                        }
                        if self.sites.is_empty() {
                            self.selected_site = None;
                        } else if self.selected_site.is_none_or(|idx| idx >= self.sites.len()) {
                            self.selected_site = Some(0);
                        }
                        self.look_loaded(looks);
                    }
                    Err(err) => {
                        self.sites.clear();
                        self.selected_site = None;
                        self.banner = Some(ManagerBanner::Error(err));
                    }
                }
            }
            ManagerEvent::PagesEnabled { generation, result } => {
                if generation != self.generation {
                    return;
                }
                self.busy = false;
                match result {
                    Ok(pages) => {
                        self.banner = Some(ManagerBanner::Success(format!(
                            "{}: {}",
                            i18n::tr("github_manager.sites_pages_on"),
                            pages.html_url
                        )));
                        self.refresh_sites(Arc::clone(service));
                    }
                    Err(err) => {
                        self.banner = Some(ManagerBanner::Error(explain_account_error(&err)));
                        self.auth_errors.push(err);
                    }
                }
            }
            ManagerEvent::PagesDisabled { generation, result } => {
                if generation != self.generation {
                    return;
                }
                self.busy = false;
                match result {
                    Ok(()) => {
                        self.banner = Some(ManagerBanner::Success(i18n::tr(
                            "github_manager.sites_pages_off",
                        )));
                        self.refresh_sites(Arc::clone(service));
                    }
                    Err(err) => {
                        self.banner = Some(ManagerBanner::Error(explain_account_error(&err)));
                        self.auth_errors.push(err);
                    }
                }
            }
            ManagerEvent::LookApplied {
                generation,
                pushed,
                folder,
                looks,
                result,
                auth_error,
            } => {
                if generation != self.generation {
                    return;
                }
                self.busy = false;
                self.auth_errors.extend(auth_error);
                match result {
                    Ok(outcome) => self.look_applied(pushed, folder, *looks, outcome, service),
                    Err(err) => self.banner = Some(ManagerBanner::Error(err)),
                }
            }
            ManagerEvent::SiteDeleted {
                generation,
                result,
                auth_error,
            } => {
                if generation != self.generation {
                    return;
                }
                self.busy = false;
                if let Some(err) = auth_error {
                    self.auth_errors.push(err);
                }
                match result {
                    Ok(outcome) => {
                        self.banner = Some(match outcome {
                            Unpublished::Done => {
                                ManagerBanner::Success(i18n::tr("github_manager.sites_deleted"))
                            }
                            Unpublished::OverviewStale { reason } => {
                                ManagerBanner::Warning(i18n::tr_fmt!(
                                    "github_manager.sites_overview_stale",
                                    reason => reason
                                ))
                            }
                        });
                        self.refresh_sites(Arc::clone(service));
                    }
                    Err(err) => {
                        self.banner = Some(ManagerBanner::Error(err));
                    }
                }
            }
            ManagerEvent::BranchesLoaded {
                generation,
                owner,
                name,
                result,
            } => {
                if generation != self.generation {
                    return;
                }
                self.files_loading = false;
                let still_selected = self
                    .selected_repo()
                    .is_some_and(|r| r.owner == owner && r.name == name);
                if !still_selected {
                    return;
                }
                match result {
                    Ok(branches) => {
                        let chosen = self
                            .selected_branch
                            .clone()
                            .filter(|b| branches.iter().any(|x| &x.name == b))
                            .or_else(|| branches.first().map(|b| b.name.clone()));
                        self.branches = branches;
                        self.selected_branch = chosen.clone();
                        if let Some(branch) = chosen {
                            self.load_tree(Arc::clone(service), owner, name, branch);
                        }
                    }
                    Err(err) => {
                        self.banner = Some(ManagerBanner::Error(explain_account_error(&err)));
                        self.auth_errors.push(err);
                    }
                }
            }
            ManagerEvent::TreeLoaded {
                generation,
                owner,
                name,
                branch,
                result,
            } => {
                if generation != self.generation {
                    return;
                }
                self.files_loading = false;
                let still_selected = self
                    .selected_repo()
                    .is_some_and(|r| r.owner == owner && r.name == name)
                    && self.selected_branch.as_deref() == Some(branch.as_str());
                if !still_selected {
                    return;
                }
                match result {
                    Ok(tree) => {
                        self.tree = Some(tree);
                    }
                    Err(err) => {
                        self.banner = Some(ManagerBanner::Error(explain_account_error(&err)));
                        self.auth_errors.push(err);
                    }
                }
            }
            ManagerEvent::FileLoaded {
                generation,
                path,
                result,
            } => {
                if generation != self.generation {
                    return;
                }
                self.files_loading = false;
                if self.selected_file_path.as_deref() != Some(path.as_str()) {
                    return;
                }
                match result {
                    Ok(file) => {
                        if let Some(utf8) = file.text() {
                            self.file_editor = TextEdit::new(utf8);
                        } else {
                            self.file_editor = TextEdit::default();
                        }
                        self.editor_baseline = self.file_editor.text.to_string();
                        self.loaded_file = Some(file);
                    }
                    Err(err) => {
                        self.banner = Some(ManagerBanner::Error(explain_account_error(&err)));
                        self.auth_errors.push(err);
                    }
                }
            }
            ManagerEvent::FileSaved { generation, result } => {
                if generation != self.generation {
                    return;
                }
                self.busy = false;
                let saved_text = self.saving_text.take();
                match result {
                    Ok(committed) => {
                        self.new_file_mode = false;
                        self.file_commit_msg = TextEdit::default();
                        self.selected_file_path = Some(committed.path.clone());
                        self.reveal_in_tree(&committed.path);
                        // Text typed while the save was running stays an unsaved draft.
                        self.editor_baseline =
                            saved_text.unwrap_or_else(|| self.file_editor.text.to_string());
                        let bytes = self.editor_baseline.as_bytes().to_vec();
                        let sha = committed.content_sha.unwrap_or_else(|| {
                            self.loaded_file
                                .as_ref()
                                .map(|f| f.sha.clone())
                                .unwrap_or_default()
                        });
                        self.loaded_file = Some(FileContent {
                            path: committed.path,
                            sha,
                            size: bytes.len() as u64,
                            bytes,
                        });
                        self.banner = Some(ManagerBanner::Success(i18n::tr(
                            "github_manager.files_saved",
                        )));
                        if let (Some(repo), Some(branch)) =
                            (self.selected_repo().cloned(), self.selected_branch.clone())
                        {
                            self.load_tree(Arc::clone(service), repo.owner, repo.name, branch);
                        }
                    }
                    Err(err) => {
                        self.banner = Some(ManagerBanner::Error(explain_account_error(&err)));
                        self.auth_errors.push(err);
                    }
                }
            }
            ManagerEvent::FileDeleted {
                generation,
                path,
                result,
            } => {
                if generation != self.generation {
                    return;
                }
                self.busy = false;
                match result {
                    Ok(_) => {
                        if self.selected_file_path.as_deref() == Some(path.as_str()) {
                            self.clear_editor();
                        }
                        self.banner = Some(ManagerBanner::Success(i18n::tr(
                            "github_manager.files_deleted",
                        )));
                        if let (Some(repo), Some(branch)) =
                            (self.selected_repo().cloned(), self.selected_branch.clone())
                        {
                            self.load_tree(Arc::clone(service), repo.owner, repo.name, branch);
                        }
                    }
                    Err(err) => {
                        self.banner = Some(ManagerBanner::Error(explain_account_error(&err)));
                        self.auth_errors.push(err);
                    }
                }
            }
            ManagerEvent::FileDownloaded { generation, result } => {
                if generation != self.generation {
                    return;
                }
                self.busy = false;
                match result {
                    Ok(saved) => {
                        self.banner = Some(ManagerBanner::Success(format!(
                            "{}: {}",
                            i18n::tr("github_manager.files_downloaded"),
                            saved.display()
                        )));
                    }
                    Err(err) => {
                        self.banner = Some(ManagerBanner::Error(err));
                    }
                }
            }
            ManagerEvent::LocalGitLoaded {
                generation,
                target,
                result,
            } => {
                if generation != self.generation || self.local_target.as_ref() != Some(&target) {
                    return;
                }
                self.git_loading = false;
                match result {
                    Ok(snap) => {
                        self.is_git_repo = Some(snap.is_git_repo);
                        self.git_status = snap.status;
                        self.git_branches = snap.branches;
                        self.git_log = snap.log;
                        let remote = self
                            .git_status
                            .as_ref()
                            .and_then(|s| s.remote_url.as_deref())
                            .map(repo_label);
                        self.folder_repos.insert(target, remote);
                        self.settle_after_status();
                    }
                    Err(err) => {
                        // Unreadable is not the same as "not a repository".
                        self.is_git_repo = None;
                        self.git_status = None;
                        self.banner = Some(ManagerBanner::Error(err));
                    }
                }
            }
            ManagerEvent::FolderReposLoaded { generation, repos } => {
                if generation == self.generation {
                    self.folder_repos.extend(repos);
                }
            }
            ManagerEvent::DiffLoaded {
                generation,
                path,
                result,
            } => {
                if generation != self.generation
                    || self.selected_diff_file.as_deref() != Some(path.as_str())
                {
                    return;
                }
                match result {
                    Ok(diff) => self.diff_preview = Some(diff),
                    Err(err) => self.banner = Some(ManagerBanner::Error(err)),
                }
            }
            ManagerEvent::GitActionDone {
                generation,
                banner,
                consumed,
                auth_error,
            } => {
                if generation != self.generation {
                    return;
                }
                self.busy = false;
                if let Some(err) = auth_error {
                    self.auth_errors.push(err);
                }
                if matches!(banner, ManagerBanner::Success(_)) {
                    match consumed {
                        ConsumedInput::None => {}
                        ConsumedInput::CommitMessage => {
                            self.sync_commit_msg = TextEdit::default();
                        }
                        ConsumedInput::BranchName => {
                            self.new_branch_name = TextEdit::default();
                        }
                    }
                }
                self.banner = Some(banner);
                self.refresh_local_git();
            }
            ManagerEvent::OverwritePreviewed {
                generation,
                result,
                auth_error,
            } => {
                if generation != self.generation {
                    return;
                }
                self.busy = false;
                if let Some(err) = auth_error {
                    self.auth_errors.push(err);
                }
                match result {
                    Ok(preview) => {
                        self.overwrite_preview = Some(preview);
                        self.overwrite_confirm_branch = TextEdit::default();
                    }
                    Err(err) => {
                        self.banner = Some(ManagerBanner::Error(err));
                    }
                }
            }
            ManagerEvent::OverwriteApplied {
                generation,
                result,
                auth_error,
            } => {
                if generation != self.generation {
                    return;
                }
                self.busy = false;
                if let Some(err) = auth_error {
                    self.auth_errors.push(err);
                }
                match result {
                    Ok(applied) => {
                        self.show_sync_panel(SyncPanel::Changes);
                        let msg = if let Some(backup) = applied.backup_ref {
                            i18n::tr_fmt!("github_manager.sync_backup_created", backup => &backup)
                        } else {
                            i18n::tr("github_manager.done_overwritten")
                        };
                        self.banner = Some(ManagerBanner::Success(msg));
                        self.refresh_local_git();
                    }
                    Err(err) => {
                        self.banner = Some(ManagerBanner::Error(err));
                    }
                }
            }
            ManagerEvent::MergePreviewed { generation, result } => {
                if generation != self.generation {
                    return;
                }
                self.busy = false;
                match result {
                    Ok(preview) => self.merge_preview = Some(preview),
                    Err(err) => self.banner = Some(ManagerBanner::Error(err)),
                }
            }
            ManagerEvent::MergeFinished { generation, result } => {
                if generation != self.generation {
                    return;
                }
                self.busy = false;
                self.show_sync_panel(SyncPanel::Changes);
                match result {
                    Ok(MergeOutcome::AlreadyUpToDate) => {
                        self.banner = Some(ManagerBanner::Info(i18n::tr(
                            "github_manager.git_merge_up_to_date",
                        )));
                    }
                    Ok(MergeOutcome::FastForward { .. } | MergeOutcome::Merged { .. }) => {
                        self.banner = Some(ManagerBanner::Success(i18n::tr(
                            "github_manager.done_merged",
                        )));
                    }
                    Ok(MergeOutcome::Conflicts { files }) => {
                        self.banner = Some(ManagerBanner::Warning(
                            i18n::tr_fmt!("github_manager.git_merge_conflicts", count => files.len()),
                        ));
                    }
                    Err(err) => {
                        self.banner = Some(ManagerBanner::Error(err));
                    }
                }
                self.refresh_local_git();
            }
        }
    }
}
