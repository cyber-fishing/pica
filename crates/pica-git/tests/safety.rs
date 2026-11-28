//! Credentials, hung or unauthenticated remotes, hostile repository config
//! and the single-writer rule. No real network is involved: remotes are local
//! paths, closed local ports or a stand-in ssh script.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod support;

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use pica_git::{CancelToken, GitConfig, GitEnv, GitError, Repo, Timeouts};
use support::{NAME, Sandbox, never_cancelled, write};

const CANARY: &str = "CANARY-5f1c9e-secret";

fn files_under(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files_under(&path, out);
        } else {
            out.push(path);
        }
    }
}

fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// A sandbox whose clone `work` talks to an "ssh" that is the script `body`.
fn with_ssh(body: &str) -> (Sandbox, PathBuf, GitConfig) {
    let sandbox = Sandbox::new();
    let work = sandbox.seeded_clone(NAME);
    sandbox.raw(
        &work,
        &[
            "remote",
            "set-url",
            "origin",
            "ssh://git@example.invalid/r.git",
        ],
    );
    let ssh = script(sandbox.dir.path(), "fake-ssh", body);
    let mut vars = sandbox.vars();
    vars.push(("GIT_SSH_COMMAND".into(), ssh.into()));
    let config = GitConfig::new("git", GitEnv::from_vars(vars));
    (sandbox, work, config)
}

fn discover(config: &GitConfig, work: &Path) -> Repo {
    Repo::discover(config, work, &never_cancelled())
        .unwrap()
        .unwrap()
}

#[test]
fn a_full_workflow_writes_no_credential_anywhere() {
    let sandbox = Sandbox::new();
    let work = sandbox.seeded_clone(NAME);
    let second = sandbox.clone_remote("second");
    write(&second, "r.md", "remote\n");
    sandbox.raw(&second, &["add", "--all"]);
    sandbox.raw(&second, &["commit", "-q", "-m", "remote"]);
    sandbox.raw(&second, &["push", "-q"]);

    // Secrets and redirections in the parent environment must not reach git.
    let mut vars = sandbox.vars();
    for name in [
        "GITHUB_TOKEN",
        "GH_TOKEN",
        "GIT_ASKPASS",
        "SSH_ASKPASS",
        "GIT_PASSWORD",
    ] {
        vars.push((name.into(), CANARY.into()));
    }
    let config = GitConfig::new("git", GitEnv::from_vars(vars));
    let repo = discover(&config, &work);
    let cancel = never_cancelled();

    repo.pull(&cancel).unwrap();
    write(&work, "local.md", "local\n");
    repo.stage(&[PathBuf::from("local.md")], &cancel).unwrap();
    repo.commit("local", &cancel).unwrap();
    let plan = repo.push_plan(&cancel).unwrap();
    repo.push(&plan, &cancel).unwrap();

    let mut files = Vec::new();
    files_under(sandbox.dir.path(), &mut files);
    for file in files {
        let bytes = fs::read(&file).unwrap();
        assert!(
            !String::from_utf8_lossy(&bytes).contains(CANARY),
            "{} contains a credential",
            file.display()
        );
    }
    let mut home = Vec::new();
    files_under(&sandbox.home, &mut home);
    assert!(home.is_empty(), "git wrote into HOME: {home:?}");
}

#[test]
fn urls_with_secrets_are_hidden_in_every_surface() {
    let sandbox = Sandbox::new();
    let work = sandbox.seeded_clone(NAME);
    let url = format!("https://alice:{CANARY}@127.0.0.1:9/r.git");
    sandbox.raw(&work, &["remote", "set-url", "origin", &url]);
    let repo = sandbox.repo(&work);
    let cancel = never_cancelled();

    let status = repo.status(&cancel).unwrap();
    assert_eq!(status.remotes[0].url, "https://***@127.0.0.1:9/r.git");
    let plan = repo.push_plan(&cancel).unwrap();
    assert!(!plan.url.contains(CANARY), "{}", plan.url);

    let error = repo.push(&plan, &cancel).unwrap_err();
    let shown = format!("{error} / {error:?} / {plan:?} / {status:?}");
    assert!(!shown.contains(CANARY), "{shown}");
    let pull = repo.pull(&cancel).unwrap_err();
    assert!(!format!("{pull} / {pull:?}").contains(CANARY));

    // What the user configured stays exactly where it was; nothing else got it.
    let mut files = Vec::new();
    files_under(&work.join(".git"), &mut files);
    for file in files {
        if file.file_name().is_some_and(|name| name == "config") {
            continue;
        }
        let text = String::from_utf8_lossy(&fs::read(&file).unwrap()).into_owned();
        assert!(!text.contains(CANARY), "{} leaked", file.display());
    }
}

