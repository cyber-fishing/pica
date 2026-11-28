//! A scripted [`AccountService`] and [`RepositoryService`] for tests. Outcomes
//! are queued before the calls are made, and every call is counted or logged.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use pica_git::HttpsAuth;
use secrecy::SecretString;

use super::{
    AccountError, AccountInfo, AccountService, CreatedRepository, DocsRepository, NewRepository,
    RepositoryService, SavedSignIn, SignInCode,
};

/// The token the fake's git credentials carry. Tests check it never shows.
const FAKE_TOKEN: &str = "gho_fake_token_for_tests";

/// Outcomes waiting to be consumed, one per call.
type Queue<T> = Mutex<VecDeque<Result<T, AccountError>>>;

/// A test double for the account backend. A call with no outcome queued fails
/// with [`AccountError::Other`], so a test that forgets to script one fails
/// loudly rather than passing by accident.
#[derive(Default)]
pub struct FakeAccountService {
    current: Option<AccountInfo>,
    /// Whether the store keeps a sign-in: `None` until the store is open.
    persistence: Mutex<Option<bool>>,
    starts: Queue<SignInCode>,
    finishes: Queue<AccountInfo>,
    sign_outs: Queue<()>,
    restores: Queue<Option<AccountInfo>>,
    restore_calls: AtomicUsize,
    persist_warning: AtomicBool,
    start_calls: AtomicUsize,
    finish_calls: AtomicUsize,
    sign_out_calls: AtomicUsize,
    undo_calls: AtomicUsize,
    last_cancel: Mutex<Option<Arc<AtomicBool>>>,
    askpass: Option<PathBuf>,
    creates: Queue<CreatedRepository>,
    finds: Queue<DocsRepository>,
    docs_creates: Queue<CreatedRepository>,
    pages_states: Queue<Option<String>>,
    pages: Queue<String>,
    create_requests: Mutex<Vec<NewRepository>>,
}

impl FakeAccountService {
    /// A backend with nobody signed in, whose sign-in survives restarts.
    #[must_use]
    pub fn new() -> Self {
        Self {
            persistence: Mutex::new(Some(true)),
            ..Self::default()
        }
    }

    /// Starts the fake signed in as `info`.
    #[must_use]
    pub fn signed_in_as(mut self, info: AccountInfo) -> Self {
        self.current = Some(info);
        self
    }

    /// Reports the credential store as memory only, so the UI says the sign-in
    /// ends with the app.
    #[must_use]
    pub fn memory_only(mut self) -> Self {
        self.persistence = Mutex::new(Some(false));
        self
    }

    /// Starts the fake's credential store unopened, so that it cannot yet say
    /// whether the sign-in survives a restart. [`FakeAccountService::open_store`]
    /// opens it.
    #[must_use]
    pub fn unopened_store(mut self) -> Self {
        self.persistence = Mutex::new(None);
        self
    }

    /// Opens the fake's store, which then keeps the sign-in or not.
    pub fn open_store(&self, persistent: bool) {
        *super::lock_or_recover(&self.persistence) = Some(persistent);
    }

    /// Names the askpass helper, so that `git_auth` hands credentials out while
    /// an account is signed in.
    #[must_use]
    pub fn with_askpass(mut self, askpass: PathBuf) -> Self {
        self.askpass = Some(askpass);
        self
    }

    /// Queues the outcome of the next `start_sign_in`.
    pub fn queue_start(&self, outcome: Result<SignInCode, AccountError>) {
        super::lock_or_recover(&self.starts).push_back(outcome);
    }

    /// Queues the outcome of the next `finish_sign_in`.
    pub fn queue_finish(&self, outcome: Result<AccountInfo, AccountError>) {
        super::lock_or_recover(&self.finishes).push_back(outcome);
    }

    /// Queues the outcome of the next `sign_out`.
    pub fn queue_sign_out(&self, outcome: Result<(), AccountError>) {
        super::lock_or_recover(&self.sign_outs).push_back(outcome);
    }

    /// Queues the outcome of the next `restore`. Without one, `restore` answers
    /// the account the fake was started with.
    pub fn queue_restore(&self, outcome: Result<Option<AccountInfo>, AccountError>) {
        super::lock_or_recover(&self.restores).push_back(outcome);
    }

    /// Makes the next [`AccountService::take_persist_warning`] report a sign-in
    /// that the store refused to keep.
    pub fn refuse_to_keep_the_sign_in(&self) {
        self.persist_warning.store(true, Ordering::SeqCst);
    }

    /// How many times `restore` was called.
    #[must_use]
    pub fn restore_calls(&self) -> usize {
        self.restore_calls.load(Ordering::SeqCst)
    }

    /// Queues the outcome of the next `create_repository`.
    pub fn queue_create(&self, outcome: Result<CreatedRepository, AccountError>) {
        super::lock_or_recover(&self.creates).push_back(outcome);
    }

    /// Queues the outcome of the next `find_docs_repository`.
    pub fn queue_find_docs(&self, outcome: Result<DocsRepository, AccountError>) {
        super::lock_or_recover(&self.finds).push_back(outcome);
    }

