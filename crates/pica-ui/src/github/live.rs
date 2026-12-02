//! The GitHub backend of the account UI. Sign-in and the repository calls go
//! through `pica-github`. The signed-in session lives in one [`SessionSlot`],
//! which keeps it in the credential store and in memory for the rest of the run,
//! and nothing else keeps a token. Building the backend reads no store.

mod errors;
mod repository;
#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;

use pica_github::{Client, DeviceCode, Endpoints, GitHubError, Session, TokenStore, default_store};

use super::askpass::askpass_program;
use super::lock_or_recover;
use super::service::{AccountError, AccountInfo, AccountService, SavedSignIn, SignInCode};
use super::session_slot::{SessionSlot, StoreOpener};
use errors::{map_error, no_code, session_failed};

/// The GitHub account backend the application installs.
pub struct LiveGitHub {
    client: Client,
    slot: SessionSlot,
    askpass: Option<PathBuf>,
    pending: Mutex<Option<DeviceCode>>,
}

impl LiveGitHub {
    /// The production backend: github.com, the platform's credential store
    /// (memory when it cannot be reached) and the `pica` helper beside this
    /// executable. Building it reads nothing; the store is probed on first use,
    /// on the background executor.
    #[must_use]
    pub fn production() -> Self {
        Self::with_opener(
            Client::new(Endpoints::github()),
            Box::new(production_store),
            askpass_program(),
        )
    }

    /// A backend whose credential store `open` opens on first use. Building it
    /// reads nothing: [`AccountService::restore`] reads the saved sign-in.
    #[must_use]
    pub fn with_opener(client: Client, open: StoreOpener, askpass: Option<PathBuf>) -> Self {
        Self {
            client,
            slot: SessionSlot::deferred(open),
            askpass,
            pending: Mutex::new(None),
        }
    }

    /// A backend over the given parts, with `store` open already. Tests inject a
    /// memory store and a loopback client here.
    #[must_use]
    pub fn with_parts(
        client: Client,
        store: Box<dyn TokenStore>,
        persistent: bool,
        askpass: Option<PathBuf>,
    ) -> Self {
        let store: Arc<dyn TokenStore> = Arc::from(store);
        let open: StoreOpener = Box::new(move || (Arc::clone(&store), persistent));
        let backend = Self::with_opener(client, open, askpass);
        backend.slot.open_now();
        backend
    }

    /// Runs `call` with the signed-in session; see [`SessionSlot::with_session`].
    fn with_session<T>(
        &self,
        call: impl FnOnce(&Client, &mut Session) -> Result<T, GitHubError>,
    ) -> Result<T, AccountError> {
        self.slot
            .with_session(&self.client, call)
            .map_err(session_failed)
    }
}

impl AccountService for LiveGitHub {
    fn current(&self) -> Option<AccountInfo> {
        self.slot.current().as_ref().map(account_info)
    }

    fn restore(&self) -> Result<Option<AccountInfo>, AccountError> {
        self.slot
            .restore(|store| store.load())
            .map(|session| session.as_ref().map(account_info))
            .map_err(map_error)
    }

    fn restore_on_startup(&self) -> Result<Option<AccountInfo>, AccountError> {
        self.slot
            .restore(|store| store.load_on_startup())
            .map(|session| session.as_ref().map(account_info))
            .map_err(map_error)
    }

    fn start_sign_in(&self) -> Result<SignInCode, AccountError> {
        let code = self.client.start_device_flow().map_err(map_error)?;
        let shown = SignInCode {
            user_code: code.user_code.clone(),
            verification_uri: code.verification_uri.clone(),
            expires_in: code.expires_in,
        };
        *lock_or_recover(&self.pending) = Some(code);
        Ok(shown)
    }

    fn finish_sign_in(&self, cancel: Arc<AtomicBool>) -> Result<SavedSignIn, AccountError> {
        let code = lock_or_recover(&self.pending).take().ok_or_else(no_code)?;
        let session = self
            .client
            .poll_device_flow(&code, &cancel)
            .map_err(map_error)?;
        let info = account_info(&session);
        // The slot checks the cancel flag before it saves: a cancel that landed
        // while GitHub's last answer was on its way means nothing is kept.
        let generation = self.slot.sign_in(session, &cancel).map_err(map_error)?;
        Ok(SavedSignIn { info, generation })
    }

    fn undo_sign_in(&self, saved: &SavedSignIn) -> Result<(), AccountError> {
        self.slot.undo_sign_in(saved.generation).map_err(map_error)
    }

    fn sign_out(&self) -> Result<(), AccountError> {
        self.slot.sign_out().map_err(map_error)
    }

    fn persistent(&self) -> Option<bool> {
        self.slot.persistent()
    }

    fn take_persist_warning(&self) -> bool {
        self.slot.take_persist_warning()
    }
}

/// The platform's credential store, as the production backend opens it.
fn production_store() -> (Arc<dyn TokenStore>, bool) {
    let (store, persistent) = default_store();
    (Arc::from(store), persistent)
}

/// The account a session belongs to, as the UI shows it.
fn account_info(session: &Session) -> AccountInfo {
    AccountInfo {
        login: session.user.login.clone(),
        name: session.user.name.clone(),
    }
}
