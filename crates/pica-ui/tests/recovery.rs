//! Desktop crash-draft lifecycle: debounce, restart, restore and saved cleanup.

#![allow(
    clippy::expect_used,
    reason = "integration test failures include context"
)]

use std::time::Duration;

use gpui::{AppContext as _, TestAppContext, VisualTestContext, px, size};
use gpui_kit::test::TestWindowExt as _;
use pica_buffer::{BufferOffset, TextEdit, TextSource, Timestamp, Transaction};
use pica_ui::components::{CANCEL_BUTTON, CONFIRM_BUTTON};
use pica_ui::{DocumentSaveState, WorkbenchView};
use pica_workspace::{DocumentId, RecoveryDraft, RecoveryStore, WorkspaceConfig, WorkspaceSession};

#[gpui::test]
fn crash_draft_restores_dirty_text_and_is_cleared_only_after_save(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().expect("temp dir");
    let workspace = directory.path().join("workspace");
    std::fs::create_dir(&workspace).expect("workspace");
    let file = workspace.join("note.md");
    let mut original = b"\xef\xbb\xbf# Draft\r\n".to_vec();
    original.extend_from_slice("原文🙂\r\n".as_bytes());
    std::fs::write(&file, &original).expect("document");
    let store = RecoveryStore::new(directory.path().join("recovery"));

    cx.update(pica_ui::components::init);
    let (first, cx) = cx.add_window_view(WorkbenchView::new);
    first.update_in(cx, |view, window, cx| {
        view.enable_recovery(store.clone(), cx);
        view.open_folder(&workspace, window, cx).expect("folder");
        view.open_file_named("note.md", window, cx)
            .expect("document");
    });
    let first_model = first
        .read_with(cx, |view, _| view.model().cloned())
        .expect("model");
    let first_document = first
        .read_with(cx, |view, _| view.active_document())
        .expect("active");
    first_model.update(cx, |model, cx| {
        model
            .update_document(first_document, cx, |document| {
                let end = document.text().end();
                document.commit(
                    None,
                    &Transaction::new(vec![TextEdit::insert(end, "未保存🙂\r\n")]),
                    None,
                    Timestamp::from_millis(1),
                )
            })
            .expect("document")
            .expect("commit");
    });
    cx.executor().advance_clock(Duration::from_millis(400));
    cx.run_until_parked();
    first
        .read_with(cx, |view, _| view.flush_recovery(Duration::from_secs(5)))
        .expect("flush first draft");
    let report = store.scan().expect("scan");
    assert_eq!(report.drafts.len(), 1);
    assert!(report.drafts[0].content.ends_with("未保存🙂\r\n"));
    assert_eq!(std::fs::read(&file).expect("disk"), original);

    // Simulate a crash by removing the window without invoking its confirmation.
    cx.update(|window, _| window.remove_window());
    let (second, cx) = cx.add_window_view(WorkbenchView::new);
    second.update_in(cx, |view, window, cx| {
        view.enable_recovery(store.clone(), cx);
        view.open_folder(&workspace, window, cx)
            .expect("restart folder");
    });
    cx.run_until_parked();
    assert_eq!(
        second.read_with(cx, |view, _| view.recovery_drafts().len()),
        1
    );
    let restored = second
        .update_in(cx, |view, window, cx| view.restore_recovery(0, window, cx))
        .expect("restore");
    let second_model = second
        .read_with(cx, |view, _| view.model().cloned())
        .expect("restart model");
    second_model.read_with(cx, |model, _| {
        let document = model.document(restored).expect("restored document");
        assert!(document.is_dirty());
        assert!(document.metadata().has_bom);
        assert!(
            document
                .text()
                .slice(BufferOffset::ZERO..document.text().end())
                .into_owned()
                .ends_with("未保存🙂\r\n")
        );
    });
    assert_eq!(std::fs::read(&file).expect("disk before save"), original);
    assert!(second.read_with(cx, |view, _| view.recovery_drafts().is_empty()));

    second.update_in(cx, |view, window, cx| {
        assert!(view.save(restored, window, cx));
    });
    cx.run_until_parked();
    second
        .read_with(cx, |view, _| view.flush_recovery(Duration::from_secs(5)))
        .expect("flush saved cleanup");
    assert!(store.scan().expect("after save").drafts.is_empty());
    let saved = std::fs::read(&file).expect("saved bytes");
    assert!(saved.starts_with(b"\xef\xbb\xbf# Draft\r\n"));
    assert!(saved.ends_with("未保存🙂\r\n".as_bytes()));
}

/// A workspace with one dirty CJK/emoji-named document whose crash draft is
/// already on disk.
struct Drafted {
    _directory: tempfile::TempDir,
    workspace: std::path::PathBuf,
    other: std::path::PathBuf,
    store: RecoveryStore,
    view: gpui::Entity<WorkbenchView>,
    document: pica_workspace::DocumentId,
}

const NAME: &str = "笔记🙂.md";
const ORIGINAL: &str = "# 原文\r\n";

