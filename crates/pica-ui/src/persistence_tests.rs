use super::*;
use crate::state::WorkbenchRead as _;
use pica_workspace::{RecoveryDraft, RecoveryStore};

#[test]
fn autosave_respects_conflicts_and_ime_composition() {
    let mut auto = AutosaveController::default();
    let files = FilesSettings {
        auto_save: AutoSaveMode::AfterDelay,
        auto_save_delay_ms: 1_000,
        ..FilesSettings::default()
    };
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(dir.path().join("a.md"), "hi").expect("write");
    let mut ws = WorkspaceSession::open(dir.path(), Default::default()).expect("open");
    let rel = ws.resolve("a.md").expect("rel");
    let doc = ws.open_document(&rel).expect("doc");

    let t0 = Instant::now();
    auto.note_edit(doc, &files, t0);
    assert!(
        auto.take_due(&files, t0 + Duration::from_millis(500), None)
            .is_empty()
    );
    assert!(
        auto.take_due(&files, t0 + Duration::from_secs(2), Some(doc))
            .is_empty()
    );
    auto.mark_conflict(doc);
    assert!(
        auto.take_due(&files, t0 + Duration::from_secs(2), None)
            .is_empty()
    );
    auto.clear_conflict(doc);
    auto.note_edit(doc, &files, t0);
    assert_eq!(
        auto.take_due(&files, t0 + Duration::from_secs(2), None),
        vec![doc]
    );
}

#[test]
fn immediate_shutdown_wins_over_older_queued_session_state() {
    let dir = tempfile::tempdir().expect("dir");
    let root = dir.path().join("ws");
    std::fs::create_dir(&root).expect("mkdir");
    let (mut ctrl, _) = SessionPersistence::load_for_workspace(dir.path(), &root, false);
    ctrl.async_io = true;
    for _ in 0..40 {
        ctrl.save_session_async(build_session_state(Vec::new(), 0, false));
    }
    ctrl.record_recent(root.clone(), RecentKind::Folder);
    ctrl.set_notebook_window_size((680., 500.));
    ctrl.save_session_now(&build_session_state(Vec::new(), 0, true))
        .expect("shutdown");
    drop(ctrl);
    let (reloaded, session) = SessionPersistence::load_for_workspace(dir.path(), &root, false);
    assert!(session.show_gitignored);
    assert_eq!(reloaded.recents()[0].path, root);
    assert_eq!(reloaded.notebook_window_size, Some((680., 500.)));
}

#[test]
fn auxiliary_window_suspends_session_writes() {
    let dir = tempfile::tempdir().expect("dir");
    let root = dir.path().join("ws");
    std::fs::create_dir(&root).expect("mkdir");
    let (mut ctrl, _) = SessionPersistence::load_for_workspace(dir.path(), &root, true);
    let session = build_session_state(Vec::new(), 0, true);
    ctrl.save_session_now(&session).expect("no-op ok");
    assert!(!session_path(&dir.path().join("sessions"), &root).exists());
}

#[test]
fn deferred_recovery_scans_off_thread_without_blocking_open() {
    let dir = tempfile::tempdir().expect("dir");
    let rec_dir = dir.path().join("recovery");
    let ws_dir = dir.path().join("ws");
    std::fs::create_dir(&ws_dir).expect("mkdir");
    std::fs::write(ws_dir.join("note.md"), "saved").expect("write");
    let mut state = crate::state::WorkbenchState::open_for_tests(&ws_dir).expect("open");
    let doc_id = state.open_markdown("note.md").expect("open doc");
    assert!(state.insert_text(" unsaved"));
    let draft = RecoveryDraft::capture(&state.workspace, doc_id, 1234)
        .expect("capture")
        .expect("dirty draft");
    RecoveryStore::new(rec_dir.clone())
        .save(&draft)
        .expect("save draft");

    let mut ctrl = RecoveryController::open_deferred(rec_dir);
    assert!(
        ctrl.startup_report().is_none(),
        "open_deferred must not synchronously scan disk"
    );
    let woke = Arc::new(AtomicBool::new(false));
    let woke_cb = Arc::clone(&woke);
    ctrl.start_async_scan(Arc::new(move || {
        woke_cb.store(true, Ordering::Release);
    }));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ctrl.poll_scan() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        woke.load(Ordering::Acquire),
        "background scan must invoke waker"
    );
    assert_eq!(ctrl.drafts_for_workspace(state.workspace.root()).len(), 1);
    assert!(ctrl.take_startup_notice_pending(state.workspace.root()));
    assert!(!ctrl.take_startup_notice_pending(state.workspace.root()));
}

use crate::test_support::{MINIMAL_PNG_BYTES as TINY_PNG, TestWorkbench};

