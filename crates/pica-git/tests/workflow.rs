//! The everyday flow against local temporary repositories: status, diff,
//! stage, commit, fast-forward pull, push, refusals and conflicts.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod support;

use std::path::{Path, PathBuf};

use pica_git::{
    Change, ConflictKind, DiffSide, GitError, InProgress, PullOutcome, Repo, Resolution,
};
use support::{NAME, Sandbox, never_cancelled, read, write};

fn paths(names: &[&str]) -> Vec<PathBuf> {
    names.iter().map(PathBuf::from).collect()
}

#[test]
fn a_folder_outside_any_repository_has_none() {
    let sandbox = Sandbox::new();
    let plain = sandbox.dir.path().join("plain");
    std::fs::create_dir(&plain).unwrap();
    let found = Repo::discover(&sandbox.config(), &plain, &never_cancelled()).unwrap();
    assert!(found.is_none());
}

#[test]
fn status_lists_every_kind_of_change_with_awkward_names() {
    let sandbox = Sandbox::new();
    let work = sandbox.seeded_clone(NAME);
    write(&work, "新 文件🙂.md", "新\n");
    write(&work, "readme.md", "# 起点\n改了\n");
    write(&work, "子 目录/深.md", "深\n");
    write(&work, ".pica-session.json", "{}");
    write(&work, ".pica-recovery/draft.md", "x");
    sandbox.raw(&work, &["add", "readme.md"]);

    let status = sandbox.repo(&work).status(&never_cancelled()).unwrap();

    assert_eq!(status.branch.head.as_deref(), Some("main"));
    assert_eq!(status.branch.upstream.as_deref(), Some("origin/main"));
    assert_eq!(
        (status.branch.ahead, status.branch.behind),
        (Some(0), Some(0))
    );
    assert_eq!(status.remotes.len(), 1);
    let names: Vec<_> = status.entries.iter().map(|e| e.path.clone()).collect();
    assert_eq!(
        names,
        paths(&["readme.md", "子 目录/深.md", "新 文件🙂.md"])
    );
    let readme = &status.entries[0];
    assert_eq!(readme.index, Some(Change::Modified));
    assert!(status.entries[1].untracked && status.entries[2].untracked);
    assert_eq!(status.outside_changes, 0);
}

#[test]
fn diffs_show_unstaged_staged_and_untracked_files() {
    let sandbox = Sandbox::new();
    let work = sandbox.seeded_clone(NAME);
    let repo = sandbox.repo(&work);
    write(&work, "readme.md", "# 起点\n第二行🙂\n");
    write(&work, "新.md", "全新\n");
    let cancel = never_cancelled();

    let unstaged = repo
        .diff(Path::new("readme.md"), DiffSide::Unstaged, false, &cancel)
        .unwrap();
    assert!(unstaged.text.contains("+第二行🙂"), "{}", unstaged.text);
    let staged = repo
        .diff(Path::new("readme.md"), DiffSide::Staged, false, &cancel)
        .unwrap();
    assert!(staged.text.is_empty());

    repo.stage(&paths(&["readme.md"]), &cancel).unwrap();
    let staged = repo
        .diff(Path::new("readme.md"), DiffSide::Staged, false, &cancel)
        .unwrap();
    assert!(staged.text.contains("+第二行🙂"));

    let untracked = repo
        .diff(Path::new("新.md"), DiffSide::Unstaged, true, &cancel)
        .unwrap();
    assert!(untracked.text.contains("+全新"), "{}", untracked.text);
}

