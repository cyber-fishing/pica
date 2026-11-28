//! What one GitHub answer says: its status, rate-limit headers and body, and
//! how a failed answer becomes a [`GitHubError`]. Bodies are never copied into
//! errors, except GitHub's own shortened `message`.

use std::time::Duration;

use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::detail::short;
use crate::error::{GitHubError, forbidden, protocol};

/// One answer from GitHub, read in full.
#[derive(Debug)]
pub(crate) struct Reply {
    pub(crate) status: u16,
    /// GitHub is rate limiting this request.
    pub(crate) limited: bool,
    /// How long GitHub asked to wait, when it said.
    pub(crate) retry_after: Option<Duration>,
    pub(crate) body: String,
}

impl Reply {
    /// Whether the status is 2xx.
    pub(crate) fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// The body as `T`. A body of another shape is a protocol error that does
    /// not show the body.
    pub(crate) fn json<T: DeserializeOwned>(&self) -> Result<T, GitHubError> {
        serde_json::from_str(&self.body).map_err(|_| {
            protocol(format!(
                "GitHub answered {} with an unexpected body",
                self.status
            ))
        })
    }

    /// The error for an answer that is not a success.
    pub(crate) fn failure(&self) -> GitHubError {
        let message = self.message();
        match self.status {
            401 => GitHubError::NeedsSignIn,
            404 => GitHubError::NotFound,
            429 => self.rate_limited(),
            403 if self.limited => self.rate_limited(),
            403 if message.is_empty() => forbidden("no reason given"),
            403 => forbidden(message),
            status if message.is_empty() => protocol(format!("GitHub answered {status}")),
            status => protocol(format!("GitHub answered {status}: {message}")),
        }
    }

    fn rate_limited(&self) -> GitHubError {
        GitHubError::RateLimited {
            retry_after: self.retry_after,
        }
    }

    /// GitHub's `message` (or the OAuth `error_description`), shortened; empty
    /// when the body has neither.
    pub(crate) fn message(&self) -> String {
        #[derive(Deserialize)]
        struct Body {
            message: Option<String>,
            error_description: Option<String>,
        }
        serde_json::from_str::<Body>(&self.body)
            .ok()
            .and_then(|body| body.message.or(body.error_description))
            .map(|text| short(&text))
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(status: u16, body: &str) -> Reply {
        Reply {
            status,
            limited: false,
            retry_after: None,
            body: body.to_owned(),
        }
    }

    #[test]
    fn statuses_map_to_their_errors() {
        assert!(matches!(
            reply(401, "{}").failure(),
            GitHubError::NeedsSignIn
        ));
        assert!(matches!(reply(404, "{}").failure(), GitHubError::NotFound));
        assert!(matches!(
            reply(403, r#"{"message":"Resource not accessible"}"#).failure(),
            GitHubError::Forbidden { message } if message == "Resource not accessible"
        ));
        assert!(matches!(
            reply(403, "").failure(),
            GitHubError::Forbidden { message } if message == "no reason given"
        ));
    }

    #[test]
    fn a_rate_limit_is_recognised_by_status_or_header() {
        let mut by_status = reply(429, "");
        by_status.retry_after = Some(Duration::from_secs(30));
        assert!(matches!(
            by_status.failure(),
            GitHubError::RateLimited { retry_after: Some(wait) } if wait == Duration::from_secs(30)
        ));
        let mut by_header = reply(403, "{}");
        by_header.limited = true;
        assert!(matches!(
            by_header.failure(),
            GitHubError::RateLimited { retry_after: None }
        ));
    }

    #[test]
    fn other_statuses_are_protocol_errors_with_only_the_message() {
        let error = reply(500, r#"{"message":"Server Error"}"#).failure();
        assert_eq!(
            error.to_string(),
            "unexpected answer from GitHub: GitHub answered 500: Server Error"
        );
        let bare = reply(502, "<html>raw page</html>").failure();
        assert_eq!(
            bare.to_string(),
            "unexpected answer from GitHub: GitHub answered 502"
        );
    }

    #[test]
    fn a_body_that_is_not_json_does_not_appear_in_the_error() {
        let error = reply(200, "<html>raw page</html>")
            .json::<serde_json::Value>()
            .unwrap_err();
        assert!(!error.to_string().contains("raw page"), "{error}");
        assert!(error.to_string().contains("200"), "{error}");
    }

    #[test]
    fn long_messages_are_cut_to_200_characters() {
        let message = "长".repeat(300);
        let body = format!(r#"{{"message":"{message}"}}"#);
        assert_eq!(reply(403, &body).message().chars().count(), 200);
    }
}
