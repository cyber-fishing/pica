//! Integration tests for remote published-site listing/deletion and workspace
//! Git management operations, against local bare repositories in `send-pack`
//! mode (never invoking `git push`).

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/mod.rs"]
mod support;

use std::fs;
use std::path::Path;

use pica_git::{
    ConflictResolution, FileChangeKind, GitError, MergeOutcome, OverwriteDirection, PublishOutcome,
    PublishRequest, Publisher, PushCommand, RemotePublishedSite, Repo,
};

use support::{Sandbox, never_cancelled, read, subcommand, write};

fn assert_never_called_git_push(sandbox: &Sandbox) {
    let calls = sandbox.calls();
    assert!(
        !calls.iter().any(|call| subcommand(call) == "push"),
        "expected no `git push` invocation in send-pack mode, got: {calls:?}"
    );
}

fn remote_tree_files(sandbox: &Sandbox, rev: &str) -> Vec<String> {
    sandbox
        .raw(
            &sandbox.remote,
            &["ls-tree", "-r", "--name-only", "-z", rev],
        )
        .split('\0')
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

fn send_pack_logging_config(sandbox: &Sandbox) -> pica_git::GitConfig {
    sandbox
        .config_with(&sandbox.logging_program())
        .with_push(PushCommand::SendPack)
}

// ---------------------------------------------------------------------------
// Part A: Published site listing & selective deletion
// ---------------------------------------------------------------------------

#[test]
fn list_and_delete_published_sites_preserves_non_pica_files_and_uses_send_pack() {
    let sandbox = Sandbox::new();
    let cache = tempfile::tempdir().unwrap();
    let site_docs = tempfile::tempdir().unwrap();
    let site_blog = tempfile::tempdir().unwrap();
    let root_files = tempfile::tempdir().unwrap();
    let url = sandbox.remote.to_str().unwrap().to_owned();
    let cancel = never_cancelled();
    let publisher = Publisher::new(send_pack_logging_config(&sandbox));

    // Missing branch returns empty list.
    assert_eq!(
        publisher
            .list_published_sites(cache.path(), &url, "gh-pages", None, &cancel)
            .unwrap(),
        Vec::<RemotePublishedSite>::new()
    );

    // Seed `gh-pages` with non-Pica CNAME and README.md first.
    let seed = sandbox.clone_remote("seed-pages");
    sandbox.raw(&seed, &["checkout", "--orphan", "gh-pages"]);
    write(&seed, "CNAME", "notes.example.org\n");
    write(&seed, "README.md", "Keep me\n");
    write(&seed, "docs/README.md", "Keep subdir readme\n");
    sandbox.raw(&seed, &["add", "--all"]);
    sandbox.raw(&seed, &["commit", "-q", "-m", "seed non-pica files"]);
    sandbox.push(&seed, &["-q", "origin", "gh-pages"]);

    // Publish two sub-sites (`docs` and `blog`) via SendPack.
    write(site_docs.path(), "index.html", "<h1>Docs</h1>");
    write(site_docs.path(), "guide/intro.html", "<p>Intro</p>");
    write(
        site_docs.path(),
        "site.json",
        r#"{"schema":1,"generator":"Pica","title":"项目文档","pages":2,"papers":[{"title":"Ignored Nested"}]}"#,
    );
    let plan_docs = publisher
        .plan(
            &PublishRequest {
                site: site_docs.path(),
                cache: cache.path(),
                url: &url,
                branch: "gh-pages",
                subdir: Some("docs"),
                replace_history: false,
            },
            &cancel,
            None,
        )
        .unwrap();
    assert!(matches!(
        publisher.push(&plan_docs, &cancel, None).unwrap(),
        PublishOutcome::Published(_)
    ));

    write(site_blog.path(), "index.html", "<h1>Blog</h1>");
    write(
        site_blog.path(),
        "site.json",
        r#"{"schema":1,"generator":"Pica","title":"Tech Blog","pages":5}"#,
    );
    let plan_blog = publisher
        .plan(
            &PublishRequest {
                site: site_blog.path(),
                cache: cache.path(),
                url: &url,
                branch: "gh-pages",
                subdir: Some("blog"),
                replace_history: false,
            },
            &cancel,
            None,
        )
        .unwrap();
    assert!(matches!(
        publisher.push(&plan_blog, &cancel, None).unwrap(),
        PublishOutcome::Published(_)
    ));

    // List remote published sites.
    let listed = publisher
        .list_published_sites(cache.path(), &url, "gh-pages", None, &cancel)
        .unwrap();
    assert_eq!(listed.len(), 2);
    assert_eq!(
        listed[0],
        RemotePublishedSite {
            folder: Some("blog".to_owned()),
            title: Some("Tech Blog".to_owned()),
            pages_count: Some(5),
            files: vec!["index.html".to_owned(), "site.json".to_owned()],
            has_site_json: true,
        }
    );
    assert_eq!(
        listed[1],
        RemotePublishedSite {
            folder: Some("docs".to_owned()),
            title: Some("项目文档".to_owned()),
            pages_count: Some(2),
            files: vec![
                "guide/intro.html".to_owned(),
                "index.html".to_owned(),
                "site.json".to_owned(),
            ],
            has_site_json: true,
        }
    );

    // Attempting to delete a non-Pica file (`README.md`) is a no-op.
    let noop_plan = publisher
        .plan_delete_published(
            cache.path(),
            &url,
            "gh-pages",
            Some("docs"),
            Some(&["README.md".to_owned()]),
            None,
            &cancel,
        )
        .unwrap();
    assert!(noop_plan.is_empty());

    // Delete a single Pica-owned file from `docs`.
    let single_del = publisher
        .plan_delete_published(
            cache.path(),
            &url,
            "gh-pages",
            Some("docs"),
            Some(&["guide/intro.html".to_owned()]),
            None,
            &cancel,
        )
        .unwrap();
    assert_eq!(single_del.removed, vec!["guide/intro.html"]);
    assert!(matches!(
        publisher.push(&single_del, &cancel, None).unwrap(),
        PublishOutcome::Published(_)
    ));

    let after_single = publisher
        .list_published_sites(cache.path(), &url, "gh-pages", None, &cancel)
        .unwrap();
    assert_eq!(after_single[1].files, vec!["index.html", "site.json"]);
    let files_now = remote_tree_files(&sandbox, "gh-pages");
    assert!(files_now.contains(&"CNAME".to_owned()));
    assert!(files_now.contains(&"docs/README.md".to_owned()));
    assert!(!files_now.contains(&"docs/guide/intro.html".to_owned()));

    // Delete the whole `docs` site, update root overview files on the same plan,
    // verify `sites_in_plan` reflects only `blog`, and push.
    let mut full_del = publisher
        .plan_delete_published(
            cache.path(),
            &url,
            "gh-pages",
            Some("docs"),
            None,
            None,
            &cancel,
        )
        .unwrap();
    assert_eq!(full_del.removed, vec!["index.html", "site.json"]);
    let remaining_in_plan = publisher.sites_in_plan(&full_del).unwrap();
    assert_eq!(remaining_in_plan.len(), 1);
    assert_eq!(remaining_in_plan[0].folder, "blog");

    write(
        root_files.path(),
        "index.html",
        "<h1>Overview: blog only</h1>",
    );
    publisher
        .add_root_files(&mut full_del, root_files.path(), &cancel)
        .unwrap();
    assert!(matches!(
        publisher.push(&full_del, &cancel, None).unwrap(),
        PublishOutcome::Published(_)
    ));

    let final_files = remote_tree_files(&sandbox, "gh-pages");
    assert!(final_files.contains(&"CNAME".to_owned()));
    assert!(final_files.contains(&"README.md".to_owned()));
    assert!(final_files.contains(&"docs/README.md".to_owned()));
    assert!(final_files.contains(&"blog/index.html".to_owned()));
    assert!(final_files.contains(&"index.html".to_owned()));
    assert!(!final_files.contains(&"docs/index.html".to_owned()));
    assert!(!final_files.contains(&"docs/site.json".to_owned()));
    assert!(!final_files.contains(&"docs/.pica-published".to_owned()));

    assert_never_called_git_push(&sandbox);
}

#[test]
fn list_and_delete_root_level_published_site_preserves_cname() {
    let sandbox = Sandbox::new();
    let cache = tempfile::tempdir().unwrap();
    let site = tempfile::tempdir().unwrap();
    let url = sandbox.remote.to_str().unwrap().to_owned();
    let cancel = never_cancelled();
    let publisher = Publisher::new(send_pack_logging_config(&sandbox));

    // Seed CNAME at root of gh-pages.
    let seed = sandbox.clone_remote("seed-root");
    sandbox.raw(&seed, &["checkout", "--orphan", "gh-pages"]);
    write(&seed, "CNAME", "root.example.org\n");
    sandbox.raw(&seed, &["add", "--all"]);
    sandbox.raw(&seed, &["commit", "-q", "-m", "cname"]);
    sandbox.push(&seed, &["-q", "origin", "gh-pages"]);

    write(site.path(), "index.html", "<h1>Root</h1>");
    write(
        site.path(),
        "site.json",
        r#"{"schema":1,"generator":"Pica","title":"Root Site","pages":1}"#,
    );
    let plan = publisher
        .plan(
            &PublishRequest {
                site: site.path(),
                cache: cache.path(),
                url: &url,
                branch: "gh-pages",
                subdir: None,
                replace_history: false,
            },
            &cancel,
            None,
        )
        .unwrap();
    publisher.push(&plan, &cancel, None).unwrap();

    let sites = publisher
        .list_published_sites(cache.path(), &url, "gh-pages", None, &cancel)
        .unwrap();
    assert_eq!(
        sites,
        vec![RemotePublishedSite {
            folder: None,
            title: Some("Root Site".to_owned()),
            pages_count: Some(1),
            files: vec!["index.html".to_owned(), "site.json".to_owned()],
            has_site_json: true,
        }]
    );

    let del = publisher
        .plan_delete_published(cache.path(), &url, "gh-pages", None, None, None, &cancel)
        .unwrap();
    assert_eq!(del.removed, vec!["index.html", "site.json"]);
    publisher.push(&del, &cancel, None).unwrap();

    let files = remote_tree_files(&sandbox, "gh-pages");
    assert_eq!(files, vec!["CNAME".to_owned()]);
    assert_never_called_git_push(&sandbox);
}

// ---------------------------------------------------------------------------
// Part B: Workspace Git Management
// ---------------------------------------------------------------------------

#[test]
fn status_diff_commit_push_fetch_and_pull_merge_in_send_pack_mode() {
    let sandbox = Sandbox::new();
    let ws1 = sandbox.seeded_clone("ws1");
    let ws2 = sandbox.clone_remote("ws2");
    let cancel = never_cancelled();

    // Remove user identity from ws1 to verify fallback `Pica <pica@localhost>`.
    sandbox.raw(&ws1, &["config", "--unset", "user.name"]);
    sandbox.raw(&ws1, &["config", "--unset", "user.email"]);

    let cfg = send_pack_logging_config(&sandbox);
    let repo1 = sandbox.repo_with(&cfg, &ws1);
    let repo2 = sandbox.repo_with(&cfg, &ws2);

    // Edit tracked file and add an untracked file.
    write(&ws1, "readme.md", "# 起点\nupdated line\n");
    write(&ws1, "notes/todo.md", "- item 1\n");

    let st = repo1.status(&cancel).unwrap();
    assert_eq!(st.branch.as_deref(), Some("main"));
    assert!(!st.detached_head);
    assert_eq!(st.upstream.as_deref(), Some("origin/main"));
    assert_eq!(st.remote_name.as_deref(), Some("origin"));
    assert!(st.remote_url.is_some());
    assert_eq!(st.ahead, 0);
    assert_eq!(st.behind, 0);
    assert!(!st.has_conflicts);
    assert!(!st.is_merging);
    assert_eq!(st.files.len(), 2);
    assert_eq!(st.files[0].path, "notes/todo.md");
    assert_eq!(st.files[0].unstaged, Some(FileChangeKind::Untracked));
    assert_eq!(st.files[1].path, "readme.md");
    assert_eq!(st.files[1].unstaged, Some(FileChangeKind::Modified));

    // Unstaged diff contains our change; staged diff is empty.
    let unstaged_diff = repo1.diff(Some("readme.md"), false, &cancel).unwrap();
    assert!(unstaged_diff.contains("+updated line"));
    let staged_diff = repo1.diff(Some("readme.md"), true, &cancel).unwrap();
    assert!(staged_diff.is_empty());

    // Stage and commit only `readme.md`.
    let sha1 = repo1
        .stage_and_commit(Some(&["readme.md".to_owned()]), "update readme", &cancel)
        .unwrap();
    assert_eq!(sha1, sandbox.head(&ws1));
    let log1 = repo1.log(1, &cancel).unwrap();
    assert_eq!(log1[0].author, "Pica");
    assert_eq!(log1[0].summary, "update readme");

    // `notes/todo.md` is still untracked; commit all remaining.
    let st_mid = repo1.status(&cancel).unwrap();
    assert_eq!(st_mid.ahead, 1);
    assert_eq!(st_mid.files.len(), 1);
    let sha2 = repo1
        .stage_and_commit(None, "add todo note", &cancel)
        .unwrap();
    assert_ne!(sha2, sha1);

    // Push in `send-pack` mode.
    repo1
        .push_branch("origin", "main", None, None, &cancel)
        .unwrap();
    assert_eq!(sandbox.remote_head(), sha2);
    assert_eq!(repo1.status(&cancel).unwrap().ahead, 0);
    assert_never_called_git_push(&sandbox);

    // Fetch & pull_merge fast-forward into ws2.
    repo2.fetch("origin", None, &cancel).unwrap();
    assert_eq!(repo2.status(&cancel).unwrap().behind, 2);
    let pulled = repo2.pull_merge("origin", "main", None, &cancel).unwrap();
    assert_eq!(
        pulled,
        MergeOutcome::FastForward {
            commit: sha2.clone()
        }
    );
    assert_eq!(read(&ws2, "notes/todo.md"), "- item 1\n");

    // Second pull_merge is AlreadyUpToDate.
    assert_eq!(
        repo2.pull_merge("origin", "main", None, &cancel).unwrap(),
        MergeOutcome::AlreadyUpToDate
    );

    // Create conflicting edits on ws1 (pushed) and ws2 (local), then pull_merge.
    write(&ws1, "readme.md", "remote version\n");
    repo1
        .stage_and_commit(None, "remote edit", &cancel)
        .unwrap();
    repo1
        .push_branch("origin", "main", None, None, &cancel)
        .unwrap();

    write(&ws2, "readme.md", "local version\n");
    repo2.stage_and_commit(None, "local edit", &cancel).unwrap();

    let conflict_outcome = repo2.pull_merge("origin", "main", None, &cancel).unwrap();
    assert_eq!(
        conflict_outcome,
        MergeOutcome::Conflicts {
            files: vec!["readme.md".to_owned()],
        }
    );
    let st_conflict = repo2.status(&cancel).unwrap();
    assert!(st_conflict.has_conflicts);
    assert!(st_conflict.is_merging);

    // Abort and verify clean return.
    repo2.abort_merge(&cancel).unwrap();
    let st_clean = repo2.status(&cancel).unwrap();
    assert!(!st_clean.has_conflicts);
    assert!(!st_clean.is_merging);

    assert_never_called_git_push(&sandbox);
}

#[test]
fn remote_overwrite_local_creates_backup_preserves_pica_dirs_and_blocks_artifact_branches() {
    let sandbox = Sandbox::new();
    let ws1 = sandbox.seeded_clone("ws1");
    let ws2 = sandbox.clone_remote("ws2");
    let cancel = never_cancelled();
    let cfg = send_pack_logging_config(&sandbox);
    let repo1 = sandbox.repo_with(&cfg, &ws1);
    let repo2 = sandbox.repo_with(&cfg, &ws2);

    // Advance remote via ws1.
    write(&ws1, "readme.md", "# Remote truth\n");
    write(&ws1, "remote_only.md", "from remote\n");
    let remote_sha = repo1
        .stage_and_commit(None, "remote advance", &cancel)
        .unwrap();
    repo1
        .push_branch("origin", "main", None, None, &cancel)
        .unwrap();

    // Diverge locally in ws2: one local commit, one modified tracked file,
    // one untracked user file, plus excluded `.pica-*` entries.
    write(&ws2, "local_commit.md", "committed locally\n");
    let local_commit = repo2
        .stage_and_commit(None, "local divergent commit", &cancel)
        .unwrap();
    write(&ws2, "readme.md", "uncommitted local edit\n");
    write(&ws2, "draft_untracked.md", "untracked draft\n");
    write(&ws2, ".pica-cache/keep.txt", "cache");
    write(&ws2, ".pica-publish/keep.txt", "publish");
    write(&ws2, ".pica-sync.toml", "sync = true\n");

    let preview = repo2
        .preview_remote_overwrite_local("origin", "main", None, &cancel)
        .unwrap();
    assert_eq!(preview.direction, OverwriteDirection::RemoteToLocal);
    assert_eq!(preview.local_sha.as_deref(), Some(local_commit.as_str()));
    assert_eq!(preview.remote_sha.as_deref(), Some(remote_sha.as_str()));
    assert!(!preview.is_artifact_branch);
    assert_eq!(preview.discarded_commits.len(), 1);
    assert_eq!(
        preview.discarded_commits[0].summary,
        "local divergent commit"
    );
    assert!(preview.affected_files.contains(&"readme.md".to_owned()));
    assert!(
        preview
            .affected_files
            .contains(&"draft_untracked.md".to_owned())
    );
    assert!(
        !preview
            .affected_files
            .contains(&".pica-sync.toml".to_owned())
    );

    // Apply remote overwrite with backup enabled.
    let applied = repo2
        .apply_remote_overwrite_local("origin", "main", true, None, &cancel)
        .unwrap();
    assert_eq!(applied.direction, OverwriteDirection::RemoteToLocal);
    assert_eq!(applied.target_sha, remote_sha);
    let backup_ref = applied.backup_ref.expect("backup ref created");
    assert!(backup_ref.starts_with("refs/pica-backups/"), "{backup_ref}");

    // Workspace matches remote, untracked user file cleaned, `.pica-*` kept.
    assert_eq!(sandbox.head(&ws2), remote_sha);
    assert_eq!(read(&ws2, "readme.md"), "# Remote truth\n");
    assert_eq!(read(&ws2, "remote_only.md"), "from remote\n");
    assert!(!ws2.join("draft_untracked.md").exists());
    assert!(!ws2.join("local_commit.md").exists());
    assert_eq!(read(&ws2, ".pica-cache/keep.txt"), "cache");
    assert_eq!(read(&ws2, ".pica-publish/keep.txt"), "publish");
    assert_eq!(read(&ws2, ".pica-sync.toml"), "sync = true\n");

    // Verify backup ref preserved BOTH uncommitted edits AND untracked draft
    // AND parent commit history!
    let backup_readme = sandbox.raw(&ws2, &["show", &format!("{backup_ref}:readme.md")]);
    assert_eq!(backup_readme, "uncommitted local edit");
    let backup_draft = sandbox.raw(&ws2, &["show", &format!("{backup_ref}:draft_untracked.md")]);
    assert_eq!(backup_draft, "untracked draft");
    let backup_parent = sandbox.raw(&ws2, &["rev-parse", &format!("{backup_ref}^")]);
    assert_eq!(backup_parent, local_commit);

    // Push an artifact branch named `gh-pages` AND another branch containing
    // `.pica-published`; both MUST be flagged and refused!
    let artifact_ws = sandbox.clone_remote("artifact-pusher");
    sandbox.raw(&artifact_ws, &["checkout", "--orphan", "gh-pages"]);
    write(&artifact_ws, "index.html", "<h1>built</h1>");
    sandbox.raw(&artifact_ws, &["add", "--all"]);
    sandbox.raw(&artifact_ws, &["commit", "-q", "-m", "site"]);
    sandbox.push(&artifact_ws, &["-q", "origin", "gh-pages"]);

    sandbox.raw(&artifact_ws, &["checkout", "--orphan", "published-docs"]);
    write(
        &artifact_ws,
        ".pica-published",
        "pica-publish 1\nindex.html\n",
    );
    write(&artifact_ws, "index.html", "<h1>built</h1>");
    sandbox.raw(&artifact_ws, &["add", "--all"]);
    sandbox.raw(&artifact_ws, &["commit", "-q", "-m", "published docs"]);
    sandbox.push(&artifact_ws, &["-q", "origin", "published-docs"]);

    for artifact_branch in ["gh-pages", "published-docs"] {
        let preview_art = repo2
            .preview_remote_overwrite_local("origin", artifact_branch, None, &cancel)
            .unwrap();
        assert!(
            preview_art.is_artifact_branch,
            "{artifact_branch} must be detected as artifact branch"
        );
        let refused = repo2
            .apply_remote_overwrite_local("origin", artifact_branch, true, None, &cancel)
            .unwrap_err();
        assert!(
            matches!(refused, GitError::ArtifactBranchOverwriteRefused { ref branch } if branch == artifact_branch),
            "{refused:?}"
        );
    }
    // Workspace HEAD was never modified by the refused artifact overwrites.
    assert_eq!(sandbox.head(&ws2), remote_sha);
    assert_never_called_git_push(&sandbox);
}

#[test]
fn local_overwrite_remote_enforces_lease_and_uses_send_pack() {
    let sandbox = Sandbox::new();
    let ws1 = sandbox.seeded_clone("ws1");
    let ws2 = sandbox.clone_remote("ws2");
    let cancel = never_cancelled();
    let cfg = send_pack_logging_config(&sandbox);
    let repo1 = sandbox.repo_with(&cfg, &ws1);
    let repo2 = sandbox.repo_with(&cfg, &ws2);

    // Remote gets a commit from ws1.
    write(&ws1, "remote_extra.md", "remote commit\n");
    let remote_sha = repo1
        .stage_and_commit(None, "remote commit to discard", &cancel)
        .unwrap();
    repo1
        .push_branch("origin", "main", None, None, &cancel)
        .unwrap();

    // Local ws2 diverges on main.
    write(&ws2, "local_truth.md", "local truth\n");
    let local_sha = repo2
        .stage_and_commit(None, "local truth commit", &cancel)
        .unwrap();

    let preview = repo2
        .preview_local_overwrite_remote("origin", "main", None, &cancel)
        .unwrap();
    assert_eq!(preview.direction, OverwriteDirection::LocalToRemote);
    assert_eq!(preview.local_sha.as_deref(), Some(local_sha.as_str()));
    assert_eq!(preview.remote_sha.as_deref(), Some(remote_sha.as_str()));
    assert_eq!(preview.discarded_commits.len(), 1);
    assert_eq!(
        preview.discarded_commits[0].summary,
        "remote commit to discard"
    );
    assert!(
        preview
            .affected_files
            .contains(&"local_truth.md".to_owned())
    );
    assert!(
        preview
            .affected_files
            .contains(&"remote_extra.md".to_owned())
    );

    // Stale lease is rejected!
    let stale_err = repo2
        .apply_local_overwrite_remote(
            "origin",
            "main",
            "0000000000000000000000000000000000000000",
            None,
            &cancel,
        )
        .unwrap_err();
    assert!(
        matches!(stale_err, GitError::PushRejected { .. }),
        "{stale_err:?}"
    );
    assert_eq!(sandbox.remote_head(), remote_sha);

    // Matching lease succeeds via send-pack!
    let res = repo2
        .apply_local_overwrite_remote("origin", "main", &remote_sha, None, &cancel)
        .unwrap();
    assert_eq!(res.direction, OverwriteDirection::LocalToRemote);
    assert_eq!(res.target_sha, local_sha);
    assert_eq!(res.backup_ref, None);
    assert_eq!(sandbox.remote_head(), local_sha);

    assert_never_called_git_push(&sandbox);
}

#[test]
fn branches_merge_preview_conflict_resolution_abort_log_and_revert() {
    let sandbox = Sandbox::new();
    let ws = sandbox.seeded_clone("ws-branch");
    let cancel = never_cancelled();
    let cfg = send_pack_logging_config(&sandbox);
    let repo = sandbox.repo_with(&cfg, &ws);

    // Create a clean feature branch and test clean preview + merge.
    repo.create_branch("feature/clean", None, true, &cancel)
        .unwrap();
    write(&ws, "clean.md", "clean feature\n");
    let clean_sha = repo
        .stage_and_commit(None, "clean feature commit", &cancel)
        .unwrap();

    repo.checkout_branch("main", &cancel).unwrap();
    let branches = repo.list_branches(&cancel).unwrap();
    assert!(
        branches
            .iter()
            .any(|b| b.name == "main" && b.is_current && !b.is_remote)
    );
    assert!(
        branches
            .iter()
            .any(|b| b.name == "feature/clean" && !b.is_current && !b.is_remote)
    );

    let clean_preview = repo.preview_merge("feature/clean", &cancel).unwrap();
    assert!(clean_preview.clean);
    assert!(!clean_preview.already_up_to_date);
    assert!(clean_preview.conflicts.is_empty());
    assert_eq!(clean_preview.target, "main");

    let merged_clean = repo.merge_branch("feature/clean", &cancel).unwrap();
    assert_eq!(
        merged_clean,
        MergeOutcome::FastForward {
            commit: clean_sha.clone(),
        }
    );

    let up_to_date_preview = repo.preview_merge("feature/clean", &cancel).unwrap();
    assert!(up_to_date_preview.already_up_to_date);
    assert!(up_to_date_preview.clean);

    // Delete merged branch safely.
    repo.delete_branch("feature/clean", false, &cancel).unwrap();

    // Create a conflicting branch on `shared.md` and `other.md`.
    write(&ws, "shared.md", "base\n");
    write(&ws, "other.md", "base\n");
    repo.stage_and_commit(None, "add shared files", &cancel)
        .unwrap();

    repo.create_branch("feature/conflict", None, true, &cancel)
        .unwrap();
    write(&ws, "shared.md", "theirs shared\n");
    write(&ws, "other.md", "theirs other\n");
    repo.stage_and_commit(None, "conflict branch edits", &cancel)
        .unwrap();

    repo.checkout_branch("main", &cancel).unwrap();
    write(&ws, "shared.md", "ours shared\n");
    write(&ws, "other.md", "ours other\n");
    repo.stage_and_commit(None, "main edits", &cancel).unwrap();

    // preview_merge detects both conflicts without touching working tree.
    let preview = repo.preview_merge("feature/conflict", &cancel).unwrap();
    assert!(!preview.clean);
    assert!(!preview.already_up_to_date);
    assert_eq!(preview.conflicts, vec!["other.md", "shared.md"]);
    assert!(!repo.status(&cancel).unwrap().is_merging);

    // Perform merge, then abort_merge to verify abort restores clean state.
    let outcome = repo.merge_branch("feature/conflict", &cancel).unwrap();
    assert_eq!(
        outcome,
        MergeOutcome::Conflicts {
            files: vec!["other.md".to_owned(), "shared.md".to_owned()],
        }
    );
    repo.abort_merge(&cancel).unwrap();
    assert_eq!(read(&ws, "shared.md"), "ours shared\n");
    assert!(!repo.status(&cancel).unwrap().is_merging);

    // Merge again and resolve `shared.md` with Ours, `other.md` with Theirs.
    let outcome2 = repo.merge_branch("feature/conflict", &cancel).unwrap();
    assert!(matches!(outcome2, MergeOutcome::Conflicts { .. }));
    repo.resolve_conflict("shared.md", ConflictResolution::Ours, &cancel)
        .unwrap();
    repo.resolve_conflict("other.md", ConflictResolution::Theirs, &cancel)
        .unwrap();

    let st_resolved = repo.status(&cancel).unwrap();
    assert!(!st_resolved.has_conflicts);
    assert!(st_resolved.is_merging);
    assert_eq!(read(&ws, "shared.md"), "ours shared\n");
    assert_eq!(read(&ws, "other.md"), "theirs other\n");

    // Complete merge commit, then force-delete feature branch.
    let merge_commit = repo
        .stage_and_commit(None, "resolve merge conflicts", &cancel)
        .unwrap();
    assert!(!repo.status(&cancel).unwrap().is_merging);
    repo.delete_branch("feature/conflict", true, &cancel)
        .unwrap();

    // Test log and revert_commit.
    write(&ws, "revert_me.md", "mistake\n");
    let bad_commit = repo
        .stage_and_commit(None, "accidental file", &cancel)
        .unwrap();
    let history = repo.log(5, &cancel).unwrap();
    assert_eq!(history[0].sha, bad_commit);
    assert_eq!(history[0].summary, "accidental file");
    assert_eq!(history[1].sha, merge_commit);

    let revert_sha = repo.revert_commit(&bad_commit, &cancel).unwrap();
    assert_ne!(revert_sha, bad_commit);
    assert!(!Path::new(&ws).join("revert_me.md").exists());
    let history_after = repo.log(2, &cancel).unwrap();
    assert_eq!(history_after[0].sha, revert_sha);
    assert!(history_after[0].summary.contains("Revert"));

    // Verify MarkResolved path works as well on a fresh clone conflict.
    let ws_mark = sandbox.clone_remote("ws-mark");
    let repo_mark = Repo::discover(&cfg, &ws_mark, &cancel).unwrap().unwrap();
    repo_mark
        .create_branch("side", None, true, &cancel)
        .unwrap();
    write(&ws_mark, "readme.md", "side\n");
    repo_mark
        .stage_and_commit(None, "side edit", &cancel)
        .unwrap();
    repo_mark.checkout_branch("main", &cancel).unwrap();
    write(&ws_mark, "readme.md", "main\n");
    repo_mark
        .stage_and_commit(None, "main edit", &cancel)
        .unwrap();
    assert!(matches!(
        repo_mark.merge_branch("side", &cancel).unwrap(),
        MergeOutcome::Conflicts { .. }
    ));
    fs::write(ws_mark.join("readme.md"), "manually merged\n").unwrap();
    repo_mark
        .resolve_conflict("readme.md", ConflictResolution::MarkResolved, &cancel)
        .unwrap();
    assert!(!repo_mark.status(&cancel).unwrap().has_conflicts);
    assert_eq!(read(&ws_mark, "readme.md"), "manually merged\n");

    assert_never_called_git_push(&sandbox);
}

#[test]
fn partial_commit_holds_only_chosen_paths_even_from_a_subfolder_workspace() {
    let sandbox = Sandbox::new();
    let root = sandbox.seeded_clone("partial");
    let cancel = never_cancelled();
    write(&root, "笔记/保留.md", "a\n");
    write(&root, "笔记/删除.md", "b\n");
    write(&root, "笔记/旧名.md", "one\ntwo\nthree\nfour\n");
    let whole = sandbox.repo(&root);
    whole.stage_and_commit(None, "seed", &cancel).unwrap();

    // Staged by the user elsewhere, but not chosen for this commit.
    write(&root, "readme.md", "staged but unchecked\n");
    sandbox.raw(&root, &["add", "readme.md"]);
    // Chosen: a modification, a staged deletion, a staged rename, a new file.
    write(&root, "笔记/保留.md", "a 😀\r\n");
    sandbox.raw(&root, &["rm", "-q", "笔记/删除.md"]);
    sandbox.raw(&root, &["mv", "笔记/旧名.md", "笔记/新名.md"]);
    write(&root, "笔记/新增.md", "new\n");

    let repo = sandbox.repo(&root.join("笔记"));
    let status = repo.status(&cancel).unwrap();
    let diff = repo.diff(Some("笔记/保留.md"), false, &cancel).unwrap();
    assert!(diff.contains("+a 😀"), "{diff}");

    let mut chosen = Vec::new();
    for file in status.files.iter().filter(|f| f.path != "readme.md") {
        chosen.push(file.path.clone());
        chosen.extend(file.orig_path.clone());
    }
    assert!(chosen.contains(&"笔记/旧名.md".to_owned()), "{chosen:?}");
    repo.stage_and_commit(Some(&chosen), "only notes", &cancel)
        .unwrap();

    let left = repo.status(&cancel).unwrap();
    assert_eq!(left.files.len(), 1, "{:?}", left.files);
    assert_eq!(left.files[0].path, "readme.md");
    assert_eq!(left.files[0].staged, Some(FileChangeKind::Modified));
    assert_eq!(
        head_tree_files(&sandbox, &root),
        ["readme.md", "笔记/保留.md", "笔记/新名.md", "笔记/新增.md"]
    );
}

fn head_tree_files(sandbox: &Sandbox, repo: &Path) -> Vec<String> {
    let mut names: Vec<String> = sandbox
        .raw(repo, &["ls-tree", "-r", "--name-only", "-z", "HEAD"])
        .split('\0')
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect();
    names.sort();
    names
}
