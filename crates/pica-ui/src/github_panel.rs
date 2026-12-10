//! GitHub account integration for the Rune workbench (`github` plugin):
//! OAuth Device Flow sign-in, Activity Bar avatar & account menu, Create
//! Repository dialog, Publish GitHub Docs Site guided flow, and Git HTTPS
//! askpass credentials.
//!
//! All network calls run on background threads through [`GitHubService`];
//! tokens live only inside [`pica_github::TokenStore`] (`KeychainStore` or
//! `MemoryStore`), never in workspace files, settings, or logs.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use pica_export::{
    CancelToken as ExportCancel, DocsIndexJob, DocsSite, ExportEnvironment, ExportError,
    ExportTheme, SITE_SUMMARY, SiteBuildProgress, SiteIssue, SiteIssueKind, SiteReport,
    require_ready,
};
use pica_git::{
    CancelToken, GitConfig, GitError, HttpsAuth, PlannedSite, PublishPlan as GitPublishPlan,
    PublishRequest, Publisher, PushCommand, Repo as GitRepo, Timeouts, github_pages_url,
};
use pica_github::{
    Client, DeviceCode, Endpoints, GitHubError, KeychainStore, MemoryStore, NewRepo, PagesSource,
    Repo, Session, TokenStore, User, default_store, suggest_repo_name,
};
use pica_publish::{
    ConfigValues, GITHUB_PAGES_KIND, MemoryCredentials, PublishContext, PublishService, Registry,
    SiteRequest,
};
use pica_workspace::{ScanCancel, WorkspaceConfig, uri::encode_path};
use rune::task::spawn;
use rune::{El, Icon, TextEdit, TextStyle, Tx, Waker, col, el, icon, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, ControlSize, CopyButton, CopyButtonState,
    Dialog, IconButton, IconButtonVariant, Menu, MenuItem, Placement, Progress, Spinner, TextInput,
};

static ICON_GITHUB: Icon = Icon {
    name: "pica-github-mark",
    view: 16.0,
    body: r#"<path d="M8 1.5a6.5 6.5 0 0 0-2.05 12.67c.32.06.44-.14.44-.31v-1.1c-1.81.39-2.19-.87-2.19-.87-.3-.75-.72-.95-.72-.95-.59-.4.04-.4.04-.4.65.05 1 .67 1 .67.58 1 1.52.71 1.89.54.06-.42.23-.71.41-.87-1.45-.16-2.97-.72-2.97-3.22 0-.71.25-1.29.67-1.75-.07-.16-.29-.83.06-1.72 0 0 .55-.18 1.79.67a6.2 6.2 0 0 1 3.26 0c1.24-.85 1.79-.67 1.79-.67.35.89.13 1.56.06 1.72.42.46.67 1.04.67 1.75 0 2.51-1.52 3.06-2.98 3.22.23.2.44.6.44 1.21v1.8c0 .17.12.37.44.31A6.5 6.5 0 0 0 8 1.5Z" fill="currentColor"/>"#,
};

use crate::i18n;
use crate::theme::WorkbenchTheme;

/// Element keys exposed for keyboard focus and headless tests.
pub(crate) const ACCOUNT_BUTTON_KEY: &str = "github-account";
pub(crate) const ACCOUNT_MENU_KEY: &str = "github-account-menu";
pub(crate) const SIGN_IN_DIALOG_KEY: &str = "github-sign-in-dialog";
pub(crate) const CREATE_REPO_DIALOG_KEY: &str = "github-create-repo-dialog";
pub(crate) const DOCS_SITE_DIALOG_KEY: &str = "github-docs-site-dialog";

/// GitHub OAuth applications management page opened from the account menu.
pub(crate) const MANAGE_ACCESS_URL: &str = "https://github.com/settings/applications";

const DOCS_REPO_NAME: &str = "docs";
const DOCS_REPO_DESCRIPTION: &str = "Pica docs";
const PAGES_BRANCH: &str = "gh-pages";
const PAGES_PATH: &str = "/";
const ASKPASS_HELPER: &str = "pica";
const INDEX_DEADLINE: Duration = Duration::from_secs(300);
const LISTED_ISSUES: usize = 5;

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

fn lock_or_recover<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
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
    #[allow(dead_code)]
    pub(crate) fn memory_only(client: Client, askpass: Option<PathBuf>) -> Self {
        Self::with_parts(client, Box::new(MemoryStore::default()), false, askpass)
    }

    /// Keychain-backed service helper.
    #[must_use]
    #[allow(dead_code)]
    pub(crate) fn with_keychain(client: Client, askpass: Option<PathBuf>) -> Self {
        Self::with_parts(client, Box::new(KeychainStore), true, askpass)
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
        GitHubError::Forbidden { message } => AccountError::Other(i18n::text(
            "github.error_forbidden",
            &[arg("message", &message)],
            &format!("GitHub refused the request: {message}"),
        )),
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
}

/// Safe HTTPS link check for GitHub sign-in and account pages.
#[must_use]
pub(crate) fn is_https_link(url: &str) -> bool {
    url.starts_with("https://") && pica_markdown::is_safe_url(url, false)
}

/// Safe HTTP(S) link check for published site addresses (custom domains may use HTTP).
#[must_use]
pub(crate) fn is_site_link(url: &str) -> bool {
    (url.starts_with("https://") || url.starts_with("http://"))
        && pica_markdown::is_safe_url(url, false)
}

/// Avatar initials: first character of first two alphanumeric words, or first two chars.
#[must_use]
pub(crate) fn initials(login: &str) -> String {
    let words: Vec<&str> = login
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let raw: String = match words.as_slice() {
        [] => login.chars().take(2).collect(),
        [only] => only.chars().take(2).collect(),
        [first, second, ..] => first
            .chars()
            .take(1)
            .chain(second.chars().take(1))
            .collect(),
    };
    raw.to_uppercase()
}

/// Account menu header: `"Display Name (@login)"` or `"login (@login)"`.
#[must_use]
pub(crate) fn menu_header(user: &User) -> String {
    let name = user
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .unwrap_or(user.login.as_str());
    format!("{name} (@{})", user.login)
}

/// Formats remaining code lifetime as `mm:ss`.
#[must_use]
pub(crate) fn format_countdown(remaining: Duration) -> String {
    let secs = remaining.as_secs();
    format!("{:02}:{:02}", secs / 60, secs % 60)
}

/// Computes percent-encoded published site URL under `<pages_root>/<folder>/`.
#[must_use]
pub(crate) fn docs_site_address(pages_root: &str, folder: &str) -> String {
    format!(
        "{}/{}/",
        pages_root.trim_end_matches('/'),
        encode_path(folder)
    )
}

/// Extracts a friendly folder display name from a workspace root path.
#[must_use]
pub(crate) fn folder_name(root: &Path) -> String {
    root.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "notes".to_owned())
}

/// Explains an [`AccountError`] in the active locale.
#[must_use]
pub(crate) fn explain_account_error(error: &AccountError) -> String {
    match error {
        AccountError::Cancelled => i18n::tr("github.error_cancelled"),
        AccountError::Expired => i18n::tr("github.error_expired"),
        AccountError::Denied => i18n::tr("github.error_denied"),
        AccountError::Network => i18n::tr("github.error_network"),
        AccountError::Timeout => i18n::tr("github.error_timeout"),
        AccountError::Store => i18n::tr("github.error_store"),
        AccountError::NeedsSignIn => i18n::tr("github.error_needs_sign_in"),
        AccountError::Other(message) => message.clone(),
    }
}

fn describe_git_error(error: &GitError) -> String {
    match error {
        GitError::Timeout(duration) => i18n::text(
            "publish_progress.git_timeout",
            &[arg("seconds", &duration.as_secs().max(1).to_string())],
            "Git command timed out.",
        ),
        GitError::Cancelled => i18n::tr("git.cancelled"),
        GitError::Busy => i18n::tr("git.err_busy"),
        GitError::AuthenticationNeeded { .. } => i18n::tr("git.err_auth"),
        GitError::IdentityMissing => i18n::tr("git.err_identity"),
        GitError::NoUpstream => i18n::tr("git.err_no_upstream"),
        GitError::NoRemote => i18n::tr("git.err_no_remote"),
        GitError::PushRejected { .. } => i18n::tr("git.err_rejected"),
        GitError::PushTransportUnsupported { scheme } => i18n::text(
            "git.err_push_transport",
            &[arg("scheme", scheme)],
            "Push transport unsupported.",
        ),
        GitError::StalePlan => i18n::tr("git.err_stale"),
        GitError::Failed {
            command, stderr, ..
        } => i18n::text(
            "git.err_failed",
            &[arg("command", command), arg("detail", stderr)],
            &error.to_string(),
        ),
        other => i18n::text(
            "git.err_other",
            &[arg("detail", &other.to_string())],
            &other.to_string(),
        ),
    }
}

fn issue_line(issue: &SiteIssue) -> String {
    let key = match issue.kind {
        SiteIssueKind::BrokenLink => "site_export.issue_broken_link",
        SiteIssueKind::MissingAnchor => "site_export.issue_missing_anchor",
        SiteIssueKind::SkippedResource => "site_export.issue_skipped",
        SiteIssueKind::HiddenTarget => "site_export.issue_hidden_target",
        SiteIssueKind::UnclearVisibility => "site_export.issue_unclear_visibility",
    };
    format!("{}: {} {}", issue.page, i18n::tr(key), issue.target)
}

fn arg(name: &str, value: &str) -> (String, String) {
    (name.to_owned(), value.to_owned())
}

// ---------------------------------------------------------------------------
// Create Repository local + GitHub flow (never auto-commits or pushes)
// ---------------------------------------------------------------------------

/// Outcome of linking a repository when creation succeeded but linking failed.
#[derive(Debug)]
pub(crate) struct LinkFailure {
    pub created: Repo,
    pub error: GitError,
}

/// Errors returned by [`create_and_link`] and [`link_folder`].
#[derive(Debug, thiserror::Error)]
pub(crate) enum CreateRepoError {
    #[error(transparent)]
    Account(#[from] AccountError),
    #[error(transparent)]
    Git(#[from] GitError),
    #[error("this folder is inside another Git repository")]
    InsideRepository,
    #[error("this folder already has an origin: {url}")]
    OriginExists { url: String },
    #[error("the repository was created, but this folder could not be linked to it")]
    Linking(Box<LinkFailure>),
}

/// Runs `git init -b main` if needed, verifies `origin`, creates the GitHub repo,
/// and configures `origin`. Never auto-commits or pushes.
pub(crate) fn create_and_link(
    service: &dyn GitHubService,
    root: &Path,
    request: &NewRepo,
    replace_origin: bool,
    cancel: &CancelToken,
) -> Result<Repo, CreateRepoError> {
    let repo = workspace_git_repo(root, cancel)?;
    check_existing_origin(&repo, replace_origin, cancel)?;
    if cancel.is_cancelled() {
        return Err(GitError::Cancelled.into());
    }
    let created = service.create_repo(request)?;
    set_origin(&repo, &created.clone_url, replace_origin, cancel).map_err(|error| {
        CreateRepoError::Linking(Box::new(LinkFailure {
            created: created.clone(),
            error,
        }))
    })?;
    Ok(created)
}

/// Retries pointing `origin` at an already-created repository without creating another.
pub(crate) fn link_folder(
    root: &Path,
    clone_url: &str,
    replace_origin: bool,
    cancel: &CancelToken,
) -> Result<(), CreateRepoError> {
    let repo = workspace_git_repo(root, cancel)?;
    check_existing_origin(&repo, replace_origin, cancel)?;
    set_origin(&repo, clone_url, replace_origin, cancel)?;
    Ok(())
}

fn workspace_git_repo(root: &Path, cancel: &CancelToken) -> Result<GitRepo, CreateRepoError> {
    match GitRepo::discover(&GitConfig::system(), root, cancel)? {
        Some(repo) if repo.is_top_level() => Ok(repo),
        Some(_) => Err(CreateRepoError::InsideRepository),
        None => Ok(GitRepo::init(root, cancel)?),
    }
}

fn check_existing_origin(
    repo: &GitRepo,
    replace_origin: bool,
    cancel: &CancelToken,
) -> Result<(), CreateRepoError> {
    match repo.origin_url(cancel)? {
        Some(url) if !replace_origin => Err(CreateRepoError::OriginExists { url }),
        _ => Ok(()),
    }
}

fn set_origin(
    repo: &GitRepo,
    url: &str,
    replace_origin: bool,
    cancel: &CancelToken,
) -> Result<(), GitError> {
    if replace_origin {
        repo.replace_origin(url, cancel)
    } else {
        repo.add_origin(url, cancel)
    }
}

fn describe_create_error(error: &CreateRepoError) -> String {
    match error {
        CreateRepoError::Account(err) => explain_account_error(err),
        CreateRepoError::Git(err) => describe_git_error(err),
        CreateRepoError::InsideRepository => i18n::tr("github.inside_repository"),
        CreateRepoError::OriginExists { url } => i18n::text(
            "github.origin_exists",
            &[arg("url", url)],
            &format!(
                "This folder already has an origin, {url}. Replace it to link the new repository."
            ),
        ),
        CreateRepoError::Linking(failure) => i18n::text(
            "github.linking_failed",
            &[
                arg("url", &failure.created.html_url),
                arg("message", &describe_git_error(&failure.error)),
            ],
            "The repository was created, but this folder could not be linked to it.",
        ),
    }
}

// ---------------------------------------------------------------------------
// Publish GitHub Docs Site staging & guided flow helpers
// ---------------------------------------------------------------------------

/// RAII staging directory without requiring `tempfile` in non-test dependencies.
struct TempStagingDir {
    path: PathBuf,
}

impl TempStagingDir {
    fn create(prefix: &str) -> Result<Self, std::io::Error> {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let base = std::env::temp_dir();
        let pid = std::process::id();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        for attempt in 0..32u32 {
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let candidate = base.join(format!("{prefix}-{pid}-{nanos}-{n}-{attempt}"));
            let mut builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(&candidate) {
                Ok(()) => return Ok(Self { path: candidate }),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err),
            }
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "could not allocate unique staging directory",
        ))
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempStagingDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Workspace context needed to publish a GitHub Docs site.
#[derive(Clone)]
pub(crate) struct DocsPublishContext {
    pub root: PathBuf,
    pub config: WorkspaceConfig,
    pub environment: Arc<dyn ExportEnvironment>,
    pub push_command: PushCommand,
    pub cache_dir: PathBuf,
}

impl DocsPublishContext {
    /// Creates a production docs-publish context using Pica's user data cache.
    #[must_use]
    pub(crate) fn new(
        root: PathBuf,
        config: WorkspaceConfig,
        environment: Arc<dyn ExportEnvironment>,
        push_command: PushCommand,
    ) -> Self {
        Self {
            root,
            config,
            environment,
            push_command,
            cache_dir: pica_settings::user_data_dir().join("github-docs"),
        }
    }
}

/// Summary of files built for the workspace site.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BuiltSiteSummary {
    pub pages: usize,
    pub hidden: usize,
    pub unmatched: Vec<String>,
    pub visibility_digest: Option<String>,
    pub assets: usize,
    pub issues: Vec<SiteIssue>,
}

/// Diff summary staged for `gh-pages`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct DocsPlanSummary {
    pub added: usize,
    pub modified: usize,
    pub removed: usize,
}

