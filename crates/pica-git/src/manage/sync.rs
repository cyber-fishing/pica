//! Workspace status, diff, fetch, commit, pull-merge, push, and protected
//! overwrite / backup operations.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::auth::{Direction, HttpsAuth};
use crate::cancel::CancelToken;
use crate::error::GitError;
use crate::push::Lease;
use crate::repo::Repo;
use crate::run::Kind;

use super::parse::{parse_nul_list, parse_porcelain_v2};
use super::{
    CLEAN_EXCLUDES, DIFF_MAX_BYTES, MergeOutcome, OVERWRITE_LOG_LIMIT, OverwriteDirection,
    OverwritePreview, OverwriteResult, WorkspaceGitStatus, is_clean_excluded, validate_branch_name,
    validate_commit_message, validate_lease_base, validate_remote_name, validate_repo_path,
};

/// RAII cleanup guard for the temporary index file used during backup commits.
struct TempIndexGuard(PathBuf);

impl Drop for TempIndexGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl Repo {
    /// Returns the current workspace Git status (branch, upstream, ahead/behind,
    /// changed/untracked/conflicted files, merge state, and redacted remote URL).
    ///
    /// # Errors
    ///
    /// [`GitError::UnsafeRepoConfig`], [`GitError::UnexpectedOutput`], and any
    /// [`GitError`] from running git.
    pub fn status(&self, cancel: &CancelToken) -> Result<WorkspaceGitStatus, GitError> {
        self.ensure_safe_config(cancel)?;
        let call = self.call(
            Kind::Read,
            [
                "status",
                "--porcelain=v2",
                "--branch",
                "-z",
                "--untracked-files=all",
            ],
        );
        let output = self.config.run_ok("status", &call, cancel)?;
        let mut status = parse_porcelain_v2(&output.stdout)?;
        status.is_merging = self.git_dir.join("MERGE_HEAD").exists();

        let remotes = self.remotes(cancel)?;
        let tracked_remote = match &status.branch {
            Some(branch) => self.branch_remote(branch, cancel)?,
            None => None,
        };
        let remote_name = tracked_remote
            .or_else(|| {
                status.upstream.as_deref().and_then(|upstream| {
                    remotes
                        .iter()
                        .filter(|r| {
                            upstream
                                .strip_prefix(&r.name)
                                .is_some_and(|rest| rest.starts_with('/'))
                        })
                        .max_by_key(|r| r.name.len())
                        .map(|r| r.name.clone())
                })
            })
            .or_else(|| {
                remotes
                    .iter()
                    .find(|r| r.name == "origin")
                    .map(|r| r.name.clone())
            })
            .or_else(|| (remotes.len() == 1).then(|| remotes[0].name.clone()));

        if let Some(name) = remote_name {
            let url = remotes
                .iter()
                .find(|r| r.name == name)
                .map(|r| r.url.clone());
            status.remote_name = Some(name);
            status.remote_url = url;
        }

        Ok(status)
    }

    /// Returns the unified diff for the workspace or a single file, bounded to
    /// 512 KiB so very large diffs cannot exhaust memory.
    ///
    /// # Errors
    ///
    /// [`GitError::InvalidArgument`] for an invalid path,
    /// [`GitError::UnsafeRepoConfig`], and any [`GitError`] from running git.
    pub fn diff(
        &self,
        path: Option<&str>,
        staged: bool,
        cancel: &CancelToken,
    ) -> Result<String, GitError> {
        if let Some(target) = path {
            validate_repo_path(target)?;
        }
        self.ensure_safe_config(cancel)?;
        let mut call = self
            .call_at_root(Kind::Read, ["diff", "--no-ext-diff", "--no-color"])
            .limit(DIFF_MAX_BYTES);
        if staged {
            call.args.push("--cached".into());
        }
        if let Some(target) = path {
            call.args.push("--".into());
            call.args.push(target.into());
        }
        let output = self.config.run_ok("diff", &call, cancel)?;
        let mut text = output.text();
        if output.truncated {
            text.push_str("\n... [diff truncated]\n");
        }
        Ok(text)
    }

