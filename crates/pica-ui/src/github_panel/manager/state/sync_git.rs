use std::sync::Arc;

use pica_git::{ConflictResolution, MergeOutcome, OverwriteDirection};

use crate::i18n;

use super::super::super::service::GitHubService;
use super::super::ops;
use super::super::unpublish::{Unpublish, unpublish};
use super::super::{
    ConsumedInput, ManagerBanner, ManagerEvent, PendingConfirm, SyncPanel, SyncPrimary,
};
use super::GitHubManagerState;

impl GitHubManagerState {
    // -----------------------------------------------------------------------
    // Local Git Operations
    // -----------------------------------------------------------------------

    pub(super) fn refresh_local_git(&mut self) {
        let Some(target) = self.local_target.clone() else {
            self.is_git_repo = Some(false);
            self.git_status = None;
            self.git_branches.clear();
            self.git_log.clear();
            return;
        };
        self.git_loading = true;
        let generation = self.generation;
        let push_command = self.push_command();
        let cancel = self.cancel.clone();
        let _ = self.events.spawn_send("gh-mgr-local-git", move || {
            let result = ops::load_local_git_snapshot(&target, push_command, &cancel);
            ManagerEvent::LocalGitLoaded {
                generation,
                target,
                result,
            }
        });
    }

    pub(super) fn load_folder_repos(&mut self) {
        let Some(context) = &self.context else {
            return;
        };
        let folders = context.known_workspaces.clone();
        let generation = self.generation;
        let push_command = self.push_command();
        let cancel = self.cancel.clone();
        let _ = self.events.spawn_send("gh-mgr-folder-repos", move || {
            ManagerEvent::FolderReposLoaded {
                generation,
                repos: ops::load_folder_repos(folders, push_command, &cancel),
            }
        });
    }

    pub(in super::super) fn load_diff_for_file(&mut self, path: String, staged: bool) {
        let Some(target) = self.local_target.clone() else {
            return;
        };
        self.selected_diff_file = Some(path.clone());
        self.diff_preview = None;
        let generation = self.generation;
        let push_command = self.push_command();
        let cancel = self.cancel.clone();
        let _ = self.events.spawn_send("gh-mgr-diff", move || {
            let result = ops::load_file_diff(&target, push_command, &path, staged, &cancel);
            ManagerEvent::DiffLoaded {
                generation,
                path,
                result,
            }
        });
    }

    pub(in super::super) fn fetch_local(&mut self, service: Arc<dyn GitHubService>) {
        if self.busy {
            return;
        }
        let Some(target) = self.local_target.clone() else {
            return;
        };
        let remote = self
            .git_status
            .as_ref()
            .and_then(|s| s.remote_name.clone())
            .unwrap_or_else(|| "origin".to_owned());
        self.busy = true;
        let generation = self.generation;
        let push_command = self.push_command();
        let cancel = self.cancel.clone();
        let _ = self.events.spawn_send("gh-mgr-fetch", move || {
            let (res, auth_error) =
                ops::git_fetch(service.as_ref(), &target, push_command, &remote, &cancel);
            let banner = match res {
                Ok(()) => ManagerBanner::Info(i18n::tr("github_manager.done_fetched")),
                Err(err) => ManagerBanner::Error(err),
            };
            ManagerEvent::GitActionDone {
                generation,
                banner,
                consumed: ConsumedInput::None,
                auth_error,
            }
        });
    }

