//! End-to-end UI tests for Issue `#505`:
//! - Named Agent attribution (`Claude Code`, `Codex`) in inline review & Task Center
//! - Multi-agent collision warning banners in document & review headers
//! - Risk-first review queue sorting with High / Medium risk badges
//! - Revision-pinned verdicts auto-invalidating after a 1-byte edit
//! - Scroll-proven viewport-read coverage via `diff_ui` + `ViewportReadTracker`
//! - `#425` Artifact desktop history, virtualized diff, monotonic restore, and re-review queuing
//! - Status bar Agent/MCP Read-Only safety switch blocking writes while allowing reads
//! - Bilingual EN/ZH + Light/Dark + Narrow `layout_audit` (0 violations).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::Path;

use pica_buffer::{TextEdit, Timestamp, Transaction};
use pica_mcp::{McpServer, ServerConfig, WriteMode};
use pica_settings::{Language, McpWriteMode};
use pica_workbench::review_engine::{EffectiveVerdict, ReviewVerdict, RiskLevel};
use pica_workspace::{ArtifactRecordInput, ArtifactStore, WorkspaceConfig, WorkspaceSession};
use serde_json::json;

use crate::artifact_panel::{
    ARTIFACT_DIFF_KEY, ARTIFACT_PAGE_KEY, ArtifactCommand, ArtifactDiffCompareTarget,
};
use crate::commands::CommandEffect;
use crate::i18n::{ENGLISH, SIMPLIFIED_CHINESE, ScopedTestLocale, with_test_locale};
use crate::layout_audit::{audit_runtime, settle_math_and_layout};
use crate::review::{REVIEW_PAGE_KEY, ReviewCommand};
use crate::state::MAIN_WINDOW_KEY;
use crate::status_chrome::{STATUS_AGENT_LOCK_KEY, task_actor_label};
use crate::test_support::{TestRuntime, TestWorkbench};
use crate::workbench_chrome::ACTIVITY_ARTIFACTS_KEY;
use crate::workbench_host::{
    ActiveSurface, dispatch_artifact_command, dispatch_command_effect, dispatch_review_command,
    handle_cli_command, open_workspace_path,
};

fn all_texts(rt: &TestRuntime) -> Vec<String> {
    rt.elements().into_iter().filter_map(|e| e.text).collect()
}

fn has_text(rt: &TestRuntime, needle: &str) -> bool {
    all_texts(rt).iter().any(|t| t.contains(needle))
}

fn cli_cmd(
    rt: &mut TestRuntime,
    cmd: &str,
    args: serde_json::Value,
    client: Option<&str>,
    mode: Option<&str>,
) -> Result<serde_json::Value, (String, String)> {
    let ws = rt.state.workspace.root().to_path_buf();
    let mut res = Err(("unrun".to_owned(), "not executed".to_owned()));
    rt.update(|state, tx| {
        res = handle_cli_command(
            state,
            MAIN_WINDOW_KEY,
            Some(ws.as_path()),
            cmd,
            args,
            client,
            mode,
            tx,
        );
    });
    rt.settle_all();
    res
}

fn doc_rev(rt: &mut TestRuntime, path: &str, client: &str) -> u64 {
    cli_cmd(rt, "doc_read", json!({ "path": path }), Some(client), None).unwrap()["revision"]
        .as_u64()
        .unwrap()
}

fn edit_doc(
    rt: &mut TestRuntime,
    path: &str,
    client: &str,
    mode: Option<&str>,
    span: (usize, usize),
    replacement: &str,
) -> Result<serde_json::Value, (String, String)> {
    let rev = doc_rev(rt, path, client);
    let args = json!({
        "path": path,
        "expected_revision": rev,
        "edits": [{"range": {"start": span.0, "end": span.1}, "replacement": replacement}]
    });
    cli_cmd(rt, "doc_apply_edits", args, Some(client), mode)
}

fn enter_locale(rt: &mut TestRuntime, lang: Language) -> ScopedTestLocale {
    let tag = if lang == Language::SimplifiedChinese {
        SIMPLIFIED_CHINESE
    } else {
        ENGLISH
    };
    let guard = with_test_locale(tag);
    rt.update(|s, _| {
        if let Some(w) = s.windows.get_mut(MAIN_WINDOW_KEY) {
            w.settings_panel.set_language(lang);
            let _ = w.settings_panel.save();
            w.snapshot_cache.borrow_mut().clear();
        }
        s.app.locale.apply(lang);
    });
    settle_math_and_layout(rt);
    guard
}

