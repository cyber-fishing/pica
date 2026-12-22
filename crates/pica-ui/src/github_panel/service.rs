use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use pica_git::HttpsAuth;
use pica_github::{
    BranchSummary, Client, DeviceCode, Endpoints, FileCommitResult, FileContent, GitHubError,
    MemoryStore, NewRepo, Pages, PagesSource, Repo, RepoTree, Session, TokenStore, User,
    default_store,
};
use pica_workspace::ScanCancel;

use crate::async_slot::lock_mutex as lock_or_recover;
use crate::i18n;

use super::{ASKPASS_HELPER, DOCS_REPO_DESCRIPTION, DOCS_REPO_NAME, PAGES_BRANCH, PAGES_PATH};

/// User-facing GitHub account error categories (never carries secrets).
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum AccountError {
    #[error("sign-in was cancelled")]
    Cancelled,
    #[error("the sign-in code expired")]
    Expired,
    #[error("GitHub did not authorise Pica")]
    Denied,
    #[error("could not reach GitHub")]
    Network,
    #[error("GitHub request timed out")]
    Timeout,
    #[error("could not access credential store")]
    Store,
    #[error("sign in with GitHub again")]
    NeedsSignIn,
    #[error("{0}")]
    Other(String),
}

/// Device-flow verification code shown to the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SignInCode {
    pub user_code: String,
    pub verification_uri: String,
    pub expires_in: Duration,
}

/// A saved sign-in tagged with its generation so stale cancelled polls undo cleanly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SavedSignIn {
    pub user: User,
    pub(crate) generation: u64,
}

/// Whether `<login>/docs` exists yet on GitHub.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DocsRepository {
    Present(Repo),
    Absent { owner: String },
}

impl DocsRepository {
    #[must_use]
    pub(crate) fn clone_url(&self) -> String {
        match self {
            Self::Present(repo) => repo.clone_url.clone(),
            Self::Absent { owner } => format!("https://github.com/{owner}/{DOCS_REPO_NAME}.git"),
        }
    }

    #[must_use]
    pub(crate) fn owner(&self) -> &str {
        match self {
            Self::Present(repo) => &repo.owner,
            Self::Absent { owner } => owner,
        }
    }
}

/// Backend abstraction for GitHub OAuth, REST calls, and Git HTTPS auth.
pub(crate) trait GitHubService: Send + Sync + 'static {
    fn current(&self) -> Option<User>;
    fn restore(&self) -> Result<Option<User>, AccountError>;
    fn restore_on_startup(&self) -> Result<Option<User>, AccountError> {
        self.restore()
    }
    fn start_device_flow(&self) -> Result<SignInCode, AccountError>;
    fn poll_device_flow(&self, cancel: Arc<AtomicBool>) -> Result<SavedSignIn, AccountError>;
    fn undo_sign_in(&self, saved: &SavedSignIn) -> Result<(), AccountError>;
    fn sign_out(&self) -> Result<(), AccountError>;
    fn persistent(&self) -> Option<bool>;
    fn take_persist_warning(&self) -> bool;
    fn create_repo(&self, request: &NewRepo) -> Result<Repo, AccountError>;
    fn find_docs_repo(&self) -> Result<DocsRepository, AccountError>;
    fn create_docs_repo(&self) -> Result<Repo, AccountError>;
    fn pages_address(&self, repo: &Repo) -> Result<Option<String>, AccountError>;
    fn ensure_pages(&self, repo: &Repo, cancel: &ScanCancel) -> Result<String, AccountError>;
    fn git_auth(&self) -> Result<Option<HttpsAuth>, AccountError>;

    fn list_repos(&self) -> Result<Vec<Repo>, AccountError> {
        Ok(Vec::new())
    }

    fn repo_pages(&self, _owner: &str, _name: &str) -> Result<Option<Pages>, AccountError> {
        Ok(None)
    }

    fn enable_repo_pages(
        &self,
        _owner: &str,
        _name: &str,
        _source: &PagesSource,
    ) -> Result<Pages, AccountError> {
        Err(AccountError::Other("not supported".to_owned()))
    }

    fn disable_pages(&self, _owner: &str, _name: &str) -> Result<(), AccountError> {
        Ok(())
    }

    fn list_branches(&self, _owner: &str, _name: &str) -> Result<Vec<BranchSummary>, AccountError> {
        Ok(Vec::new())
    }

    fn list_tree(
        &self,
        _owner: &str,
        _name: &str,
        _git_ref: &str,
    ) -> Result<RepoTree, AccountError> {
        Ok(RepoTree {
            sha: String::new(),
            truncated: false,
            entries: Vec::new(),
        })
    }

    fn get_file_content(
        &self,
        _owner: &str,
        _name: &str,
        _path: &str,
        _git_ref: Option<&str>,
    ) -> Result<FileContent, AccountError> {
        Err(AccountError::Other("not supported".to_owned()))
    }

    #[allow(clippy::too_many_arguments)]
    fn upsert_file(
        &self,
        _owner: &str,
        _name: &str,
        _path: &str,
        _branch: &str,
        _content: &[u8],
        _message: &str,
        _expected_sha: Option<&str>,
    ) -> Result<FileCommitResult, AccountError> {
        Err(AccountError::Other("not supported".to_owned()))
    }

    #[allow(clippy::too_many_arguments)]
    fn delete_file(
        &self,
        _owner: &str,
        _name: &str,
        _path: &str,
        _branch: &str,
        _message: &str,
        _expected_sha: &str,
    ) -> Result<FileCommitResult, AccountError> {
        Err(AccountError::Other("not supported".to_owned()))
    }
}

