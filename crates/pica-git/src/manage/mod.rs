//! Safe workspace Git management operations: status, diff, fetch, commit,
//! pull-merge, push (honoring [`PushCommand`]), protected remote/local
//! overwrites, branch CRUD, merge preview & conflict resolution, log, and
//! revert.
//!
//! Every write operation acquires the single-writer repository lock
//! ([`Repo::begin_write`]), inspects repository-local config via
//! [`Repo::ensure_safe_config`], validates caller-supplied names/paths before
//! invoking git, and passes argument arrays directly to git without a shell.

mod branches;
mod parse;
mod sync;
#[cfg(test)]
mod tests;
mod types;

pub use types::{
    BranchInfo, CommitSummary, ConflictResolution, FileChange, FileChangeKind, MergeOutcome,
    MergePreview, OverwriteDirection, OverwritePreview, OverwriteResult, WorkspaceGitStatus,
};

use crate::auth::{Direction, HttpsAuth};
use crate::cancel::CancelToken;
use crate::error::GitError;
use crate::publish::{remote_url, validate_branch};
use crate::repo::Repo;
use crate::run::Kind;

use parse::{parse_log_output, parse_nul_list};

/// Fallback author identity used when git has no `user.name` / `user.email`.
const FALLBACK_NAME: &str = "Pica";
const FALLBACK_EMAIL: &str = "pica@localhost";
/// Maximum diff payload returned by [`Repo::diff`] (512 KiB).
const DIFF_MAX_BYTES: usize = 512 * 1024;
/// Maximum discarded commits inspected during overwrite previews.
const OVERWRITE_LOG_LIMIT: usize = 200;
/// Paths preserved by `git clean` during a remote-to-local overwrite.
const CLEAN_EXCLUDES: [&str; 3] = [".pica-cache/", ".pica-publish/", ".pica-sync.toml"];

// ---------------------------------------------------------------------------
// Core Repo helpers shared across manage submodules
// ---------------------------------------------------------------------------

impl Repo {
    fn merge_ref_locked(
        &self,
        source_ref: &str,
        cancel: &CancelToken,
    ) -> Result<MergeOutcome, GitError> {
        let before_head = self.head_sha(cancel)?;
        let source_sha = self.rev_parse_commit(source_ref, cancel)?;

        if before_head.as_deref() == Some(source_sha.as_str())
            || (before_head.is_some() && self.is_ancestor(&source_sha, "HEAD", cancel)?)
        {
            return Ok(MergeOutcome::AlreadyUpToDate);
        }

        let is_ff = match &before_head {
            Some(head) => self.is_ancestor(head, &source_sha, cancel)?,
            None => true,
        };

        let (name, email) = self.identity_with_fallback(cancel)?;
        let call = self.call(
            Kind::Write,
            [
                "-c",
                &format!("user.name={name}"),
                "-c",
                &format!("user.email={email}"),
                "merge",
                "--no-edit",
                "--quiet",
                source_ref,
            ],
        );
        let output = self.config.run(&call, cancel)?;
        if output.success() {
            let after_head = self.head_sha_required(cancel)?;
            if before_head.as_deref() == Some(after_head.as_str()) {
                Ok(MergeOutcome::AlreadyUpToDate)
            } else if is_ff {
                Ok(MergeOutcome::FastForward { commit: after_head })
            } else {
                Ok(MergeOutcome::Merged { commit: after_head })
            }
        } else {
            let conflicts = self.conflicted_files(cancel)?;
            if !conflicts.is_empty() {
                Ok(MergeOutcome::Conflicts { files: conflicts })
            } else {
                Err(GitError::from_failure("merge", output.code, &output.stderr))
            }
        }
    }

    fn fetch_remote_branch(
        &self,
        remote: &str,
        branch: &str,
        allow_missing: bool,
        auth: Option<&HttpsAuth>,
        cancel: &CancelToken,
    ) -> Result<Option<String>, GitError> {
        let url = self.remote_fetch_url(remote, cancel)?;
        let refspec = format!("+refs/heads/{branch}:refs/remotes/{remote}/{branch}");
        let call = self.call(
            Kind::Network,
            ["fetch", "--quiet", "--no-tags", "--", remote, &refspec],
        );
        let call = self.apply_direct_auth(call, &url, Direction::Fetch, auth, cancel)?;
        let output = self.config.run(&call, cancel)?;
        if !output.success() {
            if allow_missing && output.stderr.contains("couldn't find remote ref") {
                return Ok(None);
            }
            return Err(GitError::from_failure("fetch", output.code, &output.stderr));
        }
        let tracking = format!("refs/remotes/{remote}/{branch}");
        let sha = self.rev_parse_commit(&tracking, cancel)?;
        Ok(Some(sha))
    }