fn open_review_audit_surface(rt: &mut TestRuntime) {
    rt.update(|s, _tx| {
        s.with_window_ctx(MAIN_WINDOW_KEY, |ctx| {
            ctx.enter_singleton_surface(ActiveSurface::Review, crate::dock::PaneTab::Review, false);
        });
    });
    settle_math_and_layout(rt);
}

fn run_effect(rt: &mut TestRuntime, effect: CommandEffect) {
    rt.update(|s, tx| dispatch_command_effect(s, MAIN_WINDOW_KEY, effect, tx));
    settle_math_and_layout(rt);
}

fn run_artifact(rt: &mut TestRuntime, cmd: ArtifactCommand) {
    rt.update(|s, tx| dispatch_artifact_command(s, MAIN_WINDOW_KEY, cmd, tx));
    settle_math_and_layout(rt);
}

fn seed_two_rev_artifact(root: &Path) {
    let docs_dir = root.join("docs");
    fs::create_dir_all(&docs_dir).unwrap();
    let v1 = "# Spec\n\nInitial version line one.\nStable tail.\n";
    let v2 = "# Spec\n\nUpdated version line two.\nAdded section.\nStable tail.\n";
    fs::write(docs_dir.join("spec.md"), v1).unwrap();
    let rel = WorkspaceSession::open(root, WorkspaceConfig::default())
        .unwrap()
        .resolve("docs/spec.md")
        .unwrap();
    let store = ArtifactStore::new(root);
    for text in [v1, v2] {
        fs::write(docs_dir.join("spec.md"), text).unwrap();
        store
            .record_publish(&ArtifactRecordInput {
                id: "spec-doc",
                path: &rel,
                template: "rfc",
                title: "Architecture Spec",
                content: text,
            })
            .unwrap();
    }
}

#[test]
fn named_agent_attribution_inline_review_task_center_and_collision_banner() {
    let mut rt = TestWorkbench::new()
        .with_file(
            "CLAUDE.md",
            "# Guide\n\nAlpha paragraph.\n\nBeta paragraph.\n",
        )
        .enable_all_plugins()
        .open_markdown("CLAUDE.md")
        .live()
        .boot_strict((1200.0, 800.0), false);
    let _en = enter_locale(&mut rt, Language::English);

    edit_doc(
        &mut rt,
        "CLAUDE.md",
        "claude-code",
        Some("inline-review"),
        (9, 25),
        "Alpha updated.",
    )
    .unwrap();
    settle_math_and_layout(&mut rt);

    // Single-line unified Review Bar (#585 §3) + named attribution on active hunk + Task Center actor.
    assert!(rt.has_key("agent-inline-review-bar"));
    assert!(rt.has_key("agent-review-changes-trigger"));
    assert!(has_text(&rt, "1 change"));
    assert!(has_text(&rt, "Claude Code"));
    let hist = rt.main_win().sub.tasks.history();
    assert!(!hist.is_empty() && task_actor_label(&hist[0].actor).contains("Claude Code"));
    assert!(!rt.has_key("agent-collision-banner"));

    // Second distinct agent ("codex") edits a disjoint span on the same doc ->
    // CoW/inline review merges cleanly with ZERO noisy collision banner!
    edit_doc(
        &mut rt,
        "CLAUDE.md",
        "codex",
        Some("inline-review"),
        (25, 40),
        "Beta by Codex.",
    )
    .unwrap();
    settle_math_and_layout(&mut rt);

    assert!(!rt.has_key("agent-collision-banner"));
    assert!(has_text(&rt, "2 changes"));

    let _zh = enter_locale(&mut rt, Language::SimplifiedChinese);
    assert!(has_text(&rt, "2 处改动"));
    assert!(!rt.has_key("agent-collision-banner"));
}

