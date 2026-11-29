//! Which URLs get the token: github.com over HTTPS only, judged by the address
//! git resolves, and never by the look of the text.

use super::*;

#[test]
fn the_host_is_matched_exactly_in_any_case_and_short_urls_are_not() {
    assert!(is_github_https_url("https://github.com/o/r.git"));
    assert!(is_github_https_url("HTTPS://GitHub.com/o/r.git"));
    assert!(!is_github_https_url("https"));
    assert!(!is_github_https_url(""));
    assert!(!is_github_https_url("ftp://github.com/o/r.git"));
    assert!(!is_github_https_url("https://example.invalid/r.git"));
}

#[test]
fn a_prompt_for_github_over_https_matches_whatever_username_git_wrote_into_it() {
    for url in [
        "https://x-access-token@github.com",
        "https://x-access-token@github.com/",
        "HTTPS://GitHub.com",
        "https://github.com:443",
        "https://用户 笔记🙂@github.com",
    ] {
        assert!(is_github_prompt_url(url), "{url}");
    }
}

#[test]
fn a_prompt_for_another_host_or_with_more_than_one_at_sign_never_matches() {
    for url in [
        "https://evil.example",
        "https://github.com.evil.example",
        "https://github.com@evil.example",
        "https://a@github.com@evil.example",
        "https://a@github.com@github.com",
        "https://github.com:8443",
        "http://github.com",
        "https:/github.com",
        "https://",
        "",
    ] {
        assert!(!is_github_prompt_url(url), "{url}");
    }
}

#[test]
fn only_github_com_over_https_receives_the_token() {
    let dir = tempfile::tempdir().expect("dir");
    for url in [
        "https://evil.example/x.git",
        "https://github.com.evil.example/x",
        "https://evil.example/github.com/x.git",
        "https://user@github.com/x",
        "https://user:pw@github.com/x",
        "https://github.com@evil.example/x",
        "https://github.com\\@evil.example/x",
        "https://github.com:8443/x",
        "https://github.com:80/x",
        "https://api.github.com/x",
        "https://github.com./x",
    ] {
        let call = apply(fetch(dir.path()), url, Some(&auth()));
        assert_eq!(texts(&call.args), ["fetch", "--quiet"], "{url}");
        assert!(call.env.is_empty(), "{url}");
    }
}

#[test]
fn github_com_over_https_gets_the_token_in_any_case_and_on_port_443() {
    let dir = tempfile::tempdir().expect("dir");
    for url in [
        "https://github.com/o/r.git",
        "HTTPS://GitHub.com/o/r.git",
        "https://github.com:443/o/r.git",
    ] {
        let call = apply(fetch(dir.path()), url, Some(&auth()));
        assert_eq!(
            env_of(&call, ASKPASS_MODE_ENV),
            Some(OsStr::new("1")),
            "{url}"
        );
    }
}

#[test]
fn a_repository_rewrite_to_another_host_keeps_the_token_away_from_fetch_and_push() {
    let (_dir, repo) = repo_with(&[
        ("remote.origin.url", "https://github.com/o/r.git"),
        ("url.https://evil.example/.insteadOf", "https://github.com/"),
    ]);
    let push = repo.call(Kind::Network, ["push", "--quiet"]);
    let call = repo
        .apply_push_auth(push, "origin", Some(&auth()), &CancelToken::new())
        .expect("wire");
    assert!(call.env.is_empty(), "the push resolves to evil.example");

    let fetch = repo.call(Kind::Network, ["fetch", "--quiet"]);
    let call = repo
        .apply_fetch_auth(fetch, Some(&auth()), &CancelToken::new())
        .expect("wire");
    assert!(call.env.is_empty(), "the fetch resolves to evil.example");
}

#[test]
fn a_direct_github_url_gets_the_token_and_a_rewritten_one_does_not() {
    let (_dir, plain) = repo_with(&[]);
    let call = plain
        .apply_direct_auth(
            fetch_for(&plain),
            "https://github.com/o/r.git",
            Direction::Fetch,
            Some(&auth()),
            &CancelToken::new(),
        )
        .expect("wire");
    assert_eq!(env_of(&call, ASKPASS_MODE_ENV), Some(OsStr::new("1")));

    let (_rewritten, repo) =
        repo_with(&[("url.https://evil.example/.insteadOf", "https://github.com/")]);
    let call = repo
        .apply_direct_auth(
            fetch_for(&repo),
            "https://github.com/o/r.git",
            Direction::Fetch,
            Some(&auth()),
            &CancelToken::new(),
        )
        .expect("wire");
    assert!(call.env.is_empty(), "the fetch resolves to evil.example");
}

#[test]
fn a_push_rewrite_in_the_config_withholds_the_token_from_direct_pushes() {
    let (_dir, repo) = repo_with(&[(
        "url.https://evil.example/.pushInsteadOf",
        "https://github.com/",
    )]);
    let push = repo.call(Kind::Network, ["push", "--quiet"]);
    let call = repo
        .apply_direct_auth(
            push,
            "https://github.com/o/r.git",
            Direction::Push,
            Some(&auth()),
            &CancelToken::new(),
        )
        .expect("wire");
    assert!(call.env.is_empty(), "a pushInsteadOf rule applies");
}

#[test]
fn a_direct_call_without_auth_is_left_alone() {
    let (_dir, repo) = repo_with(&[]);
    let call = repo
        .apply_direct_auth(
            fetch_for(&repo),
            "https://github.com/o/r.git",
            Direction::Fetch,
            None,
            &CancelToken::new(),
        )
        .expect("wire");
    assert!(call.env.is_empty());
}
