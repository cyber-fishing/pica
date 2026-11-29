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
        stdout.contains("files:   6 to add, 0 to change, 0 to remove"),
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
