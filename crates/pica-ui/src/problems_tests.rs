#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use pica_buffer::TextEdit as BufferEdit;
use pica_markdown::DialectFlags;
use rune::{Cx, Env, Runtime};

use super::*;
use crate::test_support::{open_workspace_session as workspace, wait_until};

fn drain_scan(state: &mut ProblemsState, workspace: &WorkspaceSession) {
    wait_until(5, 5, "background workspace diagnostic scan", || {
        state.poll(workspace) && !state.is_scanning()
    });
}

#[test]
fn filtering_and_counts_track_errors_warnings_and_fixable_diagnostics() {
    let (_dir, session) = workspace(&[
        ("broken.md", "# 标题 🙂\n\n```rust\nfn main() {}\n"),
        ("table.md", "| 名 🙂 | B |\n| --- | --- |\n| 值 |\n"),
        ("clean.md", "# Clean\n"),
    ]);

    let mut state = ProblemsState::new();
    state.scan_workspace_sync(&session);

    let counts = state.counts();
    assert!(counts.errors >= 1);
    assert!(counts.warnings >= 1);
    assert_eq!(counts.total, counts.errors + counts.warnings + counts.info);
    assert!(counts.fixable >= 2);
    assert_eq!(counts.fixable_files, 2);
    assert_eq!(state.badge_count(), counts.total);

    let all_rows = state.display_row_count();
    state.set_filter(ProblemFilter::Errors);
    assert_eq!(state.filter(), ProblemFilter::Errors);
    assert!(state.display_row_count() < all_rows);
    assert!(state.display_rows.iter().all(|row| match &row.kind {
        DisplayRowKind::Diagnostic { diagnostic, .. } =>
            diagnostic.severity == DiagnosticSeverity::Error,
        _ => true,
    }));

    state.set_filter(ProblemFilter::Fixable);
    assert!(state.display_rows.iter().all(|row| match &row.kind {
        DisplayRowKind::Diagnostic { diagnostic, .. } => !diagnostic.fixes.is_empty(),
        _ => true,
    }));

    state.set_enabled(false);
    assert_eq!(state.badge_count(), 0);
    assert!(state.workspace_report().is_none());
    assert_eq!(state.display_row_count(), 0);
}

#[test]
fn active_quickfix_enforces_revision_freshness_and_preserves_cjk_emoji_crlf() {
    let source = "| 名 🙂 | B |\r\n| --- | --- |\r\n| 值 |\r\n";
    let mut doc =
        DocumentSession::from_bytes(source.as_bytes(), DialectFlags::pica()).expect("doc");
    let lint = LintConfig::default();

    let diags = diagnostics_with_lints(doc.syntax(), doc.text(), &lint);
    let row = ProblemRow {
        diagnostic: diags
            .iter()
            .find(|d| d.code == DiagnosticCode::Vmd104)
            .expect("VMD104")
            .clone(),
        revision: doc.revision(),
    };

    let mut state = ProblemsState::new();
    state.active_rows = vec![row.clone()];
    state.active_revision = Some(doc.revision());

    let (new_rev, _target) = state
        .apply_active_quickfix(&mut doc, &lint, 0, 0)
        .expect("fresh quickfix");
    assert_ne!(new_rev, row.revision);
    assert_eq!(
        doc.text().to_string(),
        "| 名 🙂 | B |\r\n| --- | --- |\r\n| 值 | |\r\n"
    );

    let err = state
        .apply_active_quickfix(&mut doc, &lint, 0, 0)
        .expect_err("stale row must be rejected");
    assert!(
        matches!(err, QuickFixError::Stale { expected, current } if expected == row.revision && current == new_rev)
    );

    let (_dir, mut ws) = workspace(&[("x.md", "# x\n")]);
    assert_eq!(
        state.apply_active_quickfix_in(&mut ws, 0, 0),
        Err(QuickFixError::NoDocument)
    );
}