#[test]
fn stage_unstage_and_commit_including_the_first_commit() {
    let sandbox = Sandbox::new();
    let work = sandbox.dir.path().join(NAME);
    sandbox.raw(sandbox.dir.path(), &["init", "-q", "-b", "main", NAME]);
    sandbox.identify(&work);
    write(&work, "你好 world🙂.md", "hi\n");
    let repo = sandbox.repo(&work);
    let cancel = never_cancelled();

    assert!(matches!(
        repo.commit("x", &cancel),
        Err(GitError::NothingToCommit)
    ));
    repo.stage(&paths(&["你好 world🙂.md"]), &cancel).unwrap();
    let status = repo.status(&cancel).unwrap();
    assert_eq!(status.staged().count(), 1);
    assert!(status.branch.unborn);

    repo.unstage(&paths(&["你好 world🙂.md"]), &cancel).unwrap();
    assert_eq!(repo.status(&cancel).unwrap().staged().count(), 0);

    repo.stage(&paths(&["你好 world🙂.md"]), &cancel).unwrap();
    assert!(matches!(
        repo.commit("  \n", &cancel),
        Err(GitError::EmptyMessage)
    ));
    let committed = repo.commit("首次提交 🙂\n\n正文", &cancel).unwrap();
    assert!(!committed.id.is_empty());
    assert_eq!(
        sandbox.raw(&work, &["log", "-1", "--format=%B"]),
        "首次提交 🙂\n\n正文"
    );
    assert!(repo.status(&cancel).unwrap().entries.is_empty());
}

#[test]
fn staging_a_deletion_and_a_path_with_glob_characters() {
    let sandbox = Sandbox::new();
    let work = sandbox.seeded_clone("g");
    write(&work, "a*b[1].md", "star\n");
    write(&work, "axb1.md", "other\n");
    let repo = sandbox.repo(&work);
    let cancel = never_cancelled();

    repo.stage(&paths(&["a*b[1].md"]), &cancel).unwrap();
    let staged: Vec<_> = repo
        .status(&cancel)
        .unwrap()
        .staged()
        .map(|e| e.path.clone())
        .collect();
    assert_eq!(
        staged,
        paths(&["a*b[1].md"]),
        "the glob must not match axb1.md"
    );

    std::fs::remove_file(work.join("readme.md")).unwrap();
    repo.stage(&paths(&["readme.md"]), &cancel).unwrap();
    let status = repo.status(&cancel).unwrap();
    let deleted = status
        .entries
        .iter()
        .find(|e| e.path == Path::new("readme.md"));
    assert_eq!(deleted.and_then(|e| e.index), Some(Change::Deleted));
}

#[test]
fn paths_that_escape_the_workspace_are_refused() {
    let sandbox = Sandbox::new();
    let work = sandbox.seeded_clone("e");
    let repo = sandbox.repo(&work);
    let cancel = never_cancelled();
    for bad in ["../x.md", "/etc/hosts"] {
        assert!(matches!(
            repo.stage(&paths(&[bad]), &cancel),
            Err(GitError::PathOutsideWorkspace(_))
        ));
    }
}

#[test]
fn a_missing_identity_is_reported_not_invented() {
    let sandbox = Sandbox::new();
    let work = sandbox.dir.path().join("anon");
    sandbox.raw(sandbox.dir.path(), &["init", "-q", "-b", "main", "anon"]);
    sandbox.raw(&work, &["config", "user.useConfigOnly", "true"]);
    write(&work, "a.md", "a\n");
    let repo = sandbox.repo(&work);
    let cancel = never_cancelled();
    repo.stage(&paths(&["a.md"]), &cancel).unwrap();
    let error = repo.commit("m", &cancel).unwrap_err();
    assert!(matches!(error, GitError::IdentityMissing), "{error}");
}

#[test]
fn first_push_names_its_target_and_records_the_upstream() {
    let sandbox = Sandbox::new();
    let work = sandbox.dir.path().join(NAME);
    sandbox.raw(sandbox.dir.path(), &["init", "-q", "-b", "main", NAME]);
    sandbox.identify(&work);
    sandbox.raw(
        &work,
        &["remote", "add", "origin", sandbox.remote.to_str().unwrap()],
    );
    write(&work, "a.md", "a\n");
    let repo = sandbox.repo(&work);
    let cancel = never_cancelled();
    repo.stage(&paths(&["a.md"]), &cancel).unwrap();
    repo.commit("first", &cancel).unwrap();

    let plan = repo.push_plan(&cancel).unwrap();
    assert_eq!(plan.remote, "origin");
    assert_eq!(
        (plan.local_branch.as_str(), plan.remote_branch.as_str()),
        ("main", "main")
    );
    assert!(plan.sets_upstream);
    assert!(plan.url.ends_with("remote 远端.git"), "{}", plan.url);

    repo.push(&plan, &cancel, None).unwrap();
    assert_eq!(sandbox.remote_head(), sandbox.head(&work));
    let status = repo.status(&cancel).unwrap();
    assert_eq!(status.branch.upstream.as_deref(), Some("origin/main"));
    assert!(!repo.push_plan(&cancel).unwrap().sets_upstream);
}