    /// Fetches updates from `remote`, pruning deleted remote-tracking branches.
    ///
    /// # Errors
    ///
    /// [`GitError::InvalidArgument`], [`GitError::UnsafeRepoConfig`],
    /// [`GitError::Busy`], [`GitError::AuthenticationNeeded`], and any git errors.
    pub fn fetch(
        &self,
        remote: &str,
        auth: Option<&HttpsAuth>,
        cancel: &CancelToken,
    ) -> Result<(), GitError> {
        validate_remote_name(remote)?;
        self.ensure_safe_config(cancel)?;
        let _writer = self.begin_write()?;
        let url = self.remote_fetch_url(remote, cancel)?;
        let call = self.call(Kind::Network, ["fetch", "--quiet", "--prune", "--", remote]);
        let call = self.apply_direct_auth(call, &url, Direction::Fetch, auth, cancel)?;
        self.config.run_ok("fetch", &call, cancel)?;
        Ok(())
    }

    /// Stages either the specified `paths` or all workspace changes (`None`)
    /// and creates a commit with `message`, falling back to
    /// `Pica <pica@localhost>` when `user.name` / `user.email` are unset.
    /// Returns the resulting commit SHA.
    ///
    /// With `paths`, the commit holds exactly those repository-relative paths:
    /// changes staged elsewhere stay staged and are left out. Git does not allow
    /// that while a merge is in progress, so pass `None` to conclude a merge.
    ///
    /// # Errors
    ///
    /// [`GitError::InvalidArgument`], [`GitError::UnsafeRepoConfig`],
    /// [`GitError::Busy`], and any git errors (including nothing to commit).
    pub fn stage_and_commit(
        &self,
        paths: Option<&[String]>,
        message: &str,
        cancel: &CancelToken,
    ) -> Result<String, GitError> {
        validate_commit_message(message)?;
        if let Some(list) = paths {
            if list.is_empty() {
                return Err(GitError::InvalidArgument(
                    "paths list cannot be empty".to_owned(),
                ));
            }
            for path in list {
                validate_repo_path(path)?;
            }
        }
        self.ensure_safe_config(cancel)?;
        let _writer = self.begin_write()?;

        match paths {
            Some(list) => {
                // `add` rejects a path that is gone from both the index and the disk (an
                // already staged deletion); `commit --only` below records those itself.
                let mut add = self.call_at_root(Kind::Write, ["add", "-A", "--"]);
                let fixed = add.args.len();
                for path in list {
                    if self.root.join(path).symlink_metadata().is_ok() {
                        add.args.push(path.into());
                    }
                }
                if add.args.len() > fixed {
                    self.config.run_ok("add", &add, cancel)?;
                }
            }
            None => {
                let add = self.call(Kind::Write, ["add", "-A"]);
                self.config.run_ok("add", &add, cancel)?;
            }
        }

        let (name, email) = self.identity_with_fallback(cancel)?;
        let mut commit = self.call_at_root(
            Kind::Write,
            [
                "-c",
                &format!("user.name={name}"),
                "-c",
                &format!("user.email={email}"),
                "commit",
                "--quiet",
                "-m",
                message,
            ],
        );
        if let Some(list) = paths {
            commit.args.push("--only".into());
            commit.args.push("--".into());
            commit.args.extend(list.iter().map(Into::into));
        }
        self.config.run_ok("commit", &commit, cancel)?;
        self.head_sha_required(cancel)
    }

    /// Fetches `remote/branch` and merges it into the current branch. Conflicts
    /// are returned cleanly as [`MergeOutcome::Conflicts`] rather than failing.
    ///
    /// # Errors
    ///
    /// [`GitError::InvalidArgument`], [`GitError::UnsafeRepoConfig`],
    /// [`GitError::Busy`], [`GitError::AuthenticationNeeded`], and any git errors.
    pub fn pull_merge(
        &self,
        remote: &str,
        branch: &str,
        auth: Option<&HttpsAuth>,
        cancel: &CancelToken,
    ) -> Result<MergeOutcome, GitError> {
        validate_remote_name(remote)?;
        validate_branch_name(branch)?;
        self.ensure_safe_config(cancel)?;
        let _writer = self.begin_write()?;
        let _ = self.fetch_remote_branch(remote, branch, false, auth, cancel)?;
        let remote_ref = format!("refs/remotes/{remote}/{branch}");
        self.merge_ref_locked(&remote_ref, cancel)
    }