    pub(in super::super) fn pull_local(&mut self, service: Arc<dyn GitHubService>) {
        if self.busy {
            return;
        }
        let Some(target) = self.local_target.clone() else {
            return;
        };
        let Some(status) = self.git_status.as_ref() else {
            return;
        };
        let remote = status
            .remote_name
            .clone()
            .unwrap_or_else(|| "origin".to_owned());
        let Some(branch) = status.branch.clone() else {
            return;
        };
        self.busy = true;
        let generation = self.generation;
        let push_command = self.push_command();
        let cancel = self.cancel.clone();
        let _ = self.events.spawn_send("gh-mgr-pull", move || {
            let (res, auth_error) = ops::git_pull(
                service.as_ref(),
                &target,
                push_command,
                &remote,
                &branch,
                &cancel,
            );
            let banner = match res {
                Ok(MergeOutcome::AlreadyUpToDate) => {
                    ManagerBanner::Info(i18n::tr("github_manager.git_merge_up_to_date"))
                }
                Ok(MergeOutcome::FastForward { .. } | MergeOutcome::Merged { .. }) => {
                    ManagerBanner::Success(i18n::tr("github_manager.done_pulled"))
                }
                Ok(MergeOutcome::Conflicts { files }) => ManagerBanner::Warning(
                    i18n::tr_fmt!("github_manager.git_merge_conflicts", count => files.len()),
                ),
                Err(err) => ManagerBanner::Error(err),
            };
            ManagerEvent::GitActionDone {
                generation,
                banner,
                consumed: ConsumedInput::None,
                auth_error,
            }
        });
    }

    pub(in crate::github_panel) fn run_sync_primary(&mut self, service: Arc<dyn GitHubService>) {
        match self.sync_primary() {
            SyncPrimary::Commit { push } => self.commit_and_push_local(true, push, service),
            SyncPrimary::Push => self.commit_and_push_local(false, true, service),
            SyncPrimary::Pull => self.pull_local(service),
            SyncPrimary::UpToDate
            | SyncPrimary::ResolveConflicts
            | SyncPrimary::NoRemote
            | SyncPrimary::NoBranch => {}
        }
    }

    fn commit_and_push_local(&mut self, commit: bool, push: bool, service: Arc<dyn GitHubService>) {
        if self.busy {
            return;
        }
        let Some(target) = self.local_target.clone() else {
            return;
        };
        let Some(status) = self.git_status.as_ref() else {
            return;
        };
        let Some(branch) = status.branch.clone() else {
            return;
        };
        let remote = status.remote_name.clone().filter(|_| push);
        let commit = commit.then(|| {
            let typed = self.sync_commit_msg.text.trim();
            let message = if typed.is_empty() {
                self.default_commit_message()
            } else {
                typed.to_owned()
            };
            // Git concludes a merge only as a whole.
            let paths = (!status.is_merging).then(|| {
                self.included_files()
                    .flat_map(|f| std::iter::once(f.path.clone()).chain(f.orig_path.clone()))
                    .collect::<Vec<_>>()
            });
            ops::CommitRequest { message, paths }
        });
        let consumed = if commit.is_some() {
            ConsumedInput::CommitMessage
        } else {
            ConsumedInput::None
        };
        self.busy = true;
        let generation = self.generation;
        let push_command = self.push_command();
        let cancel = self.cancel.clone();
        let _ = self.events.spawn_send("gh-mgr-commit-push", move || {
            let (res, auth_error) = ops::git_commit_and_push(
                service.as_ref(),
                &target,
                push_command,
                remote.as_deref(),
                &branch,
                commit.as_ref(),
                &cancel,
            );
            let banner = match res {
                Ok(ok) => ManagerBanner::Success(ok),
                Err(err) => ManagerBanner::Error(err),
            };
            ManagerEvent::GitActionDone {
                generation,
                banner,
                consumed,
                auth_error,
            }
        });
    }

    pub(in super::super) fn preview_overwrite(
        &mut self,
        direction: OverwriteDirection,
        service: Arc<dyn GitHubService>,
    ) {
        if self.busy {
            return;
        }
        let Some(target) = self.local_target.clone() else {
            return;
        };
        let Some(status) = self.git_status.as_ref() else {
            return;
        };
        let remote = status
            .remote_name
            .clone()
            .unwrap_or_else(|| "origin".to_owned());
        let Some(branch) = status.branch.clone() else {
            return;
        };
        self.busy = true;
        self.show_sync_panel(SyncPanel::Overwrite);
        let generation = self.generation;
        let push_command = self.push_command();
        let cancel = self.cancel.clone();
        let _ = self.events.spawn_send("gh-mgr-overwrite-preview", move || {
            let (result, auth_error) = ops::git_preview_overwrite(
                service.as_ref(),
                &target,
                push_command,
                &remote,
                &branch,
                direction,
                &cancel,
            );
            ManagerEvent::OverwritePreviewed {
                generation,
                result,
                auth_error,
            }
        });
    }

