use std::cell::Cell;
use std::rc::Rc;

use pica_workbench::plugins::ids::{DOCUMENT_EXPORT, SITE_PUBLISHING};
use pica_workspace::WorkspaceSession;
use rune::{Cx, Env, Key, KeyEvent, Mods, PathAction, PathRequest, Runtime};
use rune_kit::root;

use super::*;
use crate::test_support::open_workspace_session;

fn settle<S: 'static>(rt: &mut Runtime<S>) {
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
}

fn open_test_docs() -> (tempfile::TempDir, WorkspaceSession, DocumentId, DocumentId) {
    let (dir, mut session) =
        open_workspace_session(&[("alpha.md", "# Alpha"), ("中文🙂.md", "# 你好")]);
    let p1 = session.resolve("alpha.md").expect("p1");
    let p2 = session.resolve("中文🙂.md").expect("p2");
    let d1 = session.open_document(&p1).expect("d1");
    let d2 = session.open_document(&p2).expect("d2");
    (dir, session, d1, d2)
}

#[test]
fn task_lifecycle_cancel_isolation_and_drop_cleanup() {
    let cancel_import_hits = Rc::new(Cell::new(0_usize));
    let cancel_other_hits = Rc::new(Cell::new(0_usize));

    {
        let mut host = TaskCenterHost::new();
        let publish = host.begin(TaskKind::Publish, Scope::Workspace, "笔记站点 🙂");
        let import = host.begin(TaskKind::Import, Scope::Workspace, "媒体导入");
        let search = host.begin(TaskKind::Search, Scope::Workspace, "Search");

        let publish_waiting = host
            .enter(
                publish,
                Phase::WaitingForConfirmation,
                TaskProgress::Indeterminate,
                None,
            )
            .expect("publish waiting");
        let c1 = Rc::clone(&cancel_import_hits);
        let import_running = host
            .enter(
                import,
                Phase::Running,
                TaskProgress::Import {
                    file: "录音.wav".to_owned(),
                    files_done: 1,
                    files_total: 2,
                    bytes_done: 768,
                    bytes_total: 1024,
                },
                Some(Box::new(move || c1.set(c1.get() + 1))),
            )
            .expect("import running");
        let c2 = Rc::clone(&cancel_other_hits);
        let _search_running = host
            .enter(
                search,
                Phase::Running,
                TaskProgress::Label("tasks.discover"),
                Some(Box::new(move || c2.set(c2.get() + 1))),
            )
            .expect("search running");

        assert_eq!(host.active_count(), 3);
        assert!(host.cancel(import_running.id));
        assert_eq!(cancel_import_hits.get(), 1);
        assert!(!host.cancel(import_running.id));
        assert_eq!(cancel_import_hits.get(), 1);
        assert_eq!(host.active()[0].token, publish_waiting);
        assert_eq!(host.active()[0].phase, Phase::WaitingForConfirmation);
        assert_eq!(host.active()[1].phase, Phase::Cancelling);
        assert_eq!(host.active()[2].phase, Phase::Running);
        assert_eq!(cancel_other_hits.get(), 0);

        assert!(!host.finish(import, Completion::Failed, "stale", vec![], []));
        assert!(host.finish(
            import_running,
            Completion::Cancelled,
            "已保留完成的文件",
            vec![],
            [],
        ));
        assert_eq!(host.active_count(), 2);
        assert_eq!(host.history().len(), 1);
        assert_eq!(
            host.history()[0].phase,
            Phase::Finished(Completion::Cancelled)
        );
    }

    // Dropping the host cancels any still-running background worker.
    assert_eq!(cancel_other_hits.get(), 1);
}