/// Preview shown to the user before anything is created or pushed on GitHub.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DocsSitePreview {
    pub built: BuiltSiteSummary,
    pub plan: DocsPlanSummary,
    pub address: String,
    pub repository: String,
    pub creates_repository: bool,
    pub enables_pages: bool,
    pub root_conflict: Option<String>,
    pub root_skipped: Option<String>,
}

/// Seam for building static sites and root docs index pages (mocked in unit tests).
pub(crate) trait DocsSiteBuilder: Send + Sync + 'static {
    fn build(
        &self,
        output: &Path,
        base_url: &str,
        cancel: &ExportCancel,
        progress: &mut dyn FnMut(SiteBuildProgress),
    ) -> Result<BuiltSiteSummary, ExportError>;
    fn visibility_digest(&self) -> Option<Result<String, ExportError>>;
    fn build_index(
        &self,
        output: &Path,
        title: &str,
        sites: Vec<DocsSite>,
        cancel: &ExportCancel,
    ) -> Result<Vec<String>, ExportError>;
}

struct WorkspaceSiteBuilder {
    root: PathBuf,
    config: WorkspaceConfig,
    environment: Arc<dyn ExportEnvironment>,
    title: String,
}

impl WorkspaceSiteBuilder {
    fn request(&self, output: &Path, base_url: Option<&str>) -> SiteRequest {
        SiteRequest {
            root: self.root.clone(),
            config: self.config,
            output: output.to_path_buf(),
            title: self.title.clone(),
            environment: Arc::clone(&self.environment),
            base_url: base_url.map(str::to_owned),
            theme: ExportTheme::Light,
            strict: false,
        }
    }
}

impl DocsSiteBuilder for WorkspaceSiteBuilder {
    fn build(
        &self,
        output: &Path,
        base_url: &str,
        cancel: &ExportCancel,
        progress: &mut dyn FnMut(SiteBuildProgress),
    ) -> Result<BuiltSiteSummary, ExportError> {
        let req = self.request(output, Some(base_url));
        let digest = req.visibility_digest()?;
        let SiteReport {
            pages,
            hidden,
            unmatched,
            assets,
            issues,
            ..
        } = req.run_for_publish(cancel, progress)?;
        Ok(BuiltSiteSummary {
            pages,
            hidden,
            unmatched,
            visibility_digest: Some(digest),
            assets,
            issues,
        })
    }

    fn visibility_digest(&self) -> Option<Result<String, ExportError>> {
        Some(self.request(Path::new(""), None).visibility_digest())
    }

    fn build_index(
        &self,
        output: &Path,
        title: &str,
        sites: Vec<DocsSite>,
        cancel: &ExportCancel,
    ) -> Result<Vec<String>, ExportError> {
        let status = self.environment.status();
        let runtime = require_ready(&status)?;
        DocsIndexJob {
            output: output.to_path_buf(),
            title: title.to_owned(),
            sites,
            theme: ExportTheme::Light,
            timeout: INDEX_DEADLINE,
        }
        .run_cached(
            self.environment.as_ref(),
            runtime,
            cancel,
            &pica_settings::site_render_cache_dir(),
        )
    }
}

/// Target parameters for staging a docs site onto `gh-pages`.
#[derive(Clone, Debug)]
pub(crate) struct DocsPublishTarget {
    pub site: PathBuf,
    pub cache: PathBuf,
    pub url: String,
    pub branch: String,
    pub folder: String,
}

/// Seam for `pica_git::Publisher` operations in the docs-site guided flow.
pub(crate) trait DocsSitePublisher: Send + Sync + 'static {
    fn check_target(
        &self,
        target: &DocsPublishTarget,
        cancel: &CancelToken,
    ) -> Result<(), GitError>;
    fn plan(
        &self,
        target: &DocsPublishTarget,
        auth: Option<&HttpsAuth>,
        cancel: &CancelToken,
    ) -> Result<DocsPlanSummary, GitError>;
    fn sites(&self) -> Result<Vec<PlannedSite>, GitError>;
    fn add_root_files(&self, dir: &Path, cancel: &CancelToken)
    -> Result<DocsPlanSummary, GitError>;
    fn push(&self, auth: Option<&HttpsAuth>, cancel: &CancelToken) -> Result<(), GitError>;
}

struct GitDocsPublisher {
    publisher: Publisher,
    staged: Mutex<Option<GitPublishPlan>>,
}

impl GitDocsPublisher {
    fn new(config: GitConfig) -> Self {
        Self {
            publisher: Publisher::new(config),
            staged: Mutex::new(None),
        }
    }

    fn request(target: &DocsPublishTarget) -> PublishRequest<'_> {
        PublishRequest {
            site: &target.site,
            cache: &target.cache,
            url: &target.url,
            branch: &target.branch,
            subdir: Some(&target.folder),
            replace_history: false,
        }
    }

    fn summary(plan: &GitPublishPlan) -> DocsPlanSummary {
        DocsPlanSummary {
            added: plan.added.len(),
            modified: plan.modified.len(),
            removed: plan.removed.len(),
        }
    }
}

impl DocsSitePublisher for GitDocsPublisher {
    fn check_target(
        &self,
        target: &DocsPublishTarget,
        cancel: &CancelToken,
    ) -> Result<(), GitError> {
        self.publisher.check_target(&Self::request(target), cancel)
    }

    fn plan(
        &self,
        target: &DocsPublishTarget,
        auth: Option<&HttpsAuth>,
        cancel: &CancelToken,
    ) -> Result<DocsPlanSummary, GitError> {
        let plan = self.publisher.plan(&Self::request(target), cancel, auth)?;
        let summary = Self::summary(&plan);
        *lock_or_recover(&self.staged) = Some(plan);
        Ok(summary)
    }

    fn sites(&self) -> Result<Vec<PlannedSite>, GitError> {
        let staged = lock_or_recover(&self.staged);
        let plan = staged.as_ref().ok_or(GitError::StalePlan)?;
        self.publisher.sites_in_plan(plan)
    }

    fn add_root_files(
        &self,
        dir: &Path,
        cancel: &CancelToken,
    ) -> Result<DocsPlanSummary, GitError> {
        let mut staged = lock_or_recover(&self.staged);
        let plan = staged.as_mut().ok_or(GitError::StalePlan)?;
        self.publisher.add_root_files(plan, dir, cancel)?;
        Ok(Self::summary(plan))
    }

    fn push(&self, auth: Option<&HttpsAuth>, cancel: &CancelToken) -> Result<(), GitError> {
        let staged = lock_or_recover(&self.staged).take();
        let plan = staged.ok_or(GitError::StalePlan)?;
        self.publisher.push(&plan, cancel, auth).map(|_| ())
    }
}

/// Holds a staged docs-site build between Preview and Confirmed Push.
struct StagedDocsSession {
    service: Arc<dyn GitHubService>,
    builder: Arc<dyn DocsSiteBuilder>,
    publisher: Arc<dyn DocsSitePublisher>,
    context: DocsPublishContext,
    folder: String,
    docs: DocsRepository,
    built: BuiltSiteSummary,
    work: TempStagingDir,
}

impl StagedDocsSession {
    fn site_dir(&self) -> PathBuf {
        self.work.path().join("site")
    }

    fn local_preview_url(&self) -> Option<String> {
        let index = self.site_dir().join("index.html");
        index
            .is_file()
            .then(|| url::Url::from_file_path(index).ok().map(String::from))
            .flatten()
    }
}

/// Checkpoint kept when `gh-pages` push succeeded but GitHub Pages setup failed.
#[derive(Clone)]
pub(crate) struct PagesCheckpoint {
    pub repository: Repo,
    pub folder: String,
    pub context: DocsPublishContext,
}

#[derive(Clone, Debug)]
struct DocsCancel {
    git: CancelToken,
    export: ExportCancel,
    pages: ScanCancel,
}

impl DocsCancel {
    fn new() -> Self {
        Self {
            git: CancelToken::new(),
            export: ExportCancel::new(),
            pages: ScanCancel::new(),
        }
    }

    fn cancel(&self) {
        self.git.cancel();
        self.export.cancel();
        self.pages.cancel();
    }

    fn is_cancelled(&self) -> bool {
        self.git.is_cancelled() || self.export.is_cancelled() || self.pages.is_cancelled()
    }
}

fn prepare_docs_site(
    service: Arc<dyn GitHubService>,
    builder: Arc<dyn DocsSiteBuilder>,
    publisher: Arc<dyn DocsSitePublisher>,
    context: DocsPublishContext,
    cancel: &DocsCancel,
    report: &impl Fn(String, Option<f32>),
) -> Result<(DocsSitePreview, StagedDocsSession), DocsRunError> {
    let folder = folder_name(&context.root);
    let work = TempStagingDir::create("pica-docs-site").map_err(DocsRunError::Io)?;
    if cancel.is_cancelled() {
        return Err(DocsRunError::Cancelled);
    }
    report(i18n::tr("github.docs_checking"), Some(0.1));
    let docs = service.find_docs_repo().map_err(DocsRunError::Account)?;
    if cancel.is_cancelled() {
        return Err(DocsRunError::Cancelled);
    }
    let target = DocsPublishTarget {
        site: work.path().join("site"),
        cache: context.cache_dir.clone(),
        url: docs.clone_url(),
        branch: PAGES_BRANCH.to_owned(),
        folder: folder.clone(),
    };
    report(i18n::tr("publish_progress.check_target"), Some(0.15));
    publisher
        .check_target(&target, &cancel.git)
        .map_err(map_docs_git_err)?;
    let root_url = github_pages_url(&docs.clone_url()).ok_or(DocsRunError::NoPagesAddress)?;
    let address = docs_site_address(&root_url, &folder);

    report(i18n::tr("github.docs_building"), Some(0.25));
    let built = builder
        .build(&target.site, &address, &cancel.export, &mut |progress| {
            let (msg, frac) = match progress {
                SiteBuildProgress::Preparing(p) => (
                    i18n::text(
                        "publish_progress.prepare",
                        &[
                            arg("done", &p.done.to_string()),
                            arg("total", &p.total.to_string()),
                        ],
                        "Preparing pages…",
                    ),
                    Some(0.25 + 0.2 * ratio(p.done, p.total)),
                ),
                SiteBuildProgress::Writing(p) => (
                    i18n::text(
                        "publish_progress.write",
                        &[
                            arg("done", &p.done.to_string()),
                            arg("total", &p.total.to_string()),
                        ],
                        "Writing pages…",
                    ),
                    Some(0.45 + 0.25 * ratio(p.done, p.total)),
                ),
                SiteBuildProgress::Finishing => (i18n::tr("publish_progress.finish"), Some(0.72)),
            };
            report(msg, frac);
        })
        .map_err(map_docs_export_err)?;
    if cancel.is_cancelled() {
        return Err(DocsRunError::Cancelled);
    }

    report(i18n::tr("github.docs_planning"), Some(0.8));
    let index_title = i18n::text(
        "github.docs_index_title",
        &[arg("login", docs.owner())],
        "docs",
    );
    let (plan, enables_pages, root_conflict, root_skipped) = match &docs {
        DocsRepository::Present(repo) => {
            report(i18n::tr("publish_progress.check_pages"), Some(0.82));
            let pages_on = service
                .pages_address(repo)
                .map_err(DocsRunError::Account)?
                .is_some();
            report(i18n::tr("publish_progress.compare"), Some(0.86));
            let auth = service.git_auth().map_err(DocsRunError::Account)?;
            let base_plan = publisher
                .plan(&target, auth.as_ref(), &cancel.git)
                .map_err(map_docs_git_err)?;
            let (merged, conflict, skipped) = add_docs_root(
                &DocsRootServices {
                    publisher: publisher.as_ref(),
                    builder: builder.as_ref(),
                    work_root: work.path(),
                },
                &index_title,
                base_plan,
                cancel,
                report,
            )?;
            (merged, !pages_on, conflict, skipped)
        }
        DocsRepository::Absent { .. } => {
            report(i18n::tr("publish_progress.overview"), Some(0.9));
            let summary = std::fs::read_to_string(target.site.join(SITE_SUMMARY)).ok();
            let sites: Vec<DocsSite> = summary
                .map(|summary| DocsSite {
                    folder: folder.clone(),
                    summary,
                })
                .into_iter()
                .collect();
            let root_dir = fresh_dir(&work.path().join("root")).map_err(DocsRunError::Io)?;
            let index_files = builder
                .build_index(&root_dir, &index_title, sites, &cancel.export)
                .map_err(map_docs_export_err)?;
            let summary = DocsPlanSummary {
                added: built.pages + built.assets + index_files.len(),
                modified: 0,
                removed: 0,
            };
            (summary, true, None, None)
        }
    };

    let preview = DocsSitePreview {
        built: built.clone(),
        plan,
        address,
        repository: format!("{}/{DOCS_REPO_NAME}", docs.owner()),
        creates_repository: matches!(docs, DocsRepository::Absent { .. }),
        enables_pages,
        root_conflict,
        root_skipped,
    };
    let session = StagedDocsSession {
        service,
        builder,
        publisher,
        context,
        folder,
        docs,
        built,
        work,
    };
    Ok((preview, session))
}

struct DocsRootServices<'a> {
    publisher: &'a dyn DocsSitePublisher,
    builder: &'a dyn DocsSiteBuilder,
    work_root: &'a Path,
}

fn add_docs_root(
    services: &DocsRootServices<'_>,
    index_title: &str,
    base: DocsPlanSummary,
    cancel: &DocsCancel,
    report: &impl Fn(String, Option<f32>),
) -> Result<(DocsPlanSummary, Option<String>, Option<String>), DocsRunError> {
    if cancel.is_cancelled() {
        return Err(DocsRunError::Cancelled);
    }
    report(i18n::tr("publish_progress.overview"), Some(0.92));
    let sites = services
        .publisher
        .sites()
        .map_err(map_docs_git_err)?
        .into_iter()
        .map(|s| DocsSite {
            folder: s.folder,
            summary: s.summary,
        })
        .collect();
    let root_dir = fresh_dir(&services.work_root.join("root")).map_err(DocsRunError::Io)?;
    services
        .builder
        .build_index(&root_dir, index_title, sites, &cancel.export)
        .map_err(map_docs_export_err)?;
    if cancel.is_cancelled() {
        return Err(DocsRunError::Cancelled);
    }
    match services.publisher.add_root_files(&root_dir, &cancel.git) {
        Ok(with_root) => Ok((with_root, None, None)),
        Err(GitError::RootFileNotOwned { path }) => Ok((base, Some(path), None)),
        Err(GitError::Cancelled) => Err(DocsRunError::Cancelled),
        Err(err) => Ok((base, None, Some(describe_git_error(&err)))),
    }
}