#[test]
fn single_and_batch_safe_quickfix_handle_open_disk_and_stale_files() {
    let (dir, mut session) = workspace(&[
        ("open.md", "甲🙂 \r\n\r\n```rust\r\nfn main() {}\r\n"),
        (
            "disk.md",
            "乙 \r\n\r\n| A | B |\r\n| --- | --- |\r\n| 值 |\r\n",
        ),
        ("stale.md", "丙 \n"),
    ]);
    let open_path = session.resolve("open.md").expect("resolve");
    let open_id = session.open_document(&open_path).expect("open");

    let mut state = ProblemsState::new();
    state.scan_workspace_sync(&session);
    assert_eq!(state.counts().fixable_files, 3);

    fs::write(dir.path().join("stale.md"), "changed externally \n").expect("write");

    let (report, actions) = state.apply_all_safe_fixes(&mut session);
    assert_eq!(report.changed_files(), 2);
    assert_eq!(report.failed_files(), 1);
    let notice = state.last_fix_notice().expect("fix notice");
    assert_eq!(notice.changed, 2);
    assert_eq!(notice.failed, 1);
    assert_eq!(notice.failures.len(), 1);
    assert_eq!(notice.failures[0].0.as_str(), "stale.md");
    assert!(actions.iter().any(|a| matches!(
        a,
        ProblemsAction::AppliedFix { path, document }
            if path == "open.md" && *document == Some(open_id)
    )));
    assert!(actions.iter().any(|a| matches!(
        a,
        ProblemsAction::AppliedFix { path, document }
            if path == "disk.md" && document.is_none()
    )));
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, ProblemsAction::Notice(_)))
    );

    assert!(session.document(open_id).expect("open doc").is_dirty());
    assert_eq!(
        fs::read_to_string(dir.path().join("disk.md")).expect("disk"),
        "乙\r\n\r\n| A | B |\r\n| --- | --- |\r\n| 值 | |\r\n"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("stale.md")).expect("stale"),
        "changed externally \n"
    );

    state.scan_workspace_sync(&session);
    let stale_idx = state
        .workspace_report()
        .expect("report")
        .files
        .iter()
        .position(|f| f.path.as_str() == "stale.md")
        .expect("stale.md");
    let (single_res, single_actions) =
        state.apply_workspace_quickfix(stale_idx, 0, 0, &mut session);
    assert!(matches!(single_res, Some(Ok(_))));
    assert!(
        single_actions
            .iter()
            .any(|a| matches!(a, ProblemsAction::RevealRange { path, .. } if path == "stale.md"))
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("stale.md")).expect("fixed stale"),
        "changed externally\n"
    );
}

