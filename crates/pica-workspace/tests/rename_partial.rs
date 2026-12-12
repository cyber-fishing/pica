//! Rename plan completeness, per-file results and idempotent resume (#127).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

#[cfg(unix)]
use pica_buffer::TransactionOrigin;
use pica_workspace::{WorkspaceConfig, WorkspaceError, WorkspacePath, WorkspaceSession};

fn workspace(root: &Path) -> WorkspaceSession {
    WorkspaceSession::open(root, WorkspaceConfig::default()).unwrap()
}

fn resolve(workspace: &WorkspaceSession, path: &str) -> WorkspacePath {
    workspace.resolve(path).unwrap()
}

#[test]
fn unreadable_markdown_makes_the_plan_incomplete_and_apply_refuses_it() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("目标 🙂.md"), "# t\r\n").unwrap();
    std::fs::write(
        root.path().join("ref.md"),
        "[t](%E7%9B%AE%E6%A0%87%20%F0%9F%99%82.md)\r\n",
    )
    .unwrap();
    std::fs::write(root.path().join("bad.md"), [0xff, 0xfe, 0x00, b'x']).unwrap();

    let mut workspace = workspace(root.path());
    let from = resolve(&workspace, "目标 🙂.md");
    let to = resolve(&workspace, "新 名.md");
    let plan = workspace.plan_rename_references(&from, &to).unwrap();
    assert!(!plan.is_complete());
    assert_eq!(plan.skipped().len(), 1);
    assert_eq!(plan.skipped()[0].as_str(), "bad.md");

    let error = workspace.apply_rename_references(plan.clone()).unwrap_err();
    assert!(
        matches!(&error, WorkspaceError::IncompleteRenamePlan { skipped } if skipped.len() == 1),
        "{error:?}"
    );
    assert!(root.path().join("目标 🙂.md").exists());
    assert!(!root.path().join("新 名.md").exists());

    let accepted = plan.allow_incomplete();
    assert!(accepted.incomplete_allowed());
    workspace.apply_rename_references(accepted).unwrap();
    assert!(root.path().join("新 名.md").exists());
    assert_eq!(
        std::fs::read(root.path().join("ref.md")).unwrap(),
        "[t](新%20名.md)\r\n".as_bytes()
    );
}

#[cfg(unix)]
mod partial {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    struct Locked(std::path::PathBuf);

    impl Locked {
        fn new(dir: &Path) -> Self {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555)).unwrap();
            Self(dir.to_path_buf())
        }

        fn unlock(&self) {
            std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    impl Drop for Locked {
        fn drop(&mut self) {
            self.unlock();
        }
    }

    fn fixture(root: &Path) {
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::create_dir_all(root.join("b")).unwrap();
        std::fs::write(root.join("t.md"), "# t\n").unwrap();
        std::fs::write(root.join("a/引用 一.md"), "\u{feff}[t](../t.md)\r\n").unwrap();
        std::fs::write(root.join("b/ref 🙂.md"), "[t](../t.md)\r\n").unwrap();
    }

    #[test]
    fn late_failure_reports_per_file_state_and_resume_is_idempotent() {
        let root = tempfile::tempdir().unwrap();
        fixture(root.path());
        let mut workspace = workspace(root.path());
        let from = resolve(&workspace, "t.md");
        let to = resolve(&workspace, "新.md");
        let plan = workspace.plan_rename_references(&from, &to).unwrap();
        assert_eq!(plan.updates().len(), 2);

        let lock = Locked::new(&root.path().join("b"));
        let report = workspace
            .apply_rename_references_report(plan, TransactionOrigin::User)
            .unwrap();
        assert!(report.is_partial());
        assert!(root.path().join("新.md").exists());
        assert!(!root.path().join("t.md").exists());
        assert_eq!(report.files.len(), 2);
        assert_eq!(report.files[0].path.as_str(), "a/引用 一.md");
        assert!(report.files[0].error.is_none());
        assert_eq!(report.files[1].path.as_str(), "b/ref 🙂.md");
        assert!(report.files[1].error.is_some());
        assert_eq!(
            std::fs::read(root.path().join("a/引用 一.md")).unwrap(),
            "\u{feff}[t](../新.md)\r\n".as_bytes()
        );
        assert_eq!(
            std::fs::read(root.path().join("b/ref 🙂.md")).unwrap(),
            b"[t](../t.md)\r\n"
        );
        let remaining = report.remaining.unwrap();
        assert!(remaining.is_resumed());
        assert_eq!(remaining.updates().len(), 1);

        // Still failing: the retry reports the same single failure and does not
        // rename again or touch the file that already landed.
        let again = workspace
            .apply_rename_references_report(remaining.clone(), TransactionOrigin::User)
            .unwrap();
        assert_eq!(again.files.len(), 1);
        assert!(again.is_partial());

        lock.unlock();
        let done = workspace
            .apply_rename_references_report(remaining.clone(), TransactionOrigin::User)
            .unwrap();
        assert!(!done.is_partial());
        assert_eq!(
            std::fs::read(root.path().join("b/ref 🙂.md")).unwrap(),
            "[t](../新.md)\r\n".as_bytes()
        );
        // Re-running the same remainder neither fails nor rewrites.
        let repeat = workspace
            .apply_rename_references_report(remaining, TransactionOrigin::User)
            .unwrap();
        assert!(!repeat.is_partial());
    }

    #[test]
    fn external_edit_between_failure_and_retry_is_not_overwritten() {
        let root = tempfile::tempdir().unwrap();
        fixture(root.path());
        let mut workspace = workspace(root.path());
        let from = resolve(&workspace, "t.md");
        let to = resolve(&workspace, "u.md");
        let plan = workspace.plan_rename_references(&from, &to).unwrap();
        let lock = Locked::new(&root.path().join("b"));
        let report = workspace
            .apply_rename_references_report(plan, TransactionOrigin::User)
            .unwrap();
        let remaining = report.remaining.unwrap();
        lock.unlock();
        std::fs::write(root.path().join("b/ref 🙂.md"), "edited elsewhere\n").unwrap();

        let error = workspace
            .apply_rename_references_report(remaining, TransactionOrigin::User)
            .unwrap_err();
        assert!(
            matches!(error, WorkspaceError::DiskChanged { .. }),
            "{error:?}"
        );
        assert_eq!(
            std::fs::read(root.path().join("b/ref 🙂.md")).unwrap(),
            b"edited elsewhere\n"
        );
    }

    #[test]
    fn open_documents_that_landed_are_reported_with_the_failed_disk_file() {
        let root = tempfile::tempdir().unwrap();
        fixture(root.path());
        let mut workspace = workspace(root.path());
        let open = resolve(&workspace, "a/引用 一.md");
        let id = workspace.open_document(&open).unwrap();
        let from = resolve(&workspace, "t.md");
        let to = resolve(&workspace, "u.md");
        let plan = workspace.plan_rename_references(&from, &to).unwrap();
        let _lock = Locked::new(&root.path().join("b"));
        let report = workspace
            .apply_rename_references_report(plan, TransactionOrigin::User)
            .unwrap();
        assert!(report.changed.contains(&id));
        assert!(report.files[0].error.is_none());
        assert!(report.files[1].error.is_some());
        assert_eq!(
            workspace.document(id).unwrap().text().to_string(),
            "[t](../u.md)\r\n"
        );
    }
}