fn execute_docs_push_and_pages(
    session: &StagedDocsSession,
    cancel: &DocsCancel,
    report: &impl Fn(String, Option<f32>),
) -> Result<(String, Repo), DocsPushFailure> {
    if cancel.is_cancelled() {
        return Err(DocsPushFailure::BeforePush(DocsRunError::Cancelled));
    }
    report(i18n::tr("publish_progress.visibility"), Some(0.15));
    if let (Some(before), Some(now)) = (
        session.built.visibility_digest.as_ref(),
        session.builder.visibility_digest(),
    ) {
        let current = now.map_err(|e| DocsPushFailure::BeforePush(DocsRunError::Export(e)))?;
        if &current != before {
            return Err(DocsPushFailure::BeforePush(DocsRunError::VisibilityChanged));
        }
    }
    if cancel.is_cancelled() {
        return Err(DocsPushFailure::BeforePush(DocsRunError::Cancelled));
    }
    let repo = match &session.docs {
        DocsRepository::Present(repo) => repo.clone(),
        DocsRepository::Absent { .. } => {
            report(i18n::tr("publish_progress.create"), Some(0.3));
            let created = session
                .service
                .create_docs_repo()
                .map_err(|e| DocsPushFailure::BeforePush(DocsRunError::Account(e)))?;
            if cancel.is_cancelled() {
                return Err(DocsPushFailure::BeforePush(DocsRunError::Cancelled));
            }
            let target = DocsPublishTarget {
                site: session.site_dir(),
                cache: session.context.cache_dir.clone(),
                url: created.clone_url.clone(),
                branch: PAGES_BRANCH.to_owned(),
                folder: session.folder.clone(),
            };
            let auth = session
                .service
                .git_auth()
                .map_err(|e| DocsPushFailure::BeforePush(DocsRunError::Account(e)))?;
            let base = session
                .publisher
                .plan(&target, auth.as_ref(), &cancel.git)
                .map_err(|e| DocsPushFailure::BeforePush(map_docs_git_err(e)))?;
            let index_title = i18n::text(
                "github.docs_index_title",
                &[arg("login", &created.owner)],
                "docs",
            );
            let _ = add_docs_root(
                &DocsRootServices {
                    publisher: session.publisher.as_ref(),
                    builder: session.builder.as_ref(),
                    work_root: session.work.path(),
                },
                &index_title,
                base,
                cancel,
                report,
            )
            .map_err(DocsPushFailure::BeforePush)?;
            created
        }
    };
    let auth = session
        .service
        .git_auth()
        .map_err(|e| DocsPushFailure::BeforePush(DocsRunError::Account(e)))?;
    if cancel.is_cancelled() {
        return Err(DocsPushFailure::BeforePush(DocsRunError::Cancelled));
    }
    report(i18n::tr("publish_progress.upload"), Some(0.6));
    session
        .publisher
        .push(auth.as_ref(), &cancel.git)
        .map_err(|err| match err {
            GitError::Timeout(d) => DocsPushFailure::BeforePush(DocsRunError::PushTimeout(d)),
            GitError::Cancelled => DocsPushFailure::BeforePush(DocsRunError::PushCancelled),
            other => DocsPushFailure::BeforePush(DocsRunError::Git(other)),
        })?;
    report(i18n::tr("github.docs_enabling_pages"), Some(0.85));
    let checkpoint = PagesCheckpoint {
        repository: repo.clone(),
        folder: session.folder.clone(),
        context: session.context.clone(),
    };
    let pages_root = session
        .service
        .ensure_pages(&repo, &cancel.pages)
        .map_err(|err| DocsPushFailure::AfterPush {
            checkpoint: Box::new(checkpoint.clone()),
            error: err,
        })?;
    let url = docs_site_address(&pages_root, &session.folder);
    record_github_pages_publish(&session.context, &url);
    Ok((url, repo))
}

fn record_github_pages_publish(context: &DocsPublishContext, url: &str) {
    let git = GitConfig::system()
        .with_push(context.push_command)
        .with_timeouts(Timeouts::site_publish());
    let service = PublishService::new(
        Arc::new(Registry::builtin()),
        PublishContext {
            root: context.root.clone(),
            config: context.config,
            environment: Arc::clone(&context.environment),
            git,
            credentials: Arc::new(MemoryCredentials::new()),
        },
    );
    let _ = service.record_published(
        GITHUB_PAGES_KIND,
        &ConfigValues::new(),
        Some(url.to_owned()),
    );
}

#[derive(Debug)]
enum DocsRunError {
    Account(AccountError),
    Export(ExportError),
    Git(GitError),
    Io(std::io::Error),
    NoPagesAddress,
    VisibilityChanged,
    Cancelled,
    PushCancelled,
    PushTimeout(Duration),
}

enum DocsPushFailure {
    BeforePush(DocsRunError),
    AfterPush {
        checkpoint: Box<PagesCheckpoint>,
        error: AccountError,
    },
}

fn map_docs_git_err(error: GitError) -> DocsRunError {
    match error {
        GitError::Cancelled => DocsRunError::Cancelled,
        other => DocsRunError::Git(other),
    }
}

fn map_docs_export_err(error: ExportError) -> DocsRunError {
    match error {
        ExportError::Cancelled => DocsRunError::Cancelled,
        other => DocsRunError::Export(other),
    }
}

fn describe_docs_error(error: &DocsRunError) -> String {
    match error {
        DocsRunError::PushCancelled => i18n::tr("publish_progress.upload_cancelled"),
        DocsRunError::PushTimeout(d) => i18n::text(
            "publish_progress.upload_timeout",
            &[arg("seconds", &d.as_secs().max(1).to_string())],
            "The push timed out.",
        ),
        DocsRunError::Cancelled => i18n::tr("github.docs_cancelled"),
        DocsRunError::VisibilityChanged => i18n::tr("site_visibility.changed_while_building"),
        DocsRunError::Account(err) => i18n::text(
            "github.docs_failed",
            &[arg("message", &explain_account_error(err))],
            "The docs site could not be published.",
        ),
        DocsRunError::Export(err) => i18n::text(
            "github.docs_failed",
            &[arg("message", &err.to_string())],
            "The docs site could not be published.",
        ),
        DocsRunError::Git(err) => i18n::text(
            "github.docs_failed",
            &[arg("message", &describe_git_error(err))],
            "The docs site could not be published.",
        ),
        DocsRunError::Io(err) => i18n::text(
            "github.docs_failed",
            &[arg("message", &err.to_string())],
            "The docs site could not be published.",
        ),
        DocsRunError::NoPagesAddress => i18n::text(
            "github.docs_failed",
            &[arg("message", &i18n::tr("github.error_protocol"))],
            "The docs site could not be published.",
        ),
    }
}

fn fresh_dir(dir: &Path) -> Result<PathBuf, std::io::Error> {
    match std::fs::remove_dir_all(dir) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err),
        _ => {}
    }
    std::fs::create_dir_all(dir)?;
    Ok(dir.to_path_buf())
}

fn ratio(done: usize, total: usize) -> f32 {
    if total == 0 {
        0.0
    } else {
        (done.min(total) as f32) / (total as f32)
    }
}

// ---------------------------------------------------------------------------
// Host state machine & events
// ---------------------------------------------------------------------------

/// High-level GitHub account state displayed in the Activity Bar and menus.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AccountState {
    SignedOut,
    Restoring,
    SignedIn(User),
    /// Signed in, but credentials live only in memory and will not survive restart.
    MemoryOnlyWarning(User),
    /// Saved credentials could not be read from the keychain.
    Unreadable,
}

impl AccountState {
    #[must_use]
    pub(crate) fn user(&self) -> Option<&User> {
        match self {
            Self::SignedIn(user) | Self::MemoryOnlyWarning(user) => Some(user),
            Self::SignedOut | Self::Restoring | Self::Unreadable => None,
        }
    }

    #[must_use]
    pub(crate) fn is_signed_in(&self) -> bool {
        self.user().is_some()
    }
}

/// Continuation invoked automatically once Device Flow sign-in finishes.
#[derive(Clone)]
pub(crate) enum SignInContinuation {
    CreateRepo { root: PathBuf, folder: String },
    PublishDocsSite(Box<DocsPublishContext>),
}

/// Visual severity for toasts emitted by [`GitHubHostState`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GitHubNoticeKind {
    Info,
    Success,
    Warning,
    Error,
}

/// Optional call-to-action attached to a [`GitHubNotice`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GitHubNoticeAction {
    SignInAgain,
    OpenUrl(String),
}

/// Toast notification queued for the host workbench.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GitHubNotice {
    pub kind: GitHubNoticeKind,
    pub message: String,
    pub action: Option<GitHubNoticeAction>,
}

/// Side-effect actions requested from the enclosing workbench.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GitHubHostAction {
    OpenCreateRepoRequested,
    OpenPublishDocsRequested,
    RepositoryCreated(Repo),
    DocsSitePublished { url: String, repository: String },
    ManageSiteVisibility,
}

#[derive(Clone, Debug)]
enum SignInDialogPhase {
    RequestingCode,
    WaitingForUser { code: SignInCode, deadline: Instant },
    Failed(AccountError),
}

struct SignInDialogState {
    attempt: u64,
    phase: SignInDialogPhase,
    cancel: Arc<AtomicBool>,
    continuation: Option<SignInContinuation>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CreateRepoPending {
    Idle,
    ReplaceOrigin,
    Link { created: Repo, replace_origin: bool },
}

struct CreateRepoDialogState {
    root: PathBuf,
    busy: bool,
    cancel: Option<CancelToken>,
    error: Option<String>,
    pending: CreateRepoPending,
}

struct DocsReviewState {
    preview: DocsSitePreview,
    staged: StagedDocsSession,
    local_preview_url: Option<String>,
    error: Option<String>,
}

enum DocsSiteStage {
    Preparing {
        detail: String,
        progress: Option<f32>,
    },
    Review(Box<DocsReviewState>),
    Publishing {
        detail: String,
        progress: Option<f32>,
    },
    PagesRecovery {
        checkpoint: Box<PagesCheckpoint>,
        error: String,
        busy: bool,
    },
    Completed {
        url: String,
        repository: String,
    },
    Failed {
        message: String,
        context: Box<DocsPublishContext>,
    },
}

struct DocsSiteDialogState {
    run_id: u64,
    stage: DocsSiteStage,
    cancel: DocsCancel,
}

enum GitHubEvent {
    Restored {
        startup: bool,
        result: Result<Option<User>, AccountError>,
    },
    DeviceCodeReady {
        attempt: u64,
        result: Result<SignInCode, AccountError>,
    },
    DeviceFlowFinished {
        attempt: u64,
        result: Result<SavedSignIn, AccountError>,
    },
    SignedOut(Result<(), AccountError>),
    CreateRepoFinished {
        replace_origin: bool,
        result: Result<Repo, CreateRepoError>,
    },
    DocsProgress {
        run_id: u64,
        detail: String,
        progress: Option<f32>,
    },
    DocsPrepared {
        run_id: u64,
        context: Box<DocsPublishContext>,
        result: Result<Box<(DocsSitePreview, StagedDocsSession)>, DocsRunError>,
    },
    DocsPushed {
        run_id: u64,
        context: Box<DocsPublishContext>,
        result: Result<(String, Repo), DocsPushFailure>,
    },
    DocsPagesRetried {
        run_id: u64,
        checkpoint: Box<PagesCheckpoint>,
        result: Result<String, AccountError>,
    },
}

/// Complete Rune host state for the `github` plugin.
pub(crate) struct GitHubHostState {
    service: Arc<dyn GitHubService>,
    account: AccountState,
    menu_open: bool,
    site_publishing_enabled: bool,
    sign_in_attempt: u64,
    sign_in_dialog: Option<SignInDialogState>,
    create_repo_dialog: Option<CreateRepoDialogState>,
    create_repo_name: TextEdit,
    create_repo_desc: TextEdit,
    docs_run_id: u64,
    docs_dialog: Option<DocsSiteDialogState>,
    code_copy_btn: CopyButtonState,
    docs_url_copy_btn: CopyButtonState,
    events_tx: mpsc::Sender<GitHubEvent>,
    events_rx: mpsc::Receiver<GitHubEvent>,
    waker: Option<Waker>,
    notices: Vec<GitHubNotice>,
    actions: Vec<GitHubHostAction>,
    #[cfg(test)]
    test_docs_hooks: Option<(Arc<dyn DocsSiteBuilder>, Arc<dyn DocsSitePublisher>)>,
}

impl GitHubHostState {
    /// Creates a production host state using [`LiveGitHubService::production`].
    #[must_use]
    pub(crate) fn production() -> Self {
        Self::new(Arc::new(LiveGitHubService::production()))
    }

    /// Creates a host state backed by `service`.
    #[must_use]
    pub(crate) fn new(service: Arc<dyn GitHubService>) -> Self {
        let (events_tx, events_rx) = mpsc::channel();
        let initial = match service.current() {
            Some(user) => Self::signed_in_variant(service.as_ref(), user),
            None => AccountState::SignedOut,
        };
        Self {
            service,
            account: initial,
            menu_open: false,
            site_publishing_enabled: true,
            sign_in_attempt: 0,
            sign_in_dialog: None,
            create_repo_dialog: None,
            create_repo_name: TextEdit::default(),
            create_repo_desc: TextEdit::default(),
            docs_run_id: 0,
            docs_dialog: None,
            code_copy_btn: CopyButtonState::new(),
            docs_url_copy_btn: CopyButtonState::new(),
            events_tx,
            events_rx,
            waker: None,
            notices: Vec::new(),
            actions: Vec::new(),
            #[cfg(test)]
            test_docs_hooks: None,
        }
    }

    fn signed_in_variant(service: &dyn GitHubService, user: User) -> AccountState {
        if service.persistent() == Some(false) {
            AccountState::MemoryOnlyWarning(user)
        } else {
            AccountState::SignedIn(user)
        }
    }

