use pica_buffer::{BufferOffset, TextEdit, Transaction};
use pica_markdown::DiagnosticCode;

use super::*;
use crate::WorkspaceConfig;

fn workspace(files: &[(&str, &str)]) -> (tempfile::TempDir, WorkspaceSession) {
    let dir = tempfile::tempdir().expect("temp workspace");
    for (path, source) in files {
        let absolute = dir.path().join(path);
        if let Some(parent) = absolute.parent() {
            std::fs::create_dir_all(parent).expect("parent");
        }
        std::fs::write(absolute, source).expect("source");
    }
    let session = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("open");
    (dir, session)
}

fn scan(session: &WorkspaceSession) -> WorkspaceDiagnosticReport {
    session
        .diagnostics_snapshot()
        .scan(&WorkspaceDiagnosticsCancel::new())
}

#[test]
fn scan_uses_open_crlf_memory_and_reads_unopened_unicode_files() {
    let (_dir, mut session) = workspace(&[
        ("打开.md", "old\n"),
        (
            "目录/磁盘🙂.markdown",
            "中文🙂 \r\n\r\n```rust\r\nfn main() {}\r\n",
        ),
    ]);
    let path = session.resolve("打开.md").expect("resolve");
    let id = session.open_document(&path).expect("open document");
    session
        .document_mut(id)
        .expect("document")
        .commit(
            None,
            &Transaction::new(vec![TextEdit::replace(
                BufferOffset::ZERO..BufferOffset::new(4),
                "中文🙂 \r\n\r\n$$\r\n\\alpha\r\n".to_owned(),
            )]),
            None,
            Timestamp::default(),
        )
        .expect("edit");

    let report = scan(&session);
    assert_eq!(report.files.len(), 2);
    assert!(report.is_complete());
    let open = report
        .files
        .iter()
        .find(|file| file.document == Some(id))
        .expect("open report");
    assert_eq!(open.revision, session.document(id).expect("doc").revision());
    assert!(
        open.diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == DiagnosticCode::Vmd002)
    );
    assert!(!open.source.same_content(b"old\n"));
    let disk = report
        .files
        .iter()
        .find(|file| file.document.is_none())
        .expect("disk report");
    assert!(disk.has_safe_fixes());
    assert!(
        disk.diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == DiagnosticCode::Vml001)
    );
    assert!(
        disk.diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == DiagnosticCode::Vmd001)
    );
}

#[test]
fn background_disk_revalidation_catches_a_clean_file_changed_after_scan() {
    let (dir, session) = workspace(&[("clean.md", "# clean\n")]);
    let snapshot = session.diagnostics_snapshot();
    let report = snapshot.scan(&WorkspaceDiagnosticsCancel::new());
    assert_eq!(report.problem_count(), 0);
    std::fs::write(dir.path().join("clean.md"), "```\nnow broken\n").expect("external edit");
    assert_eq!(
        snapshot.stale_disk_sources(&report),
        vec![session.resolve("clean.md").expect("resolve")]
    );
}

#[test]
fn batch_fixes_open_and_disk_files_independently_and_rescans_clean() {
    let (dir, mut session) = workspace(&[
        ("a.md", "甲🙂 \r\n\r\n```rust\r\nfn main() {}\r\n"),
        (
            "b.md",
            "乙 \r\n\r\n| A | B |\r\n| --- | --- |\r\n| 值 |\r\n",
        ),
        ("clean.md", "# 正常\n"),
    ]);
    let path = session.resolve("a.md").expect("resolve");
    let open = session.open_document(&path).expect("open");
    let before = scan(&session);
    assert_eq!(before.fixable_file_count(), 2);

    let fixed = session.apply_safe_workspace_fixes_report(&before.files);
    assert_eq!(fixed.changed_files(), 2, "{fixed:?}");
    assert_eq!(fixed.failed_files(), 0);
    assert_eq!(fixed.changed_documents(), vec![open]);
    assert!(session.document(open).expect("open").is_dirty());
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.md")).expect("open disk"),
        "甲🙂 \r\n\r\n```rust\r\nfn main() {}\r\n",
        "an open buffer is not silently saved"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("b.md")).expect("fixed disk"),
        "乙\r\n\r\n| A | B |\r\n| --- | --- |\r\n| 值 | |\r\n"
    );
    assert_eq!(scan(&session).problem_count(), 0);
}

