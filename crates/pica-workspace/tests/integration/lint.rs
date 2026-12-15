//! Workspace-shared `.pica-lint.toml` loading and diagnostics.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_markdown::{DiagnosticCode, DiagnosticSeverity, LintConfig};
use pica_workspace::{LINT_CONFIG_FILE, WorkspaceConfig, WorkspaceError, WorkspaceSession};

fn open(root: &std::path::Path, source: &str) -> WorkspaceSession {
    std::fs::write(root.join("note.md"), source).unwrap();
    WorkspaceSession::open(root, WorkspaceConfig::default()).unwrap()
}

fn open_error(root: &std::path::Path) -> WorkspaceError {
    match WorkspaceSession::open(root, WorkspaceConfig::default()) {
        Err(error) => error,
        Ok(_) => panic!("invalid workspace configuration unexpectedly succeeded"),
    }
}

#[test]
fn missing_configuration_uses_the_same_defaults_as_a_fresh_clone() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let source = "中文😀 \n\n\n- one\n* two\n";
    let mut a = open(first.path(), source);
    let mut b = open(second.path(), source);
    let path = a.resolve("note.md").unwrap();
    let a_id = a.open_document(&path).unwrap();
    let b_id = b.open_document(&b.resolve("note.md").unwrap()).unwrap();
    assert_eq!(a.lint_config(), &LintConfig::default());
    assert_eq!(
        a.diagnostics(a.document(a_id).unwrap()),
        b.diagnostics(b.document(b_id).unwrap())
    );
    assert!(
        a.diagnostics(a.document(a_id).unwrap())
            .iter()
            .any(|d| d.code == DiagnosticCode::Vml001)
    );
    assert!(
        a.diagnostics(a.document(a_id).unwrap())
            .iter()
            .any(|d| d.code == DiagnosticCode::Vml002)
    );
    assert!(
        a.diagnostics(a.document(a_id).unwrap())
            .iter()
            .any(|d| d.code == DiagnosticCode::Vml003)
    );
}

#[test]
fn committed_configuration_controls_rules_and_parameters_for_every_consumer() {
    const CONFIG: &str = r#"version = 1
[rules]
trailing_whitespace = "error"
mixed_list_markers = "off"
[options]
max_consecutive_blank_lines = 3
"#;
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    std::fs::write(first.path().join(LINT_CONFIG_FILE), CONFIG).unwrap();
    std::fs::write(second.path().join(LINT_CONFIG_FILE), CONFIG).unwrap();
    let source = "中文😀 \n\n\n\n- one\n* two\n";
    let mut a = open(first.path(), source);
    let mut b = open(second.path(), source);
    let a_id = a.open_document(&a.resolve("note.md").unwrap()).unwrap();
    let b_id = b.open_document(&b.resolve("note.md").unwrap()).unwrap();
    let a_set = a.diagnostics(a.document(a_id).unwrap());
    let b_set = b.diagnostics(b.document(b_id).unwrap());
    assert_eq!(a_set, b_set);
    assert_eq!(a_set.len(), 1, "{a_set:?}");
    assert_eq!(a_set.as_slice()[0].code, DiagnosticCode::Vml001);
    assert_eq!(a_set.as_slice()[0].severity, DiagnosticSeverity::Error);
}

#[test]
fn malformed_or_unknown_configuration_is_an_explicit_error() {
    for (contents, expected) in [
        ("[rules\n", "TOML"),
        ("version = 1\nunknown = true\n", "unknown"),
        (
            "[rules]\ntrailing_whitespace = \"verbose\"\n",
            "unknown variant",
        ),
        ("version = 2\n", "unsupported lint config version"),
        (
            "version = 1\n[options]\nmax_consecutive_blank_lines = 0\n",
            "1..=16",
        ),
        (
            "[rules]\ntrailing_whitespace = \"off\"\n",
            "missing field `version`",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(LINT_CONFIG_FILE), contents).unwrap();
        let error = open_error(dir.path());
        match error {
            WorkspaceError::InvalidLintConfig { path, reason } => {
                assert_eq!(path, std::path::PathBuf::from(LINT_CONFIG_FILE));
                assert!(reason.contains(expected), "{reason:?} lacks {expected:?}");
            }
            other => panic!("unexpected error: {other}"),
        }
    }
}

#[cfg(unix)]
#[test]
fn a_configuration_symlink_cannot_escape_the_workspace() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    std::fs::create_dir(&root).unwrap();
    let outside = dir.path().join("outside.toml");
    std::fs::write(&outside, "version = 1\n").unwrap();
    symlink(&outside, root.join(LINT_CONFIG_FILE)).unwrap();
    let error = open_error(&root);
    assert!(
        matches!(error, WorkspaceError::OutsideWorkspace { .. }),
        "{error}"
    );
}
