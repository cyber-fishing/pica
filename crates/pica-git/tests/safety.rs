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

/// Plain git run in `work` must run the hostile setting (the control), then
/// Pica's operations must not.
struct Trap {
    marker: PathBuf,
}

impl Trap {
    fn new(sandbox: &Sandbox, name: &str) -> (Self, PathBuf) {
        let marker = sandbox.dir.path().join(format!("ran-{name}"));
        let program = script(
            sandbox.dir.path(),
            &format!("trap-{name}"),
            &format!("echo \"$0\" >> '{}'\ncat", marker.display()),
        );
        (Self { marker }, program)
    }

    fn ran(&self) -> bool {
        self.marker.exists()
    }

    fn reset(&self) {
        fs::remove_file(&self.marker).ok();
    }
}

#[test]
fn hooks_in_the_repository_never_run() {
    let sandbox = Sandbox::new();
    let work = sandbox.seeded_clone(NAME);
    let hooks = work.join(".git/hooks");
    let mut traps = Vec::new();
    for hook in [
        "pre-commit",
        "commit-msg",
        "post-commit",
        "post-merge",
        "pre-push",
    ] {
        let (trap, program) = Trap::new(&sandbox, hook);
        fs::copy(&program, hooks.join(hook)).unwrap();
        traps.push(trap);
    }
    // The control: plain git runs the commit hooks here.
    write(&work, "control.md", "c\n");
    sandbox.raw(&work, &["add", "--all"]);
    sandbox.raw(&work, &["commit", "-q", "-m", "control"]);
    assert!(traps[0].ran() && traps[2].ran(), "the hooks must be live");
    for trap in &traps {
        trap.reset();
    }
    sandbox.raw(&work, &["push", "-q"]);
    assert!(traps[4].ran(), "the pre-push hook must be live");
    traps[4].reset();

    let second = sandbox.clone_remote("second");
    write(&second, "r.md", "remote\n");
    sandbox.raw(&second, &["add", "--all"]);
    sandbox.raw(&second, &["commit", "-q", "-m", "remote"]);
    sandbox.raw(&second, &["push", "-q"]);

    let repo = sandbox.repo(&work);
    let cancel = never_cancelled();
    repo.pull(&cancel).unwrap();
    write(&work, "笔记 🙂.md", "n\n");
    repo.stage(&[PathBuf::from("笔记 🙂.md")], &cancel).unwrap();
    repo.commit("local", &cancel).unwrap();
    let plan = repo.push_plan(&cancel).unwrap();
    repo.push(&plan, &cancel).unwrap();
    assert_eq!(sandbox.remote_head(), sandbox.head(&work));
    for trap in &traps {
        assert!(!trap.ran(), "{} ran", trap.marker.display());
    }
}

#[test]
fn a_repository_clean_filter_is_refused_and_never_runs() {
    let sandbox = Sandbox::new();
    let work = sandbox.seeded_clone(NAME);
    let (trap, program) = Trap::new(&sandbox, "filter");
    write(&work, ".gitattributes", "*.md filter=evil\n");
    sandbox.raw(
        &work,
        &["config", "filter.evil.clean", program.to_str().unwrap()],
    );
    // The control: plain git runs the filter when staging.
    write(&work, "n.md", "n\n");
    sandbox.raw(&work, &["add", "n.md"]);
    assert!(trap.ran(), "the filter must be live");
    sandbox.raw(&work, &["reset", "-q"]);
    trap.reset();

    let repo = sandbox.repo(&work);
    let cancel = never_cancelled();
    let error = repo.status(&cancel).unwrap_err();
    assert!(
        matches!(&error, GitError::UnsafeRepoConfig { key } if key == "filter.evil.clean"),
        "{error}"
    );
    let staged = repo.stage(&[PathBuf::from("n.md")], &cancel);
    assert!(matches!(staged, Err(GitError::UnsafeRepoConfig { .. })));
    let diff = repo.diff(
        Path::new("n.md"),
        pica_git::DiffSide::Unstaged,
        true,
        &cancel,
    );
    assert!(matches!(diff, Err(GitError::UnsafeRepoConfig { .. })));
    assert!(!trap.ran(), "the clean filter ran");
}

#[test]
fn a_repository_credential_helper_is_refused_and_never_runs() {
    let sandbox = Sandbox::new();
    let work = sandbox.seeded_clone(NAME);
    let (trap, program) = Trap::new(&sandbox, "credential");
    sandbox.raw(
        &work,
        &[
            "config",
            "credential.helper",
            &format!("!{}", program.display()),
        ],
    );
    let repo = sandbox.repo(&work);
    let cancel = never_cancelled();
    assert!(matches!(
        repo.pull(&cancel),
        Err(GitError::UnsafeRepoConfig { .. })
    ));
    assert!(matches!(
        repo.push_plan(&cancel),
        Err(GitError::UnsafeRepoConfig { .. })
    ));
    assert!(!trap.ran(), "the credential helper ran");
}

#[test]
fn the_users_global_credential_helper_is_not_a_repository_setting() {
    let sandbox = Sandbox::new();
    let work = sandbox.seeded_clone(NAME);
    fs::write(
        sandbox.home.join(".gitconfig"),
        "[credential]\n\thelper = store\n",
    )
    .unwrap();
    let repo = sandbox.repo(&work);
    repo.status(&never_cancelled()).unwrap();
}

#[test]
fn a_remote_name_that_looks_like_an_option_is_refused() {
    let sandbox = Sandbox::new();
    let work = sandbox.seeded_clone(NAME);
    sandbox.raw(&work, &["config", "branch.main.remote", "--upload-pack=x"]);
    let repo = sandbox.repo(&work);
    let error = repo.push_plan(&never_cancelled()).unwrap_err();
    assert!(
        matches!(error, GitError::UnsafeRepoConfig { .. }),
        "{error}"
    );
}
