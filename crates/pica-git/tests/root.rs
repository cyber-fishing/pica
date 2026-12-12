//! Root files of a publish plan (the docs overview page) and the list of
//! Pica sites on the planned branch, against local bare repositories.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod support;

use std::fs;
use std::path::PathBuf;

use pica_git::{GitError, PlannedSite, PublishOutcome, PublishPlan, PublishRequest, Publisher};
use support::{NAME, Sandbox, never_cancelled, write};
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

    fn plan(&self, branch: &str, subdir: Option<&str>) -> PublishPlan {
        let url = self.sandbox.remote.to_str().unwrap().to_owned();
        let request = PublishRequest {
            site: self.site.path(),
            cache: self.cache.path(),
            url: &url,
            branch,
            subdir,
            replace_history: false,
        };
        self.publisher()
            .plan(&request, &never_cancelled(), None)
            .unwrap()
    }

    fn clone_dir(&self) -> PathBuf {
        let clones: Vec<PathBuf> = fs::read_dir(self.cache.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(clones.len(), 1, "{clones:?}");
        clones[0].clone()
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

    fn push(&self, plan: &PublishPlan) {
        match self
            .publisher()
            .push(plan, &never_cancelled(), None)
            .unwrap()
        {
            PublishOutcome::Published(_) => {}
            PublishOutcome::NothingToPublish => panic!("expected a publish"),
        }
    }
}

fn root_dir(files: &[(&str, &str)]) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (path, text) in files {
        write(dir.path(), path, text);
    }
    dir
}

#[test]
fn sites_are_the_top_level_folders_with_a_small_site_json() {
    let fixture = Fixture::new();
    write(fixture.site.path(), "site.json", "{\"title\":\"docs\"}");
    write(fixture.site.path(), "index.html", "i");
    let plan = fixture.plan("gh-pages", Some(NAME));
    let clone = fixture.clone_dir();
    write(&clone, "b/site.json", "{\"b\":1}");
    write(&clone, "a 🙂/site.json", "{\"a\":1}");
    write(&clone, ".hidden/site.json", "{}");
    write(&clone, "big/site.json", &" ".repeat(64 * 1024 + 1));
    write(&clone, "plain/readme.md", "x");
    write(&clone, "loose.json", "{}");
    write(&clone, "directory/site.json/inner", "x");
    #[cfg(unix)]
    {
        write(&clone, "real/site.json", "{}");
        std::os::unix::fs::symlink(clone.join("real"), clone.join("linked")).unwrap();
        write(&clone, "own/other.json", "{}");
        std::os::unix::fs::symlink(clone.join("real/site.json"), clone.join("own/site.json"))
            .unwrap();
    }
    fs::create_dir_all(clone.join("binary")).unwrap();
    fs::write(clone.join("binary/site.json"), [0xff, 0xfe, 0x00]).unwrap();
    let sites = fixture.publisher().sites_in_plan(&plan).unwrap();
    let folders: Vec<&str> = sites.iter().map(|site| site.folder.as_str()).collect();
    #[cfg(unix)]
    assert_eq!(folders, ["a 🙂", "b", "real", NAME]);
    #[cfg(not(unix))]
    assert_eq!(folders, ["a 🙂", "b", NAME]);
    assert_eq!(
        sites[0],
        PlannedSite {
            folder: "a 🙂".to_owned(),
            summary: "{\"a\":1}".to_owned()
        }
    );
    assert_eq!(sites.last().unwrap().summary, "{\"title\":\"docs\"}");
}

#[test]
fn root_files_join_a_fresh_branch_with_their_manifest() {
    let fixture = Fixture::new();
    write(fixture.site.path(), "index.html", "site");
    write(fixture.site.path(), "site.json", "{}");
    let mut plan = fixture.plan("gh-pages", Some("docs"));
    assert_eq!(plan.added, ["index.html", "site.json"]);
    let root = root_dir(&[("index.html", "root"), ("assets/pica-x.css", "css")]);
    fixture
        .publisher()
        .add_root_files(&mut plan, root.path(), &never_cancelled())
        .unwrap();
    assert_eq!(
        plan.added,
        ["assets/pica-x.css", "index.html", "index.html", "site.json"]
    );
    fixture.push(&plan);
    assert_eq!(
        fixture.files("gh-pages"),
        [
            ".pica-root",
            "assets/pica-x.css",
            "docs/.pica-published",
            "docs/index.html",
            "docs/site.json",
            "index.html"
        ]
    );
    assert_eq!(
        fixture
            .sandbox
            .raw(&fixture.sandbox.remote, &["show", "gh-pages:.pica-root"]),
        "pica-root 1\nassets/pica-x.css\nindex.html"
    );
}

