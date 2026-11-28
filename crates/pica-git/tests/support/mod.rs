//! A sandbox of temporary repositories: a bare "remote", clones of it, and an
//! isolated HOME so the developer's own git config and credentials never take
//! part. Nothing here touches the network.
//!
//! No test reaches a real `git push`. Pica's git and the fixtures' pushes both
//! run through the push shim (`pica_git::testing::push_shim`); [`Sandbox::raw`]
//! refuses `push` outright.

#![allow(dead_code)] // Each test binary uses a different part.

pub mod shim;

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use pica_git::testing::push_shim;
use pica_git::{CancelToken, GitConfig, GitEnv, Repo};
use tempfile::TempDir;

pub struct Sandbox {
    pub dir: TempDir,
    pub home: PathBuf,
    pub remote: PathBuf,
}

/// A folder name with a space, CJK and an emoji, to prove none of them matter.
pub const NAME: &str = "笔记 本🙂";

impl Sandbox {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let home = dir.path().join("home");
        fs::create_dir(&home).expect("home");
        let remote = dir.path().join("remote 远端.git");
        let sandbox = Self { dir, home, remote };
        sandbox.raw(
            sandbox.dir.path(),
            &["init", "--bare", "-b", "main", "remote 远端.git"],
        );
        sandbox
    }

    pub fn vars(&self) -> Vec<(OsString, OsString)> {
        vec![
            ("PATH".into(), std::env::var_os("PATH").unwrap_or_default()),
            ("HOME".into(), self.home.clone().into()),
            ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ]
    }

    /// Pica's own git: the push shim stands in for `git`, so every command is
    /// the real one except that a push becomes a send-pack.
    pub fn config(&self) -> GitConfig {
        GitConfig::new(push_shim(), GitEnv::from_vars(self.vars()))
    }

    /// Plain git with the same isolation, for setting up and for checking
    /// results independently of the crate under test. It never pushes: use
    /// [`Sandbox::push`].
    pub fn raw(&self, dir: &Path, args: &[&str]) -> String {
        assert_ne!(
            args.first(),
            Some(&"push"),
            "plain git never pushes; use Sandbox::push"
        );
        self.run(dir, Path::new("git"), args)
    }

    /// `git push` through the push shim, which runs `send-pack` in its place.
    pub fn push(&self, dir: &Path, args: &[&str]) -> String {
        let mut all = vec!["push"];
        all.extend_from_slice(args);
        self.run(dir, &push_shim(), &all)
    }

    fn run(&self, dir: &Path, program: &Path, args: &[&str]) -> String {
        let output = Command::new(program)
            .args(args)
            .current_dir(dir)
            .env_clear()
            .envs(self.vars())
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    pub fn identify(&self, repo: &Path) {
        self.raw(repo, &["config", "user.name", "Tester"]);
        self.raw(repo, &["config", "user.email", "tester@example.invalid"]);
    }

    /// A clone of the remote named `name` with an identity.
    pub fn clone_remote(&self, name: &str) -> PathBuf {
        let path = self.dir.path().join(name);
        self.raw(
            self.dir.path(),
            &[
                "clone",
                "--quiet",
                self.remote.to_str().expect("utf-8"),
                name,
            ],
        );
        self.identify(&path);
        path
    }

    /// A clone whose `main` already has one commit on the remote.
    pub fn seeded_clone(&self, name: &str) -> PathBuf {
        let path = self.clone_remote(name);
        write(&path, "readme.md", "# 起点\n");
        self.raw(&path, &["checkout", "-q", "-b", "main"]);
        self.raw(&path, &["add", "--all"]);
        self.raw(&path, &["commit", "-q", "-m", "seed"]);
        self.push(&path, &["-q", "-u", "origin", "main"]);
        path
    }

    pub fn repo(&self, workspace: &Path) -> Repo {
        Repo::discover(&self.config(), workspace, &CancelToken::new())
            .expect("discover")
            .expect("a repository")
    }

    pub fn head(&self, repo: &Path) -> String {
        self.raw(repo, &["rev-parse", "HEAD"])
    }

    pub fn remote_head(&self) -> String {
        self.raw(&self.remote, &["rev-parse", "main"])
    }
}

/// An executable shell script at `dir/name` that runs `body`.
pub fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// A hook or filter stand-in that records that it ran, so a test can tell
/// whether git executed it.
pub struct Trap {
    pub marker: PathBuf,
}

impl Trap {
    /// The marker and the program to install as the hook or filter.
    pub fn new(sandbox: &Sandbox, name: &str) -> (Self, PathBuf) {
        let marker = sandbox.dir.path().join(format!("ran-{name}"));
        let program = script(
            sandbox.dir.path(),
            &format!("trap-{name}"),
            &format!("echo \"$0\" >> '{}'\ncat", marker.display()),
        );
        (Self { marker }, program)
    }

    pub fn ran(&self) -> bool {
        self.marker.exists()
    }

    pub fn reset(&self) {
        fs::remove_file(&self.marker).ok();
    }
}

pub fn write(dir: &Path, relative: &str, content: &str) {
    let path = dir.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("mkdir");
    }
    fs::write(path, content).expect("write");
}

pub fn read(dir: &Path, relative: &str) -> String {
    fs::read_to_string(dir.join(relative)).expect("read")
}

pub fn never_cancelled() -> CancelToken {
    CancelToken::new()
}
