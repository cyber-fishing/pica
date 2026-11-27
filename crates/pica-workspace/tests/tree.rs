//! The file tree: ordering, ignore rules, hidden files, recursion.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{path, workspace, workspace_with, write};
use pica_workspace::{EntryKind, WorkspaceConfig, WorkspaceError, WorkspaceSession};

fn names(ws: &WorkspaceSession, dir: Option<&str>) -> Vec<String> {
    let dir = dir.map(|d| path(ws, d));
    ws.list_dir(dir.as_ref())
        .unwrap()
        .into_iter()
        .map(|entry| entry.name)
        .collect()
}

#[test]
fn directories_first_then_files_sorted_case_insensitively() {
    let (_dir, ws) = workspace();
    for file in [
        "Zeta.md",
        "alpha.md",
        "Beta.markdown",
        "notes.txt",
        "中文.md",
    ] {
        write(ws.root(), file, "x");
    }
    for dir in ["zdir", "Adir", "bdir"] {
        write(ws.root(), &format!("{dir}/inner.md"), "x");
    }
    assert_eq!(
        names(&ws, None),
        [
            "Adir",
            "bdir",
            "zdir",
            "alpha.md",
            "Beta.markdown",
            "notes.txt",
            "Zeta.md",
            "中文.md"
        ]
    );
    let entries = ws.list_dir(None).unwrap();
    assert_eq!(entries[0].kind, EntryKind::Directory);
    assert_eq!(entries[3].kind, EntryKind::Markdown);
    assert_eq!(entries[5].kind, EntryKind::Other);
    assert_eq!(entries[3].path.as_str(), "alpha.md");
}

#[test]
fn pdf_files_are_resources_separate_from_markdown_and_other_files() {
    let (_dir, ws) = workspace();
    write(ws.root(), "slides/课件 🙂.PDF", "not parsed by the tree");
    write(ws.root(), "slides/note.md", "x");
    write(ws.root(), "slides/data.txt", "x");
    let entries = ws.list_dir(Some(&path(&ws, "slides"))).unwrap();
    let kinds: Vec<(&str, EntryKind)> = entries
        .iter()
        .map(|entry| (entry.path.as_str(), entry.kind))
        .collect();
    assert_eq!(
        kinds,
        [
            ("slides/data.txt", EntryKind::Other),
            ("slides/note.md", EntryKind::Markdown),
            ("slides/课件 🙂.PDF", EntryKind::Pdf),
        ]
    );
    assert_eq!(ws.markdown_files().unwrap(), [path(&ws, "slides/note.md")]);
}

#[test]
fn lists_one_directory_lazily_with_prefixed_paths() {
    let (_dir, ws) = workspace();
    write(ws.root(), "a/b/c.md", "x");
    write(ws.root(), "a/d.md", "x");
    let entries = ws.list_dir(Some(&path(&ws, "a"))).unwrap();
    let listed: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(listed, ["a/b", "a/d.md"]);
    assert_eq!(names(&ws, Some("a/b")), ["c.md"]);
    assert!(matches!(
        ws.list_dir(Some(&path(&ws, "a/d.md"))),
        Err(WorkspaceError::NotAFile { .. })
    ));
    assert!(matches!(
        ws.list_dir(Some(&path(&ws, "nope"))),
        Err(WorkspaceError::NotFound { .. })
    ));
}

#[test]
fn gitignore_rules_including_nested_and_negation() {
    let (_dir, ws) = workspace();
    write(ws.root(), ".gitignore", "*.log\nbuild/\n!keep.log\n");
    write(ws.root(), "a.log", "x");
    write(ws.root(), "keep.log", "x");
    write(ws.root(), "build/out.md", "x");
    write(ws.root(), "sub/.gitignore", "secret.md\n");
    write(ws.root(), "sub/secret.md", "x");
    write(ws.root(), "sub/shown.md", "x");
    write(ws.root(), "sub/a.log", "x");
    write(ws.root(), "sub/deeper/keep.log", "x");
    write(ws.root(), "visible.md", "x");

    assert_eq!(names(&ws, None), ["sub", "keep.log", "visible.md"]);
    assert_eq!(names(&ws, Some("sub")), ["deeper", "shown.md"]);
    assert_eq!(names(&ws, Some("sub/deeper")), ["keep.log"]);
    let markdown: Vec<String> = ws
        .markdown_files()
        .unwrap()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(markdown, ["sub/shown.md", "visible.md"]);
}

#[test]
fn gitignore_can_be_disabled() {
    let (_dir, ws) = workspace_with(WorkspaceConfig {
        respect_gitignore: false,
        ..WorkspaceConfig::default()
    });
    write(ws.root(), ".gitignore", "*.log\nbuild/\n");
    write(ws.root(), "a.log", "x");
    write(ws.root(), "build/out.md", "x");
    assert_eq!(names(&ws, None), ["build", "a.log"]);
    assert_eq!(ws.markdown_files().unwrap().len(), 1);
}

