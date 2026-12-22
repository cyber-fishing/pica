//! Branch management, merge preview/execution, conflict resolution, commit log,
//! and revert operations.

use crate::cancel::CancelToken;
use crate::error::GitError;
use crate::repo::Repo;
use crate::run::Kind;

use super::parse::{parse_branches, parse_merge_tree_conflicts};
use super::{
    BranchInfo, CommitSummary, ConflictResolution, MergeOutcome, MergePreview,
    validate_branch_name, validate_commit_sha, validate_ref_name, validate_repo_path,
};

impl Repo {
    /// Lists all local (`refs/heads/*`) and remote-tracking (`refs/remotes/*`)
    /// branches, excluding symbolic remote HEAD pointers.
    ///
    /// # Errors
    ///
    /// [`GitError::UnsafeRepoConfig`] and any git errors.
    pub fn list_branches(&self, cancel: &CancelToken) -> Result<Vec<BranchInfo>, GitError> {
        self.ensure_safe_config(cancel)?;
        let call = self.call(
            Kind::Read,
            [
                "for-each-ref",
                "--format=%(refname)%09%(refname:short)%09%(HEAD)%09%(upstream:short)%09%(objectname:short)",
                "refs/heads",
                "refs/remotes",
            ],
        );
        let output = self.config.run_ok("for-each-ref", &call, cancel)?;
        Ok(parse_branches(&output.text()))
    }

    /// Creates a new local branch `name` at `start_point` (or `HEAD`),
    /// optionally checking it out immediately.
    ///
    /// # Errors
    ///
    /// [`GitError::InvalidArgument`], [`GitError::UnsafeRepoConfig`],
    /// [`GitError::Busy`], and any git errors.
    pub fn create_branch(
        &self,
        name: &str,
        start_point: Option<&str>,
        checkout: bool,
        cancel: &CancelToken,
    ) -> Result<(), GitError> {
        validate_branch_name(name)?;
        if let Some(sp) = start_point {
            validate_ref_name(sp)?;
        }
        self.ensure_safe_config(cancel)?;
        let _writer = self.begin_write()?;
        let mut call = if checkout {
            self.call(Kind::Write, ["checkout", "--quiet", "-b", name])
        } else {
            self.call(Kind::Write, ["branch", "--quiet", name])
        };
        if let Some(sp) = start_point {
            call.args.push(sp.into());
        }
        let label = if checkout { "checkout" } else { "branch" };
        self.config.run_ok(label, &call, cancel)?;
        Ok(())
    }

    /// Checks out an existing local branch `name`.
    ///
    /// # Errors
    ///
    /// [`GitError::InvalidArgument`], [`GitError::UnsafeRepoConfig`],
    /// [`GitError::Busy`], and any git errors.
    pub fn checkout_branch(&self, name: &str, cancel: &CancelToken) -> Result<(), GitError> {
        validate_branch_name(name)?;
        self.ensure_safe_config(cancel)?;
        let _writer = self.begin_write()?;
        let call = self.call(Kind::Write, ["checkout", "--quiet", name]);
        self.config.run_ok("checkout", &call, cancel)?;
        Ok(())
    }

    /// Deletes local branch `name` (`-d`, or `-D` when `force` is `true`).
    ///
    /// # Errors
    ///
    /// [`GitError::InvalidArgument`], [`GitError::UnsafeRepoConfig`],
    /// [`GitError::Busy`], and any git errors.
    pub fn delete_branch(
        &self,
        name: &str,
        force: bool,
        cancel: &CancelToken,
    ) -> Result<(), GitError> {
        validate_branch_name(name)?;
        self.ensure_safe_config(cancel)?;
        let _writer = self.begin_write()?;
        let flag = if force { "-D" } else { "-d" };
        let call = self.call(Kind::Write, ["branch", "--quiet", flag, "--", name]);
        self.config.run_ok("branch", &call, cancel)?;
        Ok(())
    }

    /// Dry-runs merging `source` into `HEAD` using `git merge-tree --write-tree`
    /// without modifying the working tree or index.
    ///
    /// # Errors
    ///
    /// [`GitError::InvalidArgument`], [`GitError::UnsafeRepoConfig`], and any
    /// git errors.
    pub fn preview_merge(
        &self,
        source: &str,
        cancel: &CancelToken,
    ) -> Result<MergePreview, GitError> {
        validate_ref_name(source)?;
        self.ensure_safe_config(cancel)?;
        let target = self
            .current_branch_name(cancel)?
            .unwrap_or_else(|| "HEAD".to_owned());
        let source_sha = self.rev_parse_commit(source, cancel)?;

        if self.is_ancestor(&source_sha, "HEAD", cancel)? {
            return Ok(MergePreview {
                source: source.to_owned(),
                target,
                clean: true,
                already_up_to_date: true,
                conflicts: Vec::new(),
            });
        }

        let call = self.call(
            Kind::Read,
            [
                "merge-tree",
                "--write-tree",
                "--name-only",
                "--no-messages",
                "-z",
                "HEAD",
                &source_sha,
            ],
        );
        let output = self.config.run(&call, cancel)?;
        match output.code {
            Some(0) => Ok(MergePreview {
                source: source.to_owned(),
                target,
                clean: true,
                already_up_to_date: false,
                conflicts: Vec::new(),
            }),
            Some(1) => {
                let conflicts = parse_merge_tree_conflicts(&output.stdout);
                Ok(MergePreview {
                    source: source.to_owned(),
                    target,
                    clean: false,
                    already_up_to_date: false,
                    conflicts,
                })
            }
            _ => Err(GitError::from_failure(
                "merge-tree",
                output.code,
                &output.stderr,
            )),
        }
    }

