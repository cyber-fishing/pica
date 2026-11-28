//! What the push shim does with a push Pica makes: the branch it creates,
//! moves, refuses or leaves alone, and the remote and upstream it records.
//! Routing and refusals are in shim_routing.rs.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod support;

use std::path::PathBuf;

use support::shim::{
    branch_at, code, commit, path_text, pica_push, push_to, repo_with_commits, shim, stderr,
};
use support::{NAME, Sandbox};

/// A second bare repository, named with a space, CJK and an emoji.
fn second_remote(sandbox: &Sandbox) -> PathBuf {
    sandbox.raw(
        sandbox.dir.path(),
        &["init", "--bare", "-q", "-b", "main", "other 远 端🙂.git"],
    );
    sandbox.dir.path().join("other 远 端🙂.git")
}

#[test]
fn a_new_branch_is_pushed_under_the_name_pica_gives() {
    let sandbox = Sandbox::new();
    let (work, ids) = repo_with_commits(&sandbox, NAME, &["one"]);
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
    assert_eq!(branch_at(&sandbox, &sandbox.remote, "main"), ids[0]);
}

#[test]
fn a_fast_forward_moves_the_branch() {
    let sandbox = Sandbox::new();
    let (work, ids) = repo_with_commits(&sandbox, NAME, &["one", "two"]);
    let remote = path_text(&sandbox.remote);
    let first = push_to(&sandbox, &work, &remote, &ids[0], "main", &["--quiet"]);
    assert_eq!(code(&first), Some(0), "{}", stderr(&first));
    let output = push_to(&sandbox, &work, &remote, &ids[1], "main", &["--quiet"]);
    assert_eq!(code(&output), Some(0), "{}", stderr(&output));
    assert_eq!(branch_at(&sandbox, &sandbox.remote, "main"), ids[1]);
}

#[test]
fn a_non_fast_forward_is_rejected_and_nothing_moves() {
    let sandbox = Sandbox::new();
    let (work, ids) = repo_with_commits(&sandbox, NAME, &["one", "two"]);
    let remote = path_text(&sandbox.remote);
    push_to(&sandbox, &work, &remote, &ids[1], "main", &["--quiet"]);
    sandbox.raw(&work, &["checkout", "-q", "-b", "side", &ids[0]]);
    let sibling = commit(&sandbox, &work, "three");

    let output = push_to(&sandbox, &work, &remote, &sibling, "main", &["--quiet"]);
    assert_eq!(code(&output), Some(1), "{}", stderr(&output));
    let text = stderr(&output);
    assert!(
        text.contains("[rejected]") && text.contains("non-fast-forward"),
        "{text}"
    );
    assert_eq!(branch_at(&sandbox, &sandbox.remote, "main"), ids[1]);
}

#[test]
fn a_forced_push_replaces_the_branch_by_flag_and_by_plus() {
    let sandbox = Sandbox::new();
    let (work, ids) = repo_with_commits(&sandbox, NAME, &["one", "two"]);
    let remote = path_text(&sandbox.remote);
    push_to(&sandbox, &work, &remote, &ids[1], "main", &["--quiet"]);
    sandbox.raw(&work, &["checkout", "-q", "-b", "side", &ids[0]]);
    let sibling = commit(&sandbox, &work, "three");

    let by_flag = push_to(
        &sandbox,
        &work,
        &remote,
        &sibling,
        "main",
        &["--quiet", "--force"],
    );
    assert_eq!(code(&by_flag), Some(0), "{}", stderr(&by_flag));
    assert_eq!(branch_at(&sandbox, &sandbox.remote, "main"), sibling);

    let refspec = format!("+{}:refs/heads/main", ids[1]);
    let by_plus = shim(&sandbox, &work, &pica_push(&["-q"], &remote, &refspec));
    assert_eq!(code(&by_plus), Some(0), "{}", stderr(&by_plus));
    assert_eq!(branch_at(&sandbox, &sandbox.remote, "main"), ids[1]);
}

