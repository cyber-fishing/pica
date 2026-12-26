#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use pica_buffer::{TextEdit as BufferEdit, Timestamp, Transaction};
use pica_export::ExportRequest;
use pica_workspace::WorkspaceConfig;
use rune::{Cx, Env, PathAction, Runtime};
use tempfile::TempDir;

use super::*;

struct FakeEnv {
    status: Mutex<RuntimeStatus>,
    failure: Mutex<Option<ExportError>>,
    wait_for_cancel: AtomicBool,
    runs: Mutex<Vec<(ExportFormat, PathBuf, String)>>,
    rechecks: AtomicUsize,
}

impl FakeEnv {
    fn ready() -> Arc<Self> {
        Arc::new(Self {
            status: Mutex::new(RuntimeStatus::Ready(ReadyRuntime::for_tests(
                "/opt/export-runtime",
            ))),
            failure: Mutex::new(None),
            wait_for_cancel: AtomicBool::new(false),
            runs: Mutex::new(Vec::new()),
            rechecks: AtomicUsize::new(0),
        })
    }

    fn missing(detail: &str) -> Arc<Self> {
        Arc::new(Self {
            status: Mutex::new(RuntimeStatus::Missing {
                what: detail.to_owned(),
            }),
            failure: Mutex::new(None),
            wait_for_cancel: AtomicBool::new(false),
            runs: Mutex::new(Vec::new()),
            rechecks: AtomicUsize::new(0),
        })
    }
}

impl ExportEnvironment for FakeEnv {
    fn status(&self) -> RuntimeStatus {
        self.status.lock().unwrap().clone()
    }

    fn recheck(&self) -> RuntimeStatus {
        self.rechecks.fetch_add(1, Ordering::SeqCst);
        self.status.lock().unwrap().clone()
    }

