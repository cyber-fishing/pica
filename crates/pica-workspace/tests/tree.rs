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

fn tree_names(ws: &WorkspaceSession, dir: Option<&str>, show_gitignored: bool) -> Vec<String> {
    let dir = dir.map(|d| path(ws, d));
    ws.list_dir_for_tree(dir.as_ref(), show_gitignored)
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
fn the_workspace_cache_stays_hidden_with_hidden_files_enabled() {
    let (_dir, ws) = workspace_with(WorkspaceConfig {
        show_hidden: true,
        ..WorkspaceConfig::default()
    });
    write(ws.root(), ".gitignore", "!.pica-cache/\n");
    write(ws.root(), ".pica-cache/site-html/cached.md", "x");
    write(ws.root(), ".visible.md", "x");
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        ".pica-cache/site-html/cached.md",
        ws.root().join("cache-alias.md"),
    )
    .unwrap();

    assert_eq!(tree_names(&ws, None, true), [".gitignore", ".visible.md"]);
    assert!(tree_names(&ws, Some(".pica-cache/site-html"), true).is_empty());
    assert_eq!(ws.markdown_files().unwrap(), [path(&ws, ".visible.md")]);
    assert!(
        !ws.is_listed(&path(&ws, ".pica-cache/site-html/cached.md"))
            .unwrap()
    );
    #[cfg(unix)]
    assert!(!ws.is_listed(&path(&ws, "cache-alias.md")).unwrap());
}

#[test]
fn the_interactive_tree_can_show_ignored_entries_without_expanding_access() {
    let (_dir, ws) = workspace();
    write(
        ws.root(),
        ".gitignore",
        "*.log\r\nbuild/\r\n!keep.log\r\n资料 🙂/\r\n",
    );
    write(ws.root(), ".git/info/exclude", "excluded.md\r\n");
    write(ws.root(), "debug.log", "x");
    write(ws.root(), "keep.log", "x");
    write(ws.root(), "excluded.md", "x");
    write(ws.root(), "build/out.md", "x");
    write(ws.root(), "资料 🙂/秘密.md", "x");
    write(ws.root(), "sub/.gitignore", "secret.md\r\n");
    write(ws.root(), "sub/secret.md", "x");
    write(ws.root(), "sub/shown.md", "x");
    write(ws.root(), ".hidden.md", "x");
    write(ws.root(), ".hidden/inner.md", "x");
    write(ws.root(), ".git/config", "[core]");
    write(ws.root(), "visible.md", "x");

    assert_eq!(names(&ws, None), ["sub", "keep.log", "visible.md"]);
    assert_eq!(
        tree_names(&ws, None, true),
        [
            "build",
            "sub",
            "资料 🙂",
            "debug.log",
            "excluded.md",
            "keep.log",
            "visible.md"
        ]
    );
    assert_eq!(names(&ws, Some("build")), Vec::<String>::new());
    assert_eq!(tree_names(&ws, Some("build"), true), ["out.md"]);
    assert_eq!(names(&ws, Some("sub")), ["shown.md"]);
    assert_eq!(
        tree_names(&ws, Some("sub"), true),
        ["secret.md", "shown.md"]
    );
    assert_eq!(tree_names(&ws, Some("资料 🙂"), true), ["秘密.md"]);

    for hidden in [".git", ".hidden", ".hidden.md"] {
        for show in [false, true] {
            assert!(
                !tree_names(&ws, None, show).contains(&hidden.to_owned()),
                "{hidden} must remain hidden when show_gitignored={show}"
            );
        }
    }
    let markdown = ws.markdown_files().unwrap();
    assert_eq!(
        markdown,
        [path(&ws, "sub/shown.md"), path(&ws, "visible.md")]
    );
    for ignored in [
        "debug.log",
        "excluded.md",
        "build",
        "build/out.md",
        "sub/secret.md",
        "资料 🙂/秘密.md",
    ] {
        assert!(
            !ws.is_listed(&path(&ws, ignored)).unwrap(),
            "the interactive display switch must not admit {ignored}"
        );
    }
    assert!(ws.is_listed(&path(&ws, "keep.log")).unwrap());
}

