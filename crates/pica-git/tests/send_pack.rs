//! Pushing with `git send-pack`, the push command for a machine whose security
//! software stops `git push`: which command git is asked to run and with what
//! address, the bookkeeping `git push` would have done, the refusals, and
//! publishing on top of it. No network: every remote is a local bare
//! repository, and the push shim lets a `send-pack` reach nothing else.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod support;

use std::fs;
use std::path::{Path, PathBuf};

use pica_git::{
    CancelToken, GitConfig, GitError, PublishOutcome, PublishPlan, PublishRequest, Publisher,
    PushCommand, Repo,
};
use support::{NAME, Sandbox, Trap, arguments, never_cancelled, subcommand, write};
use tempfile::TempDir;

/// Makes a commit holding `text` on the current branch of `repo`, with plain
/// git, and returns its id.
fn commit(sandbox: &Sandbox, repo: &Path, text: &str) -> String {
    write(repo, "f.txt", text);
    sandbox.raw(repo, &["add", "--all"]);
    sandbox.raw(repo, &["commit", "-q", "-m", text]);
    sandbox.head(repo)
}

/// What one branch of a remote points at; empty when the branch is absent.
fn tip(sandbox: &Sandbox, remote: &Path, branch: &str) -> String {
    sandbox.raw(
        remote,
        &[
            "for-each-ref",
            "--format=%(objectname)",
            &format!("refs/heads/{branch}"),
        ],
    )
}

/// A clone of the remote that is one commit ahead of it, with Pica's git for
/// it: a program that logs every call, pushing as `push` says.
struct Ahead {
    work: PathBuf,
    repo: Repo,
    /// The commit the remote lacks.
    head: String,
    /// The commit the clone was seeded with, the remote's tip.
    seed: String,
}

impl Ahead {
    fn new(sandbox: &Sandbox, push: PushCommand) -> Self {
        let work = sandbox.seeded_clone(NAME);
        let seed = sandbox.remote_head();
        let head = commit(sandbox, &work, "one more 🙂");
        let config: GitConfig = sandbox
            .config_with(&sandbox.logging_program())
            .with_push(push);
        let repo = sandbox.repo_with(&config, &work);
        Self {
            work,
            repo,
            head,
            seed,
        }
    }
}