    fn remote_fetch_url(&self, remote: &str, cancel: &CancelToken) -> Result<String, GitError> {
        let call = self.call(Kind::Read, ["remote", "get-url", "--", remote]);
        let url = self
            .config
            .run_ok("remote", &call, cancel)?
            .text()
            .trim()
            .to_owned();
        remote_url(&url)?;
        Ok(url)
    }

    fn remote_push_url(&self, remote: &str, cancel: &CancelToken) -> Result<String, GitError> {
        let call = self.call(Kind::Read, ["remote", "get-url", "--push", "--", remote]);
        let url = self
            .config
            .run_ok("remote", &call, cancel)?
            .text()
            .trim()
            .to_owned();
        remote_url(&url)?;
        Ok(url)
    }

    fn update_remote_tracking_ref(
        &self,
        remote: &str,
        branch: &str,
        commit_sha: &str,
        cancel: &CancelToken,
    ) -> Result<(), GitError> {
        let tracking = format!("refs/remotes/{remote}/{branch}");
        let call = self.call(Kind::Write, ["update-ref", &tracking, commit_sha]);
        self.config.run_ok("update-ref", &call, cancel)?;
        Ok(())
    }

    fn branch_remote(
        &self,
        branch: &str,
        cancel: &CancelToken,
    ) -> Result<Option<String>, GitError> {
        let key = format!("branch.{branch}.remote");
        let call = self.call(Kind::Read, ["config", "--get", &key]);
        let output = self.config.run(&call, cancel)?;
        if output.success() {
            let value = output.text().trim().to_owned();
            Ok((!value.is_empty()).then_some(value))
        } else {
            Ok(None)
        }
    }

    fn current_branch_name(&self, cancel: &CancelToken) -> Result<Option<String>, GitError> {
        let call = self.call(Kind::Read, ["symbolic-ref", "--short", "--quiet", "HEAD"]);
        let output = self.config.run(&call, cancel)?;
        if output.success() {
            let name = output.text().trim().to_owned();
            Ok((!name.is_empty()).then_some(name))
        } else {
            Ok(None)
        }
    }

    fn head_sha(&self, cancel: &CancelToken) -> Result<Option<String>, GitError> {
        self.rev_parse_optional("HEAD", cancel)
    }

    fn head_sha_required(&self, cancel: &CancelToken) -> Result<String, GitError> {
        self.rev_parse_commit("HEAD", cancel)
    }

    fn rev_parse_optional(
        &self,
        rev: &str,
        cancel: &CancelToken,
    ) -> Result<Option<String>, GitError> {
        let spec = format!("{rev}^{{commit}}");
        let call = self.call(Kind::Read, ["rev-parse", "--verify", "--quiet", &spec]);
        let output = self.config.run(&call, cancel)?;
        Ok(output
            .success()
            .then(|| output.text().trim().to_owned())
            .filter(|sha| !sha.is_empty()))
    }

    fn rev_parse_commit(&self, rev: &str, cancel: &CancelToken) -> Result<String, GitError> {
        let spec = format!("{rev}^{{commit}}");
        let call = self.call(Kind::Read, ["rev-parse", "--verify", &spec]);
        let output = self.config.run_ok("rev-parse", &call, cancel)?;
        Ok(output.text().trim().to_owned())
    }

    fn is_ancestor(
        &self,
        ancestor: &str,
        descendant: &str,
        cancel: &CancelToken,
    ) -> Result<bool, GitError> {
        let call = self.call(
            Kind::Read,
            ["merge-base", "--is-ancestor", ancestor, descendant],
        );
        let output = self.config.run(&call, cancel)?;
        match output.code {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(GitError::from_failure(
                "merge-base",
                output.code,
                &output.stderr,
            )),
        }
    }