    /// Queues the outcome of the next `create_docs_repository`.
    pub fn queue_create_docs(&self, outcome: Result<CreatedRepository, AccountError>) {
        super::lock_or_recover(&self.docs_creates).push_back(outcome);
    }

    /// Queues the outcome of the next `pages_address`.
    pub fn queue_pages_address(&self, outcome: Result<Option<String>, AccountError>) {
        super::lock_or_recover(&self.pages_states).push_back(outcome);
    }

    /// Queues the outcome of the next `ensure_pages`.
    pub fn queue_pages(&self, outcome: Result<String, AccountError>) {
        super::lock_or_recover(&self.pages).push_back(outcome);
    }

    /// The repositories asked for with `create_repository`, in order.
    #[must_use]
    pub fn create_requests(&self) -> Vec<NewRepository> {
        super::lock_or_recover(&self.create_requests).clone()
    }

    /// How many times `start_sign_in` was called.
    #[must_use]
    pub fn start_calls(&self) -> usize {
        self.start_calls.load(Ordering::SeqCst)
    }

    /// How many times `finish_sign_in` was called.
    #[must_use]
    pub fn finish_calls(&self) -> usize {
        self.finish_calls.load(Ordering::SeqCst)
    }

    /// How many times `sign_out` was called.
    #[must_use]
    pub fn sign_out_calls(&self) -> usize {
        self.sign_out_calls.load(Ordering::SeqCst)
    }

    /// How many times `undo_sign_in` was called.
    #[must_use]
    pub fn undo_calls(&self) -> usize {
        self.undo_calls.load(Ordering::SeqCst)
    }

    /// The value, read now, of the cancel flag the last `finish_sign_in`
    /// received; `None` when no `finish_sign_in` has run.
    #[must_use]
    pub fn last_cancel_flag(&self) -> Option<bool> {
        super::lock_or_recover(&self.last_cancel)
            .as_ref()
            .map(|flag| flag.load(Ordering::SeqCst))
    }
}

impl AccountService for FakeAccountService {
    fn current(&self) -> Option<AccountInfo> {
        self.current.clone()
    }

    fn restore(&self) -> Result<Option<AccountInfo>, AccountError> {
        self.restore_calls.fetch_add(1, Ordering::SeqCst);
        super::lock_or_recover(&self.restores)
            .pop_front()
            .unwrap_or_else(|| Ok(self.current.clone()))
    }

    fn start_sign_in(&self) -> Result<SignInCode, AccountError> {
        self.start_calls.fetch_add(1, Ordering::SeqCst);
        next(&self.starts, "start_sign_in")
    }

    fn finish_sign_in(&self, cancel: Arc<AtomicBool>) -> Result<SavedSignIn, AccountError> {
        self.finish_calls.fetch_add(1, Ordering::SeqCst);
        *super::lock_or_recover(&self.last_cancel) = Some(cancel);
        // The fake keeps no sign-in numbers: every sign-in it saves is number 0.
        next(&self.finishes, "finish_sign_in").map(|info| SavedSignIn {
            info,
            generation: 0,
        })
    }

    fn undo_sign_in(&self, _saved: &SavedSignIn) -> Result<(), AccountError> {
        self.undo_calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn sign_out(&self) -> Result<(), AccountError> {
        self.sign_out_calls.fetch_add(1, Ordering::SeqCst);
        next(&self.sign_outs, "sign_out")
    }

    fn persistent(&self) -> Option<bool> {
        *super::lock_or_recover(&self.persistence)
    }

    fn take_persist_warning(&self) -> bool {
        self.persist_warning.swap(false, Ordering::SeqCst)
    }
}

impl RepositoryService for FakeAccountService {
    fn create_repository(
        &self,
        request: &NewRepository,
    ) -> Result<CreatedRepository, AccountError> {
        super::lock_or_recover(&self.create_requests).push(request.clone());
        next(&self.creates, "create_repository")
    }

    fn find_docs_repository(&self) -> Result<DocsRepository, AccountError> {
        next(&self.finds, "find_docs_repository")
    }

    fn create_docs_repository(&self) -> Result<CreatedRepository, AccountError> {
        next(&self.docs_creates, "create_docs_repository")
    }

    fn pages_address(&self, _repo: &CreatedRepository) -> Result<Option<String>, AccountError> {
        next(&self.pages_states, "pages_address")
    }

    fn ensure_pages(&self, _repo: &CreatedRepository) -> Result<String, AccountError> {
        next(&self.pages, "ensure_pages")
    }

    fn git_auth(&self) -> Result<Option<HttpsAuth>, AccountError> {
        if self.current.is_none() {
            return Ok(None);
        }
        Ok(self.askpass.clone().map(|askpass| {
            HttpsAuth::github_token(SecretString::from(FAKE_TOKEN.to_owned()), askpass)
        }))
    }
}

fn next<T>(queue: &Queue<T>, call: &str) -> Result<T, AccountError> {
    super::lock_or_recover(queue)
        .pop_front()
        .unwrap_or_else(|| {
            Err(AccountError::Other(format!(
                "no outcome was queued for {call}"
            )))
        })
}