#[test]
fn plugin_retirement_cancels_running_and_finishes_waiting_tasks_only_for_that_plugin() {
    let mut host = TaskCenterHost::new();
    let pub_cancelled = Rc::new(Cell::new(0_usize));
    let exp_cancelled = Rc::new(Cell::new(0_usize));

    let pub_confirm = host.begin(TaskKind::Publish, Scope::Plugin(SITE_PUBLISHING), "Confirm");
    let pub_confirm = host
        .enter(
            pub_confirm,
            Phase::WaitingForConfirmation,
            TaskProgress::Indeterminate,
            None,
        )
        .expect("confirm");
    let pub_run = host.begin(TaskKind::Publish, Scope::Plugin(SITE_PUBLISHING), "Upload");
    let pc = Rc::clone(&pub_cancelled);
    let pub_run = host
        .enter(
            pub_run,
            Phase::Running,
            TaskProgress::Label("publish_progress.upload"),
            Some(Box::new(move || pc.set(pc.get() + 1))),
        )
        .expect("run");

    let exp_run = host.begin(
        TaskKind::Export,
        Scope::Plugin(DOCUMENT_EXPORT),
        "Export PDF",
    );
    let ec = Rc::clone(&exp_cancelled);
    let exp_run = host
        .enter(
            exp_run,
            Phase::Running,
            TaskProgress::Label("export.task_converting"),
            Some(Box::new(move || ec.set(ec.get() + 1))),
        )
        .expect("exp");
    let ws_task = host.begin(TaskKind::Index, Scope::Workspace, "Index");

    assert_eq!(host.retire_plugin(SITE_PUBLISHING), 2);
    assert_eq!(pub_cancelled.get(), 1);
    assert_eq!(exp_cancelled.get(), 0);
    assert!(
        host.history()
            .iter()
            .any(|t| t.token == pub_confirm && t.phase == Phase::Finished(Completion::Cancelled))
    );
    assert!(
        host.active()
            .iter()
            .any(|t| t.token == pub_run && t.phase == Phase::Cancelling)
    );
    assert!(
        host.active()
            .iter()
            .any(|t| t.token == exp_run && t.phase == Phase::Running)
    );
    assert!(host.active().iter().any(|t| t.token == ws_task));
}

#[test]
fn attention_dot_follows_notable_and_failure_rules_and_clears_on_open() {
    let mut host = TaskCenterHost::new();

    let search = host.begin(TaskKind::Search, Scope::Workspace, "Search");
    assert!(host.finish(search, Completion::Succeeded, "", vec![], []));
    assert!(!host.attention());

    let check = host.begin(TaskKind::Check, Scope::Workspace, "Check");
    assert!(host.finish(check, Completion::Failed, "Lint crash", vec![], []));
    assert!(host.attention());

    host.set_open(true);
    assert!(!host.attention());
    let exp_open = host.begin(TaskKind::Export, Scope::Workspace, "notes.pdf");
    assert!(host.finish(
        exp_open,
        Completion::Succeeded,
        "",
        vec![],
        [TaskActionPayload::reveal(PathBuf::from("/tmp/notes.pdf"))],
    ));
    assert!(!host.attention());

    host.set_open(false);
    for kind in [
        TaskKind::Export,
        TaskKind::SiteExport,
        TaskKind::Publish,
        TaskKind::Import,
    ] {
        let tok = host.begin(kind, Scope::Workspace, "Job");
        assert!(host.finish(tok, Completion::Succeeded, "", vec![], []));
        assert!(host.attention(), "expected attention for {kind:?}");
        host.toggle_open();
        assert!(!host.attention());
        host.toggle_open();
    }
}

