//! `check_create` and `check_rename`: every precondition, no side effect.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[cfg(unix)]
use crate::common;

use crate::common::{path, workspace, write};
use pica_workspace::WorkspaceError;

fn entries(root: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(root)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn check_create_has_the_preconditions_of_create_file_and_no_side_effect() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "exists.md", "x");
    write(ws.root(), "open.md", "x");
    std::fs::create_dir(ws.root().join("dir.md")).unwrap();
    let open = path(&ws, "open.md");
    let id = ws.open_document(&open).unwrap();

    let fresh = path(&ws, "new/deep/n.md");
    ws.check_create(&fresh).unwrap();
    assert!(!ws.root().join("new").exists(), "no directory was created");

    assert!(matches!(
        ws.check_create(&path(&ws, "exists.md")),
        Err(WorkspaceError::AlreadyExists { .. })
    ));
    assert!(matches!(
        ws.check_create(&path(&ws, "dir.md")),
        Err(WorkspaceError::AlreadyExists { .. })
    ));
    assert!(matches!(
        ws.check_create(&open),
        Err(WorkspaceError::DocumentOpen { .. })
    ));
    assert!(matches!(
        ws.create_file(&open, "y", true),
        Err(WorkspaceError::DocumentOpen { .. })
    ));
    assert!(ws.document(id).is_some());

    ws.create_file(&fresh, "made", false).unwrap();
    assert_eq!(
        std::fs::read_to_string(ws.root().join("new/deep/n.md")).unwrap(),
        "made"
    );
    assert!(matches!(
        ws.check_create(&fresh),
        Err(WorkspaceError::AlreadyExists { .. })
    ));
}

#[test]
fn check_rename_has_the_preconditions_of_rename_and_no_side_effect() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "a.md", "a");
    write(ws.root(), "b.md", "b");
    write(ws.root(), "dir/x.md", "x");
    let before = entries(ws.root());

    ws.check_rename(&path(&ws, "a.md"), &path(&ws, "deep/er/c.md"))
        .unwrap();
    assert_eq!(entries(ws.root()), before, "no directory was created");

    assert!(matches!(
        ws.check_rename(&path(&ws, "zzz.md"), &path(&ws, "c.md")),
        Err(WorkspaceError::NotFound { .. })
    ));
    assert!(matches!(
        ws.check_rename(&path(&ws, "a.md"), &path(&ws, "b.md")),
        Err(WorkspaceError::AlreadyExists { .. })
    ));
    assert!(matches!(
        ws.check_rename(&path(&ws, "a.md"), &path(&ws, "a.md")),
        Err(WorkspaceError::AlreadyExists { .. })
    ));
    assert!(matches!(
        ws.check_rename(&path(&ws, "dir"), &path(&ws, "dir/inner")),
        Err(WorkspaceError::InvalidPath { .. })
    ));
    for (from, to) in [("a.md", "b.md"), ("zzz.md", "c.md"), ("a.md", "a.md")] {
        assert!(
            ws.rename(&path(&ws, from), &path(&ws, to)).is_err(),
            "rename {from} -> {to} must fail like its check"
        );
    }
    ws.rename(&path(&ws, "a.md"), &path(&ws, "deep/er/c.md"))
        .unwrap();
    assert!(ws.root().join("deep/er/c.md").is_file());
}

#[cfg(unix)]
#[test]
fn check_rename_refuses_a_link_that_would_leave_the_workspace() {
    use std::os::unix::fs::symlink;
    let (_dir, _above, mut ws) = common::nested_workspace();
    write(ws.root(), "top.md", "t");
    symlink("../top.md", ws.root().join("sub-link.md")).unwrap();
    std::fs::create_dir(ws.root().join("sub")).unwrap();
    std::fs::rename(ws.root().join("sub-link.md"), ws.root().join("sub/link.md")).unwrap();
    // From the root the relative target would point above the workspace.
    let (from, to) = (path(&ws, "sub/link.md"), path(&ws, "link.md"));
    let by_check = ws.check_rename(&from, &to);
    let by_rename = ws.rename(&from, &to);
    assert!(by_check.is_err() && by_rename.is_err());
    assert!(ws.root().join("sub/link.md").exists(), "nothing moved");
}
