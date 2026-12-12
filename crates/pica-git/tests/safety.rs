//! Credentials, hung or unauthenticated remotes, hostile repository config
//! and the single-writer rule. No real network is involved: remotes are local
//! paths, closed local ports or a stand-in ssh script.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod support;

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use pica_git::testing::push_shim;
use pica_git::{
    CancelToken, GitConfig, GitEnv, GitError, PublishOutcome, PublishRequest, Publisher, Repo,
    Timeouts,
};
use support::{NAME, Sandbox, Trap, never_cancelled, script, write};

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

/// A sandbox whose publisher talks to an "ssh" that is the script `body`.
fn with_ssh(body: &str) -> (Sandbox, PathBuf, PathBuf, GitConfig) {
    let sandbox = Sandbox::new();
    let site = sandbox.dir.path().join("site");
    let cache = sandbox.dir.path().join("cache");
    write(&site, "index.html", "<h1>页</h1>");
    let ssh = script(sandbox.dir.path(), "fake-ssh", body);
    let mut vars = sandbox.vars();
    vars.push(("GIT_SSH_COMMAND".into(), ssh.into()));
    let config = GitConfig::new(push_shim(), GitEnv::from_vars(vars));
    (sandbox, site, cache, config)
}

fn request<'a>(site: &'a Path, cache: &'a Path, url: &'a str) -> PublishRequest<'a> {
    PublishRequest {
        site,
        cache,
        url,
        branch: "gh-pages",
        subdir: None,
        replace_history: false,
    }
}

fn discover(config: &GitConfig, work: &Path) -> Repo {
    Repo::discover(config, work, &never_cancelled())
        .unwrap()
        .unwrap()
}

#[test]
fn a_full_workflow_writes_no_credential_anywhere() {
    let sandbox = Sandbox::new();
    let site = sandbox.dir.path().join("site");
    let cache = sandbox.dir.path().join("cache");
    write(&site, "index.html", "<h1>页</h1>\n");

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
    let config = GitConfig::new(push_shim(), GitEnv::from_vars(vars));
    let publisher = Publisher::new(config);
    let url = sandbox.remote.to_str().unwrap().to_owned();
    let cancel = never_cancelled();

    let plan = publisher
        .plan(&request(&site, &cache, &url), &cancel, None)
        .unwrap();
    assert!(matches!(
        publisher.push(&plan, &cancel, None).unwrap(),
        PublishOutcome::Published(_)
    ));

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

    assert_eq!(
        repo.origin_url(&cancel).unwrap().as_deref(),
        Some("https://***@127.0.0.1:9/r.git")
    );
    let exists = repo
        .add_origin("https://example.com/other.git", &cancel)
        .unwrap_err();
    assert!(matches!(exists, GitError::OriginExists(_)), "{exists}");
    assert!(!format!("{exists} / {exists:?}").contains(CANARY));

    let remote_err = repo.publish_remote_url(&cancel).unwrap_err();
    assert!(
        matches!(remote_err, GitError::CredentialsInUrl),
        "{remote_err}"
    );
    assert!(!format!("{remote_err} / {remote_err:?}").contains(CANARY));

    let site = sandbox.dir.path().join("site");
    let cache = sandbox.dir.path().join("cache");
    write(&site, "index.html", "<h1>页</h1>");
    let plan_err = Publisher::new(sandbox.config())
        .plan(&request(&site, &cache, &url), &cancel, None)
        .unwrap_err();
    assert!(matches!(plan_err, GitError::CredentialsInUrl), "{plan_err}");
    assert!(!format!("{plan_err} / {plan_err:?}").contains(CANARY));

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
    let (_sandbox, site, cache, config) =
        with_ssh("echo 'git@example.invalid: Permission denied (publickey).' >&2\nexit 255");
    let publisher = Publisher::new(config);
    let error = publisher
        .plan(
            &request(&site, &cache, "ssh://git@example.invalid/r.git"),
            &never_cancelled(),
            None,
        )
        .unwrap_err();
    assert!(
        matches!(error, GitError::AuthenticationNeeded { .. }),
        "{error}"
    );
}

#[test]
fn a_hanging_remote_can_be_cancelled_and_times_out() {
    let (_sandbox, site, cache, config) = with_ssh("sleep 30");
    let publisher = Publisher::new(config.clone());
    let cancel = CancelToken::new();
    let remote = cancel.clone();
    let canceller = thread::spawn(move || {
        thread::sleep(Duration::from_millis(300));
        remote.cancel();
    });
    let started = Instant::now();
    let error = publisher
        .plan(
            &request(&site, &cache, "ssh://git@example.invalid/r.git"),
            &cancel,
            None,
        )
        .unwrap_err();
    canceller.join().unwrap();
    assert!(matches!(error, GitError::Cancelled), "{error}");
    assert!(started.elapsed() < Duration::from_secs(10));

    let impatient = Publisher::new(config.with_timeouts(Timeouts {
        network: Duration::from_millis(300),
        ..Timeouts::default()
    }));
    let req = request(&site, &cache, "ssh://git@example.invalid/r.git");
    let error = impatient.plan(&req, &never_cancelled(), None).unwrap_err();
    assert!(matches!(error, GitError::Timeout(_)), "{error}");
    // The write slot is free again after a failure.
    assert!(matches!(
        impatient.plan(&req, &never_cancelled(), None),
        Err(GitError::Timeout(_))
    ));
}