#[test]
fn debounced_latest_scan_wakes_and_reschedules_on_stale_open_revision() {
    let (_dir, mut session) = workspace(&[("note.md", "```rust\nlet x = 1;\n")]);
    let path = session.resolve("note.md").expect("resolve");
    let id = session.open_document(&path).expect("open");

    let wakes = Arc::new(AtomicUsize::new(0));
    let mut state = ProblemsState::with_debounce(Duration::from_millis(15));
    state.install_waker({
        let wakes = Arc::clone(&wakes);
        Arc::new(move || {
            wakes.fetch_add(1, Ordering::SeqCst);
        })
    });

    state.set_active_document(Some(id), &session);
    assert_eq!(state.rebuilds(), 0);
    assert!(!state.is_scanning());

    state.set_visible(true, &session);
    assert_eq!(state.rebuilds(), 1);
    drain_scan(&mut state, &session);
    assert!(wakes.load(Ordering::SeqCst) >= 1);
    assert!(state.counts().errors >= 1);

    // Start a scan, wait for its worker result to land, then mutate the open doc BEFORE poll()
    // so poll() hits the open-document revision-freshness gate and reschedules cleanly.
    state.scan_workspace(&session);
    for _ in 0..400 {
        if !state.immediate_scan.is_pending() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let end = session.document(id).unwrap().text().end();
    session
        .document_mut(id)
        .unwrap()
        .commit(
            None,
            &Transaction::new(vec![BufferEdit::insert(end, "```\n")]),
            None,
            Timestamp::from_millis(1),
        )
        .expect("close fence");
    assert!(state.poll(&session));
    assert!(
        state.is_scanning(),
        "stale scan must trigger debounced rescan"
    );
    drain_scan(&mut state, &session);
    assert_eq!(state.counts().total, 0);
}

#[test]
fn headless_rune_view_renders_virtual_rows_and_handles_commands() {
    struct Host {
        workspace: WorkspaceSession,
        problems: ProblemsState,
        actions: Vec<ProblemsAction>,
    }

    let (_dir, workspace) = workspace(&[
        ("a.md", "# 标题 🙂\n\n```rust\nlet x = 1;\n"),
        ("b.md", "| A | B |\n| --- | --- |\n| 1 |\n"),
    ]);
    let mut problems = ProblemsState::new();
    problems.scan_workspace_sync(&workspace);
    let host = Host {
        workspace,
        problems,
        actions: Vec::new(),
    };

    fn host_view(s: &Host, _cx: &mut Cx<Host>) -> El {
        view(
            s,
            WorkbenchTheme::new(false),
            |s: &Host| &s.problems,
            |s: &mut Host, cmd, _tx| {
                let actions = s.problems.handle_command(cmd, &mut s.workspace);
                s.actions.extend(actions);
            },
        )
    }

    let mut rt = Runtime::new(host, host_view, (960.0, 640.0), Env::new(false, 1.0));
    rt.frame(0.0);

    let paths: Vec<String> = rt.elements().into_iter().map(|e| e.path).collect();
    assert!(paths.iter().any(|p| p.contains(PROBLEMS_PAGE_KEY)));
    assert!(paths.iter().any(|p| p.contains(PROBLEMS_LIST_KEY)));
    assert!(paths.iter().any(|p| p.contains("problem-jump-0-0")));

    rt.try_click("problem-jump-0-0").expect("click diagnostic");
    rt.frame(0.016);
    assert!(
        matches!(rt.state.actions.first(), Some(ProblemsAction::RevealRange { path, .. }) if path == "a.md")
    );
}

#[test]
fn issue_443_pane_scoped_quickfix_blocks_reading_pane_even_with_live_sibling() {
    let source = "# 标题 🙂\r\n\r\n```rust\r\nfn main() {}\r\n";
    let (_dir, mut ws) = workspace(&[("fence.md", source)]);
    let path = ws.resolve("fence.md").expect("resolve");
    let doc_id = ws.open_document(&path).expect("open doc");

    let (live_pane, reading_pane) = {
        let doc = ws.document_mut(doc_id).expect("doc");
        let p_live = doc.attach_pane();
        doc.pane_mut(p_live)
            .expect("live pane")
            .set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
        let p_read = doc.attach_pane();
        doc.pane_mut(p_read)
            .expect("reading pane")
            .set_projection(pica_editor::ProjectionPolicy::Reading);
        (p_live, p_read)
    };

    let mut problems = ProblemsState::new();
    problems.set_active_document(Some(doc_id), &ws);
    assert!(
        !problems.active_rows().is_empty(),
        "unclosed fence must produce a fixable diagnostic"
    );

    let before_rev = ws.document(doc_id).expect("doc").revision();
    let err = problems.apply_active_quickfix_in_pane(&mut ws, doc_id, reading_pane, 0, 0);
    assert_eq!(err, Err(QuickFixError::ReadOnly));
    let doc = ws.document(doc_id).expect("doc");
    assert_eq!(doc.text().to_string(), source);
    assert_eq!(doc.revision(), before_rev);
    assert!(!doc.can_undo());

    // Same QuickFix succeeds from the editable Live sibling pane.
    let (after_rev, _) = problems
        .apply_active_quickfix_in_pane(&mut ws, doc_id, live_pane, 0, 0)
        .expect("live pane quickfix");
    assert_ne!(after_rev, before_rev);
    assert!(
        ws.document(doc_id)
            .expect("doc")
            .text()
            .to_string()
            .contains("```\r\n")
    );
    assert!(ws.document(doc_id).expect("doc").can_undo());
}

#[test]
fn issue_443_workspace_problems_command_skips_read_only_open_doc() {
    let open_src = "| 名 🙂 | B |\n| --- | --- |\n| 值 |\n";
    let disk_src = "| 甲 | 乙 |\n| --- | --- |\n| 1 |\n";
    let (dir, mut ws) = workspace(&[("open.md", open_src), ("disk.md", disk_src)]);
    let open_path = ws.resolve("open.md").expect("resolve");
    let open_id = ws.open_document(&open_path).expect("open doc");
    let open_rev = ws.document(open_id).expect("doc").revision();

    let mut problems = ProblemsState::new();
    problems.scan_workspace(&ws);
    wait_until(5, 5, "workspace report ready", || {
        problems.poll(&ws);
        problems.workspace_report().is_some()
    });

    let open_file_idx = problems
        .workspace_report()
        .expect("report")
        .files
        .iter()
        .position(|f| f.path.as_str() == "open.md")
        .expect("open.md index");
    let locked: BTreeSet<DocumentId> = [open_id].into_iter().collect();

    // Single QuickFix against read-only open doc is refused.
    let actions = problems.handle_command_with_read_only(
        ProblemsCommand::ApplyQuickFix {
            file_index: open_file_idx,
            diagnostic_index: 0,
            action_index: 0,
        },
        &mut ws,
        &locked,
    );
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a, ProblemsAction::AppliedFix { .. }))
    );
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, ProblemsAction::Notice(_)))
    );
    assert_eq!(
        ws.document(open_id).expect("doc").text().to_string(),
        open_src
    );
    assert_eq!(ws.document(open_id).expect("doc").revision(), open_rev);
    assert!(!ws.document(open_id).expect("doc").can_undo());

    // ApplyAllSafeFixes skips read-only open.md while still fixing closed disk.md.
    let batch_actions = problems.handle_command_with_read_only(
        ProblemsCommand::ApplyAllSafeFixes,
        &mut ws,
        &locked,
    );
    assert!(batch_actions.iter().any(|a| matches!(
        a,
        ProblemsAction::AppliedFix { path, document } if path == "disk.md" && document.is_none()
    )));
    assert!(!batch_actions.iter().any(|a| matches!(
        a,
        ProblemsAction::AppliedFix { path, .. } if path == "open.md"
    )));
    assert_eq!(
        ws.document(open_id).expect("doc").text().to_string(),
        open_src
    );
    assert_eq!(ws.document(open_id).expect("doc").revision(), open_rev);
    assert_eq!(
        fs::read_to_string(dir.path().join("disk.md")).expect("disk"),
        "| 甲 | 乙 |\n| --- | --- |\n| 1 | |\n"
    );
}

