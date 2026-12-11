#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use crate::diff_ui::{DiffLayoutMode, LineDiffKind, VirtualDiffRow};
use pica_buffer::{TextEdit as BufferEdit, Timestamp, Transaction};
use pica_export::{
    BundledEnvironment, ExportEnvironment, ExportError, ExportRequest, ReadyRuntime, RuntimeStatus,
};
use pica_mcp::{McpServer, ServerConfig, WriteMode};
use pica_workspace::{WorkspaceConfig, WorkspaceSession};
use rune::{Cx, Env, Runtime};
use serde_json::json;

use super::*;

fn doc_read_revision(server: &mut McpServer, client: &str, path: &str) -> u64 {
    let payload = server
        .execute_command(client, "doc_read", json!({ "path": path }), None)
        .expect("doc_read");
    payload["revision"].as_u64().expect("revision token")
}

fn propose_edit(
    server: &mut McpServer,
    client: &str,
    path: &str,
    revision: u64,
    start: usize,
    end: usize,
    replacement: &str,
) -> ProposalId {
    let payload = server
        .execute_command(
            client,
            "doc_apply_edits",
            json!({
                "path": path,
                "expected_revision": revision,
                "edits": [{ "range": { "start": start, "end": end }, "replacement": replacement }]
            }),
            None,
        )
        .expect("doc_apply_edits");
    ProposalId::new(payload["proposal_id"].as_u64().expect("proposal_id"))
}

fn setup_server(files: &[(&str, &str)]) -> (tempfile::TempDir, McpServer) {
    let dir = tempfile::tempdir().expect("tempdir");
    for (rel, body) in files {
        let full = dir.path().join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).expect("mkdir");
        }
        fs::write(full, body).expect("write");
    }
    let ws = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("workspace");
    let mut server = McpServer::new(
        ws,
        ServerConfig {
            mode: WriteMode::ReviewRequired,
            ..ServerConfig::default()
        },
    );
    server.enable_live();
    (dir, server)
}

#[test]
fn sequential_review_gates_acceptance_until_terminal_page_and_preserves_back_navigation() {
    let (_dir, mut server) = setup_server(&[("note.md", "# Title\n\nold\n")]);
    let rev = doc_read_revision(&mut server, "claude-code", "note.md");
    let large_replacement = "中文内容🙂段落\n".repeat(600);
    let id = propose_edit(
        &mut server,
        "claude-code",
        "note.md",
        rev,
        9,
        12,
        &large_replacement,
    );

    let mut state = ReviewState::new();
    state.set_visible(true, &mut server);
    assert_eq!(state.pending_count(), 1);
    assert_eq!(state.selected(), Some(id));
    assert!(state.review_session().has_next());
    assert!(!state.review_session().has_previous());
    assert!(state.accept_disabled());
    assert_eq!(state.accept_block_reason(), Some(tr("review.incomplete")));

    let err = state
        .accept(id, &mut server)
        .expect_err("incomplete review must be blocked");
    assert_eq!(err, ReviewError::ReviewIncomplete(id));
    assert_eq!(state.pending_count(), 1);

    let mut pages = 1usize;
    while state.review_session().has_next() {
        state.next_page(&mut server).expect("next page");
        pages += 1;
        assert!(pages <= ReviewSession::CURSOR_HISTORY_LIMIT);
    }
    assert!(pages >= 2);
    assert!(!state.accept_disabled());
    assert!(state.accept_block_reason().is_none());

    state.previous_page(&mut server).expect("previous page");
    assert!(!state.accept_disabled());

    let outcome = state
        .accept(id, &mut server)
        .expect("accept complete review");
    assert!(matches!(outcome, ProposalOutcome::Edited { .. }));
    assert_eq!(state.pending_count(), 0);
    assert_eq!(state.recent_decisions().len(), 1);
    assert_eq!(state.recent_decisions()[0].actor, DecisionActor::Human);
    assert_eq!(state.recent_decisions()[0].state, ProposalState::Accepted);
}

#[test]
fn stale_proposal_and_plan_hash_mismatch_are_rejected_while_reject_stays_available() {
    let (_dir, mut server) = setup_server(&[("doc.md", "hello 中文🙂\n")]);
    let rev = doc_read_revision(&mut server, "codex", "doc.md");
    let id = propose_edit(&mut server, "codex", "doc.md", rev, 6, 16, "世界👋");

    let mut state = ReviewState::new();
    state.set_visible(true, &mut server);
    assert!(!state.accept_disabled());

    let bad_hash = "0000000000000000000000000000000000000000000000000000000000000000";
    assert_eq!(
        state.accept_with_hash(id, bad_hash, &mut server),
        Err(ReviewError::Mcp(McpError::PlanHashMismatch(id)))
    );

    let path = server.workspace().resolve("doc.md").expect("resolve");
    let doc_id = server.workspace().find_open(&path).expect("open doc");
    server
        .workspace_mut()
        .document_mut(doc_id)
        .expect("doc")
        .commit(
            None,
            &Transaction::new(vec![BufferEdit::insert(BufferOffset::ZERO, "!")]),
            None,
            Timestamp::from_millis(1),
        )
        .expect("human edit");
    state.notify_changed(&mut server);

    assert!(state.accept_disabled());
    assert_eq!(state.accept_block_reason(), Some(tr("review.stale_reason")));
    assert_eq!(state.accept(id, &mut server), Err(ReviewError::Stale(id)));
    assert!(state.reveal_hunk(0, &mut server).is_none());
    assert_eq!(state.error(), Some(tr("review.navigation_stale").as_str()));

    state
        .reject(id, &mut server)
        .expect("reject stale proposal");
    assert_eq!(state.pending_count(), 0);
    assert_eq!(state.recent_decisions()[0].state, ProposalState::Rejected);
}