#[test]
fn refreshing_root_files_reports_modified_and_removed_ones() {
    let fixture = Fixture::new();
    write(fixture.site.path(), "site.json", "{}");
    let mut plan = fixture.plan("gh-pages", Some("docs"));
    let first = root_dir(&[
        ("index.html", "one"),
        ("assets/pica-x.css", "css"),
        (".nojekyll", ""),
    ]);
    fixture
        .publisher()
        .add_root_files(&mut plan, first.path(), &never_cancelled())
        .unwrap();
    fixture.push(&plan);

    let mut plan = fixture.plan("gh-pages", Some("docs"));
    assert!(plan.is_empty());
    let second = root_dir(&[("index.html", "two"), ("assets/pica-x.css", "css")]);
    fixture
        .publisher()
        .add_root_files(&mut plan, second.path(), &never_cancelled())
        .unwrap();
    assert_eq!(plan.modified, ["index.html"]);
    assert_eq!(plan.removed, [".nojekyll"]);
    assert!(plan.added.is_empty());
    let before = plan.clone();
    // A second refresh with the same files changes nothing.
    fixture
        .publisher()
        .add_root_files(&mut plan, second.path(), &never_cancelled())
        .unwrap();
    assert_eq!(plan, before);
    fixture.push(&plan);
    assert_eq!(
        fixture.files("gh-pages"),
        [
            ".pica-root",
            "assets/pica-x.css",
            "docs/.pica-published",
            "docs/site.json",
            "index.html"
        ]
    );
}

#[test]
fn a_foreign_root_file_stops_everything_and_changes_nothing() {
    let fixture = Fixture::new();
    let seed = fixture.sandbox.seeded_clone("seed");
    write(&seed, "index.html", "mine");
    fixture.sandbox.raw(&seed, &["add", "--all"]);
    fixture.sandbox.raw(&seed, &["commit", "-q", "-m", "own"]);
    fixture.sandbox.push(&seed, &["-q", "origin", "main"]);
    write(fixture.site.path(), "site.json", "{}");
    let mut plan = fixture.plan("main", Some("docs"));
    let before = plan.clone();
    let root = root_dir(&[("assets/pica-x.css", "css"), ("index.html", "pica")]);
    let error = fixture
        .publisher()
        .add_root_files(&mut plan, root.path(), &never_cancelled())
        .unwrap_err();
    assert!(
        matches!(&error, GitError::RootFileNotOwned { path } if path == "index.html"),
        "{error:?}"
    );
    assert_eq!(plan, before);
    let clone = fixture.clone_dir();
    assert_eq!(
        fs::read_to_string(clone.join("index.html")).unwrap(),
        "mine"
    );
    assert!(!clone.join("assets").exists());
    assert!(!clone.join(".pica-root").exists());
}

#[test]
fn cjk_emoji_and_space_names_work_as_root_files_and_site_folders() {
    let fixture = Fixture::new();
    write(fixture.site.path(), "site.json", "{}");
    let mut plan = fixture.plan("gh-pages", Some(NAME));
    let root = root_dir(&[("assets/pica-样式 🙂 表.css", "css"), ("index.html", "i")]);
    fixture
        .publisher()
        .add_root_files(&mut plan, root.path(), &never_cancelled())
        .unwrap();
    assert!(
        plan.added
            .contains(&"assets/pica-样式 🙂 表.css".to_owned())
    );
    fixture.push(&plan);
    let files = fixture.files("gh-pages");
    assert!(
        files.contains(&"assets/pica-样式 🙂 表.css".to_owned()),
        "{files:?}"
    );
    assert!(files.contains(&format!("{NAME}/site.json")), "{files:?}");
}

#[test]
fn root_files_never_land_inside_the_site_folder() {
    let fixture = Fixture::new();
    write(fixture.site.path(), "site.json", "{}");
    let mut plan = fixture.plan("gh-pages", Some("docs"));
    let root = root_dir(&[("docs/evil.html", "x")]);
    let error = fixture
        .publisher()
        .add_root_files(&mut plan, root.path(), &never_cancelled())
        .unwrap_err();
    assert!(matches!(error, GitError::UnsafePublishPath(_)), "{error:?}");
    assert!(!fixture.clone_dir().join("docs/evil.html").exists());
}

/// A branch with the given files committed to `main`, planned into `docs`.
fn branch_with(fixture: &Fixture, files: &[(&str, &str)]) -> PublishPlan {
    let seed = fixture.sandbox.seeded_clone("seed");
    for (path, text) in files {
        write(&seed, path, text);
    }
    fixture.sandbox.raw(&seed, &["add", "--all"]);
    fixture.sandbox.raw(&seed, &["commit", "-q", "-m", "own"]);
    fixture.sandbox.push(&seed, &["-q", "origin", "main"]);
    write(fixture.site.path(), "site.json", "{}");
    fixture.plan("main", Some("docs"))
}

