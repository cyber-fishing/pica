#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use pica_settings::{AutoSaveMode, RecentKind, Rect, WindowFrame, WindowMode};
use pica_workspace::HandoffStage;
use tempfile::TempDir;

use super::*;
use crate::state::{MAIN_WINDOW_KEY, WindowHost as _, WorkbenchRead as _, WorkbenchState};
use crate::status_chrome::ToastSeverity;
use crate::test_support::{MINIMAL_PNG_BYTES, TestRuntime, wait_until};
use crate::window::{NOTEBOOK_DEFAULT_SIZE, WORKBENCH_DEFAULT_SIZE, WindowSizeProfile};

fn update_test_settings(state: &mut WorkbenchState, f: impl FnOnce(&mut pica_settings::Settings)) {
    let mut next = state.settings.borrow().settings().clone();
    f(&mut next);
    state
        .settings
        .borrow_mut()
        .apply_external_settings(next)
        .unwrap();
}

fn configure_test_inbox(rt: &mut TestRuntime, inbox_dir: &Path) {
    let inbox_str = inbox_dir.to_string_lossy().into_owned();
    update_test_settings(&mut rt.state, |s| s.general.inbox_directory = inbox_str);
}

fn open_inbox(rt: &mut TestRuntime, rel: &str) {
    let rel = rel.to_owned();
    rt.with_tx(|s, tx| {
        crate::workbench_host::dispatch_inbox_action(
            s,
            MAIN_WINDOW_KEY,
            InboxAction::OpenNote(rel.clone()),
            tx,
        );
    });
}

fn active_rel(rt: &TestRuntime) -> String {
    rt.state
        .workspace
        .document_path(rt.active_doc())
        .unwrap()
        .as_str()
        .to_owned()
}

#[test]
fn inbox_row_key_escapes_slashes_and_percent_signs() {
    assert_eq!(inbox_row_key("note.md"), "inbox-row-note.md");
    assert_eq!(
        inbox_row_key("2026/05/100% done.md"),
        "inbox-row-2026%2F05%2F100%25 done.md"
    );
    assert_ne!(inbox_row_key("a/b.md"), inbox_row_key("a%2Fb.md"));
}

#[test]
fn async_scan_obeys_invariant_c9_and_extracts_cst_titles_without_renaming() {
    let inbox = TempDir::new().unwrap();
    let older = inbox.path().join("2026-01-01-000000.md");
    let newer = inbox.path().join("2026-01-02-000000.md");
    fs::write(&older, "# Older CST Title\n\nBody line.\n").unwrap();
    std::thread::sleep(Duration::from_millis(20));
    fs::write(
        &newer,
        "---\ntitle: Frontmatter Title\n---\n\nPreview body.\n",
    )
    .unwrap();

    let wake_count = Arc::new(AtomicUsize::new(0));
    let wake_counter = Arc::clone(&wake_count);
    let mut panel = InboxPanel::new();
    panel.install_waker(Arc::new(move || {
        wake_counter.fetch_add(1, Ordering::SeqCst);
    }));

    // Idle poll must never fire Waker synchronously (Invariant C-9).
    let before = wake_count.load(Ordering::SeqCst);
    assert!(!panel.poll());
    assert_eq!(wake_count.load(Ordering::SeqCst), before);

    panel.refresh_async(inbox.path().to_path_buf());
    wait_until(5, 10, "async inbox scan completion", || panel.poll());

    // Subsequent polls after completion must fire zero synchronous wakes.
    let after_done = wake_count.load(Ordering::SeqCst);
    for _ in 0..32 {
        assert!(!panel.poll());
    }
    assert_eq!(wake_count.load(Ordering::SeqCst), after_done);

    assert_eq!(panel.entries().len(), 2);
    assert_eq!(panel.entries()[0].rel_path, "2026-01-02-000000.md");
    assert_eq!(panel.entries()[0].display_title, "Frontmatter Title");
    assert_eq!(panel.entries()[1].rel_path, "2026-01-01-000000.md");
    assert_eq!(panel.entries()[1].display_title, "Older CST Title");
    // Underlying filenames on disk are never renamed.
    assert!(older.is_file() && newer.is_file());
}

