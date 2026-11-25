//! Desktop crash-draft lifecycle: debounce, restart, restore and saved cleanup.

#![allow(
    clippy::expect_used,
    reason = "integration test failures include context"
)]

use std::time::Duration;

use gpui::TestAppContext;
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
