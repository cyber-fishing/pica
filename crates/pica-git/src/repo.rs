//! The repository around a workspace folder, and the one-writer rule.

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

use crate::cancel::CancelToken;
use crate::error::GitError;
use crate::lock::lock_or_recover;
use crate::push::PushCommand;
use crate::redact::redact_credentials;
use crate::run::{Call, GitConfig, Kind};
use crate::status::{InProgress, Porcelain, Remote, RepoStatus, parse_porcelain};

/// Repositories with a write operation running right now, process-wide, so
/// two handles for one workspace still exclude each other.
static WRITERS: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);

/// Proof that this operation is the only writer of its repository. Dropping
/// it lets the next one start.
#[derive(Debug)]
pub(crate) struct WriteGuard(PathBuf);

impl Drop for WriteGuard {
    fn drop(&mut self) {
        let mut writers = lock_or_recover(&WRITERS);
        if let Some(set) = writers.as_mut() {
            set.remove(&self.0);
        }
    }
}

/// A Git repository that contains a workspace folder.
#[derive(Clone, Debug)]
pub struct Repo {
    pub(crate) config: GitConfig,
    pub(crate) root: PathBuf,
    pub(crate) git_dir: PathBuf,
    pub(crate) workspace: PathBuf,
    /// The workspace folder inside the repository, `""` or `"sub/dir/"`.
    pub(crate) prefix: String,
    /// Set when the repository is addressed explicitly (`GIT_DIR`,
    /// `GIT_WORK_TREE`) instead of discovered from the working directory, so a
    /// stray `.git` can never redirect git to an enclosing repository. Holds
    /// the directory above which git must not look.
    pub(crate) ceiling: Option<PathBuf>,
}

/// The variables that make git use `git_dir` and `work_tree` and nothing
/// found by walking up from the working directory.
pub(crate) fn pinned_env(
    git_dir: &Path,
    work_tree: &Path,
    ceiling: &Path,
) -> Vec<(OsString, OsString)> {
    vec![
        ("GIT_DIR".into(), git_dir.into()),
        ("GIT_WORK_TREE".into(), work_tree.into()),
        ("GIT_CEILING_DIRECTORIES".into(), ceiling.into()),
    ]
}

impl Repo {
    /// Finds the repository that contains `workspace`. `Ok(None)` means the
    /// folder is not in a repository.
    ///
    /// # Errors
    ///
    /// [`GitError::GitNotFound`] without a `git` executable, and the usual
    /// timeout, cancellation and failure errors.
    pub fn discover(
        config: &GitConfig,
        workspace: &Path,
        cancel: &CancelToken,
    ) -> Result<Option<Self>, GitError> {
        let call = Call::new(
            workspace,
            Kind::Read,
            [
                "rev-parse",
                "--show-toplevel",
                "--absolute-git-dir",
                "--show-prefix",
            ],
        );
        let output = config.run(&call, cancel)?;
        if !output.success() {
            let stderr = output.stderr.to_lowercase();
            if stderr.contains("not a git repository") {
                return Ok(None);
            }
            return Err(GitError::from_failure(
                "rev-parse",
                output.code,
                &output.stderr,
            ));
        }
        let text = output.text();
        let mut lines = text.lines();
        let (Some(root), Some(git_dir)) = (lines.next(), lines.next()) else {
            return Err(GitError::UnexpectedOutput(text));
        };
        let prefix = lines.next().unwrap_or_default();
        Ok(Some(Self {
            config: config.clone(),
            root: PathBuf::from(root),
            git_dir: PathBuf::from(git_dir),
            workspace: workspace.to_path_buf(),
            prefix: prefix.to_owned(),
            ceiling: None,
        }))
    }

    /// The repository's top-level directory.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The workspace folder this handle works for.
    #[must_use]
    pub fn workspace(&self) -> &Path {
        &self.workspace
    }