#[test]
fn stale_open_revision_and_changed_disk_content_are_never_overwritten() {
    let (dir, mut session) = workspace(&[("a.md", "old \n"), ("b.md", "disk \n")]);
    let path = session.resolve("a.md").expect("resolve");
    let open = session.open_document(&path).expect("open");
    let before = scan(&session);
    session
        .document_mut(open)
        .expect("open")
        .commit(
            None,
            &Transaction::new(vec![TextEdit::insert(BufferOffset::ZERO, "new ")]),
            None,
            Timestamp::default(),
        )
        .expect("edit");
    std::fs::write(dir.path().join("b.md"), "external \n").expect("external edit");

    let report = session.apply_safe_workspace_fixes_report(&before.files);
    assert_eq!(report.changed_files(), 0);
    assert_eq!(report.failed_files(), 2);
    assert!(
        report
            .files
            .iter()
            .all(|file| matches!(file.result, Err(WorkspaceFixError::SourceChanged)))
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("b.md")).expect("external preserved"),
        "external \n"
    );
    assert!(
        session
            .document(open)
            .expect("open")
            .text()
            .to_string()
            .starts_with("new ")
    );
}

#[test]
fn one_bad_file_does_not_hide_later_successes() {
    let (dir, mut session) = workspace(&[("a.md", "first \n"), ("b.md", "second \n")]);
    let before = scan(&session);
    std::fs::write(dir.path().join("a.md"), "changed \n").expect("external edit");
    let report = session.apply_safe_workspace_fixes_report(&before.files);
    assert_eq!(report.changed_files(), 1);
    assert_eq!(report.failed_files(), 1);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.md")).expect("preserved"),
        "changed \n"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("b.md")).expect("fixed"),
        "second\n"
    );
}

#[test]
fn one_disk_only_quickfix_saves_atomically_and_closes_its_temporary_session() {
    let (dir, mut session) = workspace(&[("目录/单项🙂.md", "```rust\r\nfn main() {}\r\n")]);
    let before = scan(&session);
    let file = before.files.first().expect("disk file");
    let diagnostic = file
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == DiagnosticCode::Vmd001)
        .expect("fence diagnostic");
    let target = diagnostic.span.start;
    let outcome = session
        .apply_workspace_quickfix(file, diagnostic, CodeActionKind::CloseFenceAtEnd)
        .expect("single disk QuickFix");
    assert_eq!(outcome.document, None);
    assert_eq!(outcome.edits, 1);
    assert_eq!(outcome.target, target);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("目录/单项🙂.md")).expect("fixed disk"),
        "```rust\r\nfn main() {}\r\n```\r\n"
    );
    assert!(session.find_open(&file.path).is_none());
    assert_eq!(scan(&session).problem_count(), 0);
}

#[test]
#[allow(clippy::permissions_set_readonly_false)]
fn read_only_disk_files_fail_without_changes_or_a_hidden_dirty_session() {
    let (dir, mut session) = workspace(&[("只读.md", "中文🙂 \r\n")]);
    let before = scan(&session);
    let file = before.files.first().expect("read-only report");
    let path = dir.path().join("只读.md");
    let mut permissions = std::fs::metadata(&path).expect("metadata").permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&path, permissions).expect("read-only");

    let result = session.apply_safe_workspace_fixes(file);
    assert!(matches!(
        result,
        Err(WorkspaceFixError::Workspace(
            WorkspaceError::ReadOnly { .. }
        ))
    ));
    assert_eq!(
        std::fs::read_to_string(&path).expect("preserved read-only source"),
        "中文🙂 \r\n"
    );
    assert!(session.find_open(&file.path).is_none());

    let mut permissions = std::fs::metadata(&path).expect("metadata").permissions();
    permissions.set_readonly(false);
    std::fs::set_permissions(&path, permissions).expect("cleanup permissions");
}

#[test]
fn cancellation_is_explicit_and_does_not_claim_a_complete_scan() {
    let (_dir, session) = workspace(&[("a.md", "a \n"), ("b.md", "b \n")]);
    let cancel = WorkspaceDiagnosticsCancel::new();
    cancel.cancel();
    let report = session.diagnostics_snapshot().scan(&cancel);
    assert!(report.cancelled);
    assert!(!report.is_complete());
    assert!(report.files.is_empty());
}