#[test]
fn a_second_clone_pushes_and_the_first_fast_forwards() {
    let sandbox = Sandbox::new();
    let first = sandbox.seeded_clone("first");
    let second = sandbox.clone_remote("second");
    write(&second, "新增/远端 🙂.md", "from remote\n");
    write(&second, "readme.md", "# 起点\n远端改\n");
    sandbox.raw(&second, &["add", "--all"]);
    sandbox.raw(&second, &["commit", "-q", "-m", "remote work"]);
    sandbox.push(&second, &["-q", "origin", "main"]);

    let repo = sandbox.repo(&first);
    let cancel = never_cancelled();
    let outcome = repo.pull(&cancel, None).unwrap();

    let PullOutcome::FastForwarded { commits, changed } = outcome else {
        panic!("expected a fast-forward");
    };
    assert_eq!(commits, 1);
    assert_eq!(changed, paths(&["readme.md", "新增/远端 🙂.md"]));
    assert_eq!(read(&first, "readme.md"), "# 起点\n远端改\n");
    assert_eq!(sandbox.head(&first), sandbox.remote_head());
    assert_eq!(repo.pull(&cancel, None).unwrap(), PullOutcome::UpToDate);
}

#[test]
fn a_subfolder_workspace_sees_and_reports_paths_relative_to_itself() {
    let sandbox = Sandbox::new();
    let first = sandbox.seeded_clone("first");
    write(&first, "docs/一.md", "1\n");
    sandbox.raw(&first, &["add", "--all"]);
    sandbox.raw(&first, &["commit", "-q", "-m", "docs"]);
    sandbox.push(&first, &["-q", "origin", "main"]);
    let second = sandbox.clone_remote("second");
    write(&second, "docs/一.md", "1 改\n");
    write(&second, "elsewhere.md", "x\n");
    sandbox.raw(&second, &["add", "--all"]);
    sandbox.raw(&second, &["commit", "-q", "-m", "more"]);
    sandbox.push(&second, &["-q", "origin", "main"]);

    write(&first, "docs/二 2.md", "2\n");
    write(&first, "top.md", "outside\n");
    sandbox.raw(&first, &["add", "top.md"]);
    let repo = sandbox.repo(&first.join("docs"));
    let cancel = never_cancelled();

    let status = repo.status(&cancel).unwrap();
    let names: Vec<_> = status.entries.iter().map(|e| e.path.clone()).collect();
    assert_eq!(names, paths(&["二 2.md"]));
    assert_eq!((status.outside_changes, status.outside_staged), (1, 1));
    repo.stage(&paths(&["二 2.md"]), &cancel).unwrap();
    assert!(matches!(
        repo.commit("m", &cancel),
        Err(GitError::StagedOutsideWorkspace(1))
    ));
    sandbox.raw(&first, &["reset", "-q", "top.md"]);
    repo.commit("docs only", &cancel).unwrap();

    // Pulling now diverges (a local commit); drop it to test the subfolder paths.
    sandbox.raw(&first, &["reset", "-q", "--hard", "origin/main"]);
    let PullOutcome::FastForwarded { changed, .. } = repo.pull(&cancel, None).unwrap() else {
        panic!("expected a fast-forward");
    };
    assert_eq!(
        changed,
        paths(&["一.md"]),
        "elsewhere.md is outside the workspace"
    );
}