    /// Pushes `branch` to `remote`, honoring [`crate::PushCommand`]
    /// (`git push` or `git send-pack`). When `force_with_lease_base` is `Some`,
    /// pushes with `--force-with-lease=refs/heads/<branch>:<base>`.
    ///
    /// # Errors
    ///
    /// [`GitError::InvalidArgument`], [`GitError::UnsafeRepoConfig`],
    /// [`GitError::Busy`], [`GitError::PushRejected`],
    /// [`GitError::PushTransportUnsupported`], [`GitError::AuthenticationNeeded`],
    /// and any git errors.
    pub fn push_branch(
        &self,
        remote: &str,
        branch: &str,
        force_with_lease_base: Option<&str>,
        auth: Option<&HttpsAuth>,
        cancel: &CancelToken,
    ) -> Result<(), GitError> {
        validate_remote_name(remote)?;
        validate_branch_name(branch)?;
        if let Some(base) = force_with_lease_base {
            validate_lease_base(base)?;
        }
        self.ensure_safe_config(cancel)?;
        let _writer = self.begin_write()?;
        let url = self.remote_push_url(remote, cancel)?;
        let local_ref = format!("refs/heads/{branch}");
        let commit_sha = match self.rev_parse_optional(&local_ref, cancel)? {
            Some(sha) => sha,
            None => self.head_sha_required(cancel)?,
        };
        let refspec = format!("{commit_sha}:refs/heads/{branch}");
        let lease = force_with_lease_base.map(|base| Lease { branch, base });
        self.push_ref(&url, None, &refspec, lease, auth, cancel)?;
        self.update_remote_tracking_ref(remote, branch, &commit_sha, cancel)?;
        Ok(())
    }

    /// Fetches `remote/branch` and previews what overwriting the local workspace
    /// with it would change or discard, including whether the remote branch
    /// contains published site artifacts (`is_artifact_branch`).
    ///
    /// # Errors
    ///
    /// [`GitError::InvalidArgument`], [`GitError::UnsafeRepoConfig`],
    /// [`GitError::Busy`], [`GitError::AuthenticationNeeded`], and any git errors.
    pub fn preview_remote_overwrite_local(
        &self,
        remote: &str,
        branch: &str,
        auth: Option<&HttpsAuth>,
        cancel: &CancelToken,
    ) -> Result<OverwritePreview, GitError> {
        validate_remote_name(remote)?;
        validate_branch_name(branch)?;
        self.ensure_safe_config(cancel)?;
        let _writer = self.begin_write()?;
        let remote_sha = self.fetch_remote_branch(remote, branch, true, auth, cancel)?;
        let local_sha = self.head_sha(cancel)?;
        let is_artifact_branch = match &remote_sha {
            Some(sha) => self.check_artifact_branch(branch, sha, cancel)?,
            None => branch == "gh-pages",
        };

        let mut affected_set = BTreeSet::new();
        if let Some(ref rsha) = remote_sha {
            let diff_call = self.call(Kind::Read, ["diff", "--name-only", "-z", rsha.as_str()]);
            let diff_out = self.config.run_ok("diff", &diff_call, cancel)?;
            for path in parse_nul_list(&diff_out.stdout) {
                affected_set.insert(path);
            }
            let untracked_call = self.call(
                Kind::Read,
                ["ls-files", "--others", "--exclude-standard", "-z"],
            );
            let untracked_out = self.config.run_ok("ls-files", &untracked_call, cancel)?;
            for path in parse_nul_list(&untracked_out.stdout) {
                if !is_clean_excluded(&path) {
                    affected_set.insert(path);
                }
            }
        }

        let discarded_commits = match (&local_sha, &remote_sha) {
            (Some(_), Some(rsha)) => {
                self.log_range(&format!("{rsha}..HEAD"), OVERWRITE_LOG_LIMIT, cancel)?
            }
            _ => Vec::new(),
        };

        Ok(OverwritePreview {
            direction: OverwriteDirection::RemoteToLocal,
            remote: remote.to_owned(),
            branch: branch.to_owned(),
            local_sha,
            remote_sha,
            affected_files: affected_set.into_iter().collect(),
            discarded_commits,
            is_artifact_branch,
        })
    }