    /// Registers a Rune window waker so background completions repaint promptly.
    pub(crate) fn set_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    /// Controls whether "Publish GitHub docs site…" appears in the account menu.
    pub(crate) fn set_site_publishing_enabled(&mut self, enabled: bool) {
        self.site_publishing_enabled = enabled;
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn account(&self) -> &AccountState {
        &self.account
    }

    #[must_use]
    pub(crate) fn is_signed_in(&self) -> bool {
        self.account.is_signed_in()
    }

    /// Drains queued user notices (toasts).
    pub(crate) fn take_notices(&mut self) -> Vec<GitHubNotice> {
        std::mem::take(&mut self.notices)
    }

    /// Drains queued host actions (visibility manager, refresh Git/Publish panels, etc.).
    pub(crate) fn take_actions(&mut self) -> Vec<GitHubHostAction> {
        std::mem::take(&mut self.actions)
    }

    /// Provides Git HTTPS askpass credentials when signed in (may refresh an expiring token).
    #[cfg(test)]
    pub(crate) fn https_auth(&mut self) -> Result<Option<HttpsAuth>, AccountError> {
        let result = self.service.git_auth();
        if let Err(ref err) = result {
            self.handle_auth_error(err);
        } else {
            self.check_persist_warning();
        }
        result
    }

    /// Handles an [`AccountError`] returned from any GitHub or Git HTTPS call.
    pub(crate) fn handle_auth_error(&mut self, error: &AccountError) {
        if *error == AccountError::NeedsSignIn {
            self.account = AccountState::SignedOut;
            self.menu_open = false;
            self.notices.push(GitHubNotice {
                kind: GitHubNoticeKind::Warning,
                message: i18n::tr("github.sign_in_expired"),
                action: Some(GitHubNoticeAction::SignInAgain),
            });
        }
        self.check_persist_warning();
    }

    fn check_persist_warning(&mut self) {
        if self.service.take_persist_warning() {
            if let Some(user) = self.account.user().cloned() {
                self.account = AccountState::MemoryOnlyWarning(user);
            }
            self.notices.push(GitHubNotice {
                kind: GitHubNoticeKind::Warning,
                message: i18n::tr("github.persist_warning"),
                action: None,
            });
        }
    }

    /// Restores any saved sign-in in the background (`startup == true` avoids keychain prompts).
    pub(crate) fn restore_saved(&mut self, startup: bool) {
        if self.account.is_signed_in() {
            return;
        }
        self.account = AccountState::Restoring;
        let service = Arc::clone(&self.service);
        let tx = self.events_tx.clone();
        let waker = self.waker.clone();
        let _ = spawn("github-restore".to_owned(), move || {
            let result = if startup {
                service.restore_on_startup()
            } else {
                service.restore()
            };
            let _ = tx.send(GitHubEvent::Restored { startup, result });
            wake(&waker);
        });
    }

    /// Starts the OAuth Device Flow sign-in dialog, optionally chaining a continuation.
    pub(crate) fn start_sign_in(&mut self, continuation: Option<SignInContinuation>) {
        self.menu_open = false;
        if let Some(user) = self.account.user().cloned() {
            if let Some(next) = continuation {
                self.run_continuation(next);
            } else {
                self.notices.push(GitHubNotice {
                    kind: GitHubNoticeKind::Info,
                    message: i18n::text(
                        "github.already_signed_in",
                        &[arg("login", &user.login)],
                        &format!("Already signed in as {}.", user.login),
                    ),
                    action: None,
                });
            }
            return;
        }
        if let Some(prev) = self.sign_in_dialog.take() {
            prev.cancel.store(true, Ordering::SeqCst);
        }
        self.sign_in_attempt = self.sign_in_attempt.saturating_add(1);
        let attempt = self.sign_in_attempt;
        let cancel = Arc::new(AtomicBool::new(false));
        self.sign_in_dialog = Some(SignInDialogState {
            attempt,
            phase: SignInDialogPhase::RequestingCode,
            cancel,
            continuation,
        });
        let service = Arc::clone(&self.service);
        let tx = self.events_tx.clone();
        let waker = self.waker.clone();
        let _ = spawn("github-device-code".to_owned(), move || {
            let result = service.start_device_flow();
            let _ = tx.send(GitHubEvent::DeviceCodeReady { attempt, result });
            wake(&waker);
        });
    }

    /// Cancels and closes any in-progress Device Flow sign-in.
    pub(crate) fn cancel_sign_in(&mut self) {
        if let Some(dialog) = self.sign_in_dialog.take() {
            dialog.cancel.store(true, Ordering::SeqCst);
            self.sign_in_attempt = self.sign_in_attempt.saturating_add(1);
        }
    }

    /// Signs out of GitHub in the background.
    pub(crate) fn sign_out(&mut self) {
        self.menu_open = false;
        let service = Arc::clone(&self.service);
        let tx = self.events_tx.clone();
        let waker = self.waker.clone();
        let _ = spawn("github-sign-out".to_owned(), move || {
            let result = service.sign_out();
            let _ = tx.send(GitHubEvent::SignedOut(result));
            wake(&waker);
        });
    }

    /// Opens "Create repository on GitHub…", chaining sign-in first if signed out.
    pub(crate) fn open_create_repo(&mut self, root: PathBuf, folder: String) {
        self.menu_open = false;
        if !self.is_signed_in() {
            self.start_sign_in(Some(SignInContinuation::CreateRepo { root, folder }));
            return;
        }
        let suggested = suggest_repo_name(&folder);
        self.create_repo_name = TextEdit::new(&suggested);
        self.create_repo_desc = TextEdit::default();
        self.create_repo_dialog = Some(CreateRepoDialogState {
            root,
            busy: false,
            cancel: None,
            error: None,
            pending: CreateRepoPending::Idle,
        });
    }

    /// Submits the Create Repository dialog (create, replace origin, or retry link).
    pub(crate) fn submit_create_repo(&mut self) {
        let Some(dialog) = self.create_repo_dialog.as_mut() else {
            return;
        };
        if dialog.busy {
            return;
        }
        let name = self.create_repo_name.text.trim().to_owned();
        let desc = self.create_repo_desc.text.trim().to_owned();
        let pending = dialog.pending.clone();
        let root = dialog.root.clone();

        let (replace_origin, link_only) = match pending {
            CreateRepoPending::Idle => {
                if name.is_empty() {
                    dialog.error = Some(i18n::tr("github.name_required"));
                    return;
                }
                (false, None)
            }
            CreateRepoPending::ReplaceOrigin => {
                if name.is_empty() {
                    dialog.error = Some(i18n::tr("github.name_required"));
                    return;
                }
                (true, None)
            }
            CreateRepoPending::Link {
                created,
                replace_origin,
            } => (replace_origin, Some(created)),
        };

        let cancel = CancelToken::new();
        dialog.busy = true;
        dialog.error = None;
        dialog.cancel = Some(cancel.clone());

        let service = Arc::clone(&self.service);
        let tx = self.events_tx.clone();
        let waker = self.waker.clone();
        let request = NewRepo {
            name,
            description: (!desc.is_empty()).then_some(desc),
            private: false,
        };
        let _ = spawn("github-create-repo".to_owned(), move || {
            let result = match link_only {
                Some(created) => link_folder(&root, &created.clone_url, replace_origin, &cancel)
                    .map(|()| created),
                None => create_and_link(service.as_ref(), &root, &request, replace_origin, &cancel),
            };
            let _ = tx.send(GitHubEvent::CreateRepoFinished {
                replace_origin,
                result,
            });
            wake(&waker);
        });
    }

    /// Cancels and closes the Create Repository dialog.
    pub(crate) fn close_create_repo(&mut self) {
        if let Some(dialog) = self.create_repo_dialog.take()
            && let Some(cancel) = dialog.cancel
        {
            cancel.cancel();
        }
    }

    /// Starts the guided "Publish GitHub docs site…" flow, signing in first if needed.
    pub(crate) fn start_publish_docs_site(&mut self, context: DocsPublishContext) {
        self.menu_open = false;
        if !self.is_signed_in() {
            self.start_sign_in(Some(SignInContinuation::PublishDocsSite(Box::new(context))));
            return;
        }
        self.begin_docs_prepare(context);
    }

    fn begin_docs_prepare(&mut self, context: DocsPublishContext) {
        if let Some(prev) = self.docs_dialog.take() {
            prev.cancel.cancel();
        }
        self.docs_run_id = self.docs_run_id.saturating_add(1);
        let run_id = self.docs_run_id;
        let cancel = DocsCancel::new();
        self.docs_dialog = Some(DocsSiteDialogState {
            run_id,
            stage: DocsSiteStage::Preparing {
                detail: i18n::tr("github.docs_checking"),
                progress: None,
            },
            cancel: cancel.clone(),
        });

        let service = Arc::clone(&self.service);
        let (builder, publisher) = self.docs_services(&context);
        let tx = self.events_tx.clone();
        let waker = self.waker.clone();
        let _ = spawn("github-docs-prepare".to_owned(), move || {
            let progress_tx = tx.clone();
            let progress_waker = waker.clone();
            let result = prepare_docs_site(
                service,
                builder,
                publisher,
                context.clone(),
                &cancel,
                &move |detail, progress| {
                    let _ = progress_tx.send(GitHubEvent::DocsProgress {
                        run_id,
                        detail,
                        progress,
                    });
                    wake(&progress_waker);
                },
            );
            let _ = tx.send(GitHubEvent::DocsPrepared {
                run_id,
                context: Box::new(context),
                result: result.map(Box::new),
            });
            wake(&waker);
        });
    }

    fn docs_services(
        &self,
        context: &DocsPublishContext,
    ) -> (Arc<dyn DocsSiteBuilder>, Arc<dyn DocsSitePublisher>) {
        #[cfg(test)]
        if let Some((b, p)) = &self.test_docs_hooks {
            return (Arc::clone(b), Arc::clone(p));
        }
        let title = folder_name(&context.root);
        let builder: Arc<dyn DocsSiteBuilder> = Arc::new(WorkspaceSiteBuilder {
            root: context.root.clone(),
            config: context.config,
            environment: Arc::clone(&context.environment),
            title,
        });
        let publisher: Arc<dyn DocsSitePublisher> = Arc::new(GitDocsPublisher::new(
            GitConfig::system()
                .with_push(context.push_command)
                .with_timeouts(Timeouts::site_publish()),
        ));
        (builder, publisher)
    }

    /// Confirms the staged docs-site preview and pushes `gh-pages` + enables Pages.
    pub(crate) fn confirm_docs_publish(&mut self) {
        let Some(dialog) = self.docs_dialog.as_mut() else {
            return;
        };
        let run_id = dialog.run_id;
        let cancel = dialog.cancel.clone();
        let prev = std::mem::replace(
            &mut dialog.stage,
            DocsSiteStage::Publishing {
                detail: i18n::tr("github.docs_publishing"),
                progress: Some(0.1),
            },
        );
        let DocsSiteStage::Review(review) = prev else {
            dialog.stage = prev;
            return;
        };
        let staged = review.staged;
        let context = staged.context.clone();
        let tx = self.events_tx.clone();
        let waker = self.waker.clone();
        let _ = spawn("github-docs-push".to_owned(), move || {
            let progress_tx = tx.clone();
            let progress_waker = waker.clone();
            let result = execute_docs_push_and_pages(&staged, &cancel, &move |detail, progress| {
                let _ = progress_tx.send(GitHubEvent::DocsProgress {
                    run_id,
                    detail,
                    progress,
                });
                wake(&progress_waker);
            });
            drop(staged);
            let _ = tx.send(GitHubEvent::DocsPushed {
                run_id,
                context: Box::new(context),
                result,
            });
            wake(&waker);
        });
    }

    /// Retries enabling GitHub Pages after a confirmed push without pushing again.
    pub(crate) fn retry_docs_pages(&mut self) {
        let Some(dialog) = self.docs_dialog.as_mut() else {
            return;
        };
        let run_id = dialog.run_id;
        let DocsSiteStage::PagesRecovery {
            checkpoint, busy, ..
        } = &mut dialog.stage
        else {
            return;
        };
        if *busy {
            return;
        }
        *busy = true;
        let checkpoint = checkpoint.clone();
        let cancel = ScanCancel::new();
        dialog.cancel.pages = cancel.clone();
        let service = Arc::clone(&self.service);
        let tx = self.events_tx.clone();
        let waker = self.waker.clone();
        let _ = spawn("github-docs-pages".to_owned(), move || {
            let result = service
                .ensure_pages(&checkpoint.repository, &cancel)
                .map(|root| {
                    let url = docs_site_address(&root, &checkpoint.folder);
                    record_github_pages_publish(&checkpoint.context, &url);
                    url
                });
            let _ = tx.send(GitHubEvent::DocsPagesRetried {
                run_id,
                checkpoint,
                result,
            });
            wake(&waker);
        });
    }

    /// Cancels and closes the Docs Site dialog (drops staging dir off the UI thread).
    pub(crate) fn close_docs_dialog(&mut self) {
        if let Some(dialog) = self.docs_dialog.take() {
            dialog.cancel.cancel();
            self.docs_run_id = self.docs_run_id.saturating_add(1);
            if matches!(dialog.stage, DocsSiteStage::Review(_)) {
                let _ = spawn("github-docs-cleanup".to_owned(), move || drop(dialog));
            }
        }
    }

    /// Retires all GitHub overlays and cancels in-flight work when the `github` plugin disables.
    pub(crate) fn teardown(&mut self) {
        self.menu_open = false;
        self.cancel_sign_in();
        self.close_create_repo();
        self.close_docs_dialog();
    }

    fn run_continuation(&mut self, continuation: SignInContinuation) {
        match continuation {
            SignInContinuation::CreateRepo { root, folder } => self.open_create_repo(root, folder),
            SignInContinuation::PublishDocsSite(ctx) => self.begin_docs_prepare(*ctx),
        }
    }

    /// Polls background results and transient UI timers (`CopyButton` + device-code countdown).
    pub(crate) fn poll(&mut self, now: f64, tx: Option<&mut Tx>) -> bool {
        let mut changed = false;
        if self.code_copy_btn.poll(now) {
            changed = true;
        }
        if self.docs_url_copy_btn.poll(now) {
            changed = true;
        }
        while let Ok(event) = self.events_rx.try_recv() {
            self.apply_event(event);
            changed = true;
        }
        if let Some(dialog) = &self.sign_in_dialog
            && matches!(dialog.phase, SignInDialogPhase::WaitingForUser { .. })
            && let Some(tx) = tx
        {
            tx.wake_after(Duration::from_secs(1));
        }
        changed
    }

    fn apply_event(&mut self, event: GitHubEvent) {
        match event {
            GitHubEvent::Restored { startup, result } => match result {
                Ok(Some(user)) => {
                    self.account = Self::signed_in_variant(self.service.as_ref(), user);
                }
                Ok(None) => {
                    if matches!(self.account, AccountState::Restoring) {
                        self.account = AccountState::SignedOut;
                    }
                }
                Err(_) => {
                    self.account = if startup {
                        AccountState::Unreadable
                    } else {
                        self.notices.push(GitHubNotice {
                            kind: GitHubNoticeKind::Error,
                            message: i18n::tr("github.unreadable"),
                            action: None,
                        });
                        AccountState::Unreadable
                    };
                }
            },
            GitHubEvent::DeviceCodeReady { attempt, result } => {
                let Some(dialog) = self.sign_in_dialog.as_mut() else {
                    return;
                };
                if dialog.attempt != attempt {
                    return;
                }
                match result {
                    Ok(code) => {
                        let deadline = Instant::now() + code.expires_in;
                        dialog.phase = SignInDialogPhase::WaitingForUser { code, deadline };
                        let cancel = Arc::clone(&dialog.cancel);
                        let service = Arc::clone(&self.service);
                        let tx = self.events_tx.clone();
                        let waker = self.waker.clone();
                        let _ = spawn("github-device-poll".to_owned(), move || {
                            let result = service.poll_device_flow(cancel);
                            let _ = tx.send(GitHubEvent::DeviceFlowFinished { attempt, result });
                            wake(&waker);
                        });
                    }
                    Err(AccountError::Cancelled) => {
                        self.sign_in_dialog = None;
                    }
                    Err(error) => {
                        dialog.phase = SignInDialogPhase::Failed(error);
                    }
                }
            }
            GitHubEvent::DeviceFlowFinished { attempt, result } => {
                let active = self
                    .sign_in_dialog
                    .as_ref()
                    .is_some_and(|d| d.attempt == attempt);
                if !active {
                    if let Ok(saved) = result {
                        let service = Arc::clone(&self.service);
                        let _ = spawn("github-undo-stale-signin".to_owned(), move || {
                            let _ = service.undo_sign_in(&saved);
                        });
                    }
                    return;
                }
                match result {
                    Ok(saved) => {
                        let continuation = self.sign_in_dialog.take().and_then(|d| d.continuation);
                        let login = saved.user.login.clone();
                        self.account = Self::signed_in_variant(self.service.as_ref(), saved.user);
                        self.notices.push(GitHubNotice {
                            kind: GitHubNoticeKind::Success,
                            message: i18n::text(
                                "github.signed_in_toast",
                                &[arg("login", &login)],
                                &format!("Signed in as {login}"),
                            ),
                            action: None,
                        });
                        if let Some(next) = continuation {
                            self.run_continuation(next);
                        }
                    }
                    Err(AccountError::Cancelled) => {
                        self.sign_in_dialog = None;
                    }
                    Err(error) => {
                        if let Some(dialog) = self.sign_in_dialog.as_mut() {
                            dialog.phase = SignInDialogPhase::Failed(error);
                        }
                    }
                }
            }
            GitHubEvent::SignedOut(result) => match result {
                Ok(()) => {
                    self.account = AccountState::SignedOut;
                    self.notices.push(GitHubNotice {
                        kind: GitHubNoticeKind::Info,
                        message: i18n::tr("github.signed_out_toast"),
                        action: None,
                    });
                }
                Err(error) => {
                    let reason = explain_account_error(&error);
                    self.notices.push(GitHubNotice {
                        kind: GitHubNoticeKind::Error,
                        message: i18n::text(
                            "github.sign_out_failed",
                            &[arg("message", &reason)],
                            &format!("Could not sign out of GitHub: {reason}"),
                        ),
                        action: None,
                    });
                }
            },
            GitHubEvent::CreateRepoFinished {
                replace_origin,
                result,
            } => {
                let Some(dialog) = self.create_repo_dialog.as_mut() else {
                    return;
                };
                dialog.busy = false;
                dialog.cancel = None;
                match result {
                    Ok(created) => {
                        let repo_name = format!("{}/{}", created.owner, created.name);
                        self.create_repo_dialog = None;
                        self.check_persist_warning();
                        self.notices.push(GitHubNotice {
                            kind: GitHubNoticeKind::Success,
                            message: i18n::text(
                                "github.repository_created",
                                &[arg("repository", &repo_name)],
                                "Created the repository. Commit and push from the Git panel.",
                            ),
                            action: None,
                        });
                        self.actions
                            .push(GitHubHostAction::RepositoryCreated(created));
                    }
                    Err(error) => {
                        dialog.error = Some(describe_create_error(&error));
                        let account_err = match error {
                            CreateRepoError::Account(acc) => Some(acc),
                            CreateRepoError::OriginExists { .. } => {
                                dialog.pending = if let CreateRepoPending::Link {
                                    created, ..
                                } = &dialog.pending
                                {
                                    CreateRepoPending::Link {
                                        created: created.clone(),
                                        replace_origin: true,
                                    }
                                } else {
                                    CreateRepoPending::ReplaceOrigin
                                };
                                None
                            }
                            CreateRepoError::Linking(failure) => {
                                dialog.pending = CreateRepoPending::Link {
                                    created: failure.created,
                                    replace_origin,
                                };
                                None
                            }
                            _ => None,
                        };
                        if let Some(acc) = account_err {
                            self.handle_auth_error(&acc);
                        }
                    }
                }
            }
            GitHubEvent::DocsProgress {
                run_id,
                detail,
                progress,
            } => {
                if let Some(dialog) = self.docs_dialog.as_mut()
                    && dialog.run_id == run_id
                {
                    match &mut dialog.stage {
                        DocsSiteStage::Preparing {
                            detail: d,
                            progress: p,
                        }
                        | DocsSiteStage::Publishing {
                            detail: d,
                            progress: p,
                        } => {
                            *d = detail;
                            *p = progress;
                        }
                        _ => {}
                    }
                }
            }
            GitHubEvent::DocsPrepared {
                run_id,
                context,
                result,
            } => {
                if self.docs_dialog.as_ref().is_none_or(|d| d.run_id != run_id) {
                    return;
                }
                match result {
                    Ok(boxed) => {
                        let (preview, staged) = *boxed;
                        self.check_persist_warning();
                        let local_preview_url = staged.local_preview_url();
                        if let Some(dialog) = self.docs_dialog.as_mut() {
                            dialog.stage = DocsSiteStage::Review(Box::new(DocsReviewState {
                                preview,
                                staged,
                                local_preview_url,
                                error: None,
                            }));
                        }
                    }
                    Err(DocsRunError::Cancelled) => {
                        self.docs_dialog = None;
                    }
                    Err(error) => {
                        if let DocsRunError::Account(ref acc) = error {
                            self.handle_auth_error(acc);
                        }
                        if let Some(dialog) = self.docs_dialog.as_mut() {
                            dialog.stage = DocsSiteStage::Failed {
                                message: describe_docs_error(&error),
                                context,
                            };
                        }
                    }
                }
            }
            GitHubEvent::DocsPushed {
                run_id,
                context,
                result,
            } => {
                if self.docs_dialog.as_ref().is_none_or(|d| d.run_id != run_id) {
                    return;
                }
                match result {
                    Ok((url, repo)) => {
                        self.check_persist_warning();
                        let repository = format!("{}/{}", repo.owner, repo.name);
                        if let Some(dialog) = self.docs_dialog.as_mut() {
                            dialog.stage = DocsSiteStage::Completed {
                                url: url.clone(),
                                repository: repository.clone(),
                            };
                        }
                        self.actions.push(GitHubHostAction::DocsSitePublished {
                            url: url.clone(),
                            repository,
                        });
                        self.notices.push(GitHubNotice {
                            kind: GitHubNoticeKind::Success,
                            message: url.clone(),
                            action: is_site_link(&url).then_some(GitHubNoticeAction::OpenUrl(url)),
                        });
                    }
                    Err(DocsPushFailure::BeforePush(DocsRunError::VisibilityChanged)) => {
                        self.notices.push(GitHubNotice {
                            kind: GitHubNoticeKind::Warning,
                            message: i18n::tr("site_visibility.changed_while_building"),
                            action: None,
                        });
                        self.begin_docs_prepare(*context);
                    }
                    Err(DocsPushFailure::BeforePush(error)) => {
                        if let DocsRunError::Account(ref acc) = error {
                            self.handle_auth_error(acc);
                        }
                        if let Some(dialog) = self.docs_dialog.as_mut() {
                            dialog.stage = DocsSiteStage::Failed {
                                message: describe_docs_error(&error),
                                context,
                            };
                        }
                    }
                    Err(DocsPushFailure::AfterPush { checkpoint, error }) => {
                        self.handle_auth_error(&error);
                        let msg = if error == AccountError::Cancelled {
                            i18n::tr("github.docs_pages_paused")
                        } else {
                            i18n::text(
                                "github.docs_pages_failed",
                                &[arg("message", &explain_account_error(&error))],
                                "The site was pushed. GitHub Pages configuration failed.",
                            )
                        };
                        if let Some(dialog) = self.docs_dialog.as_mut() {
                            dialog.stage = DocsSiteStage::PagesRecovery {
                                checkpoint,
                                error: msg,
                                busy: false,
                            };
                        }
                    }
                }
            }
            GitHubEvent::DocsPagesRetried {
                run_id,
                checkpoint,
                result,
            } => {
                if self.docs_dialog.as_ref().is_none_or(|d| d.run_id != run_id) {
                    return;
                }
                match result {
                    Ok(url) => {
                        let repository = format!(
                            "{}/{}",
                            checkpoint.repository.owner, checkpoint.repository.name
                        );
                        if let Some(dialog) = self.docs_dialog.as_mut() {
                            dialog.stage = DocsSiteStage::Completed {
                                url: url.clone(),
                                repository: repository.clone(),
                            };
                        }
                        self.actions
                            .push(GitHubHostAction::DocsSitePublished { url, repository });
                    }
                    Err(error) => {
                        self.handle_auth_error(&error);
                        if let Some(dialog) = self.docs_dialog.as_mut() {
                            dialog.stage = DocsSiteStage::PagesRecovery {
                                checkpoint,
                                error: i18n::text(
                                    "github.docs_pages_failed",
                                    &[arg("message", &explain_account_error(&error))],
                                    "GitHub Pages configuration failed.",
                                ),
                                busy: false,
                            };
                        }
                    }
                }
            }
        }
    }

    // -----------------------------------------------------------------------
    // Desktop UI rendering
    // -----------------------------------------------------------------------

    /// Renders the Activity Bar account button (avatar initials circle + dropdown menu).
    pub(crate) fn activity_button_view<S: 'static, F>(
        &self,
        theme: WorkbenchTheme,
        overlays: &mut Vec<El>,
        access: F,
    ) -> El
    where
        F: for<'a> Fn(&'a mut S) -> &'a mut Self + Copy + 'static,
    {
        let kit = theme.kit();
        match &self.account {
            AccountState::SignedIn(user) | AccountState::MemoryOnlyWarning(user) => {
                let is_memory = matches!(self.account, AccountState::MemoryOnlyWarning(_));
                let badge = initials(&user.login);
                let tooltip = i18n::text(
                    "github.signed_in_as",
                    &[arg("login", &user.login)],
                    &format!("GitHub: {}", user.login),
                );
                let trigger = el()
                    .key(ACCOUNT_BUTTON_KEY)
                    .role("button")
                    .label(tooltip.clone())
                    .help(tooltip)
                    .focusable(true)
                    .size(28.0, 28.0)
                    .radius(14.0)
                    .fill(if is_memory {
                        theme.warning
                    } else {
                        theme.accent
                    })
                    .center()
                    .child(
                        text(badge)
                            .font(TextStyle::new(11.0, 620.0).lh(14.0))
                            .color(theme.paper),
                    )
                    .on_press(move |s: &mut S| {
                        let gh = access(s);
                        gh.menu_open = !gh.menu_open;
                    });

                let mut menu = Menu::new(ACCOUNT_MENU_KEY)
                    .label(i18n::tr("settings.plugin_github"))
                    .trigger(trigger)
                    .placement(Placement::RightEnd)
                    .open(self.menu_open)
                    .on_close(move |s: &mut S| access(s).menu_open = false)
                    .group_label(menu_header(user));

                if is_memory {
                    menu = menu.custom(
                        el().px(8.0).py(4.0).child(
                            text(i18n::tr("github.not_persistent"))
                                .font(theme.detail)
                                .color(theme.warning)
                                .wrap_anywhere(),
                        ),
                    );
                }

                menu = menu.separator().item(
                    MenuItem::new(i18n::tr("github.create_repository"))
                        .key("github-menu-create-repo")
                        .on_select(move |s: &mut S| {
                            let gh = access(s);
                            gh.menu_open = false;
                            gh.actions.push(GitHubHostAction::OpenCreateRepoRequested);
                        }),
                );

                if self.site_publishing_enabled {
                    menu = menu.item(
                        MenuItem::new(i18n::tr("github.publish_docs"))
                            .key("github-menu-publish-docs")
                            .on_select(move |s: &mut S| {
                                let gh = access(s);
                                gh.menu_open = false;
                                gh.actions.push(GitHubHostAction::OpenPublishDocsRequested);
                            }),
                    );
                }

                menu.separator()
                    .item(
                        MenuItem::new(i18n::tr("github.manage_access"))
                            .key("github-menu-manage-access")
                            .on_select_tx(move |s: &mut S, tx: &mut Tx| {
                                let gh = access(s);
                                gh.menu_open = false;
                                open_https_or_notice(gh, MANAGE_ACCESS_URL, tx);
                            }),
                    )
                    .item(
                        MenuItem::new(i18n::tr("github.menu_sign_out"))
                            .key("github-menu-sign-out")
                            .danger(true)
                            .on_select(move |s: &mut S| access(s).sign_out()),
                    )
                    .build(&kit, overlays)
            }
            AccountState::Unreadable => {
                let trigger = row()
                    .key(ACCOUNT_BUTTON_KEY)
                    .role("button")
                    .label(i18n::tr("github.unreadable"))
                    .help(i18n::tr("github.unreadable"))
                    .focusable(true)
                    .size(34.0, 34.0)
                    .center()
                    .radius(6.0)
                    .hover(theme.hover)
                    .on_press(move |s: &mut S| {
                        let gh = access(s);
                        gh.menu_open = !gh.menu_open;
                    })
                    .child(icon(&ICON_GITHUB, 16.0).color(theme.warning));
                Menu::new(ACCOUNT_MENU_KEY)
                    .label(i18n::tr("github.sign_in"))
                    .trigger(trigger)
                    .placement(Placement::RightEnd)
                    .open(self.menu_open)
                    .on_close(move |s: &mut S| access(s).menu_open = false)
                    .group_label(i18n::tr("github.unreadable"))
                    .separator()
                    .item(
                        MenuItem::new(i18n::tr("github.restore_saved"))
                            .key("github-menu-restore")
                            .on_select(move |s: &mut S| {
                                let gh = access(s);
                                gh.menu_open = false;
                                gh.restore_saved(false);
                            }),
                    )
                    .item(
                        MenuItem::new(i18n::tr("github.menu_sign_in_again"))
                            .key("github-menu-sign-in-again")
                            .on_select(move |s: &mut S| access(s).start_sign_in(None)),
                    )
                    .build(&kit, overlays)
            }
            AccountState::SignedOut | AccountState::Restoring => IconButton::new(&ICON_GITHUB)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Regular)
                .label(i18n::tr("github.sign_in"))
                .help(i18n::tr("github.sign_in"))
                .on_press(move |s: &mut S| access(s).start_sign_in(None))
                .build(&kit)
                .key(ACCOUNT_BUTTON_KEY),
        }
    }

    /// Pushes any open GitHub modal dialogs (Sign-In, Create Repo, Publish Docs Site) into `overlays`.
    pub(crate) fn overlays_view<S: 'static, F>(
        &self,
        theme: WorkbenchTheme,
        overlays: &mut Vec<El>,
        access: F,
    ) where
        F: Fn(&mut S) -> &mut Self + Copy + 'static,
    {
        self.sign_in_dialog_view(theme, overlays, access);
        self.create_repo_dialog_view(theme, overlays, access);
        self.docs_site_dialog_view(theme, overlays, access);
    }

    fn sign_in_dialog_view<S: 'static, F>(
        &self,
        theme: WorkbenchTheme,
        overlays: &mut Vec<El>,
        access: F,
    ) where
        F: Fn(&mut S) -> &mut Self + Copy + 'static,
    {
        let Some(dialog) = &self.sign_in_dialog else {
            return;
        };
        let kit = theme.kit();
        let memory_only = self.service.persistent() == Some(false);
        let (body, footer) = match &dialog.phase {
            SignInDialogPhase::RequestingCode => {
                let body = row()
                    .gap(10.0)
                    .center_y()
                    .child(Spinner::new().size(16.0).build(&kit))
                    .child(
                        text(i18n::tr("github.requesting_code"))
                            .font(theme.ui)
                            .color(theme.ink),
                    );
                let footer = row().gap(8.0).child(
                    Button::new(i18n::tr("github.cancel"))
                        .on_press(move |s: &mut S| access(s).cancel_sign_in())
                        .build(&kit),
                );
                (body, footer)
            }
            SignInDialogPhase::WaitingForUser { code, deadline } => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                let countdown = format_countdown(remaining);
                let uri = code.verification_uri.clone();
                let mut body = col()
                    .gap(12.0)
                    .child(
                        text(i18n::tr("github.enter_code"))
                            .font(theme.ui)
                            .color(theme.muted),
                    )
                    .child(
                        el().key("github-user-code")
                            .px(16.0)
                            .py(10.0)
                            .radius(8.0)
                            .fill(theme.sunken)
                            .border(1.0, theme.rule)
                            .child(
                                text(code.user_code.clone())
                                    .font(TextStyle::new(22.0, 620.0).lh(28.0).mono())
                                    .color(theme.ink),
                            ),
                    )
                    .child(
                        row()
                            .gap(8.0)
                            .flex_wrap()
                            .child(
                                CopyButton::new(code.user_code.clone())
                                    .show_label(true)
                                    .label(i18n::tr("github.copy_code"))
                                    .variant(ButtonVariant::Neutral)
                                    .bind(&self.code_copy_btn, move |s: &mut S| {
                                        &mut access(s).code_copy_btn
                                    })
                                    .build(&kit),
                            )
                            .child(
                                Button::new(i18n::tr("github.open_github"))
                                    .variant(ButtonVariant::Submit)
                                    .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                                        open_https_or_notice(access(s), &uri, tx);
                                    })
                                    .build(&kit),
                            ),
                    )
                    .child(
                        row()
                            .gap(8.0)
                            .center_y()
                            .child(Spinner::new().size(14.0).build(&kit))
                            .child(
                                text(i18n::tr("github.waiting"))
                                    .font(theme.detail)
                                    .color(theme.muted),
                            ),
                    )
                    .child(
                        text(i18n::text(
                            "github.expires_in",
                            &[arg("time", &countdown)],
                            &format!("The code expires in {countdown}."),
                        ))
                        .font(theme.detail)
                        .color(theme.muted),
                    );
                if memory_only {
                    body = body.child(
                        Callout::warning()
                            .description(i18n::tr("github.not_persistent"))
                            .build(&kit),
                    );
                }
                let footer = row().gap(8.0).child(
                    Button::new(i18n::tr("github.cancel"))
                        .on_press(move |s: &mut S| access(s).cancel_sign_in())
                        .build(&kit),
                );
                (body, footer)
            }
            SignInDialogPhase::Failed(error) => {
                let mut body = col().gap(10.0).child(
                    Callout::danger()
                        .role("alert")
                        .description(crate::text_bounds::soft_break_unbreakable(
                            &explain_account_error(error),
                        ))
                        .build(&kit),
                );
                if memory_only {
                    body = body.child(
                        Callout::warning()
                            .description(i18n::tr("github.not_persistent"))
                            .build(&kit),
                    );
                }
                let continuation = dialog.continuation.clone();
                let footer = row()
                    .gap(8.0)
                    .child(
                        Button::new(i18n::tr("github.close"))
                            .on_press(move |s: &mut S| access(s).cancel_sign_in())
                            .build(&kit),
                    )
                    .child(
                        Button::new(i18n::tr("github.retry"))
                            .variant(ButtonVariant::Submit)
                            .on_press(move |s: &mut S| {
                                access(s).start_sign_in(continuation.clone())
                            })
                            .build(&kit),
                    );
                (body, footer)
            }
        };

        Dialog::new(SIGN_IN_DIALOG_KEY, i18n::tr("github.sign_in"))
            .open(true)
            .width(440.0)
            .fit()
            .body_padded(true)
            .on_close(move |s: &mut S| access(s).cancel_sign_in())
            .child(body)
            .footer(footer)
            .build(&kit, overlays);
    }

    fn create_repo_dialog_view<S: 'static, F>(
        &self,
        theme: WorkbenchTheme,
        overlays: &mut Vec<El>,
        access: F,
    ) where
        F: Fn(&mut S) -> &mut Self + Copy + 'static,
    {
        let Some(dialog) = &self.create_repo_dialog else {
            return;
        };
        let kit = theme.kit();
        let locked = dialog.busy || matches!(dialog.pending, CreateRepoPending::Link { .. });
        let primary_label = match dialog.pending {
            CreateRepoPending::Idle => i18n::tr("github.create"),
            CreateRepoPending::ReplaceOrigin => i18n::tr("github.replace_origin"),
            CreateRepoPending::Link { .. } => i18n::tr("github.link_folder"),
        };
        let mut body = col()
            .gap(12.0)
            .child(
                col()
                    .gap(4.0)
                    .child(
                        text(i18n::tr("github.repository_name"))
                            .font(theme.ui)
                            .color(theme.ink),
                    )
                    .child(
                        TextInput::new(&self.create_repo_name)
                            .label(i18n::tr("github.repository_name"))
                            .width(None)
                            .disabled(locked)
                            .on_edit(move |s: &mut S| &mut access(s).create_repo_name)
                            .on_submit(move |s: &mut S, _: &mut Tx| access(s).submit_create_repo())
                            .build(&kit),
                    ),
            )
            .child(
                col()
                    .gap(4.0)
                    .child(
                        text(i18n::tr("github.description"))
                            .font(theme.ui)
                            .color(theme.ink),
                    )
                    .child(
                        TextInput::new(&self.create_repo_desc)
                            .label(i18n::tr("github.description"))
                            .placeholder(i18n::tr("github.description_placeholder"))
                            .width(None)
                            .disabled(locked)
                            .on_edit(move |s: &mut S| &mut access(s).create_repo_desc)
                            .on_submit(move |s: &mut S, _: &mut Tx| access(s).submit_create_repo())
                            .build(&kit),
                    ),
            )
            .child(
                Callout::warning()
                    .description(i18n::tr("github.public_only"))
                    .build(&kit),
            );

        if let Some(error) = &dialog.error {
            body = body.child(
                Callout::danger()
                    .role("alert")
                    .description(crate::text_bounds::soft_break_unbreakable(error))
                    .build(&kit),
            );
        }

        let footer = row()
            .gap(8.0)
            .child(
                Button::new(i18n::tr("github.cancel"))
                    .on_press(move |s: &mut S| access(s).close_create_repo())
                    .build(&kit),
            )
            .child(
                Button::new(primary_label)
                    .variant(if dialog.busy {
                        ButtonVariant::Loading
                    } else if matches!(dialog.pending, CreateRepoPending::ReplaceOrigin) {
                        ButtonVariant::Warning
                    } else {
                        ButtonVariant::Submit
                    })
                    .disabled(dialog.busy)
                    .on_press(move |s: &mut S| access(s).submit_create_repo())
                    .build(&kit),
            );

        Dialog::new(CREATE_REPO_DIALOG_KEY, i18n::tr("github.create_repository"))
            .open(true)
            .width(460.0)
            .fit()
            .body_padded(true)
            .close_disabled(dialog.busy)
            .on_close(move |s: &mut S| access(s).close_create_repo())
            .child(body)
            .footer(footer)
            .build(&kit, overlays);
    }

    fn docs_site_dialog_view<S: 'static, F>(
        &self,
        theme: WorkbenchTheme,
        overlays: &mut Vec<El>,
        access: F,
    ) where
        F: Fn(&mut S) -> &mut Self + Copy + 'static,
    {
        let Some(dialog) = &self.docs_dialog else {
            return;
        };
        let kit = theme.kit();
        let busy = matches!(
            dialog.stage,
            DocsSiteStage::Preparing { .. }
                | DocsSiteStage::Publishing { .. }
                | DocsSiteStage::PagesRecovery { busy: true, .. }
        );
        let (title, body, footer) = match &dialog.stage {
            DocsSiteStage::Preparing { detail, progress }
            | DocsSiteStage::Publishing { detail, progress } => {
                let body = col().gap(10.0).child(
                    Progress::new(*progress)
                        .label(detail.clone())
                        .show_value()
                        .build(&kit),
                );
                let footer = row().gap(8.0).child(
                    Button::new(i18n::tr("tasks.cancel"))
                        .on_press(move |s: &mut S| access(s).close_docs_dialog())
                        .build(&kit),
                );
                (i18n::tr("github.publish_docs"), body, footer)
            }
            DocsSiteStage::Review(review) => {
                let preview = &review.preview;
                let local_preview_url = &review.local_preview_url;
                let error = &review.error;
                let mut body = col().gap(10.0);
                if preview.plan.removed > 0 {
                    body = body.child(
                        Callout::warning()
                            .description(i18n::text(
                                "site_visibility.removed_warning",
                                &[arg("count", &preview.plan.removed.to_string())],
                                "Published files will be removed.",
                            ))
                            .build(&kit),
                    );
                }
                body = body.child(
                    text(i18n::text(
                        "github.docs_preview",
                        &[
                            arg("pages", &preview.built.pages.to_string()),
                            arg("assets", &preview.built.assets.to_string()),
                            arg("address", &preview.address),
                            arg("repository", &preview.repository),
                            arg("added", &preview.plan.added.to_string()),
                            arg("modified", &preview.plan.modified.to_string()),
                            arg("removed", &preview.plan.removed.to_string()),
                        ],
                        "Review the site before publishing.",
                    ))
                    .font(theme.ui)
                    .color(theme.ink)
                    .wrap_anywhere(),
                );
                body = body.child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(
                            text(i18n::text(
                                "site_visibility.not_published",
                                &[arg("count", &preview.built.hidden.to_string())],
                                "Some documents will not be published.",
                            ))
                            .font(theme.detail)
                            .color(theme.muted),
                        )
                        .child(spacer())
                        .child(
                            Button::new(i18n::tr("site_visibility.manage"))
                                .variant(ButtonVariant::Outline)
                                .control_size(ControlSize::Small)
                                .on_press(move |s: &mut S| {
                                    access(s)
                                        .actions
                                        .push(GitHubHostAction::ManageSiteVisibility);
                                })
                                .build(&kit),
                        ),
                );
                if preview.creates_repository {
                    body = body.child(
                        Badge::new(i18n::text(
                            "github.docs_create_repository",
                            &[arg("repository", &preview.repository)],
                            "Creates public repository",
                        ))
                        .variant(BadgeVariant::Accent)
                        .build(&kit),
                    );
                }
                if preview.enables_pages {
                    body = body.child(
                        Badge::new(i18n::text(
                            "github.docs_enable_pages",
                            &[arg("repository", &preview.repository)],
                            "Enables GitHub Pages",
                        ))
                        .variant(BadgeVariant::Subtle)
                        .build(&kit),
                    );
                }
                if let Some(path) = &preview.root_conflict {
                    body = body.child(
                        Callout::info()
                            .description(i18n::text(
                                "github.docs_root_foreign",
                                &[arg("path", path)],
                                "Existing root file left untouched.",
                            ))
                            .build(&kit),
                    );
                }
                if let Some(reason) = &preview.root_skipped {
                    body = body.child(
                        Callout::warning()
                            .description(i18n::text(
                                "github.docs_root_skipped",
                                &[arg("reason", reason)],
                                "Overview page skipped.",
                            ))
                            .build(&kit),
                    );
                }
                if !preview.built.unmatched.is_empty() {
                    body = body.child(
                        Callout::warning()
                            .description(i18n::text(
                                "site_visibility.unmatched",
                                &[
                                    arg("count", &preview.built.unmatched.len().to_string()),
                                    arg("entries", &preview.built.unmatched.join(", ")),
                                ],
                                "Unmatched entries in .pica-site.toml.",
                            ))
                            .build(&kit),
                    );
                }
                if !preview.built.issues.is_empty() {
                    let mut issue_col = col().gap(4.0).child(
                        text(i18n::text(
                            "github.docs_warnings",
                            &[arg("count", &preview.built.issues.len().to_string())],
                            "Some links or resources have issues.",
                        ))
                        .font(theme.detail)
                        .color(theme.warning),
                    );
                    for issue in preview.built.issues.iter().take(LISTED_ISSUES) {
                        issue_col = issue_col.child(
                            text(format!("• {}", issue_line(issue)))
                                .font(theme.detail)
                                .color(theme.muted)
                                .wrap_anywhere(),
                        );
                    }
                    body = body.child(issue_col);
                }
                if let Some(err) = error {
                    body = body.child(
                        Callout::danger()
                            .description(crate::text_bounds::soft_break_unbreakable(err))
                            .build(&kit),
                    );
                }

                let mut footer = row().gap(8.0);
                if let Some(local_url) = local_preview_url.clone() {
                    footer = footer.child(
                        Button::new(i18n::tr("github.docs_preview_local"))
                            .variant(ButtonVariant::Ghost)
                            .on_press_tx(move |_: &mut S, tx: &mut Tx| {
                                let _ = tx.open_url(&local_url);
                            })
                            .build(&kit),
                    );
                }
                footer = footer
                    .child(
                        Button::new(i18n::tr("github.docs_back_to_editor"))
                            .on_press(move |s: &mut S| access(s).close_docs_dialog())
                            .build(&kit),
                    )
                    .child(
                        Button::new(i18n::tr("github.docs_confirm"))
                            .variant(ButtonVariant::Submit)
                            .on_press(move |s: &mut S| access(s).confirm_docs_publish())
                            .build(&kit),
                    );
                (i18n::tr("github.docs_reviewing"), body, footer)
            }
            DocsSiteStage::PagesRecovery { error, busy, .. } => {
                let body = col().gap(10.0).child(
                    Callout::warning()
                        .description(crate::text_bounds::soft_break_unbreakable(error))
                        .build(&kit),
                );
                let footer = row()
                    .gap(8.0)
                    .child(
                        Button::new(i18n::tr("github.close"))
                            .disabled(*busy)
                            .on_press(move |s: &mut S| access(s).close_docs_dialog())
                            .build(&kit),
                    )
                    .child(
                        Button::new(i18n::tr("github.docs_retry_pages"))
                            .variant(if *busy {
                                ButtonVariant::Loading
                            } else {
                                ButtonVariant::Submit
                            })
                            .disabled(*busy)
                            .on_press(move |s: &mut S| access(s).retry_docs_pages())
                            .build(&kit),
                    );
                (i18n::tr("github.docs_enabling_pages"), body, footer)
            }
            DocsSiteStage::Completed { url, repository } => {
                let open_url = url.clone();
                let body = col()
                    .gap(10.0)
                    .child(
                        Callout::success()
                            .title(crate::text_bounds::soft_break_unbreakable(repository))
                            .description(crate::text_bounds::soft_break_unbreakable(url))
                            .build(&kit),
                    )
                    .child(
                        row()
                            .gap(8.0)
                            .child(
                                CopyButton::new(url.clone())
                                    .show_label(true)
                                    .label(i18n::tr("github.copy_code"))
                                    .bind(&self.docs_url_copy_btn, move |s: &mut S| {
                                        &mut access(s).docs_url_copy_btn
                                    })
                                    .build(&kit),
                            )
                            .child(
                                Button::new(i18n::tr("github.docs_open_site"))
                                    .variant(ButtonVariant::Submit)
                                    .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                                        open_site_or_notice(access(s), &open_url, tx);
                                    })
                                    .build(&kit),
                            ),
                    );
                let footer = row().gap(8.0).child(
                    Button::new(i18n::tr("github.close"))
                        .on_press(move |s: &mut S| access(s).close_docs_dialog())
                        .build(&kit),
                );
                (i18n::tr("github.publish_docs"), body, footer)
            }
            DocsSiteStage::Failed { message, context } => {
                let retry_ctx = context.clone();
                let body = col().gap(10.0).child(
                    Callout::danger()
                        .role("alert")
                        .description(crate::text_bounds::soft_break_unbreakable(message))
                        .build(&kit),
                );
                let footer = row()
                    .gap(8.0)
                    .child(
                        Button::new(i18n::tr("github.close"))
                            .on_press(move |s: &mut S| access(s).close_docs_dialog())
                            .build(&kit),
                    )
                    .child(
                        Button::new(i18n::tr("github.retry"))
                            .variant(ButtonVariant::Submit)
                            .on_press(move |s: &mut S| {
                                access(s).begin_docs_prepare((*retry_ctx).clone())
                            })
                            .build(&kit),
                    );
                (i18n::tr("github.publish_docs"), body, footer)
            }
        };

        Dialog::new(DOCS_SITE_DIALOG_KEY, title)
            .open(true)
            .width(540.0)
            .fit()
            .body_padded(true)
            .body_scrollable(true)
            .close_disabled(busy)
            .on_close(move |s: &mut S| access(s).close_docs_dialog())
            .child(body)
            .footer(footer)
            .build(&kit, overlays);
    }
}

