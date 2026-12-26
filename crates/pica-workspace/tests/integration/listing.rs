//! `is_listed`: the same visibility rules as the file tree.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use crate::common::{path, workspace, workspace_with, write};
use pica_workspace::{WorkspaceConfig, WorkspaceSession};

fn fixture(ws: &WorkspaceSession) {
    let root = ws.root();
    write(
        root,
        ".gitignore",
        "*.log\nbuild/\n!keep.log\n/root-only.md\ndocs/*.md\n!.shown.md\n",
    );
    write(root, "a.md", "x");
    write(root, ".shown.md", "x"); // a whitelisted dot-file is not hidden
    write(root, "root-only.md", "x");
    write(root, "sub/root-only.md", "x");
    write(root, "sub/.gitignore", "secret.md\n!pinned.md\n");
    write(root, "sub/secret.md", "x");
    write(root, "sub/shown.md", "x");
    write(root, "sub/pinned.md", "x");
    write(root, "sub/deeper/x.md", "x");
    write(root, "sub/deeper/secret.md", "x");
    write(root, "build/out.md", "x");
    write(root, "build/inner/y.md", "x");
    write(root, "docs/.gitignore", "!keep.md\n");
    write(root, "docs/keep.md", "x");
    write(root, "docs/other.md", "x");
    write(root, ".hidden/h.md", "x");
    write(root, ".env", "KEY=1");
    write(root, "notes.txt", "x");
    write(root, "keep.log", "x");
    write(root, "other/private.md", "x");
    write(root, "private.md", "x");
    write(root, "other/a.md", "x");
    write(root, ".git/config", "[core]");
    write(root, ".git/notes.md", "x");
    write(root, ".git/info/exclude", "private.md\n");
}

/// Every file below `dir`, `.git` included, as workspace-relative strings.
fn all_files(root: &Path, dir: &Path, out: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if path.is_dir() {
            all_files(root, &path, out);
        } else {
            let relative = path.strip_prefix(root).unwrap();
            out.push(relative.to_string_lossy().replace('\\', "/"));
        }
    }
}

fn check_equivalence(ws: &WorkspaceSession) {
    let listed: Vec<String> = ws
        .markdown_files()
        .unwrap()
        .iter()
        .map(ToString::to_string)
        .collect();
    let mut files = Vec::new();
    all_files(ws.root(), ws.root(), &mut files);
    let mut markdown_seen = 0;
    for file in files.iter().filter(|f| f.ends_with(".md")) {
        markdown_seen += 1;
        let expected = listed.contains(file);
        assert_eq!(
            ws.is_listed(&path(ws, file)).unwrap(),
            expected,
            "is_listed disagrees with markdown_files for {file}"
        );
    }
    assert!(markdown_seen >= 15, "the fixture lost files");
}

#[test]
fn is_listed_is_true_exactly_for_the_files_the_tree_lists() {
    let (_dir, ws) = workspace();
    fixture(&ws);
    check_equivalence(&ws);

    let listed: Vec<String> = ws
        .markdown_files()
        .unwrap()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        listed,
        [
            ".shown.md",
            "a.md",
            "docs/keep.md",
            "other/a.md",
            "sub/deeper/x.md",
            "sub/pinned.md",
            "sub/root-only.md",
            "sub/shown.md"
        ]
    );
    for refused in [".git/config", ".env", ".git/notes.md", ".hidden/h.md"] {
        assert!(!ws.is_listed(&path(&ws, refused)).unwrap(), "{refused}");
    }
    // Non-Markdown files the tree shows are listed; the Markdown gate is a
    // separate rule.
    assert!(ws.is_listed(&path(&ws, "notes.txt")).unwrap());
    assert!(ws.is_listed(&path(&ws, "keep.log")).unwrap());
    assert!(!ws.is_listed(&path(&ws, "build")).unwrap());
    assert!(ws.is_listed(&path(&ws, "sub/deeper")).unwrap());
}

#[test]
fn the_equivalence_holds_with_hidden_files_shown_and_gitignore_off() {
    for config in [
        WorkspaceConfig {
            show_hidden: true,
            ..WorkspaceConfig::default()
        },
        WorkspaceConfig {
            respect_gitignore: false,
            ..WorkspaceConfig::default()
        },
    ] {
        let (_dir, ws) = workspace_with(config);
        fixture(&ws);
        check_equivalence(&ws);
    }
    let (_dir, ws) = workspace_with(WorkspaceConfig {
        show_hidden: true,
        ..WorkspaceConfig::default()
    });
    fixture(&ws);
    assert!(ws.is_listed(&path(&ws, ".hidden/h.md")).unwrap());
    assert!(
        !ws.is_listed(&path(&ws, ".git/notes.md")).unwrap(),
        ".git is never listed"
    );
}

