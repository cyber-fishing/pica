use super::*;
use crate::session::WorkspaceConfig;

fn workspace() -> (tempfile::TempDir, WorkspaceSession) {
    let dir = tempfile::tempdir().expect("workspace dir");
    std::fs::create_dir(dir.path().join("文档 notes")).expect("dir");
    std::fs::write(dir.path().join("文档 notes/报告 🙂.md"), "old").expect("file");
    let session =
        WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("workspace");
    (dir, session)
}

#[test]
fn cancellation_during_copy_rolls_back_the_entries_created_by_the_import() {
    let (dir, session) = workspace();
    let outside = outside();
    let first = outside.path().join("first.md");
    let second = outside.path().join("second.md");
    std::fs::write(&first, "first").expect("source");
    std::fs::write(&second, "second").expect("source");
    let cancel = ScanCancel::new();
    let result = session
        .import_request(&[first, second], None)
        .expect("request")
        .run(&cancel, |progress| {
            if matches!(progress, ScanProgress::Files { done: 1, total: 2 }) {
                assert!(dir.path().join("first.md").is_file());
                cancel.cancel();
            }
        });
    assert!(matches!(result, Err(WorkspaceError::Cancelled)));
    assert!(!dir.path().join("first.md").exists());
    assert!(!dir.path().join("second.md").exists());
    assert!(dir.path().join("文档 notes/报告 🙂.md").is_file());
}

#[test]
fn cancelling_an_import_preserves_new_files_from_other_writers() {
    let (dir, session) = workspace();
    let outside = outside();
    let source = outside.path().join("folder");
    std::fs::create_dir(&source).expect("source folder");
    std::fs::write(source.join("a.md"), "source").expect("source file");
    let cancel = ScanCancel::new();
    let result = session
        .import_request(&[source], None)
        .expect("request")
        .run(&cancel, |stage| {
            if matches!(stage, ScanProgress::Files { done: 2, .. }) {
                std::fs::write(dir.path().join("folder/new.md"), "other writer")
                    .expect("added file");
                cancel.cancel();
            }
        });
    assert!(matches!(result, Err(WorkspaceError::Cancelled)));
    assert_eq!(
        std::fs::read(dir.path().join("folder/new.md")).expect("preserved"),
        b"other writer"
    );
    assert!(!dir.path().join("folder/a.md").exists());
}

fn outside() -> tempfile::TempDir {
    tempfile::tempdir().expect("outside dir")
}

fn import(
    session: &WorkspaceSession,
    sources: &[PathBuf],
    destination: Option<&WorkspacePath>,
) -> Result<ImportOutcome, WorkspaceError> {
    session.plan_import(sources, destination)?.run()
}

fn names(outcome: &ImportOutcome) -> Vec<&str> {
    outcome.created.iter().map(WorkspacePath::as_str).collect()
}

fn leftovers(directory: &Path) -> Vec<String> {
    std::fs::read_dir(directory)
        .expect("list")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .filter(|name| name.starts_with(".pica-import-"))
        .collect()
}

#[test]
fn free_names_count_up_before_the_extension() {
    let none = |_: &str| false;
    assert_eq!(free_name("a.md", false, none), "a.md");
    let taken = |name: &str| matches!(name, "报告 🙂.md" | "报告 🙂 2.md");
    assert_eq!(free_name("报告 🙂.md", false, taken), "报告 🙂 3.md");
    assert_eq!(free_name("dir.d", true, |n| n == "dir.d"), "dir.d 2");
    assert_eq!(free_name(".env", false, |n| n == ".env"), ".env 2");
    assert_eq!(free_name("README", false, |n| n == "README"), "README 2");
}