#[test]
fn toast_stack_auto_dismisses_pauses_on_hover_and_emits_reveal_action() {
    struct App {
        toasts: ToastHost,
        now: f64,
        actions: Vec<ResultAction>,
    }

    fn view(s: &App, _: &mut Cx<App>) -> El {
        let theme = WorkbenchTheme::new(true);
        let overlay = s.toasts.view(
            theme,
            s.now,
            |app: &mut App| &mut app.toasts,
            |app: &mut App, action, tx| {
                let _ = action.execute_platform(tx);
                app.actions.push(action);
            },
        );
        root(col().w_full().h_full(), [overlay])
    }

    let mut rt = Runtime::new(
        App {
            toasts: ToastHost::new(),
            now: 0.0,
            actions: Vec::new(),
        },
        view,
        (800.0, 500.0),
        Env::new(true, 1.0),
    );
    settle(&mut rt);

    rt.update(|s, tx| {
        s.toasts.push_with_action(
            ToastSeverity::Success,
            "Exported revision 3 to /tmp/周报🙂.pdf",
            None,
            TaskActionPayload::reveal(PathBuf::from("/tmp/周报🙂.pdf")),
            0.0,
            Some(tx),
        );
    });
    settle(&mut rt);
    assert_eq!(rt.state.toasts.len(), 1);
    assert_eq!(rt.state.toasts.next_due(), Some(ACTION_TOAST_SECS));

    rt.update(|s, tx| {
        s.now = 2.0;
        s.toasts.set_hovered(true, 2.0, Some(tx));
        s.now = 20.0;
        assert!(!s.toasts.poll(20.0, tx));
    });
    assert_eq!(rt.state.toasts.len(), 1);

    let reveal_label = tr("export.reveal");
    let btn = rt
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref() == Some(reveal_label.as_str()))
        .expect("reveal button text");
    let cx = btn.target[0] + btn.target[2] * 0.5;
    let cy = btn.target[1] + btn.target[3] * 0.5;
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    settle(&mut rt);

    assert!(rt.state.toasts.is_empty());
    assert_eq!(
        rt.state.actions,
        vec![ResultAction::RevealPath(PathBuf::from("/tmp/周报🙂.pdf"))]
    );
    assert_eq!(
        rt.take_path_requests(),
        vec![PathRequest {
            path: PathBuf::from("/tmp/周报🙂.pdf"),
            action: PathAction::Reveal,
        }]
    );

    rt.update(|s, tx| {
        s.now = 30.0;
        s.toasts.push_info("Saved", 30.0, Some(tx));
    });
    assert_eq!(rt.state.toasts.len(), 1);
    rt.update(|s, tx| {
        s.now = 30.0 + DEFAULT_TOAST_SECS + 0.1;
        assert!(s.toasts.poll(s.now, tx));
    });
    assert!(rt.state.toasts.is_empty());
}

#[test]
fn result_action_blocks_unsafe_external_urls() {
    let mut rt = Runtime::new((), |_, _| el(), (100.0, 100.0), Env::new(true, 1.0));
    rt.frame(0.0);

    let mut results = Vec::new();
    rt.update(|_, tx| {
        results.push(
            ResultAction::OpenUrl("https://example.com/docs".to_owned()).execute_platform(tx),
        );
        results.push(ResultAction::OpenUrl("javascript:alert(1)".to_owned()).execute_platform(tx));
        results.push(ResultAction::OpenUrl("file:///etc/passwd".to_owned()).execute_platform(tx));
    });
    assert_eq!(results[0], Ok(true));
    assert!(results[1].is_err());
    assert!(results[2].is_err());
    assert_eq!(rt.take_url_requests(), vec!["https://example.com/docs"]);
}