#[test]
fn notebook_window_policy_is_independent_and_exits_maximized_and_fullscreen() {
    let temp = TempDir::new().unwrap();
    let ws = temp.path().join("vault");
    let inbox = temp.path().join("inbox");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&inbox).unwrap();
    fs::write(ws.join("alpha.md"), "# Alpha\n").unwrap();

    // 1. Clamp helper bounds oversized windows to work area.
    assert_eq!(
        crate::window::clamp_size_to_work_area(
            (1600.0, 1200.0),
            (560.0, 400.0),
            Some((1024.0, 600.0))
        ),
        (1024.0, 600.0)
    );

    // 2. Start in a maximized + fullscreen Workbench with a saved 1440x900 user frame.
    let mut state = WorkbenchState::open_for_tests(&ws).unwrap();
    state
        .windows
        .get_mut(MAIN_WINDOW_KEY)
        .unwrap()
        .sub
        .session_persistence
        .app_state
        .window = Some(WindowFrame {
        rect: Rect {
            x: 40.0,
            y: 40.0,
            width: 1440.0,
            height: 900.0,
        },
        mode: WindowMode::Windowed,
    });
    let mut rt = TestRuntime::from_state(state, WORKBENCH_DEFAULT_SIZE, false);
    configure_test_inbox(&mut rt, &inbox);
    rt.set_maximized(true);
    rt.set_full_screen(true);
    rt.step();

    // Enter Quick Note from maximized + fullscreen Workbench -> normal 900x640 Notebook window.
    rt.with_tx(|s, tx| crate::workbench_host::start_quick_note(s, MAIN_WINDOW_KEY, tx));
    assert!(rt.main_win().sub.session_mode.is_quick_note());
    assert_eq!(
        rt.main_win().window_size_profile,
        WindowSizeProfile::Notebook
    );
    let transition = rt
        .main_win()
        .last_window_policy_transition
        .expect("recorded notebook window transition");
    assert_eq!(transition.to, WindowSizeProfile::Notebook);
    assert_eq!(transition.target_size, NOTEBOOK_DEFAULT_SIZE);
    assert!(transition.requested_unmaximize);
    assert!(transition.exited_full_screen);

    // Resizing Quick Note schedules notebook size save ONLY and never overwrites Workbench frame.
    rt.with_tx(|s, _tx| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        crate::workbench_host::schedule_window_frame_save(w, 820.0, 610.0, false);
        assert_eq!(
            w.sub.pending_notebook_size_save.map(|(_, sz)| sz),
            Some((820.0, 610.0))
        );
        assert!(w.sub.pending_frame_save.is_none());
        w.sub
            .session_persistence
            .set_notebook_window_size((820.0, 610.0));
    });
    assert_eq!(
        rt.main_win()
            .sub
            .session_persistence
            .app_state
            .window
            .map(|f| (f.rect.width, f.rect.height)),
        Some((1440.0, 900.0))
    );

    // Switching back to full Workspace restores Workbench's untouched 1440x900 frame.
    rt.with_tx(|s, tx| {
        crate::workbench_host::open_recent_path(s, MAIN_WINDOW_KEY, &ws, tx);
    });
    assert!(rt.main_win().sub.session_mode.is_workspace());
    assert_eq!(
        rt.main_win().window_size_profile,
        WindowSizeProfile::Workbench
    );
    let ws_transition = rt
        .main_win()
        .last_window_policy_transition
        .expect("recorded workbench window transition");
    assert_eq!(ws_transition.to, WindowSizeProfile::Workbench);
    assert_eq!(ws_transition.target_size, (1440.0, 900.0));
}