    /// Returns whether the currently previewed overwrite is allowed to execute.
    #[must_use]
    pub(crate) fn can_execute_overwrite(&self) -> bool {
        let Some(preview) = &self.overwrite_preview else {
            return false;
        };
        if self.busy {
            return false;
        }
        match preview.direction {
            OverwriteDirection::RemoteToLocal => !preview.is_artifact_branch,
            OverwriteDirection::LocalToRemote => {
                self.overwrite_confirm_branch.text.trim() == preview.branch
            }
        }
    }

    pub(crate) fn execute_overwrite(&mut self, service: Arc<dyn GitHubService>) {
        if !self.can_execute_overwrite() {
            if self.overwrite_preview.as_ref().is_some_and(|p| {
                p.direction == OverwriteDirection::RemoteToLocal && p.is_artifact_branch
            }) {
                self.banner = Some(ManagerBanner::Error(i18n::tr(
                    "github_manager.sync_artifact_refused",
                )));
            }
            return;
        }
        let Some(preview) = self.overwrite_preview.clone() else {
            return;
        };
        let Some(target) = self.local_target.clone() else {
            return;
        };
        self.busy = true;
        let generation = self.generation;
        let push_command = self.push_command();
        let cancel = self.cancel.clone();
        let _ = self.events.spawn_send("gh-mgr-overwrite-apply", move || {
            let (result, auth_error) = match preview.direction {
                OverwriteDirection::RemoteToLocal => ops::git_apply_remote_to_local(
                    service.as_ref(),
                    &target,
                    push_command,
                    &preview.remote,
                    &preview.branch,
                    &cancel,
                ),
                OverwriteDirection::LocalToRemote => {
                    let expected = preview.remote_sha.as_deref().unwrap_or("");
                    ops::git_apply_local_to_remote(
                        service.as_ref(),
                        &target,
                        push_command,
                        &preview.remote,
                        &preview.branch,
                        expected,
                        &cancel,
                    )
                }
            };
            ManagerEvent::OverwriteApplied {
                generation,
                result,
                auth_error,
            }
        });
    }

    pub(in super::super) fn create_local_branch(&mut self) {
        if self.busy {
            return;
        }
        let Some(target) = self.local_target.clone() else {
            return;
        };
        let name = self.new_branch_name.text.trim().to_owned();
        if name.is_empty() {
            return;
        }
        self.busy = true;
        let generation = self.generation;
        let push_command = self.push_command();
        let cancel = self.cancel.clone();
        let _ = self.events.spawn_send("gh-mgr-branch-create", move || {
            let banner = match ops::git_create_branch(&target, push_command, &name, &cancel) {
                Ok(()) => ManagerBanner::Success(
                    i18n::tr_fmt!("github_manager.done_branch_created", branch => &name),
                ),
                Err(err) => ManagerBanner::Error(err),
            };
            ManagerEvent::GitActionDone {
                generation,
                banner,
                consumed: ConsumedInput::BranchName,
                auth_error: None,
            }
        });
    }