fn open_https_or_notice(state: &mut GitHubHostState, url: &str, tx: &mut Tx) {
    if is_https_link(url) {
        let _ = tx.open_url(url);
    } else {
        state.notices.push(GitHubNotice {
            kind: GitHubNoticeKind::Error,
            message: i18n::tr("github.link_refused"),
            action: None,
        });
    }
}

fn open_site_or_notice(state: &mut GitHubHostState, url: &str, tx: &mut Tx) {
    if is_site_link(url) {
        let _ = tx.open_url(url);
    } else {
        state.notices.push(GitHubNotice {
            kind: GitHubNoticeKind::Error,
            message: i18n::tr("github.link_refused"),
            action: None,
        });
    }
}

fn wake(waker: &Option<Waker>) {
    if let Some(waker) = waker {
        waker();
    }
}

// ---------------------------------------------------------------------------
// Deterministic FakeGitHubService for unit & integration tests (zero network)
// ---------------------------------------------------------------------------

#[cfg(any(test, feature = "test-support"))]
#[allow(dead_code)]
pub(crate) mod fake {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

    use pica_git::HttpsAuth;
    use pica_github::{NewRepo, Repo, User};
    use pica_workspace::ScanCancel;

    use super::{
        AccountError, DocsRepository, GitHubService, SavedSignIn, SignInCode, lock_or_recover,
    };