#[test]
fn risk_first_review_queue_sorts_high_risk_before_notes_with_badges() {
    let mut rt = TestWorkbench::new()
        .with_files(&[
            ("notes/daily.md", "# Daily\n\nNormal note.\n"),
            ("prompts/review.md", "# Prompt\n\nPrompt body.\n"),
            ("AGENTS.md", "# Agents\n\nAgent rules.\n"),
            ("CLAUDE.md", "# Rules\n\nKeep clean.\n"),
        ])
        .enable_all_plugins()
        .open_markdown("notes/daily.md")
        .boot_strict((1200.0, 800.0), false);
    let _en = enter_locale(&mut rt, Language::English);

    for (path, client, span, repl) in [
        ("notes/daily.md", "codex", (9, 21), "Updated note."),
        ("prompts/review.md", "cursor", (10, 22), "New prompt."),
        ("AGENTS.md", "claude-code", (10, 22), "Strict rules."),
        ("CLAUDE.md", "claude-code", (9, 20), "Stay crisp."),
    ] {
        let res = edit_doc(&mut rt, path, client, Some("review-required"), span, repl).unwrap();
        assert_eq!(res["status"], "pending_review");
    }

    // Also queue high-risk workspace config `.pica-syntax.toml` alongside an ordinary note.
    rt.update(|s, _| {
        let r = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().sub.review;
        r.queue_rereview_item("notes/plain.md", "Plain", None, None, "plain", None);
        r.queue_rereview_item(".pica-syntax.toml", "Syntax", None, None, "v=1", None);
    });
    // Clicking OpenReview while proposals are pending stays unified inside the live editor;
    // the secondary audit surface can still be opened directly to verify risk-first sorting.
    run_effect(&mut rt, CommandEffect::OpenReview);
    assert_eq!(rt.main_win().sub.active_surface, ActiveSurface::Document);
    open_review_audit_surface(&mut rt);
    assert_eq!(rt.main_win().sub.active_surface, ActiveSurface::Review);
    assert!(rt.has_key(REVIEW_PAGE_KEY));

    let ordered: Vec<String> = rt
        .main_win()
        .sub
        .review
        .manifests()
        .iter()
        .map(|m| m.paths[0].clone())
        .collect();
    assert_eq!(
        ordered,
        vec![
            "AGENTS.md",
            "CLAUDE.md",
            "prompts/review.md",
            "notes/daily.md"
        ]
    );
    let rq = &rt.main_win().sub.review.rereview_queue()[0];
    assert_eq!(
        (rq.path.as_str(), rq.risk.level),
        (".pica-syntax.toml", RiskLevel::High)
    );
    assert_eq!(
        pica_workbench::review_engine::classify_path(&ordered[0]).level,
        RiskLevel::High
    );
    assert_eq!(
        pica_workbench::review_engine::classify_path(&ordered[2]).level,
        RiskLevel::Medium
    );
    for needle in ["High risk", "Medium risk", "Claude Code", "Codex"] {
        assert!(has_text(&rt, needle), "missing {needle}");
    }
}

#[test]
fn revision_pinned_verdict_auto_invalidates_after_one_byte_edit() {
    let mut rt = TestWorkbench::new()
        .with_file("CLAUDE.md", "# Rules\n\nOriginal rule.\n")
        .enable_all_plugins()
        .open_markdown("CLAUDE.md")
        .boot_strict((1200.0, 800.0), false);
    let _en = enter_locale(&mut rt, Language::English);

    edit_doc(
        &mut rt,
        "CLAUDE.md",
        "claude-code",
        Some("review-required"),
        (9, 23),
        "Proposed rule.",
    )
    .unwrap();
    open_review_audit_surface(&mut rt);

    // Pin Approved on selected proposal.
    rt.update(|s, tx| {
        dispatch_review_command(
            s,
            MAIN_WINDOW_KEY,
            ReviewCommand::MarkVerdict(ReviewVerdict::Approved),
            tx,
        );
    });
    settle_math_and_layout(&mut rt);
    assert!(matches!(
        rt.main_win().sub.review.selected_verdict(),
        Some(EffectiveVerdict::Active {
            verdict: ReviewVerdict::Approved,
            ..
        })
    ));
    assert!(rt.has_key("agent-verdict-approved"));

    // Verify Dismissed verdict also auto-invalidates on 1-byte change.
    rt.update(|s, _| {
        let win = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        win.sub.review.record_doc_verdict(
            "notes/spec.md",
            "hello",
            Some(1),
            None,
            ReviewVerdict::Dismissed,
        );
    });
    assert!(matches!(
        rt.main_win()
            .sub
            .review
            .effective_doc_verdict("notes/spec.md", "hello", Some(1)),
        EffectiveVerdict::Active {
            verdict: ReviewVerdict::Dismissed,
            ..
        }
    ));
    assert!(
        rt.main_win()
            .sub
            .review
            .effective_doc_verdict("notes/spec.md", "hello!", Some(1))
            .is_invalidated()
    );

    // Append 1 byte to CLAUDE.md -> pinned Approved verdict flips back to Pending (Invalidated).
    let doc_id = rt.active_doc();
    rt.update(|s, _| {
        let end = s.workspace.document(doc_id).unwrap().text().end();
        let tx_edit = Transaction::new(vec![TextEdit::replace(end..end, "!")]);
        s.workspace
            .document_mut(doc_id)
            .unwrap()
            .commit(None, &tx_edit, None, Timestamp::from_millis(50))
            .unwrap();
        s.notify_document_mutated(MAIN_WINDOW_KEY, doc_id);
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .review
            .refresh(s.workspace.mcp_mut());
    });
    settle_math_and_layout(&mut rt);

    let after = rt.main_win().sub.review.selected_verdict().unwrap();
    assert!(after.is_invalidated());
    assert_eq!(after.as_verdict(), ReviewVerdict::Pending);
    assert!(rt.has_key("agent-verdict-invalidated"));
    assert!(all_texts(&rt).iter().any(|t| t == "Changed since review"));
}

