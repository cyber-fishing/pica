//! The words the account UI shows, in the interface language.

use std::time::Duration;

use gpui::SharedString;

use super::AccountError;
use crate::i18n;

/// The localisation key of the sentence that explains `error`, or `None` when
/// the service already worded the message ([`AccountError::Other`]).
fn explanation_key(error: &AccountError) -> Option<&'static str> {
    match error {
        AccountError::Cancelled => Some("github.error_cancelled"),
        AccountError::Expired => Some("github.error_expired"),
        AccountError::Denied => Some("github.error_denied"),
        AccountError::Network => Some("github.error_network"),
        AccountError::Timeout => Some("github.error_timeout"),
        AccountError::Store => Some("github.error_store"),
        AccountError::NeedsSignIn => Some("github.error_needs_sign_in"),
        AccountError::Other(_) => None,
    }
}

/// The sentence that explains a failed sign-in or sign-out.
pub(super) fn explain(error: &AccountError) -> SharedString {
    match explanation_key(error) {
        Some(key) => i18n::tr(key),
        None => error.to_string().into(),
    }
}

/// The toast for a sign-out that failed, with the reason.
pub(super) fn sign_out_failed(error: &AccountError) -> SharedString {
    let reason = explain(error);
    i18n::text(
        "github.sign_out_failed",
        &[arg("message", &reason)],
        &format!("Could not sign out of GitHub: {reason}"),
    )
}

/// The toast for a successful sign-in.
pub(super) fn signed_in_toast(login: &str) -> SharedString {
    i18n::text(
        "github.signed_in_toast",
        &[arg("login", login)],
        &format!("Signed in as {login}"),
    )
}

/// The reply when a sign-in is requested while the account is signed in.
pub(super) fn already_signed_in(login: &str) -> SharedString {
    i18n::text(
        "github.already_signed_in",
        &[arg("login", login)],
        &format!("Already signed in as {login}."),
    )
}

/// The tooltip and accessible name of the account control once signed in.
pub(super) fn signed_in_as(login: &str) -> SharedString {
    i18n::text(
        "github.signed_in_as",
        &[arg("login", login)],
        &format!("GitHub: {login}"),
    )
}

/// The line that says how long the code to enter still works.
pub(super) fn expires_in(time_left: Duration) -> SharedString {
    let time = clock(time_left);
    i18n::text(
        "github.expires_in",
        &[arg("time", &time)],
        &format!("The code expires in {time}."),
    )
}

/// A duration as `mm:ss`, for the countdown of a code.
pub(super) fn clock(remaining: Duration) -> String {
    let seconds = remaining.as_secs();
    format!("{:02}:{:02}", seconds / 60, seconds % 60)
}

/// One named template argument.
fn arg(name: &str, value: &str) -> (String, String) {
    (name.to_owned(), value.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_service_failure_has_its_own_explanation() {
        assert_eq!(
            explanation_key(&AccountError::Cancelled),
            Some("github.error_cancelled")
        );
        assert_eq!(
            explanation_key(&AccountError::Expired),
            Some("github.error_expired")
        );
        assert_eq!(
            explanation_key(&AccountError::Denied),
            Some("github.error_denied")
        );
        assert_eq!(
            explanation_key(&AccountError::Network),
            Some("github.error_network")
        );
        assert_eq!(
            explanation_key(&AccountError::Store),
            Some("github.error_store")
        );
    }

    #[test]
    fn a_service_worded_message_is_shown_as_it_is() {
        let message = "GitHub 登录不可用 (sign-in 🙂 unavailable)";
        let error = AccountError::Other(message.to_owned());
        assert_eq!(explanation_key(&error), None);
        assert_eq!(error.to_string(), message);
    }

    #[test]
    fn the_countdown_reads_minutes_and_seconds() {
        assert_eq!(clock(Duration::from_secs(900)), "15:00");
        assert_eq!(clock(Duration::from_secs(65)), "01:05");
        assert_eq!(clock(Duration::from_millis(59_999)), "00:59");
        assert_eq!(clock(Duration::ZERO), "00:00");
    }
}
