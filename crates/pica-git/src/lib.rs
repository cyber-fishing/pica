//! Workspace Git for Pica.
//!
//! Runs the system `git` with argument arrays (never a shell), a cleared and
//! allow-listed environment, a time budget and cancellation, to show status
//! and diffs, stage, commit, fast-forward pull and push for the repository
//! around a workspace folder. It stores no credentials: SSH keys and
//! credential helpers belong to the user's system. An HTTPS token may be
//! handed to one git child through the askpass bridge ([`HttpsAuth`]), never
//! to a file. See `docs/architecture.zh-CN.md` §6. [`Publisher`] also
//! publishes a built static site to a branch through a private clone
//! (`docs/static-site-export.zh-CN.md`). Every push runs the command the caller
//! configured, `git push` or `git send-pack` ([`PushCommand`]), and never the
//! other. This crate must never depend on UI frameworks.

mod auth;
mod cancel;
mod diff;
mod env;
mod error;
mod lock;
mod publish;
mod push;
mod redact;
mod repo;
mod run;
mod safety;
mod setup;
mod stage;
mod status;
mod sync;
#[cfg(any(test, feature = "test-support"))]
pub mod testing;

pub use auth::{
    ASKPASS_MODE_ENV, ASKPASS_PASSWORD_ENV, ASKPASS_USERNAME_ENV, HttpsAuth, is_github_prompt_url,
};
pub use cancel::CancelToken;
pub use diff::{DIFF_LIMIT, DiffLine, DiffSide, DiffText};
pub use env::GitEnv;
pub use error::GitError;
pub use publish::{
    PlannedSite, PublishOutcome, PublishPlan, PublishRequest, Published, Publisher,
    github_pages_url,
};
pub use push::PushCommand;
pub use redact::redact_credentials;
pub use repo::Repo;
pub use run::{GitConfig, Timeouts};
pub use stage::{Committed, Resolution, Resolved};
pub use status::{
    BranchInfo, Change, ConflictKind, InProgress, Remote, RepoStatus, Side, StatusEntry,
    is_pica_internal,
};
pub use sync::{PullOutcome, PushPlan};