#[test]
fn only_one_write_runs_per_repository_even_across_handles() {
    let (_sandbox, site, cache, config) = with_ssh("sleep 30");
    let url = "ssh://git@example.invalid/r.git";
    let slow = Publisher::new(config.clone());
    let other = Publisher::new(config);
    let cancel = CancelToken::new();
    let remote = cancel.clone();
    let site_bg = site.clone();
    let cache_bg = cache.clone();
    let worker =
        thread::spawn(move || slow.plan(&request(&site_bg, &cache_bg, url), &remote, None));
    thread::sleep(Duration::from_millis(500));

    let req = request(&site, &cache, url);
    let busy = other.plan(&req, &never_cancelled(), None);
    assert!(matches!(busy, Err(GitError::Busy)), "{busy:?}");

    cancel.cancel();
    assert!(matches!(worker.join().unwrap(), Err(GitError::Cancelled)));

    // Reads are not writes, and the write slot is free again once cancelled.
    let clone_path = fs::read_dir(&cache)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let clone_repo = discover(
        &GitConfig::new(push_shim(), GitEnv::from_vars(_sandbox.vars())),
        &clone_path,
    );
    clone_repo.origin_url(&never_cancelled()).unwrap();
    clone_repo
        .add_origin("https://example.com/r.git", &never_cancelled())
        .unwrap();
}

#[test]
fn repository_config_cannot_run_programs_on_a_remote_check() {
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
    repo.publish_remote_url(&never_cancelled()).unwrap();
    assert!(
        !marker.exists(),
        "Pica's remote lookup ran the repository's fsmonitor"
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

    let site = sandbox.dir.path().join("site");
    let cache = sandbox.dir.path().join("cache");
    write(&site, "笔记 🙂.html", "<p>n</p>\n");
    let url = sandbox.remote.to_str().unwrap().to_owned();
    let publisher = Publisher::new(sandbox.config());
    let cancel = never_cancelled();
    let req = request(&site, &cache, &url);

    // Seed the private clone, then plant the live hook traps inside it.
    let _ = publisher.plan(&req, &cancel, None).unwrap();
    let clone_path = fs::read_dir(&cache)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let clone_hooks = clone_path.join(".git/hooks");
    fs::create_dir_all(&clone_hooks).unwrap();
    for hook in [
        "pre-commit",
        "commit-msg",
        "post-commit",
        "post-merge",
        "pre-push",
    ] {
        fs::copy(hooks.join(hook), clone_hooks.join(hook)).unwrap();
    }

    let plan = publisher.plan(&req, &cancel, None).unwrap();
    assert!(matches!(
        publisher.push(&plan, &cancel, None).unwrap(),
        PublishOutcome::Published(_)
    ));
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
    let error = repo.publish_remote_url(&cancel).unwrap_err();
    assert!(
        matches!(&error, GitError::UnsafeRepoConfig { key } if key == "filter.evil.clean"),
        "{error}"
    );
    let add_err = repo.replace_origin("https://example.com/r.git", &cancel);
    assert!(matches!(add_err, Err(GitError::UnsafeRepoConfig { .. })));

    // Also refused in a private publish cache clone.
    let site = sandbox.dir.path().join("site");
    let cache = sandbox.dir.path().join("cache");
    write(&site, "index.html", "<h1>页</h1>");
    let url = sandbox.remote.to_str().unwrap().to_owned();
    let publisher = Publisher::new(sandbox.config());
    let req = request(&site, &cache, &url);
    let _ = publisher.plan(&req, &cancel, None).unwrap();
    let clone_path = fs::read_dir(&cache)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    sandbox.raw(
        &clone_path,
        &["config", "filter.evil.clean", program.to_str().unwrap()],
    );
    let clone_err = publisher.plan(&req, &cancel, None).unwrap_err();
    assert!(
        matches!(&clone_err, GitError::UnsafeRepoConfig { key } if key == "filter.evil.clean"),
        "{clone_err}"
    );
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
        repo.publish_remote_url(&cancel),
        Err(GitError::UnsafeRepoConfig { .. })
    ));
    assert!(matches!(
        repo.replace_origin("https://example.com/r.git", &cancel),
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
    repo.publish_remote_url(&never_cancelled()).unwrap();
}

#[test]
fn a_remote_url_that_looks_like_an_option_is_refused() {
    let sandbox = Sandbox::new();
    let work = sandbox.seeded_clone(NAME);
    let repo = sandbox.repo(&work);
    let cancel = never_cancelled();
    let error = repo.replace_origin("--upload-pack=x", &cancel).unwrap_err();
    assert!(
        matches!(error, GitError::InvalidPublishTarget(_)),
        "{error}"
    );

    let site = sandbox.dir.path().join("site");
    let cache = sandbox.dir.path().join("cache");
    write(&site, "index.html", "<h1>页</h1>");
    let error = Publisher::new(sandbox.config())
        .plan(&request(&site, &cache, "--upload-pack=x"), &cancel, None)
        .unwrap_err();
    assert!(
        matches!(error, GitError::InvalidPublishTarget(_)),
        "{error}"
    );
}