#[test]
fn diverged_branches_never_merge_and_a_push_is_rejected() {
    let sandbox = Sandbox::new();
    let first = sandbox.seeded_clone("first");
    let second = sandbox.clone_remote("second");
    write(&second, "r.md", "remote\n");
    sandbox.raw(&second, &["add", "--all"]);
    sandbox.raw(&second, &["commit", "-q", "-m", "remote"]);
    sandbox.push(&second, &["-q", "origin", "main"]);

    write(&first, "l.md", "local\n");
    sandbox.raw(&first, &["add", "--all"]);
    sandbox.raw(&first, &["commit", "-q", "-m", "local"]);
    let before = sandbox.head(&first);
    let repo = sandbox.repo(&first);
    let cancel = never_cancelled();

    let error = repo.pull(&cancel, None).unwrap_err();
    assert!(
        matches!(
            error,
            GitError::NotFastForward {
                ahead: 1,
                behind: 1
            }
        ),
        "{error}"
    );
    assert_eq!(sandbox.head(&first), before, "no merge, no rebase");
    assert!(!first.join("r.md").exists());

    let plan = repo.push_plan(&cancel).unwrap();
    assert_eq!(plan.ahead, Some(1));
    let error = repo.push(&plan, &cancel, None).unwrap_err();
    assert!(matches!(error, GitError::PushRejected { .. }), "{error}");
    assert_ne!(sandbox.remote_head(), before);
}

#[test]
fn a_pull_that_would_overwrite_local_edits_is_refused_and_leaves_them() {
    let sandbox = Sandbox::new();
    let first = sandbox.seeded_clone("first");
    let second = sandbox.clone_remote("second");
    write(&second, "readme.md", "# 远端\n");
    sandbox.raw(&second, &["commit", "-q", "-am", "remote edit"]);
    sandbox.push(&second, &["-q", "origin", "main"]);

    write(&first, "readme.md", "# 本地未提交的修改\n");
    let repo = sandbox.repo(&first);
    let error = repo.pull(&never_cancelled(), None).unwrap_err();
    assert!(matches!(error, GitError::Failed { .. }), "{error}");
    assert_eq!(read(&first, "readme.md"), "# 本地未提交的修改\n");
}

#[test]
fn no_remote_and_no_upstream_are_explained() {
    let sandbox = Sandbox::new();
    let work = sandbox.dir.path().join("lonely");
    sandbox.raw(sandbox.dir.path(), &["init", "-q", "-b", "main", "lonely"]);
    sandbox.identify(&work);
    write(&work, "a.md", "a\n");
    sandbox.raw(&work, &["add", "--all"]);
    sandbox.raw(&work, &["commit", "-q", "-m", "a"]);
    let repo = sandbox.repo(&work);
    let cancel = never_cancelled();
    assert!(matches!(
        repo.pull(&cancel, None),
        Err(GitError::NoUpstream)
    ));
    assert!(matches!(repo.push_plan(&cancel), Err(GitError::NoRemote)));

    sandbox.raw(&work, &["remote", "add", "one", "/nowhere/1"]);
    sandbox.raw(&work, &["remote", "add", "two", "/nowhere/2"]);
    assert!(matches!(
        repo.push_plan(&cancel),
        Err(GitError::AmbiguousRemote(names)) if names.len() == 2
    ));
}

#[test]
fn a_detached_head_cannot_pull_or_push() {
    let sandbox = Sandbox::new();
    let work = sandbox.seeded_clone("d");
    sandbox.raw(&work, &["checkout", "-q", "--detach"]);
    let repo = sandbox.repo(&work);
    let cancel = never_cancelled();
    assert!(matches!(
        repo.pull(&cancel, None),
        Err(GitError::DetachedHead)
    ));
    assert!(matches!(
        repo.push_plan(&cancel),
        Err(GitError::DetachedHead)
    ));
}

#[test]
fn a_plan_for_another_branch_is_stale() {
    let sandbox = Sandbox::new();
    let work = sandbox.seeded_clone("s");
    let repo = sandbox.repo(&work);
    let cancel = never_cancelled();
    let plan = repo.push_plan(&cancel).unwrap();
    sandbox.raw(&work, &["checkout", "-q", "-b", "other"]);
    assert!(matches!(
        repo.push(&plan, &cancel, None),
        Err(GitError::StalePlan)
    ));
}

