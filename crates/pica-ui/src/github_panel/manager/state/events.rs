use std::sync::Arc;

use pica_git::MergeOutcome;
use pica_github::FileContent;
use rune::TextEdit;

use crate::i18n;

use super::super::super::repo_link::explain_account_error;
use super::super::super::service::GitHubService;
use super::super::{ManagerBanner, ManagerEvent};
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
                        self.repos = repos;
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
                self.sites_loading = false;
                if let Some(err) = auth_error {
                    self.auth_errors.push(err);
                }
                if let Some(summary) = summary {
                    self.sites_pages = Some(summary);
                }
                match result {
                    Ok(sites) => {
                        self.sites = sites;
                        if self.sites.is_empty() {
                            self.selected_site = None;
                        } else if self.selected_site.is_none_or(|idx| idx >= self.sites.len()) {
                            self.selected_site = Some(0);
                        }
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
                    Ok(()) => {
                        self.banner = Some(ManagerBanner::Success(i18n::tr(
                            "github_manager.files_deleted",
                        )));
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
                match result {
                    Ok(committed) => {
                        self.new_file_mode = false;
                        self.file_commit_msg = TextEdit::default();
                        self.selected_file_path = Some(committed.path.clone());
                        let bytes = self.file_editor.text.as_bytes().to_vec();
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
                            self.selected_file_path = None;
                            self.loaded_file = None;
                            self.file_editor = TextEdit::default();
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
                    }
                    Err(err) => {
                        self.is_git_repo = Some(false);
                        self.banner = Some(ManagerBanner::Error(err));
                    }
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
                refresh_local,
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
                    self.sync_commit_msg = TextEdit::default();
                    self.new_branch_name = TextEdit::default();
                }
                self.banner = Some(banner);
                if refresh_local {
                    self.refresh_local_git();
                }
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
                        self.overwrite_preview = None;
                        self.overwrite_confirm_branch = TextEdit::default();
                        let msg = if let Some(backup) = applied.backup_ref {
                            i18n::tr_fmt!("github_manager.sync_backup_created", backup => &backup)
                        } else {
                            format!(
                                "Updated → {}",
                                &applied.target_sha[..applied.target_sha.len().min(7)]
                            )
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
                self.merge_preview = None;
                match result {
                    Ok(MergeOutcome::AlreadyUpToDate) => {
                        self.banner = Some(ManagerBanner::Info(i18n::tr(
                            "github_manager.git_merge_up_to_date",
                        )));
                    }
                    Ok(MergeOutcome::FastForward { .. } | MergeOutcome::Merged { .. }) => {
                        self.banner = Some(ManagerBanner::Success(i18n::tr(
                            "github_manager.git_merge_clean",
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
