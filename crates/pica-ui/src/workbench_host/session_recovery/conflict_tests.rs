#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;

use super::*;
use crate::state::MAIN_WINDOW_KEY;
use crate::test_support::{TestRuntime, TestWorkbench};

fn external_conflict() -> TestRuntime {
    let wb = TestWorkbench::new()
        .with_files(&[("note.md", "initial\n")])
        .open_markdown("note.md");
    let drafts = wb.root().parent().unwrap().join("recovery");
    let (temp, mut state, _) = wb.into_state_and_ids();
    state.windows.get_mut(MAIN_WINDOW_KEY).unwrap().sub.recovery =
        crate::persistence::RecoveryController::open(drafts);
    state.insert_text("local ");
    let mut rt = TestRuntime::boot_app(Some(temp), state, (1200.0, 800.0), false, false);
    fs::write(rt.root().join("note.md"), "external-v2\n").unwrap();
    rt.with_tx(|s, tx| reconcile_open_documents(s, MAIN_WINDOW_KEY, tx));
    assert!(rt.main_win().sub.autosave.is_conflicted(rt.active_doc()));
    rt.click_frame("disk-conflict-compare");
    assert!(
        rt.settle_until(3000, 3, |r| crate::test_support::has_live_key(
            r,
            "comparison-keep-mine"
        ))
    );
    rt
}

#[test]
fn compared_keep_mine_writes_over_only_the_reviewed_disk_version() {
    let mut rt = external_conflict();
    rt.click_frame("comparison-keep-mine");
    assert!(rt.settle_until(3000, 3, |r| {
        !r.state.windows[MAIN_WINDOW_KEY]
            .sub
            .save_flow
            .has_in_flight()
    }));
    assert_eq!(
        fs::read_to_string(rt.root().join("note.md")).unwrap(),
        "local initial\n"
    );
    assert!(!rt.state.document_is_dirty(rt.active_doc()).unwrap());
    assert!(!rt.main_win().sub.autosave.is_conflicted(rt.active_doc()));
}

#[test]
fn compared_keep_mine_and_reload_both_require_a_new_review_if_disk_moves_again() {
    for key in ["comparison-reload-disk", "comparison-keep-mine"] {
        let mut rt = external_conflict();
        let file = rt.root().join("note.md");
        fs::write(&file, "external-v3\n").unwrap();
        rt.click_frame(key);
        assert!(rt.settle_until(3000, 3, |r| {
            !r.state.windows[MAIN_WINDOW_KEY]
                .sub
                .save_flow
                .has_in_flight()
        }));
        assert_eq!(fs::read_to_string(file).unwrap(), "external-v3\n");
        assert_eq!(rt.active_text(), "local initial\n");
        assert!(rt.main_win().sub.autosave.is_conflicted(rt.active_doc()));
        assert!(rt.settle_until(3000, 3, |r| {
            r.state.windows[MAIN_WINDOW_KEY].sub.comparison.is_open()
                && crate::test_support::has_live_key(r, "comparison-keep-mine")
        }));
    }
}

fn crash_draft(original: &str, dirty: bool) -> TestRuntime {
    let mut wb = TestWorkbench::new().with_files(&[("draft.md", original)]);
    let root = wb.root().to_owned();
    let location = root.parent().unwrap().join("recovery");
    {
        let mut ws = pica_workspace::WorkspaceSession::open(&root, Default::default()).unwrap();
        let id = ws.open_document(&ws.resolve("draft.md").unwrap()).unwrap();
        let edit = pica_buffer::Transaction::new(vec![pica_buffer::TextEdit::insert(
            pica_buffer::BufferOffset::ZERO,
            "未保存的草稿 ",
        )]);
        ws.document_mut(id)
            .unwrap()
            .commit(None, &edit, None, pica_buffer::Timestamp::from_millis(1))
            .unwrap();
        let draft = pica_workspace::RecoveryDraft::capture(&ws, id, 42)
            .unwrap()
            .unwrap();
        pica_workspace::RecoveryStore::new(location.clone())
            .save(&draft)
            .unwrap();
    }
    if dirty {
        wb = wb.open_markdown("draft.md");
    }
    let (temp, mut state) = wb.into_state();
    if dirty {
        state.insert_text("本次会话 ");
    }
    state.windows.get_mut(MAIN_WINDOW_KEY).unwrap().sub.recovery =
        crate::persistence::RecoveryController::open(location);
    TestRuntime::boot_app(Some(temp), state, (1200.0, 800.0), false, false)
}

