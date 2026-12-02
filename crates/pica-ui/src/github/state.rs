//! The account state: where the current sign-in or sign-out stands.
//!
//! One entity holds it. Every sign-in attempt is numbered, and a result from an
//! attempt that was cancelled or replaced is recognised and dropped.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui::{Context, Task};

use super::{AccountError, AccountInfo, SignInCode};

/// How long one countdown step lasts; the dialog re-reads the time left after each.
const COUNTDOWN_STEP: Duration = Duration::from_secs(1);

/// Where the account stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AccountPhase {
    /// Nobody is signed in and no sign-in is running.
    SignedOut,
    /// A sign-in is asking GitHub for a code.
    RequestingCode,
    /// The user has to enter `code` on GitHub.
    WaitingForUser {
        /// The code and the page where it is entered.
        code: SignInCode,
        /// When the code was issued; its validity is counted from here.
        started: Instant,
    },
    /// Signed in as this account.
    SignedIn(AccountInfo),
    /// The saved sign-in could not be read from the credential store, so nobody
    /// is signed in until the user retries or signs in again.
    Unreadable,
    /// The last sign-in failed for this reason.
    Failed(AccountError),
}

impl AccountPhase {
    /// How long a waiting code still works; `None` outside the waiting phase.
    #[must_use]
    pub fn time_left(&self) -> Option<Duration> {
        match self {
            Self::WaitingForUser { code, started } => {
                Some(code.expires_in.saturating_sub(started.elapsed()))
            }
            _ => None,
        }
    }
}

/// The numbers and cancel flags of the sign-in attempts. It lives apart from
/// the entity so that the rule for stale results is testable without a window.
#[derive(Default)]
pub(super) struct Attempts {
    newest: u64,
    cancel: Arc<AtomicBool>,
}

/// One sign-in attempt: its number, and the flag that cancels it.
#[derive(Clone)]
pub(super) struct Attempt {
    id: u64,
    cancel: Arc<AtomicBool>,
}

impl Attempt {
    /// The attempt's number.
    pub(super) fn id(&self) -> u64 {
        self.id
    }

    /// The flag that `finish_sign_in` polls.
    pub(super) fn cancel_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel)
    }
}

impl Attempts {
    /// Starts a new attempt. The previous one is cancelled, so its late result
    /// is dropped.
    pub(super) fn begin(&mut self) -> Attempt {
        self.cancel.store(true, Ordering::SeqCst);
        self.newest += 1;
        self.cancel = Arc::new(AtomicBool::new(false));
        Attempt {
            id: self.newest,
            cancel: Arc::clone(&self.cancel),
        }
    }

    /// Cancels the newest attempt: its flag is set and its results are stale.
    pub(super) fn cancel(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
        self.newest += 1;
    }

    /// Whether `id` names the newest attempt.
    pub(super) fn is_current(&self, id: u64) -> bool {
        self.newest == id
    }
}

/// The account state entity: the one place the phase is stored.
pub struct AccountState {
    phase: AccountPhase,
    attempts: Attempts,
    restoring: bool,
    /// Ticks once a second while a code is waiting, so the time left stays current.
    countdown: Option<Task<()>>,
}

impl AccountState {
    /// A state in `phase`, with no attempt running.
    #[must_use]
    pub fn new(phase: AccountPhase) -> Self {
        Self {
            phase,
            attempts: Attempts::default(),
            restoring: false,
            countdown: None,
        }
    }

    /// The phase the views draw.
    #[must_use]
    pub fn phase(&self) -> &AccountPhase {
        &self.phase
    }

    /// Whether a sign-in is running, so that cancelling it means something.
    #[must_use]
    pub fn is_in_progress(&self) -> bool {
        matches!(
            self.phase,
            AccountPhase::RequestingCode | AccountPhase::WaitingForUser { .. }
        )
    }

    /// Starts a sign-in: the phase becomes `RequestingCode`.
    pub(super) fn begin_attempt(&mut self, cx: &mut Context<Self>) -> Attempt {
        let attempt = self.attempts.begin();
        self.set_phase(AccountPhase::RequestingCode, cx);
        attempt
    }

    /// Records the code the user must enter and starts the countdown. Returns
    /// `false` when the attempt is stale.
    pub(super) fn await_user(&mut self, id: u64, code: SignInCode, cx: &mut Context<Self>) -> bool {
        if !self.attempts.is_current(id) {
            return false;
        }
        self.countdown = Some(countdown(code.expires_in.as_secs(), cx));
        self.set_phase(
            AccountPhase::WaitingForUser {
                code,
                started: Instant::now(),
            },
            cx,
        );
        true
    }

    /// Records a successful sign-in. Returns `false` when the attempt is stale.
    pub(super) fn finish_attempt(
        &mut self,
        id: u64,
        info: AccountInfo,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.attempts.is_current(id) {
            return false;
        }
        self.set_phase(AccountPhase::SignedIn(info), cx);
        true
    }

    /// Records a failed sign-in. Returns `false` when the attempt is stale.
    pub(super) fn fail(&mut self, id: u64, error: AccountError, cx: &mut Context<Self>) -> bool {
        if !self.attempts.is_current(id) {
            return false;
        }
        self.set_phase(AccountPhase::Failed(error), cx);
        true
    }

    /// Cancels the running sign-in: its flag is set, its results are dropped,
    /// and the phase returns to signed out.
    pub(super) fn cancel(&mut self, cx: &mut Context<Self>) {
        self.attempts.cancel();
        self.set_phase(AccountPhase::SignedOut, cx);
    }

    /// Records that the account was signed out.
    pub(super) fn sign_out_done(&mut self, cx: &mut Context<Self>) {
        self.set_phase(AccountPhase::SignedOut, cx);
    }

    /// Allows one credential read at a time, including explicit retries.
    pub(super) fn begin_restore(&mut self) -> bool {
        !std::mem::replace(&mut self.restoring, true)
    }

    /// Applies the saved sign-in that was read, or the failure to read
    /// it. It changes only an account that is not signing in, so a sign-in the
    /// user started first is not overwritten.
    pub(super) fn restored(
        &mut self,
        outcome: Result<Option<AccountInfo>, AccountError>,
        cx: &mut Context<Self>,
    ) {
        self.restoring = false;
        if !matches!(
            self.phase,
            AccountPhase::SignedOut | AccountPhase::Unreadable
        ) {
            return;
        }
        let phase = match outcome {
            Ok(Some(info)) => AccountPhase::SignedIn(info),
            Ok(None) => AccountPhase::SignedOut,
            Err(_) => AccountPhase::Unreadable,
        };
        self.set_phase(phase, cx);
    }

    /// Stores `phase`, drops the countdown unless it is waiting, and redraws
    /// every window, since the account control reads this phase too.
    fn set_phase(&mut self, phase: AccountPhase, cx: &mut Context<Self>) {
        if !matches!(phase, AccountPhase::WaitingForUser { .. }) {
            self.countdown = None;
        }
        self.phase = phase;
        cx.notify();
        cx.refresh_windows();
    }
}

/// Notifies the state once a second for `seconds` seconds, so the dialog
/// re-reads the time left.
fn countdown(seconds: u64, cx: &mut Context<AccountState>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        for _ in 0..seconds {
            cx.background_executor().timer(COUNTDOWN_STEP).await;
            if this.update(cx, |_, cx| cx.notify()).is_err() {
                break;
            }
        }
    })
}

#[cfg(test)]
mod tests;
