//! The token endpoint on github.com: exchanging a device code or a refresh
//! token for tokens, and classifying the answers that carry no tokens.

use std::time::{Duration, SystemTime};

use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;

use crate::CLIENT_ID;
use crate::client::Client;
use crate::detail::short;
use crate::error::{GitHubError, protocol};
use crate::session::{Session, TokenSet};

/// The grant type of the device flow.
pub(crate) const GRANT_DEVICE: &str = "urn:ietf:params:oauth:grant-type:device_code";
/// The grant type of a refresh.
const GRANT_REFRESH: &str = "refresh_token";

/// What one call to the token endpoint answered.
#[derive(Debug)]
pub(crate) enum Grant {
    /// GitHub issued tokens.
    Tokens(TokenSet),
    /// The user has not authorised yet: poll again.
    Pending,
    /// Poll less often.
    SlowDown,
    /// The device code expired.
    Expired,
    /// The user refused.
    Denied,
    /// Any other error, with GitHub's own code.
    Rejected(String),
}

/// The token endpoint's answer. Errors and tokens share one object.
#[derive(Deserialize)]
struct TokenBody {
    access_token: Option<String>,
    refresh_token: Option<String>,
    expires_in: Option<u64>,
    refresh_token_expires_in: Option<u64>,
    error: Option<String>,
}

impl Client {
    /// Posts `form` to the token endpoint and classifies the answer.
    pub(crate) fn token_request(&self, form: &[(&str, &str)]) -> Result<Grant, GitHubError> {
        let reply = self.web_post_form("/login/oauth/access_token", form)?;
        let body: TokenBody = reply.json()?;
        if let Some(code) = body.error {
            return Ok(classify(&code));
        }
        let access = body
            .access_token
            .ok_or_else(|| protocol(format!("GitHub answered {} without a token", reply.status)))?;
        Ok(Grant::Tokens(TokenSet {
            access: SecretString::from(access),
            refresh: body.refresh_token.map(SecretString::from),
            expires_in: body.expires_in.map(Duration::from_secs),
            refresh_expires_in: body.refresh_token_expires_in.map(Duration::from_secs),
        }))
    }

    /// Trades the session's refresh token for new tokens. The session keeps its
    /// account; its tokens are replaced.
    ///
    /// # Errors
    ///
    /// [`GitHubError::NeedsSignIn`] when there is no refresh token or GitHub
    /// refuses it. [`GitHubError::Network`], [`GitHubError::Timeout`] and
    /// [`GitHubError::Protocol`] when the call itself fails.
    pub fn refresh(&self, session: &Session) -> Result<Session, GitHubError> {
        let Some(refresh) = session.refresh_token() else {
            return Err(GitHubError::NeedsSignIn);
        };
        // The refresh token is form data for github.com: the one place it leaves the process.
        let grant = self.token_request(&[
            ("client_id", CLIENT_ID),
            ("grant_type", GRANT_REFRESH),
            ("refresh_token", refresh.expose_secret()),
        ])?;
        match grant {
            Grant::Tokens(tokens) => Ok(session.renewed(tokens, SystemTime::now())),
            _ => Err(GitHubError::NeedsSignIn),
        }
    }
}

/// The grant for an answer that carries an `error` code.
fn classify(code: &str) -> Grant {
    match code {
        "authorization_pending" => Grant::Pending,
        "slow_down" => Grant::SlowDown,
        "expired_token" => Grant::Expired,
        "access_denied" => Grant::Denied,
        other => Grant::Rejected(short(other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{ACCESS, Canned, REFRESH, Server};

    #[test]
    fn each_documented_error_code_has_its_grant() {
        assert!(matches!(classify("authorization_pending"), Grant::Pending));
        assert!(matches!(classify("slow_down"), Grant::SlowDown));
        assert!(matches!(classify("expired_token"), Grant::Expired));
        assert!(matches!(classify("access_denied"), Grant::Denied));
        assert!(
            matches!(classify("incorrect_device_code"), Grant::Rejected(code) if code == "incorrect_device_code")
        );
    }

    #[test]
    fn an_issued_token_set_keeps_its_lifetimes() {
        let server = Server::start(vec![Canned::json(
            200,
            &format!(
                r#"{{"access_token":"{ACCESS}","refresh_token":"{REFRESH}","expires_in":28800,"refresh_token_expires_in":15811200}}"#
            ),
        )]).expect("a loopback server");
        let grant = Client::new(server.endpoints())
            .token_request(&[("client_id", "x")])
            .unwrap();
        let Grant::Tokens(tokens) = grant else {
            panic!("tokens expected, got {grant:?}");
        };
        assert_eq!(tokens.access.expose_secret(), ACCESS);
        assert_eq!(
            tokens.refresh.as_ref().map(|t| t.expose_secret()),
            Some(REFRESH)
        );
        assert_eq!(tokens.expires_in, Some(Duration::from_secs(28800)));
        assert_eq!(
            tokens.refresh_expires_in,
            Some(Duration::from_secs(15_811_200))
        );
    }

    #[test]
    fn an_error_code_in_the_answer_is_a_grant_not_a_failure() {
        let server = Server::start(vec![Canned::json(200, r#"{"error":"slow_down"}"#)])
            .expect("a loopback server");
        let grant = Client::new(server.endpoints())
            .token_request(&[("client_id", "x")])
            .unwrap();
        assert!(matches!(grant, Grant::SlowDown));
    }

    #[test]
    fn an_answer_with_neither_token_nor_error_is_a_protocol_error() {
        let server = Server::start(vec![Canned::json(200, "{}")]).expect("a loopback server");
        let error = Client::new(server.endpoints())
            .token_request(&[("client_id", "x")])
            .unwrap_err();
        assert!(matches!(error, GitHubError::Protocol { .. }), "{error:?}");
        assert!(!error.to_string().contains(ACCESS));
    }
}
