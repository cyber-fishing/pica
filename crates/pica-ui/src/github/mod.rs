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
pub(crate) mod links;
mod live;
mod menu;
mod publish;
mod service;
mod session_slot;
mod state;
mod text;

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use gpui::{
    AnyElement, App, AppContext as _, Context, Div, Entity, Global, InteractiveElement,
    IntoElement as _, Window,
};
use pica_git::HttpsAuth;

use crate::action_registry::{GITHUB_CREATE_REPOSITORY, GITHUB_SIGN_IN, GITHUB_SIGN_OUT};
use crate::components::{self, ToastKind};
use crate::i18n;
use crate::official_plugins::{ActivePlugins, Contribution, OfficialPlugin};
use crate::shell::WorkbenchView;

pub(crate) const PLUGIN: OfficialPlugin = OfficialPlugin {
    id: "github",
    title_key: "settings.plugin_github",
    description_key: "settings.plugin_github_description",
    category: crate::official_plugins::PluginCategory::Connections,
    use_hint_key: "settings.plugin_github_use",
    contributions: &[
        Contribution::Command(GITHUB_SIGN_IN),
        Contribution::Command(GITHUB_SIGN_OUT),
        Contribution::Command(GITHUB_CREATE_REPOSITORY),
        Contribution::AppActions(actions::install),
        Contribution::WorkbenchActions(workbench_actions),
        Contribution::WorkbenchActivation(|view, enabled, _, cx| {
            if !enabled {
                view.retire_plugin_tasks("github", cx);
            }
        }),
    ],
};

fn workbench_actions(root: Div, cx: &mut Context<WorkbenchView>) -> Div {
    root.on_action(cx.listener(|view, _: &CreateRepository, window, cx| {
        view.create_github_repository(window, cx);
    }))
}

pub use actions::{CreateRepository, PublishDocsSite, SignIn, SignOut};
#[cfg(any(test, feature = "test-support"))]
pub use fake::FakeAccountService;
pub use live::LiveGitHub;
pub use service::{
    AccountError, AccountInfo, AccountService, CreatedRepository, DocsRepository, NewRepository,
    RepositoryService, SavedSignIn, SignInCode,
};
pub use state::AccountPhase;

use state::AccountState;

/// Locks `mutex`, reading through a poisoned lock: every value the account code
/// keeps behind a lock stays valid when a thread panicked while holding it.
fn lock_or_recover<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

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

/// Installs the account and repository backends before opening the first window.
/// The GitHub and site publishing plugins share this account state.
pub fn install(
    service: Arc<dyn AccountService>,
    repositories: Arc<dyn RepositoryService>,
    cx: &mut App,
) {
    let phase = service
        .current()
        .map_or(AccountPhase::SignedOut, AccountPhase::SignedIn);
    let signed_out = phase == AccountPhase::SignedOut;
    let state = cx.new(|_| AccountState::new(phase));
    cx.set_global(Account {
        service,
        repositories,
        state,
        resume: Rc::default(),
    });
    if signed_out {
        let attempted = Cell::new(restore_for_enabled_features(cx));
        cx.observe_global::<ActivePlugins>(move |cx| {
            if !attempted.get() {
                attempted.set(restore_for_enabled_features(cx));
            }
        })
        .detach();
    }
}

fn restore_for_enabled_features(cx: &mut App) -> bool {
    let enabled = PLUGIN.enabled(cx) || crate::shell::site_publish::PLUGIN.enabled(cx);
    if enabled {
        read_saved_sign_in(Restore::AtStartup, cx);
    }
    enabled
}

enum Restore {
    AtStartup,
    OnRequest,
}