#[test]
fn recovery_conflict_does_not_replace_live_edits_or_a_diverged_disk_version() {
    for dirty in [true, false] {
        let mut rt = crash_draft("base\n", dirty);
        let expected = if dirty {
            "本次会话 base\n"
        } else {
            fs::write(rt.root().join("draft.md"), "edit\n").unwrap();
            "edit\n"
        };
        rt.click_frame("recovery-restore-0");
        assert_eq!(rt.active_text(), expected);
        assert!(
            rt.settle_until(3000, 3, |r| crate::test_support::has_live_key(
                r,
                "comparison-blocked"
            ))
        );
        assert!(rt.has_key("comparison-save-copy"));
        assert!(!rt.has_key("comparison-keep-mine"));
        assert!(
            rt.main_win()
                .sub
                .recovery
                .draft_for(&rt.root(), "draft.md")
                .is_some()
        );
    }
}

#[test]
fn recovery_staged_note_restores_an_undoable_edit_and_keeps_disk_unchanged() {
    let body = "大文档\n\n".repeat(14000);
    let mut rt = crash_draft(&body, false);
    rt.click_frame("recovery-restore-0");
    assert!(rt.settle_until(8000, 3, |r| {
        !r.state.windows[MAIN_WINDOW_KEY]
            .sub
            .staged_open
            .has_pending()
    }));
    assert_eq!(rt.active_text(), format!("未保存的草稿 {body}"));
    assert_eq!(
        fs::read_to_string(rt.root().join("draft.md")).unwrap(),
        body
    );
    assert!(!rt.has_key("crash-recovery-banner"));
    rt.focus_editor();
    rt.press_cmd('z');
    assert_eq!(rt.active_text(), body);
}

#[test]
fn compared_discard_draft_requires_confirmation_and_load_failure_keeps_a_copy_action() {
    let mut rt = crash_draft("base\n", false);
    rt.click_frame("recovery-compare-0");
    assert!(
        rt.settle_until(3000, 3, |r| crate::test_support::has_live_key(
            r,
            "comparison-reload-disk"
        ))
    );
    rt.click_frame("comparison-reload-disk");
    assert!(rt.has_key("recovery-discard-confirm"));
    assert!(
        rt.main_win()
            .sub
            .recovery
            .draft_for(&rt.root(), "draft.md")
            .is_some()
    );
    let mut missing = crash_draft("base\n", false);
    fs::remove_file(missing.root().join("draft.md")).unwrap();
    missing.click_frame("recovery-compare-0");
    assert!(
        missing.settle_until(3000, 3, |r| crate::test_support::has_live_key(
            r,
            "comparison-blocked"
        ))
    );
    assert!(missing.has_key("comparison-save-copy"));
    assert!(!missing.has_key("comparison-reload-disk"));
}

#[test]
fn recovery_keeps_unresolved_draft_across_new_session_writes_and_saves() {
    let mut rt = crash_draft("base\n", true);
    let root = rt.root();
    let dir = root.parent().unwrap().join("recovery");
    let id = rt.active_doc();
    let rel = rt.state.workspace.resolve("draft.md").unwrap();
    rt.with_tx(|s, _| {
        let recovery = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().sub.recovery;
        assert!(recovery.save_backup_now(&s.workspace, id));
    });
    let store = pica_workspace::RecoveryStore::new(dir.clone());
    let latest = crate::persistence::RecoveryController::open(dir);
    let report = store.scan_index().unwrap();
    assert_eq!(report.drafts.len(), 2);
    assert_eq!(latest.drafts_for_workspace(&root).len(), 1);
    assert_eq!(
        latest.draft_for(&root, "draft.md").unwrap().content,
        "本次会话 base\n"
    );
    let recovery = &mut rt.main_win_mut().sub.recovery;
    recovery.discard(&root, &rel);
    assert_eq!(store.scan_index().unwrap().drafts.len(), 1);
    assert_eq!(
        recovery.draft_for(&root, "draft.md").unwrap().content,
        "未保存的草稿 base\n"
    );
    assert!(!recovery.can_clean_media(&root));
    let entry = recovery.draft_ref(&root, "draft.md").unwrap().clone();
    assert!(recovery.discard_startup_draft(&entry));
    recovery.forget_entry(&entry);
    assert!(recovery.can_clean_media(&root));
}