#[test]
fn paths_that_do_not_exist_yet_are_judged_by_the_rules_alone() {
    let (_dir, ws) = workspace();
    fixture(&ws);
    let listed = |p: &str| ws.is_listed(&path(&ws, p)).unwrap();
    assert!(listed("fresh/new.md"));
    assert!(listed("a/b/c/new.md"));
    assert!(listed("sub/new.md"));
    assert!(!listed("sub/secret.md"));
    assert!(!listed("sub/fresh/secret.md"), "nested rule, missing dir");
    assert!(!listed("build/new.md"), "ignored directory");
    assert!(!listed("build/deep/new.md"));
    assert!(!listed(".hidden/new.md"));
    assert!(!listed(".new.md"));
    assert!(!listed(".git/new.md"));
    assert!(!listed("other/private.md"));
    assert!(!listed("root-only.md"));
    assert!(
        listed("sub/root-only.md"),
        "an anchored pattern stays anchored"
    );
    assert!(listed("docs/keep.md"), "the nearest negation wins");
    assert!(!listed("docs/new.md"));
}

#[test]
fn a_file_in_the_middle_of_the_path_means_not_listed() {
    let (_dir, ws) = workspace();
    fixture(&ws);
    assert!(!ws.is_listed(&path(&ws, "a.md/inner.md")).unwrap());
}

#[cfg(unix)]
#[test]
fn links_are_listed_only_where_the_tree_lists_them() {
    use std::os::unix::fs::symlink;
    let (_dir, ws) = workspace();
    let outside = tempfile::tempdir().unwrap();
    write(outside.path(), "secret.md", "s");
    write(ws.root(), "real/x.md", "x");
    symlink(outside.path().join("secret.md"), ws.root().join("leak.md")).unwrap();
    symlink(ws.root().join("real"), ws.root().join("alias")).unwrap();
    symlink(ws.root().join("real/x.md"), ws.root().join("inside.md")).unwrap();
    symlink(ws.root().join("nothing"), ws.root().join("dangling.md")).unwrap();
    let listed: Vec<String> = ws
        .markdown_files()
        .unwrap()
        .iter()
        .map(ToString::to_string)
        .collect();
    for name in [
        "leak.md",
        "inside.md",
        "dangling.md",
        "alias/x.md",
        "real/x.md",
    ] {
        let Ok(p) = ws.resolve(name) else { continue };
        assert_eq!(
            ws.is_listed(&p).unwrap(),
            listed.contains(&name.to_owned()),
            "{name}"
        );
    }
}

#[test]
fn a_differently_spelled_path_cannot_dodge_an_ignore_rule() {
    let (_dir, ws) = workspace();
    write(ws.root(), ".gitignore", "secret.md\n");
    write(ws.root(), "secret.md", "x");
    // On a case-insensitive file system the upper-case spelling opens the
    // same file; where it does not, there is nothing to dodge.
    if ws.root().join("SECRET.md").exists() {
        assert!(!ws.is_listed(&path(&ws, "SECRET.md")).unwrap());
    }
    assert!(!ws.is_listed(&path(&ws, "secret.md")).unwrap());
}

#[cfg(unix)]
#[test]
fn hard_link_to_ignored_file_is_still_rejected() {
    let (_dir, ws) = workspace();
    write(ws.root(), ".gitignore", "secret.md\n");
    write(ws.root(), "secret.md", "s");
    std::fs::hard_link(ws.root().join("secret.md"), ws.root().join("alias.md")).unwrap();
    assert!(!ws.is_listed(&path(&ws, "secret.md")).unwrap());
    assert!(!ws.is_listed(&path(&ws, "alias.md")).unwrap());
}

#[test]
fn is_listed_handles_large_sibling_directory() {
    let (_dir, ws) = workspace();
    let assets = ws.root().join("assets");
    std::fs::create_dir_all(&assets).unwrap();
    for i in 0..2_000 {
        std::fs::write(assets.join(format!("file-{i:04}.bin")), b"x").unwrap();
    }
    let started = std::time::Instant::now();
    for i in (0..2_000).step_by(20) {
        assert!(
            ws.is_listed(&path(&ws, &format!("assets/file-{i:04}.bin")))
                .unwrap()
        );
    }
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "is_listed across 2,000-entry directory took {:?}",
        started.elapsed()
    );
}