    /// Overwrites the local branch and working tree with `remote/branch`.
    ///
    /// Refuses with [`GitError::ArtifactBranchOverwriteRefused`] when the remote
    /// branch is `gh-pages` or contains `.pica-published` / `.pica-root`.
    /// When `create_backup` is `true`, creates a backup commit under
    /// `refs/pica-backups/<unix_secs>` preserving `HEAD` plus all uncommitted
    /// and untracked files via a temporary index before resetting.
    ///
    /// # Errors
    ///
    /// [`GitError::ArtifactBranchOverwriteRefused`], [`GitError::InvalidArgument`],
    /// [`GitError::UnsafeRepoConfig`], [`GitError::Busy`],
    /// [`GitError::AuthenticationNeeded`], and any git errors.
    pub fn apply_remote_overwrite_local(
        &self,
        remote: &str,
        branch: &str,
        create_backup: bool,
        auth: Option<&HttpsAuth>,
        cancel: &CancelToken,
    ) -> Result<OverwriteResult, GitError> {
        validate_remote_name(remote)?;
        validate_branch_name(branch)?;
        self.ensure_safe_config(cancel)?;
        let _writer = self.begin_write()?;
        let remote_sha = self
            .fetch_remote_branch(remote, branch, false, auth, cancel)?
            .ok_or_else(|| {
                GitError::UnexpectedOutput(format!("remote branch `{remote}/{branch}` not found"))
            })?;

        if self.check_artifact_branch(branch, &remote_sha, cancel)? {
            return Err(GitError::ArtifactBranchOverwriteRefused {
                branch: branch.to_owned(),
            });
        }

        let backup_ref = if create_backup {
            Some(self.create_workspace_backup(cancel)?)
        } else {
            None
        };

        let reset = self.call(Kind::Write, ["reset", "--hard", "--quiet", &remote_sha]);
        self.config.run_ok("reset", &reset, cancel)?;

        let mut clean = self.call(Kind::Write, ["clean", "-fd", "--quiet"]);
        for exclude in CLEAN_EXCLUDES {
            clean.args.push("-e".into());
            clean.args.push(exclude.into());
        }
        self.config.run_ok("clean", &clean, cancel)?;

        Ok(OverwriteResult {
            direction: OverwriteDirection::RemoteToLocal,
            target_sha: remote_sha,
            backup_ref,
        })
    }

    /// Fetches `remote/branch` and previews what force-pushing local `HEAD` to
    /// `remote/branch` would change or discard on the remote.
    ///
    /// # Errors
    ///
    /// [`GitError::InvalidArgument`], [`GitError::UnsafeRepoConfig`],
    /// [`GitError::Busy`], [`GitError::AuthenticationNeeded`], and any git errors.
    pub fn preview_local_overwrite_remote(
        &self,
        remote: &str,
        branch: &str,
        auth: Option<&HttpsAuth>,
        cancel: &CancelToken,
    ) -> Result<OverwritePreview, GitError> {
        validate_remote_name(remote)?;
        validate_branch_name(branch)?;
        self.ensure_safe_config(cancel)?;
        let _writer = self.begin_write()?;
        let remote_sha = self.fetch_remote_branch(remote, branch, true, auth, cancel)?;
        let local_sha = self.head_sha(cancel)?;
        let is_artifact_branch = match &remote_sha {
            Some(sha) => self.check_artifact_branch(branch, sha, cancel)?,
            None => branch == "gh-pages",
        };

        let affected_files = match (&local_sha, &remote_sha) {
            (Some(_), Some(rsha)) => {
                let diff = self.call(Kind::Read, ["diff", "--name-only", "-z", rsha, "HEAD"]);
                let out = self.config.run_ok("diff", &diff, cancel)?;
                let mut files = parse_nul_list(&out.stdout);
                files.sort();
                files
            }
            (Some(_), None) => {
                let tree = self.call(Kind::Read, ["ls-tree", "-r", "--name-only", "-z", "HEAD"]);
                let out = self.config.run_ok("ls-tree", &tree, cancel)?;
                let mut files = parse_nul_list(&out.stdout);
                files.sort();
                files
            }
            _ => Vec::new(),
        };

        let discarded_commits = match (&local_sha, &remote_sha) {
            (Some(_), Some(rsha)) => {
                self.log_range(&format!("HEAD..{rsha}"), OVERWRITE_LOG_LIMIT, cancel)?
            }
            _ => Vec::new(),
        };

        Ok(OverwritePreview {
            direction: OverwriteDirection::LocalToRemote,
            remote: remote.to_owned(),
            branch: branch.to_owned(),
            local_sha,
            remote_sha,
            affected_files,
            discarded_commits,
            is_artifact_branch,
        })
    }