#[test]
fn diff_state_hunk_construction_builds_myers_word_highlights_and_supports_mode_switch() {
    let (_dir, mut server) = setup_server(&[("guide.md", "# 标题\n\nhello old world\n")]);
    let rev = doc_read_revision(&mut server, "agent", "guide.md");
    let _id = propose_edit(
        &mut server,
        "agent",
        "guide.md",
        rev,
        10,
        25,
        "hello new world",
    );

    let mut state = ReviewState::new();
    state.set_visible(true, &mut server);

    let files = state.diff_state().files();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path(), "guide.md");
    assert_eq!(files[0].additions(), 1);
    assert_eq!(files[0].deletions(), 1);
    let changed: Vec<_> = files[0]
        .rows()
        .iter()
        .filter_map(|row| match row {
            VirtualDiffRow::Line {
                kind: LineDiffKind::Delete | LineDiffKind::Insert,
                changes,
                ..
            } => Some(changes),
            _ => None,
        })
        .collect();
    assert_eq!(changed.len(), 2);
    assert!(changed.iter().all(|c| !c.is_empty()));

    assert_eq!(state.diff_state().mode(), DiffLayoutMode::Unified);
    state.handle_command(
        ReviewCommand::SetDiffMode(DiffLayoutMode::Split),
        &mut server,
    );
    assert_eq!(state.diff_state().mode(), DiffLayoutMode::Split);
    state.handle_command(ReviewCommand::ToggleDiffWrap, &mut server);
    assert!(state.diff_state().wrap());
}

#[test]
fn ready_hunk_reveal_emits_exact_utf8_range_for_cjk_and_emoji() {
    let (_dir, mut server) = setup_server(&[("cjk.md", "前缀 中文🙂 后缀\n")]);
    let rev = doc_read_revision(&mut server, "claude-code", "cjk.md");
    let start = "前缀 ".len();
    let end = start + "中文🙂".len();
    let _id = propose_edit(
        &mut server,
        "claude-code",
        "cjk.md",
        rev,
        start,
        end,
        "世界👋",
    );

    let mut state = ReviewState::new();
    state.set_visible(true, &mut server);
    assert_eq!(
        state.reveal_hunk(0, &mut server),
        Some(ReviewAction::RevealHunk {
            client: "claude-code".to_owned(),
            path: "cjk.md".to_owned(),
            range: BufferOffset::new(start)..BufferOffset::new(end),
        })
    );
}

#[test]
fn rename_summary_and_notices_report_applied_and_skipped_references() {
    let (_dir, mut server) =
        setup_server(&[("old.md", "# Old\n"), ("ref.md", "See [link](old.md).\n")]);
    server
        .execute_command(
            "claude-code",
            "doc_rename",
            json!({ "from_path": "old.md", "to_path": "new.md", "update_links": true }),
            None,
        )
        .expect("rename proposal failed");

    let mut state = ReviewState::new();
    state.set_visible(true, &mut server);
    let id = state.selected().expect("rename proposal");
    let actions = state.handle_command(ReviewCommand::Accept(id), &mut server);
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, ReviewAction::Resolved { id: rid, .. } if *rid == id))
    );

    let summary = state.rename_summary().expect("rename summary");
    assert_eq!(
        (
            summary.from.as_str(),
            summary.to.as_str(),
            summary.total,
            summary.applied
        ),
        ("old.md", "new.md", 1, 1)
    );
    assert!(summary.failed.is_empty() && !summary.has_remaining);

    let manifest_with_skipped = ProposalManifest {
        id: ProposalId::new(99),
        client: "agent".to_owned(),
        kind: "rename",
        paths: vec!["old.md".to_owned(), "new.md".to_owned()],
        skipped: vec!["broken.md".to_owned()],
        file_count: 1,
        edit_count: 0,
        plan_hash: "abc".to_owned(),
        status: PreviewStatus::FileOperation,
    };
    assert!(
        skipped_rename_notice(&manifest_with_skipped)
            .expect("skipped")
            .contains("broken.md")
    );
}

