//! `pica publish-site` against a local bare repository and a fake installed
//! export runtime. No network.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod common;

use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use common::{Installed, s, workspace};
use pica_export::testing::FakeRuntime;

struct World {
    runtime: FakeRuntime,
    home: tempfile::TempDir,
    remote: std::path::PathBuf,
    cache: tempfile::TempDir,
    notes: tempfile::TempDir,
    _root: tempfile::TempDir,
}

fn git(home: &Path, dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

impl World {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let remote = root.path().join("远端 site.git");
        git(
            home.path(),
            root.path(),
            &["init", "--bare", "-q", "-b", "main", "远端 site.git"],
        );
        Self {
            runtime: FakeRuntime::recording().unwrap(),
            home,
            remote,
            cache: tempfile::tempdir().unwrap(),
            notes: workspace(&[
                ("首页.md", "# 首页\n\n[子](子/页.md)\n".as_bytes()),
                ("子/页.md", b"# P\n"),
            ]),
            _root: root,
        }
    }

    fn publish(&self, extra: &[&str], stdin: &str) -> Output {
        let installed = Installed::new(&self.runtime);
        let mut command = installed.command();
        command
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", self.home.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(["publish-site", "--workspace", s(self.notes.path())])
            .args([
                "--remote",
                s(&self.remote),
                "--cache-dir",
                s(self.cache.path()),
            ])
            .args(extra)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(stdin.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }

    fn remote_files(&self) -> Vec<String> {
        git(
            self.home.path(),
            &self.remote,
            &["ls-tree", "-r", "--name-only", "-z", "gh-pages"],
        )
        .split('\0')
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn nothing_is_pushed_without_confirmation_and_the_plan_shows_remote_branch_and_counts() {
    let world = World::new();
    let result = world.publish(&[], "n\n");
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    let stdout = text(&result.stdout);
    assert!(stdout.contains("branch:  gh-pages"), "{stdout}");
    assert!(stdout.contains("remote:  "), "{stdout}");
    assert!(
        stdout.contains("files:   10 to add, 0 to change, 0 to remove"),
        "{stdout}"
    );
    assert!(stdout.contains("push this? [y/N]"), "{stdout}");
    assert!(text(&result.stderr).contains("nothing was pushed"));
    let branches = git(world.home.path(), &world.remote, &["branch", "--list"]);
    assert_eq!(branches, "", "the remote was not touched");
}

#[test]
#[cfg_attr(
    not(feature = "push-tests"),
    ignore = "runs a real git push; enable the push-tests feature where pushing is allowed"
)]
fn a_confirmed_publish_pushes_once_and_a_repeat_has_nothing_to_do() {
    let world = World::new();
    let result = world.publish(&["--base-url", "https://example.org/notes/"], "yes\n");
    assert_eq!(result.status.code(), Some(0), "{result:?}");
    let stdout = text(&result.stdout);
    assert!(stdout.contains("to gh-pages of "), "{stdout}");
    assert!(
        stdout.contains("site address: https://example.org/notes/"),
        "{stdout}"
    );
    let files = world.remote_files();
    for expected in [
        ".nojekyll",
        ".pica-published",
        "404.html",
        "index.html",
        "首页.html",
        "子/页.html",
        "sitemap.xml",
    ] {
        assert!(
            files.iter().any(|f| f == expected),
            "{expected} in {files:?}"
        );
    }
    assert!(!files.iter().any(|f| f == ".pica-site"));
    let count = |world: &World| {
        git(
            world.home.path(),
            &world.remote,
            &["rev-list", "--count", "gh-pages"],
        )
    };
    assert_eq!(count(&world), "1");

    let again = world.publish(&["--base-url", "https://example.org/notes/"], "");
    assert_eq!(again.status.code(), Some(0), "{again:?}");
    assert!(text(&again.stdout).contains("nothing to publish"));
    assert_eq!(count(&world), "1");
}

#[test]
fn credentials_in_the_remote_are_refused_before_any_git_runs() {
    let world = World::new();
    let installed = Installed::new(&world.runtime);
    let result = installed
        .command()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", world.home.path())
        .args(["publish-site", "--workspace", s(world.notes.path())])
        .args([
            "--remote",
            "https://user:pw@example.invalid/o/r.git",
            "--yes",
        ])
        .args(["--cache-dir", s(world.cache.path())])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    let stderr = text(&result.stderr);
    assert!(stderr.contains("credentials"), "{stderr}");
    assert!(!stderr.contains("pw@"), "{stderr}");
}

#[test]
fn send_pack_setting_publishes_to_local_remote_without_git_push() {
    use std::os::unix::fs::PermissionsExt;

    let world = World::new();
    let config_dir = tempfile::tempdir().unwrap();
    std::fs::write(
        config_dir.path().join("settings.toml"),
        "version = 1\n\n[git]\npush_command = \"send-pack\"\n",
    )
    .unwrap();

    // Put a `git` wrapper first on PATH that refuses `git push` and forwards
    // every other subcommand (including `send-pack`) to the real git binary.
    let bin_dir = tempfile::tempdir().unwrap();
    let real_git =
        String::from_utf8(Command::new("which").arg("git").output().unwrap().stdout).unwrap();
    let real_git = real_git.trim();
    let wrapper = bin_dir.path().join("git");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nfor arg in \"$@\"; do\n  case \"$arg\" in\n    push) echo 'git push is forbidden in this test' >&2; exit 99 ;;\n    -*) ;;\n    *) break ;;\n  esac\ndone\nexec \"{real_git}\" \"$@\"\n"
        ),
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut path_env = std::ffi::OsString::from(bin_dir.path().as_os_str());
    path_env.push(":");
    path_env.push(std::env::var_os("PATH").unwrap());

    let run_with_config = |extra: &[&str], stdin: &str| {
        let installed = Installed::new(&world.runtime);
        let mut command = installed.command();
        command
            .env("PATH", &path_env)
            .env("HOME", world.home.path())
            .env("PICA_CONFIG_DIR", config_dir.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(["publish-site", "--workspace", s(world.notes.path())])
            .args([
                "--remote",
                s(&world.remote),
                "--cache-dir",
                s(world.cache.path()),
            ])
            .args(extra)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(stdin.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };

    let result = run_with_config(&["--yes"], "");
    assert_eq!(result.status.code(), Some(0), "{result:?}");
    let files = world.remote_files();
    assert!(files.iter().any(|f| f == "index.html"), "{files:?}");
    assert!(files.iter().any(|f| f == "首页.html"), "{files:?}");

    let again = run_with_config(&["--yes"], "");
    assert_eq!(again.status.code(), Some(0), "{again:?}");
    assert!(text(&again.stdout).contains("nothing to publish"));
}

#[test]
fn send_pack_setting_refuses_unsupported_remote_before_building() {
    let world = World::new();
    let config_dir = tempfile::tempdir().unwrap();
    std::fs::write(
        config_dir.path().join("settings.toml"),
        "version = 1\n\n[git]\npush_command = \"send-pack\"\n",
    )
    .unwrap();
    let installed = Installed::new(&world.runtime);
    let result = installed
        .command()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", world.home.path())
        .env("PICA_CONFIG_DIR", config_dir.path())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["publish-site", "--workspace", s(world.notes.path())])
        .args([
            "--remote",
            "ftp://example.invalid/o/r.git",
            "--yes",
            "--cache-dir",
            s(world.cache.path()),
        ])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    let stderr = text(&result.stderr);
    assert!(stderr.contains("send-pack"), "{stderr}");
    assert!(stderr.contains("ftp"), "{stderr}");
}

struct SendPackHarness {
    world: World,
    config_dir: tempfile::TempDir,
    _bin_dir: tempfile::TempDir,
    path_env: std::ffi::OsString,
}

impl SendPackHarness {
    fn new() -> Self {
        use std::os::unix::fs::PermissionsExt;

        let world = World::new();
        let config_dir = tempfile::tempdir().unwrap();
        std::fs::write(
            config_dir.path().join("settings.toml"),
            "version = 1\n\n[git]\npush_command = \"send-pack\"\n",
        )
        .unwrap();

        let bin_dir = tempfile::tempdir().unwrap();
        let real_git =
            String::from_utf8(Command::new("which").arg("git").output().unwrap().stdout).unwrap();
        let real_git = real_git.trim();
        let wrapper = bin_dir.path().join("git");
        std::fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\nfor arg in \"$@\"; do\n  case \"$arg\" in\n    push) echo 'git push is forbidden in this test' >&2; exit 99 ;;\n    -*) ;;\n    *) break ;;\n  esac\ndone\nexec \"{real_git}\" \"$@\"\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut path_env = std::ffi::OsString::from(bin_dir.path().as_os_str());
        path_env.push(":");
        path_env.push(std::env::var_os("PATH").unwrap());

        Self {
            world,
            config_dir,
            _bin_dir: bin_dir,
            path_env,
        }
    }

    /// Commits a non-Pica file onto `branch` in the local bare remote via
    /// `git fetch` (never running `git push`).
    fn seed_remote_file(&self, branch: &str, name: &str, content: &str) {
        let seed = tempfile::tempdir().unwrap();
        git(
            self.world.home.path(),
            seed.path(),
            &["init", "-q", "-b", branch],
        );
        git(
            self.world.home.path(),
            seed.path(),
            &["config", "user.name", "Test User"],
        );
        git(
            self.world.home.path(),
            seed.path(),
            &["config", "user.email", "test@example.invalid"],
        );
        std::fs::write(seed.path().join(name), content).unwrap();
        git(self.world.home.path(), seed.path(), &["add", "--", name]);
        git(
            self.world.home.path(),
            seed.path(),
            &["commit", "-q", "-m", "seed non-pica file"],
        );
        let refspec = format!("refs/heads/{branch}:refs/heads/{branch}");
        git(
            self.world.home.path(),
            &self.world.remote,
            &["fetch", "-q", s(seed.path()), &refspec],
        );
    }

    fn run(&self, extra: &[&str], stdin: &str) -> Output {
        let installed = Installed::new(&self.world.runtime);
        let mut command = installed.command();
        command
            .env("PATH", &self.path_env)
            .env("HOME", self.world.home.path())
            .env("PICA_CONFIG_DIR", self.config_dir.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(["publish-site", "--workspace", s(self.world.notes.path())])
            .args([
                "--remote",
                s(&self.world.remote),
                "--cache-dir",
                s(self.world.cache.path()),
            ])
            .args(extra)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(stdin.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }

    fn remote_head(&self, branch: &str) -> String {
        git(
            self.world.home.path(),
            &self.world.remote,
            &["rev-parse", branch],
        )
    }
}

#[test]
fn list_sites_and_unpublish_work_via_send_pack_and_preserve_non_pica_files() {
    let harness = SendPackHarness::new();
    harness.seed_remote_file("gh-pages", "CNAME", "notes.example.invalid\n");

    // Publish both a root site and a `docs` subdir site via send-pack.
    let pub_root = harness.run(&["--title", "Root Notes", "--yes"], "");
    assert_eq!(pub_root.status.code(), Some(0), "{pub_root:?}");
    let pub_docs = harness.run(&["--subdir", "docs", "--title", "Docs Site", "--yes"], "");
    assert_eq!(pub_docs.status.code(), Some(0), "{pub_docs:?}");

    // 1. `--list-sites --json` returns both sites with folder, title, and files.
    let listed = harness.run(&["--list-sites", "--json"], "");
    assert_eq!(listed.status.code(), Some(0), "{listed:?}");
    let listed_json: serde_json::Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(listed_json["branch"], "gh-pages");
    let sites = listed_json["sites"].as_array().unwrap();
    assert_eq!(sites.len(), 2, "{listed_json}");

    let root_site = sites
        .iter()
        .find(|site| site["folder"].is_null())
        .expect("root site present");
    assert_eq!(root_site["title"], "Root Notes");
    assert_eq!(root_site["has_site_json"], true);
    let root_files: Vec<&str> = root_site["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(
        root_site["file_count"].as_u64().unwrap() as usize,
        root_files.len()
    );
    assert!(root_files.contains(&"index.html"), "{root_files:?}");
    assert!(root_files.contains(&"首页.html"), "{root_files:?}");
    assert!(root_files.contains(&"子/页.html"), "{root_files:?}");

    let docs_site = sites
        .iter()
        .find(|site| site["folder"] == "docs")
        .expect("docs subdir site present");
    assert_eq!(docs_site["title"], "Docs Site");
    assert_eq!(docs_site["has_site_json"], true);

    // Plain-text `--list-sites` renders `<root>` and subdir summary lines.
    let listed_text = harness.run(&["--list-sites"], "");
    assert_eq!(listed_text.status.code(), Some(0), "{listed_text:?}");
    let stdout = text(&listed_text.stdout);
    assert!(stdout.contains("<root>"), "{stdout}");
    assert!(stdout.contains("Root Notes"), "{stdout}");
    assert!(stdout.contains("docs"), "{stdout}");
    assert!(stdout.contains("Docs Site"), "{stdout}");

    // 2. `--unpublish --dry-run --json` previews removals without mutating remote.
    let head_before = harness.remote_head("gh-pages");
    let dry = harness.run(&["--unpublish", "--dry-run", "--json"], "");
    assert_eq!(dry.status.code(), Some(0), "{dry:?}");
    let dry_json: serde_json::Value = serde_json::from_slice(&dry.stdout).unwrap();
    assert_eq!(dry_json["dry_run"], true);
    assert_eq!(dry_json["pushed"], false);
    assert_eq!(dry_json["empty"], false);
    let removed: Vec<&str> = dry_json["removed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(removed.contains(&"index.html"), "{removed:?}");
    assert!(removed.contains(&"首页.html"), "{removed:?}");
    assert!(!removed.contains(&"CNAME"), "{removed:?}");
    assert_eq!(
        harness.remote_head("gh-pages"),
        head_before,
        "dry-run must not mutate remote"
    );

    // Declining confirmation on `--unpublish` exits 2 and leaves remote intact.
    let declined = harness.run(&["--unpublish"], "n\n");
    assert_eq!(declined.status.code(), Some(2), "{declined:?}");
    assert_eq!(harness.remote_head("gh-pages"), head_before);

    // 3. `--unpublish --unpublish-path <file> --yes` deletes only the target file.
    let single = harness.run(
        &[
            "--unpublish",
            "--unpublish-path",
            "子/页.html",
            "--yes",
            "--json",
        ],
        "",
    );
    assert_eq!(single.status.code(), Some(0), "{single:?}");
    let single_json: serde_json::Value = serde_json::from_slice(&single.stdout).unwrap();
    assert_eq!(single_json["pushed"], true);
    assert_eq!(single_json["removed"], 1);
    let files_after_single = harness.world.remote_files();
    assert!(
        !files_after_single.iter().any(|f| f == "子/页.html"),
        "{files_after_single:?}"
    );
    assert!(
        files_after_single.iter().any(|f| f == "首页.html"),
        "{files_after_single:?}"
    );
    assert!(
        files_after_single.iter().any(|f| f == "CNAME"),
        "{files_after_single:?}"
    );
    assert!(
        files_after_single.iter().any(|f| f == "docs/index.html"),
        "{files_after_single:?}"
    );

    // 4. `--unpublish --yes` removes the root Pica site while keeping CNAME and `docs/`.
    let unpub_root = harness.run(&["--unpublish", "--yes", "--json"], "");
    assert_eq!(unpub_root.status.code(), Some(0), "{unpub_root:?}");
    let unpub_root_json: serde_json::Value = serde_json::from_slice(&unpub_root.stdout).unwrap();
    assert_eq!(unpub_root_json["pushed"], true);
    let files_after_root = harness.world.remote_files();
    for removed_root in [
        "index.html",
        "首页.html",
        ".pica-published",
        "site.json",
        ".nojekyll",
    ] {
        assert!(
            !files_after_root.iter().any(|f| f == removed_root),
            "{removed_root} should be removed: {files_after_root:?}"
        );
    }
    assert!(
        files_after_root.iter().any(|f| f == "CNAME"),
        "CNAME must be preserved: {files_after_root:?}"
    );
    assert!(
        files_after_root.iter().any(|f| f == "docs/index.html"),
        "docs subdir site must be preserved: {files_after_root:?}"
    );

    // 5. Unpublishing `--subdir docs` leaves only non-Pica `CNAME`, and repeating is a no-op.
    let unpub_docs = harness.run(&["--subdir", "docs", "--unpublish", "--yes"], "");
    assert_eq!(unpub_docs.status.code(), Some(0), "{unpub_docs:?}");
    assert_eq!(harness.world.remote_files(), vec!["CNAME".to_owned()]);

    let repeat = harness.run(&["--subdir", "docs", "--unpublish", "--yes", "--json"], "");
    assert_eq!(repeat.status.code(), Some(0), "{repeat:?}");
    let repeat_json: serde_json::Value = serde_json::from_slice(&repeat.stdout).unwrap();
    assert_eq!(repeat_json["pushed"], false);
    assert_eq!(repeat_json["nothing_to_unpublish"], true);
}

#[test]
fn list_sites_and_unpublish_flag_conflicts_are_rejected_by_clap() {
    let world = World::new();
    let installed = Installed::new(&world.runtime);
    let conflict = installed
        .command()
        .args(["publish-site", "--list-sites", "--unpublish"])
        .output()
        .unwrap();
    assert_eq!(conflict.status.code(), Some(2), "{conflict:?}");

    let missing_unpublish = installed
        .command()
        .args(["publish-site", "--unpublish-path", "index.html"])
        .output()
        .unwrap();
    assert_eq!(
        missing_unpublish.status.code(),
        Some(2),
        "{missing_unpublish:?}"
    );
}
