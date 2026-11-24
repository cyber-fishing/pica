//! Use-time sandbox re-validation and the other security-review fixes.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg(unix)]

mod common;

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

use common::{nested_workspace, path, workspace, write};
use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
use pica_editor::FindOptions;
use pica_workspace::{DocumentId, SearchQuery, WorkspaceError, WorkspaceSession};

fn insert_prefix(ws: &mut WorkspaceSession, id: DocumentId) {
    let transaction = Transaction::new(vec![TextEdit::insert(BufferOffset::ZERO, "y")]);
    ws.document_mut(id)
        .unwrap()
        .commit(None, &transaction, None, Timestamp::from_millis(0))
        .unwrap();
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// `a/b/lnk -> ../..` (the root), then the link is moved behind the session's
/// back to the root, where `../..` leads above the root.
fn escaped_link_setup() -> (tempfile::TempDir, std::path::PathBuf, WorkspaceSession) {
    let (dir, above, ws) = nested_workspace();
    fs::create_dir_all(ws.root().join("a/b")).unwrap();
    symlink("../..", ws.root().join("a/b/lnk")).unwrap();
    (dir, above, ws)
}

#[test]
fn stale_path_cannot_create_file_outside_after_link_moves() {
    let (_dir, above, mut ws) = escaped_link_setup();
    let p = ws.resolve("lnk/escaped.md").unwrap();
    fs::rename(ws.root().join("a/b/lnk"), ws.root().join("lnk")).unwrap();
    assert!(matches!(
        ws.create_file(&p, "x", false),
        Err(WorkspaceError::OutsideWorkspace { .. })
    ));
    assert!(!above.join("escaped.md").exists());
}

#[test]
fn stale_path_cannot_create_dir_outside() {
    let (_dir, above, mut ws) = escaped_link_setup();
    let p = ws.resolve("lnk/newdir").unwrap();
    fs::rename(ws.root().join("a/b/lnk"), ws.root().join("lnk")).unwrap();
    assert!(matches!(
        ws.create_dir(&p),
        Err(WorkspaceError::OutsideWorkspace { .. })
    ));
    assert!(!above.join("newdir").exists());
}

#[test]
fn stale_destination_cannot_rename_outside() {
    let (_dir, above, mut ws) = escaped_link_setup();
    write(ws.root(), "f.md", "f");
    let to = ws.resolve("lnk/moved.md").unwrap();
    fs::rename(ws.root().join("a/b/lnk"), ws.root().join("lnk")).unwrap();
    let from = path(&ws, "f.md");
    assert!(matches!(
        ws.rename(&from, &to),
        Err(WorkspaceError::OutsideWorkspace { .. })
    ));
    assert!(ws.root().join("f.md").exists());
    assert!(!above.join("moved.md").exists());
}

#[test]
fn stale_path_cannot_be_opened_or_listed_outside() {
    let (_dir, above, mut ws) = escaped_link_setup();
    write(&above, "secret.md", "secret");
    let file = ws.resolve("lnk/secret.md").unwrap();
    let dir = ws.resolve("lnk/sub").unwrap();
    fs::rename(ws.root().join("a/b/lnk"), ws.root().join("lnk")).unwrap();
    assert!(matches!(
        ws.open_document(&file),
        Err(WorkspaceError::OutsideWorkspace { .. })
    ));
    assert!(matches!(
        ws.list_dir(Some(&dir)),
        Err(WorkspaceError::OutsideWorkspace { .. })
    ));
}

#[test]
fn renaming_a_relative_link_to_where_it_points_outside_is_refused() {
    let (_dir, _above, mut ws) = nested_workspace();
    // `a/b/up -> ..` points at `a`; at the root, `..` leaves the workspace.
    fs::create_dir_all(ws.root().join("a/b")).unwrap();
    symlink("..", ws.root().join("a/b/up")).unwrap();
    let from = path(&ws, "a/b/up");
    let to = path(&ws, "up");
    assert!(matches!(
        ws.rename(&from, &to),
        Err(WorkspaceError::OutsideWorkspace { .. })
    ));
    assert!(
        fs::symlink_metadata(ws.root().join("a/b/up"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(fs::symlink_metadata(ws.root().join("up")).is_err());
}

#[test]
fn renaming_a_link_whose_target_stays_inside_is_allowed() {
    let (_dir, _above, mut ws) = nested_workspace();
    write(ws.root(), "real/x.md", "x");
    symlink("../real/x.md", ws.root().join("real/link.md")).unwrap();
    // Moves to `other/link.md`; `../real/x.md` still resolves inside.
    let from = path(&ws, "real/link.md");
    let to = path(&ws, "other/link.md");
    ws.rename(&from, &to).unwrap();
    assert!(
        fs::symlink_metadata(ws.root().join("other/link.md"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(!ws.root().join("real/link.md").exists());
}

#[test]
fn save_refuses_when_parent_directory_became_an_outside_link() {
    let (dir, _above, mut ws) = nested_workspace();
    write(ws.root(), "d/n.md", "n\n");
    let id = ws.open_document(&path(&ws, "d/n.md")).unwrap();
    insert_prefix(&mut ws, id);
    let outside = dir.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::rename(ws.root().join("d"), dir.path().join("moved-away")).unwrap();
    symlink(&outside, ws.root().join("d")).unwrap();
    assert!(matches!(
        ws.save_document(id),
        Err(WorkspaceError::OutsideWorkspace { .. })
    ));
    assert!(names(&outside).is_empty());
    assert!(ws.document(id).unwrap().is_dirty());
}

#[test]
fn hard_link_does_not_alias_the_saved_document() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "a.md", "old\n");
    fs::hard_link(ws.root().join("a.md"), ws.root().join("h.md")).unwrap();
    let a = ws.open_document(&path(&ws, "a.md")).unwrap();
    insert_prefix(&mut ws, a);
    ws.save_document(a).unwrap();
    let h = ws.open_document(&path(&ws, "h.md")).unwrap();
    assert_ne!(h, a);
    assert_eq!(ws.document(h).unwrap().text(), "old\n");
    assert_eq!(ws.document(a).unwrap().text(), "yold\n");
    assert_eq!(ws.open_document(&path(&ws, "a.md")).unwrap(), a);
}

#[test]
fn create_file_refuses_a_file_with_an_open_document() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "a.md", "disk\n");
    let id = ws.open_document(&path(&ws, "a.md")).unwrap();
    insert_prefix(&mut ws, id);
    let p = path(&ws, "a.md");
    for overwrite in [true, false] {
        assert!(matches!(
            ws.create_file(&p, "new", overwrite),
            Err(WorkspaceError::DocumentOpen { .. })
        ));
    }
    assert_eq!(
        fs::read_to_string(ws.root().join("a.md")).unwrap(),
        "disk\n"
    );
    assert_eq!(ws.document(id).unwrap().text(), "yd\u{69}sk\n");
}

/// Whether the current user can write to a `0444` file (root can).
fn ignores_read_only(file: &Path) -> bool {
    fs::OpenOptions::new().write(true).open(file).is_ok()
}

#[test]
fn read_only_files_are_not_replaced() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "ro.md", "ro\n");
    write(ws.root(), "ro2.md", "ro2\n");
    let (one, two) = (ws.root().join("ro.md"), ws.root().join("ro2.md"));
    let id = ws.open_document(&path(&ws, "ro.md")).unwrap();
    insert_prefix(&mut ws, id);
    for file in [&one, &two] {
        fs::set_permissions(file, fs::Permissions::from_mode(0o444)).unwrap();
    }
    if ignores_read_only(&one) {
        return;
    }
    assert!(matches!(
        ws.save_document(id),
        Err(WorkspaceError::ReadOnly { .. })
    ));
    assert!(matches!(
        ws.create_file(&path(&ws, "ro2.md"), "new", true),
        Err(WorkspaceError::ReadOnly { .. })
    ));
    assert_eq!(fs::read_to_string(&one).unwrap(), "ro\n");
    assert_eq!(fs::read_to_string(&two).unwrap(), "ro2\n");
    assert_eq!(names(ws.root()), ["ro.md", "ro2.md"]);
    assert!(ws.document(id).unwrap().is_dirty());
}

#[test]
fn rename_over_a_symlink_to_the_same_file_is_refused() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "note.md", "n");
    symlink("note.md", ws.root().join("alias.md")).unwrap();
    assert!(matches!(
        ws.rename(&path(&ws, "note.md"), &path(&ws, "alias.md")),
        Err(WorkspaceError::AlreadyExists { .. })
    ));
    assert_eq!(fs::read_to_string(ws.root().join("note.md")).unwrap(), "n");
    assert!(
        fs::symlink_metadata(ws.root().join("alias.md"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

#[test]
fn case_only_rename_still_works_where_the_filesystem_allows_it() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "case.md", "c");
    if !ws.root().join("CASE.md").exists() {
        return; // Case-sensitive file system: nothing to exempt.
    }
    ws.rename(&path(&ws, "case.md"), &path(&ws, "CASE.md"))
        .unwrap();
    assert!(names(ws.root()).contains(&"CASE.md".to_owned()));
}

#[test]
fn a_link_to_the_root_itself_is_invalid() {
    let (_dir, ws) = workspace();
    symlink(".", ws.root().join("self")).unwrap();
    assert!(matches!(
        ws.resolve("self"),
        Err(WorkspaceError::InvalidPath { .. })
    ));
}

#[test]
fn search_reports_a_symlinked_file_once() {
    let (_dir, ws) = workspace();
    write(ws.root(), "real/x.md", "needle\n");
    symlink("real/x.md", ws.root().join("link.md")).unwrap();
    let results = ws
        .search(&SearchQuery {
            pattern: "needle".to_owned(),
            options: FindOptions::default(),
            limit: 100,
        })
        .unwrap();
    assert_eq!(results.hits.len(), 1);
}
