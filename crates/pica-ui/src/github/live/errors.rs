//! The one mapping from `pica-github`'s errors to the account UI's. Messages
//! carry no secret. GitHub's own words appear only in the forbidden case, and
//! `pica-github` has already shortened them.

use pica_github::GitHubError;

use crate::github::service::AccountError;
use crate::github::session_slot::SessionError;
use crate::i18n;

/// The account error for a `pica-github` error.
pub(super) fn map_error(error: GitHubError) -> AccountError {
    match error {
        GitHubError::Cancelled => AccountError::Cancelled,
        GitHubError::CodeExpired => AccountError::Expired,
        GitHubError::AccessDenied => AccountError::Denied,
        GitHubError::Network => AccountError::Network,
        GitHubError::Timeout => AccountError::Timeout,
        GitHubError::Store { .. } => AccountError::Store,
        GitHubError::Forbidden { message } => AccountError::Other(
            i18n::text(
                "github.error_forbidden",
                &[("message".to_owned(), message)],
                "GitHub refused the request: %{message}",
            )
            .to_string(),
        ),
        GitHubError::NeedsSignIn => AccountError::NeedsSignIn,
        GitHubError::NotFound => other("github.error_not_found"),
        GitHubError::NameTaken => other("github.error_name_taken"),
        GitHubError::RateLimited { .. } => other("github.error_rate_limited"),
        GitHubError::InsecureEndpoint | GitHubError::Protocol { .. } => {
            other("github.error_protocol")
        }
    }
}

/// A localised [`AccountError::Other`] for the key `key`.
pub(super) fn other(key: &str) -> AccountError {
    AccountError::Other(i18n::tr(key).to_string())
}

/// The account error for a failed call made with the signed-in session.
pub(super) fn session_failed(error: SessionError) -> AccountError {
    match error {
        SessionError::SignedOut => not_signed_in(),
        SessionError::Api(error) => map_error(error),
    }
}

/// Repository calls made while nobody is signed in.
pub(super) fn not_signed_in() -> AccountError {
    other("github.error_not_signed_in")
}

/// A sign-in was finished without a code waiting for it.
pub(super) fn no_code() -> AccountError {
    other("github.error_no_code")
}

/// Pages is on for this repository, but not from the branch Pica publishes to.
pub(super) fn pages_elsewhere() -> AccountError {
    other("github.error_pages_elsewhere")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(error: AccountError) -> String {
        match error {
            AccountError::Other(text) => text,
            other => panic!("a localised message was expected, not {other:?}"),
        }
    }

    #[test]
    fn sign_in_failures_keep_their_own_account_errors() {
        assert_eq!(map_error(GitHubError::Cancelled), AccountError::Cancelled);
        assert_eq!(map_error(GitHubError::CodeExpired), AccountError::Expired);
        assert_eq!(map_error(GitHubError::AccessDenied), AccountError::Denied);
        assert_eq!(map_error(GitHubError::Network), AccountError::Network);
        assert_eq!(map_error(GitHubError::Timeout), AccountError::Timeout);
        assert_eq!(
            map_error(GitHubError::Store {
                detail: "locked".into()
            }),
            AccountError::Store
        );
    }

    #[test]
    fn an_expired_sign_in_is_its_own_account_error() {
        assert_eq!(
            map_error(GitHubError::NeedsSignIn),
            AccountError::NeedsSignIn
        );
    }

    #[test]
    fn every_other_failure_is_a_localised_message_without_secrets() {
        let cases = [
            GitHubError::NotFound,
            GitHubError::NameTaken,
            GitHubError::RateLimited { retry_after: None },
            GitHubError::InsecureEndpoint,
            GitHubError::Protocol {
                detail: "gho_canary".into(),
            },
        ];
        for error in cases {
            let shown = format!("{error:?}");
            let text = message(map_error(error));
            assert!(!text.is_empty(), "{shown}");
            assert!(!text.contains("gho_canary"), "{text}");
        }
    }

    #[test]
    fn a_forbidden_answer_quotes_githubs_shortened_words() {
        let text = message(map_error(GitHubError::Forbidden {
            message: "Resource not accessible 🙂".into(),
        }));
        assert!(text.contains("Resource not accessible 🙂"), "{text}");
    }

    #[test]
    fn the_helpers_are_localised_messages() {
        assert!(!message(not_signed_in()).is_empty());
        assert!(!message(no_code()).is_empty());
        assert!(!message(pages_elsewhere()).is_empty());
    }
}