fn boot_after_delay_workbench(
    files: &[(&str, &str)],
    active: &str,
    as_preview: bool,
) -> (
    tempfile::TempDir,
    PathBuf,
    PathBuf,
    DocumentId,
    rune::Runtime<crate::state::WorkbenchState>,
) {
    let wb = TestWorkbench::new()
        .with_files(files)
        .enable_all_plugins()
        .auto_save(AutoSaveMode::AfterDelay)
        .open_markdown(active);
    let root = wb.root().to_path_buf();
    let rec_dir = root.parent().unwrap().join("recovery");
    let (temp, mut state, ids) = wb.into_state_and_ids();
    let doc_id = ids[0];
    {
        let w = state
            .windows
            .get_mut(crate::state::MAIN_WINDOW_KEY)
            .expect("main window");
        w.sub.recovery = RecoveryController::open(rec_dir.clone());
        if as_preview && let Some(dock_pane) = w.sub.dock.active_mut() {
            let target = crate::dock::PaneTab::Document(doc_id);
            dock_pane.preview_tab = dock_pane
                .ordered_tabs()
                .into_iter()
                .find_map(|(handle, tab)| (*tab == target).then_some(handle));
        }
    }
    let mut rt =
        crate::window::app(state).headless_runtime((1280.0, 800.0), rune::Env::new(false, 1.0));
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    (temp, root, rec_dir, doc_id, rt)
}