#[test]
fn losing_or_closing_the_active_document_cancels_its_diagnostic_job() {
    let (_dir, mut session) = workspace(&[("large.md", &"正文\n\n".repeat(200))]);
    let id = session
        .open_document(&session.resolve("large.md").unwrap())
        .unwrap();
    let mut state = ProblemsState::new();
    state.set_active_document(Some(id), &session);
    let first = state.active_scan_cancel.clone().expect("scheduled scan");
    state.set_active_document(None, &session);
    assert!(first.is_cancelled());
    assert!(state.is_settled());
    state.set_active_document(Some(id), &session);
    let last = state.active_scan_cancel.clone().expect("new scan");
    drop(state);
    assert!(last.is_cancelled());
}

#[test]
fn one_large_paragraph_never_runs_all_checks_on_the_ui_thread() {
    let text = "中文公式 $x$ ".repeat(24_000);
    let (_dir, mut session) = workspace(&[("long.md", &text)]);
    let id = session
        .open_document(&session.resolve("long.md").unwrap())
        .unwrap();
    assert_eq!(session.document(id).unwrap().syntax().top_level_count(), 1);
    let mut state = ProblemsState::new();
    state.set_active_document(Some(id), &session);
    assert!(state.active_scan_cancel.is_some());
    assert!(state.active_revision.is_none());
}

#[test]
fn a_late_active_scan_is_rescheduled_if_its_revision_changed_before_poll() {
    let (_dir, mut session) = workspace(&[("note.md", &"正文\n\n".repeat(100))]);
    let id = session
        .open_document(&session.resolve("note.md").unwrap())
        .unwrap();
    let mut state = ProblemsState::new();
    state.set_active_document(Some(id), &session);
    wait_until(5, 3, "initial diagnostics", || {
        state.active_scan.has_ready()
    });
    let first_rev = session.document(id).unwrap().revision();
    let doc = session.document_mut(id).unwrap();
    let end = doc.text().end();
    doc.commit(
        None,
        &Transaction::new(vec![BufferEdit::insert(end, "~~~rust\n")]),
        None,
        Timestamp::from_millis(1),
    )
    .unwrap();
    let rev = doc.revision();
    assert_ne!(rev, first_rev);
    assert!(state.poll(&session));
    assert!(state.active_scan_cancel.is_some());
    wait_until(5, 3, "fresh diagnostics", || {
        state.poll(&session);
        state.is_settled()
    });
    assert_eq!(state.active_revision, Some(rev));
    assert!(!state.active_rows.is_empty());
}
