//! Desktop crash-draft lifecycle: debounce, restart, restore and saved cleanup.

#![allow(
    clippy::expect_used,
    reason = "integration test failures include context"
)]

use std::time::Duration;

use gpui::{AppContext as _, TestAppContext};
use pica_buffer::{BufferOffset, TextEdit, TextSource, Timestamp, Transaction};
use pica_ui::WorkbenchView;
use pica_workspace::RecoveryStore;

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

    // A second workbench models the next process. The old dirty session never
    // saves or otherwise participates in restoration.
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