#[cfg(unix)]
#[test]
fn showing_ignored_entries_keeps_the_symlink_sandbox() {
    use std::os::unix::fs::symlink;

    let (_dir, ws) = workspace();
    let outside = tempfile::tempdir().unwrap();
    write(outside.path(), "secret.md", "outside");
    write(ws.root(), ".gitignore", "build/\n");
    write(ws.root(), "build/inside.md", "inside");
    symlink(
        outside.path().join("secret.md"),
        ws.root().join("build/escape.md"),
    )
    .unwrap();

    assert_eq!(tree_names(&ws, Some("build"), true), ["inside.md"]);
    assert!(matches!(
        ws.resolve("build/escape.md"),
        Err(WorkspaceError::OutsideWorkspace { .. })
    ));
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

/// Issue #99: a PDF below folders that already exist, with CJK, spaces,
/// emoji and an upper-case extension, is listed at every level, openable,
/// and judged the same by `is_listed`.
#[test]
fn nested_pdfs_with_unicode_names_are_listed_openable_and_listed_by_is_listed() {
    let (_dir, ws) = workspace();
    write(ws.root(), "资料 库/深 🙂/讲义 一.PDF", "pdf bytes");
    write(ws.root(), "资料 库/深 🙂/note.md", "x");
    write(ws.root(), "根.PDF", "pdf bytes");

    assert_eq!(names(&ws, None), ["资料 库", "根.PDF"]);
    assert_eq!(names(&ws, Some("资料 库")), ["深 🙂"]);
    assert_eq!(
        names(&ws, Some("资料 库/深 🙂")),
        ["note.md", "讲义 一.PDF"]
    );
    let pdf = path(&ws, "资料 库/深 🙂/讲义 一.PDF");
    assert!(ws.is_listed(&pdf).unwrap());
    assert!(ws.is_listed(&path(&ws, "根.PDF")).unwrap());
    let openable: Vec<String> = ws
        .file_lister()
        .list()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        openable,
        [
            "根.PDF",
            "资料 库/深 🙂/note.md",
            "资料 库/深 🙂/讲义 一.PDF"
        ]
    );
}

/// Issue #99: PDFs follow the same ignore rules as every other file. A
/// negated pattern in a nested `.gitignore` brings a PDF back, while a parent
/// rule that hides its folder hides everything below it.
#[test]
fn pdfs_follow_nested_gitignore_negation_and_folder_rules() {
    let (_dir, ws) = workspace();
    write(ws.root(), ".gitignore", "*.pdf\n");
    write(ws.root(), "papers/.gitignore", "!*.pdf\n");
    write(ws.root(), "papers/论文.pdf", "x");
    write(ws.root(), "root.pdf", "x");
    write(ws.root(), "drafts/draft.pdf", "x");
    write(ws.root(), "drafts/.gitignore", "");

    assert_eq!(names(&ws, None), ["drafts", "papers"]);
    assert!(names(&ws, Some("drafts")).is_empty());
    assert_eq!(names(&ws, Some("papers")), ["论文.pdf"]);
    assert!(!ws.is_listed(&path(&ws, "root.pdf")).unwrap());
    assert!(ws.is_listed(&path(&ws, "papers/论文.pdf")).unwrap());
    let openable: Vec<String> = ws
        .file_lister()
        .list()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(openable, ["papers/论文.pdf"]);
}

/// Issue #99: a PDF added (or moved in) while the workspace is open is listed
/// by a fresh listing with no reopen, and removed when it disappears.
#[test]
fn pdfs_added_moved_and_removed_while_open_are_seen_by_fresh_listings() {
    let (_dir, ws) = workspace();
    write(ws.root(), "inbox/placeholder.md", "x");
    assert_eq!(names(&ws, Some("inbox")), ["placeholder.md"]);

    write(ws.root(), "inbox/added 🙂.pdf", "x");
    assert_eq!(
        names(&ws, Some("inbox")),
        ["added 🙂.pdf", "placeholder.md"]
    );

    std::fs::rename(
        ws.root().join("inbox/added 🙂.pdf"),
        ws.root().join("moved 文件.PDF"),
    )
    .unwrap();
    assert_eq!(names(&ws, Some("inbox")), ["placeholder.md"]);
    assert_eq!(names(&ws, None), ["inbox", "moved 文件.PDF"]);

    std::fs::remove_file(ws.root().join("moved 文件.PDF")).unwrap();
    assert_eq!(names(&ws, None), ["inbox"]);
    let openable: Vec<String> = ws
        .file_lister()
        .list()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(openable, ["inbox/placeholder.md"]);
}

/// Issue #99: a symbolic link to a PDF inside the workspace is a PDF; one that
/// leaves the workspace is never listed (sandbox boundary, by design).
#[cfg(unix)]
#[test]
fn symlinked_pdfs_follow_the_workspace_boundary() {
    use std::os::unix::fs::symlink;
    let (_dir, ws) = workspace();
    let outside = tempfile::tempdir().unwrap();
    write(outside.path(), "external.pdf", "x");
    write(ws.root(), "real/讲义.pdf", "x");
    symlink(
        ws.root().join("real/讲义.pdf"),
        ws.root().join("link 🙂.pdf"),
    )
    .unwrap();
    symlink(
        outside.path().join("external.pdf"),
        ws.root().join("outside.pdf"),
    )
    .unwrap();

    assert_eq!(names(&ws, None), ["real", "link 🙂.pdf"]);
    assert_eq!(ws.list_dir(None).unwrap()[1].kind, EntryKind::Pdf);
    let openable: Vec<String> = ws
        .file_lister()
        .list()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(openable, ["link 🙂.pdf", "real/讲义.pdf"]);
}