#[test]
fn notification_center_dedups_guards_generations_and_prioritizes_severity() {
    let (_dir, _session, d1, d2) = open_test_docs();
    let mut center = NotificationCenterHost::new();

    assert!(!center.toggle());

    let g1 = center.show_document(NoticeDraft::document(
        d1,
        NoticeKind::Save,
        NoticeSeverity::Error,
        "目录🚀/中文🙂.md".to_owned(),
        "保存失败：磁盘已满 🙂".to_owned(),
        "no space left on device".to_owned(),
    ));
    let g1_dup = center.show_document(NoticeDraft::document(
        d1,
        NoticeKind::Save,
        NoticeSeverity::Error,
        "目录🚀/中文🙂.md".to_owned(),
        "保存失败：磁盘已满 🙂".to_owned(),
        "no space left on device".to_owned(),
    ));
    assert_eq!(g1, g1_dup);
    assert_eq!(center.len(), 1);

    let g2 = center.show_document(NoticeDraft::document(
        d1,
        NoticeKind::Save,
        NoticeSeverity::Error,
        "目录🚀/中文🙂.md".to_owned(),
        "权限不足".to_owned(),
        "permission denied".to_owned(),
    ));
    assert_ne!(g1, g2);
    assert!(!center.clear_for(d1, NoticeKind::Save, g1));
    assert_eq!(center.len(), 1);

    let g_info = center.show_notice("Saved alpha.md");
    let _g_warn = center.show_document(NoticeDraft::document(
        d2,
        NoticeKind::Conflict,
        NoticeSeverity::Warning,
        "alpha.md".to_owned(),
        "Disk changed".to_owned(),
        "Disk changed".to_owned(),
    ));
    assert_eq!(center.prominent().expect("prominent").generation(), g2);
    assert_eq!(
        center.entries()[0].clipboard_text(),
        "权限不足\n目录🚀/中文🙂.md\npermission denied"
    );

    assert!(center.clear_for(d1, NoticeKind::Save, g2));
    assert!(center.toggle());
    assert!(center.is_open());
    assert!(center.dismiss(g_info));
    assert!(center.is_open());
    assert!(center.clear_all());
    assert!(center.is_empty());
    assert!(!center.is_open());
}

#[test]
fn badge_cap_compact_threshold_and_import_percent_math() {
    assert_eq!(format_badge_count(0), "0");
    assert_eq!(format_badge_count(1), "1");
    assert_eq!(format_badge_count(99), "99");
    assert_eq!(format_badge_count(100), "99+");
    assert_eq!(format_badge_count(12_345), "99+");

    assert!(is_compact_status_bar(719.9));
    assert!(!is_compact_status_bar(720.0));
    assert!(!is_compact_status_bar(1280.0));

    assert_eq!(import_percent(768, 1024), Some(75));
    assert_eq!(import_percent(5, 0), None);
    assert_eq!(import_percent(9, 8), Some(100));
    assert_eq!(import_percent(u64::MAX / 2 + 1, u64::MAX), Some(50));
}

