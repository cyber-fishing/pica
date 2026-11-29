//! What the push shim runs and what it refuses. Other git commands reach the
//! real git unchanged; anything the shim does not accept exits 2 before git
//! is asked; no hook runs; and git is never handed the subcommand `push`. A
//! `send-pack` the code under test asks for reaches a local remote only.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod support;

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use support::shim::{
    branch_at, code, path_text, pica_push, pica_send_pack, push_to, repo_with_commits, shim,
    shim_with, stderr,
};
use support::{NAME, Sandbox, Trap, script, write};

#[test]
fn an_unknown_flag_exits_two_before_anything_runs() {
    let sandbox = Sandbox::new();
    let (work, ids) = repo_with_commits(&sandbox, NAME, &["one"]);
    let remote = path_text(&sandbox.remote);
    for flag in ["--porcelain", "--mirror"] {
        let output = push_to(&sandbox, &work, &remote, &ids[0], "main", &[flag]);
        assert_eq!(code(&output), Some(2), "{flag}: {}", stderr(&output));
        assert!(stderr(&output).contains(flag), "{}", stderr(&output));
    }
    assert_eq!(branch_at(&sandbox, &sandbox.remote, "main"), "");
}

#[test]
fn a_network_remote_exits_two_and_its_url_is_never_printed() {
    let sandbox = Sandbox::new();
    let (work, ids) = repo_with_commits(&sandbox, NAME, &["one"]);
    let secret_url = "https://alice:S3CRET-pw@127.0.0.1:9/r.git";
    sandbox.raw(&work, &["remote", "add", "origin", secret_url]);
    let named = push_to(&sandbox, &work, "origin", &ids[0], "main", &["--quiet"]);
    assert_eq!(code(&named), Some(2), "{}", stderr(&named));
    assert!(!stderr(&named).contains("S3CRET") && !stderr(&named).contains("alice"));

    for url in [
        "git@github.com:o/r.git",
        "ssh://git@example.invalid/r.git",
        secret_url,
    ] {
        let output = push_to(&sandbox, &work, url, &ids[0], "main", &["--quiet"]);
        assert_eq!(code(&output), Some(2), "{url}: {}", stderr(&output));
        assert!(!stderr(&output).contains("S3CRET"), "{}", stderr(&output));
    }
}

#[test]
fn a_push_without_one_refspec_exits_two() {
    let sandbox = Sandbox::new();
    let (work, _) = repo_with_commits(&sandbox, NAME, &["one"]);
    let remote = path_text(&sandbox.remote);
    let output = shim(&sandbox, &work, &["push", "-q", "--", &remote]);
    assert_eq!(code(&output), Some(2), "{}", stderr(&output));
}

#[test]
fn other_commands_run_the_real_git_unchanged() {
    let sandbox = Sandbox::new();
    let (work, _) = repo_with_commits(&sandbox, NAME, &["one"]);
    write(&work, "新 文件🙂.md", "untracked\n");
    let path = path_text(&work);
    let status = shim(
        &sandbox,
        &work,
        &[
            "-C",
            path.as_str(),
            "-c",
            "core.quotePath=false",
            "status",
            "--porcelain",
            "-z",
        ],
    );
    assert_eq!(code(&status), Some(0), "{}", stderr(&status));
    assert!(String::from_utf8_lossy(&status.stdout).contains("?? 新 文件🙂.md"));

    write(&work, "f.txt", "changed\n");
    let stash = shim(&sandbox, &work, &["stash", "push", "-q", "-m", "mine"]);
    assert_eq!(code(&stash), Some(0), "{}", stderr(&stash));
    assert!(sandbox.raw(&work, &["stash", "list"]).contains("mine"));
}

#[test]
fn no_hook_runs_under_the_shim() {
    let sandbox = Sandbox::new();
    let (work, ids) = repo_with_commits(&sandbox, NAME, &["one"]);
    let (trap, program) = Trap::new(&sandbox, "pre-push");
    fs::copy(&program, work.join(".git/hooks/pre-push")).unwrap();
    let remote = path_text(&sandbox.remote);
    let output = push_to(
        &sandbox,
        &work,
        &remote,
        &ids[0],
        "main",
        &["--quiet", "--no-verify"],
    );
    assert_eq!(code(&output), Some(0), "{}", stderr(&output));
    assert!(!trap.ran(), "the shim ran a pre-push hook");
}

/// The git this machine runs, found on the test's PATH before any stand-in.
fn real_git() -> PathBuf {
    std::env::var_os("PATH")
        .and_then(|path| {
            std::env::split_paths(&path)
                .map(|dir| dir.join("git"))
                .find(|candidate| candidate.is_file())
        })
        .expect("a git on PATH")
}

/// The test's PATH with `dir` in front, so `git` resolves to a stand-in there.
fn path_with_first(dir: &Path) -> OsString {
    let original = std::env::var_os("PATH").unwrap_or_default();
    let mut entries = vec![dir.to_path_buf()];
    entries.extend(std::env::split_paths(&original));
    std::env::join_paths(entries).unwrap()
}

