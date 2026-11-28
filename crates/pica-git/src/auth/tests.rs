use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;

use tempfile::TempDir;

use super::*;
use crate::env::GitEnv;
use crate::run::GitConfig;

const TOKEN: &str = "ghp_CANARY_TOKEN_0123456789";
const ASKPASS: &str = "/opt/pica/pica";

fn auth() -> HttpsAuth {
    HttpsAuth::github_token(SecretString::from(TOKEN), PathBuf::from(ASKPASS))
}

fn fetch(dir: &Path) -> Call<'_> {
    Call::new(dir, Kind::Network, ["fetch", "--quiet"])
}

fn texts(args: &[OsString]) -> Vec<String> {
    args.iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect()
}

fn env_of<'c>(call: &'c Call<'_>, name: &str) -> Option<&'c OsStr> {
    call.env
        .iter()
        .find(|(key, _)| key.as_os_str() == OsStr::new(name))
        .map(|(_, value)| value.as_os_str())
}

/// A repository in a fresh folder, with `config` set in it and an
/// isolated HOME. The folder is returned so it lives as long as the repo.
fn repo_with(config: &[(&str, &str)]) -> (TempDir, Repo) {
    let dir = tempfile::tempdir().expect("temp dir");
    let home = dir.path().join("home");
    std::fs::create_dir(&home).expect("home");
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .args(args)
            .current_dir(dir.path())
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", &home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .expect("run git");
        assert!(output.status.success(), "git {args:?}");
    };
    git(&["init", "--quiet", "-b", "main"]);
    for &(key, value) in config {
        git(&["config", key, value]);
    }
    let env = GitEnv::from_vars([
        ("PATH".into(), std::env::var_os("PATH").unwrap_or_default()),
        ("HOME".into(), home.into()),
        ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
    ]);
    let repo = Repo::discover(&GitConfig::new("git", env), dir.path(), &CancelToken::new())
        .expect("discover")
        .expect("a repository");
    (dir, repo)
}

mod hosts;

#[test]
fn github_token_auth_uses_the_fixed_username() {
    assert_eq!(auth().username, "x-access-token");
}

#[test]
fn an_https_call_gets_the_neutral_config_and_the_askpass_environment() {
    let dir = tempfile::tempdir().expect("dir");
    let call = apply(
        fetch(dir.path()),
        "https://github.com/o/r.git",
        Some(&auth()),
    );
    assert_eq!(
        texts(&call.args),
        [
            "-c",
            "credential.helper=",
            "-c",
            "core.askPass=",
            "-c",
            "http.followRedirects=false",
            "fetch",
            "--no-recurse-submodules",
            "--quiet"
        ]
    );
    assert_eq!(env_of(&call, "GIT_ASKPASS"), Some(OsStr::new(ASKPASS)));
    assert_eq!(env_of(&call, ASKPASS_MODE_ENV), Some(OsStr::new("1")));
    assert_eq!(
        env_of(&call, ASKPASS_USERNAME_ENV),
        Some(OsStr::new("x-access-token"))
    );
    assert_eq!(env_of(&call, ASKPASS_PASSWORD_ENV), Some(OsStr::new(TOKEN)));
    assert_eq!(env_of(&call, "GIT_TERMINAL_PROMPT"), Some(OsStr::new("0")));
}

#[test]
fn only_the_subcommands_that_take_the_submodule_option_get_it() {
    let dir = tempfile::tempdir().expect("dir");
    let wired = |args: &[&str]| {
        let call = Call::new(dir.path(), Kind::Network, args.iter().copied());
        texts(&apply(call, "https://github.com/o/r.git", Some(&auth())).args)
    };
    let fetched = wired(&["fetch", "--quiet"]);
    assert_eq!(
        fetched[6..],
        ["fetch", "--no-recurse-submodules", "--quiet"]
    );
    let pulled = wired(&["pull", "--quiet"]);
    assert_eq!(pulled[6..], ["pull", "--no-recurse-submodules", "--quiet"]);
    let pushed = wired(&["push", "--quiet"]);
    assert_eq!(pushed[6..], ["push", "--recurse-submodules=no", "--quiet"]);
    let listed = wired(&["ls-remote", "--get-url"]);
    assert_eq!(listed[6..], ["ls-remote", "--get-url"]);
}

#[test]
fn the_token_is_in_the_environment_and_never_in_the_arguments() {
    let dir = tempfile::tempdir().expect("dir");
    let call = apply(
        fetch(dir.path()),
        "https://github.com/o/r.git",
        Some(&auth()),
    );
    assert!(texts(&call.args).iter().all(|arg| !arg.contains(TOKEN)));
}

#[test]
fn a_cjk_and_spaced_username_reaches_the_environment_intact() {
    let dir = tempfile::tempdir().expect("dir");
    let mut auth = auth();
    auth.username = "用户 笔记🙂".to_owned();
    let call = apply(fetch(dir.path()), "https://github.com/o/r.git", Some(&auth));
    assert_eq!(
        env_of(&call, ASKPASS_USERNAME_ENV),
        Some(OsStr::new("用户 笔记🙂"))
    );
}

#[test]
fn remotes_that_are_not_https_and_calls_without_auth_are_left_alone() {
    let dir = tempfile::tempdir().expect("dir");
    for url in [
        "git@github.com:o/r.git",
        "ssh://git@github.com/o/r.git",
        "/srv/remote.git",
        "file:///srv/r.git",
        "http://example.invalid/r.git",
        "https:/example.invalid",
    ] {
        let call = apply(fetch(dir.path()), url, Some(&auth()));
        assert_eq!(texts(&call.args), ["fetch", "--quiet"], "{url}");
        assert!(call.env.is_empty(), "{url}");
    }
    let call = apply(fetch(dir.path()), "https://example.invalid/r.git", None);
    assert_eq!(texts(&call.args), ["fetch", "--quiet"]);
    assert!(call.env.is_empty());
}

