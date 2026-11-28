//! Reading the saved sign-in. The credential store is opened on first use and
//! never while the backend is built, and a store that cannot be read is an error
//! that the UI shows, not a sign-out.

use std::sync::atomic::AtomicUsize;

use super::*;

/// A store that cannot be read or written, as a locked keychain cannot.
struct Unreadable;

impl TokenStore for Unreadable {
    fn load(&self) -> Result<Option<Session>, GitHubError> {
        Err(GitHubError::Store {
            detail: "locked".into(),
        })
    }

    fn save(&self, _session: &Session) -> Result<(), GitHubError> {
        Err(GitHubError::Store {
            detail: "locked".into(),
        })
    }

    fn clear(&self) -> Result<(), GitHubError> {
        Err(GitHubError::Store {
            detail: "locked".into(),
        })
    }
}

/// A backend, restarted over `store`, whose sign-in is only read on request.
fn restarted_over(server: &Server, store: Arc<MemoryStore>) -> LiveGitHub {
    LiveGitHub::with_opener(
        Client::new(server.endpoints()),
        Box::new(move || {
            let store: Arc<dyn TokenStore> = Arc::new(Shared(Arc::clone(&store)));
            (store, true)
        }),
        None,
    )
}

#[test]
fn building_the_backend_neither_opens_the_store_nor_reads_it() {
    let opens = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&opens);
    let server = Server::start(Vec::new()).expect("a loopback server");
    let github = LiveGitHub::with_opener(
        Client::new(server.endpoints()),
        Box::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            let store: Arc<dyn TokenStore> = Arc::new(Shared(Arc::default()));
            (store, true)
        }),
        None,
    );
    assert_eq!(github.current(), None);
    assert_eq!(opens.load(Ordering::SeqCst), 0, "the store was not touched");
}

#[test]
fn restore_reads_a_saved_sign_in_into_memory_and_only_then() {
    let (_first, first, store) = signed_in(Vec::new(), None);
    let server = Server::start(Vec::new()).expect("a loopback server");
    let restarted = restarted_over(&server, store);
    assert_eq!(restarted.current(), None, "nothing is read before restore");
    let info = restarted
        .restore()
        .expect("the store can be read")
        .expect("a saved sign-in");
    assert_eq!(Some(info.clone()), first.current());
    assert_eq!(restarted.current(), Some(info));
    assert!(
        server.seen().is_empty(),
        "reading the store sends no request"
    );
}

#[test]
fn restore_with_nothing_saved_leaves_the_account_signed_out() {
    let server = Server::start(Vec::new()).expect("a loopback server");
    let github = restarted_over(&server, Arc::default());
    assert_eq!(github.restore(), Ok(None));
    assert_eq!(github.current(), None);
}

#[test]
fn a_store_that_cannot_be_read_is_an_error_not_a_sign_out() {
    let server = Server::start(Vec::new()).expect("a loopback server");
    let github = LiveGitHub::with_opener(
        Client::new(server.endpoints()),
        Box::new(|| {
            let store: Arc<dyn TokenStore> = Arc::new(Unreadable);
            (store, true)
        }),
        None,
    );
    assert_eq!(github.restore(), Err(AccountError::Store));
    assert_eq!(github.current(), None);
}
