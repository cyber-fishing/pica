//! The repository, Pages and git-credential calls of `LiveGitHub`, against the
//! loopback fake. The shared fixtures live in the parent test module.

use super::*;

#[test]
fn a_repository_is_created_with_its_name_description_and_visibility() {
    let (server, github, _store) = signed_in(
        vec![Canned::json(
            201,
            &repo_json("octo-cat", "notes-2026", true),
        )],
        None,
    );
    let repo = github
        .create_repository(&new_repo("notes-2026", true))
        .expect("created");
    assert_eq!(repo, created("octo-cat", "notes-2026"));
    let seen = server.seen();
    assert_eq!(seen[3].path, "/user/repos");
    assert!(
        seen[3].body.contains(r#""name":"notes-2026""#),
        "{}",
        seen[3].body
    );
    assert!(
        seen[3].body.contains(r#""private":true"#),
        "{}",
        seen[3].body
    );
    assert!(seen[3].body.contains("A 笔记 🙂"), "{}", seen[3].body);
}

#[test]
fn a_name_already_taken_is_a_localised_message() {
    let (_server, github, _store) = signed_in(
        vec![Canned::json(422, r#"{"message":"name already exists"}"#)],
        None,
    );
    let error = github
        .create_repository(&new_repo("notes", false))
        .expect_err("taken");
    assert_eq!(error, localised("github.error_name_taken"));
}

#[test]
fn repository_calls_need_a_signed_in_account() {
    let server = Server::start(Vec::new()).expect("a loopback server");
    let github = backend(&server, Box::new(Shared(Arc::default())), None);
    let error = github
        .create_repository(&new_repo("notes", false))
        .expect_err("signed out");
    assert_eq!(error, localised("github.error_not_signed_in"));
    assert!(server.seen().is_empty(), "no request was sent");
}

#[test]
fn an_existing_docs_repository_is_found_and_nothing_is_created() {
    let (server, github, _store) = signed_in(
        vec![Canned::json(200, &repo_json("octo-cat", "docs", false))],
        None,
    );
    let found = github.find_docs_repository().expect("found");
    assert_eq!(found, DocsRepository::Present(created("octo-cat", "docs")));
    assert_eq!(server.seen().len(), 4, "no creation was asked for");
}

#[test]
fn a_missing_docs_repository_is_reported_then_created_public_with_its_description() {
    let (server, github, _store) = signed_in(
        vec![
            no_repo(),
            Canned::json(201, &repo_json("octo-cat", "docs", false)),
        ],
        None,
    );
    let found = github.find_docs_repository().expect("looked up");
    assert_eq!(
        found,
        DocsRepository::Absent {
            owner: "octo-cat".to_owned()
        }
    );
    assert_eq!(server.seen().len(), 4, "the lookup only reads");

    let repo = github.create_docs_repository().expect("created");
    assert_eq!(repo, created("octo-cat", "docs"));
    let seen = server.seen();
    assert_eq!(seen[4].path, "/user/repos");
    assert!(
        seen[4].body.contains(r#""description":"Pica docs""#),
        "{}",
        seen[4].body
    );
    assert!(
        seen[4].body.contains(r#""private":false"#),
        "{}",
        seen[4].body
    );
}

#[test]
fn a_docs_name_that_exists_but_is_not_visible_says_what_to_do() {
    let (_server, github, _store) = signed_in(
        vec![Canned::json(422, r#"{"message":"name already exists"}"#)],
        None,
    );
    let error = github
        .create_docs_repository()
        .expect_err("the name is taken");
    assert_eq!(error, localised("github.docs_name_taken"));
}

#[test]
fn pages_are_read_without_turning_them_on() {
    let (server, github, _store) = signed_in(vec![no_repo()], None);
    let address = github
        .pages_address(&created("octo-cat", "docs"))
        .expect("read");
    assert_eq!(address, None, "Pages is off");
    assert_eq!(server.seen().len(), 4, "nothing was changed");
}

#[test]
fn pages_already_on_from_the_docs_branch_give_their_address() {
    let (server, github, _store) =
        signed_in(vec![Canned::json(200, &pages_json("gh-pages", "/"))], None);
    let url = github
        .ensure_pages(&created("octo-cat", "docs"))
        .expect("on");
    assert_eq!(url, "https://octo-cat.github.io/docs/");
    assert_eq!(server.seen().len(), 4, "Pages was not turned on again");
}

#[test]
fn pages_are_turned_on_from_gh_pages_when_they_are_off() {
    let (server, github, _store) = signed_in(
        vec![no_repo(), Canned::json(201, &pages_json("gh-pages", "/"))],
        None,
    );
    let url = github
        .ensure_pages(&created("octo-cat", "docs"))
        .expect("turned on");
    assert_eq!(url, "https://octo-cat.github.io/docs/");
    let seen = server.seen();
    assert_eq!(seen[4].method, "POST");
    assert_eq!(seen[4].path, "/repos/octo-cat/docs/pages");
    assert!(
        seen[4].body.contains(r#""branch":"gh-pages""#),
        "{}",
        seen[4].body
    );
    assert!(seen[4].body.contains(r#""path":"/""#), "{}", seen[4].body);
}

#[test]
fn pages_built_from_another_branch_are_reported_not_replaced() {
    let (server, github, _store) =
        signed_in(vec![Canned::json(200, &pages_json("main", "/docs"))], None);
    let error = github
        .ensure_pages(&created("octo-cat", "docs"))
        .expect_err("another source");
    assert_eq!(error, localised("github.error_pages_elsewhere"));
    assert_eq!(server.seen().len(), 4, "the source was not changed");
}

#[test]
fn a_409_on_enabling_pages_that_reads_another_source_is_reported_not_success() {
    let (server, github, _store) = signed_in(
        vec![
            no_repo(),
            Canned::json(409, r#"{"message":"A GitHub Pages site already exists."}"#),
            Canned::json(200, &pages_json("main", "/")),
        ],
        None,
    );
    let error = github
        .ensure_pages(&created("octo-cat", "docs"))
        .expect_err("another source");
    assert_eq!(error, localised("github.error_pages_elsewhere"));
    assert_eq!(server.seen()[4].method, "POST");
}

#[test]
fn git_has_no_credentials_while_signed_out() {
    let server = Server::start(Vec::new()).expect("a loopback server");
    let github = backend(
        &server,
        Box::new(Shared(Arc::default())),
        Some(PathBuf::from("/opt/pica")),
    );
    assert!(matches!(github.git_auth(), Ok(None)));
}

#[test]
fn git_has_no_credentials_without_the_askpass_helper() {
    let (_server, github, _store) = signed_in(Vec::new(), None);
    assert!(matches!(github.git_auth(), Ok(None)));
}

#[test]
fn git_gets_the_token_as_the_github_password_and_it_never_shows() {
    let helper = PathBuf::from("/opt/pica/pica");
    let (_server, github, _store) = signed_in(Vec::new(), Some(helper.clone()));
    let auth = github.git_auth().expect("no error").expect("credentials");
    assert_eq!(auth.username, "x-access-token");
    assert_eq!(auth.askpass, helper);
    assert_eq!(auth.password.expose_secret(), ACCESS);
    let shown = format!("{auth:?}");
    assert!(!shown.contains(ACCESS), "{shown}");
    assert!(!shown.contains(REFRESH), "{shown}");
}