#[test]
fn viewport_read_coverage_advances_on_visible_rows_and_resets_on_revision_change() {
    let dir = tempfile::tempdir().unwrap();
    let body = format!(
        "{}\n",
        (1..=35)
            .map(|i| format!("Line {i:02} original content."))
            .collect::<Vec<_>>()
            .join("\n")
    );
    fs::write(dir.path().join("long.md"), &body).unwrap();
    let ws = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).unwrap();
    let mut server = McpServer::new(
        ws,
        ServerConfig {
            mode: WriteMode::ReviewRequired,
            ..ServerConfig::default()
        },
    );

    let rev = server
        .execute_command(
            "claude-code",
            "doc_read",
            json!({ "path": "long.md" }),
            None,
        )
        .unwrap()["revision"]
        .as_u64()
        .unwrap();
    let (p1, p2, p3) = (
        body.find("Line 02").unwrap(),
        body.find("Line 18").unwrap(),
        body.find("Line 34").unwrap(),
    );
    server
        .execute_command(
            "claude-code",
            "doc_apply_edits",
            json!({
                "path": "long.md",
                "expected_revision": rev,
                "edits": [
                    {"range": {"start": p1, "end": p1 + 7}, "replacement": "Edited2"},
                    {"range": {"start": p2, "end": p2 + 7}, "replacement": "Edited18"},
                    {"range": {"start": p3, "end": p3 + 7}, "replacement": "Edited34"},
                ]
            }),
            None,
        )
        .unwrap();

    let mut state = crate::review::ReviewState::new();
    state.set_visible(true, &mut server);
    let total_rows = state.diff_state().row_count();
    let start_prog = state.viewport_read_progress();
    assert_eq!((start_prog.read_units, start_prog.total_units), (0, 3));

    let row0 = (0..total_rows)
        .find(|&i| state.diff_state().change_blocks_in_flat_range(i..i + 1) == vec![0])
        .unwrap();
    assert!(state.on_visible_diff_rows(row0..row0 + 1));
    assert!(!state.on_visible_diff_rows(row0..row0 + 1));
    assert_eq!(state.viewport_read_progress().read_units, 1);

    assert!(state.on_visible_diff_rows(0..total_rows));
    assert!(state.viewport_read_progress().fully_read);

    // Mutate doc to advance revision -> coverage resets to 0%.
    let rel = server.workspace().resolve("long.md").unwrap();
    let doc_id = server.workspace().find_open(&rel).unwrap();
    let end = server.workspace().document(doc_id).unwrap().text().end();
    let tx_edit = Transaction::new(vec![TextEdit::replace(end..end, "\nextra\n")]);
    server
        .workspace_mut()
        .document_mut(doc_id)
        .unwrap()
        .commit(None, &tx_edit, None, Timestamp::from_millis(99))
        .unwrap();
    state.refresh(&mut server);
    assert_eq!(state.viewport_read_progress().read_units, 0);
}