/// Finds the sibling `pica` CLI helper used by Git as `GIT_ASKPASS`.
#[must_use]
pub(crate) fn askpass_program() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    askpass_in(exe.parent()?)
}

/// Finds the askpass helper executable inside `directory`.
#[must_use]
pub(crate) fn askpass_in(directory: &Path) -> Option<PathBuf> {
    let helper = directory.join(format!("{ASKPASS_HELPER}{}", std::env::consts::EXE_SUFFIX));
    helper.is_file().then_some(helper)
}

type StoreOpener = Box<dyn Fn() -> (Arc<dyn TokenStore>, bool) + Send + Sync>;

enum SessionError {
    SignedOut,
    Api(GitHubError),
}

#[derive(Default)]
struct HeldSession {
    session: Option<Session>,
    generation: u64,
}

struct OpenedStore {
    store: Arc<dyn TokenStore>,
    persistent: bool,
}

struct SessionSlot {
    held: Mutex<HeldSession>,
    writes: Mutex<()>,
    turn: Mutex<()>,
    open: StoreOpener,
    opened: OnceLock<OpenedStore>,
    persist_warning: AtomicBool,
}

impl SessionSlot {
    fn deferred(open: StoreOpener) -> Self {
        Self {
            held: Mutex::new(HeldSession::default()),
            writes: Mutex::new(()),
            turn: Mutex::new(()),
            open,
            opened: OnceLock::new(),
            persist_warning: AtomicBool::new(false),
        }
    }

    fn open_now(&self) {
        let _ = self.store();
    }

    fn store(&self) -> &OpenedStore {
        self.opened.get_or_init(|| {
            let (store, persistent) = (self.open)();
            OpenedStore { store, persistent }
        })
    }

    fn persistent(&self) -> Option<bool> {
        self.opened.get().map(|opened| opened.persistent)
    }

    fn current(&self) -> Option<Session> {
        lock_or_recover(&self.held).session.clone()
    }

    fn generation(&self) -> u64 {
        lock_or_recover(&self.held).generation
    }

    fn snapshot(&self) -> Option<(Session, u64)> {
        let held = lock_or_recover(&self.held);
        held.session.clone().map(|s| (s, held.generation))
    }

    fn commit(&self, session: Option<Session>) -> u64 {
        let mut held = lock_or_recover(&self.held);
        held.session = session;
        held.generation = held.generation.saturating_add(1);
        held.generation
    }

    fn with_session<T>(
        &self,
        client: &Client,
        call: impl FnOnce(&Client, &mut Session) -> Result<T, GitHubError>,
    ) -> Result<T, SessionError> {
        let _turn = lock_or_recover(&self.turn);
        let (mut session, generation) = self.snapshot().ok_or(SessionError::SignedOut)?;
        match call(client, &mut session) {
            Err(GitHubError::NeedsSignIn) => {
                self.forget(generation);
                Err(SessionError::Api(GitHubError::NeedsSignIn))
            }
            other => {
                self.keep(session, generation);
                other.map_err(SessionError::Api)
            }
        }
    }