fn drafted(cx: &mut TestAppContext) -> (Drafted, &mut gpui::VisualTestContext) {
    let directory = tempfile::tempdir().expect("temp dir");
    let workspace = directory.path().join("workspace");
    let other = directory.path().join("other");
    std::fs::create_dir(&workspace).expect("workspace");
    std::fs::create_dir(&other).expect("other");
    std::fs::write(workspace.join(NAME), ORIGINAL).expect("document");
    let store = RecoveryStore::new(directory.path().join("recovery"));
    cx.update(|cx| {
        pica_ui::components::init(cx);
        pica_ui::keymap::install(cx);
        pica_ui::shell::install_quit(cx, |_| {});
        manual_saving_only(cx);
    });
    let (view, cx) = cx.add_window_view(WorkbenchView::new);
    let root = workspace.clone();
    let recovery = store.clone();
    view.update_in(cx, |view, window, cx| {
        view.enable_recovery(recovery, cx);
        view.open_folder(&root, window, cx).expect("folder");
        view.open_file_named(NAME, window, cx).expect("document");
    });
    let model = view
        .read_with(cx, |view, _| view.model().cloned())
        .expect("model");
    let document = view
        .read_with(cx, |view, _| view.active_document())
        .expect("active");
    model.update(cx, |model, cx| {
        model
            .update_document(document, cx, |document| {
                let end = document.text().end();
                document.commit(
                    None,
                    &Transaction::new(vec![TextEdit::insert(end, "放弃🙂\r\n")]),
                    None,
                    Timestamp::from_millis(1),
                )
            })
            .expect("document")
            .expect("commit");
    });
    cx.executor().advance_clock(Duration::from_millis(400));
    cx.run_until_parked();
    view.read_with(cx, |view, _| view.flush_recovery(Duration::from_secs(5)))
        .expect("flush draft");
    assert_eq!(store.scan().expect("scan").drafts.len(), 1);
    (
        Drafted {
            _directory: directory,
            workspace,
            other,
            store,
            view,
            document,
        },
        cx,
    )
}

fn flush(
    fx: &Drafted,
    cx: &mut gpui::VisualTestContext,
) -> Result<(), pica_workspace::RecoveryError> {
    cx.run_until_parked();
    fx.view
        .read_with(cx, |view, _| view.flush_recovery(Duration::from_secs(5)))
}

fn drafts(fx: &Drafted) -> usize {
    fx.store.scan().expect("scan").drafts.len()
}

#[gpui::test]
fn discarding_on_quit_removes_the_crash_draft(cx: &mut TestAppContext) {
    let (fx, cx) = drafted(cx);
    fx.view
        .update_in(cx, |view, window, cx| view.quit(window, cx));
    cx.simulate_prompt_answer("Discard");
    flush(&fx, cx).expect("flush cleanup");
    assert_eq!(drafts(&fx), 0);
    assert_eq!(
        std::fs::read_to_string(fx.workspace.join(NAME)).expect("disk"),
        ORIGINAL
    );
}

#[gpui::test]
fn cancelling_quit_keeps_the_crash_draft_and_the_edit(cx: &mut TestAppContext) {
    let (fx, cx) = drafted(cx);
    fx.view
        .update_in(cx, |view, window, cx| view.quit(window, cx));
    cx.simulate_prompt_answer("Cancel");
    flush(&fx, cx).expect("flush");
    assert_eq!(drafts(&fx), 1);
    let model = fx
        .view
        .read_with(cx, |view, _| view.model().cloned())
        .expect("model");
    assert!(model.read_with(cx, |model, _| {
        model.document(fx.document).is_some_and(|d| d.is_dirty())
    }));
}

#[gpui::test]
fn saving_all_on_quit_clears_the_draft_through_the_save(cx: &mut TestAppContext) {
    let (fx, cx) = drafted(cx);
    fx.view
        .update_in(cx, |view, window, cx| view.quit(window, cx));
    cx.simulate_prompt_answer("Save All");
    flush(&fx, cx).expect("flush");
    assert_eq!(drafts(&fx), 0);
    assert_eq!(
        std::fs::read_to_string(fx.workspace.join(NAME)).expect("disk"),
        format!("{ORIGINAL}放弃🙂\r\n")
    );
}

#[gpui::test]
fn discarding_on_window_close_removes_the_crash_draft(cx: &mut TestAppContext) {
    let (fx, cx) = drafted(cx);
    assert!(!cx.simulate_close(), "the window waits for the answer");
    cx.simulate_prompt_answer("Discard");
    // The discard is queued on the pica-recovery OS thread, which
    // `run_until_parked` does not wait for; flushing does.
    flush(&fx, cx).expect("flush cleanup");
    assert_eq!(drafts(&fx), 0);
}

#[gpui::test]
fn discarding_before_opening_another_folder_removes_the_crash_draft(cx: &mut TestAppContext) {
    let (fx, cx) = drafted(cx);
    fx.view
        .update_in(cx, |view, window, cx| view.choose_folder(window, cx));
    let other = fx.other.clone();
    cx.simulate_path_prompt_response(move |_| Some(vec![other]));
    cx.run_until_parked();
    cx.simulate_prompt_answer("Discard");
    flush(&fx, cx).expect("flush cleanup");
    assert_eq!(drafts(&fx), 0);
    let root = fx
        .view
        .read_with(cx, |view, cx| {
            view.model()
                .map(|m| m.read(cx).session().root().to_path_buf())
        })
        .expect("model");
    assert_eq!(root, std::fs::canonicalize(&fx.other).expect("canonical"));
}

