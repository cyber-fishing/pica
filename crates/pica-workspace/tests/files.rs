//! `create_file`, `create_dir` and `rename`.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::fs;

use common::{path, workspace, write};
use pica_workspace::WorkspaceError;

#[test]
fn create_file_makes_parents_and_refuses_overwrite() {
    let (_dir, mut ws) = workspace();
    let target = path(&ws, "a/b/new.md");
    ws.create_file(&target, "# 新 🙂\r\n", false).unwrap();
    assert_eq!(
        fs::read(ws.root().join("a/b/new.md")).unwrap(),
        "# 新 🙂\r\n".as_bytes()
    );
    assert!(matches!(
        ws.create_file(&target, "other", false),
        Err(WorkspaceError::AlreadyExists { .. })
    ));
    assert_eq!(
        fs::read_to_string(ws.root().join("a/b/new.md")).unwrap(),
        "# 新 🙂\r\n"
    );
    ws.create_file(&target, "other", true).unwrap();
    assert_eq!(
        fs::read_to_string(ws.root().join("a/b/new.md")).unwrap(),
        "other"
    );
    assert!(matches!(
        ws.create_file(&path(&ws, "a"), "x", true),
        Err(WorkspaceError::NotAFile { .. })
    ));
    assert_eq!(fs::read_dir(ws.root().join("a/b")).unwrap().count(), 1);
}

#[test]
fn create_dir_creates_and_reports_existing() {
    let (_dir, mut ws) = workspace();
    let dir = path(&ws, "x/y");
    ws.create_dir(&dir).unwrap();
    assert!(ws.root().join("x/y").is_dir());
    assert!(matches!(
        ws.create_dir(&dir),
        Err(WorkspaceError::AlreadyExists { .. })
    ));
}

#[test]
fn rename_file_keeps_open_document_id() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "old.md", "# x\n");
    let id = ws.open_document(&path(&ws, "old.md")).unwrap();
    let new = path(&ws, "moved/new.md");
    ws.rename(&path(&ws, "old.md"), &new).unwrap();
    assert!(!ws.root().join("old.md").exists());
    assert_eq!(ws.document_path(id), Some(&new));
    assert_eq!(ws.find_open(&new), Some(id));
    assert_eq!(ws.open_document(&new).unwrap(), id);
    assert_eq!(ws.document(id).unwrap().text(), "# x\n");
}

#[test]
fn rename_directory_updates_documents_inside_and_saves_to_new_place() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "dir/sub/a.md", "a\n");
    write(ws.root(), "dir/b.md", "b\n");
    write(ws.root(), "other.md", "o\n");
    let a = ws.open_document(&path(&ws, "dir/sub/a.md")).unwrap();
    let b = ws.open_document(&path(&ws, "dir/b.md")).unwrap();
    let other = ws.open_document(&path(&ws, "other.md")).unwrap();
    ws.rename(&path(&ws, "dir"), &path(&ws, "renamed")).unwrap();
    assert_eq!(ws.document_path(a).unwrap().as_str(), "renamed/sub/a.md");
    assert_eq!(ws.document_path(b).unwrap().as_str(), "renamed/b.md");
    assert_eq!(ws.document_path(other).unwrap().as_str(), "other.md");
    assert_eq!(ws.open_document(&path(&ws, "renamed/sub/a.md")).unwrap(), a);
    ws.save_document(a).unwrap();
    assert!(!ws.root().join("dir").exists());
    assert_eq!(
        fs::read_to_string(ws.root().join("renamed/sub/a.md")).unwrap(),
        "a\n"
    );
}

#[test]
fn rename_errors() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "a.md", "a");
    write(ws.root(), "b.md", "b");
    write(ws.root(), "d/x.md", "x");
    assert!(matches!(
        ws.rename(&path(&ws, "a.md"), &path(&ws, "b.md")),
        Err(WorkspaceError::AlreadyExists { .. })
    ));
    assert_eq!(fs::read_to_string(ws.root().join("b.md")).unwrap(), "b");
    assert!(matches!(
        ws.rename(&path(&ws, "missing.md"), &path(&ws, "c.md")),
        Err(WorkspaceError::NotFound { .. })
    ));
    assert!(matches!(
        ws.rename(&path(&ws, "d"), &path(&ws, "d/inner")),
        Err(WorkspaceError::InvalidPath { .. })
    ));
}
