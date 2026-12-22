use super::*;
use crate::session::TokenSet;
use crate::testing::{ACCESS, Canned, REFRESH, Server};
use crate::user::User;
use secrecy::SecretString;
use std::time::SystemTime;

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

fn source(branch: &str, path: &str) -> PagesSource {
    PagesSource {
        branch: branch.to_owned(),
        path: path.to_owned(),
    }
}

const PAGES: &str =
    r#"{"html_url":"https://octo-cat.github.io/docs/","source":{"branch":"gh-pages","path":"/"}}"#;

#[test]
fn an_enabled_site_is_read_with_its_source() {
    let server = Server::start(vec![Canned::json(200, PAGES)]).expect("a loopback server");
    let pages = Client::new(server.endpoints())
        .pages(&mut session(), "octo-cat", "docs")
        .unwrap()
        .unwrap();
    assert_eq!(pages.html_url, "https://octo-cat.github.io/docs/");
    assert_eq!(pages.source, source("gh-pages", "/"));
    assert_eq!(server.seen()[0].path, "/repos/octo-cat/docs/pages");
}

#[test]
fn a_repository_without_pages_is_none() {
    let server = Server::start(vec![Canned::json(404, r#"{"message":"Not Found"}"#)])
        .expect("a loopback server");
    let pages = Client::new(server.endpoints())
        .pages(&mut session(), "octo-cat", "docs")
        .unwrap();
    assert_eq!(pages, None);
}

#[test]
fn an_unsafe_name_is_none_without_a_request() {
    let server = Server::start(vec![]).expect("a loopback server");
    let pages = Client::new(server.endpoints())
        .pages(&mut session(), "octo cat", "docs")
        .unwrap();
    assert_eq!(pages, None);
    assert!(server.seen().is_empty());
}

#[test]
fn a_site_built_by_a_workflow_has_an_empty_source() {
    let server = Server::start(vec![Canned::json(
        200,
        r#"{"html_url":"https://octo-cat.github.io/docs/","source":null}"#,
    )])
    .expect("a loopback server");
    let pages = Client::new(server.endpoints())
        .pages(&mut session(), "octo-cat", "docs")
        .unwrap()
        .unwrap();
    assert_eq!(pages.source, source("", ""));
}

#[test]
fn a_missing_address_falls_back_to_the_project_site_address() {
    let server =
        Server::start(vec![Canned::json(200, r#"{"source":null}"#)]).expect("a loopback server");
    let pages = Client::new(server.endpoints())
        .pages(&mut session(), "Octo-Cat", "docs")
        .unwrap()
        .unwrap();
    assert_eq!(pages.html_url, "https://octo-cat.github.io/docs/");
}

#[test]
fn enabling_posts_the_branch_and_folder_and_reads_the_site() {
    let server = Server::start(vec![Canned::json(201, PAGES)]).expect("a loopback server");
    let pages = Client::new(server.endpoints())
        .enable_pages(&mut session(), "octo-cat", "docs", &source("gh-pages", "/"))
        .unwrap();
    assert_eq!(pages.source, source("gh-pages", "/"));
    let seen = server.seen();
    assert_eq!(seen[0].method, "POST");
    let body: serde_json::Value = serde_json::from_str(&seen[0].body).unwrap();
    assert_eq!(body["source"]["branch"], "gh-pages");
    assert_eq!(body["source"]["path"], "/");
}

#[test]
fn a_branch_with_non_ascii_letters_is_sent_intact() {
    let server = Server::start(vec![Canned::json(201, PAGES)]).expect("a loopback server");
    Client::new(server.endpoints())
        .enable_pages(
            &mut session(),
            "octo-cat",
            "docs",
            &source("站点/页面", "/docs"),
        )
        .unwrap();
    let body: serde_json::Value = serde_json::from_str(&server.seen()[0].body).unwrap();
    assert_eq!(body["source"]["branch"], "站点/页面");
    assert_eq!(body["source"]["path"], "/docs");
}

#[test]
fn enabling_refuses_unsupported_sources_before_any_request() {
    let server = Server::start(vec![]).expect("a loopback server");
    let client = Client::new(server.endpoints());
    for bad in [
        source("", "/"),
        source("-x", "/"),
        source("gh-pages", "/src"),
    ] {
        let error = client
            .enable_pages(&mut session(), "octo-cat", "docs", &bad)
            .unwrap_err();
        assert!(
            matches!(error, GitHubError::Protocol { .. }),
            "{bad:?}: {error:?}"
        );
    }
    assert!(server.seen().is_empty());
}

#[test]
fn enabling_an_unknown_repository_is_not_found_before_any_request() {
    let server = Server::start(vec![]).expect("a loopback server");
    let error = Client::new(server.endpoints())
        .enable_pages(&mut session(), "a/b", "docs", &source("gh-pages", "/"))
        .unwrap_err();
    assert!(matches!(error, GitHubError::NotFound), "{error:?}");
    assert!(server.seen().is_empty());
}

fn pages_with_url(url: &str) -> Pages {
    let body = format!(r#"{{"html_url":"{url}","source":null}}"#);
    let server = Server::start(vec![Canned::json(200, &body)]).expect("a loopback server");
    Client::new(server.endpoints())
        .pages(&mut session(), "octo-cat", "docs")
        .unwrap()
        .unwrap()
}

#[test]
fn a_custom_domain_over_http_is_kept() {
    assert_eq!(
        pages_with_url("http://pku-cs-cjw.top/docs/").html_url,
        "http://pku-cs-cjw.top/docs/"
    );
}

#[test]
fn an_http_github_io_address_is_upgraded() {
    assert_eq!(
        pages_with_url("http://octo-cat.github.io/docs/").html_url,
        "https://octo-cat.github.io/docs/"
    );
}

#[test]
fn another_scheme_falls_back_to_the_computed_address() {
    for url in ["ftp://example.com/docs/", ""] {
        assert_eq!(
            pages_with_url(url).html_url,
            "https://octo-cat.github.io/docs/",
            "{url:?}"
        );
    }
}

#[test]
fn enabling_when_pages_is_already_on_reads_the_site() {
    let server = Server::start(vec![
        Canned::json(409, r#"{"message":"A GitHub Pages site already exists."}"#),
        Canned::json(
            200,
            r#"{"html_url":"http://pku-cs-cjw.top/docs/","source":{"branch":"gh-pages","path":"/"}}"#,
        ),
    ])
    .expect("a loopback server");
    let pages = Client::new(server.endpoints())
        .enable_pages(&mut session(), "octo-cat", "docs", &source("gh-pages", "/"))
        .unwrap();
    assert_eq!(pages.html_url, "http://pku-cs-cjw.top/docs/");
    let seen = server.seen();
    assert_eq!(seen[0].method, "POST");
    assert_eq!(seen[1].method, "GET");
}

#[test]
fn enabling_when_pages_is_on_but_unreadable_uses_the_computed_address() {
    let server = Server::start(vec![
        Canned::json(409, r#"{"message":"exists"}"#),
        Canned::json(404, r#"{"message":"Not Found"}"#),
    ])
    .expect("a loopback server");
    let pages = Client::new(server.endpoints())
        .enable_pages(&mut session(), "octo-cat", "docs", &source("gh-pages", "/"))
        .unwrap();
    assert_eq!(pages.html_url, "https://octo-cat.github.io/docs/");
    assert_eq!(pages.source, source("gh-pages", "/"));
}

#[test]
fn disabling_pages_sends_delete_and_treats_404_as_already_off() {
    let server = Server::start(vec![
        Canned::bytes(204, Vec::new()),
        Canned::json(404, r#"{"message":"Not Found"}"#),
    ])
    .expect("a loopback server");
    let client = Client::new(server.endpoints());
    client
        .disable_pages(&mut session(), "octo-cat", "docs")
        .unwrap();
    client
        .disable_pages(&mut session(), "octo-cat", "docs")
        .unwrap();
    let seen = server.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].method, "DELETE");
    assert_eq!(seen[0].path, "/repos/octo-cat/docs/pages");
    assert_eq!(seen[1].method, "DELETE");
    assert_eq!(seen[1].path, "/repos/octo-cat/docs/pages");
}

#[test]
fn disabling_pages_rejects_invalid_repo_before_request_and_propagates_forbidden() {
    let server = Server::start(vec![Canned::json(
        403,
        r#"{"message":"Must have admin rights"}"#,
    )])
    .expect("a loopback server");
    let client = Client::new(server.endpoints());

    let bad = client
        .disable_pages(&mut session(), "../bad", "docs")
        .unwrap_err();
    assert!(matches!(bad, GitHubError::NotFound), "{bad:?}");
    assert!(server.seen().is_empty());

    let forbidden = client
        .disable_pages(&mut session(), "octo-cat", "docs")
        .unwrap_err();
    assert!(
        matches!(&forbidden, GitHubError::Forbidden { message } if message.contains("admin")),
        "{forbidden:?}"
    );
}
