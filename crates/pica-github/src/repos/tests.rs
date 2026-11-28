use super::*;
use crate::session::TokenSet;
use crate::testing::{ACCESS, Canned, REFRESH, Server};
use crate::user::User;
use secrecy::SecretString;
use std::time::{Duration, SystemTime};

const REPO: &str = r#"{"name":"笔记 本","owner":{"login":"octo-cat"},"clone_url":"https://github.com/octo-cat/notes.git","html_url":"https://github.com/octo-cat/notes","default_branch":"","private":false}"#;

fn session() -> Session {
    Session::new(
        User {
            id: 42,
            login: "octo-cat".to_owned(),
            name: None,
        },
        TokenSet {
            access: SecretString::from(ACCESS.to_owned()),
            refresh: Some(SecretString::from(REFRESH.to_owned())),
            expires_in: None,
            refresh_expires_in: None,
        },
        SystemTime::now(),
    )
}

fn new_repo(name: &str) -> NewRepo {
    NewRepo {
        name: name.to_owned(),
        description: Some("周报 🙂 weekly notes".to_owned()),
        private: true,
    }
}

#[test]
fn names_follow_github_rules_and_are_path_safe() {
    let longest = "x".repeat(100);
    let too_long = "x".repeat(101);
    for name in ["notes", "my.notes_1-2", "a", longest.as_str()] {
        assert!(valid_name(name), "{name}");
    }
    for name in [
        "笔记",
        "a b",
        "../x",
        ".",
        "..",
        "",
        "a/b",
        "emoji🙂",
        too_long.as_str(),
    ] {
        assert!(!valid_name(name), "{name:?}");
    }
}

#[test]
fn creating_sends_name_description_and_visibility() {
    let server = Server::start(vec![Canned::json(201, REPO)]).expect("a loopback server");
    let repo = Client::new(server.endpoints())
        .create_repo(&mut session(), &new_repo("notes"))
        .unwrap();
    assert_eq!(repo.owner, "octo-cat");
    assert_eq!(repo.clone_url, "https://github.com/octo-cat/notes.git");
    assert_eq!(repo.default_branch, None, "an empty default branch is none");
    assert!(!repo.private);
    let seen = server.seen();
    assert_eq!(seen[0].path, "/user/repos");
    let body: serde_json::Value = serde_json::from_str(&seen[0].body).unwrap();
    assert_eq!(body["name"], "notes");
    assert_eq!(body["description"], "周报 🙂 weekly notes");
    assert_eq!(body["private"], true);
    assert_eq!(seen[0].header("content-type"), Some("application/json"));
}

#[test]
fn an_empty_description_is_left_out() {
    let server = Server::start(vec![Canned::json(201, REPO)]).expect("a loopback server");
    let new = NewRepo {
        description: Some(String::new()),
        ..new_repo("notes")
    };
    Client::new(server.endpoints())
        .create_repo(&mut session(), &new)
        .unwrap();
    let body: serde_json::Value = serde_json::from_str(&server.seen()[0].body).unwrap();
    assert!(body.get("description").is_none(), "{body}");
}

#[test]
fn an_invalid_name_is_refused_before_any_request() {
    let server = Server::start(vec![]).expect("a loopback server");
    let error = Client::new(server.endpoints())
        .create_repo(&mut session(), &new_repo("笔记"))
        .unwrap_err();
    assert!(matches!(error, GitHubError::Protocol { .. }), "{error:?}");
    assert!(server.seen().is_empty());
}

#[test]
fn a_name_already_taken_is_its_own_error() {
    let server = Server::start(vec![Canned::json(
        422,
        r#"{"message":"Repository creation failed."}"#,
    )])
    .expect("a loopback server");
    let error = Client::new(server.endpoints())
        .create_repo(&mut session(), &new_repo("notes"))
        .unwrap_err();
    assert!(matches!(error, GitHubError::NameTaken), "{error:?}");
}

#[test]
fn a_forbidden_creation_carries_github_s_reason() {
    let server = Server::start(vec![Canned::json(
        403,
        r#"{"message":"Resource not accessible by integration"}"#,
    )])
    .expect("a loopback server");
    let error = Client::new(server.endpoints())
        .create_repo(&mut session(), &new_repo("notes"))
        .unwrap_err();
    assert!(
        matches!(&error, GitHubError::Forbidden { message } if message.contains("integration")),
        "{error:?}"
    );
}

#[test]
fn a_retry_after_becomes_a_rate_limit_with_its_wait() {
    let server = Server::start(vec![
        Canned::json(403, r#"{"message":"secondary rate limit"}"#).with_header("retry-after", "60"),
    ])
    .expect("a loopback server");
    let error = Client::new(server.endpoints())
        .create_repo(&mut session(), &new_repo("notes"))
        .unwrap_err();
    assert!(
        matches!(error, GitHubError::RateLimited { retry_after: Some(wait) } if wait == Duration::from_secs(60)),
        "{error:?}"
    );
}

#[test]
fn an_address_off_github_is_refused_even_when_github_sends_it() {
    let server = Server::start(vec![Canned::json(
        201,
        r#"{"name":"notes","owner":{"login":"a"},"clone_url":"https://evil.example/a/notes.git","html_url":"https://github.com/a/notes","default_branch":"main","private":true}"#,
    )]).expect("a loopback server");
    let error = Client::new(server.endpoints())
        .create_repo(&mut session(), &new_repo("notes"))
        .unwrap_err();
    assert!(matches!(error, GitHubError::Protocol { .. }), "{error:?}");
}

#[test]
fn an_existing_repository_is_found() {
    let server = Server::start(vec![Canned::json(200, REPO)]).expect("a loopback server");
    let repo = Client::new(server.endpoints())
        .repo(&mut session(), "octo-cat", "notes")
        .unwrap();
    assert_eq!(repo.unwrap().name, "笔记 本");
    assert_eq!(server.seen()[0].path, "/repos/octo-cat/notes");
}

#[test]
fn a_missing_repository_is_none_not_an_error() {
    let server = Server::start(vec![Canned::json(404, r#"{"message":"Not Found"}"#)])
        .expect("a loopback server");
    let repo = Client::new(server.endpoints())
        .repo(&mut session(), "octo-cat", "docs")
        .unwrap();
    assert_eq!(repo, None);
}

#[test]
fn a_lookup_with_an_unsafe_name_never_leaves_the_machine() {
    let server = Server::start(vec![]).expect("a loopback server");
    let repo = Client::new(server.endpoints())
        .repo(&mut session(), "../other", "notes")
        .unwrap();
    assert_eq!(repo, None);
    assert!(server.seen().is_empty());
}

#[test]
fn a_server_error_is_a_protocol_error_without_its_body() {
    let server =
        Server::start(vec![Canned::json(500, "<html>boom</html>")]).expect("a loopback server");
    let error = Client::new(server.endpoints())
        .repo(&mut session(), "octo-cat", "notes")
        .unwrap_err();
    assert!(matches!(error, GitHubError::Protocol { .. }), "{error:?}");
    assert!(!error.to_string().contains("boom"), "{error}");
}
