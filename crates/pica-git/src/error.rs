//! What can go wrong, in terms the UI can explain.

use std::io;
use std::path::PathBuf;
use std::time::Duration;

use crate::redact::redact_credentials;

/// A failed git operation. Messages never contain credentials.
#[derive(Debug, thiserror::Error)]
pub enum GitError {
    /// The `git` executable could not be started.
    #[error("git is not installed or not on PATH")]
    GitNotFound,
    /// The process outlived its budget and was killed.
    #[error("git did not finish within {0:?} and was stopped")]
    Timeout(Duration),
    /// The caller cancelled; the process was killed.
    #[error("the git operation was cancelled")]
    Cancelled,
    /// Another write operation is running in the same repository.
    #[error("another git operation is already running in this repository")]
    Busy,
    /// Talking to the child process failed.
    #[error("cannot run git: {0}")]
    Io(#[from] io::Error),
    /// The remote wants a login the system could not supply silently.
    #[error("authentication needed: sign in with git in a terminal, then retry ({detail})")]
    AuthenticationNeeded {
        /// The remote's own words, credentials removed.
        detail: String,
    },
    /// git has no committer name or email to record.
    #[error("git has no user.name / user.email configured")]
    IdentityMissing,
    /// The branch has no upstream to compare with or pull from.
    #[error("the current branch has no upstream branch")]
    NoUpstream,
    /// The repository has no remote.
    #[error("the repository has no remote")]
    NoRemote,
    /// `init` was asked for a folder that already has a `.git` entry.
    #[error("{} already has a Git repository", .0.display())]
    AlreadyRepository(PathBuf),
    /// Several remotes exist and none is called `origin`.
    #[error("several remotes exist ({0:?}); set an upstream branch first")]
    AmbiguousRemote(Vec<String>),
    /// HEAD is not on a branch.
    #[error("HEAD is detached; switch to a branch first")]
    DetachedHead,
    /// The branches diverged; Pica never merges or rebases on its own.
    #[error("cannot fast-forward: {ahead} local and {behind} remote commits differ")]
    NotFastForward {
        /// Commits only the local branch has.
        ahead: u32,
        /// Commits only the remote branch has.
        behind: u32,
    },
    /// The remote refused the push because it is not a fast-forward.
    #[error("the remote rejected the push; pull first ({detail})")]
    PushRejected {
        /// The remote's own words, credentials removed.
        detail: String,
    },
    /// The push command cannot reach the remote: `git send-pack` has no
    /// transport for HTTP(S), FTP or a remote helper. Nothing was run, and
    /// Pica does not fall back to `git push`. The address is not part of the
    /// error, only what kind of remote it is.
    #[error(
        "`git send-pack` cannot reach a {scheme} remote; use an SSH address, or set the push command back to `git push` in Pica's settings"
    )]
    PushTransportUnsupported {
        /// The remote's scheme, such as `https`, or the remote helper's name.
        scheme: String,
    },
    /// A push plan no longer matches the repository.
    #[error("the repository changed since the push was planned")]
    StalePlan,
    /// Nothing is staged.
    #[error("there is nothing staged to commit")]
    NothingToCommit,
    /// The commit message is blank.
    #[error("the commit message is empty")]
    EmptyMessage,
    /// Conflicted files must be resolved before committing.
    #[error("{0} file(s) still have unresolved conflicts")]
    UnresolvedConflicts(usize),
    /// Staged changes outside the workspace folder would be committed unseen.
    #[error("{0} staged change(s) lie outside the workspace folder")]
    StagedOutsideWorkspace(usize),
    /// The repository's own config names a program git would run.
    #[error(
        "the repository config sets `{key}`, which would run a program; Pica will not use this repository"
    )]
    UnsafeRepoConfig {
        /// The offending config key, without its value.
        key: String,
    },
    /// Taking one side of a conflict only makes sense inside a merge, rebase,
    /// cherry-pick or revert.
    #[error("no merge, rebase, cherry-pick or revert is in progress")]
    NoOperationInProgress,
    /// A path is not inside the workspace folder.
    #[error("{0} is not inside the workspace folder")]
    PathOutsideWorkspace(PathBuf),
    /// git ran and reported a failure.
    #[error("`git {command}` failed ({code:?}): {stderr}")]
    Failed {
        /// The subcommand, e.g. `commit`.
        command: String,
        /// The exit code, `None` when killed by a signal.
        code: Option<i32>,
        /// What git printed to stderr, credentials removed.
        stderr: String,
    },
    /// A publish target URL carries a password or token.
    #[error(
        "the remote URL contains credentials; remove them and sign in with git in a terminal (SSH agent or credential helper)"
    )]
    CredentialsInUrl,
    /// The remote, branch or folder of a publish cannot be used.
    #[error("cannot publish to {0}")]
    InvalidPublishTarget(String),
    /// The repository already has an `origin`, which is not replaced without an
    /// explicit decision. The address is shown with any secret hidden.
    #[error("the repository already has an origin: {0}")]
    OriginExists(String),
    /// A path of the site or of the publish branch would write or delete
    /// outside the private work tree.
    #[error("refusing to publish through {0}")]
    UnsafePublishPath(String),
    /// A file Pica would put at the branch root is already there and is not
    /// Pica's: it was not listed in the root manifest. Nothing was written.
    #[error("{path} already exists at the branch root and is not Pica's")]
    RootFileNotOwned {
        /// The path, relative to the branch root.
        path: String,
    },
    /// The private publish clone is not a plain repository of its own (its
    /// `.git` is a file, a link or broken, or git found a different one), so
    /// nothing was run in it.
    #[error("the publish cache {} is not a plain Git repository ({reason}); delete it and try again", path.display())]
    UnsafePublishCache {
        /// The clone folder.
        path: std::path::PathBuf,
        /// What is wrong with it.
        reason: &'static str,
    },
    /// git printed something this crate cannot read.
    #[error("unexpected git output: {0}")]
    UnexpectedOutput(String),
}