    /// Synchronisation gate used by [`PollScript::WaitUntilReleased`].
    pub(crate) type PollGate = Arc<(Mutex<Option<Result<User, AccountError>>>, Condvar)>;

    /// Controls when [`FakeGitHubService::poll_device_flow`] completes.
    #[derive(Clone)]
    pub(crate) enum PollScript {
        Immediate(Result<User, AccountError>),
        WaitUntilReleased(PollGate),
    }

    /// Deterministic in-memory GitHub fake — performs zero network I/O.
    pub(crate) struct FakeGitHubService {
        state: Mutex<FakeState>,
        gen_seq: AtomicU64,
        persist_warning: AtomicBool,
    }

    struct FakeState {
        current: Option<User>,
        persistent: Option<bool>,
        restore_result: Option<Result<Option<User>, AccountError>>,
        start_result: Result<SignInCode, AccountError>,
        poll_script: PollScript,
        sign_out_result: Result<(), AccountError>,
        create_repo_result: Option<Result<Repo, AccountError>>,
        docs_repo: Result<DocsRepository, AccountError>,
        create_docs_result: Option<Result<Repo, AccountError>>,
        pages_address: Result<Option<String>, AccountError>,
        ensure_pages_result: Result<String, AccountError>,
        git_auth_result: Result<Option<HttpsAuth>, AccountError>,
        created_repos: Vec<NewRepo>,
        undone_generations: Vec<u64>,
        ensure_pages_calls: usize,
    }