#[test]
fn git_info_exclude_is_honoured_without_a_work_tree_requirement() {
    let (_dir, ws) = workspace();
    write(ws.root(), ".git/info/exclude", "private.md\n");
    write(ws.root(), "private.md", "x");
    write(ws.root(), "public.md", "x");
    assert_eq!(names(&ws, None), ["public.md"]);
}

#[test]
fn hidden_files_follow_the_setting_and_git_is_always_hidden() {
    let (_dir, ws) = workspace();
    write(ws.root(), ".hidden.md", "x");
    write(ws.root(), ".notes/n.md", "x");
    write(ws.root(), ".git/config", "x");
    write(ws.root(), ".git/HEAD.md", "x");
    write(ws.root(), "shown.md", "x");
    assert_eq!(names(&ws, None), ["shown.md"]);
    assert_eq!(ws.markdown_files().unwrap().len(), 1);

    let (_dir, ws) = workspace_with(WorkspaceConfig {
        show_hidden: true,
        ..WorkspaceConfig::default()
    });
    write(ws.root(), ".hidden.md", "x");
    write(ws.root(), ".notes/n.md", "x");
    write(ws.root(), ".git/config", "x");
    write(ws.root(), ".git/HEAD.md", "x");
    write(ws.root(), "shown.md", "x");
    assert_eq!(names(&ws, None), [".notes", ".hidden.md", "shown.md"]);
    let markdown: Vec<String> = ws
        .markdown_files()
        .unwrap()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(markdown, [".hidden.md", ".notes/n.md", "shown.md"]);
}

#[test]
fn markdown_files_recurse_and_sort() {
    let (_dir, ws) = workspace();
    write(ws.root(), "b.md", "x");
    write(ws.root(), "a/z.MD", "x");
    write(ws.root(), "a/y.markdown", "x");
    write(ws.root(), "a/c.txt", "x");
    write(ws.root(), "dir.md/inner.md", "x");
    let markdown: Vec<String> = ws
        .markdown_files()
        .unwrap()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        markdown,
        ["a/y.markdown", "a/z.MD", "b.md", "dir.md/inner.md"]
    );
}

#[cfg(unix)]
#[test]
fn symlinks_leaving_the_workspace_are_never_listed() {
    use std::os::unix::fs::symlink;
    let (_dir, ws) = workspace();
    let outside = tempfile::tempdir().unwrap();
    write(outside.path(), "secret.md", "s");
    write(ws.root(), "real/x.md", "x");
    symlink(outside.path(), ws.root().join("escape")).unwrap();
    symlink(outside.path().join("secret.md"), ws.root().join("leak.md")).unwrap();
    symlink(ws.root().join("real"), ws.root().join("alias")).unwrap();
    symlink(ws.root().join("real/x.md"), ws.root().join("inside.md")).unwrap();
    symlink(ws.root().join("nothing"), ws.root().join("dangling.md")).unwrap();

    assert_eq!(names(&ws, None), ["alias", "real", "inside.md"]);
    assert_eq!(names(&ws, Some("alias")), ["x.md"]);
    let markdown: Vec<String> = ws
        .markdown_files()
        .unwrap()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(markdown, ["inside.md", "real/x.md"]);
}

#[cfg(unix)]
#[test]
fn non_utf8_names_are_skipped() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let (_dir, ws) = workspace();
    write(ws.root(), "ok.md", "x");
    let bad = ws.root().join(OsStr::from_bytes(b"bad\xff.md"));
    if std::fs::write(bad, "x").is_err() {
        return; // The filesystem (for example APFS) refuses non-UTF-8 names.
    }
    assert_eq!(names(&ws, None), ["ok.md"]);
    assert_eq!(ws.markdown_files().unwrap().len(), 1);
}

/// `pica-export` stages its output next to the final file as
/// `.pica-<pid>-<n>.<name>` and renames it into place. While it exists it is a
/// dot-file, so the tree, quick open and search never show or open it.
#[test]
fn export_staging_files_are_hidden_from_the_tree_and_listing() {
    let (_dir, ws) = workspace();
    write(ws.root(), "笔记.md", "x");
    write(ws.root(), ".pica-4242-0.笔记.export.md", "half written");
    write(ws.root(), ".pica-4242-1.笔记.html", "half written");

    assert_eq!(names(&ws, None), ["笔记.md"]);
    let staged = path(&ws, ".pica-4242-0.笔记.export.md");
    assert!(!ws.is_listed(&staged).unwrap());
}
