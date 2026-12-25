//! Sandboxed local link and image diagnostics.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use pica_markdown::DiagnosticCode;
use pica_workspace::{WorkspaceConfig, WorkspaceSession};

/// The signature of a PNG: enough for content probing to call it an image.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

fn open(root: &Path, source: &str) -> (WorkspaceSession, pica_workspace::DocumentId) {
    std::fs::create_dir_all(root.join("docs/assets")).unwrap();
    std::fs::write(root.join("docs/note.md"), source).unwrap();
    std::fs::write(root.join("docs/assets/存在🙂.png"), PNG).unwrap();
    std::fs::write(root.join("docs/assets/a b.png"), PNG).unwrap();
    std::fs::write(root.join("index.md"), b"index").unwrap();
    let mut workspace = WorkspaceSession::open(root, WorkspaceConfig::default()).unwrap();
    let id = workspace
        .open_document(&workspace.resolve("docs/note.md").unwrap())
        .unwrap();
    (workspace, id)
}

#[test]
fn existing_local_targets_and_external_uris_are_quiet() {
    let source = concat!(
        "![ok](assets/%E5%AD%98%E5%9C%A8%F0%9F%99%82.png)\n",
        "![space](<assets/a%20b.png>)\n",
        "[parent](../index.md#section)\n",
        "[web](https://example.com/missing) [mail](mailto:a@example.com) [anchor](#x)\n",
        "[absolute](/not-a-workspace-file) [empty]()\n",
        "[ref][ok]\n\n[ok]: assets/a%20b.png \"title\"\n",
    );
    let root = tempfile::tempdir().unwrap();
    let (workspace, id) = open(root.path(), source);
    let set = workspace.diagnostics_with_resources(id);
    assert!(
        !set.iter().any(|d| d.code == DiagnosticCode::Vmd203),
        "{set:?}"
    );
}

#[test]
fn plain_paragraphs_do_not_fill_the_inline_cache_during_resource_checks() {
    let root = tempfile::tempdir().unwrap();
    let text = "普通段落。 The river turns east.\r\n\r\n".repeat(128);
    let (workspace, id) = open(root.path(), &text);
    let syntax = workspace.document(id).unwrap().syntax();
    assert_eq!(syntax.inline_cache_stats().entries, 0);
    let report = workspace.analysis_snapshot(id).unwrap().check();
    assert!(report.diagnostics.is_empty());
    assert_eq!(syntax.inline_cache_stats().entries, 0);
}

#[test]
fn missing_targets_and_workspace_escape_are_reported_without_io_writes() {
    let source = concat!(
        "![missing](assets/不存在🙂.png)\n",
        "[outside](../../outside.md)\n",
        "[missing ref][bad]\n\n[bad]: assets/missing.md\n",
    );
    let root = tempfile::tempdir().unwrap();
    let (workspace, id) = open(root.path(), source);
    let snapshot = workspace.analysis_snapshot(id).unwrap();
    assert_eq!(
        snapshot.revision(),
        workspace.document(id).unwrap().revision()
    );
    let report = snapshot.check();
    let found: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.code == DiagnosticCode::Vmd203)
        .collect();
    assert_eq!(found.len(), 3, "{:?}", report.diagnostics);
    for diagnostic in found {
        assert!(diagnostic.span.start >= diagnostic.owning_block.start);
        assert!(diagnostic.span.end <= diagnostic.owning_block.end);
        assert!(diagnostic.fixes.is_empty());
    }
    assert!(!root.path().join("outside.md").exists());
}

#[test]
fn malformed_or_encoded_absolute_targets_are_not_silently_ignored() {
    let root = tempfile::tempdir().unwrap();
    let (workspace, id) = open(
        root.path(),
        "[absolute](%2Fetc/passwd) [invalid](assets/%ZZ.png)\n",
    );
    let set = workspace.diagnostics_with_resources(id);
    let found: Vec<_> = set
        .iter()
        .filter(|diagnostic| diagnostic.code == DiagnosticCode::Vmd203)
        .collect();
    assert_eq!(found.len(), 2, "{set:?}");
    assert!(found.iter().all(|diagnostic| diagnostic.fixes.is_empty()));
}

#[cfg(unix)]
#[test]
fn a_symlink_cannot_escape_the_workspace() {
    use std::os::unix::fs::symlink;

    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret.txt"), "secret").unwrap();
    let source = "[secret](assets/link.txt)\n";
    let (workspace, id) = open(root.path(), source);
    symlink(
        outside.path().join("secret.txt"),
        root.path().join("docs/assets/link.txt"),
    )
    .unwrap();
    let set = workspace.diagnostics_with_resources(id);
    assert!(
        set.iter().any(|d| d.code == DiagnosticCode::Vmd203),
        "{set:?}"
    );
}

#[test]
fn repeated_targets_keep_each_span_separate_and_do_not_confuse_images_with_links() {
    let root = tempfile::tempdir().unwrap();
    let doc = concat!(
        "[note](../index.md) ![not media](../index.md)\n\n",
        "> [同名](./absent.md)\n\n",
        "中文 [missing](<./absent.md>)\n\n[again](../index.md)\n",
    );
    let (workspace, id) = open(root.path(), doc);
    let snapshot = workspace.analysis_snapshot(id).unwrap();
    let report = snapshot.check();
    let mut findings = report
        .diagnostics
        .iter()
        .filter(|d| d.code == DiagnosticCode::Vmd203);
    let bad_image = findings.next().unwrap();
    assert_eq!(
        bad_image.span.start.get(),
        doc.rfind("media](").unwrap() + "media](".len()
    );
    assert!(bad_image.args.iter().any(|(_, v)| v == "media_mismatch"));
    for written in ["./absent.md", "<./absent.md>"] {
        let finding = findings.next().unwrap();
        assert_eq!(
            &doc[finding.span.start.get()..finding.span.end.get()],
            written
        );
        assert!(finding.span.start >= finding.owning_block.start);
        assert!(finding.span.end <= finding.owning_block.end);
    }
    assert!(findings.next().is_none());
    std::fs::write(root.path().join("docs/absent.md"), "found").unwrap();
    assert_eq!(
        snapshot
            .check()
            .diagnostics
            .iter()
            .filter(|d| d.code == DiagnosticCode::Vmd203)
            .count(),
        1
    );
}

#[test]
fn html_img_and_anchor_targets_emit_vmd203_when_missing_issue_623() {
    let root = tempfile::tempdir().unwrap();
    let doc = concat!(
        "<img src=\"assets/a%20b.png\">\n",
        "<img src=\"assets/missing.png\">\n",
        "<a href=\"../index.md#top\">ok</a>\n",
        "<a href=\"missing.md\">missing</a>\n",
        "<img src=\"https://example.com/a.png\">\n",
        "<img src=\"data:image/png;base64,AAAA\">\n",
        "<a href=\"#anchor\">local</a>\n",
    );
    let (workspace, id) = open(root.path(), doc);
    let set = workspace.diagnostics_with_resources(id);
    let missing: Vec<&str> = set
        .iter()
        .filter(|d| d.code == DiagnosticCode::Vmd203)
        .map(|d| &doc[d.span.start.get()..d.span.end.get()])
        .collect();
    assert_eq!(missing, vec!["assets/missing.png", "missing.md"], "{set:?}");
}
