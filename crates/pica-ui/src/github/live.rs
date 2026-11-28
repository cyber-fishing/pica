//! The GitHub backend of the account UI. Sign-in and the repository calls go
//! through `pica-github`. The signed-in session is kept in its credential store
//! and in memory for the rest of the run, and nothing else keeps a token.

mod errors;
mod repository;
#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use pica_github::{Client, DeviceCode, Endpoints, GitHubError, Session, TokenStore, default_store};

use super::askpass::askpass_program;
use super::service::{AccountError, AccountInfo, AccountService, SignInCode};
use errors::{map_error, no_code, not_signed_in};

/// The GitHub account backend the application installs.
pub struct LiveGitHub {
    client: Client,
    store: Box<dyn TokenStore>,
    persistent: bool,
    askpass: Option<PathBuf>,
    session: Mutex<Option<Session>>,
    pending: Mutex<Option<DeviceCode>>,
}

impl LiveGitHub {
    /// The production backend: github.com, the platform's credential store
    /// (memory when it cannot be reached) and the `pica` helper beside this
    /// executable.
    #[must_use]
    pub fn production() -> Self {
        let (store, persistent) = default_store();
        Self::with_parts(
            Client::new(Endpoints::github()),
            store,
            persistent,
            askpass_program(),
        )
    }

    /// A backend over the given parts. A session already in `store` counts as
    /// signed in. Tests inject a memory store and a loopback client here.
    #[must_use]
    pub fn with_parts(
        client: Client,
        store: Box<dyn TokenStore>,
        persistent: bool,
        askpass: Option<PathBuf>,
    ) -> Self {
        // A store that cannot be read means nobody is signed in. The next
        // sign-in reports the failure if it persists.
        let session = store.load().ok().flatten();
        Self {
            client,
            store,
            persistent,
            askpass,
            session: Mutex::new(session),
            pending: Mutex::new(None),
        }
    }

    /// Runs `call` on a copy of the signed-in session, then keeps the session
    /// the call left behind, with any refreshed tokens. The copy keeps the lock
    /// free while the network calls run.
    fn with_session<T>(
        &self,
        call: impl FnOnce(&Client, &mut Session) -> Result<T, GitHubError>,
    ) -> Result<T, AccountError> {
        let mut session = lock(&self.session).clone().ok_or_else(not_signed_in)?;
        let outcome = call(&self.client, &mut session);
        // A store that refuses the refreshed session costs the next start a
        // refresh, not this result.
        self.store.save(&session).ok();
        *lock(&self.session) = Some(session);
        outcome.map_err(map_error)
    }
}

impl AccountService for LiveGitHub {
    fn current(&self) -> Option<AccountInfo> {
        lock(&self.session).as_ref().map(account_info)
    }

    fn start_sign_in(&self) -> Result<SignInCode, AccountError> {
        let code = self.client.start_device_flow().map_err(map_error)?;
        let shown = SignInCode {
            user_code: code.user_code.clone(),
            verification_uri: code.verification_uri.clone(),
            expires_in: code.expires_in,
        };
        *lock(&self.pending) = Some(code);
        Ok(shown)
    }

    fn finish_sign_in(&self, cancel: Arc<AtomicBool>) -> Result<AccountInfo, AccountError> {
        let code = lock(&self.pending).take().ok_or_else(no_code)?;
        let session = self
            .client
            .poll_device_flow(&code, &cancel)
            .map_err(map_error)?;
        // A session the store refuses is not kept at all: the user signs in again.
        self.store.save(&session).map_err(map_error)?;
        let info = account_info(&session);
        *lock(&self.session) = Some(session);
        Ok(info)
    }

    fn sign_out(&self) -> Result<(), AccountError> {
        self.store.clear().map_err(map_error)?;
        *lock(&self.session) = None;
        Ok(())
    }

    fn persistent(&self) -> bool {
        self.persistent
    }
}

/// The account a session belongs to, as the UI shows it.
fn account_info(session: &Session) -> AccountInfo {
    AccountInfo {
        login: session.user.login.clone(),
        name: session.user.name.clone(),
    }
}

/// Locks `mutex`, reading through a poisoned lock: the values stored here stay
/// valid even when a thread panicked while holding the lock.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