#[test]
fn mod_n_semantics_and_single_file_storage_isolation() {
    let temp = TempDir::new().unwrap();
    let inbox = temp.path().join("inbox");
    let solo_dir = temp.path().join("solo");
    let ws_dir = temp.path().join("ws");
    fs::create_dir_all(&inbox).unwrap();
    fs::create_dir_all(&solo_dir).unwrap();
    fs::create_dir_all(&ws_dir).unwrap();
    let solo_file = solo_dir.join("external.md");
    fs::write(&solo_file, "# External\n").unwrap();
    fs::write(ws_dir.join("index.md"), "# Index\n").unwrap();

    // 1. Single-File: ordinary Save writes original external path; Mod+N creates atomic Inbox note.
    let mut rt_solo = TestRuntime::from_state(
        WorkbenchState::open_single_file_for_tests(&solo_file).unwrap(),
        NOTEBOOK_DEFAULT_SIZE,
        false,
    );
    rt_solo.with_tx(crate::workbench_host::on_app_ready);
    configure_test_inbox(&mut rt_solo, &inbox);
    assert_eq!(
        rt_solo.main_win().window_size_profile,
        WindowSizeProfile::Notebook
    );
    rt_solo.state.insert_text("Updated line.\n");
    rt_solo.press_cmd('s');
    rt_solo.wait_for_saves();
    assert!(
        fs::read_to_string(&solo_file)
            .unwrap()
            .contains("Updated line.")
    );
    assert!(!solo_dir.join(".pica-assets").exists());
    assert!(fs::read_dir(&inbox).unwrap().next().is_none());

    // Mod+N from clean Single-File enters Quick Note and creates an atomic Inbox file.
    rt_solo.press_cmd('n');
    assert!(rt_solo.main_win().sub.session_mode.is_quick_note());
    assert!(rt_solo.has_key(INBOX_SIDEBAR_KEY));
    let first_rel = active_rel(&rt_solo);

    // Repeated Mod+N within the same second creates a second distinct non-colliding Inbox file.
    rt_solo.state.insert_text("# Note 1\n");
    rt_solo.state.save_active().unwrap();
    rt_solo.press_cmd('n');
    let second_rel = active_rel(&rt_solo);
    assert_ne!(first_rel, second_rel);
    assert!(inbox.join(&first_rel).is_file() && inbox.join(&second_rel).is_file());

    // 2. Workspace Mod+N opens an editable note without changing the sidebar.
    let mut rt_ws = TestRuntime::from_state(
        WorkbenchState::open_for_tests(&ws_dir).unwrap(),
        WORKBENCH_DEFAULT_SIZE,
        false,
    );
    let collapsed = rt_ws.main_win().sub.sidebar_collapsed;
    let stamp = || chrono::Local::now().format("%Y-%m-%d-%H%M.md").to_string();
    let before = stamp();
    rt_ws.press_cmd('n');
    let rel = active_rel(&rt_ws);
    assert!(rel == before || rel == stamp(), "{rel}");
    assert!(ws_dir.join(&rel).is_file());
    assert!(rt_ws.main_win().sub.session_mode.is_workspace());
    assert!(!rt_ws.main_win().sub.files_panel.has_active_dialog());
    assert_eq!(rt_ws.main_win().sub.sidebar_collapsed, collapsed);
    assert!(rt_ws.element(crate::view::EDITOR_KEY).focused);
    rt_ws.press_key(rune::Key::Text("第一句话".into()));
    assert_eq!(rt_ws.active_text(), "第一句话");
    let first = rt_ws.active_doc();
    rt_ws.press_cmd('n');
    assert_ne!(rel, active_rel(&rt_ws));
    assert_eq!(rt_ws.doc_text(first), "第一句话");
    assert!(rt_ws.active_text().is_empty());
    assert!(rt_ws.main_win().sub.unsaved_prompt.is_none());
}

