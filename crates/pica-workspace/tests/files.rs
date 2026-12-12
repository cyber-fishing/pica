//! `create_file`, `create_dir`, `rename` and trash-based `delete`.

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
fn rapid_timestamped_notes_do_not_replace_open_or_existing_files() {
    let (_dir, mut ws) = workspace();
    let folder = path(&ws, "notes");
    ws.create_dir(&folder).unwrap();
    let first = ws.create_timestamped_note(Some(&folder)).unwrap();
    fs::write(ws.absolute(&first), "keep me").unwrap();
    let second = ws.create_timestamped_note(Some(&folder)).unwrap();
    assert_ne!(first, second);
    assert_eq!(second.parent().as_ref(), Some(&folder));
    assert_eq!(fs::read_to_string(ws.absolute(&first)).unwrap(), "keep me");
    assert_eq!(fs::read(ws.absolute(&second)).unwrap(), b"");
    assert!(ws.create_timestamped_note(Some(&first)).is_err());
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
fn delete_refuses_open_files_and_directories_even_when_clean() {
    let (_dir, mut ws) = workspace();
    write(
        ws.root(),
        "dir/中文 🙂.md",
        "# 未保存内容可以安全留在这里\r\n",
    );
    write(ws.root(), "other.md", "other");
    let open = ws.open_document(&path(&ws, "dir/中文 🙂.md")).unwrap();
    for target in ["dir/中文 🙂.md", "dir"] {
        let target = path(&ws, target);
        assert!(matches!(
            ws.check_delete(&target),
            Err(WorkspaceError::DocumentOpen { .. })
        ));
        assert!(matches!(
            ws.delete(&target),
            Err(WorkspaceError::DocumentOpen { .. })
        ));
    }
    assert!(ws.root().join("dir/中文 🙂.md").is_file());
    assert!(ws.document(open).is_some());

    let other = path(&ws, "other.md");
    ws.check_delete(&other).unwrap();
}

#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn delete_uses_an_isolated_system_trash_and_never_falls_back_to_unlink() {
    let (_dir, mut ws) = workspace();
    let data_home = tempfile::tempdir().unwrap();
    write(ws.root(), "目录/删除 🙂.md", "# 中文\r\n");
    write(ws.root(), "keep.md", "keep");

    temp_env::with_var("XDG_DATA_HOME", Some(data_home.path()), || {
        ws.delete(&path(&ws, "目录")).unwrap();
    });
    assert!(!ws.root().join("目录").exists());
    assert_eq!(
        fs::read_to_string(data_home.path().join("Trash/files/目录/删除 🙂.md")).unwrap(),
        "# 中文\r\n"
    );
    assert!(data_home.path().join("Trash/info/目录.trashinfo").is_file());

    std::os::unix::fs::symlink("keep.md", ws.root().join("链接.md")).unwrap();
    temp_env::with_var("XDG_DATA_HOME", Some(data_home.path()), || {
        ws.delete(&path(&ws, "链接.md")).unwrap();
    });
    assert!(
        fs::symlink_metadata(data_home.path().join("Trash/files/链接.md"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        fs::read_to_string(ws.root().join("keep.md")).unwrap(),
        "keep",
        "trashing a link must not trash its target"
    );

    // An invalid data home makes the platform trash fail. The source must
    // remain intact rather than being permanently removed as a fallback.
    let blocked = tempfile::NamedTempFile::new().unwrap();
    temp_env::with_var("XDG_DATA_HOME", Some(blocked.path()), || {
        assert!(matches!(
            ws.delete(&path(&ws, "keep.md")),
            Err(WorkspaceError::Trash { .. })
        ));
    });
    assert_eq!(
        fs::read_to_string(ws.root().join("keep.md")).unwrap(),
        "keep"
    );
}

#[cfg(unix)]
#[test]
fn delete_rechecks_a_stale_sandbox_path_before_calling_the_trash() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "inside/note.md", "do not delete");
    let target = path(&ws, "inside/note.md");
    let moved = ws
        .root()
        .parent()
        .unwrap()
        .join(format!("pica-delete-outside-{}", std::process::id()));
    let _ = fs::remove_dir_all(&moved);
    fs::rename(ws.root().join("inside"), &moved).unwrap();
    std::os::unix::fs::symlink(&moved, ws.root().join("inside")).unwrap();

    assert!(matches!(
        ws.delete(&target),
        Err(WorkspaceError::OutsideWorkspace { .. })
    ));
    assert_eq!(
        fs::read_to_string(moved.join("note.md")).unwrap(),
        "do not delete"
    );
    fs::remove_dir_all(moved).unwrap();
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