    fn restore(
        &self,
        load: impl FnOnce(&dyn TokenStore) -> Result<Option<Session>, GitHubError>,
    ) -> Result<Option<Session>, GitHubError> {
        if let Some(session) = self.current() {
            return Ok(Some(session));
        }
        let generation = self.generation();
        let saved = load(self.store().store.as_ref())?;
        let mut held = lock_or_recover(&self.held);
        if held.session.is_none() && held.generation == generation {
            held.session = saved;
        }
        Ok(held.session.clone())
    }

    fn sign_in(&self, session: Session, cancel: &AtomicBool) -> Result<u64, GitHubError> {
        let store = self.store();
        let _writes = lock_or_recover(&self.writes);
        if cancel.load(Ordering::SeqCst) {
            return Err(GitHubError::Cancelled);
        }
        store.store.save(&session)?;
        Ok(self.commit(Some(session)))
    }

    fn sign_out(&self) -> Result<(), GitHubError> {
        let store = self.store();
        let _writes = lock_or_recover(&self.writes);
        store.store.clear()?;
        self.commit(None);
        Ok(())
    }

    fn undo_sign_in(&self, generation: u64) -> Result<(), GitHubError> {
        let store = self.store();
        let _writes = lock_or_recover(&self.writes);
        if self.generation() != generation {
            return Ok(());
        }
        store.store.clear()?;
        self.commit(None);
        Ok(())
    }

    fn take_persist_warning(&self) -> bool {
        self.persist_warning.swap(false, Ordering::SeqCst)
    }

    fn keep(&self, session: Session, generation: u64) {
        let store = self.store();
        let _writes = lock_or_recover(&self.writes);
        if self.generation() != generation {
            return;
        }
        if store.store.save(&session).is_err() {
            self.persist_warning.store(true, Ordering::SeqCst);
        }
        lock_or_recover(&self.held).session = Some(session);
    }

    fn forget(&self, generation: u64) {
        let store = self.store();
        let _writes = lock_or_recover(&self.writes);
        if self.generation() != generation {
            return;
        }
        let _ = store.store.clear();
        self.commit(None);
    }
}

/// Live GitHub backend over [`pica_github::Client`] and [`KeychainStore`]/[`MemoryStore`].
pub(crate) struct LiveGitHubService {
    client: Client,
    slot: SessionSlot,
    askpass: Option<PathBuf>,
    pending_code: Mutex<Option<DeviceCode>>,
}

impl LiveGitHubService {
    /// Production backend contacting `github.com` with deferred keychain probing.
    #[must_use]
    pub(crate) fn production() -> Self {
        Self {
            client: Client::new(Endpoints::github()),
            slot: SessionSlot::deferred(Box::new(|| {
                let (store, persistent) = default_store();
                (Arc::from(store), persistent)
            })),
            askpass: askpass_program(),
            pending_code: Mutex::new(None),
        }
    }

    /// Constructs a service over an explicit client, token store, and askpass helper.
    #[must_use]
    pub(crate) fn with_parts(
        client: Client,
        store: Box<dyn TokenStore>,
        persistent: bool,
        askpass: Option<PathBuf>,
    ) -> Self {
        let store: Arc<dyn TokenStore> = Arc::from(store);
        let slot = SessionSlot::deferred(Box::new(move || (Arc::clone(&store), persistent)));
        slot.open_now();
        Self {
            client,
            slot,
            askpass,
            pending_code: Mutex::new(None),
        }
    }

    /// Memory-only service helper (e.g. when keychain is unavailable).
    #[must_use]
    pub(crate) fn memory_only(client: Client, askpass: Option<PathBuf>) -> Self {
        Self::with_parts(client, Box::new(MemoryStore::default()), false, askpass)
    }

    fn with_session<T>(
        &self,
        call: impl FnOnce(&Client, &mut Session) -> Result<T, GitHubError>,
    ) -> Result<T, AccountError> {
        self.slot
            .with_session(&self.client, call)
            .map_err(map_session_error)
    }
}

fn docs_pages_source() -> PagesSource {
    PagesSource {
        branch: PAGES_BRANCH.to_owned(),
        path: PAGES_PATH.to_owned(),
    }
}

