//! The sign-in and sign-out journeys. Each service call runs on the background
//! executor. Its result goes back to the state, and to the window that asked,
//! when it arrives; a result that is no longer current is dropped.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{AnyWindowHandle, App, AppContext as _, Entity, Window};

use super::state::{AccountPhase, AccountState, Attempt};
use super::{Account, AccountError, AccountService, Resume, SavedSignIn, SignInCode, dialog, text};
use crate::components::{self, ToastKind};
use crate::i18n;

/// What a journey needs once its background work returns.
#[derive(Clone)]
struct Journey {
    window: AnyWindowHandle,
    state: Entity<AccountState>,
    service: Arc<dyn AccountService>,
    resume: Rc<RefCell<Option<Resume>>>,
}

impl Journey {
    fn new(window: &Window, account: &Account) -> Self {
        Self {
            window: window.window_handle(),
            state: account.state.clone(),
            service: Arc::clone(&account.service),
            resume: Rc::clone(&account.resume),
        }
    }
}

/// Opens the sign-in dialog and starts a sign-in. Does nothing while another
/// dialog is open; says so in a toast when the account is already signed in.
/// `resume` runs once a sign-in succeeds.
pub(super) fn begin_sign_in(window: &mut Window, cx: &mut App, resume: Option<Resume>) {
    let for_site = resume.is_some();
    if !for_site && !super::PLUGIN.enabled(cx) {
        return;
    }
    let Some(account) = Account::current(cx) else {
        return;
    };
    let signed_in = match account.state.read(cx).phase() {
        AccountPhase::SignedIn(info) => Some(text::already_signed_in(&info.login)),
        _ => None,
    };
    if let Some(message) = signed_in {
        components::toast(window, cx, ToastKind::Info, message);
        return;
    }
    if components::has_dialog(window, cx) {
        return;
    }
    *account.resume.borrow_mut() = resume;
    dialog::open(
        window,
        cx,
        &account.state,
        Arc::clone(&account.service),
        for_site,
    );
    start_attempt(window, cx, &account);
}

/// Starts the dialog's next attempt: asks the service for a code in the
/// background. The first answer moves the attempt on.
pub(super) fn start_attempt(window: &mut Window, cx: &mut App, account: &Account) {
    let attempt = account
        .state
        .update(cx, |state, cx| state.begin_attempt(cx));
    let journey = Journey::new(window, account);
    let service = Arc::clone(&journey.service);
    let request = cx.background_spawn(async move { service.start_sign_in() });
    cx.spawn(async move |cx| {
        let outcome = request.await;
        cx.update(|cx| on_code(journey, attempt, outcome, cx));
    })
    .detach();
}

/// The service answered the code request: a code to show, or a failure.
fn on_code(
    journey: Journey,
    attempt: Attempt,
    outcome: Result<SignInCode, AccountError>,
    cx: &mut App,
) {
    match outcome {
        Ok(code) => {
            let waiting = journey
                .state
                .update(cx, |state, cx| state.await_user(attempt.id(), code, cx));
            if waiting {
                await_authorisation(journey, attempt, cx);
            }
        }
        Err(error) => {
            journey
                .state
                .update(cx, |state, cx| state.fail(attempt.id(), error, cx));
        }
    }
}

/// Waits, in the background, for the user to authorise the code just shown.
fn await_authorisation(journey: Journey, attempt: Attempt, cx: &mut App) {
    let service = Arc::clone(&journey.service);
    let cancel = attempt.cancel_flag();
    let finish = cx.background_spawn(async move { service.finish_sign_in(cancel) });
    cx.spawn(async move |cx| {
        let outcome = finish.await;
        cx.update(|cx| on_authorised(journey, attempt, outcome, cx));
    })
    .detach();
}

/// The authorisation wait ended: signed in, or failed.
fn on_authorised(
    journey: Journey,
    attempt: Attempt,
    outcome: Result<SavedSignIn, AccountError>,
    cx: &mut App,
) {
    match outcome {
        Ok(saved) => {
            let message = text::signed_in_toast(&saved.info.login);
            let signed_in = journey.state.update(cx, |state, cx| {
                state.finish_attempt(attempt.id(), saved.info.clone(), cx)
            });
            if !signed_in {
                // The user moved on while this sign-in finished: the session it
                // made is not wanted, so it is taken back.
                undo_in_background(Arc::clone(&journey.service), saved, cx);
                return;
            }
            let resume = journey.resume.borrow_mut().take();
            journey
                .window
                .update(cx, |_, window, cx| {
                    components::close_dialog(window, cx);
                    components::toast(window, cx, ToastKind::Success, message);
                    if let Some(resume) = resume {
                        resume(window, cx);
                    }
                })
                .ok();
        }
        Err(error) => {
            journey
                .state
                .update(cx, |state, cx| state.fail(attempt.id(), error, cx));
        }
    }
}

/// Takes back the sign-in `saved` on the background executor, without a toast:
/// the result of a sign-in nobody is waiting for any more. A newer sign-in is
/// left alone.
fn undo_in_background(service: Arc<dyn AccountService>, saved: SavedSignIn, cx: &mut App) {
    cx.background_spawn(async move { service.undo_sign_in(&saved) })
        .detach();
}

/// Signs the account out in the background and reports the result in a toast.
pub(super) fn sign_out(window: &mut Window, cx: &mut App) {
    let Some(account) = Account::current(cx) else {
        return;
    };
    let signed_in = matches!(account.state.read(cx).phase(), AccountPhase::SignedIn(_));
    if !signed_in {
        components::toast(
            window,
            cx,
            ToastKind::Info,
            i18n::tr("github.not_signed_in"),
        );
        return;
    }
    let journey = Journey::new(window, &account);
    let service = Arc::clone(&journey.service);
    let request = cx.background_spawn(async move { service.sign_out() });
    cx.spawn(async move |cx| {
        let outcome = request.await;
        cx.update(|cx| on_signed_out(journey, outcome, cx));
    })
    .detach();
}

/// The sign-out call ended: the account is forgotten, or it could not be.
fn on_signed_out(journey: Journey, outcome: Result<(), AccountError>, cx: &mut App) {
    let (kind, message) = match outcome {
        Ok(()) => {
            journey
                .state
                .update(cx, |state, cx| state.sign_out_done(cx));
            (ToastKind::Success, i18n::tr("github.signed_out_toast"))
        }
        Err(error) => (ToastKind::Error, text::sign_out_failed(&error)),
    };
    journey
        .window
        .update(cx, |_, window, cx| {
            components::toast(window, cx, kind, message);
        })
        .ok();
}

/// Cancels the running sign-in, if there is one. Its flag is set, any late
/// result is ignored, and the phase returns to signed out. The dialog's caller
/// closes the dialog.
pub(super) fn cancel_sign_in(cx: &mut App) {
    let Some(account) = Account::current(cx) else {
        return;
    };
    account.resume.borrow_mut().take();
    if account.state.read(cx).is_in_progress() {
        account.state.update(cx, |state, cx| state.cancel(cx));
    }
}

/// Starts a fresh attempt from the failed state, in the dialog that is open.
pub(super) fn retry(window: &mut Window, cx: &mut App) {
    if let Some(account) = Account::current(cx) {
        start_attempt(window, cx, &account);
    }
}