    pub(in super::super) fn checkout_local_branch(&mut self, name: String) {
        if self.busy {
            return;
        }
        let Some(target) = self.local_target.clone() else {
            return;
        };
        self.busy = true;
        let generation = self.generation;
        let push_command = self.push_command();
        let cancel = self.cancel.clone();
        let _ = self.events.spawn_send("gh-mgr-branch-checkout", move || {
            let banner = match ops::git_checkout_branch(&target, push_command, &name, &cancel) {
                Ok(()) => ManagerBanner::Success(
                    i18n::tr_fmt!("github_manager.done_branch_switched", branch => &name),
                ),
                Err(err) => ManagerBanner::Error(err),
            };
            ManagerEvent::GitActionDone {
                generation,
                banner,
                consumed: ConsumedInput::None,
                auth_error: None,
            }
        });
    }

    pub(in crate::github_panel) fn preview_local_merge(&mut self, source: String) {
        if self.busy {
            return;
        }
        let Some(target) = self.local_target.clone() else {
            return;
        };
        self.busy = true;
        let generation = self.generation;
        let push_command = self.push_command();
        let cancel = self.cancel.clone();
        let _ = self.events.spawn_send("gh-mgr-merge-preview", move || {
            let result = ops::git_preview_merge(&target, push_command, &source, &cancel);
            ManagerEvent::MergePreviewed { generation, result }
        });
    }

    pub(in super::super) fn merge_local_branch(&mut self, source: String) {
        if self.busy {
            return;
        }
        let Some(target) = self.local_target.clone() else {
            return;
        };
        self.busy = true;
        let generation = self.generation;
        let push_command = self.push_command();
        let cancel = self.cancel.clone();
        let _ = self.events.spawn_send("gh-mgr-merge-exec", move || {
            let result = ops::git_merge_branch(&target, push_command, &source, &cancel);
            ManagerEvent::MergeFinished { generation, result }
        });
    }

    pub(in super::super) fn resolve_local_conflict(
        &mut self,
        path: String,
        resolution: ConflictResolution,
    ) {
        if self.busy {
            return;
        }
        let Some(target) = self.local_target.clone() else {
            return;
        };
        self.busy = true;
        let generation = self.generation;
        let push_command = self.push_command();
        let cancel = self.cancel.clone();
        let _ = self.events.spawn_send("gh-mgr-resolve", move || {
            let banner = match ops::git_resolve_conflict(
                &target,
                push_command,
                &path,
                resolution,
                &cancel,
            ) {
                Ok(()) => ManagerBanner::Success(
                    i18n::tr_fmt!("github_manager.done_resolved", path => &path),
                ),
                Err(err) => ManagerBanner::Error(err),
            };
            ManagerEvent::GitActionDone {
                generation,
                banner,
                consumed: ConsumedInput::None,
                auth_error: None,
            }
        });
    }

    pub(in super::super) fn abort_local_merge(&mut self) {
        if self.busy {
            return;
        }
        let Some(target) = self.local_target.clone() else {
            return;
        };
        self.busy = true;
        let generation = self.generation;
        let push_command = self.push_command();
        let cancel = self.cancel.clone();
        let _ = self.events.spawn_send("gh-mgr-abort-merge", move || {
            let banner = match ops::git_abort_merge(&target, push_command, &cancel) {
                Ok(()) => ManagerBanner::Info(i18n::tr("github_manager.done_merge_aborted")),
                Err(err) => ManagerBanner::Error(err),
            };
            ManagerEvent::GitActionDone {
                generation,
                banner,
                consumed: ConsumedInput::None,
                auth_error: None,
            }
        });
    }

    // -----------------------------------------------------------------------
    // Inline Confirmation Execution
    // -----------------------------------------------------------------------