fn map_github_error(error: GitHubError) -> AccountError {
    match error {
        GitHubError::Cancelled => AccountError::Cancelled,
        GitHubError::CodeExpired => AccountError::Expired,
        GitHubError::AccessDenied => AccountError::Denied,
        GitHubError::Network => AccountError::Network,
        GitHubError::Timeout => AccountError::Timeout,
        GitHubError::Store { .. } => AccountError::Store,
        GitHubError::NeedsSignIn => AccountError::NeedsSignIn,
        GitHubError::Forbidden { message } => {
            AccountError::Other(i18n::tr_fmt!("github.error_forbidden", message => &message))
        }
        GitHubError::NotFound => AccountError::Other(i18n::tr("github.error_not_found")),
        GitHubError::NameTaken => AccountError::Other(i18n::tr("github.error_name_taken")),
        GitHubError::RateLimited { .. } => {
            AccountError::Other(i18n::tr("github.error_rate_limited"))
        }
        GitHubError::InsecureEndpoint | GitHubError::Protocol { .. } => {
            AccountError::Other(i18n::tr("github.error_protocol"))
        }
    }
}

fn map_session_error(error: SessionError) -> AccountError {
    match error {
        SessionError::SignedOut => AccountError::Other(i18n::tr("github.error_not_signed_in")),
        SessionError::Api(err) => map_github_error(err),
    }
}

impl GitHubService for LiveGitHubService {
    fn current(&self) -> Option<User> {
        self.slot.current().map(|s| s.user)
    }

    fn restore(&self) -> Result<Option<User>, AccountError> {
        self.slot
            .restore(|store| store.load())
            .map(|session| session.map(|s| s.user))
            .map_err(map_github_error)
    }

    fn restore_on_startup(&self) -> Result<Option<User>, AccountError> {
        self.slot
            .restore(|store| store.load_on_startup())
            .map(|session| session.map(|s| s.user))
            .map_err(map_github_error)
    }

    fn start_device_flow(&self) -> Result<SignInCode, AccountError> {
        let code = self.client.start_device_flow().map_err(map_github_error)?;
        let shown = SignInCode {
            user_code: code.user_code.clone(),
            verification_uri: code.verification_uri.clone(),
            expires_in: code.expires_in,
        };
        *lock_or_recover(&self.pending_code) = Some(code);
        Ok(shown)
    }

    fn poll_device_flow(&self, cancel: Arc<AtomicBool>) -> Result<SavedSignIn, AccountError> {
        let code = lock_or_recover(&self.pending_code)
            .take()
            .ok_or_else(|| AccountError::Other(i18n::tr("github.error_no_code")))?;
        let session = self
            .client
            .poll_device_flow(&code, &cancel)
            .map_err(map_github_error)?;
        let user = session.user.clone();
        let generation = self
            .slot
            .sign_in(session, &cancel)
            .map_err(map_github_error)?;
        Ok(SavedSignIn { user, generation })
    }

    fn undo_sign_in(&self, saved: &SavedSignIn) -> Result<(), AccountError> {
        self.slot
            .undo_sign_in(saved.generation)
            .map_err(map_github_error)
    }

    fn sign_out(&self) -> Result<(), AccountError> {
        self.slot.sign_out().map_err(map_github_error)
    }

    fn persistent(&self) -> Option<bool> {
        self.slot.persistent()
    }

    fn take_persist_warning(&self) -> bool {
        self.slot.take_persist_warning()
    }

    fn create_repo(&self, request: &NewRepo) -> Result<Repo, AccountError> {
        self.with_session(|client, session| client.create_repo(session, request))
    }

    fn find_docs_repo(&self) -> Result<DocsRepository, AccountError> {
        self.with_session(|client, session| {
            let owner = session.user.login.clone();
            Ok(match client.repo(session, &owner, DOCS_REPO_NAME)? {
                Some(repo) => DocsRepository::Present(repo),
                None => DocsRepository::Absent { owner },
            })
        })
    }

    fn create_docs_repo(&self) -> Result<Repo, AccountError> {
        let req = NewRepo {
            name: DOCS_REPO_NAME.to_owned(),
            description: Some(DOCS_REPO_DESCRIPTION.to_owned()),
            private: false,
        };
        self.slot
            .with_session(&self.client, |client, session| {
                client.create_repo(session, &req)
            })
            .map_err(|failure| match failure {
                SessionError::Api(GitHubError::NameTaken) => {
                    AccountError::Other(i18n::tr("github.docs_name_taken"))
                }
                other => map_session_error(other),
            })
    }