#[cfg(unix)]
#[gpui::test]
fn a_failed_draft_cleanup_is_reported_not_hidden(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt;
    let (fx, cx) = drafted(cx);
    let recovery = fx._directory.path().join("recovery");
    std::fs::set_permissions(&recovery, std::fs::Permissions::from_mode(0o500)).expect("chmod");
    fx.view
        .update_in(cx, |view, window, cx| view.quit(window, cx));
    cx.simulate_prompt_answer("Discard");
    let result = flush(&fx, cx);
    std::fs::set_permissions(&recovery, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    if drafts(&fx) == 0 {
        return; // Running as a user who ignores directory permissions.
    }
    assert!(result.is_err(), "the failed cleanup is reported");
}

/// These tests are about unsaved work, so nothing may save it by itself
/// (autosave has its own tests in `autosave.rs`).
fn manual_saving_only(cx: &mut gpui::App) {
    let manager = pica_ui::SettingsManager::ensure(cx);
    manager.update(cx, |manager, cx| {
        let mut settings = manager.settings().clone();
        settings.files.auto_save = pica_settings::AutoSaveMode::Off;
        manager.save(settings, cx).expect("valid settings");
    });
}

/// A workbench with recovery on `store`, `workspace` open.
fn recovering<'a>(
    cx: &'a mut gpui::TestAppContext,
    store: &RecoveryStore,
    workspace: &std::path::Path,
) -> (gpui::Entity<WorkbenchView>, &'a mut gpui::VisualTestContext) {
    cx.update(|cx| {
        pica_ui::components::init(cx);
        manual_saving_only(cx);
    });
    let slot: std::rc::Rc<std::cell::RefCell<Option<gpui::Entity<WorkbenchView>>>> =
        std::rc::Rc::default();
    let out = std::rc::Rc::clone(&slot);
    let (_, visual) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| WorkbenchView::new(window, cx));
        *out.borrow_mut() = Some(view.clone());
        pica_ui::components::window_root(view, window, cx)
    });
    let view = slot.borrow_mut().take().expect("workbench built");
    let (store, root) = (store.clone(), workspace.to_path_buf());
    view.update_in(visual, |view, window, cx| {
        view.enable_recovery(store, cx);
        view.open_folder(&root, window, cx).expect("folder");
    });
    visual.run_until_parked();
    (view, visual)
}

#[gpui::test]
fn unreadable_recovery_drafts_remain_persistent_structured_warnings(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().expect("temp dir");
    let workspace = directory.path().join("workspace");
    std::fs::create_dir(&workspace).expect("workspace");
    let recovery = directory.path().join("recovery");
    std::fs::create_dir(&recovery).expect("recovery");
    std::fs::write(recovery.join("corrupt.json"), b"{ not valid JSON").expect("corrupt draft");
    let store = RecoveryStore::new(recovery);
    let (view, cx) = recovering(cx, &store, &workspace);
    cx.run_until_parked();
    let status = view
        .read_with(cx, |view, _| view.status().cloned())
        .expect("status");
    let generation = status.read_with(cx, |status, _| {
        let notice = status
            .notices()
            .iter()
            .find(|notice| notice.kind() == pica_ui::NoticeKind::Recovery)
            .expect("recovery warning");
        assert_eq!(notice.severity(), pica_ui::NoticeSeverity::Warning);
        assert!(notice.document().is_none());
        assert!(
            notice.summary().contains("1 crash draft"),
            "{}",
            notice.summary()
        );
        notice.generation()
    });

    view.update(cx, |view, cx| {
        view.report("unrelated later information", cx)
    });
    assert_eq!(status.read_with(cx, |status, _| status.notices().len()), 2);
    assert_eq!(
        status.read_with(cx, |status, _| {
            status
                .notices()
                .iter()
                .find(|notice| notice.kind() == pica_ui::NoticeKind::Recovery)
                .map(|notice| notice.generation())
        }),
        Some(generation),
        "an unrelated general notice cannot replace the recovery warning"
    );
}

/// Opens `name`, appends `text` and waits for its crash draft.
fn edit_and_draft(
    view: &gpui::Entity<WorkbenchView>,
    cx: &mut gpui::VisualTestContext,
    name: &str,
    text: &str,
) -> pica_workspace::DocumentId {
    view.update_in(cx, |view, window, cx| {
        view.open_file_named(name, window, cx).expect("document");
    });
    let model = view
        .read_with(cx, |view, _| view.model().cloned())
        .expect("model");
    let document = view
        .read_with(cx, |view, _| view.active_document())
        .expect("active");
    model.update(cx, |model, cx| {
        model
            .update_document(document, cx, |document| {
                let end = document.text().end();
                document.commit(
                    None,
                    &Transaction::new(vec![TextEdit::insert(end, text)]),
                    None,
                    Timestamp::from_millis(1),
                )
            })
            .expect("document")
            .expect("commit");
    });
    cx.executor().advance_clock(Duration::from_millis(400));
    cx.run_until_parked();
    view.read_with(cx, |view, _| view.flush_recovery(Duration::from_secs(5)))
        .expect("flush draft");
    document
}

fn stored_paths(store: &RecoveryStore) -> Vec<String> {
    let mut paths: Vec<String> = store
        .scan()
        .expect("scan")
        .drafts
        .iter()
        .map(|draft| draft.path.to_string())
        .collect();
    paths.sort();
    paths
}

