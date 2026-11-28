//! The sign-in and sign-out of `LiveGitHub`: the code shown, the cancel that
//! keeps nothing, the store that refuses, and the account that is read back.

use super::*;

#[test]
fn a_sign_in_is_shown_then_kept_in_memory_and_in_the_store() {
    let server =
        Server::start(vec![code_reply(), token_reply(), user_reply()]).expect("a loopback server");
    let store = Arc::new(MemoryStore::default());
    let github = backend(&server, Box::new(Shared(Arc::clone(&store))), None);
    assert_eq!(github.current(), None);

    let code = github.start_sign_in().expect("a code");
    assert_eq!(code.user_code, USER_CODE);
    assert_eq!(code.verification_uri, "https://github.com/login/device");
    assert_eq!(code.expires_in.as_secs(), 900);

    let info = github
        .finish_sign_in(Arc::new(AtomicBool::new(false)))
        .expect("signed in")
        .info;
    let expected = AccountInfo {
        login: "octo-cat".to_owned(),
        name: Some("Octo 猫 🙂".to_owned()),
    };
    assert_eq!(info, expected);
    assert_eq!(github.current(), Some(expected));
    let saved = store.load().expect("load").expect("a saved session");
    assert_eq!(saved.user.login, "octo-cat");

    let seen = server.seen();
    assert_eq!(
        seen[2].header("authorization"),
        Some(format!("Bearer {ACCESS}").as_str()),
        "the token travels only in the Authorization header"
    );
    assert!(!seen[2].path.contains(ACCESS));
}

#[test]
fn finishing_without_a_started_sign_in_asks_for_a_new_one() {
    let server = Server::start(Vec::new()).expect("a loopback server");
    let github = backend(&server, Box::new(Shared(Arc::default())), None);
    let error = github
        .finish_sign_in(Arc::new(AtomicBool::new(false)))
        .expect_err("no code");
    assert_eq!(error, localised("github.error_no_code"));
    assert!(server.seen().is_empty(), "nothing was sent");
}

#[test]
fn a_session_the_store_refuses_is_not_kept() {
    let server =
        Server::start(vec![code_reply(), token_reply(), user_reply()]).expect("a loopback server");
    let refusing = Refusing {
        fail_save: true,
        fail_clear: false,
    };
    let github = backend(&server, Box::new(refusing), None);
    github.start_sign_in().expect("a code");
    let error = github
        .finish_sign_in(Arc::new(AtomicBool::new(false)))
        .expect_err("the store refused");
    assert_eq!(error, AccountError::Store);
    assert_eq!(github.current(), None);
}

#[test]
fn a_cancelled_wait_is_reported_as_cancelled() {
    let server = Server::start(vec![code_reply()]).expect("a loopback server");
    let github = backend(&server, Box::new(Shared(Arc::default())), None);
    github.start_sign_in().expect("a code");
    let cancel = Arc::new(AtomicBool::new(true));
    let error = github.finish_sign_in(cancel).expect_err("cancelled");
    assert_eq!(error, AccountError::Cancelled);
}

#[test]
fn a_cancel_that_arrives_as_github_authorises_keeps_no_session() {
    let cancel = Arc::new(AtomicBool::new(false));
    let late = Arc::clone(&cancel);
    let server = Server::start(vec![
        code_reply(),
        token_reply().before_reply(move || late.store(true, Ordering::SeqCst)),
        user_reply(),
    ])
    .expect("a loopback server");
    let store = Arc::new(MemoryStore::default());
    let github = backend(
        &server,
        Box::new(Shared(Arc::clone(&store))),
        Some(PathBuf::from("/opt/pica/pica")),
    );
    github.start_sign_in().expect("a code");
    let error = github.finish_sign_in(cancel).expect_err("cancelled");
    assert_eq!(error, AccountError::Cancelled);
    assert!(store.load().expect("load").is_none(), "nothing was saved");
    assert_eq!(github.current(), None);
    assert!(
        matches!(github.git_auth(), Ok(None)),
        "no token is handed to git"
    );
}

#[test]
fn signing_out_clears_the_store_and_the_memory() {
    let (_server, github, store) = signed_in(Vec::new(), None);
    assert!(store.load().expect("load").is_some());
    github.sign_out().expect("signed out");
    assert_eq!(github.current(), None);
    assert!(store.load().expect("load").is_none());
}

#[test]
fn a_store_that_will_not_clear_keeps_the_account_signed_in() {
    let server =
        Server::start(vec![code_reply(), token_reply(), user_reply()]).expect("a loopback server");
    let github = backend(
        &server,
        Box::new(Refusing {
            fail_save: false,
            fail_clear: true,
        }),
        None,
    );
    github.start_sign_in().expect("a code");
    github
        .finish_sign_in(Arc::new(AtomicBool::new(false)))
        .expect("signed in");
    assert_eq!(github.sign_out(), Err(AccountError::Store));
    assert!(github.current().is_some(), "nothing changed");
}

#[test]
fn a_stored_session_counts_as_signed_in_once_the_backend_restores_it() {
    let (_server, first, store) = signed_in(Vec::new(), None);
    let base = format!(
        "http://127.0.0.1:{}",
        closed_port().expect("a loopback port")
    );
    let restarted = LiveGitHub::with_parts(
        Client::new(Endpoints::local(&base, &base)),
        Box::new(Shared(store)),
        true,
        None,
    );
    assert_eq!(restarted.restore().expect("read"), first.current());
    assert_eq!(restarted.current(), first.current());
    assert!(restarted.current().is_some(), "read without any request");
}

#[test]
fn a_persistent_flag_is_passed_on_unchanged() {
    let server = Server::start(Vec::new()).expect("a loopback server");
    let github = LiveGitHub::with_parts(
        Client::new(server.endpoints()),
        Box::new(Shared(Arc::default())),
        false,
        None,
    );
    assert_eq!(github.persistent(), Some(false));
}

#[test]
fn whether_the_store_keeps_the_sign_in_is_unknown_until_the_store_is_opened() {
    let server = Server::start(Vec::new()).expect("a loopback server");
    let github = LiveGitHub::with_opener(
        Client::new(server.endpoints()),
        Box::new(|| {
            let store: Arc<dyn TokenStore> = Arc::new(Shared(Arc::default()));
            (store, false)
        }),
        None,
    );
    assert_eq!(github.persistent(), None, "nothing has opened the store");
    assert_eq!(github.restore(), Ok(None));
    assert_eq!(github.persistent(), Some(false), "the store keeps nothing");
}

#[test]
fn the_error_of_an_unreachable_github_is_a_network_message() {
    let base = format!(
        "http://127.0.0.1:{}",
        closed_port().expect("a loopback port")
    );
    let github = LiveGitHub::with_parts(
        Client::new(Endpoints::local(&base, &base)),
        Box::new(Shared(Arc::default())),
        true,
        None,
    );
    assert_eq!(
        github.start_sign_in().expect_err("no network"),
        AccountError::Network
    );
}
