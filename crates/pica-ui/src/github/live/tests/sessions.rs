//! The one session slot: sign-outs and refreshes that meet calls in flight, and a
//! store that refuses what a refresh produced.

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Mutex, mpsc};
use std::thread;

use secrecy::ExposeSecret;

use super::*;

/// A token GitHub expires soon, so the next call refreshes it first.
fn expiring_token_reply() -> Canned {
    Canned::json(
        200,
        &format!(
            r#"{{"access_token":"{ACCESS}","refresh_token":"{REFRESH}","expires_in":60,"refresh_token_expires_in":15811200}}"#
        ),
    )
}

/// The answer to a refresh: a new token that lasts eight hours.
fn refresh_reply() -> Canned {
    Canned::json(
        200,
        &format!(r#"{{"access_token":"{ACCESS}","refresh_token":"{REFRESH}","expires_in":28800}}"#),
    )
}

/// A backend signed in with a token that is due for refresh, after `extra` replies.
fn signed_in_expiring(extra: Vec<Canned>) -> (Server, LiveGitHub, Arc<MemoryStore>) {
    signed_in_expiring_with(extra, None)
}

/// [`signed_in_expiring`] with the askpass helper named.
fn signed_in_expiring_with(
    extra: Vec<Canned>,
    askpass: Option<PathBuf>,
) -> (Server, LiveGitHub, Arc<MemoryStore>) {
    let mut replies = vec![code_reply(), expiring_token_reply(), user_reply()];
    replies.extend(extra);
    let server = Server::start(replies).expect("a loopback server");
    let store = Arc::new(MemoryStore::default());
    let github = backend(&server, Box::new(Shared(Arc::clone(&store))), askpass);
    github.start_sign_in().expect("a code");
    github
        .finish_sign_in(Arc::new(AtomicBool::new(false)))
        .expect("signed in");
    (server, github, store)
}

/// A store whose saves can be made to fail, as a locked keychain's are.
struct Switchable {
    inner: Arc<MemoryStore>,
    refuse_save: Arc<AtomicBool>,
}

impl TokenStore for Switchable {
    fn load(&self) -> Result<Option<Session>, GitHubError> {
        self.inner.load()
    }

    fn save(&self, session: &Session) -> Result<(), GitHubError> {
        if self.refuse_save.load(Ordering::SeqCst) {
            return Err(GitHubError::Store {
                detail: "locked".into(),
            });
        }
        self.inner.save(session)
    }

    fn clear(&self) -> Result<(), GitHubError> {
        self.inner.clear()
    }
}

fn refreshes(server: &Server) -> usize {
    server
        .seen()
        .iter()
        .filter(|request| request.body.contains("grant_type=refresh_token"))
        .count()
}

#[test]
fn a_sign_out_during_a_call_is_not_undone_when_the_answer_arrives() {
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let release_rx = Mutex::new(release_rx);
    // GitHub holds its answer until the test has signed out.
    let held = Canned::json(201, &repo_json("octo-cat", "notes", false)).before_reply(move || {
        started_tx.send(()).ok();
        release_rx.lock().ok().and_then(|rx| rx.recv().ok());
    });
    let (_server, github, store) = signed_in(vec![held], None);
    let github = Arc::new(github);
    let caller = Arc::clone(&github);
    let call = thread::spawn(move || caller.create_repository(&new_repo("notes", false)));
    started_rx.recv().expect("the call reached GitHub");

    github.sign_out().expect("signed out");
    release_tx.send(()).expect("released");
    let answer = call.join().expect("the call finished");
    assert!(
        answer.is_ok(),
        "the call still gets GitHub's answer: {answer:?}"
    );

    assert_eq!(
        github.current(),
        None,
        "the answer did not sign the account in"
    );
    assert!(store.load().expect("load").is_none(), "nothing was stored");
}

#[test]
fn two_calls_with_an_expired_token_refresh_it_once() {
    let (server, github, _store) = signed_in_expiring(vec![
        refresh_reply(),
        Canned::json(201, &repo_json("octo-cat", "one", false)),
        Canned::json(201, &repo_json("octo-cat", "two", false)),
    ]);
    let github = Arc::new(github);
    let calls: Vec<_> = ["one", "two"]
        .into_iter()
        .map(|name| {
            let github = Arc::clone(&github);
            thread::spawn(move || github.create_repository(&new_repo(name, false)))
        })
        .collect();
    for call in calls {
        call.join().expect("the call finished").expect("created");
    }
    assert_eq!(
        refreshes(&server),
        1,
        "one refresh spends the refresh token once"
    );
}

#[test]
fn git_auth_refreshes_a_due_token_before_handing_it_out() {
    let (server, github, _store) =
        signed_in_expiring_with(vec![refresh_reply()], Some(PathBuf::from("/opt/pica/pica")));
    let auth = github.git_auth().expect("no error").expect("credentials");
    assert_eq!(auth.password.expose_secret(), ACCESS);
    assert_eq!(refreshes(&server), 1, "the due token was refreshed once");
}

#[test]
fn a_call_that_needs_a_new_sign_in_forgets_the_session_and_says_so() {
    let refused = Canned::json(400, r#"{"error":"bad_refresh_token"}"#);
    let (_server, github, store) = signed_in(
        vec![
            Canned::json(401, r#"{"message":"Bad credentials"}"#),
            refused,
        ],
        None,
    );
    let error = github
        .create_repository(&new_repo("notes", false))
        .expect_err("the sign-in expired");
    assert_eq!(error, AccountError::NeedsSignIn);
    assert_eq!(github.current(), None, "the account is signed out");
    assert!(
        store.load().expect("load").is_none(),
        "the store is cleared"
    );
}

#[test]
fn a_refused_save_after_a_refresh_keeps_the_call_and_the_session_and_warns_once() {
    let refuse_save = Arc::new(AtomicBool::new(false));
    let store = Arc::new(MemoryStore::default());
    let server = Server::start(vec![
        code_reply(),
        expiring_token_reply(),
        user_reply(),
        refresh_reply(),
        Canned::json(201, &repo_json("octo-cat", "notes", false)),
    ])
    .expect("a loopback server");
    let github = backend(
        &server,
        Box::new(Switchable {
            inner: Arc::clone(&store),
            refuse_save: Arc::clone(&refuse_save),
        }),
        None,
    );
    github.start_sign_in().expect("a code");
    github
        .finish_sign_in(Arc::new(AtomicBool::new(false)))
        .expect("signed in");

    refuse_save.store(true, Ordering::SeqCst);
    let created = github
        .create_repository(&new_repo("notes", false))
        .expect("the call still succeeds");
    assert_eq!(created.name, "notes");
    assert_eq!(
        github.current().map(|info| info.login),
        Some("octo-cat".to_owned()),
        "the refreshed session is kept in memory"
    );
    assert!(
        github.take_persist_warning(),
        "the store refused the session"
    );
    assert!(!github.take_persist_warning(), "the warning is raised once");
}