#[test]
fn export_approval_runs_in_background_with_per_proposal_guard_and_panel_gate() {
    struct GateEnv {
        empty_root: std::path::PathBuf,
        started: mpsc::Sender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }
    impl ExportEnvironment for GateEnv {
        fn status(&self) -> RuntimeStatus {
            let _ = self.started.send(());
            if let Ok(rx) = self.release.lock() {
                let _ = rx.recv_timeout(Duration::from_secs(5));
            }
            BundledEnvironment::at(&self.empty_root).status()
        }
        fn recheck(&self) -> RuntimeStatus {
            self.status()
        }
        fn run(&self, _rt: &ReadyRuntime, _req: &ExportRequest<'_>) -> Result<(), ExportError> {
            Err(ExportError::RuntimeUnavailable {
                detail: "test".to_owned(),
            })
        }
    }

    let (_dir, mut server) = setup_server(&[("doc.md", "# Hi\n"), ("out.html", "<p>old</p>")]);
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let empty_dir = tempfile::tempdir().expect("empty runtime dir");
    server.set_export_environment(Arc::new(GateEnv {
        empty_root: empty_dir.path().to_path_buf(),
        started: started_tx,
        release: Mutex::new(release_rx),
    }));

    server
        .execute_command(
            "exporter",
            "doc_export",
            json!({ "path": "doc.md", "format": "html", "output_path": "out.html", "overwrite": true }),
            None,
        )
        .expect("doc_export failed");

    let mut state = ReviewState::new();
    let wakes = Arc::new(AtomicUsize::new(0));
    state.install_waker({
        let wakes = Arc::clone(&wakes);
        Arc::new(move || {
            wakes.fetch_add(1, Ordering::SeqCst);
        })
    });
    state.notify_changed(&mut server);
    assert_eq!(state.pending_count(), 1);
    assert_eq!(state.refreshes(), 0);

    state.set_visible(true, &mut server);
    assert_eq!(state.refreshes(), 1);
    let id = state.selected().expect("export proposal");

    assert!(state.start_accept(id, &mut server).is_empty());
    assert!(state.is_exporting(id) && state.accept_disabled());
    assert!(state.start_accept(id, &mut server).is_empty());

    started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("worker started");
    release_tx.send(()).expect("release worker");

    let mut drained = Vec::new();
    for _ in 0..400 {
        drained.extend(state.poll(&mut server));
        if !state.is_exporting(id) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!state.is_exporting(id));
    assert!(wakes.load(Ordering::SeqCst) >= 1);
    assert!(drained.iter().any(|a| matches!(a, ReviewAction::Notice(_))));
    assert_eq!(state.pending_count(), 1);

    state.set_enabled(false);
    assert_eq!(state.pending_count(), 0);
}

#[test]
fn headless_rune_review_view_renders_diff_view_and_dispatches_commands() {
    struct Host {
        server: McpServer,
        review: ReviewState,
        actions: Vec<ReviewAction>,
    }

    let (_dir, mut server) = setup_server(&[("doc.md", "# Title\n\nold line\n")]);
    let rev = doc_read_revision(&mut server, "claude-code", "doc.md");
    let _id = propose_edit(&mut server, "claude-code", "doc.md", rev, 9, 17, "new line");

    let mut review = ReviewState::new();
    review.set_visible(true, &mut server);
    let host = Host {
        server,
        review,
        actions: Vec::new(),
    };

    fn host_view(s: &Host, _cx: &mut Cx<Host>) -> El {
        view(
            s,
            WorkbenchTheme::new(false),
            |s: &Host| &s.review,
            |s: &mut Host| &mut s.review,
            |s: &mut Host, cmd, _tx| {
                let emitted = s.review.handle_command(cmd, &mut s.server);
                s.actions.extend(emitted);
            },
        )
    }

    let mut rt = Runtime::new(host, host_view, (1100.0, 720.0), Env::new(false, 1.0));
    rt.frame(0.0);

    let paths: Vec<String> = rt.elements().into_iter().map(|e| e.path).collect();
    assert!(paths.iter().any(|p| p.contains(REVIEW_PAGE_KEY)));
    assert!(paths.iter().any(|p| p.contains(REVIEW_DIFF_KEY)));
    assert!(paths.iter().any(|p| p.contains("review-technical")));
    assert!(paths.iter().any(|p| p.contains("agent-hunk-reveal-0")));

    rt.try_click("review-technical")
        .expect("toggle technical details");
    rt.frame(0.016);
    assert!(rt.state.review.technical_details());

    let reveal_path = rt
        .elements()
        .into_iter()
        .find(|e| e.path.ends_with("agent-hunk-reveal-0"))
        .map(|e| e.path)
        .expect("reveal button path");
    rt.try_click(&reveal_path).expect("click reveal hunk");
    rt.frame(0.016);
    assert!(matches!(
        rt.state.actions.first(),
        Some(ReviewAction::RevealHunk { client, path, .. }) if client == "claude-code" && path == "doc.md"
    ));
}
