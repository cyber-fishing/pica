//! Calls made with a session. The access token is refreshed before it expires,
//! and a token GitHub rejects is refreshed once and the call retried once.

use std::time::SystemTime;

use secrecy::SecretString;

use crate::client::Client;
use crate::error::GitHubError;
use crate::session::Session;

impl Client {
    /// Runs `call` with the session's access token and keeps the session current.
    pub(crate) fn with_session<T>(
        &self,
        session: &mut Session,
        call: impl Fn(&Client, &SecretString) -> Result<T, GitHubError>,
    ) -> Result<T, GitHubError> {
        if session.needs_refresh(SystemTime::now()) {
            *session = self.refresh(session)?;
        }
        match call(self, session.access_token()) {
            Err(GitHubError::NeedsSignIn) => {
                *session = self.refresh(session)?;
                call(self, session.access_token())
            }
            other => other,
        }
    }
}