/// Reads the saved sign-in on the background executor. Only an explicit retry
/// may prompt for macOS authorization.
fn read_saved_sign_in(restore: Restore, cx: &mut App) {
    let Some(account) = Account::current(cx) else {
        return;
    };
    if !account.state.update(cx, |state, _| state.begin_restore()) {
        return;
    }
    let service = Arc::clone(&account.service);
    let work = cx.background_spawn(async move {
        match restore {
            Restore::AtStartup => service.restore_on_startup(),
            Restore::OnRequest => service.restore(),
        }
    });
    cx.spawn(async move |cx| {
        let outcome = work.await;
        cx.update(|cx| apply_restored(outcome, cx));
    })
    .detach();
}

/// Applies a finished read of the saved sign-in to the account state.
fn apply_restored(outcome: Result<Option<AccountInfo>, AccountError>, cx: &mut App) {
    let Some(account) = Account::current(cx) else {
        return;
    };
    account
        .state
        .update(cx, |state, cx| state.restored(outcome, cx));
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
    if !PLUGIN.enabled(cx) {
        return None;
    }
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

/// Hands the git credentials for github.com to `then`, in the window. The lookup
/// may refresh the session, so it runs on the background executor, and nothing
/// else in this module calls it on the window's thread. An expired sign-in is
/// reported here, and `then` does not run.
pub(crate) fn with_git_auth(
    window: &mut Window,
    cx: &mut App,
    then: impl FnOnce(Option<HttpsAuth>, &mut Window, &mut App) + 'static,
) {
    let handle = window.window_handle();
    let Some(repositories) = repositories(cx) else {
        // No account backend: git runs without credentials. The continuation
        // waits until the caller's update of the window has finished.
        cx.defer(move |cx| {
            handle
                .update(cx, |_, window, cx| then(None, window, cx))
                .ok();
        });
        return;
    };
    let lookup = cx.background_spawn(async move { repositories.git_auth() });
    cx.spawn(async move |cx| {
        let outcome = lookup.await;
        cx.update(|cx| {
            handle
                .update(cx, |_, window, cx| match outcome {
                    Ok(auth) => {
                        show_pending_notices(window, cx);
                        then(auth, window, cx);
                    }
                    Err(error) => report_git_auth_failure(&error, window, cx),
                })
                .ok();
        });
    })
    .detach();
}

/// Shows why the git credentials could not be had: an expired sign-in signs the
/// account out, and anything else is a toast.
fn report_git_auth_failure(error: &AccountError, window: &mut Window, cx: &mut App) {
    if *error == AccountError::NeedsSignIn {
        account_failed(error, window, cx);
    } else {
        components::toast(window, cx, ToastKind::Error, text::explain(error));
    }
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

/// Shows the account notices that are due. A refreshed sign-in that the store
/// refused is announced once, here, after the call that produced it.
pub(crate) fn show_pending_notices(window: &mut Window, cx: &mut App) {
    let Some(account) = Account::current(cx) else {
        return;
    };
    if account.service.take_persist_warning() {
        components::toast(
            window,
            cx,
            ToastKind::Warning,
            i18n::tr("github.persist_warning"),
        );
    }
}

/// Acts on an account error that a GitHub call returned to a window. An expired
/// sign-in is the one error that changes the account: the service has already
/// forgotten the session, so the phase follows it to signed out, and a toast
/// offers a new sign-in.
pub(crate) fn account_failed(error: &AccountError, window: &mut Window, cx: &mut App) {
    if *error != AccountError::NeedsSignIn {
        return;
    }
    let Some(account) = Account::current(cx) else {
        return;
    };
    account
        .state
        .update(cx, |state, cx| state.sign_out_done(cx));
    components::toast_with_action(
        window,
        cx,
        ToastKind::Error,
        i18n::tr("github.sign_in_expired"),
        i18n::tr("github.sign_in_again"),
        |window, cx| {
            if PLUGIN.enabled(cx) {
                sign_in(window, cx);
            } else if crate::shell::site_publish::PLUGIN.enabled(cx) {
                sign_in_then(window, cx, |_, _| {});
            }
        },
    );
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