#[gpui::test]
fn renaming_moves_the_crash_draft_without_waiting_for_the_debounce(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().expect("temp dir");
    let workspace = directory.path().join("workspace");
    std::fs::create_dir(&workspace).expect("workspace");
    let original = b"\xef\xbb\xbf# \xe6\x97\xa7\r\n".to_vec();
    std::fs::write(workspace.join("旧🙂.md"), &original).expect("document");
    let store = RecoveryStore::new(directory.path().join("recovery"));
    let (view, cx) = recovering(cx, &store, &workspace);
    edit_and_draft(&view, cx, "旧🙂.md", "未保存🚀\r\n");
    assert_eq!(stored_paths(&store), ["旧🙂.md"]);

    let files = view
        .read_with(cx, |view, _| view.files().cloned())
        .expect("files");
    let from = view
        .read_with(cx, |view, cx| {
            view.model()
                .map(|m| m.read(cx).session().resolve("旧🙂.md"))
        })
        .expect("model")
        .expect("path");
    files.update_in(cx, |files, window, cx| files.start_rename(from, window, cx));
    let field = files.read_with(cx, |files, _| {
        files.name_field().expect("rename dialog").clone()
    });
    cx.update(|window, cx| {
        field.update(cx, |field, cx| {
            field.set_text("新🚀.md".to_owned(), window, cx)
        });
    });
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    // No debounce: a crash right now must already find the draft under the
    // new name and nothing under the old one.
    view.read_with(cx, |view, _| view.flush_recovery(Duration::from_secs(5)))
        .expect("flush migration");
    assert_eq!(stored_paths(&store), ["新🚀.md"]);

    cx.update(|window, _| window.remove_window());
    let (next, cx) = recovering(cx, &store, &workspace);
    assert_eq!(
        next.read_with(cx, |view, _| view.recovery_drafts().len()),
        1
    );
    let restored = next
        .update_in(cx, |view, window, cx| view.restore_recovery(0, window, cx))
        .expect("restore");
    let model = next
        .read_with(cx, |view, _| view.model().cloned())
        .expect("model");
    model.read_with(cx, |model, _| {
        let document = model.document(restored).expect("restored");
        assert!(document.metadata().has_bom);
        assert!(
            document
                .text()
                .slice(BufferOffset::ZERO..document.text().end())
                .into_owned()
                .ends_with("未保存🚀\r\n")
        );
    });

    // A later file with the old name and the old bytes is not offered the
    // edits that moved away with the rename.
    std::fs::write(workspace.join("旧🙂.md"), &original).expect("recreate");
    cx.update(|window, _| window.remove_window());
    let (third, cx) = recovering(cx, &store, &workspace);
    assert!(
        third
            .read_with(cx, |view, _| view.recovery_drafts().to_vec())
            .iter()
            .all(|draft| draft.path.as_str() != "旧🙂.md")
    );
}

#[gpui::test]
fn save_as_removes_the_drafts_of_both_the_source_and_the_target(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().expect("temp dir");
    let workspace = directory.path().join("workspace");
    std::fs::create_dir(&workspace).expect("workspace");
    let same = "# 同一 🙂\r\n";
    std::fs::write(workspace.join("a.md"), same).expect("a");
    std::fs::write(workspace.join("目标.md"), same).expect("target");
    let store = RecoveryStore::new(directory.path().join("recovery"));

    // An earlier process crashed with edits to the target.
    let (earlier, cx) = recovering(cx, &store, &workspace);
    edit_and_draft(&earlier, cx, "目标.md", "旧编辑\r\n");
    assert_eq!(stored_paths(&store), ["目标.md"]);

    cx.update(|window, _| window.remove_window());
    let (view, cx) = recovering(cx, &store, &workspace);
    assert_eq!(
        view.read_with(cx, |view, _| view.recovery_drafts().len()),
        1
    );
    let doc = edit_and_draft(&view, cx, "a.md", "新编辑🚀\r\n");
    assert_eq!(stored_paths(&store), ["a.md", "目标.md"]);

    let destination = view
        .read_with(cx, |view, cx| {
            view.model()
                .map(|m| m.read(cx).session().root().join("目标.md"))
        })
        .expect("model");
    view.update(cx, |view, cx| view.save_as_path(doc, &destination, cx))
        .expect("Save As");
    view.read_with(cx, |view, _| view.flush_recovery(Duration::from_secs(5)))
        .expect("flush cleanup");
    assert!(
        stored_paths(&store).is_empty(),
        "{:?}",
        stored_paths(&store)
    );
    assert!(view.read_with(cx, |view, _| view.recovery_drafts().is_empty()));
    assert_eq!(
        std::fs::read_to_string(workspace.join("a.md")).expect("a"),
        same
    );
    assert_eq!(
        std::fs::read_to_string(&destination).expect("target"),
        format!("{same}新编辑🚀\r\n")
    );

    // Edits after the Save As draft the new path only.
    let model = view
        .read_with(cx, |view, _| view.model().cloned())
        .expect("model");
    model.update(cx, |model, cx| {
        model
            .update_document(doc, cx, |document| {
                document.commit(
                    None,
                    &Transaction::new(vec![TextEdit::insert(BufferOffset::ZERO, "再")]),
                    None,
                    Timestamp::from_millis(2),
                )
            })
            .expect("document")
            .expect("commit");
    });
    cx.executor().advance_clock(Duration::from_millis(400));
    cx.run_until_parked();
    view.read_with(cx, |view, _| view.flush_recovery(Duration::from_secs(5)))
        .expect("flush");
    assert_eq!(stored_paths(&store), ["目标.md"]);
}

fn document_text(
    view: &gpui::Entity<WorkbenchView>,
    cx: &mut VisualTestContext,
    document: DocumentId,
) -> String {
    view.read_with(cx, |view, _| view.model().cloned())
        .expect("model")
        .read_with(cx, |model, _| {
            let document = model.document(document).expect("document");
            document
                .text()
                .slice(BufferOffset::ZERO..document.text().end())
                .into_owned()
        })
}

struct Conflict {
    _directory: tempfile::TempDir,
    workspace: std::path::PathBuf,
    store: RecoveryStore,
    view: gpui::Entity<WorkbenchView>,
    document: DocumentId,
    local: String,
}

