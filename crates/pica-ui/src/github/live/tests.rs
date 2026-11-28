//! `LiveGitHub` driven through the real `pica-github` client against the
//! loopback fake of GitHub. Nothing leaves the machine, and the credential
//! store is an in-memory one the tests can read.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use pica_github::testing::{ACCESS, Canned, Server, closed_port};
use pica_github::{Client, Endpoints, GitHubError, MemoryStore, Session, TokenStore};
use secrecy::ExposeSecret;

mod repositories;
mod sessions;
mod sign_in;
mod startup;

use super::LiveGitHub;
use crate::github::service::{
    AccountError, AccountInfo, AccountService, CreatedRepository, DocsRepository, NewRepository,
    RepositoryService,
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
