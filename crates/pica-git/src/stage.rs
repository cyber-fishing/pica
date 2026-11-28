//! Writes that stay in the local repository: stage, unstage, commit and
//! conflict resolution. Each takes the repository's single write slot.

use std::path::{Path, PathBuf};

use crate::cancel::CancelToken;
use crate::error::GitError;
use crate::repo::Repo;
use crate::run::Kind;
use crate::status::{InProgress, Side};

/// How to settle a conflicted file without a merge tool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    /// Keep what the user has locally.
    KeepLocal,
    /// Take what the remote has.
    TakeRemote,
}

/// What settling a conflict did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    /// The abbreviated id of a Git object holding the file as it was before
    /// it was overwritten (`git cat-file -p <id>` prints it); `None` when
    /// there was no file to keep.
    pub backup: Option<String>,
}

/// A recorded commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Committed {
    /// The abbreviated id of the new commit.
    pub id: String,
}

impl Repo {
    /// Stages `paths` (relative to the workspace folder): additions,
    /// modifications and deletions alike. Staging a conflicted file marks it
    /// resolved with the content it has now, markers included, so edit it
    /// first.
    ///
    /// # Errors
    ///
    /// [`GitError::Busy`] while another write runs, and any [`GitError`] from
    /// running git.
    pub fn stage(&self, paths: &[PathBuf], cancel: &CancelToken) -> Result<(), GitError> {
        self.pathspec_write("add", &["add", "--all", "--"], paths, cancel)
    }

    /// Removes `paths` from the index; the files themselves are untouched.
    ///
    /// # Errors
    ///
    /// As for [`Repo::stage`].
    pub fn unstage(&self, paths: &[PathBuf], cancel: &CancelToken) -> Result<(), GitError> {
        // `reset` (unlike `restore --staged`) also works before the first commit.
        self.pathspec_write("reset", &["reset", "--quiet", "--"], paths, cancel)
    }

    fn pathspec_write(
        &self,
        label: &str,
        base: &[&str],
        paths: &[PathBuf],
        cancel: &CancelToken,
    ) -> Result<(), GitError> {
        if paths.is_empty() {
            return Ok(());
        }
        for path in paths {
            Self::check_relative(path)?;
        }
        let _writer = self.begin_write()?;
        self.ensure_safe_config(cancel)?;
        let mut call = self.call(Kind::Write, base.iter().copied());
        call.args.extend(paths.iter().map(|path| path.into()));
        self.config.run_ok(label, &call, cancel).map(drop)
    }

    /// Commits the staged changes with `message`.
    ///
    /// # Errors
    ///
    /// [`GitError::EmptyMessage`], [`GitError::NothingToCommit`],
    /// [`GitError::UnresolvedConflicts`], [`GitError::StagedOutsideWorkspace`]
    /// (nothing is committed that the workspace panel could not show),
    /// [`GitError::IdentityMissing`] when git has no name or email, and any
    /// other [`GitError`] from running git.
    pub fn commit(&self, message: &str, cancel: &CancelToken) -> Result<Committed, GitError> {
        if message.trim().is_empty() {
            return Err(GitError::EmptyMessage);
        }
        let _writer = self.begin_write()?;
        let status = self.status(cancel)?;
        let conflicts = status.conflicts().count();
        if conflicts > 0 {
            return Err(GitError::UnresolvedConflicts(conflicts));
        }
        if status.outside_staged > 0 {
            return Err(GitError::StagedOutsideWorkspace(status.outside_staged));
        }
        let finishing = status.in_progress == Some(InProgress::Merge);
        if status.staged().next().is_none() && !finishing {
            return Err(GitError::NothingToCommit);
        }
        let call = self.call(
            Kind::Write,
            ["commit", "--quiet", "--no-verify", "-m", message],
        );
        self.config.run_ok("commit", &call, cancel)?;
        let head = self.call(Kind::Read, ["rev-parse", "--short", "HEAD"]);
        let id = self.config.run_ok("rev-parse", &head, cancel)?.text();
        Ok(Committed {
            id: id.trim().to_owned(),
        })
    }

    /// Settles one conflicted file by taking one whole side, then stages it.
    /// A side that deleted the file removes it. The file as it is now is
    /// first stored as a Git object ([`Resolved::backup`]), so nothing the
    /// user wrote is lost. To merge by hand, edit the file's conflict markers
    /// and [`Repo::stage`] it instead.
    ///
    /// # Errors
    ///
    /// [`GitError::NoOperationInProgress`] outside a merge, rebase,
    /// cherry-pick or revert (a stash pop leaves conflicts too, but has no
    /// two sides), [`GitError::Busy`], and any [`GitError`] from running git.
    pub fn resolve(
        &self,
        path: &Path,
        resolution: Resolution,
        cancel: &CancelToken,
    ) -> Result<Resolved, GitError> {
        Self::check_relative(path)?;
        let _writer = self.begin_write()?;
        let status = self.status(cancel)?;
        let Some(in_progress) = status.in_progress else {
            return Err(GitError::NoOperationInProgress);
        };
        let Some(kind) = status
            .conflicts()
            .find(|entry| entry.path == path)
            .and_then(|entry| entry.conflict)
        else {
            return Ok(Resolved { backup: None });
        };
        let backup = self.back_up(path, cancel)?;
        let side = pick_side(resolution, in_progress == InProgress::Rebase);
        let (flag, label) = match side {
            Side::Ours => ("--ours", "checkout --ours"),
            Side::Theirs => ("--theirs", "checkout --theirs"),
        };
        if kind.lacks(side) {
            let mut call = self.call(Kind::Write, ["rm", "--quiet", "--"]);
            call.args.push(path.into());
            self.config.run_ok("rm", &call, cancel)?;
            return Ok(Resolved { backup });
        }
        let mut checkout = self.call(Kind::Write, ["checkout", flag, "--"]);
        checkout.args.push(path.into());
        self.config.run_ok(label, &checkout, cancel)?;
        let mut add = self.call(Kind::Write, ["add", "--"]);
        add.args.push(path.into());
        self.config.run_ok("add", &add, cancel)?;
        Ok(Resolved { backup })
    }

    /// Stores the work-tree file as it is, byte for byte, and returns its
    /// abbreviated object id; `None` when the file does not exist.
    fn back_up(&self, path: &Path, cancel: &CancelToken) -> Result<Option<String>, GitError> {
        if !self.workspace.join(path).is_file() {
            return Ok(None);
        }
        let mut call = self.call(Kind::Write, ["hash-object", "-w", "--no-filters", "--"]);
        call.args.push(path.into());
        let output = self.config.run_ok("hash-object", &call, cancel)?;
        let id = output.text();
        Ok(Some(id.trim().chars().take(12).collect()))
    }
}

/// While rebasing, git calls the branch being replayed "theirs" and the
/// upstream "ours", the reverse of a merge. The user's words stay the same.
fn pick_side(resolution: Resolution, rebasing: bool) -> Side {
    match (resolution, rebasing) {
        (Resolution::KeepLocal, false) | (Resolution::TakeRemote, true) => Side::Ours,
        (Resolution::TakeRemote, false) | (Resolution::KeepLocal, true) => Side::Theirs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_and_remote_swap_names_during_a_rebase() {
        assert_eq!(pick_side(Resolution::KeepLocal, false), Side::Ours);
        assert_eq!(pick_side(Resolution::TakeRemote, false), Side::Theirs);
        assert_eq!(pick_side(Resolution::KeepLocal, true), Side::Theirs);
        assert_eq!(pick_side(Resolution::TakeRemote, true), Side::Ours);
    }
}