#[test]
fn a_plan_is_stale_once_head_moved_and_pushes_exactly_the_planned_commit() {
    let sandbox = Sandbox::new();
    let work = sandbox.seeded_clone("s");
    let repo = sandbox.repo(&work);
    let cancel = never_cancelled();
    write(&work, "新 🙂.md", "1\n");
    repo.stage(&paths(&["新 🙂.md"]), &cancel).unwrap();
    repo.commit("one", &cancel).unwrap();
    let plan = repo.push_plan(&cancel).unwrap();
    assert_eq!(plan.head, sandbox.head(&work));

    write(&work, "later.md", "2\n");
    repo.stage(&paths(&["later.md"]), &cancel).unwrap();
    repo.commit("two", &cancel).unwrap();
    assert!(matches!(
        repo.push(&plan, &cancel, None),
        Err(GitError::StalePlan)
    ));
    assert_ne!(sandbox.remote_head(), sandbox.head(&work));

    let fresh = repo.push_plan(&cancel).unwrap();
    repo.push(&fresh, &cancel, None).unwrap();
    assert_eq!(sandbox.remote_head(), fresh.head);
}

#[test]
fn a_rename_that_leaves_the_folder_blocks_the_commit() {
    let sandbox = Sandbox::new();
    let first = sandbox.seeded_clone("first");
    write(&first, "top 顶.md", "outside\n");
    write(&first, "docs/keep.md", "k\n");
    sandbox.raw(&first, &["add", "--all"]);
    sandbox.raw(&first, &["commit", "-q", "-m", "files"]);
    sandbox.raw(&first, &["mv", "top 顶.md", "docs/到 here🙂.md"]);
    let repo = sandbox.repo(&first.join("docs"));
    let cancel = never_cancelled();

    let status = repo.status(&cancel).unwrap();
    assert_eq!(status.outside_staged, 1, "{status:?}");
    assert!(matches!(
        repo.commit("sneaky", &cancel),
        Err(GitError::StagedOutsideWorkspace(1))
    ));
}

#[test]
fn settling_a_conflict_keeps_the_overwritten_file_as_a_git_object() {
    let sandbox = Sandbox::new();
    let work = conflicted(&sandbox);
    let repo = sandbox.repo(&work);
    let cancel = never_cancelled();
    write(&work, "冲突 a.md", "我的手工合并 🙂\n");

    let resolved = repo
        .resolve(Path::new("冲突 a.md"), Resolution::TakeRemote, &cancel)
        .unwrap();
    assert_eq!(read(&work, "冲突 a.md"), "remote\n");
    let backup = resolved.backup.expect("a backup of the old file");
    assert_eq!(
        sandbox.raw(&work, &["cat-file", "-p", &backup]),
        "我的手工合并 🙂"
    );
}

#[test]
fn a_conflict_without_a_merge_in_progress_is_left_alone() {
    let sandbox = Sandbox::new();
    let work = sandbox.seeded_clone("s");
    write(&work, "readme.md", "stashed\n");
    sandbox.raw(&work, &["stash", "push", "-q", "-m", "mine"]);
    write(&work, "readme.md", "committed\n");
    sandbox.raw(&work, &["commit", "-q", "-am", "other"]);
    let pop = std::process::Command::new("git")
        .args(["stash", "pop", "-q"])
        .current_dir(&work)
        .env_clear()
        .envs(sandbox.vars())
        .output()
        .unwrap();
    assert!(!pop.status.success(), "the stash pop must conflict");
    let repo = sandbox.repo(&work);
    let cancel = never_cancelled();
    let before = read(&work, "readme.md");
    assert_eq!(repo.status(&cancel).unwrap().conflicts().count(), 1);

    let result = repo.resolve(Path::new("readme.md"), Resolution::KeepLocal, &cancel);
    assert!(matches!(result, Err(GitError::NoOperationInProgress)));
    assert_eq!(read(&work, "readme.md"), before);
}