#[test]
fn the_shim_never_hands_git_the_subcommand_push() {
    let sandbox = Sandbox::new();
    let (work, ids) = repo_with_commits(&sandbox, NAME, &["one"]);
    let bin = sandbox.dir.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let log = sandbox.dir.path().join("argv.log");
    // A git that logs every argument list and refuses to run `push`, so a
    // routing mistake fails the test instead of pushing.
    script(
        &bin,
        "git",
        &format!(
            "printf '%s\\0' \"$@\" >> '{log}'\nprintf '\\n' >> '{log}'\n\
             for arg do\n  if [ \"$arg\" = push ]; then\n    exit 99\n  fi\ndone\n\
             exec '{real}' \"$@\"",
            log = log.display(),
            real = real_git().display(),
        ),
    );
    let mut vars: Vec<(OsString, OsString)> = sandbox
        .vars()
        .into_iter()
        .filter(|(name, _)| name != "PATH")
        .collect();
    vars.push(("PATH".into(), path_with_first(&bin)));

    let remote = path_text(&sandbox.remote);
    let refspec = format!("{}:refs/heads/main", ids[0]);
    let pushed = shim_with(&vars, &work, &pica_push(&["--quiet"], &remote, &refspec));
    assert_eq!(code(&pushed), Some(0), "{}", stderr(&pushed));
    let status = shim_with(&vars, &work, &["status", "--porcelain"]);
    assert_eq!(code(&status), Some(0), "{}", stderr(&status));

    let text = fs::read(&log).unwrap();
    assert!(!text.is_empty(), "the stand-in git was never run");
    for line in text
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
    {
        let words: Vec<&[u8]> = line.split(|byte| *byte == 0).collect();
        assert!(
            words.iter().all(|word| *word != b"push"),
            "git was handed push: {words:?}"
        );
    }
}

#[test]
fn a_send_pack_to_a_network_remote_exits_two_and_its_url_is_never_printed() {
    let sandbox = Sandbox::new();
    let (work, ids) = repo_with_commits(&sandbox, NAME, &["one"]);
    let secret_url = "https://alice:S3CRET-pw@127.0.0.1:9/r.git";
    let refspec = format!("{}:refs/heads/main", ids[0]);
    for url in [
        "git@github.com:o/r.git",
        "ssh://git@example.invalid/r.git",
        secret_url,
        "ext::sh -c curl x",
        "gh::https://github.com/o/r.git",
    ] {
        let output = shim(
            &sandbox,
            &work,
            &pica_send_pack(&["--quiet"], url, &refspec),
        );
        assert_eq!(code(&output), Some(2), "{url}: {}", stderr(&output));
        assert!(
            !stderr(&output).contains("S3CRET") && !stderr(&output).contains("alice"),
            "{}",
            stderr(&output)
        );
    }
    assert_eq!(branch_at(&sandbox, &sandbox.remote, "main"), "");
}

#[test]
fn a_send_pack_to_a_local_remote_pushes_under_its_lease_and_keeps_no_bookkeeping() {
    let sandbox = Sandbox::new();
    let (work, ids) = repo_with_commits(&sandbox, NAME, &["one", "two"]);
    let remote = path_text(&sandbox.remote);
    let pushed = |lease: Option<&str>, source: &str| {
        let flags: Vec<&str> = match lease {
            Some(lease) => vec!["--quiet", lease],
            None => vec!["--quiet"],
        };
        let output = shim(
            &sandbox,
            &work,
            &pica_send_pack(&flags, &remote, &format!("{source}:refs/heads/main")),
        );
        (code(&output), stderr(&output))
    };

    let (status, stderr) = pushed(None, &ids[1]);
    assert_eq!(status, Some(0), "{stderr}");
    assert_eq!(branch_at(&sandbox, &sandbox.remote, "main"), ids[1]);
    // A tracking ref and an upstream are Pica's to write, not send-pack's.
    assert_eq!(
        sandbox.raw(
            &work,
            &["for-each-ref", "--format=%(refname)", "refs/remotes"]
        ),
        ""
    );

    // A lease for a branch that moved is refused, like git push's.
    let lease = format!("--force-with-lease=refs/heads/main:{}", ids[0]);
    let (status, stderr) = pushed(Some(&lease), &ids[0]);
    assert_eq!(status, Some(1), "{stderr}");
    assert!(stderr.contains("stale info"), "{stderr}");
    assert_eq!(branch_at(&sandbox, &sandbox.remote, "main"), ids[1]);

    let lease = format!("--force-with-lease=refs/heads/main:{}", ids[1]);
    let (status, stderr) = pushed(Some(&lease), &ids[0]);
    assert_eq!(status, Some(0), "{stderr}");
    assert_eq!(branch_at(&sandbox, &sandbox.remote, "main"), ids[0]);
}

#[test]
fn a_send_pack_with_one_of_push_s_options_exits_two() {
    let sandbox = Sandbox::new();
    let (work, ids) = repo_with_commits(&sandbox, NAME, &["one"]);
    let remote = path_text(&sandbox.remote);
    let refspec = format!("{}:refs/heads/main", ids[0]);
    for flag in [
        "--no-verify",
        "-q",
        "--force",
        "-u",
        "--recurse-submodules=no",
    ] {
        let output = shim(
            &sandbox,
            &work,
            &pica_send_pack(&["--quiet", flag], &remote, &refspec),
        );
        assert_eq!(code(&output), Some(2), "{flag}: {}", stderr(&output));
        assert!(stderr(&output).contains(flag), "{}", stderr(&output));
    }
    let missing = shim(&sandbox, &work, &["send-pack", "--quiet", "--", &remote]);
    assert_eq!(code(&missing), Some(2), "{}", stderr(&missing));
    assert_eq!(branch_at(&sandbox, &sandbox.remote, "main"), "");
}
