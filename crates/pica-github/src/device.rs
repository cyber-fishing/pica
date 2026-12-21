//! The device-flow sign-in: a code the user types on GitHub, then polling until
//! GitHub issues the tokens. The calls block, so the UI runs them on a
//! background executor.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;

use crate::client::Client;
use crate::endpoints::is_github_page;
use crate::error::{GitHubError, protocol};
use crate::oauth::{GRANT_DEVICE, Grant};
use crate::pause::{Pause, Sleep};
use crate::session::{Session, TokenSet};
use crate::{CLIENT_ID, SCOPES};

/// How much longer to wait between polls once GitHub answers `slow_down`.
const SLOW_DOWN_STEP: Duration = Duration::from_secs(5);
/// How many polls in a row may fail to reach GitHub before the flow gives up. A
/// failed poll waits like a pending one, so a brief outage costs nothing else.
const MAX_TRANSIENT_FAILURES: u32 = 5;

/// What the user must do on GitHub to authorise Pica.
#[derive(Clone, Debug)]
pub struct DeviceCode {
    /// The code to type on the GitHub page, such as `WDJB-MJHT`.
    pub user_code: String,
    /// The page to open. Always an `https://github.com/` address.
    pub verification_uri: String,
    /// How long the code stays valid.
    pub expires_in: Duration,
    /// The shortest wait between two polls.
    pub interval: Duration,
    /// The secret half of the flow. It is sent only to github.com, while polling.
    device_code: SecretString,
}

/// The device-code answer.
#[derive(Deserialize)]
struct DeviceCodeBody {
    device_code: String,
    user_code: String,
    verification_uri: String,
    expires_in: u64,
    interval: u64,
}

impl Client {
    /// Asks GitHub for a device code and a user code.
    ///
    /// # Errors
    ///
    /// [`GitHubError::Network`] and the other transport errors, and
    /// [`GitHubError::Protocol`] for an answer that lacks the expected fields
    /// or names a page that is not on github.com.
    pub fn start_device_flow(&self) -> Result<DeviceCode, GitHubError> {
        let reply = self.web_post_form(
            "/login/device/code",
            &[("client_id", CLIENT_ID), ("scope", SCOPES)],
        )?;
        if !reply.is_success() {
            return Err(reply.failure());
        }
        let body: DeviceCodeBody = reply.json()?;
        if !is_github_page(&body.verification_uri) {
            return Err(protocol("the sign-in page is not on github.com"));
        }
        Ok(DeviceCode {
            user_code: body.user_code,
            verification_uri: body.verification_uri,
            // Bound server-supplied timers so Duration/Instant arithmetic can never overflow.
            expires_in: Duration::from_secs(body.expires_in.min(24 * 3600)),
            // Never poll in a tight loop, whatever GitHub says.
            interval: Duration::from_secs(body.interval.clamp(1, 300)),
            device_code: SecretString::from(body.device_code),
        })
    }

    /// Polls GitHub until the user authorises, refuses or the code expires, then
    /// returns the session. A poll that cannot reach GitHub waits and is retried,
    /// up to five failures in a row. It blocks; `cancel` is checked at least every
    /// 100 ms.
    ///
    /// # Errors
    ///
    /// [`GitHubError::Cancelled`], [`GitHubError::CodeExpired`],
    /// [`GitHubError::AccessDenied`], [`GitHubError::Network`] and
    /// [`GitHubError::Timeout`] after the last retry, and the protocol errors of
    /// the token and user calls.
    pub fn poll_device_flow(
        &self,
        code: &DeviceCode,
        cancel: &AtomicBool,
    ) -> Result<Session, GitHubError> {
        self.poll_with(code, cancel, &mut Sleep)
    }

    /// The polling loop with its wait injected, so that tests never sleep.
    pub(crate) fn poll_with(
        &self,
        code: &DeviceCode,
        cancel: &AtomicBool,
        pause: &mut dyn Pause,
    ) -> Result<Session, GitHubError> {
        let mut interval = code.interval;
        let mut waited = Duration::ZERO;
        let mut transient_failures = 0;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(GitHubError::Cancelled);
            }
            if waited >= code.expires_in {
                return Err(GitHubError::CodeExpired);
            }
            // The device code is form data for github.com: the one place it leaves the process.
            let polled = self.token_request(&[
                ("client_id", CLIENT_ID),
                ("device_code", code.device_code.expose_secret()),
                ("grant_type", GRANT_DEVICE),
            ]);
            let grant = match polled {
                Ok(grant) => {
                    transient_failures = 0;
                    grant
                }
                Err(error @ (GitHubError::Network | GitHubError::Timeout)) => {
                    transient_failures += 1;
                    if transient_failures > MAX_TRANSIENT_FAILURES {
                        return Err(error);
                    }
                    Grant::Pending
                }
                Err(error) => return Err(error),
            };
            match grant {
                Grant::Tokens(tokens) => return self.session_for(tokens),
                Grant::Pending => {}
                Grant::SlowDown => {
                    interval = interval
                        .saturating_add(SLOW_DOWN_STEP)
                        .min(Duration::from_secs(300));
                }
                Grant::Expired => return Err(GitHubError::CodeExpired),
                Grant::Denied => return Err(GitHubError::AccessDenied),
                Grant::Rejected(reason) => {
                    return Err(protocol(format!("GitHub refused the sign-in ({reason})")));
                }
            }
            if !pause.wait(interval, cancel) {
                return Err(GitHubError::Cancelled);
            }
            waited = waited.saturating_add(interval);
        }
    }

    /// The session of the account that owns `tokens`.
    fn session_for(&self, tokens: TokenSet) -> Result<Session, GitHubError> {
        let user = self.fetch_user(&tokens.access)?;
        Ok(Session::new(user, tokens, SystemTime::now()))
    }
}

#[cfg(test)]
mod tests;
