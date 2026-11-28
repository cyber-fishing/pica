//! The GitHub account chrome and the GitHub actions built on it: the account
//! control at the bottom of the activity bar, the sign-in dialog, the account
//! menu, creating a repository and publishing the docs site.
//!
//! The UI never talks to GitHub directly. The application installs an
//! [`AccountService`] and a [`RepositoryService`] with [`install`]; their calls
//! run on the background executor, and their results return to the window that
//! asked. One entity holds the account state, and the control, the dialog and
//! the menu all read it from there.

mod actions;
mod askpass;
mod control;
pub(crate) mod create_repo;
mod dialog;
pub(crate) mod docs_site;
#[cfg(any(test, feature = "test-support"))]
mod fake;
mod flow;
mod links;
mod live;
mod menu;
mod publish;
mod service;
mod state;
mod text;

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{AnyElement, App, AppContext as _, Entity, Global, IntoElement as _, Window};
use pica_git::HttpsAuth;

pub use actions::{CreateRepository, PublishDocsSite, SignIn, SignOut};
#[cfg(any(test, feature = "test-support"))]
pub use fake::FakeAccountService;
pub use live::LiveGitHub;
pub use service::{
    AccountError, AccountInfo, AccountService, CreatedRepository, NewRepository, RepositoryService,
    SignInCode,
};
pub use state::AccountPhase;

use state::AccountState;

/// What runs once a sign-in that another feature started has succeeded.
pub(crate) type Resume = Box<dyn FnOnce(&mut Window, &mut App)>;

/// The installed backends, the state entity every view reads, and the action
/// that waits for the sign-in in progress.
#[derive(Clone)]
struct Account {
    service: Arc<dyn AccountService>,
    repositories: Arc<dyn RepositoryService>,
    state: Entity<AccountState>,
    resume: Rc<RefCell<Option<Resume>>>,
}

impl Global for Account {}

impl Account {
    /// The installed account, cloned out of the global so that callers may
    /// update the app while they hold it.
    fn current(cx: &App) -> Option<Self> {
        cx.try_global::<Self>().cloned()
    }
}

/// Installs the account and repository backends and the `github.*` command
/// handlers. Call it once, before the first window opens. Until then the
/// account control is not drawn.
pub fn install(
    service: Arc<dyn AccountService>,
    repositories: Arc<dyn RepositoryService>,
    cx: &mut App,
) {
    let phase = service
        .current()
        .map_or(AccountPhase::SignedOut, AccountPhase::SignedIn);
    let state = cx.new(|_| AccountState::new(phase));
    cx.set_global(Account {
        service,
        repositories,
        state,
        resume: Rc::default(),
    });
    actions::install(cx);
}

/// The account's phase, or `None` before [`install`].
#[must_use]
pub fn phase(cx: &App) -> Option<AccountPhase> {
    let account = Account::current(cx)?;
    Some(account.state.read(cx).phase().clone())
}

/// The account control for the bottom of the activity bar, or `None` before
/// [`install`].
#[must_use]
pub fn account_control(cx: &App) -> Option<AnyElement> {
    let phase = phase(cx)?;
    Some(control::button(&phase).into_any_element())
}

/// Whether an account is signed in.
#[must_use]
pub(crate) fn is_signed_in(cx: &App) -> bool {
    matches!(phase(cx), Some(AccountPhase::SignedIn(_)))
}

/// The repository backend, or `None` before [`install`].
#[must_use]
pub(crate) fn repositories(cx: &App) -> Option<Arc<dyn RepositoryService>> {
    Account::current(cx).map(|account| account.repositories)
}

/// The credentials git uses for github.com over HTTPS, or `None` while nobody
/// is signed in or the askpass helper is missing.
#[must_use]
pub(crate) fn git_auth(cx: &App) -> Option<HttpsAuth> {
    Account::current(cx)?.repositories.git_auth()
}

/// The name of a workspace folder: it names a new repository and the folder of
/// the published site.
#[must_use]
pub(crate) fn folder_name(root: &Path) -> String {
    root.file_name().map_or_else(
        || "pica".to_owned(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// Opens the sign-in dialog, as the account control does.
pub(crate) fn sign_in(window: &mut Window, cx: &mut App) {
    flow::begin_sign_in(window, cx, None);
}

/// Opens the sign-in dialog for a caller that waits for the account. When the
/// sign-in succeeds, `resume` runs once the dialog has closed. The caller checks
/// first that nobody is signed in.
pub(crate) fn sign_in_then(
    window: &mut Window,
    cx: &mut App,
    resume: impl FnOnce(&mut Window, &mut App) + 'static,
) {
    flow::begin_sign_in(window, cx, Some(Box::new(resume)));
}