fn conflicting<'a>(
    cx: &'a mut gpui::TestAppContext,
    original: &[u8],
) -> (Conflict, &'a mut VisualTestContext) {
    let directory = tempfile::tempdir().expect("temp dir");
    let workspace = directory.path().join("workspace");
    std::fs::create_dir(&workspace).expect("workspace");
    std::fs::write(workspace.join(NAME), original).expect("document");
    let store = RecoveryStore::new(directory.path().join("recovery"));
    seed_drafts(&workspace, &store, &[(NAME, "旧崩溃草稿🚀\r\n")]);
    let (view, cx) = recovering(cx, &store, &workspace);
    let document = edit_and_draft(&view, cx, NAME, "本地未保存🙂\r\n");
    let local = document_text(&view, cx, document);
    (
        Conflict {
            _directory: directory,
            workspace,
            store,
            view,
            document,
            local,
        },
        cx,
    )
}

fn external_conflict(fx: &Conflict, cx: &mut VisualTestContext, contents: &str) {
    std::fs::write(fx.workspace.join(NAME), contents).expect("external edit");
    fx.view.update_in(cx, |view, window, cx| {
        view.refresh_from_disk(window, cx);
    });
    assert!(
        fx.view
            .read_with(cx, |view, _| view.has_disk_conflict(fx.document))
    );
}

fn load_disk_button(document: DocumentId) -> gpui::SharedString {
    format!("load-disk-{document:?}").into()
}

fn dialog_open(cx: &mut VisualTestContext) -> bool {
    cx.update(pica_ui::components::has_dialog)
}

fn seed_drafts(workspace: &std::path::Path, store: &RecoveryStore, entries: &[(&str, &str)]) {
    let mut session = WorkspaceSession::open(workspace, WorkspaceConfig::default()).expect("open");
    for (index, (name, edit)) in entries.iter().enumerate() {
        let path = session.resolve(name).expect("resolve");
        let document = session.open_document(&path).expect("open document");
        let session_document = session.document_mut(document).expect("document");
        let end = session_document.text().end();
        session_document
            .commit(
                None,
                &Transaction::new(vec![TextEdit::insert(end, *edit)]),
                None,
                Timestamp::from_millis(index as u64 + 1),
            )
            .expect("edit");
        let draft = RecoveryDraft::capture(&session, document, index as u64 + 1)
            .expect("capture")
            .expect("dirty");
        store.save(&draft).expect("save draft");
    }
}

struct Offered {
    _directory: tempfile::TempDir,
    store: RecoveryStore,
    view: gpui::Entity<WorkbenchView>,
}

fn offered<'a>(
    cx: &'a mut gpui::TestAppContext,
    name: &str,
    original: &str,
    edit: &str,
) -> (Offered, &'a mut VisualTestContext) {
    let directory = tempfile::tempdir().expect("temp dir");
    let workspace = directory.path().join("workspace");
    std::fs::create_dir(&workspace).expect("workspace");
    let file = workspace.join(name);
    std::fs::create_dir_all(file.parent().expect("parent")).expect("parent directories");
    std::fs::write(file, original).expect("document");
    let store = RecoveryStore::new(directory.path().join("recovery"));
    seed_drafts(&workspace, &store, &[(name, edit)]);
    let (view, cx) = recovering(cx, &store, &workspace);
    assert_eq!(
        view.read_with(cx, |view, _| view.recovery_drafts().len()),
        1
    );
    (
        Offered {
            _directory: directory,
            store,
            view,
        },
        cx,
    )
}

#[gpui::test]
fn load_disk_cancel_preserves_buffer_undo_panes_and_the_stored_draft(cx: &mut TestAppContext) {
    let (fx, cx) = conflicting(cx, "\u{feff}# 原文\r\n".as_bytes());
    fx.view.update_in(cx, |view, window, cx| {
        view.split_right(window, cx);
    });
    let editors = (
        fx.view
            .read_with(cx, |view, _| view.editor_in_pane(0, fx.document).cloned())
            .expect("left editor"),
        fx.view
            .read_with(cx, |view, _| view.editor_in_pane(1, fx.document).cloned())
            .expect("right editor"),
    );
    external_conflict(&fx, cx, "外部磁盘🙂\r\n");
    let model = fx
        .view
        .read_with(cx, |view, _| view.model().cloned())
        .expect("model");
    let before = model.read_with(cx, |model, _| {
        let document = model.document(fx.document).expect("document");
        (
            document.revision(),
            document.saved_revision(),
            document.can_undo(),
            document.can_redo(),
        )
    });
    let drafts_before = fx.store.scan().expect("drafts").drafts;
    let offered_before = fx
        .view
        .read_with(cx, |view, _| view.recovery_drafts().to_vec());

    cx.update(|window, cx| window.click(load_disk_button(fx.document), cx));
    cx.run_until_parked();
    cx.update(|window, cx| window.click("compare-use", cx));
    assert!(dialog_open(cx));
    assert_eq!(
        cx.update(|window, _| window.find(CANCEL_BUTTON).focused()),
        Some(true)
    );
    cx.update(|window, cx| window.click(CANCEL_BUTTON, cx));
    cx.run_until_parked();
    cx.update(|window, cx| window.click("compare-close", cx));
    assert!(!dialog_open(cx));

    assert_eq!(document_text(&fx.view, cx, fx.document), fx.local);
    assert_eq!(
        model.read_with(cx, |model, _| {
            let document = model.document(fx.document).expect("document");
            (
                document.revision(),
                document.saved_revision(),
                document.can_undo(),
                document.can_redo(),
            )
        }),
        before
    );
    assert!(model.read_with(cx, |model, _| {
        model.document(fx.document).is_some_and(|d| d.is_dirty())
    }));
    assert_eq!(
        fx.view.read_with(cx, |view, _| {
            (
                view.editor_in_pane(0, fx.document).cloned(),
                view.editor_in_pane(1, fx.document).cloned(),
            )
        }),
        (Some(editors.0), Some(editors.1))
    );
    assert_eq!(fx.store.scan().expect("drafts").drafts, drafts_before);
    assert_eq!(
        fx.view
            .read_with(cx, |view, _| view.recovery_drafts().to_vec()),
        offered_before
    );
    assert_eq!(
        std::fs::read_to_string(fx.workspace.join(NAME)).expect("disk"),
        "外部磁盘🙂\r\n"
    );
}

