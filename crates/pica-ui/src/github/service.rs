//! The account backend the UI talks to, and the values it exchanges with it.
//!
//! The UI never calls GitHub. The application hands it an [`AccountService`]
//! for sign-in and a [`RepositoryService`] for repositories and Pages.
//! `LiveGitHub` (see `live.rs`) provides both over `pica-github`; the tests
//! use a scripted fake.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use pica_git::HttpsAuth;

/// What the UI needs from a GitHub account backend. Calls may block, so the UI
/// runs every one of them on the background executor.
pub trait AccountService: Send + Sync + 'static {
    /// The signed-in account, if any. Never touches the network.
    fn current(&self) -> Option<AccountInfo>;

    /// Asks GitHub for a code the user enters on the web, and remembers the
    /// request for [`AccountService::finish_sign_in`].
    fn start_sign_in(&self) -> Result<SignInCode, AccountError>;

    /// Waits until the user authorises the code from the last
    /// [`AccountService::start_sign_in`], or until `cancel` is set, which
    /// returns [`AccountError::Cancelled`].
    fn finish_sign_in(&self, cancel: Arc<AtomicBool>) -> Result<AccountInfo, AccountError>;

    /// Forgets the signed-in account.
    fn sign_out(&self) -> Result<(), AccountError>;

    /// Whether a sign-in survives a restart. `false` means memory only.
    fn persistent(&self) -> bool;
}

/// GitHub repository operations the UI needs. Calls may block, so the UI runs
/// every one of them on the background executor. They act for the signed-in
/// account and fail with [`AccountError::Other`] when nobody is signed in.
pub trait RepositoryService: Send + Sync + 'static {
    /// Creates a repository for the signed-in account.
    fn create_repository(&self, request: &NewRepository)
    -> Result<CreatedRepository, AccountError>;

    /// The `<login>/docs` repository that holds published docs. It is created
    /// (public, with the description "Pica docs") when it does not exist yet.
    fn ensure_docs_repository(&self) -> Result<CreatedRepository, AccountError>;

    /// Turns on GitHub Pages for `repo`, built from the `gh-pages` branch at
    /// `/`, unless it is on already. Returns the address of the site.
    fn ensure_pages(&self, repo: &CreatedRepository) -> Result<String, AccountError>;

    /// The credentials git needs for an HTTPS remote on github.com, or `None`
    /// when nobody is signed in or the askpass helper cannot be found.
    fn git_auth(&self) -> Option<HttpsAuth>;
}

/// A repository the signed-in account is asked to create.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewRepository {
    /// The repository name, such as `notes`.
    pub name: String,
    /// A short description; `None` for none.
    pub description: Option<String>,
    /// Whether only the account can see the repository.
    pub private: bool,
}

/// A repository on GitHub, as far as the UI needs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreatedRepository {
    /// The login of the owner.
    pub owner: String,
    /// The repository name as GitHub stored it.
    pub name: String,
    /// The address to push to.
    pub clone_url: String,
    /// The page on GitHub.
    pub html_url: String,
}

/// The signed-in account, as much of it as the UI shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountInfo {
    /// The GitHub login, such as `octocat`.
    pub login: String,
    /// The display name, when the account has one.
    pub name: Option<String>,
}

/// A code the user enters on GitHub to authorise Pica.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignInCode {
    /// The code to type in; it is shown in large type.
    pub user_code: String,
    /// The page where the code is entered.
    pub verification_uri: String,
    /// How long the code stays valid after it was issued.
    pub expires_in: Duration,
}

/// Why an account operation failed, in terms the UI can explain.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AccountError {
    /// The user, or the app, stopped the sign-in.
    #[error("sign-in was cancelled")]
    Cancelled,
    /// The code expired before the user entered it.
    #[error("the code expired")]
    Expired,
    /// GitHub refused to authorise Pica.
    #[error("access was denied")]
    Denied,
    /// GitHub could not be reached.
    #[error("the network is unavailable")]
    Network,
    /// The account could not be saved to, or removed from, the credential store.
    #[error("the credential store failed")]
    Store,
    /// Any other failure. The message is already in the interface language and
    /// is shown as it is.
    #[error("{0}")]
    Other(String),
}
