//! Driving the push shim directly: the global options Pica puts before every
//! git command, the arguments of a push as Pica builds them, and small
//! repositories to push from.

#![allow(dead_code)] // Each test binary uses a different part.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use pica_git::testing::push_shim;

use super::{Sandbox, write};

/// The global options Pica puts before every git command.
const PICA_GLOBALS: &[&str] = &[
    "--literal-pathspecs",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "commit.gpgSign=false",
    "-c",
    "protocol.ext.allow=never",
];

/// Runs the shim in `dir` with Pica's global options, then `args`.
pub fn shim_with(vars: &[(OsString, OsString)], dir: &Path, args: &[&str]) -> Output {
    Command::new(push_shim())
        .args(PICA_GLOBALS)
        .args(args)
        .current_dir(dir)
        .env_clear()
        .envs(vars.iter().map(|(name, value)| (name, value)))
        .output()
        .unwrap()
}

/// [`shim_with`] with the sandbox's environment.
pub fn shim(sandbox: &Sandbox, dir: &Path, args: &[&str]) -> Output {
    shim_with(&sandbox.vars(), dir, args)
}

pub fn code(output: &Output) -> Option<i32> {
    output.status.code()
}

pub fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

pub fn path_text(path: &Path) -> String {
    path.to_str().unwrap().to_owned()
}

/// The arguments of a push as Pica builds them, without the global options.
pub fn pica_push<'a>(flags: &[&'a str], remote: &'a str, refspec: &'a str) -> Vec<&'a str> {
    let mut args = vec!["push"];
    args.extend_from_slice(flags);
    args.extend(["--", remote, refspec]);
    args
}

/// The arguments of a `send-pack` as Pica builds them, without the global
/// options.
pub fn pica_send_pack<'a>(
    flags: &'a [&'a str],
    address: &'a str,
    refspec: &'a str,
) -> Vec<&'a str> {
    let mut args = vec!["send-pack"];
    args.extend_from_slice(flags);
    args.extend(["--", address, refspec]);
    args
}

/// Pushes `source` to `branch` of `remote` with `flags`, through the shim.
pub fn push_to(
    sandbox: &Sandbox,
    dir: &Path,
    remote: &str,
    source: &str,
    branch: &str,
    flags: &[&str],
) -> Output {
    let refspec = format!("{source}:refs/heads/{branch}");
    shim(sandbox, dir, &pica_push(flags, remote, &refspec))
}

/// A repository at `dir/name` with one commit per text in `texts`, on `main`.
/// Returns its path and the commit made for each text.
pub fn repo_with_commits(sandbox: &Sandbox, name: &str, texts: &[&str]) -> (PathBuf, Vec<String>) {
    let dir = sandbox.dir.path().join(name);
    fs::create_dir(&dir).unwrap();
    sandbox.raw(&dir, &["init", "-q", "-b", "main"]);
    sandbox.identify(&dir);
    let ids = texts
        .iter()
        .map(|text| commit(sandbox, &dir, text))
        .collect();
    (dir, ids)
}

/// Commits `text` as the content of `f.txt` on the current branch.
pub fn commit(sandbox: &Sandbox, dir: &Path, text: &str) -> String {
    write(dir, "f.txt", text);
    sandbox.raw(dir, &["add", "--all"]);
    sandbox.raw(dir, &["commit", "-q", "-m", text]);
    sandbox.head(dir)
}

/// The commit a branch of `remote` points at; empty when the branch is absent.
pub fn branch_at(sandbox: &Sandbox, remote: &Path, branch: &str) -> String {
    let refname = format!("refs/heads/{branch}");
    sandbox.raw(
        remote,
        &["for-each-ref", "--format=%(objectname)", refname.as_str()],
    )
}