    impl Default for FakeGitHubService {
        fn default() -> Self {
            Self::new()
        }
    }

    impl FakeGitHubService {
        #[must_use]
        pub(crate) fn new() -> Self {
            Self {
                state: Mutex::new(FakeState {
                    current: None,
                    persistent: Some(true),
                    restore_result: None,
                    start_result: Ok(SignInCode {
                        user_code: "WDJB-MJHT".to_owned(),
                        verification_uri: "https://github.com/login/device".to_owned(),
                        expires_in: Duration::from_secs(900),
                    }),
                    poll_script: PollScript::Immediate(Ok(User {
                        id: 42,
                        login: "octo-cat".to_owned(),
                        name: Some("Octo 猫".to_owned()),
                    })),
                    sign_out_result: Ok(()),
                    create_repo_result: None,
                    docs_repo: Ok(DocsRepository::Absent {
                        owner: "octo-cat".to_owned(),
                    }),
                    create_docs_result: None,
                    pages_address: Ok(None),
                    ensure_pages_result: Ok("https://octo-cat.github.io/docs/".to_owned()),
                    git_auth_result: Ok(None),
                    created_repos: Vec::new(),
                    undone_generations: Vec::new(),
                    ensure_pages_calls: 0,
                }),
                gen_seq: AtomicU64::new(1),
                persist_warning: AtomicBool::new(false),
            }
        }

        #[must_use]
        pub(crate) fn signed_in_as(self, user: User) -> Self {
            lock_or_recover(&self.state).current = Some(user);
            self
        }

        #[must_use]
        pub(crate) fn with_persistent(self, persistent: Option<bool>) -> Self {
            lock_or_recover(&self.state).persistent = persistent;
            self
        }

        #[must_use]
        pub(crate) fn with_poll_script(self, script: PollScript) -> Self {
            lock_or_recover(&self.state).poll_script = script;
            self
        }

        #[must_use]
        pub(crate) fn with_sign_out_result(self, result: Result<(), AccountError>) -> Self {
            lock_or_recover(&self.state).sign_out_result = result;
            self
        }

        #[must_use]
        pub(crate) fn with_docs_repo(self, docs: Result<DocsRepository, AccountError>) -> Self {
            lock_or_recover(&self.state).docs_repo = docs;
            self
        }

        #[must_use]
        pub(crate) fn with_ensure_pages_result(self, res: Result<String, AccountError>) -> Self {
            lock_or_recover(&self.state).ensure_pages_result = res;
            self
        }

        #[must_use]
        pub(crate) fn with_git_auth_result(
            self,
            res: Result<Option<HttpsAuth>, AccountError>,
        ) -> Self {
            lock_or_recover(&self.state).git_auth_result = res;
            self
        }

        pub(crate) fn set_ensure_pages_result(&self, res: Result<String, AccountError>) {
            lock_or_recover(&self.state).ensure_pages_result = res;
        }

        pub(crate) fn set_persist_warning(&self, on: bool) {
            self.persist_warning.store(on, Ordering::SeqCst);
        }

        #[must_use]
        pub(crate) fn created_repos(&self) -> Vec<NewRepo> {
            lock_or_recover(&self.state).created_repos.clone()
        }

        #[must_use]
        pub(crate) fn undone_generations(&self) -> Vec<u64> {
            lock_or_recover(&self.state).undone_generations.clone()
        }

        #[must_use]
        pub(crate) fn ensure_pages_calls(&self) -> usize {
            lock_or_recover(&self.state).ensure_pages_calls
        }
    }

    impl GitHubService for FakeGitHubService {
        fn current(&self) -> Option<User> {
            lock_or_recover(&self.state).current.clone()
        }

        fn restore(&self) -> Result<Option<User>, AccountError> {
            let st = lock_or_recover(&self.state);
            match &st.restore_result {
                Some(res) => res.clone(),
                None => Ok(st.current.clone()),
            }
        }

        fn start_device_flow(&self) -> Result<SignInCode, AccountError> {
            lock_or_recover(&self.state).start_result.clone()
        }

        fn poll_device_flow(&self, cancel: Arc<AtomicBool>) -> Result<SavedSignIn, AccountError> {
            let script = lock_or_recover(&self.state).poll_script.clone();
            let outcome = match script {
                PollScript::Immediate(res) => {
                    if cancel.load(Ordering::SeqCst) {
                        Err(AccountError::Cancelled)
                    } else {
                        res
                    }
                }
                PollScript::WaitUntilReleased(gate) => {
                    let (lock, cv) = &*gate;
                    let mut guard = lock_or_recover(lock);
                    while guard.is_none() {
                        if cancel.load(Ordering::SeqCst) {
                            return Err(AccountError::Cancelled);
                        }
                        let (next, _) = cv
                            .wait_timeout(guard, Duration::from_millis(10))
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        guard = next;
                    }
                    guard.clone().unwrap_or(Err(AccountError::Cancelled))
                }
            };
            let user = outcome?;
            let generation = self.gen_seq.fetch_add(1, Ordering::SeqCst);
            lock_or_recover(&self.state).current = Some(user.clone());
            Ok(SavedSignIn { user, generation })
        }

        fn undo_sign_in(&self, saved: &SavedSignIn) -> Result<(), AccountError> {
            let mut st = lock_or_recover(&self.state);
            st.undone_generations.push(saved.generation);
            st.current = None;
            Ok(())
        }

        fn sign_out(&self) -> Result<(), AccountError> {
            let mut st = lock_or_recover(&self.state);
            let res = st.sign_out_result.clone();
            if res.is_ok() {
                st.current = None;
            }
            res
        }

        fn persistent(&self) -> Option<bool> {
            lock_or_recover(&self.state).persistent
        }

        fn take_persist_warning(&self) -> bool {
            self.persist_warning.swap(false, Ordering::SeqCst)
        }

        fn create_repo(&self, request: &NewRepo) -> Result<Repo, AccountError> {
            let mut st = lock_or_recover(&self.state);
            st.created_repos.push(request.clone());
            if let Some(res) = &st.create_repo_result {
                return res.clone();
            }
            let owner = st
                .current
                .as_ref()
                .map_or_else(|| "octo-cat".to_owned(), |u| u.login.clone());
            Ok(Repo {
                owner: owner.clone(),
                name: request.name.clone(),
                clone_url: format!("https://github.com/{owner}/{}.git", request.name),
                html_url: format!("https://github.com/{owner}/{}", request.name),
                default_branch: None,
                private: request.private,
            })
        }

        fn find_docs_repo(&self) -> Result<DocsRepository, AccountError> {
            lock_or_recover(&self.state).docs_repo.clone()
        }

        fn create_docs_repo(&self) -> Result<Repo, AccountError> {
            let mut st = lock_or_recover(&self.state);
            if let Some(res) = &st.create_docs_result {
                return res.clone();
            }
            let owner = st
                .current
                .as_ref()
                .map_or_else(|| "octo-cat".to_owned(), |u| u.login.clone());
            let repo = Repo {
                owner: owner.clone(),
                name: "docs".to_owned(),
                clone_url: format!("https://github.com/{owner}/docs.git"),
                html_url: format!("https://github.com/{owner}/docs"),
                default_branch: None,
                private: false,
            };
            st.docs_repo = Ok(DocsRepository::Present(repo.clone()));
            Ok(repo)
        }

        fn pages_address(&self, _repo: &Repo) -> Result<Option<String>, AccountError> {
            lock_or_recover(&self.state).pages_address.clone()
        }

        fn ensure_pages(&self, _repo: &Repo, cancel: &ScanCancel) -> Result<String, AccountError> {
            if cancel.is_cancelled() {
                return Err(AccountError::Cancelled);
            }
            let mut st = lock_or_recover(&self.state);
            st.ensure_pages_calls += 1;
            st.ensure_pages_result.clone()
        }