impl GitError {
    /// Classifies a failed run by its stderr. Authentication failures and a
    /// missing identity get their own variants so the UI can say what to do.
    pub(crate) fn from_failure(command: &str, code: Option<i32>, stderr: &str) -> Self {
        let stderr = redact_credentials(stderr.trim());
        if is_auth_failure(&stderr) {
            return Self::AuthenticationNeeded { detail: stderr };
        }
        if stderr.contains("Author identity unknown")
            || stderr.contains("unable to auto-detect email address")
            || stderr.contains("empty ident name")
        {
            return Self::IdentityMissing;
        }
        Self::Failed {
            command: command.to_owned(),
            code,
            stderr,
        }
    }
}

fn is_auth_failure(stderr: &str) -> bool {
    [
        "Permission denied (publickey",
        "Authentication failed",
        "could not read Username",
        "could not read Password",
        "terminal prompts disabled",
        "Host key verification failed",
        "Invalid username or password",
        "The requested URL returned error: 401",
        "The requested URL returned error: 403",
    ]
    .iter()
    .any(|needle| stderr.contains(needle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authentication_failures_are_recognised_and_redacted() {
        for stderr in [
            "git@github.com: Permission denied (publickey).\nfatal: Could not read from remote repository.",
            "fatal: could not read Username for 'https://u:pw@host': terminal prompts disabled",
            "remote: Invalid username or password.\nfatal: Authentication failed for 'https://tok@host/r.git/'",
        ] {
            let error = GitError::from_failure("push", Some(128), stderr);
            let GitError::AuthenticationNeeded { detail } = &error else {
                panic!("not classified: {error}");
            };
            assert!(
                !detail.contains("pw@") && !detail.contains("tok@"),
                "{detail}"
            );
        }
    }

    #[test]
    fn a_missing_identity_is_its_own_error() {
        let error = GitError::from_failure(
            "commit",
            Some(128),
            "Author identity unknown\n\n*** Please tell me who you are.",
        );
        assert!(matches!(error, GitError::IdentityMissing));
    }

    #[test]
    fn other_failures_keep_the_redacted_stderr() {
        let error = GitError::from_failure("fetch", Some(1), "fatal: 'https://a:b@h/x' broke");
        let GitError::Failed { stderr, .. } = error else {
            panic!("expected Failed");
        };
        assert_eq!(stderr, "fatal: 'https://***@h/x' broke");
    }
}