    fn conflicted_files(&self, cancel: &CancelToken) -> Result<Vec<String>, GitError> {
        let call = self.call(Kind::Read, ["diff", "--name-only", "--diff-filter=U", "-z"]);
        let output = self.config.run_ok("diff", &call, cancel)?;
        let mut files = parse_nul_list(&output.stdout);
        files.sort();
        files.dedup();
        Ok(files)
    }

    fn log_range(
        &self,
        rev_range: &str,
        limit: usize,
        cancel: &CancelToken,
    ) -> Result<Vec<CommitSummary>, GitError> {
        let limit_text = limit.to_string();
        let call = self.call(
            Kind::Read,
            [
                "log",
                "-n",
                &limit_text,
                "--format=%H%x1f%h%x1f%s%x1f%an%x1f%aI%x00",
                rev_range,
            ],
        );
        let output = self.config.run_ok("log", &call, cancel)?;
        Ok(parse_log_output(&output.stdout))
    }

    fn identity_with_fallback(&self, cancel: &CancelToken) -> Result<(String, String), GitError> {
        let read = |key: &str, fallback: &str| -> Result<String, GitError> {
            let call = self.call(Kind::Read, ["config", "--get", key]);
            let output = self.config.run(&call, cancel)?;
            let value = output.text().trim().to_owned();
            Ok(if output.success() && !value.is_empty() {
                value
            } else {
                fallback.to_owned()
            })
        };
        Ok((
            read("user.name", FALLBACK_NAME)?,
            read("user.email", FALLBACK_EMAIL)?,
        ))
    }
}

// ---------------------------------------------------------------------------
// Input validation
// ---------------------------------------------------------------------------

fn validate_remote_name(name: &str) -> Result<(), GitError> {
    let bad = name.is_empty()
        || name.len() > 200
        || name.starts_with(['-', '.', '/'])
        || name.ends_with(['.', '/'])
        || name.ends_with(".lock")
        || name.contains('/')
        || name.contains("..")
        || name.contains("@{")
        || name
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || "~^:?*[\\".contains(c));
    if bad {
        Err(GitError::InvalidArgument(format!("remote name {name:?}")))
    } else {
        Ok(())
    }
}

fn validate_branch_name(name: &str) -> Result<(), GitError> {
    validate_branch(name).map_err(|_| GitError::InvalidArgument(format!("branch name {name:?}")))
}

fn validate_ref_name(name: &str) -> Result<(), GitError> {
    let bad = name.is_empty()
        || name.len() > 200
        || name.starts_with(['-', '/', '.'])
        || name.ends_with(['/', '.'])
        || name.ends_with(".lock")
        || name.contains("..")
        || name.contains("//")
        || name.contains("@{")
        || name == "@"
        || name
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || "~^:?*[\\".contains(c))
        || name
            .split('/')
            .any(|part| part.starts_with('.') || part.ends_with(".lock"));
    if bad {
        Err(GitError::InvalidArgument(format!("ref name {name:?}")))
    } else {
        Ok(())
    }
}

fn validate_commit_sha(sha: &str) -> Result<(), GitError> {
    let valid = (4..=64).contains(&sha.len()) && sha.bytes().all(|b| b.is_ascii_hexdigit());
    if valid {
        Ok(())
    } else {
        Err(GitError::InvalidArgument(format!("commit sha {sha:?}")))
    }
}

fn validate_lease_base(base: &str) -> Result<(), GitError> {
    if base.is_empty() {
        return Ok(());
    }
    validate_commit_sha(base)
}

fn validate_repo_path(path: &str) -> Result<(), GitError> {
    let bad = path.is_empty()
        || path.starts_with('-')
        || path.starts_with('/')
        || path.contains('\\')
        || path.chars().any(char::is_control)
        || path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..");
    if bad {
        Err(GitError::InvalidArgument(format!("path {path:?}")))
    } else {
        Ok(())
    }
}

fn validate_commit_message(message: &str) -> Result<(), GitError> {
    if message.trim().is_empty() || message.contains('\0') {
        Err(GitError::InvalidArgument(
            "commit message must not be empty or contain NUL".to_owned(),
        ))
    } else {
        Ok(())
    }
}

fn is_clean_excluded(path: &str) -> bool {
    path == ".pica-sync.toml"
        || path == ".pica-cache"
        || path.starts_with(".pica-cache/")
        || path == ".pica-publish"
        || path.starts_with(".pica-publish/")
}