    /// Merges `source` into the current branch. Conflicts are returned as
    /// [`MergeOutcome::Conflicts`] without returning an error.
    ///
    /// # Errors
    ///
    /// [`GitError::InvalidArgument`], [`GitError::UnsafeRepoConfig`],
    /// [`GitError::Busy`], and any git errors.
    pub fn merge_branch(
        &self,
        source: &str,
        cancel: &CancelToken,
    ) -> Result<MergeOutcome, GitError> {
        validate_ref_name(source)?;
        self.ensure_safe_config(cancel)?;
        let _writer = self.begin_write()?;
        self.merge_ref_locked(source, cancel)
    }

    /// Resolves a conflicted file using `Ours`, `Theirs`, or `MarkResolved` and
    /// stages the resolution.
    ///
    /// # Errors
    ///
    /// [`GitError::InvalidArgument`], [`GitError::UnsafeRepoConfig`],
    /// [`GitError::Busy`], and any git errors.
    pub fn resolve_conflict(
        &self,
        path: &str,
        resolution: ConflictResolution,
        cancel: &CancelToken,
    ) -> Result<(), GitError> {
        validate_repo_path(path)?;
        self.ensure_safe_config(cancel)?;
        let _writer = self.begin_write()?;
        match resolution {
            ConflictResolution::Ours => {
                let checkout = self.call_at_root(Kind::Write, ["checkout", "--ours", "--", path]);
                let out = self.config.run(&checkout, cancel)?;
                if !out.success() {
                    if out.stderr.contains("does not have our version") {
                        let rm = self
                            .call_at_root(Kind::Write, ["rm", "--force", "--quiet", "--", path]);
                        self.config.run_ok("rm", &rm, cancel)?;
                        return Ok(());
                    }
                    return Err(GitError::from_failure("checkout", out.code, &out.stderr));
                }
                let add = self.call_at_root(Kind::Write, ["add", "-A", "--", path]);
                self.config.run_ok("add", &add, cancel)?;
            }
            ConflictResolution::Theirs => {
                let checkout = self.call_at_root(Kind::Write, ["checkout", "--theirs", "--", path]);
                let out = self.config.run(&checkout, cancel)?;
                if !out.success() {
                    if out.stderr.contains("does not have their version") {
                        let rm = self
                            .call_at_root(Kind::Write, ["rm", "--force", "--quiet", "--", path]);
                        self.config.run_ok("rm", &rm, cancel)?;
                        return Ok(());
                    }
                    return Err(GitError::from_failure("checkout", out.code, &out.stderr));
                }
                let add = self.call_at_root(Kind::Write, ["add", "-A", "--", path]);
                self.config.run_ok("add", &add, cancel)?;
            }
            ConflictResolution::MarkResolved => {
                let add = self.call_at_root(Kind::Write, ["add", "-A", "--", path]);
                self.config.run_ok("add", &add, cancel)?;
            }
        }
        Ok(())
    }

    /// Aborts an in-progress merge (`git merge --abort`).
    ///
    /// # Errors
    ///
    /// [`GitError::UnsafeRepoConfig`], [`GitError::Busy`], and any git errors.
    pub fn abort_merge(&self, cancel: &CancelToken) -> Result<(), GitError> {
        self.ensure_safe_config(cancel)?;
        let _writer = self.begin_write()?;
        let call = self.call(Kind::Write, ["merge", "--abort"]);
        self.config.run_ok("merge", &call, cancel)?;
        Ok(())
    }

    /// Returns up to `limit` recent commits reachable from `HEAD`. Returns an
    /// empty list for an unborn repository or when `limit == 0`.
    ///
    /// # Errors
    ///
    /// [`GitError::UnsafeRepoConfig`] and any git errors.
    pub fn log(&self, limit: usize, cancel: &CancelToken) -> Result<Vec<CommitSummary>, GitError> {
        self.ensure_safe_config(cancel)?;
        if limit == 0 || self.head_sha(cancel)?.is_none() {
            return Ok(Vec::new());
        }
        self.log_range("HEAD", limit, cancel)
    }

    /// Creates a new commit reverting `sha` (`git revert --no-edit`) and
    /// returns the resulting commit SHA.
    ///
    /// # Errors
    ///
    /// [`GitError::InvalidArgument`], [`GitError::UnsafeRepoConfig`],
    /// [`GitError::Busy`], and any git errors.
    pub fn revert_commit(&self, sha: &str, cancel: &CancelToken) -> Result<String, GitError> {
        validate_commit_sha(sha)?;
        self.ensure_safe_config(cancel)?;
        let _writer = self.begin_write()?;
        let (name, email) = self.identity_with_fallback(cancel)?;
        let call = self.call(
            Kind::Write,
            [
                "-c",
                &format!("user.name={name}"),
                "-c",
                &format!("user.email={email}"),
                "revert",
                "--no-edit",
                sha,
            ],
        );
        self.config.run_ok("revert", &call, cancel)?;
        self.head_sha_required(cancel)
    }
}
