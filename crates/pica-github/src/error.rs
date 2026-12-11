//! The errors of GitHub calls. None of them carries a token, and text GitHub
//! sent is shortened before it is kept.

use std::time::Duration;

/// The most characters kept from any text GitHub sent.
pub(crate) const MAX_DETAIL_CHARS: usize = 200;

/// `text` without control characters, cut to [`MAX_DETAIL_CHARS`] characters.
pub(crate) fn short(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(MAX_DETAIL_CHARS)
        .collect()
}

/// Why a GitHub call failed. Messages are for display: they never include a
/// token, and they quote GitHub's own text only in shortened form.
#[derive(Debug, thiserror::Error)]
pub enum GitHubError {
    /// GitHub could not be reached, or the connection broke.
    #[error("cannot reach GitHub; check the network and try again")]
    Network,
    /// GitHub did not answer within the time limit.
    #[error("GitHub did not answer in time")]
    Timeout,
    /// The caller cancelled the operation.
    #[error("the operation was cancelled")]
    Cancelled,
    /// The device code expired before the user authorised it.
    #[error("the sign-in code expired; start again")]
    CodeExpired,
    /// The user refused the authorisation on GitHub.
    #[error("the GitHub authorisation was refused")]
    AccessDenied,
    /// There is no session, or GitHub no longer accepts its tokens.
    #[error("sign in with GitHub again")]
    NeedsSignIn,
    /// The repository, page or user does not exist.
    #[error("not found on GitHub")]
    NotFound,
    /// The account already has a repository with that name.
    #[error("that repository name is already taken")]
    NameTaken,
    /// GitHub refused the request and said why.
    #[error("GitHub refused the request: {message}")]
    Forbidden {
        /// GitHub's explanation, shortened.
        message: String,
    },
    /// GitHub is rate limiting Pica.
    #[error("GitHub rate limit reached; try again later")]
    RateLimited {
        /// How long GitHub asked to wait, when it said.
        retry_after: Option<Duration>,
    },
    /// The address is not `https://github.com` or `https://api.github.com`.
    #[error("refusing to contact an address other than GitHub over HTTPS")]
    InsecureEndpoint,
    /// GitHub answered with something Pica cannot use.
    #[error("unexpected answer from GitHub: {detail}")]
    Protocol {
        /// What was wrong, shortened.
        detail: String,
    },
    /// The credential store could not be read or written.
    #[error("cannot use the credential store: {detail}")]
    Store {
        /// What the store reported, without any secret.
        detail: String,
    },
}

/// A [`GitHubError::Protocol`] whose `detail` is shortened.
pub(crate) fn protocol(detail: impl AsRef<str>) -> GitHubError {
    GitHubError::Protocol {
        detail: short(detail.as_ref()),
    }
}

/// A [`GitHubError::Forbidden`] whose `message` is shortened.
pub(crate) fn forbidden(message: impl AsRef<str>) -> GitHubError {
    GitHubError::Forbidden {
        message: short(message.as_ref()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_and_forbidden_keep_only_a_short_single_line() {
        let long = format!("第一行\n{}", "词🙂".repeat(150));
        for error in [protocol(&long), forbidden(&long)] {
            let text = error.to_string();
            assert!(!text.contains('\n'), "{text}");
            assert!(text.chars().count() < 260, "{text}");
        }
    }

    #[test]
    fn every_variant_has_a_message() {
        let variants = [
            GitHubError::Network,
            GitHubError::Timeout,
            GitHubError::Cancelled,
            GitHubError::CodeExpired,
            GitHubError::AccessDenied,
            GitHubError::NeedsSignIn,
            GitHubError::NotFound,
            GitHubError::NameTaken,
            GitHubError::Forbidden {
                message: "no".into(),
            },
            GitHubError::RateLimited { retry_after: None },
            GitHubError::InsecureEndpoint,
            GitHubError::Protocol { detail: "x".into() },
            GitHubError::Store { detail: "x".into() },
        ];
        for error in variants {
            assert!(!error.to_string().is_empty(), "{error:?}");
        }
    }

    #[test]
    fn long_text_is_cut_on_a_character_boundary() {
        let text = "笔🙂".repeat(300);
        let shortened = short(&text);
        assert_eq!(shortened.chars().count(), MAX_DETAIL_CHARS);
        assert!(text.starts_with(&shortened));
    }

    #[test]
    fn control_characters_are_dropped_so_messages_stay_on_one_line() {
        assert_eq!(short("first\nsecond\tthird\u{7}"), "firstsecondthird");
        assert_eq!(short("名称 已被占用"), "名称 已被占用");
    }
}
