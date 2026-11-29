//! The two pushes that need the real `git push`: the pre-push hook runs only
//! there, so this is where Pica's push is checked against git itself. Opt-in
//! (`--features push-tests`): some machines' security monitors kill any
//! `git push`, so the default gate never builds or runs this file. See
//! CONTRIBUTING.md.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use pica_git::{GitConfig, GitEnv, PublishOutcome, PublishRequest, Publisher, Repo};
use support::{NAME, Sandbox, Trap, never_cancelled, write};

/// Pica's git as the system `git`, with no stand-in.
fn real_config(sandbox: &Sandbox) -> GitConfig {
    GitConfig::new("git", GitEnv::from_vars(sandbox.vars()))
}

/// A plain `git push`, which runs the pre-push hook unless told not to.
fn real_push(sandbox: &Sandbox, dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("push")
        .args(args)
        .current_dir(dir)
        .env_clear()
        .envs(sandbox.vars())
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn a_real_push_runs_the_pre_push_hook_and_pica_push_does_not() {
    let sandbox = Sandbox::new();
    let work = sandbox.seeded_clone(NAME);
    let (trap, program) = Trap::new(&sandbox, "pre-push");
    fs::copy(&program, work.join(".git/hooks/pre-push")).unwrap();
    write(&work, "control.md", "c\n");
    sandbox.raw(&work, &["add", "--all"]);
    sandbox.raw(&work, &["commit", "-q", "-m", "control"]);
    // The control: plain git runs the pre-push hook here.
    real_push(&sandbox, &work, &["-q", "origin", "main"]);
    assert!(trap.ran(), "the pre-push hook must be live");
    trap.reset();

    write(&work, "笔记 🙂.md", "n\n");
    let cancel = never_cancelled();
    let repo = Repo::discover(&real_config(&sandbox), &work, &cancel)
        .unwrap()
        .unwrap();
    repo.stage(&[PathBuf::from("笔记 🙂.md")], &cancel).unwrap();
    repo.commit("local", &cancel).unwrap();
    let plan = repo.push_plan(&cancel).unwrap();
    repo.push(&plan, &cancel, None).unwrap();
    assert!(!trap.ran(), "Pica's push must not run the pre-push hook");
    assert_eq!(sandbox.remote_head(), sandbox.head(&work));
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