#[test]
fn the_debug_output_never_shows_the_token() {
    let shown = format!("{:?}", auth());
    assert!(!shown.contains(TOKEN), "{shown}");
}

#[test]
fn a_push_to_an_https_remote_is_wired() {
    let (_dir, repo) = repo_with(&[("remote.origin.url", "https://github.com/o/r.git")]);
    let push = repo.call(Kind::Network, ["push", "--quiet"]);
    let call = repo
        .apply_push_auth(push, "origin", Some(&auth()), &CancelToken::new())
        .expect("wire");
    let args = texts(&call.args);
    assert_eq!(
        args[..6],
        [
            "-c",
            "credential.helper=",
            "-c",
            "core.askPass=",
            "-c",
            "http.followRedirects=false"
        ]
    );
    assert_eq!(args[6..], ["push", "--recurse-submodules=no", "--quiet"]);
    assert!(args.iter().all(|arg| !arg.contains(TOKEN)), "{args:?}");
    assert_eq!(env_of(&call, ASKPASS_PASSWORD_ENV), Some(OsStr::new(TOKEN)));
}

#[test]
fn an_ssh_remote_gets_no_askpass_environment() {
    let (_dir, repo) = repo_with(&[("remote.origin.url", "git@example.invalid:o/r.git")]);
    let push = repo.call(Kind::Network, ["push", "--quiet"]);
    let call = repo
        .apply_push_auth(push, "origin", Some(&auth()), &CancelToken::new())
        .expect("wire");
    assert!(call.env.is_empty());
    assert_eq!(texts(&call.args), ["push", "--quiet"]);
}

#[test]
fn a_push_is_judged_by_its_push_url_and_insteadof_rewrites_count() {
    let (_local, local) = repo_with(&[
        ("remote.origin.url", "https://example.invalid/o/r.git"),
        ("remote.origin.pushurl", "/srv/local.git"),
    ]);
    let push = local.call(Kind::Network, ["push", "--quiet"]);
    let call = local
        .apply_push_auth(push, "origin", Some(&auth()), &CancelToken::new())
        .expect("wire");
    assert!(
        env_of(&call, ASKPASS_MODE_ENV).is_none(),
        "a local push URL"
    );

    let (_mirror, mirror) = repo_with(&[
        ("remote.origin.url", "https://example.invalid/o/r.git"),
        ("url./srv/mirror/.insteadOf", "https://example.invalid/"),
    ]);
    let push = mirror.call(Kind::Network, ["push", "--quiet"]);
    let call = mirror
        .apply_push_auth(push, "origin", Some(&auth()), &CancelToken::new())
        .expect("wire");
    assert!(
        env_of(&call, ASKPASS_MODE_ENV).is_none(),
        "rewritten to a path"
    );
}

#[test]
fn a_push_to_a_remote_git_does_not_know_is_left_alone() {
    let (_dir, repo) = repo_with(&[("remote.origin.url", "https://example.invalid/o/r.git")]);
    let push = repo.call(Kind::Network, ["push", "--quiet"]);
    let call = repo
        .apply_push_auth(push, "nosuch", Some(&auth()), &CancelToken::new())
        .expect("wire");
    assert!(call.env.is_empty());
    assert_eq!(texts(&call.args), ["push", "--quiet"]);
}

#[test]
fn a_fetch_follows_the_branch_upstream_remote() {
    let (_https, tracking) = repo_with(&[
        ("remote.origin.url", "/srv/origin.git"),
        ("remote.up.url", "https://github.com/o/r.git"),
        ("branch.main.remote", "up"),
        ("branch.main.merge", "refs/heads/main"),
    ]);
    let call = tracking
        .apply_fetch_auth(fetch_for(&tracking), Some(&auth()), &CancelToken::new())
        .expect("wire");
    assert_eq!(env_of(&call, ASKPASS_MODE_ENV), Some(OsStr::new("1")));

    let (_local, local) = repo_with(&[
        ("remote.origin.url", "/srv/origin.git"),
        ("remote.up.url", "https://up.example.invalid/r.git"),
        ("branch.main.remote", "origin"),
        ("branch.main.merge", "refs/heads/main"),
    ]);
    let call = local
        .apply_fetch_auth(fetch_for(&local), Some(&auth()), &CancelToken::new())
        .expect("wire");
    assert!(call.env.is_empty(), "the tracked remote is local");
}

#[test]
fn a_fetch_with_no_remote_or_a_local_upstream_is_left_alone() {
    let (_none, bare) = repo_with(&[]);
    let call = bare
        .apply_fetch_auth(fetch_for(&bare), Some(&auth()), &CancelToken::new())
        .expect("no remote is not an error here");
    assert!(call.env.is_empty());

    let (_dot, local) = repo_with(&[
        ("branch.main.remote", "."),
        ("branch.main.merge", "refs/heads/main"),
    ]);
    let call = local
        .apply_fetch_auth(fetch_for(&local), Some(&auth()), &CancelToken::new())
        .expect("wire");
    assert!(call.env.is_empty(), "a local upstream is not HTTPS");
}

fn fetch_for(repo: &Repo) -> Call<'_> {
    repo.call(Kind::Network, ["fetch", "--quiet"])
}