#[test]
fn the_session_free_name_counts_existing_files_and_open_documents() {
    let (dir, mut session) = workspace();
    let into = session.resolve("文档 notes").expect("dir");
    assert_eq!(
        session
            .free_name(Some(&into), "报告 🙂.md", false)
            .expect("name"),
        "报告 🙂 2.md"
    );
    let open = session.resolve("文档 notes/报告 🙂.md").expect("path");
    session.open_document(&open).expect("open");
    std::fs::remove_file(dir.path().join("文档 notes/报告 🙂.md")).expect("remove");
    assert_eq!(
        session
            .free_name(Some(&into), "报告 🙂.md", false)
            .expect("name"),
        "报告 🙂 2.md",
        "an open document keeps its name even if the file is gone"
    );
    assert_eq!(
        session.free_name(None, "Untitled.md", false).expect("name"),
        "Untitled.md"
    );
    std::fs::write(dir.path().join("未命名.md"), "").expect("file");
    std::fs::write(dir.path().join("未命名 2.md"), "").expect("file");
    assert_eq!(
        session.free_name(None, "未命名.md", false).expect("name"),
        "未命名 3.md"
    );
}

#[test]
fn files_are_copied_and_never_overwrite() {
    let (dir, session) = workspace();
    let source = outside();
    let file = source.path().join("报告 🙂.md");
    std::fs::write(&file, "new").expect("source");

    let into = session.resolve("文档 notes").expect("dir");
    let first = import(&session, std::slice::from_ref(&file), Some(&into)).expect("import");
    assert_eq!(names(&first), ["文档 notes/报告 🙂 2.md"]);
    let second = import(&session, std::slice::from_ref(&file), Some(&into)).expect("import");
    assert_eq!(names(&second), ["文档 notes/报告 🙂 3.md"]);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("文档 notes/报告 🙂.md")).expect("old"),
        "old"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("文档 notes/报告 🙂 2.md")).expect("copy"),
        "new"
    );
    assert!(leftovers(&dir.path().join("文档 notes")).is_empty());
}

#[test]
fn an_open_document_with_a_missing_file_is_not_replaced() {
    let (dir, mut session) = workspace();
    let open = session.resolve("文档 notes/报告 🙂.md").expect("path");
    session.open_document(&open).expect("open");
    std::fs::remove_file(dir.path().join("文档 notes/报告 🙂.md")).expect("remove");
    let source = outside();
    let file = source.path().join("报告 🙂.md");
    std::fs::write(&file, "new").expect("source");
    let into = session.resolve("文档 notes").expect("dir");
    let outcome = import(&session, &[file], Some(&into)).expect("import");
    assert_eq!(names(&outcome), ["文档 notes/报告 🙂 2.md"]);
    assert!(!dir.path().join("文档 notes/报告 🙂.md").exists());
}

#[test]
fn folders_copy_recursively_and_skip_symlinks() {
    let (dir, session) = workspace();
    let source = outside();
    let folder = source.path().join("资料 box");
    std::fs::create_dir_all(folder.join("sub dir")).expect("tree");
    std::fs::write(folder.join("sub dir/a.txt"), "a").expect("file");
    std::fs::write(folder.join("b.md"), "b").expect("file");
    #[cfg(unix)]
    std::os::unix::fs::symlink(source.path(), folder.join("link")).expect("link");

    let outcome = import(&session, &[folder], None).expect("import");
    assert_eq!(names(&outcome), ["资料 box"]);
    assert!(dir.path().join("资料 box/sub dir/a.txt").is_file());
    assert!(dir.path().join("资料 box/b.md").is_file());
    assert!(!dir.path().join("资料 box/link").exists());
    #[cfg(unix)]
    assert_eq!(outcome.skipped.len(), 1);
}

#[test]
fn a_taken_folder_name_gets_a_counter() {
    let (dir, session) = workspace();
    let source = outside();
    let folder = source.path().join("文档 notes");
    std::fs::create_dir(&folder).expect("folder");
    std::fs::write(folder.join("x.md"), "x").expect("file");
    let outcome = import(&session, &[folder], None).expect("import");
    assert_eq!(names(&outcome), ["文档 notes 2"]);
    assert!(dir.path().join("文档 notes 2/x.md").is_file());
}

#[test]
fn a_folder_cannot_be_imported_into_itself() {
    let (dir, session) = workspace();
    let into = session.resolve("文档 notes").expect("dir");
    let error = import(&session, &[dir.path().to_path_buf()], Some(&into)).expect_err("loop");
    assert!(matches!(error, WorkspaceError::InvalidPath { .. }));
}

