//! `LiveGitHub` driven through the real `pica-github` client against the
//! loopback fake of GitHub. Nothing leaves the machine, and the credential
//! store is an in-memory one the tests can read.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use pica_github::testing::{ACCESS, Canned, Server, closed_port};
use pica_github::{Client, Endpoints, GitHubError, MemoryStore, Session, TokenStore};
use secrecy::ExposeSecret;

mod repositories;

use super::LiveGitHub;
use crate::github::service::{
    AccountError, AccountInfo, AccountService, CreatedRepository, NewRepository, RepositoryService,
};
use crate::i18n;

const USER_CODE: &str = "WDJB-MJHT";
const USER: &str = r#"{"id":42,"login":"octo-cat","name":"Octo 猫 🙂"}"#;
const REFRESH: &str = "ghr_canary_refresh_9c1d";

/// A store that shares its memory with the test, so the test can read what the
/// backend saved.
struct Shared(Arc<MemoryStore>);

impl TokenStore for Shared {
    fn load(&self) -> Result<Option<Session>, GitHubError> {
        self.0.load()
    }

    fn save(&self, session: &Session) -> Result<(), GitHubError> {
        self.0.save(session)
    }

    fn clear(&self) -> Result<(), GitHubError> {
        self.0.clear()
    }
}

/// A store that refuses to save or to clear, as a locked keychain would.
struct Refusing {
    fail_save: bool,
    fail_clear: bool,
}

impl TokenStore for Refusing {
    fn load(&self) -> Result<Option<Session>, GitHubError> {
        Ok(None)
    }

    fn save(&self, _session: &Session) -> Result<(), GitHubError> {
        if self.fail_save {
            return Err(GitHubError::Store {
                detail: "locked".into(),
            });
        }
        Ok(())
    }

    fn clear(&self) -> Result<(), GitHubError> {
        if self.fail_clear {
            return Err(GitHubError::Store {
                detail: "locked".into(),
            });
        }
        Ok(())
    }
}

fn code_reply() -> Canned {
    Canned::json(
        200,
        &format!(
            r#"{{"device_code":"dev_canary_1","user_code":"{USER_CODE}","verification_uri":"https://github.com/login/device","expires_in":900,"interval":5}}"#
        ),
    )
}

fn token_reply() -> Canned {
    Canned::json(
        200,
        &format!(
            r#"{{"access_token":"{ACCESS}","refresh_token":"{REFRESH}","expires_in":28800,"refresh_token_expires_in":15811200}}"#
        ),
    )
}

fn user_reply() -> Canned {
    Canned::json(200, USER)
}

fn repo_json(owner: &str, name: &str, private: bool) -> String {
    format!(
        r#"{{"name":"{name}","owner":{{"login":"{owner}"}},"clone_url":"https://github.com/{owner}/{name}.git","html_url":"https://github.com/{owner}/{name}","default_branch":"main","private":{private}}}"#
    )
}

fn pages_json(branch: &str, path: &str) -> String {
    format!(
        r#"{{"html_url":"https://octo-cat.github.io/docs/","source":{{"branch":"{branch}","path":"{path}"}}}}"#
    )
}

fn no_repo() -> Canned {
    Canned::json(404, r#"{"message":"Not Found"}"#)
}

fn backend(server: &Server, store: Box<dyn TokenStore>, askpass: Option<PathBuf>) -> LiveGitHub {
    LiveGitHub::with_parts(Client::new(server.endpoints()), store, true, askpass)
}

/// A backend that has signed in as `octo-cat`, after `extra` replies.
fn signed_in(
    extra: Vec<Canned>,
    askpass: Option<PathBuf>,
) -> (Server, LiveGitHub, Arc<MemoryStore>) {
    let mut replies = vec![code_reply(), token_reply(), user_reply()];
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

fn new_repo(name: &str, private: bool) -> NewRepository {
    NewRepository {
        name: name.to_owned(),
        description: Some("A 笔记 🙂".to_owned()),
        private,
    }
}

fn created(owner: &str, name: &str) -> CreatedRepository {
    CreatedRepository {
        owner: owner.to_owned(),
        name: name.to_owned(),
        clone_url: format!("https://github.com/{owner}/{name}.git"),
        html_url: format!("https://github.com/{owner}/{name}"),
    }
}

fn localised(key: &str) -> AccountError {
    AccountError::Other(i18n::tr(key).to_string())
}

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
        .expect("signed in");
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
fn a_stored_session_counts_as_signed_in_when_the_backend_starts() {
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
    assert!(!github.persistent());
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