#[test]
fn status_bar_renders_compact_wide_popovers_and_clipboard_details_in_headless_runtime() {
    let (_dir, _session, d1, _d2) = open_test_docs();
    let clip = rune::clipboard::memory();

    struct App {
        props: StatusBarProps,
        tasks: TaskCenterHost,
        notices: NotificationCenterHost,
        actions: Vec<StatusAction>,
    }

    fn view(s: &App, _: &mut Cx<App>) -> El {
        let theme = WorkbenchTheme::new(false);
        let mut overlays = Vec::new();
        let dispatch = |app: &mut App, action: StatusAction, _tx: &mut rune::Tx| {
            match &action {
                StatusAction::ToggleTaskCenter => {
                    app.tasks.toggle_open();
                }
                StatusAction::CloseTaskCenter => {
                    app.tasks.set_open(false);
                }
                StatusAction::ToggleNotificationCenter => {
                    app.notices.toggle();
                }
                StatusAction::CloseNotificationCenter => {
                    app.notices.set_open(false);
                }
                StatusAction::ToggleTaskDetails(id) => {
                    app.tasks.toggle_expanded(*id);
                }
                StatusAction::DismissTask(id) => {
                    app.tasks.dismiss_task(*id);
                }
                StatusAction::ClearCompletedTasks => {
                    app.tasks.clear_completed();
                }
                StatusAction::DismissNotice(gen_id) => {
                    app.notices.dismiss(*gen_id);
                }
                StatusAction::ClearAllNotices => {
                    app.notices.clear_all();
                }
                _ => {}
            }
            app.actions.push(action);
        };
        let bar = status_bar_view(
            &s.props,
            &s.tasks,
            &s.notices,
            theme,
            &mut overlays,
            dispatch,
        );
        let content = if s.tasks.is_open() {
            task_center_view(&s.tasks, theme, dispatch)
        } else {
            el()
        };
        root(
            col()
                .w_full()
                .h_full()
                .child(el().grow(1.0).min_h(0.).child(content))
                .child(bar),
            overlays,
        )
    }

    let mut plugins = PluginSettings::new();
    plugins.set_enabled(MARKDOWN_CHECKS, true);
    plugins.set_enabled(AGENT_REVIEW, true);
    plugins.set_enabled(FEISHU, true);

    let rope = Rope::from("第一行\n你好😀世界");
    let target =
        ActiveTargetStatus::from_editor_rope(&rope, BufferOffset::new("第一行\n你好😀".len()));

    let mut tasks = TaskCenterHost::new();
    let fail_tok = tasks.begin(TaskKind::Publish, Scope::Workspace, "Docs site");
    assert!(tasks.finish(
        fail_tok,
        Completion::Failed,
        "Publish failed",
        vec!["Old site still live".to_owned()],
        [],
    ));

    let mut notices = NotificationCenterHost::new();
    let n_gen = notices.show_document(NoticeDraft::document(
        d1,
        NoticeKind::Save,
        NoticeSeverity::Error,
        "notes/周记.md".to_owned(),
        "Save failed".to_owned(),
        "Disk full".to_owned(),
    ));

    let mut rt = Runtime::new(
        App {
            props: StatusBarProps {
                viewport_width: 1024.0,
                document_save: None,
                saved_elapsed: None,
                compact_writing: false,
                actions_visible: false,
                tasks_reachable: false,
                plugins,
                problem_count: 150,
                review_pending_count: 120,
                agent_read_only: false,
                feishu_status: Some(FeishuSyncBadge::LocalChanges),
                target: Some(target),
                input_modality: None,
            },
            tasks,
            notices,
            actions: Vec::new(),
        },
        view,
        (1024.0, 500.0),
        Env::new(false, 1.0),
    );
    rt.use_clipboard(&clip);
    settle(&mut rt);

    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(texts.iter().any(|t| t == "99+"));
    assert!(texts.iter().any(|t| t == &tr("panels.problems")));
    assert!(texts.iter().any(|t| t == &tr("status.review_short")));
    assert!(texts.iter().any(|t| t.contains('2') && t.contains('4')));
    assert!(rt.find(STATUS_FEISHU_KEY).is_some());
    assert!(rt.find(STATUS_TASKS_ATTENTION_KEY).is_some());

    // Compact < 720px hides short words while keeping the 99+ badge count.
    rt.update(|s, _| s.props.viewport_width = 640.0);
    settle(&mut rt);
    let compact_texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(compact_texts.iter().any(|t| t == "99+"));
    assert!(!compact_texts.iter().any(|t| t == &tr("panels.problems")));
    assert!(
        !compact_texts
            .iter()
            .any(|t| t == &tr("status.review_short"))
    );

    // Open Task Center page, expand details, copy details, then dismiss with Escape.
    rt.click(STATUS_TASKS_KEY);
    settle(&mut rt);
    assert!(rt.state.tasks.is_open());
    assert!(!rt.state.tasks.attention());
    assert!(rt.find(TASK_PAGE_KEY).is_some());
    rt.click(&format!("task-details-toggle-{}", fail_tok.id.0));
    settle(&mut rt);
    rt.click(&format!("task-copy-details-{}", fail_tok.id.0));
    settle(&mut rt);
    assert_eq!(
        clip.text().map(|s| s.as_str().to_owned()),
        Some("Publish failed\nOld site still live".to_owned())
    );
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Mods::default(),
    });
    settle(&mut rt);
    assert!(!rt.state.tasks.is_open());

    // Open Notification Center popover, copy notice details, dismiss last notice.
    rt.click(STATUS_NOTICE_KEY);
    settle(&mut rt);
    assert!(rt.state.notices.is_open());
    assert!(rt.find(NOTICE_POPOVER_KEY).is_some());
    rt.click(&format!("notice-copy-{n_gen}"));
    settle(&mut rt);
    assert_eq!(
        clip.text().map(|s| s.as_str().to_owned()),
        Some("Save failed\nnotes/周记.md\nDisk full".to_owned())
    );
    rt.click(&format!("notice-dismiss-{n_gen}"));
    settle(&mut rt);
    assert!(rt.state.notices.is_empty());
    assert!(!rt.state.notices.is_open());

    // PDF status renders separate Page X / Y (Go to page) and Z% (Cycle zoom) buttons.
    rt.update(|s, _| {
        s.props.target = Some(ActiveTargetStatus::Pdf(PdfStatusInfo {
            page: 3,
            page_count: 12,
            zoom: PdfZoomDisplay::Percent(125),
        }));
    });
    settle(&mut rt);
    let pdf_texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(
        pdf_texts
            .iter()
            .any(|t| t.contains('3') && t.contains("12"))
    );
    assert!(pdf_texts.iter().any(|t| t.contains("125%")));
    rt.click(STATUS_PDF_KEY);
    settle(&mut rt);
    assert!(rt.state.actions.contains(&StatusAction::OpenPdfGoToPage));
    rt.click(STATUS_PDF_ZOOM_KEY);
    settle(&mut rt);
    assert!(rt.state.actions.contains(&StatusAction::CyclePdfZoom));

    // Media target renders localized media kind badge.
    rt.update(|s, _| s.props.target = Some(ActiveTargetStatus::Media(MediaKind::Audio)));
    settle(&mut rt);
    assert!(rt.find(STATUS_MEDIA_KEY).is_some());
}

