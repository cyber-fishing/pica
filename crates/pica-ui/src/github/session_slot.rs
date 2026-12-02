//! The one signed-in session the account backend holds, and the rules for using
//! it.
//!
//! A call that needs the session runs on a copy of it, and the copy is written
//! back only if no sign-in or sign-out happened while the call was running.
//! Calls take turns: a refresh spends a single-use refresh token, so two calls
//! must never refresh at once, and a call that waits for its turn reads the
//! session the call before it left behind.
//!
//! Two locks keep memory and the store apart. `held` guards the session in
//! memory and its generation, and is never held across store I/O, so reading the
//! session never waits on the keychain. `writes` is held for every change to the
//! store, together with the generation check that decides the change, so the
//! store always ends with the write that memory ends with.
//!
//! The credential store is opened on first use, never when the slot is built:
//! opening it probes the platform's store, which can block, and that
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
    /// The session in memory and its generation. Locked only to read or replace
    /// them, never across store I/O.
    held: Mutex<Held>,
    /// Locked around each store write and the generation check that decides it,
    /// so writes happen one at a time, in the order of the generations they make.
    writes: Mutex<()>,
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
            writes: Mutex::new(()),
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

    /// Whether the store keeps the session across runs. It is `None` until the
    /// store has been opened. It reads nothing, so it never waits.
    pub(super) fn persistent(&self) -> Option<bool> {
        self.opened.get().map(|opened| opened.persistent)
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
    /// store is read without any lock held, so neither the window's thread nor a
    /// write waits on it.
    pub(super) fn restore(
        &self,
        load: impl FnOnce(&dyn TokenStore) -> Result<Option<Session>, GitHubError>,
    ) -> Result<Option<Session>, GitHubError> {
        if let Some(session) = self.current() {
            return Ok(Some(session));
        }
        let generation = self.generation();
        let saved = load(self.store().store.as_ref())?;
        let mut held = lock_or_recover(&self.held);
        if held.session.is_none() && held.generation == generation {
            held.session = saved;
        }
        Ok(held.session.clone())
    }

    /// Saves a sign-in and makes it the session in memory, and returns its
    /// generation. The cancel flag is checked under the write lock, so a sign-in
    /// that was cancelled before the write is not saved. A store that refuses
    /// the session keeps nothing, so the user signs in again.
    pub(super) fn sign_in(
        &self,
        session: Session,
        cancel: &AtomicBool,
    ) -> Result<u64, GitHubError> {
        let store = self.store();
        let _writes = lock_or_recover(&self.writes);
        if cancel.load(Ordering::SeqCst) {
            return Err(GitHubError::Cancelled);
        }
        store.store.save(&session)?;
        Ok(self.commit(Some(session)))
    }

    /// Forgets the session. A store that refuses to clear keeps it.
    pub(super) fn sign_out(&self) -> Result<(), GitHubError> {
        let store = self.store();
        let _writes = lock_or_recover(&self.writes);
        store.store.clear()?;
        self.commit(None);
        Ok(())
    }

    /// Takes back the sign-in numbered `generation`, unless a newer sign-in or a
    /// sign-out has replaced it, so that a late undo never removes a sign-in made
    /// after it. A store that refuses to clear keeps the session.
    pub(super) fn undo_sign_in(&self, generation: u64) -> Result<(), GitHubError> {
        let store = self.store();
        let _writes = lock_or_recover(&self.writes);
        if self.generation() != generation {
            return Ok(());
        }
        store.store.clear()?;
        self.commit(None);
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

    /// The generation of the session in memory.
    fn generation(&self) -> u64 {
        lock_or_recover(&self.held).generation
    }

    /// Replaces the session in memory and numbers the change, which returns the
    /// new generation. Called with the write lock held, after the store has been
    /// written, so the store and memory change together.
    fn commit(&self, session: Option<Session>) -> u64 {
        let mut held = lock_or_recover(&self.held);
        held.session = session;
        held.generation += 1;
        held.generation
    }

    /// Writes back the session a call left, unless a sign-in or sign-out came
    /// since the call began. A store that refuses it keeps it in memory for this
    /// run and raises the warning.
    fn keep(&self, session: Session, generation: u64) {
        let store = self.store();
        let _writes = lock_or_recover(&self.writes);
        if self.generation() != generation {
            return;
        }
        if store.store.save(&session).is_err() {
            self.persist_warning.store(true, Ordering::SeqCst);
        }
        lock_or_recover(&self.held).session = Some(session);
    }

    /// Drops the session a call found expired, unless a sign-in or sign-out came
    /// since the call began. The session is expired at GitHub, so memory forgets
    /// it even when the store refuses to clear.
    fn forget(&self, generation: u64) {
        let store = self.store();
        let _writes = lock_or_recover(&self.writes);
        if self.generation() != generation {
            return;
        }
        store.store.clear().ok();
        self.commit(None);
    }
}