    fn run(&self, _: &ReadyRuntime, request: &ExportRequest<'_>) -> Result<(), ExportError> {
        if self.wait_for_cancel.load(Ordering::SeqCst) {
            for _ in 0..200 {
                if request
                    .cancel
                    .is_some_and(pica_export::CancelToken::is_cancelled)
                {
                    return Err(ExportError::Cancelled);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        if request
            .cancel
            .is_some_and(pica_export::CancelToken::is_cancelled)
        {
            return Err(ExportError::Cancelled);
        }
        if let Some(error) = self.failure.lock().unwrap().take() {
            return Err(error);
        }
        let json = request.document.to_json();
        std::fs::write(request.output, &json).unwrap();
        self.runs
            .lock()
            .unwrap()
            .push((request.format, request.output.to_path_buf(), json));
        Ok(())
    }
}

struct WorkspaceFixture {
    _dir: TempDir,
    session: WorkspaceSession,
    doc: DocumentId,
    target: ExportTarget,
}

impl WorkspaceFixture {
    fn new(file_name: &str, body: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("notes");
        std::fs::create_dir_all(&root).unwrap();
        let file_path = root.join(file_name);
        if let Some(parent) = file_path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&file_path, body).unwrap();
        let mut session = WorkspaceSession::open(&root, WorkspaceConfig::default()).unwrap();
        let ws_path = session.resolve(file_name).unwrap();
        let doc = session.open_document(&ws_path).unwrap();
        let source = session.absolute(&ws_path);
        let target = ExportTarget {
            doc,
            source,
            workspace_root: session.root().to_path_buf(),
            global_custom_syntax: pica_markdown::CustomSyntaxRuleSet::default(),
        };
        Self {
            _dir: dir,
            session,
            doc,
            target,
        }
    }

    fn append(&mut self, text: &str) {
        let document = self.session.document_mut(self.doc).unwrap();
        let end = document.text().end();
        let tx = Transaction::new(vec![BufferEdit::replace(end..end, text.to_owned())]);
        document
            .commit(None, &tx, None, Timestamp::from_millis(1))
            .unwrap();
    }
}

fn poll_until(
    panel: &mut ExportPanel,
    predicate: impl Fn(&ExportPanel, &[ExportTerminalEvent]) -> bool,
) -> Vec<ExportTerminalEvent> {
    let mut all_events = Vec::new();
    for _ in 0..500 {
        let polled = panel.poll();
        all_events.extend(polled.events);
        if predicate(panel, &all_events) {
            return all_events;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("export worker did not settle in time");
}

#[test]
fn full_capture_edit_during_run_close_panel_and_single_terminal_toast() {
    let mut fx = WorkspaceFixture::new("笔记 📝.md", "# 第一版\n\n原始正文\n");
    let env = FakeEnv::ready();
    let wakes = Arc::new(AtomicUsize::new(0));
    let mut panel = ExportPanel::with_environment(Arc::clone(&env) as Arc<dyn ExportEnvironment>);
    panel.install_waker({
        let wakes = Arc::clone(&wakes);
        Arc::new(move || {
            wakes.fetch_add(1, Ordering::SeqCst);
        })
    });

    panel.open(Ok(fx.target.clone()));
    poll_until(&mut panel, |p, _| p.ready().is_some());
    assert_eq!(panel.blocker(), None);

    let captured_rev = fx.session.document(fx.doc).unwrap().revision();
    assert!(panel.start_export(&fx.session));
    assert!(panel.is_running());

    fx.append("\n后续新增内容\n");
    panel.close();
    assert!(!panel.is_open());

    let events = poll_until(&mut panel, |p, evs| !p.is_running() && !evs.is_empty());
    assert_eq!(events.len(), 1, "exactly one terminal event per export");
    assert!(wakes.load(Ordering::SeqCst) >= 1);

    let expected_output = fx.target.directory().join("笔记 📝.html");
    match &events[0] {
        ExportTerminalEvent::Succeeded {
            output,
            revision,
            skipped,
        } => {
            assert_eq!(output, &expected_output);
            assert_eq!(*revision, captured_rev);
            assert!(skipped.is_empty());
        }
        other => panic!("expected Succeeded, got {other:?}"),
    }

    let runs = env.runs.lock().unwrap();
    assert_eq!(runs.len(), 1);
    assert!(runs[0].2.contains("原始正文"));
    assert!(!runs[0].2.contains("后续新增内容"));

    let toast = panel.toast_for(&events[0]);
    assert_eq!(toast.kind, ExportToastKind::Success);
    assert_eq!(
        toast.reveal_path.as_deref(),
        Some(expected_output.as_path())
    );
    assert_eq!(
        toast.reveal_label.as_deref(),
        Some(i18n::tr("export.reveal").as_str())
    );
    assert!(
        panel.poll().events.is_empty(),
        "no duplicate terminal events"
    );
}

#[test]
fn cancellation_stops_running_export_and_emits_cancelled_terminal_event() {
    let fx = WorkspaceFixture::new("cancel-note.md", "# Cancel me\n");
    let env = FakeEnv::ready();
    env.wait_for_cancel.store(true, Ordering::SeqCst);

    let mut panel = ExportPanel::with_environment(Arc::clone(&env) as Arc<dyn ExportEnvironment>);
    panel.open(Ok(fx.target.clone()));
    poll_until(&mut panel, |p, _| p.ready().is_some());

    assert!(panel.start_export(&fx.session));
    assert!(panel.is_running());
    panel.cancel_export();

    let events = poll_until(&mut panel, |p, evs| !p.is_running() && !evs.is_empty());
    assert_eq!(events, vec![ExportTerminalEvent::Cancelled]);
    let toast = panel.toast_for(&events[0]);
    assert_eq!(toast.kind, ExportToastKind::Info);
    assert!(toast.reveal_path.is_none());
}

#[test]
fn converter_failure_emits_single_failed_toast_and_missing_runtime_blocks() {
    let fx = WorkspaceFixture::new("fail.md", "# Fail\n");
    let env = FakeEnv::missing("bin/pandoc");
    let mut panel = ExportPanel::with_environment(Arc::clone(&env) as Arc<dyn ExportEnvironment>);
    panel.open(Ok(fx.target.clone()));
    poll_until(&mut panel, |p, _| {
        matches!(p.check(), RuntimeCheck::Done(_))
    });

    assert_eq!(panel.blocker(), Some(Blocker::Runtime));
    assert!(needs_repair_hint(panel.check()));
    assert!(!panel.start_export(&fx.session));

    *env.status.lock().unwrap() =
        RuntimeStatus::Ready(ReadyRuntime::for_tests("/opt/export-runtime"));
    panel.recheck();
    poll_until(&mut panel, |p, _| p.ready().is_some());
    assert_eq!(env.rechecks.load(Ordering::SeqCst), 1);

    *env.failure.lock().unwrap() = Some(ExportError::Failed {
        tool: "pandoc",
        status: Some(2),
        stderr: "boom".to_owned(),
    });
    assert!(panel.start_export(&fx.session));
    let events = poll_until(&mut panel, |p, evs| !p.is_running() && !evs.is_empty());
    assert_eq!(events.len(), 1);
    match &events[0] {
        ExportTerminalEvent::Failed { message } => {
            assert!(message.contains("pandoc"));
            assert!(message.contains("boom"));
        }
        other => panic!("expected Failed, got {other:?}"),
    }
    assert_eq!(panel.toast_for(&events[0]).kind, ExportToastKind::Error);
}

#[test]
fn format_switching_portable_toggle_and_overwrite_confirmation() {
    let fx = WorkspaceFixture::new("guide.md", "# Guide 🙂\n");
    let env = FakeEnv::ready();
    let mut panel = ExportPanel::with_environment(Arc::clone(&env) as Arc<dyn ExportEnvironment>);
    panel.open(Ok(fx.target.clone()));
    poll_until(&mut panel, |p, _| p.ready().is_some());

    panel.set_format(ExportFormat::Pdf);
    assert!(panel.output().ends_with("guide.pdf"));
    assert!(panel.refresh_pdf_emoji(&fx.session));
    assert!(panel.pdf_has_emoji());
    assert!(!panel.controls().standalone);
    assert!(!panel.controls().portable);

    panel.set_format(ExportFormat::Markdown);
    assert!(panel.output().ends_with("guide.export.md"));
    assert!(panel.controls().portable);
    panel.set_portable(true);
    assert!(panel.is_portable());
    assert!(panel.output().ends_with("guide-portable"));
    panel.set_portable(false);
    panel.set_format(ExportFormat::Html);

    let existing = panel.output().to_path_buf();
    std::fs::write(&existing, "old").unwrap();
    assert!(!panel.start_export(&fx.session));
    assert!(panel.pending_overwrite().is_some());
    assert!(!panel.is_running());

    assert!(panel.confirm_overwrite(&fx.session));
    let events = poll_until(&mut panel, |p, evs| !p.is_running() && !evs.is_empty());
    assert!(matches!(
        events.as_slice(),
        [ExportTerminalEvent::Succeeded { .. }]
    ));
}

#[test]
fn headless_view_renders_panel_and_triggers_settings_and_reveal() {
    struct Harness {
        panel: ExportPanel,
        settings_opened: usize,
        closed: usize,
    }

    let fx = WorkspaceFixture::new("demo.md", "# Demo\n");
    let env = FakeEnv::missing("bin/typst");
    let mut panel = ExportPanel::with_environment(Arc::clone(&env) as Arc<dyn ExportEnvironment>);
    panel.open(Ok(fx.target.clone()));
    poll_until(&mut panel, |p, _| {
        matches!(p.check(), RuntimeCheck::Done(_))
    });

    fn harness_view(state: &Harness, _: &mut Cx<Harness>) -> El {
        let theme = WorkbenchTheme::new(false);
        let mut layer = Vec::new();
        let actions = ExportPanelActions {
            start: Rc::new(|_, _| {}),
            confirm_overwrite: Rc::new(|_, _| {}),
            open_settings: Rc::new(|s: &mut Harness, _| s.settings_opened += 1),
            close: Rc::new(|s: &mut Harness, _| {
                s.closed += 1;
                s.panel.close();
            }),
        };
        let overlay = view(
            &state.panel,
            theme,
            |s: &mut Harness| &mut s.panel,
            actions,
            &mut layer,
        );
        let mut base = col().w_full().h_full();
        if let Some(el) = overlay {
            base = base.child(el);
        }
        rune_kit::root(base, layer)
    }

    let mut rt = Runtime::new(
        Harness {
            panel,
            settings_opened: 0,
            closed: 0,
        },
        harness_view,
        (900.0, 760.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);

    rt.click(EXPORT_SETTINGS_BUTTON_KEY);
    rt.frame(0.016);
    assert_eq!(rt.state.settings_opened, 1);

    let out_path = fx.target.directory().join("demo.html");
    std::fs::write(&out_path, "<html/>").unwrap();
    let rev = fx.session.document(fx.doc).unwrap().revision();
    let (gen_id, _) = rt
        .state
        .panel
        .state
        .begin_run("demo.md".to_owned(), rev)
        .unwrap();
    assert!(rt.state.panel.state.finish_run(
        gen_id,
        Ok(ExportReport {
            output: out_path.clone(),
            revision: rev,
            bytes: 7,
            portable: false,
            assets: 0,
            skipped: Vec::new(),
        })
    ));
    rt.frame(0.016);
    rt.click(EXPORT_REVEAL_BUTTON_KEY);
    rt.frame(0.016);
    let requests = rt.take_path_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].action, PathAction::Reveal);
    assert_eq!(requests[0].path, out_path);
}

#[test]
fn export_drawer_help_toggle_expands_and_collapses_card() {
    let fx = WorkspaceFixture::new("demo.md", "# Demo\n\nBody.\n");
    let env = FakeEnv::ready();
    let mut panel = ExportPanel::with_environment(env as Arc<dyn ExportEnvironment>);
    panel.open(Ok(fx.target.clone()));

    let mut rt = Runtime::new(
        panel,
        |state: &ExportPanel, _cx: &mut Cx<ExportPanel>| {
            let mut layer = Vec::new();
            let theme = WorkbenchTheme::new(false);
            let actions = ExportPanelActions {
                start: Rc::new(|_, _| {}),
                confirm_overwrite: Rc::new(|_, _| {}),
                open_settings: Rc::new(|_, _| {}),
                close: Rc::new(|s: &mut ExportPanel, _| s.close()),
            };
            let mut base = col().w_full().h_full();
            if let Some(el) = view(state, theme, |s| s, actions, &mut layer) {
                base = base.child(el);
            }
            rune_kit::root(base, layer)
        },
        (900.0, 760.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);

    let has_key = |rt: &Runtime<ExportPanel>, key: &str| {
        rt.elements()
            .iter()
            .any(|el| el.key.as_deref() == Some(key))
    };
    assert!(has_key(&rt, "export-help-toggle"));
    assert!(!rt.state.show_help());
    assert!(!has_key(&rt, "export-help-card"));
    rt.click("export-help-toggle");
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.state.show_help());
    assert!(has_key(&rt, "export-help-card"));
    rt.click("export-help-toggle");
    rt.settle_all();
    rt.frame(0.0);
    assert!(!rt.state.show_help());
    assert!(!has_key(&rt, "export-help-card"));
}