#[test]
fn artifact_panel_lists_diffs_restores_and_queues_rereview() {
    let wb = TestWorkbench::new()
        .with_file("notes.md", "# Home\n")
        .enable_all_plugins()
        .open_markdown("notes.md");
    seed_two_rev_artifact(wb.root());
    fs::write(
        wb.root().join("docs/spec.md"),
        "# Spec\n\nLive locally edited content.\nStable tail.\n",
    )
    .unwrap();

    let mut rt = wb.boot_strict((1200.0, 800.0), false);
    let _en = enter_locale(&mut rt, Language::English);
    rt.update(|s, tx| {
        let _ = open_workspace_path(s, MAIN_WINDOW_KEY, "docs/spec.md", false, tx);
    });
    settle_math_and_layout(&mut rt);

    rt.open_navigation();
    assert!(rt.has_key(ACTIVITY_ARTIFACTS_KEY));
    rt.click_settle(ACTIVITY_ARTIFACTS_KEY);
    assert_eq!(rt.main_win().sub.active_surface, ActiveSurface::Artifacts);
    assert!(rt.has_key(ARTIFACT_PAGE_KEY));
    assert!(rt.has_key(ARTIFACT_DIFF_KEY));

    let summary = &rt.main_win().sub.artifacts.summaries[0];
    assert_eq!(summary.id, "spec-doc");
    assert!(summary.live_differs_from_latest);
    assert_eq!(rt.main_win().sub.artifacts.selected_version, Some(2));
    assert!(rt.main_win().sub.artifacts.diff.row_count() > 0);
    assert!(all_texts(&rt).iter().any(|t| t == "Modified locally"));

    // Compare against live file -> virtual diff updates.
    run_artifact(
        &mut rt,
        ArtifactCommand::SetCompareTarget(ArtifactDiffCompareTarget::LiveFile),
    );
    assert_eq!(
        rt.main_win().sub.artifacts.compare_target,
        ArtifactDiffCompareTarget::LiveFile
    );
    assert!(rt.main_win().sub.artifacts.diff.row_count() > 0);

    // Select v1 and Restore -> monotonic v3, disk + open Rope buffer match v1.
    run_artifact(&mut rt, ArtifactCommand::SelectRevision(1));
    run_artifact(&mut rt, ArtifactCommand::RestoreSelected);
    assert_eq!(rt.main_win().sub.artifacts.selected_version, Some(3));
    let expected_v1 = "# Spec\n\nInitial version line one.\nStable tail.\n";
    let disk_v1 = fs::read_to_string(rt.state.workspace.root().join("docs/spec.md")).unwrap();
    assert_eq!(disk_v1, expected_v1);
    let rel = rt.state.workspace.resolve("docs/spec.md").unwrap();
    let doc_id = rt.state.workspace.find_open(&rel).unwrap();
    assert_eq!(
        rt.state
            .workspace
            .document(doc_id)
            .unwrap()
            .text()
            .to_string(),
        expected_v1
    );

    // Assign Re-review -> switches to Review Center with docs/spec.md queued.
    run_artifact(&mut rt, ArtifactCommand::AssignRereview);
    assert_eq!(rt.main_win().sub.active_surface, ActiveSurface::Review);
    assert!(
        rt.main_win()
            .sub
            .review
            .rereview_queue()
            .iter()
            .any(|i| i.path == "docs/spec.md" && i.version == Some(3))
    );
}

