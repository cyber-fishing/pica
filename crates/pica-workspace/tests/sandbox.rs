//! The sandbox gate: escapes through `..`, absolute paths and symlinks.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{workspace, write};
use pica_workspace::WorkspaceError;

#[test]
fn normalises_relative_paths() {
    let (_dir, ws) = workspace();
    for spelling in ["a/b.md", "./a/b.md", "a//b.md", "a/./b.md"] {
        assert_eq!(ws.resolve(spelling).unwrap().as_str(), "a/b.md");
    }
    let resolved = ws.resolve("notes/日本語 🙂.MARKDOWN").unwrap();
    assert_eq!(resolved.file_name(), "日本語 🙂.MARKDOWN");
    assert!(resolved.is_markdown());
    assert!(!ws.resolve("a.txt").unwrap().is_markdown());
    assert!(!ws.resolve("md").unwrap().is_markdown());
    assert_eq!(resolved.to_string(), "notes/日本語 🙂.MARKDOWN");
}

#[test]
fn rejects_parent_components() {
    let (_dir, ws) = workspace();
    assert!(matches!(
        ws.resolve("../outside.md"),
        Err(WorkspaceError::OutsideWorkspace { .. })
    ));
    assert!(matches!(
        ws.resolve("../../etc/passwd"),
        Err(WorkspaceError::OutsideWorkspace { .. })
    ));
    assert!(matches!(
        ws.resolve("a/../b.md"),
        Err(WorkspaceError::InvalidPath { .. })
    ));
    assert!(matches!(
        ws.resolve("a/../../b.md"),
        Err(WorkspaceError::InvalidPath { .. })
    ));
}

#[test]
fn rejects_empty_nul_and_root() {
    let (_dir, ws) = workspace();
    for bad in ["", "a\0b.md", ".", "./", "/"] {
        assert!(
            matches!(
                ws.resolve(bad),
                Err(WorkspaceError::InvalidPath { .. } | WorkspaceError::OutsideWorkspace { .. })
            ),
            "{bad:?}"
        );
    }
    let root = ws.root().to_str().unwrap().to_owned();
    assert!(matches!(
        ws.resolve(&root),
        Err(WorkspaceError::InvalidPath { .. })
    ));
}

#[test]
fn absolute_paths_inside_are_relativised_and_outside_rejected() {
    let (dir, ws) = workspace();
    write(ws.root(), "a/x.md", "x");
    let inside = ws.root().join("a/x.md");
    assert_eq!(
        ws.resolve(inside.to_str().unwrap()).unwrap().as_str(),
        "a/x.md"
    );
    let not_yet = ws.root().join("new/y.md");
    assert_eq!(
        ws.resolve(not_yet.to_str().unwrap()).unwrap().as_str(),
        "new/y.md"
    );

    let other = tempfile::tempdir().unwrap();
    let outside = other.path().join("z.md");
    assert!(matches!(
        ws.resolve(outside.to_str().unwrap()),
        Err(WorkspaceError::OutsideWorkspace { .. })
    ));
    let escaping = format!("{}/../{}", ws.root().display(), "z.md");
    assert!(ws.resolve(&escaping).is_err());
    drop(dir);
}

#[test]
fn absolute_path_through_non_canonical_root_spelling_is_accepted() {
    let (dir, ws) = workspace();
    write(ws.root(), "a.md", "x");
    // The temp dir path may differ from the canonical root (symlinked /tmp).
    let spelled = dir.path().join("a.md");
    assert_eq!(
        ws.resolve(spelled.to_str().unwrap()).unwrap().as_str(),
        "a.md"
    );
}

#[test]
fn non_existent_target_inside_is_allowed() {
    let (_dir, ws) = workspace();
    assert_eq!(
        ws.resolve("deep/er/new.md").unwrap().as_str(),
        "deep/er/new.md"
    );
}

#[cfg(unix)]
mod symlinks {
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn symlink_to_outside_file_is_rejected() {
        let (_dir, ws) = workspace();
        let outside = tempfile::tempdir().unwrap();
        write(outside.path(), "secret.md", "s");
        symlink(outside.path().join("secret.md"), ws.root().join("link.md")).unwrap();
        assert!(matches!(
            ws.resolve("link.md"),
            Err(WorkspaceError::OutsideWorkspace { .. })
        ));
    }

    #[test]
    fn symlinked_directory_to_outside_is_rejected_as_intermediate() {
        let (_dir, ws) = workspace();
        let outside = tempfile::tempdir().unwrap();
        write(outside.path(), "secret.md", "s");
        symlink(outside.path(), ws.root().join("escape")).unwrap();
        for target in ["escape", "escape/secret.md", "escape/new/file.md"] {
            assert!(
                matches!(
                    ws.resolve(target),
                    Err(WorkspaceError::OutsideWorkspace { .. })
                ),
                "{target}"
            );
        }
    }

    #[test]
    fn non_existent_target_below_escaping_ancestor_is_rejected() {
        let (_dir, ws) = workspace();
        let outside = tempfile::tempdir().unwrap();
        symlink(outside.path(), ws.root().join("escape")).unwrap();
        assert!(matches!(
            ws.resolve("escape/not/yet/there.md"),
            Err(WorkspaceError::OutsideWorkspace { .. })
        ));
    }

    #[test]
    fn symlink_staying_inside_is_allowed() {
        let (_dir, ws) = workspace();
        write(ws.root(), "real/x.md", "x");
        symlink(ws.root().join("real"), ws.root().join("alias")).unwrap();
        symlink(ws.root().join("real/x.md"), ws.root().join("link.md")).unwrap();
        assert_eq!(ws.resolve("alias/x.md").unwrap().as_str(), "alias/x.md");
        assert_eq!(ws.resolve("link.md").unwrap().as_str(), "link.md");
    }

    #[test]
    fn dangling_symlink_is_rejected() {
        let (_dir, ws) = workspace();
        let outside = tempfile::tempdir().unwrap();
        symlink(
            outside.path().join("nothing.md"),
            ws.root().join("dangling.md"),
        )
        .unwrap();
        assert!(ws.resolve("dangling.md").is_err());
    }
}
