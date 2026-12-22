//! GitHub account and release-check support for Pica: sign-in with the OAuth
//! device flow, the signed-in session kept in the operating system's credential
//! store, the REST calls Pica makes (user, repositories, branches, contents,
//! GitHub Pages), and bounded release checks and verified package downloads
//! ([`release`]).
//!
//! The crate never depends on UI frameworks and never keeps a token outside a
//! [`TokenStore`]. Account calls use only github.com and api.github.com.
//! Anonymous packages may also come from release-assets.githubusercontent.com.
//! All requests use HTTPS with timeouts and size caps and without
//! cookies. Calls block, so callers run them on a background executor. See
//! `docs/architecture.zh-CN.md` §6.

use std::sync::{Mutex, MutexGuard, PoisonError};

mod auth;
mod client;
mod contents;
mod device;
mod endpoints;
mod error;
mod keychain;
mod oauth;
mod pages;
mod pause;
pub mod release;
mod reply;
mod repos;
mod session;
mod store;
mod transport;
mod user;

#[cfg(test)]
mod adversarial_fuzz_tests;
/// A loopback fake of GitHub for tests in this crate and in the crates that
/// drive it. Built only for tests and with the `test-support` feature.
#[cfg(any(test, feature = "test-support"))]
pub mod testing;

/// Locks `mutex`, reading through a poisoned lock. A panic on another thread
/// leaves the values behind the lock as they were when that thread stopped, and
/// every value kept here is valid in that state.
pub(crate) fn lock_or_recover<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub use client::Client;
pub use contents::{
    BranchSummary, FileCommitResult, FileContent, RepoTree, TreeEntry, TreeEntryKind,
};
pub use device::DeviceCode;
pub use endpoints::Endpoints;
pub use error::GitHubError;
pub use keychain::KeychainStore;
pub use pages::{Pages, PagesSource};
pub use repos::{NewRepo, Repo, suggest_repo_name};
pub use session::Session;
pub use store::{MemoryStore, TokenStore, default_store};
pub use user::User;

/// The OAuth App's client id. It is public and there is no client secret.
pub const CLIENT_ID: &str = "Ov23liocQcpH3o674ptR";

/// The scopes Pica asks for: public and private repositories and the signed-in profile.
pub const SCOPES: &str = "repo read:user";