#[gpui::test]
fn load_disk_rejects_a_same_length_external_change_during_confirmation(cx: &mut TestAppContext) {
    let (fx, cx) = conflicting(cx, ORIGINAL.as_bytes());
    let approved = "外部🙂\r\n";
    let changed = "外部🙃\r\n";
    assert_eq!(approved.len(), changed.len());
    external_conflict(&fx, cx, approved);
    let model = fx
        .view
        .read_with(cx, |view, _| view.model().cloned())
        .expect("model");
    let before = model.read_with(cx, |model, _| {
        let document = model.document(fx.document).expect("document");
        (document.revision(), document.saved_revision())
    });
    let drafts_before = fx.store.scan().expect("drafts").drafts;
    let offered_before = fx
        .view
        .read_with(cx, |view, _| view.recovery_drafts().to_vec());

    cx.update(|window, cx| window.click(load_disk_button(fx.document), cx));
    cx.run_until_parked();
    cx.update(|window, cx| window.click("compare-use", cx));
    assert!(dialog_open(cx));
    std::fs::write(fx.workspace.join(NAME), changed).expect("second external edit");
    cx.update(|window, cx| window.click(CONFIRM_BUTTON, cx));

    assert!(!dialog_open(cx));
    assert_eq!(document_text(&fx.view, cx, fx.document), fx.local);
    assert_eq!(
        model.read_with(cx, |model, _| {
            let document = model.document(fx.document).expect("document");
            (document.revision(), document.saved_revision())
        }),
        before
    );
    assert!(
        fx.view
            .read_with(cx, |view, _| view.has_disk_conflict(fx.document))
    );
    assert_eq!(fx.store.scan().expect("drafts").drafts, drafts_before);
    assert_eq!(
        fx.view
            .read_with(cx, |view, _| view.recovery_drafts().to_vec()),
        offered_before
    );
    assert_eq!(
        std::fs::read_to_string(fx.workspace.join(NAME)).expect("disk"),
        changed
    );
}

#[gpui::test]
fn confirmed_load_disk_preserves_a_rebased_restorable_local_copy(cx: &mut TestAppContext) {
    let (fx, cx) = conflicting(cx, "\u{feff}# 原文\r\n".as_bytes());
    fx.view.update_in(cx, |view, window, cx| {
        view.split_right(window, cx);
    });
    let external = "外部磁盘🙂\r\n新基础\r\n";
    external_conflict(&fx, cx, external);
    assert!(fx.view.read_with(cx, |view, _| {
        view.recovery_drafts().len() == 1 && view.recovery_drafts()[0].content != fx.local
    }));

    cx.update(|window, cx| window.click(load_disk_button(fx.document), cx));
    cx.run_until_parked();
    cx.update(|window, cx| window.click("compare-use", cx));
    cx.update(|window, cx| window.click(CONFIRM_BUTTON, cx));
    cx.run_until_parked();
    fx.view
        .read_with(cx, |view, _| view.flush_recovery(Duration::from_secs(5)))
        .expect("flush preserved draft");

    assert_eq!(document_text(&fx.view, cx, fx.document), external);
    assert!(!dialog_open(cx));
    assert!(
        !fx.view
            .read_with(cx, |view, _| view.has_disk_conflict(fx.document))
    );
    let model = fx
        .view
        .read_with(cx, |view, _| view.model().cloned())
        .expect("model");
    assert!(model.read_with(cx, |model, _| {
        model.document(fx.document).is_some_and(|document| {
            !document.is_dirty() && !document.metadata().has_bom && document.can_undo()
        })
    }));
    assert!(fx.view.read_with(cx, |view, _| {
        view.editor_in_pane(0, fx.document).is_some()
            && view.editor_in_pane(1, fx.document).is_some()
    }));
    assert_eq!(fx.view.read_with(cx, |view, _| view.pane_count()), 2);
    assert_eq!(
        fx.view
            .read_with(cx, |view, _| view.recovery_drafts().len()),
        1
    );
    let offered = fx
        .view
        .read_with(cx, |view, _| view.recovery_drafts()[0].clone());
    assert_eq!(offered.content, fx.local);
    assert!(offered.base.same_content(external.as_bytes()));
    assert!(!offered.has_bom, "the copy follows the new disk BOM");
    let stored = fx.store.scan().expect("stored").drafts;
    assert_eq!(stored.len(), 1, "the identity is upserted, not duplicated");
    assert_eq!(stored[0], offered);
    assert_eq!(
        std::fs::read_to_string(fx.workspace.join(NAME)).expect("disk"),
        external
    );

    cx.update(|window, cx| window.click(("compare-recovery", 0usize), cx));
    cx.run_until_parked();
    cx.update(|window, cx| window.click("compare-use", cx));
    assert_eq!(document_text(&fx.view, cx, fx.document), fx.local);
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_document()),
        Some(fx.document)
    );
    assert_eq!(fx.view.read_with(cx, |view, _| view.pane_count()), 2);
    assert!(model.read_with(cx, |model, _| {
        model
            .document(fx.document)
            .is_some_and(|document| document.is_dirty() && document.can_undo())
    }));
    model.update(cx, |model, cx| {
        model
            .update_document(fx.document, cx, |document| {
                document.undo(None).expect("undo restore");
            })
            .expect("document");
    });
    assert_eq!(document_text(&fx.view, cx, fx.document), external);
    assert_eq!(
        fx.store.scan().expect("retained until save").drafts.len(),
        1
    );
    assert_eq!(
        std::fs::read_to_string(fx.workspace.join(NAME)).expect("disk after restore"),
        external
    );
}