#[test]
fn task_center_three_state_lifecycle_dismiss_clear_and_auto_clean_on_close() {
    let mut host = TaskCenterHost::new();

    // State 1: Running task.
    let running = host.begin(TaskKind::Export, Scope::Workspace, "Exporting PDF");
    let running = host
        .enter(
            running,
            Phase::Running,
            TaskProgress::Indeterminate,
            Some(Box::new(|| {})),
        )
        .expect("enter running");
    assert_eq!(host.active_count(), 1);
    assert_eq!(host.unread_count(), 0);
    // Active task cannot be dismissed as completed.
    assert!(!host.dismiss_task(running.id));

    // State 2: Task completes while Task Center is closed -> Completed · Unread.
    let backup = host.begin(TaskKind::Sync, Scope::Workspace, "Local backup");
    assert!(host.finish(backup, Completion::Succeeded, "Done", vec![], []));
    let pub_task = host.begin(TaskKind::Publish, Scope::Workspace, "Publish site");
    assert!(host.finish(pub_task, Completion::Failed, "Network error", vec![], []));
    assert_eq!(host.unread_count(), 2);
    assert!(host.attention());
    assert!(host.has_unread_failed());
    assert_eq!(host.history().len(), 2);

    // Opening Task Center transitions unread items into the active review session:
    // status bar indicator clears, items remain visible & flagged unread during review.
    host.set_open(true);
    assert!(!host.attention());
    assert_eq!(host.unread_count(), 0);
    assert_eq!(host.history().len(), 2);
    assert!(host.is_unread_in_view(backup.id));
    assert!(host.is_unread_in_view(pub_task.id));

    // Individual dismiss removes only that single completed task immediately.
    assert!(host.dismiss_task(backup.id));
    assert_eq!(host.history().len(), 1);
    assert_eq!(host.history()[0].token.id, pub_task.id);

    // State 3: Closing Task Center auto-cleans reviewed completed tasks while
    // preserving active running tasks.
    host.set_open(false);
    assert!(
        host.history().is_empty(),
        "reviewed completed task must be auto-cleaned when popover closes"
    );
    assert_eq!(
        host.active_count(),
        1,
        "running task must remain active when popover closes"
    );

    // Task completing while popover is ALREADY open stays visible during that
    // session and auto-cleans upon closing.
    host.set_open(true);
    assert!(host.finish(running, Completion::Succeeded, "PDF ready", vec![], []));
    assert_eq!(host.history().len(), 1);
    assert_eq!(host.unread_count(), 0);
    host.set_open(false);
    assert!(host.history().is_empty());

    // Header Clear immediately removes all completed tasks while leaving running tasks intact.
    let still_running = host.begin(TaskKind::SiteExport, Scope::Workspace, "Build site");
    let done_a = host.begin(TaskKind::Export, Scope::Workspace, "A.pdf");
    let done_b = host.begin(TaskKind::Import, Scope::Workspace, "B.png");
    assert!(host.finish(done_a, Completion::Succeeded, "", vec![], []));
    assert!(host.finish(done_b, Completion::Succeeded, "", vec![], []));
    assert_eq!(host.clear_completed(), 2);
    assert!(host.history().is_empty());
    assert_eq!(host.unread_count(), 0);
    assert!(!host.attention());
    assert_eq!(host.active_count(), 1);
    assert_eq!(host.active()[0].token.id, still_running.id);
}

