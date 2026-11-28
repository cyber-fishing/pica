//! The signed-in account: `GET /user`.

use secrecy::SecretString;
use serde::Deserialize;

use crate::client::Client;
use crate::error::GitHubError;
use crate::session::Session;

/// The GitHub account a session belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct User {
    /// The numeric account id. The stored session is keyed by it.
    pub id: u64,
    /// The login name, such as `octocat`.
    pub login: String,
    /// The display name, when the account has one.
    pub name: Option<String>,
}

/// The `GET /user` answer.
#[derive(Deserialize)]
struct UserBody {
    id: u64,
    login: String,
    name: Option<String>,
}

impl Client {
    /// Reads the signed-in account and records it in `session.user`.
    ///
    /// # Errors
    ///
    /// [`GitHubError::NeedsSignIn`] when GitHub refuses the tokens even after one
    /// refresh, and the errors of [`Client::refresh`] and of the REST call.
    pub fn user(&self, session: &mut Session) -> Result<User, GitHubError> {
        let user = self.with_session(session, |client, token| client.fetch_user(token))?;
        session.user = user.clone();
        Ok(user)
    }

    /// `GET /user` with `token`.
    pub(crate) fn fetch_user(&self, token: &SecretString) -> Result<User, GitHubError> {
        let reply = self.api_get("/user", token)?;
        if !reply.is_success() {
            return Err(reply.failure());
        }
        let body: UserBody = reply.json()?;
        Ok(User {
            id: body.id,
            login: body.login,
            name: body.name.filter(|name| !name.trim().is_empty()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::TokenSet;
    use crate::testing::{ACCESS, Canned, REFRESH, Server};
    use secrecy::ExposeSecret;
    use std::time::{Duration, SystemTime};

    const USER: &str = r#"{"id":42,"login":"octo-cat","name":"Octo 猫 🙂"}"#;

    fn session(access_expires_in: Option<u64>) -> Session {
        Session::new(
            User {
                id: 42,
                login: "octo-cat".to_owned(),
                name: None,
            },
            TokenSet {
                access: SecretString::from("gho_canary_old".to_owned()),
                refresh: Some(SecretString::from(REFRESH.to_owned())),
                expires_in: access_expires_in.map(Duration::from_secs),
                refresh_expires_in: Some(Duration::from_secs(15_811_200)),
            },
            SystemTime::now(),
        )
    }

    fn refreshed() -> Canned {
        Canned::json(
            200,
            &format!(
                r#"{{"access_token":"{ACCESS}","refresh_token":"ghr_canary_next","expires_in":28800}}"#
            ),
        )
    }

    #[test]
    fn the_account_is_read_and_recorded_in_the_session() {
        let server = Server::start(vec![Canned::json(200, USER)]).expect("a loopback server");
        let mut session = session(None);
        let user = Client::new(server.endpoints()).user(&mut session).unwrap();
        assert_eq!(user.login, "octo-cat");
        assert_eq!(user.name.as_deref(), Some("Octo 猫 🙂"));
        assert_eq!(session.user, user);
    }

    #[test]
    fn a_blank_display_name_is_no_name() {
        let server = Server::start(vec![Canned::json(
            200,
            r#"{"id":1,"login":"a","name":"  "}"#,
        )])
        .expect("a loopback server");
        let user = Client::new(server.endpoints())
            .user(&mut session(None))
            .unwrap();
        assert_eq!(user.name, None);
    }

    #[test]
    fn an_answer_without_an_id_is_a_protocol_error() {
        let server =
            Server::start(vec![Canned::json(200, r#"{"login":"a"}"#)]).expect("a loopback server");
        let error = Client::new(server.endpoints())
            .user(&mut session(None))
            .unwrap_err();
        assert!(matches!(error, GitHubError::Protocol { .. }), "{error:?}");
    }

    #[test]
    fn a_rejected_token_is_refreshed_once_and_the_call_retried() {
        let server = Server::start(vec![
            Canned::json(401, r#"{"message":"Bad credentials"}"#),
            refreshed(),
            Canned::json(200, USER),
        ])
        .expect("a loopback server");
        let mut session = session(None);
        Client::new(server.endpoints()).user(&mut session).unwrap();
        let seen = server.seen();
        assert_eq!(
            seen[0].header("authorization"),
            Some("Bearer gho_canary_old")
        );
        assert!(
            seen[1].body.contains("grant_type=refresh_token"),
            "{}",
            seen[1].body
        );
        assert_eq!(
            seen[2].header("authorization"),
            Some(format!("Bearer {ACCESS}").as_str())
        );
        assert_eq!(session.access_token().expose_secret(), ACCESS);
    }

    #[test]
    fn a_token_still_rejected_after_refresh_needs_a_new_sign_in() {
        let server = Server::start(vec![
            Canned::json(401, "{}"),
            refreshed(),
            Canned::json(401, "{}"),
        ])
        .expect("a loopback server");
        let error = Client::new(server.endpoints())
            .user(&mut session(None))
            .unwrap_err();
        assert!(matches!(error, GitHubError::NeedsSignIn), "{error:?}");
        assert_eq!(server.seen().len(), 3, "exactly one retry");
    }

    #[test]
    fn a_refresh_github_refuses_needs_a_new_sign_in() {
        let server = Server::start(vec![
            Canned::json(401, "{}"),
            Canned::json(200, r#"{"error":"bad_refresh_token"}"#),
        ])
        .expect("a loopback server");
        let error = Client::new(server.endpoints())
            .user(&mut session(None))
            .unwrap_err();
        assert!(matches!(error, GitHubError::NeedsSignIn), "{error:?}");
        assert_eq!(server.seen().len(), 2);
    }

    #[test]
    fn a_token_near_expiry_is_refreshed_before_the_call() {
        let server =
            Server::start(vec![refreshed(), Canned::json(200, USER)]).expect("a loopback server");
        let mut session = session(Some(60));
        Client::new(server.endpoints()).user(&mut session).unwrap();
        let seen = server.seen();
        assert_eq!(seen[0].path, "/login/oauth/access_token");
        assert_eq!(
            seen[1].header("authorization"),
            Some(format!("Bearer {ACCESS}").as_str())
        );
    }

    #[test]
    fn a_session_without_a_refresh_token_needs_a_new_sign_in_on_rejection() {
        let server = Server::start(vec![Canned::json(401, "{}")]).expect("a loopback server");
        let mut without_refresh = Session::new(
            User {
                id: 42,
                login: "octo-cat".to_owned(),
                name: None,
            },
            TokenSet {
                access: SecretString::from("gho_canary_old".to_owned()),
                refresh: None,
                expires_in: None,
                refresh_expires_in: None,
            },
            SystemTime::now(),
        );
        let error = Client::new(server.endpoints())
            .user(&mut without_refresh)
            .unwrap_err();
        assert!(matches!(error, GitHubError::NeedsSignIn), "{error:?}");
        assert_eq!(server.seen().len(), 1, "no refresh without a refresh token");
    }
}