#[gpui::test]
fn recovery_discard_requires_confirmation_and_cancel_keeps_the_entry(cx: &mut TestAppContext) {
    let name = "目录/很长的恢复草稿路径-中文🙂🚀.md";
    let (fx, cx) = offered(cx, name, "# 基础\r\n", "第一行🙂\r\n第二行🚀\r\n第三行");
    cx.simulate_resize(size(px(520.0), px(700.0)));
    cx.update(|window, cx| window.render_frame(cx));
    assert_eq!(
        cx.update(|window, _| window
            .find(("recovery-path", 0usize))
            .label()
            .map(str::to_owned)),
        Some(name.to_owned()),
        "the full long path remains accessible despite visual truncation"
    );
    let bounds = cx.update(|window, _| window.find("recovery-drafts").bounds());
    assert!(bounds.origin.x >= px(0.0));
    assert!(bounds.origin.x + bounds.size.width <= px(520.0));

    cx.update(|window, cx| window.click(("compare-recovery", 0usize), cx));
    cx.run_until_parked();
    cx.update(|window, cx| window.click("compare-discard", cx));
    assert!(dialog_open(cx));
    assert_eq!(
        cx.update(|window, _| window.find(CANCEL_BUTTON).focused()),
        Some(true)
    );
    cx.update(|window, cx| window.click(CANCEL_BUTTON, cx));
    assert_eq!(
        fx.view
            .read_with(cx, |view, _| view.recovery_drafts().len()),
        1
    );
    assert_eq!(fx.store.scan().expect("scan").drafts.len(), 1);

    // Cancelling the destructive decision returns to this draft’s comparison.
    cx.run_until_parked();
    cx.update(|window, cx| window.click("compare-discard", cx));
    cx.update(|window, cx| window.click(CONFIRM_BUTTON, cx));
    assert!(
        fx.view
            .read_with(cx, |view, _| view.recovery_drafts().is_empty())
    );
    assert!(fx.store.scan().expect("scan").drafts.is_empty());
}

#[gpui::test]
fn failed_confirmed_recovery_discard_keeps_the_offered_entry(cx: &mut TestAppContext) {
    let (fx, cx) = offered(cx, "笔记.md", "base\r\n", "未保存🙂\r\n");
    let recovery = fx._directory.path().join("recovery");
    let draft_file = std::fs::read_dir(&recovery)
        .expect("recovery directory")
        .map(|entry| entry.expect("recovery entry").path())
        .find(|path| path.extension().and_then(|ext| ext.to_str()) == Some("json"))
        .expect("stored draft");
    let backup = recovery.join("original-draft.backup");
    std::fs::rename(&draft_file, &backup).expect("preserve original bytes");
    std::fs::create_dir(&draft_file).expect("replace draft path with a directory");
    std::fs::write(draft_file.join("child"), "not a draft").expect("directory contents");

    cx.update(|window, cx| window.click(("compare-recovery", 0usize), cx));
    cx.run_until_parked();
    cx.update(|window, cx| window.click("compare-discard", cx));
    cx.update(|window, cx| window.click(CONFIRM_BUTTON, cx));

    assert!(draft_file.is_dir(), "remove_file cannot remove a directory");
    assert!(backup.exists(), "the original draft bytes are untouched");
    assert_eq!(
        fx.view
            .read_with(cx, |view, _| view.recovery_drafts().len()),
        1,
        "a failed deletion keeps the offered entry"
    );
}