#[test]
fn recovery_discard_does_not_delete_a_newer_draft() {
    let mut rt = crash_draft("base\n", false);
    rt.click_frame("recovery-discard-0");
    let store = pica_workspace::RecoveryStore::new(rt.root().parent().unwrap().join("recovery"));
    let mut newer = store.scan().unwrap().drafts.remove(0);
    newer.content.push_str("新版本");
    store.save(&newer).unwrap();
    rt.click_frame("recovery-discard-confirm");
    assert_eq!(store.scan().unwrap().drafts, [newer]);
    assert!(rt.has_key("crash-recovery-banner"));
}

#[test]
fn reload_keeps_unsaved_edits_if_recovery_cannot_be_written() {
    let mut rt = external_conflict();
    let path = rt.root().parent().unwrap().join("not-a-directory");
    fs::write(&path, b"unrelated").unwrap();
    rt.main_win_mut().sub.recovery = crate::persistence::RecoveryController::open(path.clone());
    rt.click_frame("comparison-reload-disk");
    rt.settle();
    assert_eq!(rt.active_text(), "local initial\n");
    assert!(rt.state.document_is_dirty(rt.active_doc()).unwrap());
    assert!(rt.main_win().sub.autosave.is_conflicted(rt.active_doc()));
    assert_eq!(fs::read_to_string(&path).unwrap(), "unrelated");
    assert!(rt.main_win().sub.comparison.is_open());
}

#[test]
fn reload_preserves_a_separate_backup_after_later_saves() {
    let mut rt = external_conflict();
    let root = rt.root();
    rt.click_frame("comparison-reload-disk");
    rt.settle();
    assert_eq!(rt.active_text(), "external-v2\n");
    let rel = rt.state.workspace.resolve("note.md").unwrap();
    let rec = &mut rt.main_win_mut().sub.recovery;
    rec.discard(&root, &rel);
    assert_eq!(
        rec.draft_for(&root, "note.md").unwrap().content,
        "local initial\n"
    );
    assert!(!rec.can_clean_media(&root));
}

#[test]
fn a_corrupt_draft_keeps_its_slot_when_the_same_note_is_edited() {
    let mut rt = external_conflict();
    let id = rt.active_doc();
    let root = rt.root();
    let dir = root.parent().unwrap().join("recovery");
    let store = pica_workspace::RecoveryStore::new(dir.clone());
    let draft = pica_workspace::RecoveryDraft::capture(&rt.state.workspace, id, 1)
        .unwrap()
        .unwrap();
    let slot = store.save(&draft).unwrap();
    fs::write(&slot, b"recoverable partial data").unwrap();
    let mut rec = crate::persistence::RecoveryController::open(dir);
    assert!(rec.save_backup_now(&rt.state.workspace, id));
    assert_eq!(fs::read(slot).unwrap(), b"recoverable partial data");
    let report = store.scan_index().unwrap();
    assert_eq!(report.drafts.len(), 1);
    assert_eq!(report.warnings.len(), 1);
    assert!(!rec.can_clean_media(&root));
    rt.settle();
}

#[test]
fn background_reload_checks_new_typing_before_replacing_a_document() {
    for type_more in [true, false] {
        let mut rt = external_conflict();
        let root = rt.root();
        let id = rt.active_doc();
        let mut recovery = crate::persistence::RecoveryController::open_deferred(
            root.parent().unwrap().join("recovery"),
        );
        recovery.start_async_scan(std::sync::Arc::new(|| {}));
        rt.main_win_mut().sub.recovery = recovery;
        assert!(rt.settle_until(3000, 3, |r| {
            r.state.windows[MAIN_WINDOW_KEY]
                .sub
                .recovery
                .startup_report()
                .is_some()
        }));
        rt.with_tx(|s, tx| {
            load_disk_for_conflict(s, MAIN_WINDOW_KEY, id, tx);
            let rec = &s.windows[MAIN_WINDOW_KEY].sub.recovery;
            assert!(rec.backing_up(id));
            assert!(!rec.can_clean_media(&root));
            if type_more {
                assert!(s.insert_text("新输入 🌊 "));
            }
        });
        assert!(rt.settle_until(3000, 3, |r| {
            !r.state.windows[MAIN_WINDOW_KEY].sub.recovery.backing_up(id)
        }));
        assert_eq!(
            rt.active_text(),
            if type_more {
                "local 新输入 🌊 initial\n"
            } else {
                "external-v2\n"
            }
        );
        assert_eq!(rt.state.document_is_dirty(id), Some(type_more));
        assert_eq!(
            rt.main_win()
                .sub
                .recovery
                .draft_for(&root, "note.md")
                .unwrap()
                .content,
            "local initial\n"
        );
    }
}