/// Both sides edit `a.md` and `b.md` (and one side deletes `c.md`), then
/// `git merge` stops with conflicts, as it would after a manual merge.
fn conflicted(sandbox: &Sandbox) -> PathBuf {
    let first = sandbox.seeded_clone("first");
    write(&first, "冲突 a.md", "base\n");
    write(&first, "b.md", "base\n");
    write(&first, "c.md", "base\n");
    sandbox.raw(&first, &["add", "--all"]);
    sandbox.raw(&first, &["commit", "-q", "-m", "base"]);
    sandbox.push(&first, &["-q", "origin", "main"]);
    let second = sandbox.clone_remote("second");
    write(&second, "冲突 a.md", "remote\n");
    write(&second, "b.md", "remote\n");
    sandbox.raw(&second, &["rm", "-q", "c.md"]);
    sandbox.raw(&second, &["commit", "-q", "-am", "remote"]);
    sandbox.push(&second, &["-q", "origin", "main"]);

    write(&first, "冲突 a.md", "local\n");
    write(&first, "b.md", "local\n");
    write(&first, "c.md", "local\n");
    sandbox.raw(&first, &["commit", "-q", "-am", "local"]);
    sandbox.raw(&first, &["fetch", "-q"]);
    let merge = std::process::Command::new("git")
        .args(["merge", "origin/main"])
        .current_dir(&first)
        .env_clear()
        .envs(sandbox.vars())
        .output()
        .unwrap();
    assert!(!merge.status.success(), "the merge must conflict");
    first
}

#[test]
fn conflicts_are_listed_and_block_the_commit_until_resolved() {
    let sandbox = Sandbox::new();
    let work = conflicted(&sandbox);
    let repo = sandbox.repo(&work);
    let cancel = never_cancelled();

    let status = repo.status(&cancel).unwrap();
    assert_eq!(status.in_progress, Some(InProgress::Merge));
    let kinds: Vec<_> = status
        .conflicts()
        .map(|e| (e.path.clone(), e.conflict.unwrap()))
        .collect();
    assert_eq!(
        kinds,
        vec![
            (PathBuf::from("b.md"), ConflictKind::BothModified),
            (PathBuf::from("c.md"), ConflictKind::DeletedByThem),
            (PathBuf::from("冲突 a.md"), ConflictKind::BothModified),
        ]
    );
    assert!(
        read(&work, "b.md").contains("<<<<<<<"),
        "markers are on disk for manual editing"
    );
    assert!(matches!(
        repo.commit("merge", &cancel),
        Err(GitError::UnresolvedConflicts(3))
    ));

    repo.resolve(Path::new("b.md"), Resolution::KeepLocal, &cancel)
        .unwrap();
    assert_eq!(read(&work, "b.md"), "local\n");
    repo.resolve(Path::new("c.md"), Resolution::TakeRemote, &cancel)
        .unwrap();
    assert!(!work.join("c.md").exists());
    // By hand: edit the markers away, then stage.
    write(&work, "冲突 a.md", "合并后的结果\n");
    repo.stage(&paths(&["冲突 a.md"]), &cancel).unwrap();

    let status = repo.status(&cancel).unwrap();
    assert_eq!(status.conflicts().count(), 0);
    repo.commit("merge by hand", &cancel).unwrap();
    assert_eq!(repo.status(&cancel).unwrap().in_progress, None);
    assert_eq!(read(&work, "冲突 a.md"), "合并后的结果\n");
}

#[test]
fn taking_the_remote_side_replaces_the_local_content() {
    let sandbox = Sandbox::new();
    let work = conflicted(&sandbox);
    let repo = sandbox.repo(&work);
    let cancel = never_cancelled();
    repo.resolve(Path::new("冲突 a.md"), Resolution::TakeRemote, &cancel)
        .unwrap();
    assert_eq!(read(&work, "冲突 a.md"), "remote\n");
    repo.resolve(Path::new("c.md"), Resolution::KeepLocal, &cancel)
        .unwrap();
    assert_eq!(read(&work, "c.md"), "local\n");
}
