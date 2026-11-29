//! Credentials through the askpass bridge, against real git. A pull and a
//! publish plan that carry a token leave no trace of it on disk, and an HTTPS
//! remote that refuses connections fails without showing it. Remotes are local
//! paths or a loopback address where nothing listens, and every change to a
//! remote is made by fetching: nothing here pushes. The push command is checked
//! in the crate's unit tests, which build it without running it.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod support;

use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};

use pica_git::{GitError, HttpsAuth, PublishRequest, Publisher, PullOutcome};
use secrecy::SecretString;
use support::{NAME, Sandbox, never_cancelled, write};

/// An obviously fake token, easy to search for in every file.
const TOKEN: &str = "ghp_CANARY_TOKEN_0123456789";

fn auth(sandbox: &Sandbox) -> HttpsAuth {
    HttpsAuth::github_token(SecretString::from(TOKEN), sandbox.dir.path().join("pica"))
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle.as_bytes())
}

/// Every file under `dir` whose bytes contain `needle`.
fn files_containing(dir: &Path, needle: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(&folder).expect("read folder") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                pending.push(path);
            } else if fs::read(&path).is_ok_and(|bytes| contains(&bytes, needle)) {
                found.push(path);
            }
        }
    }
    found
}

/// An HTTPS address on loopback where nothing listens, so connecting is
/// refused at once and no request is ever sent.
fn refused_url(path: &str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("address").port();
    drop(listener);
    format!("https://127.0.0.1:{port}/{path}")
}

/// Moves the sandbox remote's `main` to the one in `from` by fetching it.
fn fetch_into_remote(sandbox: &Sandbox, from: &Path) {
    let source = from.to_str().expect("utf-8");
    sandbox.raw(&sandbox.remote, &["fetch", "-q", source, "main:main"]);
}

/// A clone of the sandbox remote whose `main` has one commit. The commit is
/// fetched into the bare remote and then cloned, so nothing is pushed.
fn seeded(sandbox: &Sandbox, name: &str) -> PathBuf {
    let seed_name = format!("seed {name}");
    sandbox.raw(
        sandbox.dir.path(),
        &["init", "-q", "-b", "main", seed_name.as_str()],
    );
    let seed = sandbox.dir.path().join(&seed_name);
    sandbox.identify(&seed);
    write(&seed, "readme.md", "# 起点\n");
    sandbox.raw(&seed, &["add", "--all"]);
    sandbox.raw(&seed, &["commit", "-q", "-m", "seed"]);
    fetch_into_remote(sandbox, &seed);
    sandbox.clone_remote(name)
}

#[test]
fn a_pull_with_credentials_over_a_local_remote_works_and_leaves_no_token_behind() {
    let sandbox = Sandbox::new();
    let mine = seeded(&sandbox, NAME);
    let theirs = sandbox.clone_remote("theirs");
    write(&theirs, "new.md", "# 新页\n");
    sandbox.raw(&theirs, &["add", "--all"]);
    sandbox.raw(&theirs, &["commit", "-q", "-m", "theirs"]);
    fetch_into_remote(&sandbox, &theirs);

    let outcome = sandbox
        .repo(&mine)
        .pull(&never_cancelled(), Some(&auth(&sandbox)))
        .expect("pull");
    assert!(
        matches!(outcome, PullOutcome::FastForwarded { commits: 1, .. }),
        "{outcome:?}"
    );
    assert!(!sandbox.home.join(".git-credentials").exists());
    assert!(files_containing(sandbox.dir.path(), TOKEN).is_empty());
}

#[test]
fn an_https_pull_that_cannot_connect_fails_and_never_shows_or_stores_the_token() {
    let sandbox = Sandbox::new();
    let mine = seeded(&sandbox, NAME);
    let url = refused_url("o/r.git");
    sandbox.raw(&mine, &["remote", "set-url", "origin", url.as_str()]);

    let error = sandbox
        .repo(&mine)
        .pull(&never_cancelled(), Some(&auth(&sandbox)))
        .expect_err("nothing listens");
    assert!(matches!(error, GitError::Failed { .. }), "{error:?}");
    assert!(!error.to_string().contains(TOKEN), "{error}");
    assert!(files_containing(sandbox.dir.path(), TOKEN).is_empty());
}

#[test]
fn a_publish_plan_with_credentials_over_a_local_remote_leaves_no_token_behind() {
    let sandbox = Sandbox::new();
    let site = sandbox.dir.path().join("site 站点🙂");
    write(&site, "index.html", "<h1>页</h1>\n");
    let cache = sandbox.dir.path().join("cache");
    let url = sandbox.remote.to_str().expect("utf-8").to_owned();
    let request = PublishRequest {
        site: &site,
        cache: &cache,
        url: &url,
        branch: "gh-pages",
        subdir: None,
        replace_history: false,
    };

    let plan = Publisher::new(sandbox.config())
        .plan(&request, &never_cancelled(), Some(&auth(&sandbox)))
        .expect("plan");
    assert_eq!(plan.added, ["index.html"]);
    assert!(plan.base.is_none(), "the remote has no gh-pages branch");
    assert!(files_containing(sandbox.dir.path(), TOKEN).is_empty());
}

#[test]
fn an_https_publish_plan_that_cannot_connect_fails_and_never_shows_or_stores_the_token() {
    let sandbox = Sandbox::new();
    let site = sandbox.dir.path().join("site 站点🙂");
    write(&site, "index.html", "<h1>页</h1>\n");
    let cache = sandbox.dir.path().join("cache");
    let url = refused_url("o/r.git");
    let request = PublishRequest {
        site: &site,
        cache: &cache,
        url: &url,
        branch: "gh-pages",
        subdir: None,
        replace_history: false,
    };

    let error = Publisher::new(sandbox.config())
        .plan(&request, &never_cancelled(), Some(&auth(&sandbox)))
        .expect_err("nothing listens");
    assert!(matches!(error, GitError::Failed { .. }), "{error:?}");
    assert!(!error.to_string().contains(TOKEN), "{error}");
    assert!(files_containing(sandbox.dir.path(), TOKEN).is_empty());
}

#[test]
fn the_debug_output_of_the_credentials_never_shows_the_token() {
    let sandbox = Sandbox::new();
    let shown = format!("{:?}", auth(&sandbox));
    assert!(!shown.contains(TOKEN), "{shown}");
}