#[test]
fn task_center_page_dismiss_and_clear_buttons_work_in_headless_runtime() {
    struct App {
        props: StatusBarProps,
        tasks: TaskCenterHost,
        notices: NotificationCenterHost,
    }

    fn view(s: &App, _: &mut Cx<App>) -> El {
        let theme = WorkbenchTheme::new(true);
        let mut overlays = Vec::new();
        let dispatch = |app: &mut App, action: StatusAction, _tx: &mut rune::Tx| match action {
            StatusAction::ToggleTaskCenter => {
                app.tasks.toggle_open();
            }
            StatusAction::CloseTaskCenter => {
                app.tasks.set_open(false);
            }
            StatusAction::DismissTask(id) => {
                app.tasks.dismiss_task(id);
            }
            StatusAction::ClearCompletedTasks => {
                app.tasks.clear_completed();
            }
            _ => {}
        };
        let bar = status_bar_view(
            &s.props,
            &s.tasks,
            &s.notices,
            theme,
            &mut overlays,
            dispatch,
        );
        let content = if s.tasks.is_open() {
            task_center_view(&s.tasks, theme, dispatch)
        } else {
            el()
        };
        root(
            col()
                .w_full()
                .h_full()
                .child(el().grow(1.0).min_h(0.).child(content))
                .child(bar),
            overlays,
        )
    }

    let mut tasks = TaskCenterHost::new();
    let t1 = tasks.begin(TaskKind::Sync, Scope::Workspace, "Backup #1");
    let t2 = tasks.begin(TaskKind::Export, Scope::Workspace, "Export #2");
    assert!(tasks.finish(t1, Completion::Succeeded, "OK", vec![], []));
    assert!(tasks.finish(t2, Completion::Succeeded, "OK", vec![], []));

    let mut rt = Runtime::new(
        App {
            props: StatusBarProps::default(),
            tasks,
            notices: NotificationCenterHost::new(),
        },
        view,
        (900.0, 500.0),
        Env::new(true, 1.0),
    );
    settle(&mut rt);

    // Unread indicator is lit before opening.
    assert!(rt.find(STATUS_TASKS_ATTENTION_KEY).is_some());
    assert_eq!(rt.state.tasks.unread_count(), 2);

    // Open Task Center -> both completed tasks visible with dismiss buttons + Clear button.
    rt.click(STATUS_TASKS_KEY);
    settle(&mut rt);
    assert!(rt.find(&format!("task-dismiss-{}", t1.id.0)).is_some());
    assert!(rt.find(&format!("task-dismiss-{}", t2.id.0)).is_some());
    assert!(rt.find("task-center-clear-completed").is_some());

    // Dismiss one task via its × button.
    rt.click(&format!("task-dismiss-{}", t1.id.0));
    settle(&mut rt);
    assert_eq!(rt.state.tasks.history().len(), 1);
    assert!(rt.find(&format!("task-dismiss-{}", t1.id.0)).is_none());
    assert!(rt.find(&format!("task-dismiss-{}", t2.id.0)).is_some());

    // Task Center Tab has zero in-page close button (D1); Escape / tab bar closes it.
    assert!(rt.find("task-center-close").is_none());
    rt.key(rune::KeyEvent::from(rune::Key::Escape));
    settle(&mut rt);
    assert!(!rt.state.tasks.is_open());
    assert!(rt.state.tasks.history().is_empty());
    assert!(rt.find(STATUS_TASKS_ATTENTION_KEY).is_none());
}