#[gpui::test]
fn every_bounded_recovery_draft_is_keyboard_reachable(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().expect("temp dir");
    let workspace = directory.path().join("workspace");
    std::fs::create_dir(&workspace).expect("workspace");
    let entries: Vec<(String, String)> = (0..10)
        .map(|index| {
            (
                format!("恢复-{index:02}-中文🙂.md"),
                format!("未保存-{index}🙂\r\n第二行\r\n第三行"),
            )
        })
        .collect();
    for (name, _) in &entries {
        std::fs::write(workspace.join(name), format!("# 基础\r\n{name}\r\n")).expect("document");
    }
    let borrowed: Vec<(&str, &str)> = entries
        .iter()
        .map(|(name, edit)| (name.as_str(), edit.as_str()))
        .collect();
    let store = RecoveryStore::new(directory.path().join("recovery"));
    seed_drafts(&workspace, &store, &borrowed);
    let (view, cx) = recovering(cx, &store, &workspace);
    assert_eq!(
        view.read_with(cx, |view, _| view.recovery_drafts().len()),
        10
    );
    cx.simulate_resize(size(px(640.0), px(700.0)));
    cx.update(|window, cx| window.render_frame(cx));
    assert_eq!(
        cx.update(|window, _| window.find(("compare-recovery", 9usize)).role()),
        Some(gpui::Role::Button),
        "the tenth Restore exists beyond the old eight-row cutoff"
    );

    let target = ("compare-recovery", 9usize);
    let mut reached = false;
    for _ in 0..256 {
        reached = cx.update(|window, cx| {
            if window.find(target).focused() == Some(true) {
                true
            } else {
                window.press("tab", cx);
                false
            }
        });
        if reached {
            break;
        }
    }
    assert!(
        reached,
        "Tab can focus the tenth draft's shared Restore button"
    );
    cx.update(|window, cx| window.press("enter", cx));
    cx.run_until_parked();
    cx.update(|window, cx| window.click("compare-use", cx));
    assert_eq!(
        view.read_with(cx, |view, _| view.recovery_drafts().len()),
        9
    );
    let active_name = view.read_with(cx, |view, cx| {
        view.model().and_then(|model| {
            let model = model.read(cx);
            let active = view.active_document()?;
            model
                .session()
                .document_path(active)
                .map(|path| path.as_str().to_owned())
        })
    });
    assert_eq!(active_name.as_deref(), Some(entries[9].0.as_str()));
    assert!(view.read_with(cx, |view, cx| {
        view.model().is_some_and(|model| {
            model
                .read(cx)
                .document(view.active_document().expect("active"))
                .is_some_and(|document| document.is_dirty())
        })
    }));
}

#[gpui::test]
fn another_buffer_edit_after_preview_requires_a_new_comparison(cx: &mut TestAppContext) {
    let (fx, cx) = conflicting(cx, b"original");
    external_conflict(&fx, cx, "on disk");
    cx.update(|w, cx| w.click(load_disk_button(fx.document), cx));
    cx.run_until_parked();
    cx.update(|w, cx| w.click("compare-use", cx));
    let editor = fx.view.read_with(cx, |v, _| {
        v.editor(fx.document).expect("edited file").clone()
    });
    editor.update(cx, |v, cx| v.insert_text("后来", cx));
    cx.update(|w, cx| w.click(CONFIRM_BUTTON, cx));
    cx.run_until_parked();
    assert!(document_text(&fx.view, cx, fx.document).contains("后来"));
    cx.update(|w, cx| w.click("compare-close", cx));
    assert_eq!(
        std::fs::read_to_string(fx.workspace.join(NAME)).expect("disk"),
        "on disk"
    );
}

#[gpui::test]
fn saving_a_comparison_copy_preserves_bom_original_path_and_dirty_buffer(cx: &mut TestAppContext) {
    let (fx, cx) = conflicting(cx, "\u{feff}# 原稿\r\n".as_bytes());
    let other_name = "另一篇.md";
    let other_disk = "# 另一篇\n";
    std::fs::write(fx.workspace.join(other_name), other_disk).expect("second note");
    let other = edit_and_draft(&fx.view, cx, other_name, "另一个未保存版本\n");
    let other_buffer = document_text(&fx.view, cx, other);
    fx.view.update_in(cx, |view, window, cx| {
        view.open_file_named(NAME, window, cx)
            .expect("original note");
    });
    external_conflict(&fx, cx, "磁盘新版");
    assert!(
        !fx.view
            .update_in(cx, |view, window, cx| view.save(fx.document, window, cx))
    );
    let compare = ("document-save-action", 0usize);
    cx.update(|w, cx| {
        w.render_frame(cx);
        w.click(compare, cx);
    });
    cx.run_until_parked();
    assert!(dialog_open(cx));
    cx.update(|w, cx| w.click("compare-close", cx));
    assert!(!dialog_open(cx));
    assert!(
        fx.view
            .read_with(cx, |view, _| view.has_disk_conflict(fx.document))
    );
    assert_eq!(document_text(&fx.view, cx, fx.document), fx.local);

    cx.update(|w, cx| {
        w.render_frame(cx);
        w.click(format!("keep-editing-{:?}", fx.document), cx);
    });
    fx.view.read_with(cx, |view, cx| {
        assert!(!view.has_disk_conflict(fx.document));
        assert_eq!(
            view.document_save_state(fx.document, cx),
            Some(DocumentSaveState::Conflict)
        );
    });
    cx.update(|w, cx| {
        w.render_frame(cx);
        w.click(compare, cx);
    });
    cx.run_until_parked();
    let copy = fx.workspace.join("copy.md");
    cx.update(|w, cx| w.click("compare-save-as", cx));
    cx.simulate_new_path_selection(|_| Some(copy.clone()));
    cx.run_until_parked();
    assert_eq!(
        std::fs::read(&copy).expect("snapshot copy"),
        format!("\u{feff}{}", fx.local).as_bytes()
    );
    assert_eq!(
        std::fs::read_to_string(fx.workspace.join(NAME)).expect("original"),
        "磁盘新版"
    );
    assert_eq!(
        std::fs::read_to_string(fx.workspace.join(other_name)).expect("second note"),
        other_disk
    );
    assert_eq!(document_text(&fx.view, cx, other), other_buffer);
    fx.view.read_with(cx, |v, cx| {
        let model = v.model().expect("workspace").read(cx);
        assert_eq!(
            model
                .session()
                .document_path(fx.document)
                .expect("original identity")
                .as_str(),
            NAME
        );
        assert!(model.document(fx.document).expect("document").is_dirty());
        assert!(model.document(other).expect("second document").is_dirty());
        assert_eq!(
            v.document_save_state(fx.document, cx),
            Some(DocumentSaveState::Conflict)
        );
    });
}
