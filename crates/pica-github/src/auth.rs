//! Calls made with a session. The access token is refreshed before it expires,
//! and a token GitHub rejects is refreshed once and the call retried once.

use std::time::SystemTime;

use secrecy::SecretString;

use crate::client::Client;
use crate::error::GitHubError;
use crate::session::Session;

impl Client {
    /// Refreshes the session's access token when it expires within the refresh
    /// margin, and leaves it alone otherwise. Blocks while it refreshes.
    ///
    /// # Errors
    ///
    /// [`GitHubError::NeedsSignIn`] when GitHub refuses the refresh, and the
    /// transport errors of [`Client::refresh`].
    pub fn ensure_fresh(&self, session: &mut Session) -> Result<(), GitHubError> {
        if session.needs_refresh(SystemTime::now()) {
            *session = self.refresh(session)?;
        }
        Ok(())
    }

    /// Runs `call` with the session's access token and keeps the session current.
    pub(crate) fn with_session<T>(
        &self,
        session: &mut Session,
        call: impl Fn(&Client, &SecretString) -> Result<T, GitHubError>,
    ) -> Result<T, GitHubError> {
        self.ensure_fresh(session)?;
        match call(self, session.access_token()) {
            Err(GitHubError::NeedsSignIn) => {
                *session = self.refresh(session)?;
                call(self, session.access_token())
            }
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use secrecy::ExposeSecret;

    use super::*;
    use crate::session::TokenSet;
    use crate::testing::{ACCESS, Canned, REFRESH, Server};
    use crate::user::User;

    /// A session whose access token lasts `access_expires_in` seconds.
    fn session(access_expires_in: u64) -> Session {
        Session::new(
            User {
                id: 1,
                login: "octo-cat".to_owned(),
                name: None,
            },
            TokenSet {
                access: SecretString::from("gho_canary_old".to_owned()),
                refresh: Some(SecretString::from(REFRESH.to_owned())),
                expires_in: Some(Duration::from_secs(access_expires_in)),
                refresh_expires_in: Some(Duration::from_secs(15_811_200)),
            },
            SystemTime::now(),
        )
    }

    #[test]
    fn a_token_far_from_expiry_is_left_alone() {
        let server = Server::start(Vec::new()).expect("a loopback server");
        let mut session = session(28_800);
        Client::new(server.endpoints())
            .ensure_fresh(&mut session)
            .expect("fresh");
        assert!(server.seen().is_empty(), "no request was sent");
        assert_eq!(session.access_token().expose_secret(), "gho_canary_old");
    }

    #[test]
    fn a_token_due_for_refresh_is_renewed_with_one_request() {
        let server = Server::start(vec![Canned::json(
            200,
            &format!(
                r#"{{"access_token":"{ACCESS}","refresh_token":"ghr_canary_next","expires_in":28800}}"#
            ),
        )])
        .expect("a loopback server");
        let mut session = session(60);
        Client::new(server.endpoints())
            .ensure_fresh(&mut session)
            .expect("refreshed");
        assert_eq!(server.seen().len(), 1);
        assert_eq!(session.access_token().expose_secret(), ACCESS);
    }

    #[test]
    fn a_refused_refresh_needs_a_new_sign_in() {
        let server = Server::start(vec![Canned::json(400, r#"{"error":"bad_refresh_token"}"#)])
            .expect("a loopback server");
        let error = Client::new(server.endpoints())
            .ensure_fresh(&mut session(60))
            .unwrap_err();
        assert!(matches!(error, GitHubError::NeedsSignIn), "{error:?}");
    }
}
