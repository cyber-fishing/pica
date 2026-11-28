//! The rules of the account state: sign-in attempts that are current or stale,
//! and the countdown of a code.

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