fn assert_autosave_and_recovery_flush(
    rt: &mut rune::Runtime<crate::state::WorkbenchState>,
    root: &Path,
    rec_dir: &Path,
    rel_path: &str,
    doc_id: DocumentId,
    expected_text: &str,
) {
    let w = &rt.state.windows[crate::state::MAIN_WINDOW_KEY];
    assert!(
        w.sub.autosave.has_pending(doc_id),
        "AfterDelay autosave deadline must be scheduled for {rel_path}"
    );
    assert!(
        w.sub.recovery.has_pending(doc_id),
        "crash-recovery draft must be scheduled for {rel_path}"
    );

    // Flush recovery draft before autosave saves the buffer, verifying real draft output.
    let future_recovery = Instant::now() + RECOVERY_DEBOUNCE + Duration::from_secs(1);
    let flushed = rt
        .state
        .windows
        .get_mut(crate::state::MAIN_WINDOW_KEY)
        .expect("win")
        .sub
        .recovery
        .flush_due(&rt.state.workspace, future_recovery);
    assert_eq!(flushed, 1, "expected 1 recovery draft flush for {rel_path}");
    let rec_deadline = Instant::now() + Duration::from_secs(5);
    let mut draft_found = false;
    while Instant::now() < rec_deadline {
        if let Ok(report) = RecoveryStore::new(rec_dir.to_path_buf()).scan()
            && report
                .drafts
                .iter()
                .any(|d| d.path.as_str() == rel_path && d.content == expected_text)
        {
            draft_found = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        draft_found,
        "recovery draft for {rel_path} must be persisted to disk"
    );

    // Advance past AfterDelay deadline, kick SaveFlow, and pump poll until clean on disk.
    let files = rt.state.windows[crate::state::MAIN_WINDOW_KEY]
        .settings_panel
        .applied_settings()
        .files;
    let future_auto =
        Instant::now() + Duration::from_millis(u64::from(files.auto_save_delay_ms) + 50);
    let due = rt
        .state
        .windows
        .get_mut(crate::state::MAIN_WINDOW_KEY)
        .expect("win")
        .sub
        .autosave
        .take_due(&files, future_auto, None);
    assert_eq!(due, vec![doc_id]);
    {
        let ws = &mut rt.state.workspace;
        let w = rt
            .state
            .windows
            .get_mut(crate::state::MAIN_WINDOW_KEY)
            .expect("win");
        w.sub.save_flow.start(ws, doc_id).expect("start autosave");
    }
    let save_deadline = Instant::now() + Duration::from_secs(5);
    while rt
        .state
        .workspace
        .document(doc_id)
        .is_some_and(pica_editor::DocumentSession::is_dirty)
        && Instant::now() < save_deadline
    {
        rt.frame(1.0 / 60.0);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        !rt.state.workspace.document(doc_id).expect("doc").is_dirty(),
        "document {rel_path} must be clean after AfterDelay autosave"
    );
    assert_eq!(
        std::fs::read_to_string(root.join(rel_path)).expect("read disk"),
        expected_text
    );
}

#[test]
fn issue_438_readonly_blocks_insert_media_drop_paste_and_mid_import_transitions() {
    let initial = "# 只读文档 🙂\r\n\r\n正文内容。\r\n";
    let (temp, root, _rec_dir, doc_id, mut rt) = boot_after_delay_workbench(
        &[("note.md", initial), ("other.md", "# 另一篇\n")],
        "note.md",
        false,
    );
    let ext_png = temp.path().join("external.png");
    std::fs::write(&ext_png, TINY_PNG).expect("write external png");
    let other_path = root.join("other.md");

    // 1. Direct Reading mode: InsertMedia unavailable, file drop & image paste blocked,
    //    and `.pica-assets/` is never created.
    rt.state
        .set_projection(pica_editor::ProjectionPolicy::Reading);
    rt.frame(1.0 / 60.0);
    let before_rev = rt.state.workspace.document(doc_id).expect("doc").revision();
    assert_eq!(
        crate::commands::availability(&rt.state, crate::commands::CommandId::InsertMedia),
        Err(crate::commands::READ_ONLY_REASON)
    );
    rt.update(|s, tx| {
        crate::workbench_host::open_insert_media_dialog(s, crate::state::MAIN_WINDOW_KEY, tx);
        crate::workbench_host::handle_editor_file_drop(
            s,
            crate::state::MAIN_WINDOW_KEY,
            &[ext_png.clone(), other_path.clone()],
            tx,
        );
        let clip_img = rune::clipboard::ClipboardImage::from_png(TINY_PNG.to_vec()).expect("png");
        let clip = rune::ClipboardContent::new("").with_image(clip_img);
        crate::input::paste_content(s, &clip, tx);
    });
    for _ in 0..5 {
        rt.frame(1.0 / 60.0);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        !root.join(pica_workspace::MANAGED_MEDIA_DIR).exists(),
        "Reading mode must never create or write into .pica-assets/"
    );
    let doc = rt.state.workspace.document(doc_id).expect("doc");
    assert_eq!(doc.text().to_string(), initial);
    assert_eq!(doc.revision(), before_rev);
    assert!(!doc.can_undo());
    assert!(
        !rt.state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .autosave
            .has_any_pending()
    );

    // 2. Start import in Live mode, switch to Reading before completion drains -> no commit.
    rt.state
        .set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
    rt.frame(1.0 / 60.0);
    rt.update(|s, tx| {
        crate::workbench_host::handle_editor_file_drop(
            s,
            crate::state::MAIN_WINDOW_KEY,
            std::slice::from_ref(&ext_png),
            tx,
        );
    });
    // Switch immediately to Reading before poll drains completion!
    rt.state
        .set_projection(pica_editor::ProjectionPolicy::Reading);
    let wait_deadline = Instant::now() + Duration::from_secs(5);
    while rt.state.windows[crate::state::MAIN_WINDOW_KEY]
        .sub
        .media_import
        .is_busy()
        && Instant::now() < wait_deadline
    {
        rt.frame(1.0 / 60.0);
        std::thread::sleep(Duration::from_millis(10));
    }
    rt.frame(1.0 / 60.0);
    let doc = rt.state.workspace.document(doc_id).expect("doc");
    assert_eq!(doc.text().to_string(), initial);
    assert_eq!(doc.revision(), before_rev);
    assert!(!doc.can_undo());

    // 3. Split pane: start import in Live pane 1, switch focus to Reading pane 2 mid-import -> no commit.
    rt.state
        .set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
    rt.frame(1.0 / 60.0);
    rt.update(|s, tx| {
        crate::workbench_host::dispatch_command_effect(
            s,
            crate::state::MAIN_WINDOW_KEY,
            crate::commands::CommandEffect::SplitRight,
            tx,
        );
    });
    rt.frame(1.0 / 60.0);
    let slots = rt.state.windows[crate::state::MAIN_WINDOW_KEY]
        .sub
        .dock
        .pane_order();
    assert_eq!(slots.len(), 2);
    // Make pane 2 Reading, focus pane 1 (Live), start import, then switch active pane to pane 2.
    rt.state
        .set_projection(pica_editor::ProjectionPolicy::Reading);
    {
        let w = rt
            .state
            .windows
            .get_mut(crate::state::MAIN_WINDOW_KEY)
            .expect("win");
        w.sub.dock.active_pane = slots[0];
        crate::workbench_host::sync_active_surface_from_dock(w);
    }
    rt.frame(1.0 / 60.0);
    rt.update(|s, tx| {
        crate::workbench_host::handle_editor_file_drop(
            s,
            crate::state::MAIN_WINDOW_KEY,
            std::slice::from_ref(&ext_png),
            tx,
        );
    });
    {
        let w = rt
            .state
            .windows
            .get_mut(crate::state::MAIN_WINDOW_KEY)
            .expect("win");
        w.sub.dock.active_pane = slots[1];
        crate::workbench_host::sync_active_surface_from_dock(w);
    }
    let wait_deadline = Instant::now() + Duration::from_secs(5);
    while rt.state.windows[crate::state::MAIN_WINDOW_KEY]
        .sub
        .media_import
        .is_busy()
        && Instant::now() < wait_deadline
    {
        rt.frame(1.0 / 60.0);
        std::thread::sleep(Duration::from_millis(10));
    }
    rt.frame(1.0 / 60.0);
    let doc = rt.state.workspace.document(doc_id).expect("doc");
    assert_eq!(doc.text().to_string(), initial);
    assert_eq!(doc.revision(), before_rev);
    assert!(!doc.can_undo());

    // 4. Closing target tab mid-import -> no commit on re-open / remaining tabs.
    {
        let w = rt
            .state
            .windows
            .get_mut(crate::state::MAIN_WINDOW_KEY)
            .expect("win");
        w.sub.dock.active_pane = slots[0];
        crate::workbench_host::sync_active_surface_from_dock(w);
    }
    let _other_id = rt.state.open_markdown("other.md").expect("open other");
    let _ = rt.state.open_markdown("note.md").expect("refocus note");
    rt.state
        .set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
    rt.frame(1.0 / 60.0);
    rt.update(|s, tx| {
        crate::workbench_host::handle_editor_file_drop(
            s,
            crate::state::MAIN_WINDOW_KEY,
            std::slice::from_ref(&ext_png),
            tx,
        );
    });
    // Switch active tab away to other.md before completion drains!
    let _ = rt.state.open_markdown("other.md").expect("switch to other");
    let wait_deadline = Instant::now() + Duration::from_secs(5);
    while rt.state.windows[crate::state::MAIN_WINDOW_KEY]
        .sub
        .media_import
        .is_busy()
        && Instant::now() < wait_deadline
    {
        rt.frame(1.0 / 60.0);
        std::thread::sleep(Duration::from_millis(10));
    }
    rt.frame(1.0 / 60.0);
    let doc = rt.state.workspace.document(doc_id).expect("doc");
    assert_eq!(doc.text().to_string(), initial);
    assert_eq!(doc.revision(), before_rev);
    assert!(!doc.can_undo());
}

#[test]
fn issue_443_readonly_editor_quickfix_popover_views_diagnostics_without_mutating() {
    let broken = "# 诊断测试 🙂\r\n\r\n```rust\r\nfn main() {}\r\n";
    let (_temp, _root, _rec_dir, doc_id, mut rt) =
        boot_after_delay_workbench(&[("diag.md", broken)], "diag.md", false);

    rt.state
        .set_projection(pica_editor::ProjectionPolicy::Reading);
    rt.state
        .windows
        .get_mut(crate::state::MAIN_WINDOW_KEY)
        .expect("win")
        .sub
        .problems
        .notify_document_changed(Some(doc_id), &rt.state.workspace);
    rt.frame(1.0 / 60.0);

    let before_rev = rt.state.workspace.document(doc_id).expect("doc").revision();
    let pane_id = rt.state.windows[crate::state::MAIN_WINDOW_KEY]
        .active_pane_id(doc_id)
        .expect("pane");

    // Diagnostic badge is clickable in Reading mode so the user can still inspect it.
    let badge_key = rt
        .elements()
        .into_iter()
        .filter_map(|el| el.key)
        .find(|k| k.starts_with("diag-squiggle-"))
        .expect("diagnostic badge must remain visible in Reading mode");
    rt.click(&badge_key);
    rt.frame(1.0 / 60.0);

    let has_key = |rt: &rune::Runtime<crate::state::WorkbenchState>, key: &str| {
        rt.elements()
            .iter()
            .any(|el| el.key.as_deref() == Some(key) && !el.exiting)
    };
    assert!(has_key(&rt, "quickfix-popover-card"));
    assert!(has_key(&rt, "quickfix-readonly-notice"));
    assert!(
        !has_key(&rt, "quickfix-action-0"),
        "Reading popover must not mount clickable QuickFix apply buttons"
    );

    // Even calling the commit handler directly against the Reading pane refuses mutation.
    let res = crate::workbench_chrome::apply_editor_quickfix_popover(
        &mut rt.state,
        crate::state::MAIN_WINDOW_KEY,
        doc_id,
        pane_id,
        0,
        0,
    );
    assert_eq!(res, Some(Err(crate::problems::QuickFixError::ReadOnly)));
    let doc = rt.state.workspace.document(doc_id).expect("doc");
    assert_eq!(doc.text().to_string(), broken);
    assert_eq!(doc.revision(), before_rev);
    assert!(!doc.can_undo());

    // Switching to Live updates the popover so clickable QuickFix actions appear,
    // and switching back to Reading mid-popover refuses mutation cleanly.
    rt.update(|s, _| {
        s.set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
    });
    rt.frame(1.0 / 60.0);
    assert!(has_key(&rt, "quickfix-action-0"));

    // Mid-popover Live -> Reading transition must still refuse apply.
    rt.update(|s, _| {
        s.set_projection(pica_editor::ProjectionPolicy::Reading);
    });
    rt.frame(1.0 / 60.0);
    let mid_res = crate::workbench_chrome::apply_editor_quickfix_popover(
        &mut rt.state,
        crate::state::MAIN_WINDOW_KEY,
        doc_id,
        pane_id,
        0,
        0,
    );
    assert_eq!(mid_res, Some(Err(crate::problems::QuickFixError::ReadOnly)));
    assert_eq!(
        rt.state.workspace.document(doc_id).expect("doc").revision(),
        before_rev
    );

    // Switching back to Live and applying the same QuickFix succeeds cleanly.
    rt.update(|s, _| {
        s.set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
    });
    rt.frame(1.0 / 60.0);
    assert!(has_key(&rt, "quickfix-action-0"));
    let ok = crate::workbench_chrome::apply_editor_quickfix_popover(
        &mut rt.state,
        crate::state::MAIN_WINDOW_KEY,
        doc_id,
        pane_id,
        0,
        0,
    );
    assert!(matches!(ok, Some(Ok(_))));
    assert!(
        rt.state
            .workspace
            .document(doc_id)
            .expect("doc")
            .text()
            .to_string()
            .contains("```\r\n")
    );
}

#[test]
fn issue_445_media_import_completion_triggers_autosave_recovery_and_preview_promotion() {
    let initial = "# 媒体测试 🙂\n\n正文。\n";
    let (temp, root, rec_dir, doc_id, mut rt) =
        boot_after_delay_workbench(&[("media.md", initial)], "media.md", true);
    let ext_png = temp.path().join("hero.png");
    std::fs::write(&ext_png, TINY_PNG).expect("write png");

    rt.state
        .set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .dock
            .active()
            .expect("dock")
            .is_preview(&crate::dock::PaneTab::Document(doc_id))
    );

    rt.update(|s, tx| {
        crate::workbench_host::handle_editor_file_drop(
            s,
            crate::state::MAIN_WINDOW_KEY,
            std::slice::from_ref(&ext_png),
            tx,
        );
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    while rt.state.workspace.document(doc_id).expect("doc").text() == initial
        && Instant::now() < deadline
    {
        rt.frame(1.0 / 60.0);
        std::thread::sleep(Duration::from_millis(10));
    }

    let updated = rt
        .state
        .workspace
        .document(doc_id)
        .expect("doc")
        .text()
        .to_string();
    assert!(
        updated.contains("![](.pica-assets/images/"),
        "unexpected text: {updated}"
    );
    assert!(
        !rt.state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .dock
            .active()
            .expect("dock")
            .is_preview(&crate::dock::PaneTab::Document(doc_id)),
        "media import mutation must promote preview tab to permanent"
    );
    assert_autosave_and_recovery_flush(&mut rt, &root, &rec_dir, "media.md", doc_id, &updated);
}

#[test]
fn issue_445_live_image_width_resize_triggers_autosave_and_recovery() {
    let initial = "![示意图](pic.png)\n";
    let (_temp, root, rec_dir, doc_id, mut rt) =
        boot_after_delay_workbench(&[("img.md", initial)], "img.md", true);
    rt.state
        .set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
    rt.frame(1.0 / 60.0);
    let pane_id = rt.state.windows[crate::state::MAIN_WINDOW_KEY]
        .active_pane_id(doc_id)
        .expect("pane");
    let range =
        pica_buffer::BufferOffset::ZERO..pica_buffer::BufferOffset::new(initial.trim_end().len());

    let changed = crate::view::commit_image_width_resize(
        &mut rt.state,
        crate::state::MAIN_WINDOW_KEY,
        doc_id,
        pane_id,
        range,
        Some(crate::rich_islands::ImageSizeSpec::Percent(50.0)),
    );
    assert!(changed);
    let expected = "![示意图|50%](pic.png)\n";
    assert_eq!(
        rt.state
            .workspace
            .document(doc_id)
            .expect("doc")
            .text()
            .to_string(),
        expected
    );
    assert!(
        !rt.state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .dock
            .active()
            .expect("dock")
            .is_preview(&crate::dock::PaneTab::Document(doc_id))
    );
    assert_autosave_and_recovery_flush(&mut rt, &root, &rec_dir, "img.md", doc_id, expected);

    // No-op resize on a clean saved doc must NOT schedule spurious autosave/recovery.
    let same_range =
        pica_buffer::BufferOffset::ZERO..pica_buffer::BufferOffset::new(expected.trim_end().len());
    let noop = crate::view::commit_image_width_resize(
        &mut rt.state,
        crate::state::MAIN_WINDOW_KEY,
        doc_id,
        pane_id,
        same_range,
        Some(crate::rich_islands::ImageSizeSpec::Percent(50.0)),
    );
    assert!(!noop);
    assert!(
        !rt.state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .autosave
            .has_pending(doc_id)
    );
    assert!(
        !rt.state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .recovery
            .has_pending(doc_id)
    );
}

#[test]
fn issue_445_local_history_restore_triggers_autosave_and_recovery() {
    let initial = "第二版内容 🙂\n";
    let snapshot_text = "第一版历史 🙂\n";
    let (_temp, root, rec_dir, doc_id, mut rt) =
        boot_after_delay_workbench(&[("hist.md", initial)], "hist.md", true);
    let snap_id = {
        let w = rt
            .state
            .windows
            .get_mut(crate::state::MAIN_WINDOW_KEY)
            .expect("win");
        w.sub
            .local_history
            .record(
                "hist.md",
                snapshot_text,
                crate::local_history::HistoryReason::Saved,
            )
            .expect("record snapshot")
    };

    // Exercise the same revision-pinned actions the timeline actually emits.
    let partial_id = rt
        .state
        .windows
        .get_mut(crate::state::MAIN_WINDOW_KEY)
        .unwrap()
        .sub
        .local_history
        .record(
            "hist.md",
            "局部恢复 🙂\n",
            crate::local_history::HistoryReason::Saved,
        )
        .unwrap();
    let restore = |s: &mut crate::state::WorkbenchState, tx: &mut rune::Tx, snapshot, hunk| {
        use crate::local_history::{HistoryAction, HistoryTarget};
        use crate::state::MAIN_WINDOW_KEY;
        crate::workbench_host::open_local_history_dialog(s, MAIN_WINDOW_KEY, tx);
        crate::workbench_host::handle_history_action(
            s,
            MAIN_WINDOW_KEY,
            HistoryAction::Select(snapshot),
            tx,
        );
        let revision = s.workspace.document(doc_id).unwrap().revision();
        let target = HistoryTarget {
            document: doc_id,
            revision,
            snapshot,
        };
        crate::workbench_host::handle_history_action(
            s,
            MAIN_WINDOW_KEY,
            HistoryAction::Restore { target, hunk },
            tx,
        );
    };
    // 1. Per-hunk restore triggers autosave, recovery, and preview promotion.
    rt.update(|s, tx| restore(s, tx, partial_id, Some(0)));
    assert_eq!(
        rt.state
            .workspace
            .document(doc_id)
            .expect("doc")
            .text()
            .to_string(),
        "局部恢复 🙂\n"
    );
    assert!(
        !rt.state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .dock
            .active()
            .expect("dock")
            .is_preview(&crate::dock::PaneTab::Document(doc_id))
    );
    assert_autosave_and_recovery_flush(
        &mut rt,
        &root,
        &rec_dir,
        "hist.md",
        doc_id,
        "局部恢复 🙂\n",
    );

    // 2. Full restore from a clean document also triggers autosave and recovery.
    rt.update(|s, tx| restore(s, tx, snap_id, None));
    assert_eq!(
        rt.state
            .workspace
            .document(doc_id)
            .expect("doc")
            .text()
            .to_string(),
        snapshot_text
    );
    assert_autosave_and_recovery_flush(&mut rt, &root, &rec_dir, "hist.md", doc_id, snapshot_text);
}

#[test]
fn issue_445_editor_and_problems_panel_quickfixes_notify_open_docs_only() {
    let open_src = "| 名 🙂 | B |\n| --- | --- |\n| 值 |\n";
    let disk_src = "| 甲 | 乙 |\n| --- | --- |\n| 1 |\n";
    let (_temp, root, rec_dir, doc_id, mut rt) = boot_after_delay_workbench(
        &[("open.md", open_src), ("disk.md", disk_src)],
        "open.md",
        true,
    );
    rt.state
        .set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
    rt.state
        .windows
        .get_mut(crate::state::MAIN_WINDOW_KEY)
        .expect("win")
        .sub
        .problems
        .notify_document_changed(Some(doc_id), &rt.state.workspace);
    rt.frame(1.0 / 60.0);

    // 1. Editor inline QuickFix notifies autosave & recovery.
    let pane_id = rt.state.windows[crate::state::MAIN_WINDOW_KEY]
        .active_pane_id(doc_id)
        .expect("pane");
    let fixed = crate::workbench_chrome::apply_editor_quickfix_popover(
        &mut rt.state,
        crate::state::MAIN_WINDOW_KEY,
        doc_id,
        pane_id,
        0,
        0,
    );
    assert!(matches!(fixed, Some(Ok(_))));
    let expected_open = "| 名 🙂 | B |\n| --- | --- |\n| 值 | |\n";
    assert_autosave_and_recovery_flush(&mut rt, &root, &rec_dir, "open.md", doc_id, expected_open);

    // 2. Problems panel QuickFix on a closed disk-only file saves directly to disk
    //    WITHOUT scheduling open-doc autosave or recovery!
    {
        let ws = &rt.state.workspace;
        let w = rt
            .state
            .windows
            .get_mut(crate::state::MAIN_WINDOW_KEY)
            .expect("win");
        w.sub.problems.scan_workspace(ws);
    }
    let scan_deadline = Instant::now() + Duration::from_secs(5);
    while rt.state.windows[crate::state::MAIN_WINDOW_KEY]
        .sub
        .problems
        .workspace_report()
        .is_none()
        && Instant::now() < scan_deadline
    {
        rt.frame(1.0 / 60.0);
        std::thread::sleep(Duration::from_millis(10));
    }
    let disk_idx = rt.state.windows[crate::state::MAIN_WINDOW_KEY]
        .sub
        .problems
        .workspace_report()
        .expect("report")
        .files
        .iter()
        .position(|f| f.path.as_str() == "disk.md")
        .expect("disk.md in report");
    rt.update(|s, tx| {
        crate::workbench_host::dispatch_problems_command(
            s,
            crate::state::MAIN_WINDOW_KEY,
            crate::problems::ProblemsCommand::ApplyQuickFix {
                file_index: disk_idx,
                diagnostic_index: 0,
                action_index: 0,
            },
            tx,
        );
    });
    assert_eq!(
        std::fs::read_to_string(root.join("disk.md")).expect("disk fixed"),
        "| 甲 | 乙 |\n| --- | --- |\n| 1 | |\n"
    );
    assert!(
        !rt.state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .autosave
            .has_any_pending(),
        "disk-only QuickFix must not schedule spurious open-doc autosave"
    );
    assert!(
        !rt.state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .recovery
            .has_any_pending(),
        "disk-only QuickFix must not schedule spurious open-doc recovery"
    );

    // 3. Problems panel QuickFix on an OPEN clean document DOES schedule autosave & recovery.
    let open_broken = "| A | B |\n| --- | --- |\n| 1 |\n";
    let (_t2, root2, rec_dir2, doc_id2, mut rt2) =
        boot_after_delay_workbench(&[("open2.md", open_broken)], "open2.md", true);
    {
        let ws = &rt2.state.workspace;
        let w = rt2
            .state
            .windows
            .get_mut(crate::state::MAIN_WINDOW_KEY)
            .expect("win");
        w.sub.problems.scan_workspace(ws);
    }
    let scan_deadline = Instant::now() + Duration::from_secs(5);
    while rt2.state.windows[crate::state::MAIN_WINDOW_KEY]
        .sub
        .problems
        .workspace_report()
        .is_none()
        && Instant::now() < scan_deadline
    {
        rt2.frame(1.0 / 60.0);
        std::thread::sleep(Duration::from_millis(10));
    }
    let open2_idx = rt2.state.windows[crate::state::MAIN_WINDOW_KEY]
        .sub
        .problems
        .workspace_report()
        .expect("report")
        .files
        .iter()
        .position(|f| f.path.as_str() == "open2.md")
        .expect("open2.md in report");
    rt2.update(|s, tx| {
        crate::workbench_host::dispatch_problems_command(
            s,
            crate::state::MAIN_WINDOW_KEY,
            crate::problems::ProblemsCommand::ApplyQuickFix {
                file_index: open2_idx,
                diagnostic_index: 0,
                action_index: 0,
            },
            tx,
        );
    });
    assert_autosave_and_recovery_flush(
        &mut rt2,
        &root2,
        &rec_dir2,
        "open2.md",
        doc_id2,
        "| A | B |\n| --- | --- |\n| 1 | |\n",
    );
}

#[test]
fn issue_445_feishu_apply_pulled_text_triggers_autosave_recovery_and_skips_noop() {
    let initial = "# 本地草稿\n";
    let pulled = "# 飞书同步内容 🙂\n";
    let (_temp, root, rec_dir, doc_id, mut rt) =
        boot_after_delay_workbench(&[("feishu.md", initial)], "feishu.md", true);

    // No-op ApplyPulledText on clean doc with identical text must not schedule autosave/recovery.
    rt.update(|s, tx| {
        crate::workbench_host::dispatch_feishu_action(
            s,
            crate::state::MAIN_WINDOW_KEY,
            crate::feishu_panel::FeishuHostAction::ApplyPulledText {
                path: "feishu.md".to_owned(),
                text: initial.to_owned(),
            },
            tx,
        );
    });
    assert!(
        !rt.state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .autosave
            .has_pending(doc_id)
    );
    assert!(
        !rt.state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .recovery
            .has_pending(doc_id)
    );

    // Actual pulled text mutation triggers autosave, recovery, and preview tab promotion.
    rt.update(|s, tx| {
        crate::workbench_host::dispatch_feishu_action(
            s,
            crate::state::MAIN_WINDOW_KEY,
            crate::feishu_panel::FeishuHostAction::ApplyPulledText {
                path: "feishu.md".to_owned(),
                text: pulled.to_owned(),
            },
            tx,
        );
    });
    assert!(
        !rt.state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .dock
            .active()
            .expect("dock")
            .is_preview(&crate::dock::PaneTab::Document(doc_id))
    );
    assert_autosave_and_recovery_flush(&mut rt, &root, &rec_dir, "feishu.md", doc_id, pulled);
}

#[test]
fn keyboard_and_command_palette_save_are_non_blocking_under_slow_disk_and_history() {
    let dir = tempfile::tempdir().expect("dir");
    let ws_dir = dir.path().join("ws");
    let hist_dir = dir.path().join("hist");
    std::fs::create_dir(&ws_dir).expect("mkdir");
    std::fs::write(ws_dir.join("note.md"), "initial\n").expect("write");

    let mut state = crate::state::WorkbenchState::open_for_tests(&ws_dir).expect("open");
    let doc_id = state.open_markdown("note.md").expect("open doc");
    // Replace with disk-backed LocalHistoryStore + controlled 150ms delays on both
    // disk SaveFlow and history worker to prove UI handlers & poll never block.
    let hist = crate::local_history::LocalHistoryStore::new_with_cache_dir(hist_dir, None);
    hist.stats()
        .write_delay_ms
        .store(150, std::sync::atomic::Ordering::Relaxed);
    let win = state
        .windows
        .get_mut(crate::state::MAIN_WINDOW_KEY)
        .expect("main window");
    win.sub.local_history = hist;
    win.sub.save_flow.set_write_delay_ms(150);

    // 1. Editor keyboard Cmd/Ctrl+S returns immediately while disk write is in flight.
    assert!(state.insert_text("kbd "));
    let mut tx = rune::Tx::default();
    let save_key = rune::KeyEvent {
        key: rune::Key::Command('s'),
        mods: rune::Mods::default(),
    };
    let t_kbd = Instant::now();
    assert!(crate::input::key(&mut state, &save_key, &mut tx));
    let kbd_elapsed = t_kbd.elapsed();
    assert!(
        kbd_elapsed < Duration::from_millis(50),
        "Cmd/Ctrl+S must return immediately without blocking on slow disk: {kbd_elapsed:?}"
    );
    assert!(
        state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .save_flow
            .is_saving(doc_id),
        "Cmd/Ctrl+S must run through non-blocking SaveFlow"
    );

    // Wait for background disk save to finish, then verify poll_all completion callback
    // itself returns immediately without blocking on the 150ms history worker delay!
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut completion_dt = None;
    while Instant::now() < deadline {
        let t_poll = Instant::now();
        crate::workbench_host::poll_all(&mut state, crate::state::MAIN_WINDOW_KEY, 0.0, &mut tx);
        let dt = t_poll.elapsed();
        if !state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .save_flow
            .is_saving(doc_id)
        {
            completion_dt = Some(dt);
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let completion_dt = completion_dt.expect("async keyboard save must complete");
    assert!(
        completion_dt < Duration::from_millis(50),
        "save completion callback must NOT block on history serialization/disk write: {completion_dt:?}"
    );
    assert_eq!(
        std::fs::read_to_string(ws_dir.join("note.md")).expect("read"),
        "kbd initial\n"
    );
    assert_eq!(state.status(), Some("Saved note.md"));

    // 2. Command Palette Save also returns immediately via SaveFlow.
    assert!(state.insert_text("pal "));
    let t_pal = Instant::now();
    assert_eq!(
        crate::commands::execute(&mut state, &mut tx, crate::commands::CommandId::Save),
        None
    );
    let pal_elapsed = t_pal.elapsed();
    assert!(
        pal_elapsed < Duration::from_millis(50),
        "Command Palette Save must return immediately without blocking on slow disk: {pal_elapsed:?}"
    );
    assert!(
        state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .save_flow
            .is_saving(doc_id),
        "Command Palette Save must run through non-blocking SaveFlow"
    );

    let deadline2 = Instant::now() + Duration::from_secs(5);
    while state.windows[crate::state::MAIN_WINDOW_KEY]
        .sub
        .save_flow
        .is_saving(doc_id)
        && Instant::now() < deadline2
    {
        crate::workbench_host::poll_all(&mut state, crate::state::MAIN_WINDOW_KEY, 0.0, &mut tx);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        std::fs::read_to_string(ws_dir.join("note.md")).expect("read"),
        "kbd pal initial\n"
    );

    // Flush background FIFO history worker and confirm both saved versions persisted in order.
    let history = &mut state
        .windows
        .get_mut(crate::state::MAIN_WINDOW_KEY)
        .expect("main")
        .sub
        .local_history;
    history.request_load_async("note.md");
    history.flush_for_test();
    let snaps = state.windows[crate::state::MAIN_WINDOW_KEY]
        .sub
        .local_history
        .snapshots("note.md");
    assert_eq!(snaps.len(), 2);
    assert_eq!(snaps[0].content, "kbd pal initial\n");
    assert_eq!(snaps[1].content, "kbd initial\n");

    // The written revision is saved. The newer revision stays dirty, must
    // have its own recovery base, and must never appear as a saved version.
    let recovery_dir = dir.path().join("drafts");
    state
        .windows
        .get_mut(crate::state::MAIN_WINDOW_KEY)
        .unwrap()
        .sub
        .recovery = RecoveryController::open(recovery_dir.clone());
    let gate = Arc::new(std::sync::Barrier::new(2));
    let win_mut = state
        .windows
        .get_mut(crate::state::MAIN_WINDOW_KEY)
        .expect("main");
    win_mut.sub.save_flow.set_write_delay_ms(0);
    win_mut
        .sub
        .save_flow
        .set_write_gate(Some(Arc::clone(&gate)));
    assert!(state.insert_text("revA "));
    crate::workbench_host::save_active_document_with_feedback(
        &mut state,
        crate::state::MAIN_WINDOW_KEY,
        &mut tx,
    );
    assert!(
        state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .save_flow
            .is_saving(doc_id)
    );
    // Mutate document while worker is paused at barrier.
    assert!(state.insert_text("revB "));
    let recovery = &mut state
        .windows
        .get_mut(crate::state::MAIN_WINDOW_KEY)
        .unwrap()
        .sub
        .recovery;
    recovery.schedule(doc_id, Instant::now());
    assert_eq!(
        recovery.flush_due(&state.workspace, Instant::now() + RECOVERY_DEBOUNCE),
        1
    );
    gate.wait();
    state
        .windows
        .get_mut(crate::state::MAIN_WINDOW_KEY)
        .expect("main")
        .sub
        .save_flow
        .set_write_gate(None);
    let deadline3 = Instant::now() + Duration::from_secs(5);
    while state.windows[crate::state::MAIN_WINDOW_KEY]
        .sub
        .save_flow
        .is_saving(doc_id)
        && Instant::now() < deadline3
    {
        crate::workbench_host::poll_all(&mut state, crate::state::MAIN_WINDOW_KEY, 0.0, &mut tx);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(
        state.workspace.document(doc_id).expect("doc").is_dirty(),
        "superseded save must leave newer revision dirty"
    );
    let sub = &mut state
        .windows
        .get_mut(crate::state::MAIN_WINDOW_KEY)
        .unwrap()
        .sub;
    sub.local_history.request_load_async("note.md");
    sub.local_history.flush_for_test();
    assert_eq!(
        sub.local_history.snapshots("note.md")[0].content,
        "kbd pal revA initial\n"
    );
    assert!(sub.doc_flash.is_none());
    sub.recovery
        .flush_due(&state.workspace, Instant::now() + RECOVERY_DEBOUNCE);
    let store = RecoveryStore::new(recovery_dir);
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        let report = store.scan().unwrap();
        if report.drafts.iter().any(|draft| {
            draft.content == "kbd pal revA revB initial\n"
                && draft.base.same_content(b"kbd pal revA initial\n")
        }) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "new edits lost after a save: {report:?}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}