#[test]
fn unavailable_credentials_say_to_sign_in_in_a_terminal() {
    let (_sandbox, work, config) =
        with_ssh("echo 'git@example.invalid: Permission denied (publickey).' >&2\nexit 255");
    let repo = discover(&config, &work);
    let cancel = never_cancelled();
    let pull = repo.pull(&cancel).unwrap_err();
    assert!(
        matches!(pull, GitError::AuthenticationNeeded { .. }),
        "{pull}"
    );
}

#[test]
fn a_hanging_remote_can_be_cancelled_and_times_out() {
    let (_sandbox, work, config) = with_ssh("sleep 30");
    let repo = discover(&config, &work);
    let cancel = CancelToken::new();
    let remote = cancel.clone();
    let canceller = thread::spawn(move || {
        thread::sleep(Duration::from_millis(300));
        remote.cancel();
    });
    let started = Instant::now();
    let error = repo.pull(&cancel).unwrap_err();
    canceller.join().unwrap();
    assert!(matches!(error, GitError::Cancelled), "{error}");
    assert!(started.elapsed() < Duration::from_secs(10));

    let impatient = config.with_timeouts(Timeouts {
        network: Duration::from_millis(300),
        ..Timeouts::default()
    });
    let repo = discover(&impatient, &work);
    let error = repo.pull(&never_cancelled()).unwrap_err();
    assert!(matches!(error, GitError::Timeout(_)), "{error}");
    // The write slot is free again after a failure.
    assert!(matches!(
        repo.pull(&never_cancelled()),
        Err(GitError::Timeout(_))
    ));
}

#[test]
fn only_one_write_runs_per_repository_even_across_handles() {
    let (_sandbox, work, config) = with_ssh("sleep 30");
    let slow = discover(&config, &work);
    let other = discover(&config, &work);
    let cancel = CancelToken::new();
    let remote = cancel.clone();
    let worker = thread::spawn(move || slow.pull(&remote));
    thread::sleep(Duration::from_millis(500));

    write(&work, "n.md", "n\n");
    let busy = other.stage(&[PathBuf::from("n.md")], &never_cancelled());
    assert!(matches!(busy, Err(GitError::Busy)), "{busy:?}");
    // Reads are not writes.
    other.status(&never_cancelled()).unwrap();

    cancel.cancel();
    assert!(matches!(worker.join().unwrap(), Err(GitError::Cancelled)));
    other
        .stage(&[PathBuf::from("n.md")], &never_cancelled())
        .unwrap();
}

#[test]
fn repository_config_cannot_run_programs_on_a_status_check() {
    let sandbox = Sandbox::new();
    let work = sandbox.seeded_clone(NAME);
    let marker = sandbox.dir.path().join("ran");
    let hook = script(
        sandbox.dir.path(),
        "fsmonitor",
        &format!("touch '{}'\nprintf 0", marker.display()),
    );
    sandbox.raw(&work, &["config", "core.fsmonitor", hook.to_str().unwrap()]);

    // The control: plain git does run the configured program.
    sandbox.raw(&work, &["status", "--porcelain"]);
    assert!(marker.exists(), "the test repository must be hostile");
    fs::remove_file(&marker).unwrap();

    let repo = sandbox.repo(&work);
    repo.status(&never_cancelled()).unwrap();
    assert!(
        !marker.exists(),
        "Pica's status ran the repository's fsmonitor"
    );
}

#[test]
fn a_missing_git_executable_is_reported_plainly() {
    let sandbox = Sandbox::new();
    let vars: Vec<(OsString, OsString)> = Vec::new();
    let config = GitConfig::new(
        sandbox.dir.path().join("no-such-git"),
        GitEnv::from_vars(vars),
    );
    let error = Repo::discover(&config, sandbox.dir.path(), &never_cancelled()).unwrap_err();
    assert!(matches!(error, GitError::GitNotFound), "{error}");
}