#[test]
fn workspace_new_note_uses_selected_folder_and_avoids_read_only_default() {
    let mut rt = crate::test_support::TestWorkbench::new()
        .with_file("课程/第一讲.md", "原文")
        .open_markdown("课程/第一讲.md")
        .boot(WORKBENCH_DEFAULT_SIZE, true);
    update_test_settings(&mut rt.state, |s| {
        s.editor.default_markdown_view = pica_settings::MarkdownViewMode::Reading
    });
    let folder = rt.state.workspace.resolve("课程").unwrap();
    rt.main_win_mut().sub.files_panel.set_active(Some(folder));
    rt.press_cmd('n');
    assert!(active_rel(&rt).starts_with("课程/"));
    assert_eq!(
        rt.state.projection(),
        Some(pica_editor::ProjectionPolicy::LiveWysiwyg)
    );
    rt.press_key(rune::Key::Text("新的想法".into()));
    assert_eq!(rt.active_text(), "新的想法");
}

#[test]
fn virtualized_inbox_navigation_dirty_guard_and_historical_empty_file_protection() {
    let inbox = TempDir::new().unwrap();
    let historical_empty = inbox.path().join("historical-empty.md");
    let existing_note = inbox.path().join("existing-idea.md");
    fs::write(&historical_empty, "").unwrap();
    fs::write(&existing_note, "# Existing Idea\n\nKeep me safe.\n").unwrap();

    // Seed 120 total notes to exercise `El::virtual_rows` virtualization smoothly.
    for i in 0..118 {
        fs::write(
            inbox.path().join(format!("bulk-{i:03}.md")),
            format!("# Bulk Note {i:03}\n\nSummary text {i}.\n"),
        )
        .unwrap();
    }

    let mut state = WorkbenchState::open_quick_note_for_tests(inbox.path()).unwrap();
    let inbox_str = inbox.path().to_string_lossy().into_owned();
    update_test_settings(&mut state, |s| {
        s.files.auto_save = AutoSaveMode::Off;
        s.general.inbox_directory = inbox_str;
    });
    let session_placeholder = state
        .workspace
        .document_path(state.active_document().unwrap())
        .unwrap()
        .as_str()
        .to_owned();

    let mut rt = TestRuntime::from_state(state, NOTEBOOK_DEFAULT_SIZE, false);
    assert!(rt.has_key(INBOX_SIDEBAR_KEY));
    assert!(rt.has_key(INBOX_LIST_KEY));
    assert_eq!(rt.main_win().sub.inbox_panel.entries().len(), 121);
    let mounted_rows = rt
        .elements()
        .iter()
        .filter(|el| {
            !el.exiting
                && el
                    .key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("inbox-row-"))
        })
        .count();
    assert!(
        mounted_rows > 0 && mounted_rows <= 50,
        "virtual_rows should mount only visible slice (out of 121), got {mounted_rows}"
    );

    // Click `+ New` when clean creates another note; untouched placeholder still exists until leave.
    let before_count = rt.main_win().sub.inbox_panel.entries().len();
    rt.click_frame(INBOX_NEW_BTN_KEY);
    assert_eq!(
        rt.main_win().sub.inbox_panel.entries().len(),
        before_count + 1
    );
    let second_placeholder = active_rel(&rt);
    assert_ne!(second_placeholder, session_placeholder);

    // Real UI click on a rendered virtual row switches to that Inbox note cleanly.
    let visible_other_key = rt
        .elements()
        .iter()
        .find_map(|el| {
            let key = el.key.as_deref()?;
            (!el.exiting
                && key.starts_with("inbox-row-")
                && key != inbox_row_key(&second_placeholder))
            .then(|| key.to_owned())
        })
        .expect("another visible virtual inbox row");
    rt.click_frame(&visible_other_key);
    assert_eq!(inbox_row_key(&active_rel(&rt)), visible_other_key);

    // Titlebar sidebar toggle collapses & expands Inbox sidebar independently of Workspace sidebar.
    assert!(rt.has_key(crate::window::TITLEBAR_SIDEBAR_KEY));
    rt.click_frame(crate::window::TITLEBAR_SIDEBAR_KEY);
    assert!(rt.main_win().sub.inbox_sidebar_collapsed && !rt.has_key(INBOX_SIDEBAR_KEY));
    rt.click_frame(crate::window::TITLEBAR_SIDEBAR_KEY);
    assert!(!rt.main_win().sub.inbox_sidebar_collapsed && rt.has_key(INBOX_SIDEBAR_KEY));

    // Open the historical 0-byte file via Inbox action.
    open_inbox(&mut rt, "historical-empty.md");
    assert_eq!(active_rel(&rt), "historical-empty.md");
    assert_eq!(
        rt.main_win().sub.inbox_panel.active_rel(),
        Some("historical-empty.md")
    );

    // Dirty guard when switching Inbox notes while active note has unsaved edits.
    open_inbox(&mut rt, "existing-idea.md");
    rt.state.insert_text("Unsaved edit.\n");
    open_inbox(&mut rt, "historical-empty.md");
    assert!(rt.main_win().sub.unsaved_prompt.is_some());

    // Cancel keeps us on `existing-idea.md` with unsaved edit intact.
    rt.click_frame("unsaved-prompt-cancel");
    assert!(rt.main_win().sub.unsaved_prompt.is_none());
    assert_eq!(active_rel(&rt), "existing-idea.md");

    // Retry switch -> Don't Save switches cleanly to `historical-empty.md`.
    open_inbox(&mut rt, "historical-empty.md");
    rt.click_frame("unsaved-prompt-dont-save");
    assert_eq!(active_rel(&rt), "historical-empty.md");

    // Dirty guard Save branch on `Mod+N`: saves edits before creating a new Inbox note.
    open_inbox(&mut rt, "existing-idea.md");
    rt.state.insert_text("Saved via guard.\n");
    rt.press_cmd('n');
    assert!(rt.main_win().sub.unsaved_prompt.is_some());
    rt.click_frame("unsaved-prompt-save");
    assert!(
        fs::read_to_string(&existing_note)
            .unwrap()
            .contains("Saved via guard.")
    );
    let third_placeholder = active_rel(&rt);
    assert_ne!(third_placeholder, "existing-idea.md");

    // Leave Quick Note to Launcher: session-created untouched placeholders are removed,
    // while pre-existing historical 0-byte Inbox file is preserved!
    rt.with_tx(|s, tx| crate::workbench_host::show_workspace_launcher(s, MAIN_WINDOW_KEY, tx));
    assert!(
        historical_empty.is_file(),
        "pre-existing historical empty Inbox file must NEVER be auto-deleted"
    );
    assert!(existing_note.is_file());
    assert!(!inbox.path().join(&session_placeholder).exists());
    assert!(!inbox.path().join(&second_placeholder).exists());
    assert!(!inbox.path().join(&third_placeholder).exists());
}

