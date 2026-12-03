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

    /// Reads the saved sign-in from the credential store, into memory, and
    /// returns the account. `None` when nothing was saved. Reading the store can
    /// prompt or block, so the UI calls this on the background executor.
    ///
    /// # Errors
    ///
    /// [`AccountError::Store`] when the store cannot be read.
    fn restore(&self) -> Result<Option<AccountInfo>, AccountError>;

    /// Restores the account at startup without requesting macOS authorization.
    ///
    /// # Errors
    ///
    /// [`AccountError::Store`] when the store cannot be read without interaction.
    fn restore_on_startup(&self) -> Result<Option<AccountInfo>, AccountError> {
        self.restore()
    }

    /// Asks GitHub for a code the user enters on the web, and remembers the
    /// request for [`AccountService::finish_sign_in`].
    fn start_sign_in(&self) -> Result<SignInCode, AccountError>;

    /// Waits until the user authorises the code from the last
    /// [`AccountService::start_sign_in`], or until `cancel` is set, which
    /// returns [`AccountError::Cancelled`]. The sign-in is saved when this
    /// returns.
    fn finish_sign_in(&self, cancel: Arc<AtomicBool>) -> Result<SavedSignIn, AccountError>;

    /// Takes back the sign-in `saved` names, for a sign-in that finished after the
    /// user moved on. A newer sign-in or a sign-out since then is left alone.
    fn undo_sign_in(&self, saved: &SavedSignIn) -> Result<(), AccountError>;

    /// Forgets the signed-in account.
    fn sign_out(&self) -> Result<(), AccountError>;

    /// Whether a sign-in survives a restart: `Some(true)` when the credential
    /// store keeps it, `Some(false)` when only memory does, and `None` until the
    /// store has been opened. It never waits on the store.
    fn persistent(&self) -> Option<bool>;

    /// Whether a refreshed sign-in could not be saved, so that it lasts only for
    /// this run. Reading it clears it, so the UI reports it once.
    fn take_persist_warning(&self) -> bool;
}

/// GitHub repository operations the UI needs. Calls may block, so the UI runs
/// every one of them on the background executor. They act for the signed-in
/// account and fail with [`AccountError::Other`] when nobody is signed in.
pub trait RepositoryService: Send + Sync + 'static {
    /// Creates a repository for the signed-in account.
    fn create_repository(&self, request: &NewRepository)
    -> Result<CreatedRepository, AccountError>;

    /// Looks for the `<login>/docs` repository that holds published docs. Reads
    /// only: nothing is created.
    fn find_docs_repository(&self) -> Result<DocsRepository, AccountError>;

    /// Creates `<login>/docs`, public, with the description "Pica docs". The
    /// docs flow calls it only after the user has confirmed the publish.
    ///
    /// # Errors
    ///
    /// [`AccountError::Other`] with the "name taken" explanation when the name
    /// exists but is not visible to Pica.
    fn create_docs_repository(&self) -> Result<CreatedRepository, AccountError>;

    /// The address of the Pages site of `repo` when it is built from the
    /// `gh-pages` branch at `/`, and `None` while Pages is off. Reads only.
    ///
    /// # Errors
    ///
    /// [`AccountError::Other`] when Pages is built from another branch, since
    /// Pica cannot publish there.
    fn pages_address(&self, repo: &CreatedRepository) -> Result<Option<String>, AccountError>;

    /// Turns on GitHub Pages for `repo`, built from the `gh-pages` branch at
    /// `/`, unless it is on already. Returns the address of the site.
    fn ensure_pages(&self, repo: &CreatedRepository) -> Result<String, AccountError>;

    /// Stops configuration before a new write when cancellation is requested.
    /// An in-flight HTTP request resolves or reaches its transport deadline.
    fn ensure_pages_cancellable(
        &self,
        repo: &CreatedRepository,
        cancel: &pica_workspace::ScanCancel,
    ) -> Result<String, AccountError> {
        if cancel.is_cancelled() {
            return Err(AccountError::Cancelled);
        }
        self.ensure_pages(repo)
    }

    /// The credentials git needs for an HTTPS remote on github.com, or `None`
    /// when nobody is signed in or the askpass helper cannot be found. A token
    /// that is due for refresh is refreshed first, so this may block.
    ///
    /// # Errors
    ///
    /// The errors of the refresh: [`AccountError::NeedsSignIn`] and the network
    /// failures.
    fn git_auth(&self) -> Result<Option<HttpsAuth>, AccountError>;
}

/// The name of the repository that holds the published docs.
pub(crate) const DOCS_NAME: &str = "docs";
/// The branch the docs site is published to, and GitHub Pages builds from.
pub(crate) const PAGES_BRANCH: &str = "gh-pages";

/// Whether the account's docs repository exists yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocsRepository {
    /// The repository exists, and the publish pushes to it.
    Present(CreatedRepository),
    /// The repository does not exist. It is created once the user confirms the
    /// publish, and its address is known from the login alone.
    Absent {
        /// The login the repository will belong to.
        owner: String,
    },
}

impl DocsRepository {
    /// The address the publish pushes to: the repository's own, or the one it
    /// will have once it is created.
    #[must_use]
    pub fn clone_url(&self) -> String {
        match self {
            Self::Present(repo) => repo.clone_url.clone(),
            Self::Absent { owner } => format!("https://github.com/{owner}/{DOCS_NAME}.git"),
        }
    }

    /// The login the repository belongs to, or will belong to.
    #[must_use]
    pub fn owner(&self) -> &str {
        match self {
            Self::Present(repo) => &repo.owner,
            Self::Absent { owner } => owner,
        }
    }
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

/// A sign-in the backend has saved. It names that one sign-in, so that
/// [`AccountService::undo_sign_in`] takes back exactly that one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedSignIn {
    /// The account that signed in.
    pub info: AccountInfo,
    /// The backend's number for this sign-in; a later sign-in or sign-out has a
    /// larger one.
    pub(crate) generation: u64,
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
    /// A GitHub API request exceeded its deadline.
    #[error("the GitHub request timed out")]
    Timeout,
    /// The account could not be saved to, or removed from, the credential store.
    #[error("the credential store failed")]
    Store,
    /// GitHub no longer accepts the saved sign-in, so it must be made again.
    #[error("GitHub no longer accepts this sign-in")]
    NeedsSignIn,
    /// Any other failure. The message is already in the interface language and
    /// is shown as it is.
    #[error("{0}")]
    Other(String),
}
