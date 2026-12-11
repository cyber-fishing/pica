#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use pica_export::{ExportRequest, ReadyRuntime, RuntimeStatus};
use rune::{Cx, Env, PathAction, Runtime};
use tempfile::TempDir;

use super::*;

struct FakeSiteEnv {
    status: Mutex<RuntimeStatus>,
    wait_for_cancel: AtomicBool,
    writes: AtomicUsize,
}

impl FakeSiteEnv {
    fn ready() -> Arc<Self> {
        Arc::new(Self {
            status: Mutex::new(RuntimeStatus::Ready(ReadyRuntime::for_tests(
                "/opt/export-runtime",
            ))),
            wait_for_cancel: AtomicBool::new(false),
            writes: AtomicUsize::new(0),
        })
    }
}

impl ExportEnvironment for FakeSiteEnv {
    fn status(&self) -> RuntimeStatus {
        self.status.lock().unwrap().clone()
    }

    fn recheck(&self) -> RuntimeStatus {
        self.status()
    }

    fn run(&self, _: &ReadyRuntime, request: &ExportRequest<'_>) -> Result<(), ExportError> {
        if self.wait_for_cancel.load(Ordering::SeqCst) {
            for _ in 0..200 {
                if request.cancel.is_some_and(CancelToken::is_cancelled) {
                    return Err(ExportError::Cancelled);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        if request.cancel.is_some_and(CancelToken::is_cancelled) {
            return Err(ExportError::Cancelled);
        }
        if let Some(parent) = request.output.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(
            request.output,
            format!("<!doctype html><body>{}</body>", request.document.to_json()),
        )
        .unwrap();
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

fn poll_until(
    flow: &mut SiteExportFlow,
    predicate: impl Fn(&SiteExportFlow, &[SiteExportTerminalEvent]) -> bool,
) -> Vec<SiteExportTerminalEvent> {
    let mut events = Vec::new();
    for _ in 0..500 {
        let polled = flow.poll();
        events.extend(polled.events);
        if predicate(flow, &events) {
            return events;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!(
        "site export worker did not settle; phase={:?}",
        flow.phase()
    );
}

fn sample_workspace() -> (TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("workspace");
    let output = dir.path().join("网站输出 🌐");
    std::fs::create_dir_all(root.join("笔记")).unwrap();
    std::fs::write(
        root.join("index.md"),
        "# 首页\n\n[正文](笔记/正文.md) [坏链接](missing.md)\n",
    )
    .unwrap();
    std::fs::write(root.join("笔记/正文.md"), "# 正文\n\n内容\n").unwrap();
    std::fs::write(
        root.join("笔记/草稿 🙂.md"),
        "---\ndraft: true\n---\n秘密\n",
    )
    .unwrap();
    (dir, root, output)
}

#[test]
fn preview_message_lists_first_five_issues_and_more_line() {
    let issue = |n: usize| SiteIssue {
        page: format!("笔记/页 {n}.md"),
        kind: SiteIssueKind::SkippedResource,
        target: format!("private/表 {n}.xlsx"),
    };
    let preview = SitePreview {
        pages: 7,
        hidden: vec!["私人/秘密 🙂.md".to_owned(); 2],
        unmatched: vec!["拼错 🙂.md".to_owned()],
        assets: 3,
        asset_paths: Vec::new(),
        issues: (0..7).map(issue).collect(),
        replaces_previous: true,
    };
    let msg = preview_message(Path::new("/out/网站 🌐"), &preview);
    for needle in [
        "/out/网站 🌐",
        "7",
        "3",
        "笔记/页 0.md",
        "private/表 4.xlsx",
        "拼错 🙂.md",
    ] {
        assert!(msg.contains(needle), "missing {needle:?} in:\n{msg}");
    }
    assert!(!msg.contains("表 5.xlsx"), "only first 5 issues: {msg}");
    assert!(
        msg.contains(&more_issues_line(2)),
        "expected +2 more: {msg}"
    );
}

#[test]
fn state_machine_enforces_single_run_save_first_confirm_and_emits_reveal_toast() {
    let (_dir, root, output) = sample_workspace();
    let env = FakeSiteEnv::ready();
    let wakes = Arc::new(AtomicUsize::new(0));
    let mut flow = SiteExportFlow::with_environment(Arc::clone(&env) as Arc<dyn ExportEnvironment>);
    flow.install_waker({
        let wakes = Arc::clone(&wakes);
        Arc::new(move || {
            wakes.fetch_add(1, Ordering::SeqCst);
        })
    });

    assert_eq!(flow.phase(), &SiteExportPhase::Idle);
    assert!(!flow.is_active());

    assert_eq!(flow.begin(), Some(SiteExportCommand::SaveAllFirst));
    assert!(flow.is_active());
    assert_eq!(flow.begin(), None, "single concurrent run enforced");

    assert_eq!(flow.on_save_all_finished(SaveAllOutcome::Saved), None);
    assert_eq!(flow.phase(), &SiteExportPhase::PickingOutput);
    assert!(
        !flow.confirm_build(),
        "cannot build before preview confirms"
    );

    assert!(flow.on_output_picked(
        root.clone(),
        WorkspaceConfig::default(),
        Some(output.clone())
    ));
    assert_eq!(flow.phase(), &SiteExportPhase::Previewing);
    assert_eq!(flow.begin(), None, "blocked while previewing");

    let preview_events = poll_until(&mut flow, |f, _| {
        matches!(f.phase(), SiteExportPhase::Confirming(_))
    });
    assert!(preview_events.is_empty());
    assert!(
        !output.exists(),
        "preview writes nothing before confirmation"
    );
    assert_eq!(env.writes.load(Ordering::SeqCst), 0);

    let SiteExportPhase::Confirming(preview) = flow.phase() else {
        panic!("expected Confirming");
    };
    assert_eq!(preview.pages, 2);
    assert_eq!(preview.hidden, vec!["笔记/草稿 🙂.md".to_owned()]);
    assert_eq!(preview.issues.len(), 1);
    assert_eq!(preview.issues[0].kind, SiteIssueKind::BrokenLink);

    let manage_cmd = flow.open_visibility_manager().expect("manage command");
    assert_eq!(
        manage_cmd,
        SiteExportCommand::OpenVisibilityManager {
            root: root.clone(),
            config: WorkspaceConfig::default(),
        }
    );
    assert!(flow.is_active(), "still active while Manage dialog is open");
    std::fs::write(
        root.join(".pica-site.toml"),
        "hidden = [\"笔记/正文.md\"]\n",
    )
    .unwrap();
    assert!(flow.on_visibility_saved());
    assert_eq!(flow.phase(), &SiteExportPhase::Previewing);
    poll_until(&mut flow, |f, _| {
        matches!(f.phase(), SiteExportPhase::Confirming(_))
    });
    let SiteExportPhase::Confirming(refreshed) = flow.phase() else {
        panic!("expected refreshed Confirming");
    };
    assert_eq!(
        refreshed.pages, 1,
        "preview refreshed after visibility save"
    );
    assert_eq!(refreshed.hidden.len(), 2);

    assert!(flow.confirm_build());
    assert!(matches!(flow.phase(), SiteExportPhase::Building(_)));
    assert_eq!(flow.begin(), None, "blocked while building");

    let done_events = poll_until(&mut flow, |f, evs| {
        matches!(f.phase(), SiteExportPhase::Done(_)) && !evs.is_empty()
    });
    assert_eq!(done_events.len(), 1);
    assert!(wakes.load(Ordering::SeqCst) >= 1);
    assert!(output.join("index.html").is_file());
    assert!(
        !flow.is_active(),
        "Done allows starting another export later"
    );

    let toast = terminal_toast(&done_events[0]);
    assert_eq!(toast.kind, SiteExportToastKind::Success);
    assert_eq!(toast.reveal_path.as_deref(), Some(output.as_path()));
    assert_eq!(
        toast.reveal_label.as_deref(),
        Some(i18n::tr("export.reveal").as_str())
    );
}

#[test]
fn save_all_failure_and_cancellation_transition_cleanly() {
    let (_dir, root, output) = sample_workspace();
    let env = FakeSiteEnv::ready();
    let mut flow = SiteExportFlow::with_environment(Arc::clone(&env) as Arc<dyn ExportEnvironment>);

    let event = flow.start_with_save(|| SaveAllOutcome::Failed);
    assert!(matches!(
        event,
        Some(SiteExportTerminalEvent::Failed { .. })
    ));
    assert!(matches!(flow.phase(), SiteExportPhase::Failed(_)));
    flow.dismiss();
    assert_eq!(flow.phase(), &SiteExportPhase::Idle);

    assert!(flow.start_preview(SiteExportRequest::for_workspace(
        root,
        WorkspaceConfig::default(),
        output.clone(),
    )));
    poll_until(&mut flow, |f, _| {
        matches!(f.phase(), SiteExportPhase::Confirming(_))
    });
    env.wait_for_cancel.store(true, Ordering::SeqCst);
    assert!(flow.confirm_build());
    assert_eq!(flow.cancel(), None);

    let events = poll_until(&mut flow, |f, evs| {
        matches!(f.phase(), SiteExportPhase::Idle) && !evs.is_empty()
    });
    assert_eq!(events, vec![SiteExportTerminalEvent::Cancelled]);
    assert!(
        !output.exists(),
        "cancelled build leaves no output directory"
    );
}

#[test]
fn headless_confirm_dialog_renders_manage_and_reveal_actions() {
    struct Harness {
        flow: SiteExportFlow,
        managed: usize,
        cancelled: usize,
    }

    let (_dir, root, output) = sample_workspace();
    let env = FakeSiteEnv::ready();
    let mut flow = SiteExportFlow::with_environment(Arc::clone(&env) as Arc<dyn ExportEnvironment>);
    assert!(flow.start_preview(SiteExportRequest::for_workspace(
        root,
        WorkspaceConfig::default(),
        output.clone(),
    )));
    poll_until(&mut flow, |f, _| {
        matches!(f.phase(), SiteExportPhase::Confirming(_))
    });

    fn harness_view(state: &Harness, _: &mut Cx<Harness>) -> El {
        let theme = WorkbenchTheme::new(false);
        let mut layer = Vec::new();
        let actions = SiteExportActions {
            on_manage: Rc::new(|s: &mut Harness, _, _, _| s.managed += 1),
            on_terminal: Rc::new(|s: &mut Harness, ev, _| {
                if matches!(ev, SiteExportTerminalEvent::Cancelled) {
                    s.cancelled += 1;
                }
            }),
        };
        view(
            &state.flow,
            theme,
            |s: &mut Harness| &mut s.flow,
            actions,
            &mut layer,
        );
        rune_kit::root(col().w_full().h_full(), layer)
    }

    let mut rt = Runtime::new(
        Harness {
            flow,
            managed: 0,
            cancelled: 0,
        },
        harness_view,
        (840.0, 640.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);

    rt.click(SITE_EXPORT_MANAGE_KEY);
    rt.frame(0.016);
    assert_eq!(rt.state.managed, 1);

    assert!(rt.state.flow.on_visibility_saved());
    poll_until(&mut rt.state.flow, |f, _| {
        matches!(f.phase(), SiteExportPhase::Confirming(_))
    });
    rt.frame(0.016);
    rt.click(SITE_EXPORT_CONFIRM_KEY);
    rt.frame(0.016);
    poll_until(&mut rt.state.flow, |f, _| {
        matches!(f.phase(), SiteExportPhase::Done(_))
    });
    rt.frame(0.016);
    rt.settle_all();
    rt.frame(0.016);

    rt.click(SITE_EXPORT_REVEAL_KEY);
    rt.frame(0.016);
    let requests = rt.take_path_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].action, PathAction::Reveal);
    assert_eq!(requests[0].path, output);
}
