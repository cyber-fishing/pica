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
mod tests {
    use super::*;

    #[test]
    fn only_the_newest_attempt_is_current() {
        let mut attempts = Attempts::default();
        let first = attempts.begin();
        assert!(attempts.is_current(first.id()));
        let second = attempts.begin();
        assert!(!attempts.is_current(first.id()));
        assert!(attempts.is_current(second.id()));
    }

    #[test]
    fn beginning_again_cancels_the_previous_flag() {
        let mut attempts = Attempts::default();
        let first = attempts.begin();
        let flag = first.cancel_flag();
        assert!(!flag.load(Ordering::SeqCst));
        let _second = attempts.begin();
        assert!(
            flag.load(Ordering::SeqCst),
            "the replaced attempt is cancelled"
        );
    }

    #[test]
    fn cancelling_sets_the_flag_and_makes_the_attempt_stale() {
        let mut attempts = Attempts::default();
        let attempt = attempts.begin();
        let flag = attempt.cancel_flag();
        attempts.cancel();
        assert!(flag.load(Ordering::SeqCst), "cancel sets the flag");
        assert!(!attempts.is_current(attempt.id()), "late results are stale");
        let next = attempts.begin();
        assert!(!next.cancel_flag().load(Ordering::SeqCst));
        assert!(attempts.is_current(next.id()));
    }

    fn fresh_code() -> SignInCode {
        SignInCode {
            user_code: "ABCD-1234".to_owned(),
            verification_uri: "https://github.com/login/device".to_owned(),
            expires_in: Duration::from_secs(900),
        }
    }

    #[test]
    fn a_waiting_code_counts_down_from_its_validity() {
        let fresh = AccountPhase::WaitingForUser {
            code: fresh_code(),
            started: Instant::now(),
        };
        let left = fresh.time_left().expect("waiting has time left");
        assert!(left <= Duration::from_secs(900) && left > Duration::from_secs(890));
        let expired = AccountPhase::WaitingForUser {
            code: SignInCode {
                expires_in: Duration::ZERO,
                ..fresh_code()
            },
            started: Instant::now(),
        };
        assert_eq!(expired.time_left(), Some(Duration::ZERO));
        assert_eq!(AccountPhase::SignedOut.time_left(), None);
    }
}