    fn pages_address(&self, repo: &Repo) -> Result<Option<String>, AccountError> {
        let existing =
            self.with_session(|client, session| client.pages(session, &repo.owner, &repo.name))?;
        match existing {
            Some(pages) if pages.source != docs_pages_source() => Err(AccountError::Other(
                i18n::tr("github.error_pages_elsewhere"),
            )),
            Some(pages) => Ok(Some(pages.html_url)),
            None => Ok(None),
        }
    }

    fn ensure_pages(&self, repo: &Repo, cancel: &ScanCancel) -> Result<String, AccountError> {
        if cancel.is_cancelled() {
            return Err(AccountError::Cancelled);
        }
        self.with_session(|client, session| {
            if cancel.is_cancelled() {
                return Ok(Err(AccountError::Cancelled));
            }
            if !session.user.login.eq_ignore_ascii_case(&repo.owner) {
                return Ok(Err(AccountError::Other(i18n::tr(
                    "github.docs_pages_wrong_account",
                ))));
            }
            let source = docs_pages_source();
            let pages = match client.pages(session, &repo.owner, &repo.name)? {
                Some(pages) => pages,
                None if cancel.is_cancelled() => return Ok(Err(AccountError::Cancelled)),
                None => client.enable_pages(session, &repo.owner, &repo.name, &source)?,
            };
            Ok(if pages.source == source {
                Ok(pages.html_url)
            } else {
                Err(AccountError::Other(i18n::tr(
                    "github.error_pages_elsewhere",
                )))
            })
        })?
    }

    fn git_auth(&self) -> Result<Option<HttpsAuth>, AccountError> {
        let Some(askpass) = self.askpass.clone() else {
            return Ok(None);
        };
        let refreshed = self.slot.with_session(&self.client, |client, session| {
            client.ensure_fresh(session)?;
            Ok(session.access_token().clone())
        });
        match refreshed {
            Ok(token) => Ok(Some(HttpsAuth::github_token(token, askpass))),
            Err(SessionError::SignedOut) => Ok(None),
            Err(failure) => Err(map_session_error(failure)),
        }
    }

    fn list_repos(&self) -> Result<Vec<Repo>, AccountError> {
        self.with_session(|client, session| client.list_repos(session))
    }

    fn repo_pages(&self, owner: &str, name: &str) -> Result<Option<Pages>, AccountError> {
        self.with_session(|client, session| client.pages(session, owner, name))
    }

    fn enable_repo_pages(
        &self,
        owner: &str,
        name: &str,
        source: &PagesSource,
    ) -> Result<Pages, AccountError> {
        self.with_session(|client, session| client.enable_pages(session, owner, name, source))
    }

    fn disable_pages(&self, owner: &str, name: &str) -> Result<(), AccountError> {
        self.with_session(|client, session| client.disable_pages(session, owner, name))
    }

    fn list_branches(&self, owner: &str, name: &str) -> Result<Vec<BranchSummary>, AccountError> {
        self.with_session(|client, session| client.list_branches(session, owner, name))
    }

    fn list_tree(&self, owner: &str, name: &str, git_ref: &str) -> Result<RepoTree, AccountError> {
        self.with_session(|client, session| client.list_tree(session, owner, name, git_ref))
    }

    fn get_file_content(
        &self,
        owner: &str,
        name: &str,
        path: &str,
        git_ref: Option<&str>,
    ) -> Result<FileContent, AccountError> {
        self.with_session(|client, session| {
            client.get_file_content(session, owner, name, path, git_ref)
        })
    }

    fn upsert_file(
        &self,
        owner: &str,
        name: &str,
        path: &str,
        branch: &str,
        content: &[u8],
        message: &str,
        expected_sha: Option<&str>,
    ) -> Result<FileCommitResult, AccountError> {
        self.with_session(|client, session| {
            client.upsert_file(
                session,
                owner,
                name,
                path,
                branch,
                content,
                message,
                expected_sha,
            )
        })
    }

    fn delete_file(
        &self,
        owner: &str,
        name: &str,
        path: &str,
        branch: &str,
        message: &str,
        expected_sha: &str,
    ) -> Result<FileCommitResult, AccountError> {
        self.with_session(|client, session| {
            client.delete_file(session, owner, name, path, branch, message, expected_sha)
        })
    }
}