#[test]
fn media_only_insertion_marks_dirty_protects_placeholder_and_schedules_autosave_recovery() {
    let inbox = TempDir::new().unwrap();
    let rec_dir = TempDir::new().unwrap();
    let mut state = WorkbenchState::open_quick_note_for_tests(inbox.path()).unwrap();
    state.windows.get_mut(MAIN_WINDOW_KEY).unwrap().sub.recovery =
        crate::persistence::RecoveryController::open(rec_dir.path().to_path_buf());
    let inbox_str = inbox.path().to_string_lossy().into_owned();
    update_test_settings(&mut state, |s| {
        s.files.auto_save = AutoSaveMode::AfterDelay;
        s.files.auto_save_delay_ms = 1000;
        s.general.inbox_directory = inbox_str;
    });
    let mut rt = TestRuntime::from_state(state, NOTEBOOK_DEFAULT_SIZE, false);
    let doc_id = rt.active_doc();
    let pane_id = rt.main_win().active_pane_id(doc_id).unwrap();
    let doc_wp = rt.state.workspace.document_path(doc_id).unwrap().clone();
    let note_rel = doc_wp.as_str().to_owned();

    // Import PNG bytes without any keyboard typing.
    let mut imported_ok = false;
    rt.with_tx(|s, _tx| {
        let track = s
            .workspace
            .document_mut(doc_id)
            .and_then(|doc| {
                let sel = doc.pane(pane_id)?.selections().clone();
                Some(doc.track(sel))
            })
            .unwrap();
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        imported_ok = w
            .sub
            .media_import
            .import_png_bytes(
                &s.workspace,
                doc_id,
                pane_id,
                doc_wp.clone(),
                pica_workspace::MANAGED_MEDIA_DIR,
                track,
                MINIMAL_PNG_BYTES.to_vec(),
            )
            .is_ok();
    });
    assert!(imported_ok);
    assert!(rt.main_win().sub.media_import.has_pending_for(doc_id));

    // Poll until background PNG import inserts the Markdown image reference.
    wait_until(5, 15, "clipboard PNG media insertion", || {
        rt.with_tx(|s, tx| {
            let now = tx.clock();
            let _ = crate::workbench_host::poll_all(s, MAIN_WINDOW_KEY, now, tx);
        });
        rt.state
            .document_text(doc_id)
            .is_some_and(|t| t.contains(".pica-assets/images/"))
    });
    assert!(!rt.main_win().sub.media_import.has_pending_for(doc_id));
    assert!(rt.state.workspace.document(doc_id).unwrap().is_dirty());
    // Must be cleared from session_placeholders and queued in both autosave & recovery.
    if let crate::workbench_host::WindowSessionMode::QuickNote {
        session_placeholders,
    } = &rt.main_win().sub.session_mode
    {
        assert!(!session_placeholders.contains(&note_rel));
    } else {
        panic!("expected QuickNote mode");
    }
    assert!(rt.main_win().sub.autosave.has_pending(doc_id));
    assert!(rt.main_win().sub.recovery.has_pending(doc_id));
}

