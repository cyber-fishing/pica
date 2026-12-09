//! The single-instance document registry.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{path, workspace, workspace_with, write};
use pica_markdown::{DiagnosticCode, DialectFlags, HtmlOptions, render_html};
use pica_workspace::{WorkspaceConfig, WorkspaceError};

#[test]
fn same_id_for_different_spellings() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "x.md", "# x\n");
    let a = ws.open_document(&path(&ws, "x.md")).unwrap();
    let b = ws.open_document(&path(&ws, "./x.md")).unwrap();
    let absolute = ws.root().join("x.md");
    let c = ws
        .open_document(&ws.resolve(absolute.to_str().unwrap()).unwrap())
        .unwrap();
    assert_eq!(a, b);
    assert_eq!(a, c);
    assert_eq!(ws.find_open(&path(&ws, "x.md")), Some(a));
    assert_eq!(ws.open_documents().count(), 1);
    assert_eq!(ws.document_path(a).unwrap().as_str(), "x.md");
}

#[test]
fn workspace_default_enables_cjk_emphasis_and_config_can_disable_it() {
    let source = "这是**内容（括号）**后面\n";
    let (_dir, mut default_ws) = workspace();
    write(default_ws.root(), "cjk.md", source);
    let id = default_ws
        .open_document(&path(&default_ws, "cjk.md"))
        .unwrap();
    let document = default_ws.document(id).unwrap();
    assert!(document.syntax().dialect().cjk_friendly_emphasis);
    assert_eq!(
        render_html(document.syntax(), document.text(), HtmlOptions::default()),
        "<p>这是<strong>内容（括号）</strong>后面</p>\n"
    );
    assert!(
        !default_ws
            .diagnostics(document)
            .iter()
            .any(|diagnostic| diagnostic.code == DiagnosticCode::Vmd006)
    );

    let mut dialect = DialectFlags::pica();
    dialect.cjk_friendly_emphasis = false;
    let (_dir, mut strict_ws) = workspace_with(WorkspaceConfig {
        dialect,
        ..WorkspaceConfig::default()
    });
    write(strict_ws.root(), "cjk.md", source);
    let id = strict_ws
        .open_document(&path(&strict_ws, "cjk.md"))
        .unwrap();
    let document = strict_ws.document(id).unwrap();
    assert!(!document.syntax().dialect().cjk_friendly_emphasis);
    assert_eq!(
        render_html(document.syntax(), document.text(), HtmlOptions::default()),
        "<p>这是**内容（括号）**后面</p>\n"
    );
    assert!(
        strict_ws
            .diagnostics(document)
            .iter()
            .any(|diagnostic| diagnostic.code == DiagnosticCode::Vmd006)
    );
}

#[test]
fn different_files_get_different_ids() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "a.md", "a");
    write(ws.root(), "b.md", "b");
    let a = ws.open_document(&path(&ws, "a.md")).unwrap();
    let b = ws.open_document(&path(&ws, "b.md")).unwrap();
    assert_ne!(a, b);
    assert_eq!(ws.find_open(&path(&ws, "c.md")), None);
}

#[cfg(unix)]
#[test]
fn same_id_through_symlink_and_hard_link() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "x.md", "# x\n");
    std::os::unix::fs::symlink(ws.root().join("x.md"), ws.root().join("sym.md")).unwrap();
    std::fs::hard_link(ws.root().join("x.md"), ws.root().join("hard.md")).unwrap();
    let original = ws.open_document(&path(&ws, "x.md")).unwrap();
    assert_eq!(ws.open_document(&path(&ws, "sym.md")).unwrap(), original);
    assert_eq!(ws.open_document(&path(&ws, "hard.md")).unwrap(), original);
    assert_eq!(ws.find_open(&path(&ws, "hard.md")), Some(original));
}

#[test]
fn same_id_for_different_letter_case_on_case_insensitive_filesystems() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "Case.md", "# x\n");
    if !ws.root().join("case.md").exists() {
        return; // Case-sensitive filesystem: nothing to assert.
    }
    let a = ws.open_document(&path(&ws, "Case.md")).unwrap();
    let b = ws.open_document(&path(&ws, "case.md")).unwrap();
    assert_eq!(a, b);
}

#[test]
fn close_then_reopen_rereads_disk() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "x.md", "old");
    let first = ws.open_document(&path(&ws, "x.md")).unwrap();
    assert_eq!(ws.document(first).unwrap().text(), "old");
    write(ws.root(), "x.md", "new");
    // Still open: the registry keeps the in-memory session.
    assert_eq!(ws.document(first).unwrap().text(), "old");
    let closed = ws.close_document(first).unwrap();
    assert_eq!(closed.text(), "old");
    assert!(ws.document(first).is_none());
    assert!(ws.close_document(first).is_none());
    let second = ws.open_document(&path(&ws, "x.md")).unwrap();
    assert_ne!(first, second);
    assert_eq!(ws.document(second).unwrap().text(), "new");
}

#[test]
fn errors_for_missing_directory_and_invalid_utf8() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "bad.md", [0x23, 0x20, 0xff, 0xfe]);
    std::fs::create_dir(ws.root().join("dir")).unwrap();
    assert!(matches!(
        ws.open_document(&path(&ws, "missing.md")),
        Err(WorkspaceError::NotFound { .. })
    ));
    assert!(matches!(
        ws.open_document(&path(&ws, "dir")),
        Err(WorkspaceError::NotAFile { .. })
    ));
    assert!(matches!(
        ws.open_document(&path(&ws, "bad.md")),
        Err(WorkspaceError::Decode { .. })
    ));
}

#[test]
fn unknown_document_cannot_be_saved() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "x.md", "x");
    let id = ws.open_document(&path(&ws, "x.md")).unwrap();
    ws.close_document(id);
    assert!(matches!(
        ws.save_document(id),
        Err(WorkspaceError::UnknownDocument(_))
    ));
}