    /// The same repository, with every push made by `push`
    /// ([`GitConfig::with_push`]).
    #[must_use]
    pub fn with_push(mut self, push: PushCommand) -> Self {
        self.config = self.config.with_push(push);
        self
    }

    pub(crate) fn call<I, S>(&self, kind: Kind, args: I) -> Call<'_>
    where
        I: IntoIterator<Item = S>,
        S: Into<std::ffi::OsString>,
    {
        let call = Call::new(&self.workspace, kind, args);
        match &self.ceiling {
            Some(ceiling) => call.with_env(pinned_env(&self.git_dir, &self.workspace, ceiling)),
            None => call,
        }
    }

    /// Takes the single write slot of this repository.
    pub(crate) fn begin_write(&self) -> Result<WriteGuard, GitError> {
        let mut writers = lock_or_recover(&WRITERS);
        let set = writers.get_or_insert_with(HashSet::new);
        if set.insert(self.root.clone()) {
            Ok(WriteGuard(self.root.clone()))
        } else {
            Err(GitError::Busy)
        }
    }

    /// Rejects absolute paths and `..`: pathspecs stay inside the workspace.
    pub(crate) fn check_relative(path: &Path) -> Result<(), GitError> {
        let escapes = path.is_absolute()
            || path
                .components()
                .any(|part| matches!(part, Component::ParentDir | Component::Prefix(_)));
        if escapes {
            Err(GitError::PathOutsideWorkspace(path.to_path_buf()))
        } else {
            Ok(())
        }
    }

    /// Branch, remotes and every changed file of the workspace folder.
    ///
    /// # Errors
    ///
    /// Any [`GitError`] from running git.
    pub fn status(&self, cancel: &CancelToken) -> Result<RepoStatus, GitError> {
        self.ensure_safe_config(cancel)?;
        let status = self.call(
            Kind::Read,
            [
                "status",
                "--porcelain=v2",
                "-z",
                "--branch",
                "--untracked-files=all",
            ],
        );
        let raw = self.config.run_ok("status", &status, cancel)?;
        let Porcelain {
            branch,
            entries,
            outside_changes,
            outside_staged,
        } = parse_porcelain(&raw.stdout, &self.prefix)?;
        Ok(RepoStatus {
            branch,
            remotes: self.remotes(cancel)?,
            entries,
            outside_changes,
            outside_staged,
            in_progress: self.in_progress(),
        })
    }

    /// The remotes, with their addresses hidden of any secret.
    pub(crate) fn remotes(&self, cancel: &CancelToken) -> Result<Vec<Remote>, GitError> {
        let call = self.call(Kind::Read, ["remote", "-v"]);
        let output = self.config.run_ok("remote", &call, cancel)?;
        Ok(output
            .text()
            .lines()
            .filter_map(|line| {
                let (name, rest) = line.split_once('\t')?;
                let url = rest.strip_suffix(" (fetch)")?;
                Some(Remote {
                    name: name.to_owned(),
                    url: redact_credentials(url),
                })
            })
            .collect())
    }

    fn in_progress(&self) -> Option<InProgress> {
        let marker = |name: &str| self.git_dir.join(name).exists();
        if marker("rebase-merge") || marker("rebase-apply") {
            Some(InProgress::Rebase)
        } else if marker("MERGE_HEAD") {
            Some(InProgress::Merge)
        } else if marker("CHERRY_PICK_HEAD") {
            Some(InProgress::CherryPick)
        } else if marker("REVERT_HEAD") {
            Some(InProgress::Revert)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pathspecs_may_not_leave_the_workspace() {
        assert!(Repo::check_relative(Path::new("a/笔记 🙂.md")).is_ok());
        assert!(Repo::check_relative(Path::new("../x.md")).is_err());
        assert!(Repo::check_relative(Path::new("a/../../x.md")).is_err());
        assert!(Repo::check_relative(Path::new("/etc/passwd")).is_err());
    }
}