#[test]
fn a_site_folder_named_like_the_root_assets_is_refused_and_nothing_is_written() {
    let fixture = Fixture::new();
    write(fixture.site.path(), "site.json", "{}");
    let mut plan = fixture.plan("gh-pages", Some("assets"));
    let before = plan.clone();
    let root = root_dir(&[("index.html", "i"), ("assets/pica-a.css", "c")]);
    let error = fixture
        .publisher()
        .add_root_files(&mut plan, root.path(), &never_cancelled())
        .unwrap_err();
    assert!(matches!(error, GitError::UnsafePublishPath(_)), "{error:?}");
    assert_eq!(plan, before);
    assert!(!fixture.clone_dir().join("index.html").exists());
}

#[test]
fn a_manifest_or_stale_entry_that_is_a_directory_fails_before_any_write() {
    let fixture = Fixture::new();
    let mut plan = branch_with(&fixture, &[(".pica-root/inner", "x")]);
    let before = plan.clone();
    let root = root_dir(&[("index.html", "i")]);
    let error = fixture
        .publisher()
        .add_root_files(&mut plan, root.path(), &never_cancelled())
        .unwrap_err();
    assert!(matches!(error, GitError::UnsafePublishPath(_)), "{error:?}");
    assert_eq!(plan, before);
    assert!(!fixture.clone_dir().join("index.html").exists());
}

#[test]
fn a_stale_manifest_entry_that_is_now_a_directory_fails_before_any_write() {
    let fixture = Fixture::new();
    let mut plan = branch_with(
        &fixture,
        &[
            (
                ".pica-root",
                "pica-root 1\nindex.html\nassets/pica-old.css\n",
            ),
            ("assets/pica-old.css", "old"),
            ("index.html/inner", "x"),
        ],
    );
    let before = plan.clone();
    let root = root_dir(&[("assets/pica-new.css", "c")]);
    let error = fixture
        .publisher()
        .add_root_files(&mut plan, root.path(), &never_cancelled())
        .unwrap_err();
    assert!(matches!(error, GitError::UnsafePublishPath(_)), "{error:?}");
    assert_eq!(plan, before);
    let clone = fixture.clone_dir();
    assert!(
        clone.join("assets/pica-old.css").exists(),
        "nothing deleted"
    );
    assert!(
        !clone.join("assets/pica-new.css").exists(),
        "nothing written"
    );
}

#[test]
fn a_crafted_manifest_cannot_aim_a_delete_at_other_files() {
    let fixture = Fixture::new();
    let mut plan = branch_with(
        &fixture,
        &[
            (
                ".pica-root",
                "pica-root 1\nCNAME\nblog/index.html\nREADME.md\nassets/pica-a.css\nnotes/x.html\n",
            ),
            ("CNAME", "example.org"),
            ("README.md", "mine"),
            ("blog/site.json", "{}"),
            ("blog/index.html", "blog"),
            ("notes/x.html", "n"),
            ("assets/pica-a.css", "old"),
        ],
    );
    let root = root_dir(&[("index.html", "i")]);
    fixture
        .publisher()
        .add_root_files(&mut plan, root.path(), &never_cancelled())
        .unwrap();
    let clone = fixture.clone_dir();
    for kept in ["CNAME", "README.md", "blog/index.html", "notes/x.html"] {
        assert!(clone.join(kept).is_file(), "{kept} was touched");
    }
    assert!(!clone.join("assets/pica-a.css").exists(), "owned and stale");
    assert_eq!(plan.removed, ["assets/pica-a.css"]);
    let manifest = fs::read_to_string(clone.join(".pica-root")).unwrap();
    assert_eq!(manifest, "pica-root 1\nindex.html\n");
}

#[test]
fn files_outside_the_overview_page_are_refused() {
    let fixture = Fixture::new();
    write(fixture.site.path(), "site.json", "{}");
    let mut plan = fixture.plan("gh-pages", Some("docs"));
    for name in ["CNAME", "blog/index.html", "assets/other.css"] {
        let root = root_dir(&[(name, "x")]);
        let error = fixture
            .publisher()
            .add_root_files(&mut plan, root.path(), &never_cancelled())
            .unwrap_err();
        assert!(
            matches!(error, GitError::UnsafePublishPath(_)),
            "{name}: {error:?}"
        );
    }
}

#[test]
fn root_files_need_a_site_folder() {
    let fixture = Fixture::new();
    write(fixture.site.path(), "index.html", "the root site");
    let mut plan = fixture.plan("gh-pages", None);
    let before = plan.clone();
    let root = root_dir(&[("index.html", "i")]);
    let error = fixture
        .publisher()
        .add_root_files(&mut plan, root.path(), &never_cancelled())
        .unwrap_err();
    assert!(
        matches!(error, GitError::InvalidPublishTarget(_)),
        "{error:?}"
    );
    assert_eq!(plan, before);
}