#[test]
fn handoff_guards_preflight_blocking_autosuffix_recovery_cleanup_and_cleanup_warning() {
    let inbox = TempDir::new().unwrap();
    let target_ws = TempDir::new().unwrap();
    fs::write(target_ws.path().join("会议纪要.md"), "# Existing Note\n").unwrap();

    // 1. In-flight media import blocks handoff cleanly.
    let rec_dir = TempDir::new().unwrap();
    let mut state = WorkbenchState::open_quick_note_for_tests(inbox.path()).unwrap();
    state.windows.get_mut(MAIN_WINDOW_KEY).unwrap().sub.recovery =
        crate::persistence::RecoveryController::open(rec_dir.path().to_path_buf());
    let mut rt = TestRuntime::from_state(state, NOTEBOOK_DEFAULT_SIZE, false);
    configure_test_inbox(&mut rt, inbox.path());
    update_test_settings(&mut rt.state, |s| {
        s.files.auto_save = AutoSaveMode::Off;
    });
    rt.state
        .insert_text("# 会议纪要\n\n![missing](missing-photo.png)\n");
    let doc_id = rt.active_doc();
    rt.main_win_mut()
        .sub
        .session_persistence
        .record_recent(target_ws.path().to_path_buf(), RecentKind::Folder);
    rt.with_tx(|s, tx| crate::workbench_host::open_move_to_workspace_modal(s, MAIN_WINDOW_KEY, tx));
    // Synthetic work must invalidate the view just like a real import event.
    let mut fake_job = 0;
    rt.with_tx(|s, _| {
        fake_job = s
            .windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .media_import
            .register_in_flight_for_tests(doc_id);
    });
    assert_eq!(rt.main_win().active_document_id(), Some(doc_id));
    assert!(rt.main_win().sub.media_import.has_pending_for(doc_id));
    assert!(rt.has_key("move-ws-media-in-flight"));
    rt.click_frame("move-ws-confirm");
    assert!(rt.has_key("move-to-workspace-modal"));
    assert!(!target_ws.path().join("会议纪要-2.md").exists());

    // 2. Clear in-flight media -> preflight detects missing-photo.png and refuses BEFORE disk mutation.
    let source_path = rt
        .state
        .workspace
        .absolute(rt.state.workspace.document_path(doc_id).unwrap());
    let before = fs::read(&source_path).unwrap();
    rt.with_tx(|s, _| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .media_import
            .clear_in_flight_for_tests(fake_job);
    });
    assert!(!rt.has_key("move-ws-media-in-flight"));
    rt.click_frame("move-ws-confirm");
    assert!(rt.has_key("move-to-workspace-modal"));
    assert!(rt.has_key("move-ws-blocking-list"));
    assert!(
        !rt.main_win()
            .sub
            .move_to_workspace_modal
            .as_ref()
            .unwrap()
            .blocking_issues
            .is_empty()
    );
    assert!(!target_ws.path().join("会议纪要-2.md").exists());

    assert_eq!(fs::read(&source_path).unwrap(), before);
    assert!(rt.state.document_is_dirty(doc_id).unwrap());
    // 3. Fix missing image, record a crash-recovery draft, and confirm handoff with AutoSuffix.
    rt.state.route(MAIN_WINDOW_KEY, |w| {
        let len = w.document_text(doc_id).unwrap().len();
        w.select_buffer_range(
            pica_buffer::BufferOffset::new(0)..pica_buffer::BufferOffset::new(len),
            false,
        );
        w.insert_text("# 会议纪要\n\n干净正文。\n");
    });
    let src_wp = rt.state.workspace.document_path(doc_id).unwrap().clone();
    let src_root = rt.state.workspace.root().to_path_buf();
    rt.with_tx(|s, _tx| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        let now = std::time::Instant::now();
        w.sub.recovery.schedule(doc_id, now);
        w.sub
            .recovery
            .flush_due(&s.workspace, now + Duration::from_secs(10));
    });
    wait_until(
        5,
        100,
        "recovery draft persisted on disk before handoff",
        || {
            !pica_workspace::RecoveryStore::new(rec_dir.path().to_path_buf())
                .scan()
                .unwrap()
                .drafts
                .is_empty()
        },
    );
    rt.click_frame("move-ws-open-target");
    assert!(
        !rt.main_win()
            .sub
            .move_to_workspace_modal
            .as_ref()
            .unwrap()
            .open_target
    );
    rt.click_frame("move-ws-confirm");

    if let Some(modal) = &rt.main_win().sub.move_to_workspace_modal {
        panic!(
            "handoff failed: {:?}, issues={:?}, target={:?}, saving={}, media={}, active={:?}",
            modal.error,
            modal.blocking_issues,
            modal.target_workspace,
            rt.state.workspace.is_saving(doc_id),
            rt.main_win().sub.media_import.has_pending_for(doc_id),
            rt.main_win().active_document_id()
        );
    }
    assert!(!rt.has_key("move-to-workspace-modal"));
    assert_eq!(
        fs::read_to_string(target_ws.path().join("会议纪要-2.md")).unwrap(),
        "# 会议纪要\n\n干净正文。\n"
    );
    assert_eq!(
        fs::read_to_string(target_ws.path().join("会议纪要.md")).unwrap(),
        "# Existing Note\n"
    );
    assert!(!inbox.path().join(src_wp.as_str()).exists());
    // Source recovery draft must be discarded from disk.
    wait_until(
        5,
        100,
        "source note recovery draft discarded after handoff",
        || {
            pica_workspace::RecoveryStore::new(rec_dir.path().to_path_buf())
                .scan()
                .unwrap()
                .drafts
                .iter()
                .all(|d| !(d.workspace == src_root && d.path == src_wp))
        },
    );
    // Toast reports actual AutoSuffix destination path (`会议纪要-2.md`).
    let toast_title = rt
        .main_win()
        .sub
        .toasts
        .latest()
        .map(|t| t.title.clone())
        .unwrap_or_default();
    assert!(
        toast_title.contains("会议纪要-2.md"),
        "expected toast with actual suffixed path, got {toast_title:?}"
    );

    // 4. Injected source cleanup failure surfaces Warning toast + Notification Center warning
    //    (NEVER a clean success toast).
    let mut rt_warn = TestRuntime::from_state(
        WorkbenchState::open_quick_note_for_tests(inbox.path()).unwrap(),
        NOTEBOOK_DEFAULT_SIZE,
        false,
    );
    configure_test_inbox(&mut rt_warn, inbox.path());
    rt_warn.state.insert_text("# 清理失败告警测试\n\nBody.\n");
    rt_warn
        .main_win_mut()
        .sub
        .session_persistence
        .record_recent(target_ws.path().to_path_buf(), RecentKind::Folder);
    rt_warn.with_tx(|s, tx| {
        crate::workbench_host::open_move_to_workspace_modal(s, MAIN_WINDOW_KEY, tx);
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .move_to_workspace_modal
            .as_mut()
            .unwrap()
            .open_target = false;
        let fail_cleanup = |stage: &HandoffStage| -> std::io::Result<()> {
            if matches!(stage, HandoffStage::DeleteSourceNote) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "simulated source delete denied",
                ));
            }
            Ok(())
        };
        crate::workbench_host::confirm_move_to_workspace_with_hook(
            s,
            MAIN_WINDOW_KEY,
            Some(&fail_cleanup),
            tx,
        );
    });
    assert!(target_ws.path().join("清理失败告警测试.md").is_file());
    let last_toast = rt_warn
        .main_win()
        .sub
        .toasts
        .latest()
        .expect("warning toast present");
    assert_eq!(last_toast.severity, ToastSeverity::Warning);
    assert!(last_toast.title.contains("清理失败告警测试.md"));
    assert!(last_toast.title.contains("simulated source delete denied"));
    assert!(
        rt_warn
            .main_win()
            .sub
            .notifications
            .entries()
            .iter()
            .any(|n| n.severity() == pica_workbench::NoticeSeverity::Warning
                && n.detail().contains("simulated source delete denied"))
    );
}