#[test]
fn agent_read_only_safety_lock_blocks_writes_and_allows_reads() {
    let mut rt = TestWorkbench::new()
        .with_file("doc.md", "# Title\n\nOriginal body.\n")
        .enable_all_plugins()
        .open_markdown("doc.md")
        .boot_strict((1200.0, 800.0), false);
    let _en = enter_locale(&mut rt, Language::English);

    assert!(rt.has_key(STATUS_AGENT_LOCK_KEY));
    rt.click_settle(STATUS_AGENT_LOCK_KEY);
    assert_eq!(
        rt.state.applied_settings(MAIN_WINDOW_KEY).mcp.write_mode,
        McpWriteMode::ReadOnly
    );
    assert!(all_texts(&rt).iter().any(|t| t == "Read only"));
    let status = cli_cmd(&mut rt, "ui_status", json!({}), Some("claude-code"), None).unwrap();
    assert_eq!(status["write_mode"], json!("read-only"));
    assert_eq!(status["agent_read_only"], json!(true));

    // Read-only queries succeed while locked.
    let rev = doc_rev(&mut rt, "doc.md", "claude-code");
    for (cmd, args) in [
        ("doc_outline", json!({ "path": "doc.md" })),
        ("workspace_search", json!({ "query": "Original" })),
    ] {
        assert!(cli_cmd(&mut rt, cmd, args, Some("claude-code"), None).is_ok());
    }

    // Mutating Agent/MCP commands are rejected even with `--mode auto-apply` override!
    for (cmd, args, client) in [
        (
            "doc_apply_edits",
            json!({"path": "doc.md", "expected_revision": rev, "edits": [{"range": {"start": 9, "end": 23}, "replacement": "Blocked!"}]}),
            "claude-code",
        ),
        (
            "doc_create",
            json!({ "path": "new.md", "content": "nope" }),
            "codex",
        ),
    ] {
        let err = cli_cmd(&mut rt, cmd, args, Some(client), Some("auto-apply")).unwrap_err();
        assert_eq!(err.0, "write_forbidden");
    }

    let doc_id = rt.active_doc();
    assert_eq!(
        rt.state
            .workspace
            .document(doc_id)
            .unwrap()
            .text()
            .to_string(),
        "# Title\n\nOriginal body.\n"
    );

    // Unlock via command -> restores InlineReview and writes succeed again.
    run_effect(&mut rt, CommandEffect::ToggleAgentReadOnly);
    assert_eq!(
        rt.state.applied_settings(MAIN_WINDOW_KEY).mcp.write_mode,
        McpWriteMode::InlineReview
    );
    assert!(
        edit_doc(
            &mut rt,
            "doc.md",
            "claude-code",
            None,
            (9, 23),
            "Allowed now."
        )
        .is_ok()
    );
}

#[test]
fn bilingual_theme_and_narrow_layout_audit_zero_violations() {
    for (label, lang, size, dark) in [
        ("en-light-wide", Language::English, (1200.0, 800.0), false),
        (
            "zh-dark-narrow",
            Language::SimplifiedChinese,
            (700.0, 620.0),
            true,
        ),
    ] {
        let wb = TestWorkbench::new()
            .with_files(&[
                ("CLAUDE.md", "# Rules\n\nLine alpha.\n\nLine beta.\n"),
                ("notes/a.md", "# Note\n\nBody text.\n"),
            ])
            .enable_all_plugins()
            .open_markdown("CLAUDE.md")
            .live();
        seed_two_rev_artifact(wb.root());
        let mut rt = wb.boot_strict(size, dark);
        let _loc = enter_locale(&mut rt, lang);

        edit_doc(
            &mut rt,
            "CLAUDE.md",
            "claude-code",
            Some("inline-review"),
            (9, 20),
            "Line alpha 2.",
        )
        .unwrap();
        edit_doc(
            &mut rt,
            "CLAUDE.md",
            "codex",
            Some("inline-review"),
            (24, 34),
            "Line beta 2.",
        )
        .unwrap();
        edit_doc(
            &mut rt,
            "CLAUDE.md",
            "claude-code",
            Some("review-required"),
            (0, 7),
            "# Rules!",
        )
        .unwrap();
        rt.click_settle(STATUS_AGENT_LOCK_KEY);
        settle_math_and_layout(&mut rt);

        assert!(
            rt.has_key("agent-inline-review-bar")
                && rt.has_key("agent-review-changes-trigger")
                && rt.has_key("agent-inline-keep-all")
                && rt.has_key("agent-inline-revert-all")
                && !rt.has_key("agent-collision-banner")
        );
        audit_runtime(&rt).assert_clean(&format!("{label}-inline-collision-locked"));
        // Unified review: while inline hunks OR staged proposals exist, OpenReview
        // stays inside the live editor and navigates directly to the target card.
        run_effect(&mut rt, CommandEffect::OpenReview);
        assert_eq!(rt.main_win().sub.active_surface, ActiveSurface::Document);
        rt.update(|s, _| {
            let _ = crate::workbench_host::inline_review_keep_all(s);
        });
        settle_math_and_layout(&mut rt);
        // Staged proposal remains -> still unified inside the live editor with inline card + nav!
        assert!(rt.has_key("agent-inline-review-bar"));
        assert!(rt.has_key("agent-inline-next"));
        assert!(rt.elements().iter().any(|e| {
            e.key
                .as_deref()
                .is_some_and(|k| k.starts_with("agent-proposal-card-"))
        }));
        run_effect(&mut rt, CommandEffect::OpenReview);
        assert_eq!(rt.main_win().sub.active_surface, ActiveSurface::Document);
        audit_runtime(&rt).assert_clean(&format!("{label}-unified-inline-proposal"));
        // Once every pending proposal is resolved via unified Discard All, OpenReview opens audit/history.
        rt.click_settle("agent-inline-revert-all");
        settle_math_and_layout(&mut rt);
        run_effect(&mut rt, CommandEffect::OpenReview);
        assert!(rt.has_key(REVIEW_PAGE_KEY));
        audit_runtime(&rt).assert_clean(&format!("{label}-review-queue"));
        run_effect(&mut rt, CommandEffect::OpenArtifacts);
        assert!(rt.has_key(ARTIFACT_PAGE_KEY));
        audit_runtime(&rt).assert_clean(&format!("{label}-artifact-panel"));

        let expected = if lang == Language::SimplifiedChinese {
            SIMPLIFIED_CHINESE
        } else {
            ENGLISH
        };
        assert_eq!(crate::i18n::current_locale(), expected);
    }
}

