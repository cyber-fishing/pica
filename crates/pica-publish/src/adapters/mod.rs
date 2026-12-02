//! The adapters that ship with Pica.

mod git_remote;
mod github_pages;

pub use git_remote::{GIT_REMOTE_KIND, GitRemoteTarget};
pub use github_pages::{GITHUB_PAGES_KIND, GithubPagesTarget};