#[test]
fn a_lease_that_no_longer_matches_is_stale_and_a_matching_one_replaces() {
    let sandbox = Sandbox::new();
    let (work, ids) = repo_with_commits(&sandbox, NAME, &["one", "two"]);
    let remote = path_text(&sandbox.remote);
    push_to(&sandbox, &work, &remote, &ids[0], "main", &["--quiet"]);
    push_to(&sandbox, &work, &remote, &ids[1], "main", &["--quiet"]);
    sandbox.raw(&work, &["checkout", "-q", "-b", "side", &ids[0]]);
    let sibling = commit(&sandbox, &work, "three");
    let refspec = format!("{sibling}:refs/heads/main");

    let lease_old = format!("--force-with-lease=refs/heads/main:{}", ids[0]);
    let stale = shim(
        &sandbox,
        &work,
        &pica_push(&["--quiet", lease_old.as_str()], &remote, &refspec),
    );
    assert_eq!(code(&stale), Some(1), "{}", stderr(&stale));
    assert!(stderr(&stale).contains("stale info"), "{}", stderr(&stale));
    assert_eq!(branch_at(&sandbox, &sandbox.remote, "main"), ids[1]);

    let lease_now = format!("--force-with-lease=refs/heads/main:{}", ids[1]);
    let matching = shim(
        &sandbox,
        &work,
        &pica_push(&["--quiet", lease_now.as_str()], &remote, &refspec),
    );
    assert_eq!(code(&matching), Some(0), "{}", stderr(&matching));
    assert_eq!(branch_at(&sandbox, &sandbox.remote, "main"), sibling);
}

#[test]
fn pushing_what_the_remote_has_is_up_to_date() {
    let sandbox = Sandbox::new();
    let (work, ids) = repo_with_commits(&sandbox, NAME, &["one"]);
    let remote = path_text(&sandbox.remote);
    push_to(&sandbox, &work, &remote, &ids[0], "main", &["--quiet"]);
    let output = push_to(&sandbox, &work, &remote, &ids[0], "main", &["--quiet"]);
    assert_eq!(code(&output), Some(0), "{}", stderr(&output));
    assert!(
        stderr(&output).contains("up-to-date"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn a_named_remote_resolves_through_pushurl_then_url() {
    let sandbox = Sandbox::new();
    let (work, ids) = repo_with_commits(&sandbox, NAME, &["one"]);
    let other = second_remote(&sandbox);
    sandbox.raw(
        &work,
        &["remote", "add", "origin", &path_text(&sandbox.remote)],
    );
    sandbox.raw(
        &work,
        &["config", "remote.origin.pushurl", &path_text(&other)],
    );

    let to_push_url = push_to(&sandbox, &work, "origin", &ids[0], "main", &["--quiet"]);
    assert_eq!(code(&to_push_url), Some(0), "{}", stderr(&to_push_url));
    assert_eq!(branch_at(&sandbox, &other, "main"), ids[0]);
    assert_eq!(branch_at(&sandbox, &sandbox.remote, "main"), "");

    sandbox.raw(&work, &["config", "--unset", "remote.origin.pushurl"]);
    let to_url = push_to(&sandbox, &work, "origin", &ids[0], "main", &["--quiet"]);
    assert_eq!(code(&to_url), Some(0), "{}", stderr(&to_url));
    assert_eq!(branch_at(&sandbox, &sandbox.remote, "main"), ids[0]);
}

#[test]
fn set_upstream_records_the_branch_and_the_tracking_ref_follows() {
    let sandbox = Sandbox::new();
    let (work, ids) = repo_with_commits(&sandbox, NAME, &["one"]);
    sandbox.raw(
        &work,
        &["remote", "add", "origin", &path_text(&sandbox.remote)],
    );
    let branch = "feat-中文🙂";
    sandbox.raw(&work, &["checkout", "-q", "-b", branch]);
    let tip = commit(&sandbox, &work, "two");

    let output = shim(&sandbox, &work, &["push", "-q", "-u", "origin", branch]);
    assert_eq!(code(&output), Some(0), "{}", stderr(&output));
    let remote_key = format!("branch.{branch}.remote");
    let merge_key = format!("branch.{branch}.merge");
    assert_eq!(
        sandbox.raw(&work, &["config", remote_key.as_str()]),
        "origin"
    );
    assert_eq!(
        sandbox.raw(&work, &["config", merge_key.as_str()]),
        format!("refs/heads/{branch}")
    );
    let tracking = format!("refs/remotes/origin/{branch}");
    assert_eq!(sandbox.raw(&work, &["rev-parse", tracking.as_str()]), tip);

    let by_sha = format!("{}:refs/heads/fromsha", ids[0]);
    let output = shim(
        &sandbox,
        &work,
        &["push", "-q", "-u", "origin", by_sha.as_str()],
    );
    assert_eq!(code(&output), Some(0), "{}", stderr(&output));
    let config = sandbox.raw(&work, &["config", "--get-regexp", "^branch\\."]);
    assert!(!config.contains("fromsha"), "{config}");
}