#[test]
fn concurrent_reads_and_disjoint_cow_edits_never_raise_collision_banner_or_toast() {
    let mut rt = TestWorkbench::new()
        .with_file(
            "notes/example.md",
            "# Example\n\n## Alpha\n\nAlpha body.\n\n## Beta\n\nBeta body.\n",
        )
        .enable_all_plugins()
        .open_markdown("notes/example.md")
        .live()
        .boot_strict((1200.0, 800.0), false);
    let _en = enter_locale(&mut rt, Language::English);

    // 1. Two distinct agents read the same document -> ZERO collision banner and ZERO toast!
    let read1 = rt
        .state
        .workspace
        .mcp_mut()
        .execute_command(
            "claude-code",
            "doc_read",
            json!({ "path": "notes/example.md" }),
            None,
        )
        .unwrap();
    let rev0 = read1["revision"].as_u64().unwrap();
    let read2 = rt
        .state
        .workspace
        .mcp_mut()
        .execute_command(
            "pica-cli",
            "doc_read",
            json!({ "path": "notes/example.md" }),
            None,
        )
        .unwrap();
    assert!(read2.is_object());
    settle_math_and_layout(&mut rt);

    assert!(!rt.has_key("agent-collision-banner"));
    assert!(
        rt.main_win().sub.toasts.latest().is_none(),
        "concurrent doc_read must never raise a collision toast"
    );

    // 2. Two agents edit disjoint sections concurrently from the SAME base revision `rev0`:
    //    CoW 3-way auto-merge succeeds cleanly -> ZERO collision banner, ZERO `concurrent_agents`,
    //    unified inline review bar attributes both agents cleanly!
    let e1 = rt
        .state
        .workspace
        .mcp_mut()
        .execute_command(
            "claude-code",
            "doc_edit_section",
            json!({
                "path": "notes/example.md",
                "expected_revision": rev0,
                "section_slug": "alpha",
                "mode": "replace",
                "markdown": "## Alpha\n\nAlpha by Claude."
            }),
            Some(pica_mcp::WriteMode::InlineReview),
        )
        .unwrap();
    assert!(e1.get("concurrent_agents").is_none());
    let e2 = rt
        .state
        .workspace
        .mcp_mut()
        .execute_command(
            "codex",
            "doc_edit_section",
            json!({
                "path": "notes/example.md",
                "expected_revision": rev0,
                "section_slug": "beta",
                "mode": "replace",
                "markdown": "## Beta\n\nBeta by Codex."
            }),
            Some(pica_mcp::WriteMode::InlineReview),
        )
        .unwrap();
    assert_eq!(e2["status"], "cow_auto_merged");
    assert!(
        e2.get("concurrent_agents").is_none(),
        "clean CoW 3-way auto-merge must not attach concurrent_agents collision warnings"
    );
    rt.update(|s, tx| {
        crate::workbench_host::drain_live_workspace_effects(s, MAIN_WINDOW_KEY, tx);
    });
    settle_math_and_layout(&mut rt);

    assert!(!rt.has_key("agent-collision-banner"));
    assert!(rt.has_key("agent-inline-review-bar"));
    assert_eq!(rt.state.app.inline_review.total_conflicts(), 0);
    assert!(
        !rt.main_win()
            .sub
            .toasts
            .latest()
            .is_some_and(|t| t.title.contains("collision") || t.title.contains("碰撞")),
        "clean multi-agent auto-merge must never raise a collision toast"
    );
}
