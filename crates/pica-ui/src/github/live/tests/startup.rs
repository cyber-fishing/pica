//! Reading the saved sign-in. The credential store is opened on first use and
//! never while the backend is built, and a store that cannot be read is an error
//! that the UI shows, not a sign-out.

use std::sync::atomic::AtomicUsize;
use std::sync::{Mutex, mpsc};
use std::thread;
use std::time::Duration;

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

/// A store whose `load` waits until the test releases it, as a keychain that
/// prompts does. It reports when a read has begun.
struct GatedLoad {
    inner: Arc<MemoryStore>,
    started: mpsc::Sender<()>,
    release: Mutex<mpsc::Receiver<()>>,
}

impl TokenStore for GatedLoad {
    fn load(&self) -> Result<Option<Session>, GitHubError> {
        self.started.send(()).ok();
        if let Ok(release) = self.release.lock() {
            release.recv().ok();
        }
        self.inner.load()
    }

    fn save(&self, session: &Session) -> Result<(), GitHubError> {
        self.inner.save(session)
    }

    fn clear(&self) -> Result<(), GitHubError> {
        self.inner.clear()
    }
}

#[test]
fn the_window_reads_do_not_wait_for_a_saved_sign_in_that_is_still_being_read() {
    let (_server, _signed_in, store) = signed_in(Vec::new(), None);
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let gated = Arc::new(GatedLoad {
        inner: store,
        started: started_tx,
        release: Mutex::new(release_rx),
    });
    let server = Server::start(Vec::new()).expect("a loopback server");
    let opened = Arc::clone(&gated);
    let github = Arc::new(LiveGitHub::with_opener(
        Client::new(server.endpoints()),
        Box::new(move || {
            let store: Arc<dyn TokenStore> = opened.clone();
            (store, true)
        }),
        None,
    ));

    let reader = Arc::clone(&github);
    let restoring = thread::spawn(move || reader.restore());
    started_rx.recv().expect("the read began");

    // The window's own reads answer while the read waits on the store.
    let asker = Arc::clone(&github);
    let (answer_tx, answer_rx) = mpsc::channel();
    thread::spawn(move || answer_tx.send((asker.current(), asker.persistent())).ok());
    let (current, persistent) = answer_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the window's reads waited for the store");
    assert_eq!(current, None, "nothing is read into memory yet");
    assert_eq!(persistent, Some(true), "the store is open and known");

    release_tx.send(()).expect("released");
    let restored = restoring.join().expect("the read finished");
    assert!(matches!(restored, Ok(Some(_))), "{restored:?}");
    assert!(github.current().is_some());
}
