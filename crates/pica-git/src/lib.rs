//! Workspace Git for Pica.
//!
//! Runs the system `git` with argument arrays (never a shell), a cleared and
//! allow-listed environment, a time budget and cancellation, to show status
//! and diffs, stage, commit, fast-forward pull and push for the repository
//! around a workspace folder. It never stores or asks for credentials: SSH
//! keys and credential helpers belong to the user's system. See
//! `docs/adr/0007-workspace-git.zh-CN.md`. [`Publisher`] also publishes a built
//! static site to a branch through a private clone (`docs/static-site-export.zh-CN.md`).
//! This crate must never depend on `gpui`.

mod cancel;
mod diff;
mod env;
mod error;
mod publish;
mod redact;
mod repo;
mod run;
mod safety;
mod stage;
mod status;
mod sync;
#[cfg(any(test, feature = "test-support"))]
pub mod testing;

pub use cancel::CancelToken;
pub use diff::{DIFF_LIMIT, DiffLine, DiffSide, DiffText};
pub use env::GitEnv;
pub use error::GitError;
pub use publish::{
    PublishOutcome, PublishPlan, PublishRequest, Published, Publisher, github_pages_url,
};
pub use redact::redact_credentials;
pub use repo::Repo;
pub use run::{GitConfig, Timeouts};
pub use stage::{Committed, Resolution, Resolved};
pub use status::{
    BranchInfo, Change, ConflictKind, InProgress, Remote, RepoStatus, Side, StatusEntry,
    is_pica_internal,
};
pub use sync::{PullOutcome, PushPlan};