#[test]
fn inbox_uses_live_title_through_further_edits_and_stale_disk_refresh() {
    let inbox = TempDir::new().unwrap();
    let mut state = WorkbenchState::open_quick_note_for_tests(inbox.path()).unwrap();
    update_test_settings(&mut state, |s| s.files.auto_save = AutoSaveMode::Off);
    let mut rt = TestRuntime::from_state_strict(state, NOTEBOOK_DEFAULT_SIZE, false);
    let rel = active_rel(&rt);
    let key = format!("inbox-title-{}", inbox_row_key(&rel));
    rt.with_tx(|s, _| assert!(s.insert_text("# 实验记录")));
    rt.settle();
    assert_eq!(rt.element(&key).text.as_deref(), Some("实验记录"));
    rt.with_tx(|s, _| {
        assert!(s.insert_text(" 2 🌊\n\n![小鼠训练曲线](.pica-assets/images/hash.png)\n"))
    });
    rt.settle();
    assert_eq!(rt.element(&key).text.as_deref(), Some("实验记录 2 🌊"));
    rt.with_tx(|s, _| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .inbox_panel
            .refresh_sync(inbox.path())
    });
    rt.settle();
    assert_eq!(rt.element(&key).text.as_deref(), Some("实验记录 2 🌊"));
    assert!(fs::read(inbox.path().join(&rel)).unwrap().is_empty());
    let subtitle = format!("inbox-preview-{}", inbox_row_key(&rel));
    assert_eq!(rt.element(&subtitle).text.as_deref(), Some("小鼠训练曲线"));
    assert!(!rt.has_text(&tr("inbox.empty_note_preview")));
}