#[test]
fn the_destination_must_be_an_existing_workspace_directory() {
    let (_dir, session) = workspace();
    let source = outside();
    let file = source.path().join("a.md");
    std::fs::write(&file, "a").expect("source");
    let file_target = session.resolve("文档 notes/报告 🙂.md").expect("file");
    assert!(matches!(
        import(&session, std::slice::from_ref(&file), Some(&file_target)),
        Err(WorkspaceError::NotAFile { .. })
    ));
    let missing = session.resolve("missing").expect("path");
    assert!(import(&session, std::slice::from_ref(&file), Some(&missing)).is_err());
}

#[cfg(unix)]
#[test]
fn symlinks_are_skipped_and_reported() {
    let (_dir, session) = workspace();
    let source = outside();
    let target = source.path().join("t.md");
    std::fs::write(&target, "t").expect("target");
    let link = source.path().join("l.md");
    std::os::unix::fs::symlink(&target, &link).expect("link");
    let outcome = import(&session, std::slice::from_ref(&link), None).expect("import");
    assert!(outcome.created.is_empty());
    assert_eq!(outcome.skipped, [link]);
}

#[cfg(unix)]
#[test]
fn a_fifo_is_skipped_instead_of_blocking_on_open() {
    let (dir, session) = workspace();
    let source = outside();
    let fifo = source.path().join("pipe 管道");
    let status = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .expect("mkfifo runs");
    assert!(status.success());
    let folder = source.path().join("folder");
    std::fs::create_dir(&folder).expect("folder");
    let nested = folder.join("nested-fifo");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&nested)
            .status()
            .expect("mkfifo")
            .success()
    );
    std::fs::write(folder.join("ok.txt"), "ok").expect("file");

    let outcome = import(&session, &[fifo.clone(), folder], None).expect("import");
    assert_eq!(names(&outcome), ["folder"]);
    assert!(outcome.skipped.contains(&fifo));
    assert!(outcome.skipped.contains(&nested));
    assert!(dir.path().join("folder/ok.txt").is_file());
    assert!(!dir.path().join("folder/nested-fifo").exists());
}

#[cfg(unix)]
#[test]
fn a_failed_import_removes_what_it_created() {
    use std::os::unix::fs::PermissionsExt;
    let (dir, session) = workspace();
    let source = outside();
    let folder = source.path().join("half");
    std::fs::create_dir(&folder).expect("folder");
    std::fs::write(folder.join("a.txt"), "a").expect("file");
    let locked = folder.join("z-locked.txt");
    std::fs::write(&locked, "z").expect("file");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    if std::fs::File::open(&locked).is_ok() {
        return; // running as root: permissions do not apply
    }
    let fine = source.path().join("fine.md");
    std::fs::write(&fine, "fine").expect("file");

    let error = import(&session, &[fine, folder], None).expect_err("unreadable file");
    assert!(matches!(error, WorkspaceError::Io { .. }));
    assert!(!dir.path().join("half").exists());
    assert!(!dir.path().join("fine.md").exists());
    assert!(leftovers(dir.path()).is_empty());
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o600)).expect("chmod");
}

#[test]
fn a_file_that_grows_after_measuring_is_copied_only_up_to_its_measured_length() {
    let (dir, session) = workspace();
    let source = outside();
    let file = source.path().join("grow.txt");
    std::fs::write(&file, "12345").expect("file");
    let plan = session
        .plan_import(std::slice::from_ref(&file), None)
        .expect("plan");
    std::fs::write(&file, "1234567890").expect("grow");
    plan.run().expect("run");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("grow.txt")).expect("copy"),
        "12345"
    );
}

#[test]
fn oversized_folders_are_refused_before_any_write() {
    let (dir, session) = workspace();
    let source = outside();
    let folder = source.path().join("big");
    std::fs::create_dir(&folder).expect("folder");
    for index in 0..=MAX_IMPORT_ENTRIES {
        std::fs::write(folder.join(format!("{index}.txt")), "").expect("file");
    }
    assert!(session.plan_import(&[folder], None).is_err());
    assert!(!dir.path().join("big").exists());
}