    /// Force-pushes local `HEAD` to `remote/branch` with a compare-and-swap
    /// lease (`--force-with-lease=refs/heads/<branch>:<expected_remote_sha>`),
    /// honoring [`crate::PushCommand`] (`git push` or `git send-pack`).
    ///
    /// # Errors
    ///
    /// [`GitError::InvalidArgument`], [`GitError::UnsafeRepoConfig`],
    /// [`GitError::Busy`], [`GitError::PushRejected`] if the remote moved since
    /// preview, [`GitError::PushTransportUnsupported`],
    /// [`GitError::AuthenticationNeeded`], and any git errors.
    pub fn apply_local_overwrite_remote(
        &self,
        remote: &str,
        branch: &str,
        expected_remote_sha: &str,
        auth: Option<&HttpsAuth>,
        cancel: &CancelToken,
    ) -> Result<OverwriteResult, GitError> {
        validate_remote_name(remote)?;
        validate_branch_name(branch)?;
        validate_lease_base(expected_remote_sha)?;
        self.ensure_safe_config(cancel)?;
        let _writer = self.begin_write()?;
        let local_sha = self.head_sha_required(cancel)?;
        let url = self.remote_push_url(remote, cancel)?;
        let refspec = format!("{local_sha}:refs/heads/{branch}");
        let lease = Some(Lease {
            branch,
            base: expected_remote_sha,
        });
        self.push_ref(&url, None, &refspec, lease, auth, cancel)?;
        self.update_remote_tracking_ref(remote, branch, &local_sha, cancel)?;
        Ok(OverwriteResult {
            direction: OverwriteDirection::LocalToRemote,
            target_sha: local_sha,
            backup_ref: None,
        })
    }

    fn check_artifact_branch(
        &self,
        branch: &str,
        remote_sha: &str,
        cancel: &CancelToken,
    ) -> Result<bool, GitError> {
        if branch == "gh-pages" {
            return Ok(true);
        }
        let call = self.call(
            Kind::Read,
            ["ls-tree", "-r", "--name-only", "-z", remote_sha],
        );
        let output = self.config.run_ok("ls-tree", &call, cancel)?;
        let has_marker = parse_nul_list(&output.stdout).into_iter().any(|path| {
            let file_name = path.rsplit('/').next().unwrap_or(&path);
            file_name == ".pica-published" || file_name == ".pica-root"
        });
        Ok(has_marker)
    }

    fn create_workspace_backup(&self, cancel: &CancelToken) -> Result<String, GitError> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let tmp_index_path = self.git_dir.join(format!(
            "pica-backup-index-{}-{}",
            std::process::id(),
            now.as_nanos()
        ));
        let _ = std::fs::remove_file(&tmp_index_path);
        let _guard = TempIndexGuard(tmp_index_path.clone());

        let mut add = self.call(Kind::Write, ["add", "-A"]);
        add.env.push((
            OsString::from("GIT_INDEX_FILE"),
            tmp_index_path.clone().into(),
        ));
        self.config.run_ok("add", &add, cancel)?;

        let mut write_tree = self.call(Kind::Read, ["write-tree"]);
        write_tree.env.push((
            OsString::from("GIT_INDEX_FILE"),
            tmp_index_path.clone().into(),
        ));
        let tree_id = self
            .config
            .run_ok("write-tree", &write_tree, cancel)?
            .text()
            .trim()
            .to_owned();

        let (name, email) = self.identity_with_fallback(cancel)?;
        let head = self.head_sha(cancel)?;
        let mut commit_args = vec![
            "-c".to_owned(),
            format!("user.name={name}"),
            "-c".to_owned(),
            format!("user.email={email}"),
            "commit-tree".to_owned(),
            tree_id,
        ];
        if let Some(parent) = head {
            commit_args.push("-p".to_owned());
            commit_args.push(parent);
        }
        commit_args.push("-m".to_owned());
        commit_args.push("Pica backup before remote overwrite".to_owned());

        let commit_call = self.call(Kind::Write, commit_args);
        let backup_sha = self
            .config
            .run_ok("commit-tree", &commit_call, cancel)?
            .text()
            .trim()
            .to_owned();

        let base_ref = format!("refs/pica-backups/{}", now.as_secs());
        let mut chosen_ref = base_ref.clone();
        let mut suffix: u32 = 1;
        while self.rev_parse_optional(&chosen_ref, cancel)?.is_some() {
            chosen_ref = format!("{base_ref}-{suffix}");
            suffix += 1;
        }
        let update = self.call(Kind::Write, ["update-ref", &chosen_ref, &backup_sha]);
        self.config.run_ok("update-ref", &update, cancel)?;
        Ok(chosen_ref)
    }
}