#[test]
fn status_bar_save_indicator_shows_circular_badge_states_timer_and_click_to_save() {
    use super::SavedElapsedBucket;

    struct App {
        save: SaveIndicatorKind,
        elapsed: Option<SavedElapsedBucket>,
        saved_clicks: usize,
        tasks: TaskCenterHost,
        notices: NotificationCenterHost,
    }
    fn view(state: &App, _: &mut Cx<App>) -> El {
        let mut overlays = Vec::new();
        let props = StatusBarProps {
            document_save: Some(state.save),
            saved_elapsed: state.elapsed,
            ..StatusBarProps::default()
        };
        status_bar_view(
            &props,
            &state.tasks,
            &state.notices,
            WorkbenchTheme::new(true),
            &mut overlays,
            |s: &mut App, action, _| {
                if action == StatusAction::SaveActiveDocument {
                    s.saved_clicks += 1;
                }
            },
        )
    }

    let mut rt = Runtime::new(
        App {
            save: SaveIndicatorKind::Saved,
            elapsed: Some(SavedElapsedBucket::JustNow),
            saved_clicks: 0,
            tasks: TaskCenterHost::new(),
            notices: NotificationCenterHost::new(),
        },
        view,
        (900.0, 200.0),
        Env::new(true, 1.0),
    );
    settle(&mut rt);

    // 1. Saved state: green circular checkmark badge + "Saved · just now" elapsed readout.
    let saved_el = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("status-document-label"))
        .expect("saved indicator mounted");
    assert_eq!(
        saved_el.label.as_deref(),
        Some(tr("save_state.saved_just_now").as_str())
    );
    let badge_circle = rt
        .elements()
        .into_iter()
        .find(|e| e.path.starts_with(&saved_el.path) && e.fill.g > e.fill.r && e.fill.g > e.fill.b)
        .expect("saved badge must render a green circular background");
    assert!(
        (badge_circle.rect[2] - 14.0).abs() <= 0.5 && (badge_circle.rect[3] - 14.0).abs() <= 0.5
    );

    // 2. Elapsed timer bucket updates cleanly (minutes / hours).
    rt.update(|s, _| s.elapsed = Some(SavedElapsedBucket::Minutes(3)));
    settle(&mut rt);
    assert!(
        rt.elements().iter().any(|e| e.text.as_deref()
            == Some(tr_fmt!("save_state.saved_mins_ago", count => 3).as_str()))
    );
    assert_eq!(
        SavedElapsedBucket::from_elapsed(59.9),
        SavedElapsedBucket::JustNow
    );
    assert_eq!(
        SavedElapsedBucket::from_elapsed(60.0),
        SavedElapsedBucket::Minutes(1)
    );
    assert_eq!(
        SavedElapsedBucket::from_elapsed(7200.0),
        SavedElapsedBucket::Hours(2)
    );

    // 3. Saving state: matching circular badge + "Saving…" label.
    rt.update(|s, _| s.save = SaveIndicatorKind::Saving);
    settle(&mut rt);
    let saving_el = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("status-document-label"))
        .expect("saving indicator mounted");
    assert_eq!(
        saving_el.label.as_deref(),
        Some(tr("save_state.saving").as_str())
    );

    // 4. Unsaved state: matching circular badge + clickable button triggering SaveActiveDocument.
    rt.update(|s, _| s.save = SaveIndicatorKind::Unsaved);
    settle(&mut rt);
    let dirty_el = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("status-document-label"))
        .expect("unsaved indicator mounted");
    assert_eq!(dirty_el.role, "button");
    rt.click("status-document-label");
    settle(&mut rt);
    assert_eq!(rt.state.saved_clicks, 1);
}