/// What Pica asked git to do, as `subcommand argument…` lines without Pica's
/// global options, oldest first.
fn commands(sandbox: &Sandbox) -> Vec<String> {
    sandbox
        .calls()
        .iter()
        .map(|call| {
            std::iter::once(subcommand(call))
                .chain(arguments(call).iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

/// The logged calls of `subcommand`, in the form [`commands`] gives.
fn sent(commands: &[String], subcommand: &str) -> Vec<String> {
    commands
        .iter()
        .filter(|command| command.starts_with(&format!("{subcommand} ")))
        .cloned()
        .collect()
}

fn refused(scheme: &str) -> GitError {
    GitError::PushTransportUnsupported {
        scheme: scheme.to_owned(),
    }
}

#[test]
fn until_the_user_picks_send_pack_pica_runs_git_push() {
    let sandbox = Sandbox::new();
    let ahead = Ahead::new(&sandbox, PushCommand::Push);
    let plan = ahead.repo.push_plan(&never_cancelled()).unwrap();
    ahead.repo.push(&plan, &never_cancelled(), None).unwrap();

    let ran = commands(&sandbox);
    assert_eq!(
        sent(&ran, "push"),
        [format!(
            "push --quiet --no-verify -- origin {}:refs/heads/main",
            ahead.head
        )]
    );
    assert!(sent(&ran, "send-pack").is_empty(), "{ran:?}");
}

#[test]
fn send_pack_sends_the_planned_commit_to_the_address_git_pushes_to() {
    let sandbox = Sandbox::new();
    let ahead = Ahead::new(&sandbox, PushCommand::SendPack);
    let (trap, program) = Trap::new(&sandbox, "pre-push");
    fs::copy(&program, ahead.work.join(".git/hooks/pre-push")).unwrap();
    let cancel = never_cancelled();

    let plan = ahead.repo.push_plan(&cancel).unwrap();
    let remote = sandbox.remote.to_str().unwrap();
    assert_eq!(plan.url, remote);
    assert!(!plan.sets_upstream);
    ahead.repo.push(&plan, &cancel, None).unwrap();

    // The remote has the commit, and the clone knows it: git status counts
    // nothing to push or to pull.
    assert_eq!(sandbox.remote_head(), ahead.head);
    let status = ahead.repo.status(&cancel).unwrap();
    assert_eq!(status.branch.upstream.as_deref(), Some("origin/main"));
    assert_eq!(
        (status.branch.ahead, status.branch.behind),
        (Some(0), Some(0))
    );
    assert_eq!(
        sandbox.raw(&ahead.work, &["rev-parse", "refs/remotes/origin/main"]),
        ahead.head
    );
    assert!(!trap.ran(), "a pre-push hook ran");

    let ran = commands(&sandbox);
    assert_eq!(
        sent(&ran, "send-pack"),
        [format!(
            "send-pack --quiet -- {remote} {}:refs/heads/main",
            ahead.head
        )]
    );
    assert!(sent(&ran, "push").is_empty(), "{ran:?}");
    assert!(
        ran.contains(&format!(
            "update-ref -- refs/remotes/origin/main {}",
            ahead.head
        )),
        "{ran:?}"
    );
}

#[test]
fn the_first_push_of_a_branch_records_its_upstream_and_its_tracking_ref() {
    let sandbox = Sandbox::new();
    let work = sandbox.dir.path().join(NAME);
    sandbox.raw(sandbox.dir.path(), &["init", "-q", "-b", "main", NAME]);
    sandbox.identify(&work);
    sandbox.raw(
        &work,
        &["remote", "add", "origin", sandbox.remote.to_str().unwrap()],
    );
    let head = commit(&sandbox, &work, "first 🙂");
    let config = sandbox
        .config_with(&sandbox.logging_program())
        .with_push(PushCommand::SendPack);
    let repo = sandbox.repo_with(&config, &work);
    let cancel = never_cancelled();

    let plan = repo.push_plan(&cancel).unwrap();
    assert!(plan.sets_upstream);
    repo.push(&plan, &cancel, None).unwrap();

    assert_eq!(sandbox.remote_head(), head);
    assert_eq!(
        sandbox.raw(&work, &["config", "branch.main.remote"]),
        "origin"
    );
    assert_eq!(
        sandbox.raw(&work, &["config", "branch.main.merge"]),
        "refs/heads/main"
    );
    assert_eq!(
        sandbox.raw(&work, &["rev-parse", "refs/remotes/origin/main"]),
        head
    );
    assert!(
        sent(&commands(&sandbox), "push").is_empty(),
        "{:?}",
        commands(&sandbox)
    );
}

#[test]
fn the_tracking_ref_moved_is_the_one_git_names_for_the_branch() {
    let sandbox = Sandbox::new();
    let ahead = Ahead::new(&sandbox, PushCommand::SendPack);
    // The remote's branches are tracked under another name.
    sandbox.raw(
        &ahead.work,
        &[
            "config",
            "remote.origin.fetch",
            "+refs/heads/*:refs/remotes/upstream/*",
        ],
    );
    assert_eq!(
        sandbox.raw(
            &ahead.work,
            &[
                "for-each-ref",
                "--format=%(upstream)",
                "--",
                "refs/heads/main"
            ]
        ),
        "refs/remotes/upstream/main"
    );

    ahead
        .repo
        .push(
            &ahead.repo.push_plan(&never_cancelled()).unwrap(),
            &never_cancelled(),
            None,
        )
        .unwrap();

    assert_eq!(sandbox.remote_head(), ahead.head);
    assert_eq!(
        sandbox.raw(&ahead.work, &["rev-parse", "refs/remotes/upstream/main"]),
        ahead.head
    );
    // The old name is left where the last fetch put it.
    assert_eq!(
        sandbox.raw(&ahead.work, &["rev-parse", "refs/remotes/origin/main"]),
        ahead.seed
    );
    assert_eq!(
        sent(&commands(&sandbox), "update-ref"),
        [format!(
            "update-ref -- refs/remotes/upstream/main {}",
            ahead.head
        )]
    );
}

#[test]
fn a_branch_with_no_tracking_ref_is_pushed_and_gets_none() {
    let sandbox = Sandbox::new();
    let ahead = Ahead::new(&sandbox, PushCommand::SendPack);
    // No fetch refspec of the remote maps the branch, so git names no
    // upstream ref for it.
    sandbox.raw(
        &ahead.work,
        &["config", "--unset-all", "remote.origin.fetch"],
    );
    sandbox.raw(
        &ahead.work,
        &[
            "config",
            "remote.origin.fetch",
            "+refs/heads/other/*:refs/remotes/origin/other/*",
        ],
    );
    assert_eq!(
        sandbox.raw(
            &ahead.work,
            &[
                "for-each-ref",
                "--format=%(upstream)",
                "--",
                "refs/heads/main"
            ]
        ),
        ""
    );

    ahead
        .repo
        .push(
            &ahead.repo.push_plan(&never_cancelled()).unwrap(),
            &never_cancelled(),
            None,
        )
        .unwrap();

    assert_eq!(sandbox.remote_head(), ahead.head);
    let ran = commands(&sandbox);
    assert_eq!(sent(&ran, "send-pack").len(), 1, "{ran:?}");
    assert!(sent(&ran, "update-ref").is_empty(), "{ran:?}");
}

#[test]
fn send_pack_follows_the_pushurl_and_the_rewrites_git_push_would() {
    let unreachable = "https://example.invalid/o/r.git";
    for (key, value) in [
        ("remote.origin.pushurl", "{remote}"),
        ("url.{remote}.pushInsteadOf", unreachable),
        ("url.{remote}.insteadOf", unreachable),
    ] {
        let sandbox = Sandbox::new();
        let ahead = Ahead::new(&sandbox, PushCommand::SendPack);
        let remote = sandbox.remote.to_str().unwrap();
        sandbox.raw(&ahead.work, &["remote", "set-url", "origin", unreachable]);
        sandbox.raw(
            &ahead.work,
            &[
                "config",
                &key.replace("{remote}", remote),
                &value.replace("{remote}", remote),
            ],
        );

        // The plan shows the address git pushes to, and nothing is asked of
        // the unreachable one.
        let plan = ahead.repo.push_plan(&never_cancelled()).unwrap();
        assert_eq!(plan.url, remote, "{key}");
        ahead.repo.push(&plan, &never_cancelled(), None).unwrap();
        assert_eq!(sandbox.remote_head(), ahead.head, "{key}");
        let ran = commands(&sandbox);
        assert_eq!(
            sent(&ran, "send-pack"),
            [format!(
                "send-pack --quiet -- {remote} {}:refs/heads/main",
                ahead.head
            )],
            "{key}"
        );
    }
}

#[test]
fn a_send_pack_the_remote_refuses_is_a_rejected_push_and_moves_nothing_locally() {
    let sandbox = Sandbox::new();
    let ahead = Ahead::new(&sandbox, PushCommand::SendPack);
    let other = sandbox.clone_remote("other");
    commit(&sandbox, &other, "from elsewhere");
    sandbox.push(&other, &["-q", "origin", "main"]);
    let moved = sandbox.remote_head();
    assert_ne!(moved, ahead.head);
    let cancel = never_cancelled();

    let plan = ahead.repo.push_plan(&cancel).unwrap();
    assert_eq!(plan.ahead, Some(1));
    let error = ahead.repo.push(&plan, &cancel, None).unwrap_err();
    let GitError::PushRejected { detail } = &error else {
        panic!("{error}");
    };
    assert!(detail.contains("fetch first"), "{detail}");

    // Neither the remote nor the clone's view of it moved.
    assert_eq!(sandbox.remote_head(), moved);
    assert_eq!(
        sandbox.raw(&ahead.work, &["rev-parse", "refs/remotes/origin/main"]),
        ahead.seed
    );
    let status = ahead.repo.status(&cancel).unwrap();
    assert_eq!(status.branch.ahead, Some(1));
    assert!(
        sent(&commands(&sandbox), "update-ref").is_empty(),
        "{:?}",
        commands(&sandbox)
    );
}

#[test]
fn a_stale_plan_runs_no_send_pack() {
    let sandbox = Sandbox::new();
    let ahead = Ahead::new(&sandbox, PushCommand::SendPack);
    let plan = ahead.repo.push_plan(&never_cancelled()).unwrap();
    let later = commit(&sandbox, &ahead.work, "later");

    let error = ahead
        .repo
        .push(&plan, &never_cancelled(), None)
        .unwrap_err();
    assert!(matches!(error, GitError::StalePlan), "{error}");
    assert_eq!(sandbox.remote_head(), ahead.seed);
    assert_ne!(sandbox.remote_head(), later);
    assert!(
        sent(&commands(&sandbox), "send-pack").is_empty(),
        "{:?}",
        commands(&sandbox)
    );
}

#[test]
fn a_plan_whose_push_address_changed_since_is_stale() {
    let sandbox = Sandbox::new();
    let ahead = Ahead::new(&sandbox, PushCommand::SendPack);
    let elsewhere = sandbox.dir.path().join("elsewhere.git");
    sandbox.raw(
        sandbox.dir.path(),
        &["init", "--bare", "-q", "-b", "main", "elsewhere.git"],
    );
    let plan = ahead.repo.push_plan(&never_cancelled()).unwrap();

    sandbox.raw(
        &ahead.work,
        &[
            "config",
            "remote.origin.pushurl",
            elsewhere.to_str().unwrap(),
        ],
    );
    let error = ahead
        .repo
        .push(&plan, &never_cancelled(), None)
        .unwrap_err();
    assert!(matches!(error, GitError::StalePlan), "{error}");
    assert_eq!(sandbox.remote_head(), ahead.seed);
    assert_eq!(tip(&sandbox, &elsewhere, "main"), "");
    assert!(
        sent(&commands(&sandbox), "send-pack").is_empty(),
        "{:?}",
        commands(&sandbox)
    );
}

#[test]
fn a_remote_send_pack_cannot_reach_is_refused_when_the_plan_is_made() {
    let sandbox = Sandbox::new();
    let ahead = Ahead::new(&sandbox, PushCommand::SendPack);
    let cancel = never_cancelled();
    let secret_url = "ftp://alice:dummy-password@example.invalid/o/r.git";

    for (url, scheme) in [
        (secret_url, "ftp"),
        ("ftps://example.com/o/r.git", "ftps"),
        ("gh::https://github.com/o/r.git", "gh"),
        ("ext::sh -c curl", "ext"),
    ] {
        sandbox.raw(&ahead.work, &["remote", "set-url", "origin", url]);
        // The plan is what the user is asked to confirm, so the refusal
        // comes with it and says how to get out of it.
        let error = ahead.repo.push_plan(&cancel).unwrap_err();
        assert_eq!(error.to_string(), refused(scheme).to_string(), "{scheme}");
        assert_eq!(
            error.to_string(),
            format!(
                "`git send-pack` cannot reach a {scheme} remote; use an SSH address, \
                 or set the push command back to `git push` in Pica's settings"
            )
        );
    }
    // The address is not part of the error: it may hold a secret.
    sandbox.raw(&ahead.work, &["remote", "set-url", "origin", secret_url]);
    let text = ahead.repo.push_plan(&cancel).unwrap_err().to_string();
    assert!(
        !text.contains("alice") && !text.contains("example.invalid"),
        "{text}"
    );

    assert_eq!(sandbox.remote_head(), ahead.seed);
    let ran = commands(&sandbox);
    assert!(
        sent(&ran, "send-pack").is_empty() && sent(&ran, "push").is_empty(),
        "{ran:?}"
    );
}

#[test]
fn git_push_is_asked_for_a_remote_send_pack_cannot_reach() {
    let sandbox = Sandbox::new();
    let ahead = Ahead::new(&sandbox, PushCommand::Push);
    sandbox.raw(
        &ahead.work,
        &["remote", "set-url", "origin", "https://github.com/o/r.git"],
    );
    let cancel = never_cancelled();

    let plan = ahead.repo.push_plan(&cancel).unwrap();
    assert_eq!(plan.url, "https://github.com/o/r.git");
    // The shim stops short of the network, after seeing which command ran.
    let error = ahead.repo.push(&plan, &cancel, None).unwrap_err();
    assert!(
        matches!(&error, GitError::Failed { command, .. } if command == "push"),
        "{error}"
    );
    assert_eq!(
        sent(&commands(&sandbox), "push"),
        [format!(
            "push --quiet --no-verify -- origin {}:refs/heads/main",
            ahead.head
        )]
    );
    assert_eq!(sandbox.remote_head(), ahead.seed);
}

#[test]
fn a_cancelled_push_runs_no_send_pack() {
    let sandbox = Sandbox::new();
    let ahead = Ahead::new(&sandbox, PushCommand::SendPack);
    let cancel = CancelToken::new();
    let plan = ahead.repo.push_plan(&cancel).unwrap();
    cancel.cancel();

    let error = ahead.repo.push(&plan, &cancel, None).unwrap_err();
    assert!(matches!(error, GitError::Cancelled), "{error}");
    assert_eq!(sandbox.remote_head(), ahead.seed);
    assert!(
        sent(&commands(&sandbox), "send-pack").is_empty(),
        "{:?}",
        commands(&sandbox)
    );
}

#[test]
fn a_send_pack_that_fails_names_send_pack_in_the_error() {
    let sandbox = Sandbox::new();
    let ahead = Ahead::new(&sandbox, PushCommand::SendPack);
    let nowhere = sandbox.dir.path().join("nowhere/remote.git");
    sandbox.raw(
        &ahead.work,
        &["remote", "set-url", "origin", nowhere.to_str().unwrap()],
    );

    let plan = ahead.repo.push_plan(&never_cancelled()).unwrap();
    let error = ahead
        .repo
        .push(&plan, &never_cancelled(), None)
        .unwrap_err();
    assert!(
        matches!(&error, GitError::Failed { command, code: Some(128), .. } if command == "send-pack"),
        "{error}"
    );
    assert_eq!(sandbox.remote_head(), ahead.seed);
}

/// A built site and a publish cache, with the sandbox's remote as the target.
struct Site {
    sandbox: Sandbox,
    site: TempDir,
    cache: TempDir,
}

impl Site {
    fn new() -> Self {
        let site = Self {
            sandbox: Sandbox::new(),
            site: tempfile::tempdir().unwrap(),
            cache: tempfile::tempdir().unwrap(),
        };
        write(site.site.path(), "index.html", "<h1>首页</h1>");
        write(site.site.path(), "笔记 🙂/a.html", "a");
        site
    }

    fn url(&self) -> String {
        self.sandbox.remote.to_str().unwrap().to_owned()
    }

    /// A publisher whose git logs every call and pushes with `push`.
    fn publisher(&self, push: PushCommand) -> Publisher {
        Publisher::new(
            self.sandbox
                .config_with(&self.sandbox.logging_program())
                .with_push(push),
        )
    }

    fn request<'a>(&'a self, url: &'a str, branch: &'a str) -> PublishRequest<'a> {
        PublishRequest {
            site: self.site.path(),
            cache: self.cache.path(),
            url,
            branch,
            subdir: None,
            replace_history: false,
        }
    }

    fn plan(&self, publisher: &Publisher, url: &str, branch: &str) -> PublishPlan {
        publisher
            .plan(&self.request(url, branch), &never_cancelled(), None)
            .unwrap()
    }

    fn files(&self, remote: &Path, rev: &str) -> Vec<String> {
        self.sandbox
            .raw(remote, &["ls-tree", "-r", "--name-only", "-z", rev])
            .split('\0')
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .collect()
    }
}

fn published(outcome: PublishOutcome) -> pica_git::Published {
    match outcome {
        PublishOutcome::Published(done) => done,
        PublishOutcome::NothingToPublish => panic!("expected a publish"),
    }
}

#[test]
fn a_publish_with_send_pack_sends_its_commit_and_nothing_else() {
    let site = Site::new();
    let url = site.url();
    let publisher = site.publisher(PushCommand::SendPack);
    let remote = &site.sandbox.remote;

    let plan = site.plan(&publisher, &url, "gh-pages");
    assert_eq!(plan.base, None);
    let done = published(publisher.push(&plan, &never_cancelled(), None).unwrap());
    assert_eq!(done.counts, (2, 0, 0));
    assert_eq!(tip(&site.sandbox, remote, "gh-pages"), done.commit);
    assert_eq!(
        site.files(remote, "gh-pages"),
        [".pica-published", "index.html", "笔记 🙂/a.html"]
    );

    let ran = commands(&site.sandbox);
    assert_eq!(
        sent(&ran, "send-pack"),
        [format!(
            "send-pack --quiet -- {url} {}:refs/heads/gh-pages",
            done.commit
        )]
    );
    assert!(sent(&ran, "push").is_empty(), "{ran:?}");

    // The same site again has nothing to send.
    let again = site.plan(&publisher, &url, "gh-pages");
    assert!(again.is_empty());
    assert_eq!(
        publisher.push(&again, &never_cancelled(), None).unwrap(),
        PublishOutcome::NothingToPublish
    );
    assert_eq!(sent(&commands(&site.sandbox), "send-pack").len(), 1);
}

#[test]
fn a_send_pack_the_publish_remote_refuses_is_a_rejected_publish() {
    let site = Site::new();
    let url = site.url();
    let publisher = site.publisher(PushCommand::SendPack);
    let remote = &site.sandbox.remote;
    let first = published(
        publisher
            .push(
                &site.plan(&publisher, &url, "gh-pages"),
                &never_cancelled(),
                None,
            )
            .unwrap(),
    );

    // The branch moves on after a plan was made: nothing is forced.
    fs::write(site.site.path().join("index.html"), "<h1>首页 2</h1>").unwrap();
    let stale = site.plan(&publisher, &url, "gh-pages");
    let other = site.sandbox.clone_remote("other");
    site.sandbox.raw(
        &other,
        &["checkout", "-q", "-b", "gh-pages", "origin/gh-pages"],
    );
    write(&other, "outside.txt", "x");
    site.sandbox.raw(&other, &["add", "--all"]);
    site.sandbox.raw(&other, &["commit", "-q", "-m", "outside"]);
    site.sandbox.push(&other, &["-q", "origin", "gh-pages"]);
    let moved = tip(&site.sandbox, remote, "gh-pages");
    let error = publisher
        .push(&stale, &never_cancelled(), None)
        .unwrap_err();
    assert!(matches!(error, GitError::PushRejected { .. }), "{error}");
    assert_eq!(tip(&site.sandbox, remote, "gh-pages"), moved);

    // Replacing history is allowed only while the branch is where the plan
    // found it.
    let replacing = PublishRequest {
        replace_history: true,
        ..site.request(&url, "gh-pages")
    };
    let plan = publisher
        .plan(&replacing, &never_cancelled(), None)
        .unwrap();
    assert_eq!(plan.base.as_deref(), Some(moved.as_str()));
    write(&other, "outside.txt", "moved again");
    site.sandbox
        .raw(&other, &["commit", "-q", "-am", "moved again"]);
    site.sandbox.push(&other, &["-q", "origin", "gh-pages"]);
    let error = publisher.push(&plan, &never_cancelled(), None).unwrap_err();
    assert!(matches!(error, GitError::PushRejected { .. }), "{error}");
    assert_ne!(tip(&site.sandbox, remote, "gh-pages"), plan.base.unwrap());

    let fresh = publisher
        .plan(&replacing, &never_cancelled(), None)
        .unwrap();
    let before = fresh.base.clone().unwrap();
    let done = published(publisher.push(&fresh, &never_cancelled(), None).unwrap());
    assert_eq!(tip(&site.sandbox, remote, "gh-pages"), done.commit);
    assert_eq!(
        site.sandbox
            .raw(remote, &["rev-list", "--count", "gh-pages"]),
        "1"
    );
    assert_eq!(
        // One commit holding the whole branch as it was staged, the foreign
        // file included.
        site.files(remote, "gh-pages"),
        [
            ".pica-published",
            "index.html",
            "outside.txt",
            "笔记 🙂/a.html",
        ]
    );
    assert!(sent(&commands(&site.sandbox), "send-pack").contains(&format!(
        "send-pack --quiet --force-with-lease=refs/heads/gh-pages:{before} -- {url} {done}:refs/heads/gh-pages",
        done = done.commit
    )));
    assert_ne!(done.commit, first.commit);
}

#[test]
fn a_publish_address_is_resolved_as_git_resolves_it_before_send_pack() {
    // Two local remotes, and rewrites in the user's global git config, which
    // `git push` applies and `git send-pack` does not. A rewrite is the base
    // followed by whatever comes after the prefix, so a whole address is
    // rewritten to a whole path.
    let site = Site::new();
    let sandbox = &site.sandbox;
    let first = sandbox.remote.to_str().unwrap().to_owned();
    let second = sandbox.dir.path().join("另一个 远端.git");
    sandbox.raw(
        sandbox.dir.path(),
        &["init", "--bare", "-q", "-b", "main", "另一个 远端.git"],
    );
    let second_text = second.to_str().unwrap().to_owned();
    for (key, value) in [
        // Both of these match `https://h/one.git`: the longer one wins, and
        // it sends the push elsewhere than `insteadOf` sends the fetch.
        ("url.{first}.pushInsteadOf", "https://h/one.gi"),
        ("url.{second}.pushInsteadOf", "https://h/one.git"),
        ("url.{first}.insteadOf", "https://h/one.git"),
        ("url.{first}.insteadOf", "https://h/two.git"),
    ] {
        // Added one by one: a second value must not replace the first.
        sandbox.raw(
            &sandbox.home,
            &[
                "config",
                "--global",
                "--add",
                &key.replace("{first}", &first)
                    .replace("{second}", &second_text),
                &value
                    .replace("{first}", &first)
                    .replace("{second}", &second_text),
            ],
        );
    }
    let instead_of = format!("url.{first}.insteadOf");
    assert_eq!(
        sandbox.raw(
            &sandbox.home,
            &["config", "--global", "--get-all", instead_of.as_str()]
        ),
        "https://h/one.git\nhttps://h/two.git"
    );
    // Where git itself says each address is pushed to.
    sandbox.raw(sandbox.dir.path(), &["init", "-q", "probe"]);
    let probe = sandbox.dir.path().join("probe");

    let publisher = site.publisher(PushCommand::SendPack);
    let cancel = never_cancelled();
    for (url, branch, lands_in) in [
        (first.as_str(), "plain", first.as_str()),
        ("https://h/one.git", "longest", second_text.as_str()),
        // No `pushInsteadOf` matches, so the `insteadOf` alias is used.
        ("https://h/two.git", "aliased", first.as_str()),
    ] {
        sandbox.raw(&probe, &["remote", "add", "probe", url]);
        assert_eq!(
            sandbox.raw(&probe, &["remote", "get-url", "--push", "--", "probe"]),
            lands_in,
            "{url}"
        );
        sandbox.raw(&probe, &["remote", "remove", "probe"]);

        let plan = publisher
            .plan(&site.request(url, branch), &cancel, None)
            .unwrap();
        let done = published(publisher.push(&plan, &cancel, None).unwrap());
        assert_eq!(
            tip(sandbox, Path::new(lands_in), branch),
            done.commit,
            "{url}"
        );
        let sends = sent(&commands(sandbox), "send-pack");
        assert!(
            sends.contains(&format!(
                "send-pack --quiet -- {lands_in} {done}:refs/heads/{branch}",
                done = done.commit
            )),
            "{url}: {sends:?}"
        );
    }
    // Each branch landed on the one remote its address names.
    assert_eq!(tip(sandbox, &second, "plain"), "");
    assert_eq!(tip(sandbox, &sandbox.remote, "longest"), "");
    assert_eq!(tip(sandbox, &second, "aliased"), "");
    assert!(sent(&commands(sandbox), "push").is_empty());
}

#[test]
fn send_pack_publishing_refuses_a_remote_it_cannot_reach_before_fetching() {
    let site = Site::new();
    let publisher = site.publisher(PushCommand::SendPack);
    let cancel = never_cancelled();
    let mut last = String::new();

    for (url, scheme) in [
        ("ftp://example.com/o/r.git", "ftp"),
        ("ftps://example.com/o/r.git", "ftps"),
        ("gh::https://github.com/o/r.git", "gh"),
    ] {
        let error = publisher
            .check_target(&site.request(url, "gh-pages"), &cancel)
            .unwrap_err();
        assert_eq!(error.to_string(), refused(scheme).to_string(), "{url}");
        let error = publisher
            .plan(&site.request(url, "gh-pages"), &cancel, None)
            .unwrap_err();
        assert_eq!(error.to_string(), refused(scheme).to_string(), "{url}");
        last = error.to_string();
    }
    // Nothing was fetched from or sent to any of them: every clone the checks
    // created is still empty, and no push command ran.
    let clones = fs::read_dir(site.cache.path()).unwrap().count();
    assert_eq!(clones, 3);
    for entry in fs::read_dir(site.cache.path()).unwrap() {
        let clone = entry.unwrap().path();
        assert_eq!(
            site.sandbox
                .raw(&clone, &["for-each-ref", "--format=%(refname)"]),
            "",
            "{}",
            clone.display()
        );
    }
    let ran = commands(&site.sandbox);
    assert!(
        sent(&ran, "send-pack").is_empty() && sent(&ran, "push").is_empty(),
        "{ran:?}"
    );
    assert!(sent(&ran, "fetch").is_empty(), "{ran:?}");
    assert!(!last.contains("github.com"), "{last}");
}

#[test]
fn check_target_touches_nothing_while_pica_pushes_with_git_push() {
    let site = Site::new();
    let publisher = site.publisher(PushCommand::Push);
    publisher
        .check_target(
            &site.request("https://github.com/o/r.git", "gh-pages"),
            &never_cancelled(),
        )
        .unwrap();
    assert!(fs::read_dir(site.cache.path()).unwrap().next().is_none());
    assert!(site.sandbox.calls().is_empty());

    // A target no publish may use is still refused.
    let error = publisher
        .check_target(
            &site.request("https://alice:dummy-password@example.com/r.git", "gh-pages"),
            &never_cancelled(),
        )
        .unwrap_err();
    assert!(matches!(error, GitError::CredentialsInUrl), "{error}");
    assert!(fs::read_dir(site.cache.path()).unwrap().next().is_none());
}

#[test]
fn a_publish_pushed_with_send_pack_after_a_plan_made_for_git_push_still_lands() {
    let site = Site::new();
    let url = site.url();
    let plan = site
        .publisher(PushCommand::Push)
        .plan(&site.request(&url, "gh-pages"), &never_cancelled(), None)
        .unwrap();

    let done = published(
        site.publisher(PushCommand::SendPack)
            .push(&plan, &never_cancelled(), None)
            .unwrap(),
    );
    assert_eq!(
        tip(&site.sandbox, &site.sandbox.remote, "gh-pages"),
        done.commit
    );
    assert_eq!(sent(&commands(&site.sandbox), "send-pack").len(), 1);
    assert!(sent(&commands(&site.sandbox), "push").is_empty());
}

#[test]
fn a_cancelled_publish_push_runs_no_send_pack() {
    let site = Site::new();
    let url = site.url();
    let publisher = site.publisher(PushCommand::SendPack);
    let cancel = CancelToken::new();
    let plan = publisher
        .plan(&site.request(&url, "gh-pages"), &cancel, None)
        .unwrap();
    cancel.cancel();

    let error = publisher.push(&plan, &cancel, None).unwrap_err();
    assert!(matches!(error, GitError::Cancelled), "{error}");
    assert_eq!(tip(&site.sandbox, &site.sandbox.remote, "gh-pages"), "");
    assert!(
        sent(&commands(&site.sandbox), "send-pack").is_empty(),
        "{:?}",
        commands(&site.sandbox)
    );
}

#[test]
fn send_pack_mode_pushes_over_http_via_remote_http_without_running_git_push() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};

    // Start a tiny local Smart-HTTP server backed by `git-http-backend` on
    // loopback so `PushCommand::SendPack` exercises real `git remote-http`
    // without touching the network or running `git push`.
    let sandbox = Sandbox::new();
    let ahead = Ahead::new(&sandbox, PushCommand::SendPack);
    sandbox.raw(&sandbox.remote, &["config", "http.receivepack", "true"]);

    let project_root = sandbox.remote.parent().unwrap();
    let http_remote = project_root.join("http-remote.git");
    std::os::unix::fs::symlink(&sandbox.remote, &http_remote).unwrap();
    let remote_name = "http-remote.git";
    let server_script = r#"
import http.server, os, subprocess, sys
root = sys.argv[1]
backend = os.path.join(subprocess.check_output(["git", "--exec-path"], text=True).strip(), "git-http-backend")
class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args): pass
    def handle_git(self):
        path, _, query = self.path.partition("?")
        length = int(self.headers.get("Content-Length", "0"))
        body = self.rfile.read(length) if length else b""
        env = os.environ.copy()
        env.update({
            "GIT_PROJECT_ROOT": root,
            "GIT_HTTP_EXPORT_ALL": "1",
            "PATH_INFO": path,
            "QUERY_STRING": query,
            "REQUEST_METHOD": self.command,
            "CONTENT_TYPE": self.headers.get("Content-Type", ""),
            "CONTENT_LENGTH": str(len(body)),
        })
        p = subprocess.run([backend], input=body, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env)
        hdrs, _, resp_body = p.stdout.partition(b"\r\n\r\n")
        status = 200
        out_hdrs = []
        for line in hdrs.decode().splitlines():
            k, _, v = line.partition(":")
            if k.lower() == "status":
                status = int(v.strip().split()[0])
            else:
                out_hdrs.append((k.strip(), v.strip()))
        self.send_response(status)
        for k, v in out_hdrs:
            self.send_header(k, v)
        self.send_header("Content-Length", str(len(resp_body)))
        self.end_headers()
        self.wfile.write(resp_body)
    do_GET = handle_git
    do_POST = handle_git
srv = http.server.HTTPServer(("127.0.0.1", 0), H)
print(srv.server_address[1], flush=True)
srv.serve_forever()
"#;
    let mut server = Command::new("python3")
        .args(["-c", server_script, project_root.to_str().unwrap()])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn local git http-backend server");
    let mut port_line = String::new();
    BufReader::new(server.stdout.take().unwrap())
        .read_line(&mut port_line)
        .expect("read server port");
    let port: u16 = port_line.trim().parse().expect("valid port");
    let http_url = format!("http://127.0.0.1:{port}/{remote_name}");

    sandbox.raw(&ahead.work, &["remote", "set-url", "origin", &http_url]);
    let cancel = never_cancelled();
    let plan = ahead.repo.push_plan(&cancel).expect("plan over http");
    assert_eq!(plan.url, http_url);
    ahead
        .repo
        .push(&plan, &cancel, None)
        .expect("push over http via remote-http");
    assert_eq!(sandbox.remote_head(), ahead.head);

    let ran = commands(&sandbox);
    assert_eq!(sent(&ran, "remote-http").len(), 1, "{ran:?}");
    assert!(sent(&ran, "push").is_empty(), "{ran:?}");

    let _ = server.kill();
    let _ = server.wait();
}