    pub(in crate::github_panel) fn confirm_pending(&mut self, service: Arc<dyn GitHubService>) {
        if self.busy {
            return;
        }
        let Some(pending) = self.confirm.take() else {
            return;
        };
        let generation = self.generation;
        let cache_dir = self.cache_dir();
        let push_command = self.push_command();
        let cancel = self.cancel.clone();

        match pending {
            PendingConfirm::DiscardDraft(exit) => self.discard_draft(exit, service),
            PendingConfirm::ReplaceLocalFile { .. } => self.download_loaded_file(),
            PendingConfirm::DisablePages { owner, name } => {
                self.busy = true;
                let _ = self.events.spawn_send("gh-mgr-disable-pages", move || {
                    let result = ops::disable_repo_pages(service.as_ref(), &owner, &name);
                    ManagerEvent::PagesDisabled { generation, result }
                });
            }
            PendingConfirm::DeleteSite {
                repo_url,
                branch,
                subdir,
                ..
            } => {
                self.busy = true;
                let owner = self.sites_repo_owner.clone();
                let overview = self.overview_builder();
                let _ = self.events.spawn_send("gh-mgr-delete-site", move || {
                    let (result, auth_error) = unpublish(
                        service.as_ref(),
                        &Unpublish {
                            cache_dir: &cache_dir,
                            repo_url: &repo_url,
                            owner: &owner,
                            branch: &branch,
                            subdir: subdir.as_deref(),
                            paths: None,
                            push_command,
                            overview: &overview,
                        },
                        &cancel,
                    );
                    ManagerEvent::SiteDeleted {
                        generation,
                        result,
                        auth_error,
                    }
                });
            }
            PendingConfirm::DeleteSiteFile {
                repo_url,
                branch,
                subdir,
                path,
            } => {
                self.busy = true;
                let owner = self.sites_repo_owner.clone();
                let overview = self.overview_builder();
                let _ = self.events.spawn_send("gh-mgr-delete-site-file", move || {
                    let list = [path];
                    let (result, auth_error) = unpublish(
                        service.as_ref(),
                        &Unpublish {
                            cache_dir: &cache_dir,
                            repo_url: &repo_url,
                            owner: &owner,
                            branch: &branch,
                            subdir: subdir.as_deref(),
                            paths: Some(&list),
                            push_command,
                            overview: &overview,
                        },
                        &cancel,
                    );
                    ManagerEvent::SiteDeleted {
                        generation,
                        result,
                        auth_error,
                    }
                });
            }
            PendingConfirm::DeleteRepoFile {
                owner,
                name,
                branch,
                path,
                sha,
            } => {
                self.busy = true;
                let msg = format!("Delete {path}");
                let _ = self.events.spawn_send("gh-mgr-delete-file", move || {
                    let result = ops::delete_remote_file(
                        service.as_ref(),
                        &owner,
                        &name,
                        &path,
                        &branch,
                        &msg,
                        &sha,
                    );
                    ManagerEvent::FileDeleted {
                        generation,
                        path,
                        result,
                    }
                });
            }
            PendingConfirm::DeleteBranch { name } => {
                let Some(target) = self.local_target.clone() else {
                    return;
                };
                self.busy = true;
                let _ = self.events.spawn_send("gh-mgr-delete-branch", move || {
                    let banner = match ops::git_delete_branch(&target, push_command, &name, &cancel)
                    {
                        Ok(()) => ManagerBanner::Success(
                            i18n::tr_fmt!("github_manager.done_branch_deleted", branch => &name),
                        ),
                        Err(err) => ManagerBanner::Error(err),
                    };
                    ManagerEvent::GitActionDone {
                        generation,
                        banner,
                        consumed: ConsumedInput::None,
                        auth_error: None,
                    }
                });
            }
            PendingConfirm::RevertCommit { sha, short_sha } => {
                let Some(target) = self.local_target.clone() else {
                    return;
                };
                self.busy = true;
                let _ = self.events.spawn_send("gh-mgr-revert", move || {
                    let banner = match ops::git_revert_commit(&target, push_command, &sha, &cancel)
                    {
                        Ok(_) => ManagerBanner::Success(
                            i18n::tr_fmt!("github_manager.done_reverted", commit => &short_sha),
                        ),
                        Err(err) => ManagerBanner::Error(err),
                    };
                    ManagerEvent::GitActionDone {
                        generation,
                        banner,
                        consumed: ConsumedInput::None,
                        auth_error: None,
                    }
                });
            }
        }
    }
}
