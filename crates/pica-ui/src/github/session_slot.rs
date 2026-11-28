//! The one signed-in session the account backend holds, and the rules for using
//! it.
//!
//! A call that needs the session runs on a copy of it, and the copy is written
//! back only if no sign-in or sign-out happened while the call was running.
//! Calls take turns: a refresh spends a single-use refresh token, so two calls
//! must never refresh at once, and a call that waits for its turn reads the
//! session the call before it left behind.
//!
//! The credential store is opened on first use, never when the slot is built:
//! opening it probes the platform's store, which can prompt or block, and that
//! must not happen while the window is being built.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use pica_github::{Client, GitHubError, Session, TokenStore};

use super::lock_or_recover;

/// Opens the credential store: the store, and whether it keeps a session across
/// runs. It runs once, on the first background use of the store.
pub(super) type StoreOpener = Box<dyn Fn() -> (Arc<dyn TokenStore>, bool) + Send + Sync>;

/// Why a call that needs the session did not run to an answer.
#[derive(Debug)]
pub(super) enum SessionError {
    /// Nobody is signed in.
    SignedOut,
    /// The call ran and GitHub failed it.
    Api(GitHubError),
}

/// The session in memory, and the number of the last sign-in or sign-out.
#[derive(Default)]
struct Held {
    session: Option<Session>,
    /// Bumped by every sign-in and sign-out. A call that began under an older
    /// number never writes its session back.
    generation: u64,
}

/// The store once it is open, and whether it keeps the session across runs.
struct Opened {
    store: Arc<dyn TokenStore>,
    persistent: bool,
}

/// The backend's session, and the store that keeps it between runs.
pub(super) struct SessionSlot {
    held: Mutex<Held>,
    /// Held from the start of each call that uses the session to its write-back.
    turn: Mutex<()>,
    open: StoreOpener,
    opened: OnceLock<Opened>,
    persist_warning: AtomicBool,
}

impl SessionSlot {
    /// A slot whose store `open` opens on first use. Building it reads nothing.
    pub(super) fn deferred(open: StoreOpener) -> Self {
        Self {
            held: Mutex::new(Held::default()),
            turn: Mutex::new(()),
            open,
            opened: OnceLock::new(),
            persist_warning: AtomicBool::new(false),
        }
    }

    /// Opens the store now, for a slot whose store is known in advance.
    pub(super) fn open_now(&self) {
        self.store();
    }

    /// Whether the store keeps the session across runs. It reads no store, so it
    /// is `false` until the store has been opened.
    pub(super) fn persistent(&self) -> bool {
        self.opened.get().is_some_and(|opened| opened.persistent)
    }

    /// The signed-in session, read from memory only.
    pub(super) fn current(&self) -> Option<Session> {
        lock_or_recover(&self.held).session.clone()
    }

    /// Runs `call` with the session and keeps the session the call leaves
    /// behind. A call that GitHub answers with `NeedsSignIn` drops the session
    /// instead, and the error says so.
    pub(super) fn with_session<T>(
        &self,
        client: &Client,
        call: impl FnOnce(&Client, &mut Session) -> Result<T, GitHubError>,
    ) -> Result<T, SessionError> {
        let _turn = lock_or_recover(&self.turn);
        let (mut session, generation) = self.snapshot().ok_or(SessionError::SignedOut)?;
        let outcome = call(client, &mut session);
        match outcome {
            Err(GitHubError::NeedsSignIn) => {
                self.forget(generation);
                Err(SessionError::Api(GitHubError::NeedsSignIn))
            }
            other => {
                self.keep(session, generation);
                other.map_err(SessionError::Api)
            }
        }
    }

    /// Reads the saved session into memory, unless memory already holds one. The
    /// store is read without the lock, so the window's thread never waits on it.
    pub(super) fn restore(&self) -> Result<Option<Session>, GitHubError> {
        if let Some(session) = self.current() {
            return Ok(Some(session));
        }
        let generation = lock_or_recover(&self.held).generation;
        let saved = self.store().store.load()?;
        let mut held = lock_or_recover(&self.held);
        if held.session.is_none() && held.generation == generation {
            held.session = saved;
        }
        Ok(held.session.clone())
    }

    /// Replaces the session after a sign-in. A store that refuses it keeps
    /// nothing, so the user signs in again.
    pub(super) fn sign_in(&self, session: Session) -> Result<(), GitHubError> {
        let store = self.store();
        let mut held = lock_or_recover(&self.held);
        store.store.save(&session)?;
        held.session = Some(session);
        held.generation += 1;
        Ok(())
    }

    /// Forgets the session. A store that refuses to clear keeps it.
    pub(super) fn sign_out(&self) -> Result<(), GitHubError> {
        let store = self.store();
        let mut held = lock_or_recover(&self.held);
        store.store.clear()?;
        held.session = None;
        held.generation += 1;
        Ok(())
    }

    /// Whether a refreshed session could not be saved. Reading it clears it.
    pub(super) fn take_persist_warning(&self) -> bool {
        self.persist_warning.swap(false, Ordering::SeqCst)
    }

    /// The store, opened on the first call.
    fn store(&self) -> &Opened {
        self.opened.get_or_init(|| {
            let (store, persistent) = (self.open)();
            Opened { store, persistent }
        })
    }

    /// The session and the generation it belongs to, read together.
    fn snapshot(&self) -> Option<(Session, u64)> {
        let held = lock_or_recover(&self.held);
        held.session
            .clone()
            .map(|session| (session, held.generation))
    }

    /// Writes back the session a call left, unless a sign-in or sign-out came
    /// since the call began. A store that refuses it keeps it in memory for this
    /// run and raises the warning.
    fn keep(&self, session: Session, generation: u64) {
        let store = self.store();
        let mut held = lock_or_recover(&self.held);
        if held.generation != generation {
            return;
        }
        if store.store.save(&session).is_err() {
            self.persist_warning.store(true, Ordering::SeqCst);
        }
        held.session = Some(session);
    }

    /// Drops the session a call found expired, unless a sign-in or sign-out came
    /// since the call began.
    fn forget(&self, generation: u64) {
        let store = self.store();
        let mut held = lock_or_recover(&self.held);
        if held.generation != generation {
            return;
        }
        held.session = None;
        held.generation += 1;
        store.store.clear().ok();
    }
}
