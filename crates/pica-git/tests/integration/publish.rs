//! Publishing a built site to a branch of a local bare repository: first
//! publish, incremental publish, nothing to publish, rejection, replacing
//! history, folders, hostile branches and credentials. No network.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

use crate::support;

use std::fs;
use std::path::{Path, PathBuf};

use crate::support::{NAME, Sandbox, never_cancelled, write};
use pica_git::testing::push_shim;
use pica_git::{
    CancelToken, GitConfig, GitEnv, GitError, PublishOutcome, PublishPlan, PublishRequest,
    Publisher,
};
use tempfile::TempDir;

struct Fixture {
    sandbox: Sandbox,
    site: TempDir,
    cache: TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self {
            sandbox: Sandbox::new(),
            site: tempfile::tempdir().unwrap(),
            cache: tempfile::tempdir().unwrap(),
        }
    }

    fn publisher(&self) -> Publisher {
        Publisher::new(self.sandbox.config())
    }

    fn url(&self) -> String {
        self.sandbox.remote.to_str().unwrap().to_owned()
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

    fn plan(&self, branch: &str) -> PublishPlan {
        let url = self.url();
        self.publisher()
            .plan(&self.request(&url, branch), &never_cancelled(), None)
            .unwrap()
    }

    fn files(&self, rev: &str) -> Vec<String> {
        self.sandbox
            .raw(
                &self.sandbox.remote,
                &["ls-tree", "-r", "--name-only", "-z", rev],
            )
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
fn the_first_publish_creates_the_branch_with_one_commit_and_leaves_the_workspace_alone() {
    let fixture = Fixture::new();
    write(fixture.site.path(), "index.html", "<h1>首页</h1>");
    write(fixture.site.path(), "笔记 🙂/周报.html", "w");
    write(fixture.site.path(), ".nojekyll", "");
    write(fixture.site.path(), ".pica-site", "marker");
    let workspace = fixture.sandbox.seeded_clone(NAME);
    let before = (
        fixture.sandbox.head(&workspace),
        fixture.sandbox.raw(&workspace, &["status", "--porcelain"]),
        fs::read(workspace.join(".git/index")).unwrap(),
    );
    let url = fixture
        .sandbox
        .repo(&workspace)
        .publish_remote_url(&never_cancelled())
        .unwrap();
    assert_eq!(url, fixture.url());

    let plan = fixture.plan("gh-pages");
    assert_eq!(plan.base, None);
    assert_eq!(plan.added, [".nojekyll", "index.html", "笔记 🙂/周报.html"]);
    assert!(plan.modified.is_empty() && plan.removed.is_empty());
    assert!(
        fixture
            .sandbox
            .raw(&fixture.sandbox.remote, &["branch", "--list", "gh-pages"])
            .is_empty(),
        "planning writes nothing to the remote"
    );

    let done = published(
        fixture
            .publisher()
            .push(&plan, &never_cancelled(), None)
            .unwrap(),
    );
    assert_eq!(done.counts, (3, 0, 0));
    assert_eq!(done.branch, "gh-pages");
    assert_eq!(
        fixture
            .sandbox
            .raw(&fixture.sandbox.remote, &["rev-parse", "gh-pages"]),
        done.commit
    );
    assert_eq!(
        fixture.files("gh-pages"),
        [
            ".nojekyll",
            ".pica-published",
            "index.html",
            "笔记 🙂/周报.html"
        ]
    );
    let remote = &fixture.sandbox.remote;
    assert_eq!(
        fixture
            .sandbox
            .raw(remote, &["rev-list", "--count", "gh-pages"]),
        "1"
    );
    assert_eq!(
        fixture
            .sandbox
            .raw(remote, &["log", "-1", "--format=%s", "gh-pages"]),
        plan.message
    );
    assert_eq!(
        fixture
            .sandbox
            .raw(remote, &["log", "-1", "--format=%an", "gh-pages"]),
        "Pica"
    );

    let after = (
        fixture.sandbox.head(&workspace),
        fixture.sandbox.raw(&workspace, &["status", "--porcelain"]),
        fs::read(workspace.join(".git/index")).unwrap(),
    );
    assert_eq!(before, after, "the workspace repository is untouched");
}

#[test]
fn an_incremental_publish_removes_deleted_pages_but_never_foreign_files() {
    let fixture = Fixture::new();
    write(fixture.site.path(), "a.html", "a1");
    write(fixture.site.path(), "gone/b.html", "b");
    write(fixture.site.path(), "keep.html", "k");
    let first = fixture.plan("gh-pages");
    published(
        fixture
            .publisher()
            .push(&first, &never_cancelled(), None)
            .unwrap(),
    );

    // Somebody else adds a CNAME to the branch.
    let other = fixture.sandbox.clone_remote("other");
    fixture.sandbox.raw(
        &other,
        &["checkout", "-q", "-b", "gh-pages", "origin/gh-pages"],
    );
    write(&other, "CNAME", "example.org");
    fixture.sandbox.raw(&other, &["add", "--all"]);
    fixture
        .sandbox
        .raw(&other, &["commit", "-q", "-m", "cname"]);
    fixture.sandbox.push(&other, &["-q", "origin", "gh-pages"]);

    fs::write(fixture.site.path().join("a.html"), "a2").unwrap();
    fs::remove_dir_all(fixture.site.path().join("gone")).unwrap();
    write(fixture.site.path(), "新.html", "n");
    let second = fixture.plan("gh-pages");
    assert_eq!(second.added, ["新.html"]);
    assert_eq!(second.modified, ["a.html"]);
    assert_eq!(second.removed, ["gone/b.html"]);
    let done = published(
        fixture
            .publisher()
            .push(&second, &never_cancelled(), None)
            .unwrap(),
    );

    assert_eq!(
        fixture.files("gh-pages"),
        [".pica-published", "CNAME", "a.html", "keep.html", "新.html"]
    );
    let remote = &fixture.sandbox.remote;
    assert_eq!(
        fixture
            .sandbox
            .raw(remote, &["rev-list", "--count", "gh-pages"]),
        "3"
    );
    assert_eq!(
        fixture.sandbox.raw(remote, &["show", "gh-pages:a.html"]),
        "a2"
    );
    let changed = fixture.sandbox.raw(
        remote,
        &[
            "diff-tree",
            "--no-commit-id",
            "--name-only",
            "-r",
            "-z",
            "gh-pages",
        ],
    );
    assert_eq!(
        changed.split_terminator('\0').collect::<Vec<_>>(),
        [".pica-published", "a.html", "gone/b.html", "新.html"]
    );
    assert_eq!(done.counts, (1, 1, 1));
}

#[test]
fn repairing_remote_drift_changes_only_the_affected_generated_page() {
    let fixture = Fixture::new();
    write(fixture.site.path(), "repair.html", "correct");
    write(fixture.site.path(), "untouched.html", "same");
    let first = fixture.plan("gh-pages");
    published(
        fixture
            .publisher()
            .push(&first, &never_cancelled(), None)
            .unwrap(),
    );

    let other = fixture.sandbox.clone_remote("other");
    fixture.sandbox.raw(
        &other,
        &["checkout", "-q", "-b", "gh-pages", "origin/gh-pages"],
    );
    write(&other, "repair.html", "changed");
    fixture
        .sandbox
        .raw(&other, &["commit", "-qam", "manual edit"]);
    fixture.sandbox.push(&other, &["-q", "origin", "gh-pages"]);

    let repair = fixture.plan("gh-pages");
    assert_eq!(repair.modified, ["repair.html"]);
    assert!(repair.added.is_empty() && repair.removed.is_empty());
    published(
        fixture
            .publisher()
            .push(&repair, &never_cancelled(), None)
            .unwrap(),
    );

    let remote = &fixture.sandbox.remote;
    assert_eq!(
        fixture.sandbox.raw(
            remote,
            &[
                "diff-tree",
                "--no-commit-id",
                "--name-only",
                "-r",
                "gh-pages"
            ],
        ),
        "repair.html"
    );
    assert_eq!(
        fixture
            .sandbox
            .raw(remote, &["show", "gh-pages:repair.html"]),
        "correct"
    );
}

#[test]
fn publishing_the_same_site_again_has_nothing_to_do() {
    let fixture = Fixture::new();
    write(fixture.site.path(), "a.html", "a");
    let plan = fixture.plan("gh-pages");
    published(
        fixture
            .publisher()
            .push(&plan, &never_cancelled(), None)
            .unwrap(),
    );
    let tip = fixture
        .sandbox
        .raw(&fixture.sandbox.remote, &["rev-parse", "gh-pages"]);

    let again = fixture.plan("gh-pages");
    assert!(again.is_empty(), "{again:?}");
    assert!(again.message.ends_with("(+0 ~0 -0)"), "{}", again.message);
    let outcome = fixture
        .publisher()
        .push(&again, &never_cancelled(), None)
        .unwrap();
    assert_eq!(outcome, PublishOutcome::NothingToPublish);
    assert_eq!(
        fixture
            .sandbox
            .raw(&fixture.sandbox.remote, &["rev-parse", "gh-pages"]),
        tip
    );
}

#[test]
fn published_files_keep_their_line_endings_when_git_converts_them() {
    let fixture = Fixture::new();
    write(
        &fixture.sandbox.home,
        ".gitconfig",
        "[core]\n\tautocrlf = true\n",
    );
    write(fixture.site.path(), "页 😀.html", "一\r\n二\n三");
    let plan = fixture.plan("gh-pages");
    published(
        fixture
            .publisher()
            .push(&plan, &never_cancelled(), None)
            .unwrap(),
    );
    let page = fixture
        .sandbox
        .raw(&fixture.sandbox.remote, &["show", "gh-pages:页 😀.html"]);
    assert_eq!(page, "一\r\n二\n三");
    assert!(fixture.plan("gh-pages").is_empty());
}

#[test]
fn a_branch_that_moved_after_the_plan_is_rejected_and_replanning_works() {
    let fixture = Fixture::new();
    write(fixture.site.path(), "a.html", "a");
    published(
        fixture
            .publisher()
            .push(&fixture.plan("gh-pages"), &never_cancelled(), None)
            .unwrap(),
    );
    fs::write(fixture.site.path().join("a.html"), "a2").unwrap();
    let stale = fixture.plan("gh-pages");

    let other = fixture.sandbox.clone_remote("other");
    fixture.sandbox.raw(
        &other,
        &["checkout", "-q", "-b", "gh-pages", "origin/gh-pages"],
    );
    write(&other, "outside.txt", "x");
    fixture.sandbox.raw(&other, &["add", "--all"]);
    fixture
        .sandbox
        .raw(&other, &["commit", "-q", "-m", "outside"]);
    fixture.sandbox.push(&other, &["-q", "origin", "gh-pages"]);
    let moved = fixture
        .sandbox
        .raw(&fixture.sandbox.remote, &["rev-parse", "gh-pages"]);

    let error = fixture
        .publisher()
        .push(&stale, &never_cancelled(), None)
        .unwrap_err();
    assert!(matches!(error, GitError::PushRejected { .. }), "{error}");
    assert_eq!(
        fixture
            .sandbox
            .raw(&fixture.sandbox.remote, &["rev-parse", "gh-pages"]),
        moved,
        "nothing was forced"
    );

    let fresh = fixture.plan("gh-pages");
    published(
        fixture
            .publisher()
            .push(&fresh, &never_cancelled(), None)
            .unwrap(),
    );
    assert!(
        fixture
            .files("gh-pages")
            .contains(&"outside.txt".to_owned())
    );
}

#[test]
fn replacing_history_is_a_leased_force_push_of_one_commit() {
    let fixture = Fixture::new();
    write(fixture.site.path(), "a.html", "a");
    published(
        fixture
            .publisher()
            .push(&fixture.plan("gh-pages"), &never_cancelled(), None)
            .unwrap(),
    );
    fs::write(fixture.site.path().join("a.html"), "a2").unwrap();
    let url = fixture.url();
    let request = PublishRequest {
        replace_history: true,
        ..fixture.request(&url, "gh-pages")
    };
    let plan = fixture
        .publisher()
        .plan(&request, &never_cancelled(), None)
        .unwrap();
    assert!(plan.replaces_history);
    published(
        fixture
            .publisher()
            .push(&plan, &never_cancelled(), None)
            .unwrap(),
    );
    let remote = &fixture.sandbox.remote;
    assert_eq!(
        fixture
            .sandbox
            .raw(remote, &["rev-list", "--count", "gh-pages"]),
        "1"
    );
    assert_eq!(
        fixture.sandbox.raw(remote, &["show", "gh-pages:a.html"]),
        "a2"
    );
}

#[test]
fn a_folder_publish_leaves_the_rest_of_the_branch_alone() {
    let fixture = Fixture::new();
    let seed = fixture.sandbox.seeded_clone("seed");
    write(fixture.site.path(), "index.html", "i");
    let url = fixture.url();
    let request = PublishRequest {
        subdir: Some("docs"),
        ..fixture.request(&url, "main")
    };
    let plan = fixture
        .publisher()
        .plan(&request, &never_cancelled(), None)
        .unwrap();
    assert_eq!(plan.added, ["index.html"]);
    assert!(plan.base.is_some());
    published(
        fixture
            .publisher()
            .push(&plan, &never_cancelled(), None)
            .unwrap(),
    );
    assert_eq!(
        fixture.files("main"),
        ["docs/.pica-published", "docs/index.html", "readme.md"]
    );
    fixture.sandbox.raw(&seed, &["pull", "-q"]);
    assert_eq!(support::read(&seed, "readme.md"), "# 起点\n");
}

#[test]
fn a_plan_that_no_longer_matches_the_clone_is_stale() {
    let fixture = Fixture::new();
    write(fixture.site.path(), "a.html", "a");
    let first = fixture.plan("gh-pages");
    write(fixture.site.path(), "b.html", "b");
    let _second = fixture.plan("gh-pages");
    let error = fixture
        .publisher()
        .push(&first, &never_cancelled(), None)
        .unwrap_err();
    assert!(matches!(error, GitError::StalePlan), "{error}");
}

#[test]
#[cfg(unix)]
fn a_symbolic_link_in_the_branch_cannot_redirect_a_write() {
    let fixture = Fixture::new();
    let outside = tempfile::tempdir().unwrap();
    let hostile = fixture.sandbox.clone_remote("hostile");
    fixture
        .sandbox
        .raw(&hostile, &["checkout", "-q", "-b", "main"]);
    std::os::unix::fs::symlink(outside.path(), hostile.join("docs")).unwrap();
    fixture.sandbox.raw(&hostile, &["add", "--all"]);
    fixture
        .sandbox
        .raw(&hostile, &["commit", "-q", "-m", "link"]);
    fixture.sandbox.push(&hostile, &["-q", "origin", "main"]);

    write(fixture.site.path(), "x.html", "x");
    let url = fixture.url();
    let request = PublishRequest {
        subdir: Some("docs"),
        ..fixture.request(&url, "main")
    };
    let error = fixture
        .publisher()
        .plan(&request, &never_cancelled(), None)
        .unwrap_err();
    assert!(matches!(error, GitError::UnsafePublishPath(_)), "{error}");
    assert!(fs::read_dir(outside.path()).unwrap().next().is_none());
}

#[test]
fn credentials_are_refused_and_never_written_anywhere() {
    let fixture = Fixture::new();
    write(fixture.site.path(), "a.html", "a");
    let url = "https://user:s3cret-pw@example.invalid/o/r.git";
    let error = fixture
        .publisher()
        .plan(&fixture.request(url, "gh-pages"), &never_cancelled(), None)
        .unwrap_err();
    assert!(matches!(error, GitError::CredentialsInUrl), "{error}");
    assert!(!error.to_string().contains("s3cret"));

    // A token in the parent environment never reaches git either.
    let mut vars = fixture.sandbox.vars();
    vars.push(("GITHUB_TOKEN".into(), "canary-token-123".into()));
    vars.push(("GIT_ASKPASS".into(), "/bin/false".into()));
    let publisher = Publisher::new(GitConfig::new(push_shim(), GitEnv::from_vars(vars)));
    let remote = fixture.url();
    let plan = publisher
        .plan(
            &fixture.request(&remote, "gh-pages"),
            &never_cancelled(),
            None,
        )
        .unwrap();
    publisher.push(&plan, &never_cancelled(), None).unwrap();
    for needle in ["canary-token-123", "s3cret-pw"] {
        assert!(
            !tree_contains(fixture.cache.path(), needle),
            "{needle} was written to the cache"
        );
        assert!(
            !tree_contains(&fixture.sandbox.home, needle),
            "{needle} was written to HOME"
        );
    }
}

#[test]
fn bad_targets_are_refused_before_git_runs() {
    let fixture = Fixture::new();
    write(fixture.site.path(), "a.html", "a");
    let url = fixture.url();
    for branch in ["", "-x", "a..b", "x:y"] {
        let error = fixture
            .publisher()
            .plan(&fixture.request(&url, branch), &never_cancelled(), None)
            .unwrap_err();
        assert!(
            matches!(error, GitError::InvalidPublishTarget(_)),
            "{branch:?}"
        );
    }
    let request = PublishRequest {
        subdir: Some("../x"),
        ..fixture.request(&url, "gh-pages")
    };
    assert!(
        fixture
            .publisher()
            .plan(&request, &never_cancelled(), None)
            .is_err()
    );
    assert!(fs::read_dir(fixture.cache.path()).unwrap().next().is_none());
}

/// The one clone folder a publish created in `cache`.
fn clone_dir(cache: &Path) -> PathBuf {
    let mut clones: Vec<PathBuf> = fs::read_dir(cache)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(clones.len(), 1, "{clones:?}");
    clones.remove(0)
}

/// A publish cache inside an enclosing repository, as a clone whose `.git`
/// was replaced by `tamper`. Returns the fixture, the enclosing workspace, the plan error
/// and what the enclosing repository looked like before.
fn tampered_cache(tamper: impl Fn(&Path, &Path)) -> (Fixture, PathBuf, GitError, String) {
    let fixture = Fixture::new();
    write(fixture.site.path(), "index.html", "<h1>首页</h1>");
    let workspace = fixture.sandbox.seeded_clone(NAME);
    write(&workspace, "笔记 🙂/precious.txt", "untracked and mine");
    let cache = workspace.join("cache dir");
    let url = fixture.url();
    let request = PublishRequest {
        cache: &cache,
        ..fixture.request(&url, "gh-pages")
    };
    fixture
        .publisher()
        .plan(&request, &never_cancelled(), None)
        .unwrap();
    let clone = clone_dir(&cache);
    fs::remove_dir_all(clone.join(".git")).unwrap();
    tamper(&clone, &workspace);
    let before = fixture.sandbox.raw(&workspace, &["status", "--porcelain"]);
    let error = fixture
        .publisher()
        .plan(&request, &never_cancelled(), None)
        .unwrap_err();
    (fixture, workspace, error, before)
}

#[test]
fn a_broken_dot_git_in_the_cache_never_redirects_git_to_an_enclosing_repository() {
    let (fixture, workspace, error, before) = tampered_cache(|clone, _| {
        fs::create_dir(clone.join(".git")).unwrap();
    });
    assert!(
        matches!(error, GitError::UnsafePublishCache { .. }),
        "{error:?}"
    );
    assert_eq!(
        fixture.sandbox.raw(&workspace, &["status", "--porcelain"]),
        before
    );
    assert_eq!(
        fs::read_to_string(workspace.join("笔记 🙂/precious.txt")).unwrap(),
        "untracked and mine"
    );
}

#[test]
fn a_dot_git_file_pointing_elsewhere_is_refused() {
    let (_fixture, workspace, error, _) = tampered_cache(|clone, workspace| {
        fs::write(
            clone.join(".git"),
            format!("gitdir: {}\n", workspace.join(".git").display()),
        )
        .unwrap();
    });
    assert!(
        matches!(error, GitError::UnsafePublishCache { .. }),
        "{error:?}"
    );
    assert!(workspace.join("笔记 🙂/precious.txt").exists());
}

#[cfg(unix)]
#[test]
fn the_cache_folder_is_private_to_the_user() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    write(fixture.site.path(), "index.html", "x");
    let cache = fixture.cache.path().join("new/cache");
    let url = fixture.url();
    let request = PublishRequest {
        cache: &cache,
        ..fixture.request(&url, "gh-pages")
    };
    fixture
        .publisher()
        .plan(&request, &never_cancelled(), None)
        .unwrap();
    for dir in [cache.clone(), clone_dir(&cache)] {
        let mode = fs::metadata(dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }
}

#[test]
fn an_unreachable_remote_says_nothing_was_published() {
    let fixture = Fixture::new();
    write(fixture.site.path(), "a.html", "a");
    let missing = fixture.sandbox.dir.path().join("no-such.git");
    let url = missing.to_str().unwrap();
    let error = fixture
        .publisher()
        .plan(&fixture.request(url, "gh-pages"), &CancelToken::new(), None)
        .unwrap_err();
    assert!(matches!(error, GitError::Failed { .. }), "{error}");
}

fn tree_contains(dir: &Path, needle: &str) -> bool {
    let mut stack: Vec<PathBuf> = vec![dir.to_path_buf()];
    while let Some(path) = stack.pop() {
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            stack.extend(fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
        } else if meta.is_file()
            && String::from_utf8_lossy(&fs::read(&path).unwrap()).contains(needle)
        {
            return true;
        }
    }
    false
}