        fn git_auth(&self) -> Result<Option<HttpsAuth>, AccountError> {
            let st = lock_or_recover(&self.state);
            match &st.git_auth_result {
                Ok(Some(auth)) => Ok(Some(HttpsAuth {
                    username: auth.username.clone(),
                    password: auth.password.clone(),
                    askpass: auth.askpass.clone(),
                })),
                Ok(None) => Ok(None),
                Err(err) => Err(err.clone()),
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use std::sync::Condvar;
    use std::thread;

    use pica_export::BundledEnvironment;
    use rune::{App, AppSpec, Env};
    use secrecy::SecretString;

    use super::fake::{FakeGitHubService, PollScript};
    use super::*;

    fn wait_until(host: &mut GitHubHostState, pred: impl Fn(&GitHubHostState) -> bool) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(3) {
            let _ = host.poll(0.0, None);
            if pred(host) {
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!("timed out waiting for GitHubHostState condition");
    }

    struct FakeBuilder {
        digest: Mutex<String>,
    }

    impl FakeBuilder {
        fn new(digest: &str) -> Self {
            Self {
                digest: Mutex::new(digest.to_owned()),
            }
        }
        fn set_digest(&self, digest: &str) {
            *lock_or_recover(&self.digest) = digest.to_owned();
        }
    }

    impl DocsSiteBuilder for FakeBuilder {
        fn build(
            &self,
            output: &Path,
            _base_url: &str,
            _cancel: &ExportCancel,
            progress: &mut dyn FnMut(SiteBuildProgress),
        ) -> Result<BuiltSiteSummary, ExportError> {
            std::fs::create_dir_all(output).unwrap();
            std::fs::write(output.join("index.html"), "<html>ok</html>").unwrap();
            progress(SiteBuildProgress::Finishing);
            Ok(BuiltSiteSummary {
                pages: 3,
                hidden: 1,
                unmatched: vec!["missing.md".to_owned()],
                visibility_digest: Some(lock_or_recover(&self.digest).clone()),
                assets: 2,
                issues: vec![SiteIssue {
                    page: "notes/a.md".to_owned(),
                    kind: SiteIssueKind::BrokenLink,
                    target: "nope.md".to_owned(),
                }],
            })
        }

        fn visibility_digest(&self) -> Option<Result<String, ExportError>> {
            Some(Ok(lock_or_recover(&self.digest).clone()))
        }

        fn build_index(
            &self,
            output: &Path,
            _title: &str,
            _sites: Vec<DocsSite>,
            _cancel: &ExportCancel,
        ) -> Result<Vec<String>, ExportError> {
            std::fs::create_dir_all(output).unwrap();
            std::fs::write(output.join("index.html"), "<html>root</html>").unwrap();
            Ok(vec!["index.html".to_owned(), ".nojekyll".to_owned()])
        }
    }

    struct FakePublisher {
        pushes: Mutex<usize>,
    }

    impl FakePublisher {
        fn new() -> Self {
            Self {
                pushes: Mutex::new(0),
            }
        }
        fn push_count(&self) -> usize {
            *lock_or_recover(&self.pushes)
        }
    }

    impl DocsSitePublisher for FakePublisher {
        fn check_target(
            &self,
            _target: &DocsPublishTarget,
            _cancel: &CancelToken,
        ) -> Result<(), GitError> {
            Ok(())
        }

        fn plan(
            &self,
            _target: &DocsPublishTarget,
            _auth: Option<&HttpsAuth>,
            _cancel: &CancelToken,
        ) -> Result<DocsPlanSummary, GitError> {
            Ok(DocsPlanSummary {
                added: 4,
                modified: 1,
                removed: 0,
            })
        }

        fn sites(&self) -> Result<Vec<PlannedSite>, GitError> {
            Ok(Vec::new())
        }

        fn add_root_files(
            &self,
            _dir: &Path,
            _cancel: &CancelToken,
        ) -> Result<DocsPlanSummary, GitError> {
            Ok(DocsPlanSummary {
                added: 6,
                modified: 1,
                removed: 0,
            })
        }

        fn push(&self, _auth: Option<&HttpsAuth>, _cancel: &CancelToken) -> Result<(), GitError> {
            *lock_or_recover(&self.pushes) += 1;
            Ok(())
        }
    }

    #[test]
    fn suggest_repo_name_handles_cjk_emoji_and_fallbacks() {
        assert_eq!(suggest_repo_name("我的笔记"), "pica-notes");
        assert_eq!(suggest_repo_name("📝🎉"), "pica-notes");
        assert_eq!(suggest_repo_name("我的 notes 笔记"), "notes");
        assert_eq!(suggest_repo_name("pica.git"), "pica");
        assert_eq!(suggest_repo_name("hello world"), "hello-world");
    }

    #[test]
    fn initials_menu_header_and_link_policies_match_gpui() {
        assert_eq!(initials("octo-cat"), "OC");
        assert_eq!(initials("张三"), "张三");
        assert_eq!(initials("🙂🙃🙂"), "🙂🙃");

        let user = User {
            id: 1,
            login: "octocat".to_owned(),
            name: Some("  ".to_owned()),
        };
        assert_eq!(menu_header(&user), "octocat (@octocat)");
        let named = User {
            id: 2,
            login: "zhangsan".to_owned(),
            name: Some("张三".to_owned()),
        };
        assert_eq!(menu_header(&named), "张三 (@zhangsan)");

        assert!(is_https_link(MANAGE_ACCESS_URL));
        assert!(!is_https_link("http://github.com/login/device"));
        assert!(!is_https_link("javascript:alert(1)"));
        assert!(is_site_link("http://example.org/docs/"));
        assert!(!is_site_link("file:///etc/passwd"));
        assert_eq!(
            docs_site_address("https://octo.github.io/docs/", "笔记"),
            "https://octo.github.io/docs/%E7%AC%94%E8%AE%B0/"
        );
    }

    #[test]
    fn device_code_sign_in_and_sign_out_round_trip() {
        let fake = Arc::new(FakeGitHubService::new());
        let mut host = GitHubHostState::new(Arc::clone(&fake) as Arc<dyn GitHubService>);
        assert_eq!(host.account(), &AccountState::SignedOut);

        host.start_sign_in(None);
        wait_until(&mut host, |h| h.is_signed_in());
        assert_eq!(
            host.account().user().map(|u| u.login.as_str()),
            Some("octo-cat")
        );
        assert!(host.sign_in_dialog.is_none());
        let notices = host.take_notices();
        assert!(notices.iter().any(|n| n.kind == GitHubNoticeKind::Success));

        host.sign_out();
        wait_until(&mut host, |h| !h.is_signed_in());
        assert_eq!(host.account(), &AccountState::SignedOut);
    }

    #[test]
    fn memory_only_store_sets_memory_only_warning_account_state() {
        let fake = Arc::new(FakeGitHubService::new().with_persistent(Some(false)));
        let mut host = GitHubHostState::new(fake);
        host.start_sign_in(None);
        wait_until(&mut host, |h| h.is_signed_in());
        assert!(matches!(host.account(), AccountState::MemoryOnlyWarning(_)));
    }

    #[test]
    fn cancelled_device_flow_never_signs_in_and_undoes_stale_completion() {
        let gate = Arc::new((Mutex::new(None), Condvar::new()));
        let fake = Arc::new(
            FakeGitHubService::new()
                .with_poll_script(PollScript::WaitUntilReleased(Arc::clone(&gate))),
        );
        let mut host = GitHubHostState::new(Arc::clone(&fake) as Arc<dyn GitHubService>);
        host.start_sign_in(None);
        wait_until(&mut host, |h| {
            matches!(
                h.sign_in_dialog.as_ref().map(|d| &d.phase),
                Some(SignInDialogPhase::WaitingForUser { .. })
            )
        });
        host.cancel_sign_in();
        assert!(host.sign_in_dialog.is_none());

        // Release the gate with a late Ok; host must stay signed out and undo if saved.
        {
            let (lock, cv) = &*gate;
            *lock_or_recover(lock) = Some(Ok(User {
                id: 9,
                login: "late".to_owned(),
                name: None,
            }));
            cv.notify_all();
        }
        thread::sleep(Duration::from_millis(50));
        let _ = host.poll(0.0, None);
        assert_eq!(host.account(), &AccountState::SignedOut);
    }

    #[test]
    fn device_flow_expired_and_denied_errors_surface_in_dialog() {
        for err in [
            AccountError::Expired,
            AccountError::Denied,
            AccountError::Network,
        ] {
            let fake = Arc::new(
                FakeGitHubService::new().with_poll_script(PollScript::Immediate(Err(err.clone()))),
            );
            let mut host = GitHubHostState::new(fake);
            host.start_sign_in(None);
            wait_until(&mut host, |h| {
                matches!(
                    h.sign_in_dialog.as_ref().map(|d| &d.phase),
                    Some(SignInDialogPhase::Failed(_))
                )
            });
            assert!(!host.is_signed_in());
        }
    }

    #[test]
    fn expired_session_emits_toast_with_sign_in_again_action() {
        let fake = Arc::new(
            FakeGitHubService::new()
                .signed_in_as(User {
                    id: 7,
                    login: "alice".to_owned(),
                    name: None,
                })
                .with_git_auth_result(Err(AccountError::NeedsSignIn)),
        );
        let mut host = GitHubHostState::new(fake);
        assert!(host.is_signed_in());
        let err = host.https_auth().unwrap_err();
        assert_eq!(err, AccountError::NeedsSignIn);
        assert_eq!(host.account(), &AccountState::SignedOut);
        let notices = host.take_notices();
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].action, Some(GitHubNoticeAction::SignInAgain));
    }

    #[test]
    fn https_auth_returns_credentials_when_signed_in() {
        let dir = tempfile::tempdir().unwrap();
        let helper = dir
            .path()
            .join(format!("pica{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&helper, "#!/bin/sh\n").unwrap();
        assert_eq!(askpass_in(dir.path()), Some(helper.clone()));

        let fake = Arc::new(
            FakeGitHubService::new()
                .signed_in_as(User {
                    id: 7,
                    login: "alice".to_owned(),
                    name: None,
                })
                .with_git_auth_result(Ok(Some(HttpsAuth::github_token(
                    SecretString::from("gho_test_token".to_owned()),
                    helper,
                )))),
        );
        let mut host = GitHubHostState::new(fake);
        assert!(host.https_auth().unwrap().is_some());
    }

    #[test]
    fn sign_in_continuation_opens_create_repo_and_initializes_main_without_committing() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("我的笔记");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("hello.md"), "# Hi\n").unwrap();

        let fake = Arc::new(FakeGitHubService::new());
        let mut host = GitHubHostState::new(Arc::clone(&fake) as Arc<dyn GitHubService>);
        // Signed out -> chains sign-in -> opens Create Repo automatically with CJK fallback name.
        host.open_create_repo(folder.clone(), "我的笔记".to_owned());
        wait_until(&mut host, |h| h.create_repo_dialog.is_some());
        assert_eq!(host.create_repo_name.text, "pica-notes");

        host.submit_create_repo();
        wait_until(&mut host, |h| h.create_repo_dialog.is_none());

        let created = fake.created_repos();
        assert_eq!(created.len(), 1);
        assert_eq!(created[0].name, "pica-notes");
        assert!(!created[0].private);

        // Verify git init -b main + origin set, and NO commit created.
        let repo = GitRepo::discover(&GitConfig::system(), &folder, &CancelToken::new())
            .unwrap()
            .expect("git repo initialized");
        assert_eq!(
            repo.origin_url(&CancelToken::new()).unwrap().as_deref(),
            Some("https://github.com/octo-cat/pica-notes.git")
        );
        let head = std::fs::read_to_string(folder.join(".git/HEAD")).unwrap();
        assert!(
            head.contains("refs/heads/main"),
            "expected main branch: {head}"
        );
        assert!(
            !folder.join(".git/refs/heads/main").exists(),
            "must never auto-commit"
        );
    }

    #[test]
    fn create_repo_refuses_existing_origin_before_calling_github_then_allows_replace() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("notes");
        std::fs::create_dir(&folder).unwrap();
        let repo = GitRepo::init(&folder, &CancelToken::new()).unwrap();
        repo.add_origin("https://example.invalid/old.git", &CancelToken::new())
            .unwrap();

        let fake = Arc::new(FakeGitHubService::new().signed_in_as(User {
            id: 1,
            login: "octo-cat".to_owned(),
            name: None,
        }));
        let mut host = GitHubHostState::new(Arc::clone(&fake) as Arc<dyn GitHubService>);
        host.open_create_repo(folder.clone(), "notes".to_owned());
        host.submit_create_repo();
        wait_until(&mut host, |h| {
            h.create_repo_dialog
                .as_ref()
                .is_some_and(|d| !d.busy && d.pending == CreateRepoPending::ReplaceOrigin)
        });
        assert!(
            fake.created_repos().is_empty(),
            "must not create repo before user agrees to replace origin"
        );

        // Confirm replacing origin.
        host.submit_create_repo();
        wait_until(&mut host, |h| h.create_repo_dialog.is_none());
        assert_eq!(fake.created_repos().len(), 1);
        assert_eq!(
            repo.origin_url(&CancelToken::new()).unwrap().as_deref(),
            Some("https://github.com/octo-cat/notes.git")
        );
    }

    #[test]
    fn docs_site_guided_flow_previews_requires_confirm_pushes_and_recovers_pages() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("笔记");
        std::fs::create_dir(&root).unwrap();

        let fake = Arc::new(
            FakeGitHubService::new()
                .signed_in_as(User {
                    id: 5,
                    login: "octo-cat".to_owned(),
                    name: None,
                })
                .with_ensure_pages_result(Err(AccountError::Network)),
        );
        let builder = Arc::new(FakeBuilder::new("digest-v1"));
        let publisher = Arc::new(FakePublisher::new());

        let mut host = GitHubHostState::new(Arc::clone(&fake) as Arc<dyn GitHubService>);
        host.test_docs_hooks = Some((
            Arc::clone(&builder) as Arc<dyn DocsSiteBuilder>,
            Arc::clone(&publisher) as Arc<dyn DocsSitePublisher>,
        ));

        let ctx = DocsPublishContext {
            root: root.clone(),
            config: WorkspaceConfig::default(),
            environment: Arc::new(BundledEnvironment::installed()) as Arc<dyn ExportEnvironment>,
            push_command: PushCommand::Push,
            cache_dir: temp.path().join("cache"),
        };
        host.start_publish_docs_site(ctx);
        wait_until(&mut host, |h| {
            matches!(
                h.docs_dialog.as_ref().map(|d| &d.stage),
                Some(DocsSiteStage::Review(_))
            )
        });
        assert_eq!(publisher.push_count(), 0, "preview must not push");

        // Confirm publish -> push succeeds, Pages fails -> PagesRecovery.
        host.confirm_docs_publish();
        wait_until(&mut host, |h| {
            matches!(
                h.docs_dialog.as_ref().map(|d| &d.stage),
                Some(DocsSiteStage::PagesRecovery { .. })
            )
        });
        assert_eq!(publisher.push_count(), 1);

        // Retry Pages without pushing again.
        fake.set_ensure_pages_result(Ok("https://octo-cat.github.io/docs/".to_owned()));
        host.retry_docs_pages();
        wait_until(&mut host, |h| {
            matches!(
                h.docs_dialog.as_ref().map(|d| &d.stage),
                Some(DocsSiteStage::Completed { .. })
            )
        });
        assert_eq!(publisher.push_count(), 1, "Pages retry must not push again");
        assert_eq!(fake.ensure_pages_calls(), 2);
    }

    #[test]
    fn docs_site_refuses_push_when_visibility_changes_during_review() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("notes");
        std::fs::create_dir(&root).unwrap();

        let fake = Arc::new(FakeGitHubService::new().signed_in_as(User {
            id: 5,
            login: "octo-cat".to_owned(),
            name: None,
        }));
        let builder = Arc::new(FakeBuilder::new("v1"));
        let publisher = Arc::new(FakePublisher::new());

        let mut host = GitHubHostState::new(fake);
        host.test_docs_hooks = Some((
            Arc::clone(&builder) as Arc<dyn DocsSiteBuilder>,
            Arc::clone(&publisher) as Arc<dyn DocsSitePublisher>,
        ));
        let ctx = DocsPublishContext {
            root,
            config: WorkspaceConfig::default(),
            environment: Arc::new(BundledEnvironment::installed()) as Arc<dyn ExportEnvironment>,
            push_command: PushCommand::Push,
            cache_dir: temp.path().join("cache"),
        };
        host.start_publish_docs_site(ctx);
        wait_until(&mut host, |h| {
            matches!(
                h.docs_dialog.as_ref().map(|d| &d.stage),
                Some(DocsSiteStage::Review(_))
            )
        });

        // Visibility changed before user clicked confirm -> must NOT push, restarts build!
        builder.set_digest("v2");
        host.confirm_docs_publish();
        wait_until(&mut host, |h| {
            matches!(
                h.docs_dialog.as_ref().map(|d| &d.stage),
                Some(DocsSiteStage::Review(_))
            ) && h
                .notices
                .iter()
                .any(|n| n.kind == GitHubNoticeKind::Warning)
        });
        assert_eq!(publisher.push_count(), 0);
    }

    #[test]
    fn headless_rune_runtime_renders_account_menu_and_dialogs() {
        struct Harness {
            github: GitHubHostState,
        }
        let fake = Arc::new(FakeGitHubService::new().signed_in_as(User {
            id: 1,
            login: "octo-cat".to_owned(),
            name: Some("Octo 猫".to_owned()),
        }));
        let mut github = GitHubHostState::new(fake);
        github.menu_open = true;
        let temp = tempfile::tempdir().unwrap();
        github.open_create_repo(temp.path().to_path_buf(), "测试文件夹".to_owned());

        let mut runtime = App::new(AppSpec::new(
            "github-panel-smoke",
            (960.0, 640.0),
            || unreachable!(),
            |state: &Harness, _cx| {
                let theme = WorkbenchTheme::new(true);
                let mut overlays = Vec::new();
                let btn =
                    state
                        .github
                        .activity_button_view(theme, &mut overlays, |s: &mut Harness| {
                            &mut s.github
                        });
                state
                    .github
                    .overlays_view(theme, &mut overlays, |s: &mut Harness| &mut s.github);
                let mut root = col().w_full().h_full().child(btn);
                for overlay in overlays {
                    root = root.child(overlay);
                }
                root
            },
        ))
        .init(move || Harness { github })
        .args(Vec::<String>::new())
        .headless_runtime((960.0, 640.0), Env::new(true, 1.0));
        runtime.frame(0.0);
        assert!(runtime.state.github.create_repo_dialog.is_some());
    }
}
