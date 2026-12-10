//! GitHub account support for Pica: sign-in with the OAuth device flow, the
//! signed-in session kept in the operating system's credential store, and the
//! few REST calls Pica makes (the user, repositories and GitHub Pages).
//!
//! The crate never depends on UI frameworks and never keeps a token outside a
//! [`TokenStore`]. It contacts only `https://github.com` and
//! `https://api.github.com`, over HTTPS with timeouts and size caps and without
//! cookies. Calls block, so callers run them on a background executor. See
//! `docs/architecture.zh-CN.md` §6.

mod auth;
mod client;
mod detail;
mod device;
mod endpoints;
mod error;
mod keychain;
mod lock;
mod oauth;
mod pages;
mod pause;
mod reply;
mod repos;
mod session;
mod store;
mod transport;
mod user;

/// A loopback fake of GitHub for tests in this crate and in the crates that
/// drive it. Built only for tests and with the `test-support` feature.
#[cfg(any(test, feature = "test-support"))]
pub mod testing;

pub(crate) use lock::lock_or_recover;

pub use client::Client;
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

/// The scopes Pica asks for: public repositories and the signed-in profile.
pub const SCOPES: &str = "public_repo read:user";
