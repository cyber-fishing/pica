//! The publish push that needs the real `git push`. Opt-in
//! (`--features push-tests`): some machines' security monitors kill any
//! `git push`, so the default gate never builds or runs this file. See
//! CONTRIBUTING.md.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod support;

use pica_git::{GitConfig, GitEnv, PublishOutcome, PublishRequest, Publisher};
use support::{Sandbox, never_cancelled, write};

/// Pica's git as the system `git`, with no stand-in.
fn real_config(sandbox: &Sandbox) -> GitConfig {
    GitConfig::new("git", GitEnv::from_vars(sandbox.vars()))
}

#[test]
fn a_publish_through_real_git_lands_one_commit_on_the_branch() {
    let sandbox = Sandbox::new();
    let site = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    write(site.path(), "index.html", "<h1>首页</h1>");
    let url = sandbox.remote.to_str().unwrap();
    let publisher = Publisher::new(real_config(&sandbox));
    let request = PublishRequest {
        site: site.path(),
        cache: cache.path(),
        url,
        branch: "gh-pages",
        subdir: None,
        replace_history: false,
    };
    let cancel = never_cancelled();
    let plan = publisher.plan(&request, &cancel, None).unwrap();
    let PublishOutcome::Published(done) = publisher.push(&plan, &cancel, None).unwrap() else {
        panic!("expected a publish");
    };
    assert_eq!(
        sandbox.raw(&sandbox.remote, &["rev-parse", "gh-pages"]),
        done.commit
    );
    assert_eq!(
        sandbox.raw(&sandbox.remote, &["rev-list", "--count", "gh-pages"]),
        "1"
    );
}
