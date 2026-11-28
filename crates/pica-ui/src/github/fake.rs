//! A scripted [`AccountService`] and [`RepositoryService`] for tests. Outcomes
//! are queued before the calls are made, and every call is counted or logged.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use pica_git::HttpsAuth;
use secrecy::SecretString;

use super::{
    AccountError, AccountInfo, AccountService, CreatedRepository, NewRepository, RepositoryService,
    SignInCode,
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
    memory_only: bool,
    starts: Queue<SignInCode>,
    finishes: Queue<AccountInfo>,
    sign_outs: Queue<()>,
    start_calls: AtomicUsize,
    finish_calls: AtomicUsize,
    sign_out_calls: AtomicUsize,
    last_cancel: Mutex<Option<Arc<AtomicBool>>>,
    askpass: Option<PathBuf>,
    creates: Queue<CreatedRepository>,
    docs: Queue<CreatedRepository>,
    pages: Queue<String>,
    create_requests: Mutex<Vec<NewRepository>>,
}

impl FakeAccountService {
    /// A backend with nobody signed in, whose sign-in survives restarts.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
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
        self.memory_only = true;
        self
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
        lock(&self.starts).push_back(outcome);
    }

    /// Queues the outcome of the next `finish_sign_in`.
    pub fn queue_finish(&self, outcome: Result<AccountInfo, AccountError>) {
        lock(&self.finishes).push_back(outcome);
    }

    /// Queues the outcome of the next `sign_out`.
    pub fn queue_sign_out(&self, outcome: Result<(), AccountError>) {
        lock(&self.sign_outs).push_back(outcome);
    }

    /// Queues the outcome of the next `create_repository`.
    pub fn queue_create(&self, outcome: Result<CreatedRepository, AccountError>) {
        lock(&self.creates).push_back(outcome);
    }

    /// Queues the outcome of the next `ensure_docs_repository`.
    pub fn queue_docs(&self, outcome: Result<CreatedRepository, AccountError>) {
        lock(&self.docs).push_back(outcome);
    }

    /// Queues the outcome of the next `ensure_pages`.
    pub fn queue_pages(&self, outcome: Result<String, AccountError>) {
        lock(&self.pages).push_back(outcome);
    }

    /// The repositories asked for with `create_repository`, in order.
    #[must_use]
    pub fn create_requests(&self) -> Vec<NewRepository> {
        lock(&self.create_requests).clone()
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

    /// The value, read now, of the cancel flag the last `finish_sign_in`
    /// received; `None` when no `finish_sign_in` has run.
    #[must_use]
    pub fn last_cancel_flag(&self) -> Option<bool> {
        lock(&self.last_cancel)
            .as_ref()
            .map(|flag| flag.load(Ordering::SeqCst))
    }
}

impl AccountService for FakeAccountService {
    fn current(&self) -> Option<AccountInfo> {
        self.current.clone()
    }

    fn start_sign_in(&self) -> Result<SignInCode, AccountError> {
        self.start_calls.fetch_add(1, Ordering::SeqCst);
        next(&self.starts, "start_sign_in")
    }

    fn finish_sign_in(&self, cancel: Arc<AtomicBool>) -> Result<AccountInfo, AccountError> {
        self.finish_calls.fetch_add(1, Ordering::SeqCst);
        *lock(&self.last_cancel) = Some(cancel);
        next(&self.finishes, "finish_sign_in")
    }

    fn sign_out(&self) -> Result<(), AccountError> {
        self.sign_out_calls.fetch_add(1, Ordering::SeqCst);
        next(&self.sign_outs, "sign_out")
    }

    fn persistent(&self) -> bool {
        !self.memory_only
    }
}

impl RepositoryService for FakeAccountService {
    fn create_repository(
        &self,
        request: &NewRepository,
    ) -> Result<CreatedRepository, AccountError> {
        lock(&self.create_requests).push(request.clone());
        next(&self.creates, "create_repository")
    }

    fn ensure_docs_repository(&self) -> Result<CreatedRepository, AccountError> {
        next(&self.docs, "ensure_docs_repository")
    }

    fn ensure_pages(&self, _repo: &CreatedRepository) -> Result<String, AccountError> {
        next(&self.pages, "ensure_pages")
    }

    fn git_auth(&self) -> Option<HttpsAuth> {
        self.current.as_ref()?;
        let askpass = self.askpass.clone()?;
        Some(HttpsAuth::github_token(
            SecretString::from(FAKE_TOKEN.to_owned()),
            askpass,
        ))
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn next<T>(queue: &Queue<T>, call: &str) -> Result<T, AccountError> {
    lock(queue).pop_front().unwrap_or_else(|| {
        Err(AccountError::Other(format!(
            "no outcome was queued for {call}"
        )))
    })
}
