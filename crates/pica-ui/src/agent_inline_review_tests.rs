#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;

use pica_mcp::{McpServer, ServerConfig, WriteMode};
use pica_workspace::{WorkspaceConfig, WorkspaceSession};
use serde_json::json;
use tempfile::tempdir;

use super::*;

fn setup_live(files: &[(&str, &str)]) -> (tempfile::TempDir, McpServer) {
    let dir = tempdir().unwrap();
    for (rel, body) in files {
        let full = dir.path().join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(full, body).unwrap();
    }
    let session = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).unwrap();
    let mut mcp = McpServer::new(
        session,
        ServerConfig {
            mode: WriteMode::InlineReview,
            ..ServerConfig::default()
        },
    );
    mcp.enable_live();
    (dir, mcp)
}

#[test]
fn twenty_sequential_edits_track_keep_one_revert_one_and_revert_all_cleanly() {
    let mut initial = String::from("# Batch\n\n");
    for i in 1..=20 {
        initial.push_str(&format!("段落 {i} 旧内容。\n\n"));
    }
    let (dir, mut mcp) = setup_live(&[("doc.md", &initial)]);
    let mut store = InlineReviewStore::default();

    let read = mcp
        .execute_command("claude", "doc_read", json!({ "path": "doc.md" }), None)
        .unwrap();
    let mut rev = read["revision"].as_u64().unwrap();

    for i in 1..=20 {
        let rel = mcp.workspace().resolve("doc.md").unwrap();
        let id = mcp.workspace().find_open(&rel).unwrap();
        let text = mcp.workspace().document(id).unwrap().text().to_string();
        let old = format!("段落 {i} 旧内容。");
        let new = format!("段落 {i} 新内容🙂。");
        let start = text.find(&old).unwrap();
        let end = start + old.len();
        let out = mcp
            .execute_command(
                "claude",
                "doc_apply_edits",
                json!({
                    "path": "doc.md",
                    "expected_revision": rev,
                    "edits": [{"range": {"start": start, "end": end}, "replacement": new}]
                }),
                None,
            )
            .unwrap();
        rev = out["revision"].as_u64().unwrap();
        for change in mcp.take_agent_changes() {
            store.record_change(mcp.workspace_mut(), &change);
        }
    }

    let rel = mcp.workspace().resolve("doc.md").unwrap();
    let doc_id = mcp.workspace().find_open(&rel).unwrap();
    let snaps = store.snapshots_for_doc(doc_id, mcp.workspace().document(doc_id).unwrap());
    assert_eq!(snaps.len(), 20);
    assert_eq!(snaps[0].before_text, "段落 1 旧内容。");
    assert_eq!(snaps[0].after_text, "段落 1 新内容🙂。");

    // Keep hunk #1 in place; revert hunk #2 in place; other 18 stay intact!
    let keep_id = snaps[0].id;
    let revert_id = snaps[1].id;
    assert_eq!(store.keep_hunk(mcp.workspace_mut(), keep_id), Some(doc_id));
    assert_eq!(
        store
            .revert_hunk(mcp.workspace_mut(), revert_id, Timestamp::from_millis(10))
            .unwrap(),
        Some(doc_id)
    );
    assert_eq!(store.total_count(), 18);
    let mid_text = mcp.workspace().document(doc_id).unwrap().text().to_string();
    assert!(mid_text.contains("段落 1 新内容🙂。"));
    assert!(mid_text.contains("段落 2 旧内容。"));
    assert!(mid_text.contains("段落 20 新内容🙂。"));

    // Revert All reverts the remaining 18 hunks atomically in one click!
    let reverted = store
        .revert_all(mcp.workspace_mut(), Timestamp::from_millis(20))
        .unwrap();
    assert_eq!(reverted, 18);
    assert!(store.is_empty());
    let final_text = mcp.workspace().document(doc_id).unwrap().text().to_string();
    assert!(final_text.contains("段落 1 新内容🙂。")); // kept hunk survives!
    assert!(final_text.contains("段落 2 旧内容。"));
    assert!(final_text.contains("段落 20 旧内容。"));
    assert!(!final_text.contains("段落 20 新内容🙂。"));
    // Disk now matches kept state (only paragraph 1 changed).
    let disk = fs::read_to_string(dir.path().join("doc.md")).unwrap();
    assert_eq!(disk, final_text);
}

#[test]
fn repeated_agent_rewrites_on_same_region_coalesce_into_single_hunk() {
    let (_dir, mut mcp) = setup_live(&[("notes.md", "# Title\n\nOriginal sentence.\n")]);
    let mut store = InlineReviewStore::default();
    let read = mcp
        .execute_command("agent", "doc_read", json!({ "path": "notes.md" }), None)
        .unwrap();
    let rev1 = read["revision"].as_u64().unwrap();

    // Edit 1: Original -> Draft one
    let out1 = mcp
        .execute_command(
            "agent",
            "doc_apply_edits",
            json!({
                "path": "notes.md",
                "expected_revision": rev1,
                "edits": [{"range": {"start": 9, "end": 27}, "replacement": "Draft one text."}]
            }),
            None,
        )
        .unwrap();
    for c in mcp.take_agent_changes() {
        store.record_change(mcp.workspace_mut(), &c);
    }

    // Edit 2: Encloses Draft one -> Final polished
    let rev2 = out1["revision"].as_u64().unwrap();
    let _out2 = mcp
        .execute_command(
            "agent",
            "doc_apply_edits",
            json!({
                "path": "notes.md",
                "expected_revision": rev2,
                "edits": [{"range": {"start": 9, "end": 24}, "replacement": "Final polished."}]
            }),
            None,
        )
        .unwrap();
    for c in mcp.take_agent_changes() {
        store.record_change(mcp.workspace_mut(), &c);
    }

    let rel = mcp.workspace().resolve("notes.md").unwrap();
    let doc_id = mcp.workspace().find_open(&rel).unwrap();
    let snaps = store.snapshots_for_doc(doc_id, mcp.workspace().document(doc_id).unwrap());
    assert_eq!(
        snaps.len(),
        1,
        "overlapping rewrites must coalesce into 1 hunk"
    );
    assert_eq!(snaps[0].before_text, "Original sentence.");
    assert_eq!(snaps[0].after_text, "Final polished.");

    // One-click revert restores exact original pre-Agent text!
    store
        .revert_all(mcp.workspace_mut(), Timestamp::from_millis(5))
        .unwrap();
    assert_eq!(
        mcp.workspace().document(doc_id).unwrap().text().to_string(),
        "# Title\n\nOriginal sentence.\n"
    );
}

#[test]
fn editorial_word_and_cjk_diff_pinpoints_exact_changed_segments() {
    let zh = diff_editorial_tokens(
        "我们可以支持高精度的排版引擎",
        "我们支持高精度且零重叠的排版引擎",
    );
    assert_eq!(
        zh,
        vec![
            DiffOp::Equal("我们".to_owned()),
            DiffOp::Delete("可以".to_owned()),
            DiffOp::Equal("支持高精度".to_owned()),
            DiffOp::Insert("且零重叠".to_owned()),
            DiffOp::Equal("的排版引擎".to_owned()),
        ]
    );

    let en = diff_editorial_tokens("The quick brown fox jumps", "The fast brown fox leaps");
    assert_eq!(
        en,
        vec![
            DiffOp::Equal("The ".to_owned()),
            DiffOp::Delete("quick".to_owned()),
            DiffOp::Insert("fast".to_owned()),
            DiffOp::Equal(" brown fox ".to_owned()),
            DiffOp::Delete("jumps".to_owned()),
            DiffOp::Insert("leaps".to_owned()),
        ]
    );
}

#[test]
fn reverting_agent_hunk_never_force_saves_preexisting_user_draft_and_surfaces_conflicts() {
    let (dir, mut mcp) = setup_live(&[("notes.md", "# Title\n\nBody.\n")]);
    let mut store = InlineReviewStore::default();

    // Open the document and simulate an unsaved user draft edit before Agent touches it.
    let rel = mcp.workspace().resolve("notes.md").unwrap();
    let doc_id = mcp.workspace_mut().open_document(&rel).unwrap();
    {
        let doc = mcp.workspace_mut().document_mut(doc_id).unwrap();
        let rev = doc.revision();
        let user_tx = Transaction::new(vec![TextEdit::insert(
            BufferOffset::new(0),
            "DRAFT HEADER\n",
        )])
        .with_origin(TransactionOrigin::User)
        .with_undo_policy(UndoPolicy::Boundary);
        doc.commit(None, &user_tx, Some(rev), Timestamp::from_millis(10))
            .unwrap();
        assert!(doc.is_dirty());
    }

    // Agent edits in InlineReview (`in_memory_only`) mode while user draft is still unsaved.
    let read = mcp
        .execute_command("agent", "doc_read", json!({ "path": "notes.md" }), None)
        .unwrap();
    let rev1 = read["revision"].as_u64().unwrap();
    mcp.execute_command(
        "agent",
        "doc_apply_edits",
        json!({
            "path": "notes.md",
            "expected_revision": rev1,
            "edits": [{"range": {"start": 22, "end": 27}, "replacement": "Agent body."}]
        }),
        Some(pica_mcp::WriteMode::InlineReview),
    )
    .unwrap();
    for c in mcp.take_agent_changes() {
        assert!(c.was_dirty_before);
        store.record_change(mcp.workspace_mut(), &c);
    }

    // User reverts Agent hunk: disk MUST NOT be overwritten with the unsaved "DRAFT HEADER"!
    store
        .revert_file(mcp.workspace_mut(), doc_id, Timestamp::from_millis(20))
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.path().join("notes.md")).unwrap(),
        "# Title\n\nBody.\n",
        "reverting Agent edit must never silently write user's unsaved draft to disk"
    );
    assert!(mcp.workspace().document(doc_id).unwrap().is_dirty());
    assert_eq!(
        mcp.workspace().document(doc_id).unwrap().text().to_string(),
        "DRAFT HEADER\n# Title\n\nBody.\n"
    );

    // Save cleanly, apply another InlineReview edit, mutate disk externally, and click Keep:
    // `take_save_errors()` must capture the `DiskChanged` conflict rather than swallowing it!
    mcp.workspace_mut().save_document(doc_id).unwrap();
    let read2 = mcp
        .execute_command("agent", "doc_read", json!({ "path": "notes.md" }), None)
        .unwrap();
    let rev2 = read2["revision"].as_u64().unwrap();
    mcp.execute_command(
        "agent",
        "doc_apply_edits",
        json!({
            "path": "notes.md",
            "expected_revision": rev2,
            "edits": [{"range": {"start": 0, "end": 12}, "replacement": "CLEAN HEADER"}]
        }),
        Some(pica_mcp::WriteMode::InlineReview),
    )
    .unwrap();
    for c in mcp.take_agent_changes() {
        assert!(!c.was_dirty_before);
        store.record_change(mcp.workspace_mut(), &c);
    }
    std::fs::write(dir.path().join("notes.md"), "EXTERNAL DISK EDIT\n").unwrap();
    assert_eq!(store.keep_file(mcp.workspace_mut(), doc_id), 1);
    let errs = store.take_save_errors();
    assert_eq!(errs.len(), 1);
    assert!(matches!(
        errs[0].1,
        pica_workspace::WorkspaceError::DiskChanged { .. }
    ));
}

#[test]
fn collision_alert_respects_real_time_window_boundaries_scopes_and_active_inline_review() {
    use pica_mcp::{AgentTouch, DEFAULT_COLLISION_WINDOW_MS};
    use pica_workbench::review_engine::CollisionScope;

    let touch = |agent: &str, ts: u64, target: Option<&str>, is_write: bool| AgentTouch {
        doc_path: "notes/example.md".to_owned(),
        target: target.map(str::to_owned),
        agent_name: agent.to_owned(),
        timestamp_ms: ts,
        command: if is_write {
            "doc_apply_edits"
        } else {
            "doc_read"
        }
        .to_owned(),
        is_write,
    };

    let window = DEFAULT_COLLISION_WINDOW_MS; // 300_000 ms (5 min)
    let touches = vec![
        touch("claude-code", 10_000, Some("#1~abcd"), true),
        touch("pica-cli", 20_000, Some("#1~abcd"), false),
    ];

    // Within window: produces collision alert with block scope.
    let inside = collision_alert_for_doc_at("notes/example.md", &touches, &[], 309_999, window)
        .expect("expected active collision within 5 min window");
    assert_eq!(inside.scope, CollisionScope::Block);
    assert!(inside.has_peer_write);

    // Exact expiry boundary for the earlier touch (10_000 + 300_000 = 310_000): only 1 agent
    // remains in window -> alert disappears!
    assert!(
        collision_alert_for_doc_at("notes/example.md", &touches, &[], 310_000, window).is_none(),
        "collision must expire at exact window boundary"
    );
    // Past window for both touches -> still None.
    assert!(
        collision_alert_for_doc_at("notes/example.md", &touches, &[], 500_000, window).is_none(),
        "collision must remain None past window"
    );

    // Single normalized agent (alias deduplication) never produces a collision.
    let single_agent = vec![
        touch("claude-code", 10_000, None, true),
        touch("Claude Code", 12_000, None, false),
    ];
    assert!(
        collision_alert_for_doc_at("notes/example.md", &single_agent, &[], 15_000, window)
            .is_none()
    );

    // Section & document overlap scopes are preserved.
    let section_touches = vec![
        touch("codex", 10_000, Some("overview"), false),
        touch("cursor", 11_000, Some("overview"), false),
    ];
    let sec = collision_alert_for_doc_at("notes/example.md", &section_touches, &[], 12_000, window)
        .expect("section overlap expected");
    assert_eq!(sec.scope, CollisionScope::Section);
    assert!(!sec.has_peer_write);

    let doc_touches = vec![
        touch("codex", 10_000, Some("intro"), false),
        touch("cursor", 11_000, Some("summary"), false),
    ];
    let doc_level =
        collision_alert_for_doc_at("notes/example.md", &doc_touches, &[], 12_000, window)
            .expect("document overlap expected");
    assert_eq!(doc_level.scope, CollisionScope::Document);

    // Active multi-agent inline review keeps alerting even after historical touches expire!
    let inline = vec!["claude-code".to_owned(), "codex".to_owned()];
    let active_inline = evaluate_collision_alert_at(
        "notes/example.md",
        &touches,
        &inline,
        900_000,
        window,
        Some(PASSIVE_COLLISION_DISPLAY_TTL_MS),
    )
    .expect("active multi-agent inline review must remain visible");
    assert!(active_inline.expires_at_ms.is_none());

    // One active inline client + one historical peer: alerts while peer is in window, expires
    // when peer leaves the 5 min window.
    let one_inline = vec!["codex".to_owned()];
    let one_peer = vec![touch("pica-cli", 10_000, None, false)];
    assert!(
        collision_alert_for_doc_at("notes/example.md", &one_peer, &one_inline, 309_999, window)
            .is_some()
    );
    assert!(
        collision_alert_for_doc_at("notes/example.md", &one_peer, &one_inline, 310_000, window)
            .is_none()
    );

    // Passive touch-only collision obeys the quick display TTL in UI evaluation.
    let passive_fresh = evaluate_collision_alert_at(
        "notes/example.md",
        &touches,
        &[],
        20_000 + PASSIVE_COLLISION_DISPLAY_TTL_MS - 1,
        window,
        Some(PASSIVE_COLLISION_DISPLAY_TTL_MS),
    );
    assert!(passive_fresh.is_some());
    let passive_expired = evaluate_collision_alert_at(
        "notes/example.md",
        &touches,
        &[],
        20_000 + PASSIVE_COLLISION_DISPLAY_TTL_MS,
        window,
        Some(PASSIVE_COLLISION_DISPLAY_TTL_MS),
    );
    assert!(passive_expired.is_none());
}

#[test]
fn unified_cow_merge_and_in_place_conflict_resolution_render_inside_live_editor() {
    use crate::commands::CommandEffect;
    use crate::state::MAIN_WINDOW_KEY;
    use crate::test_support::TestWorkbench;
    use crate::workbench_host::{
        ActiveSurface, dispatch_command_effect, handle_cli_command, inline_review_resolve_conflict,
    };

    let initial = "# Plan\n\n## Shared\n\nBase body.\n\n## Notes\n\nBase notes.\n";
    let mut rt = TestWorkbench::new()
        .with_file("plan.md", initial)
        .enable_all_plugins()
        .open_markdown("plan.md")
        .live()
        .boot_strict((1200.0, 800.0), false);
    let ws = rt.state.workspace.root().to_path_buf();
    let mut r0 = 0u64;
    rt.update(|s, tx| {
        r0 = handle_cli_command(
            s,
            MAIN_WINDOW_KEY,
            Some(ws.as_path()),
            "doc_read",
            json!({"path": "plan.md"}),
            Some("claude"),
            None,
            tx,
        )
        .unwrap()["revision"]
            .as_u64()
            .unwrap();
    });

    // Two Agents edit the same document concurrently via CoW branches.
    rt.update(|s, tx| {
        let r1 = handle_cli_command(
            s,
            MAIN_WINDOW_KEY,
            Some(ws.as_path()),
            "doc_edit_section",
            json!({
                "path": "plan.md",
                "expected_revision": r0,
                "section_slug": "shared",
                "mode": "replace",
                "markdown": "## Shared\n\nClaude shared.",
                "cow": true
            }),
            Some("Claude Code"),
            None,
            tx,
        )
        .unwrap();
        assert_eq!(r1["status"], "cow_staged");

        let r2 = handle_cli_command(
            s,
            MAIN_WINDOW_KEY,
            Some(ws.as_path()),
            "doc_edit_section",
            json!({
                "path": "plan.md",
                "expected_revision": r0,
                "section_slug": "shared",
                "mode": "replace",
                "markdown": "## Shared\n\nCodex shared.",
                "cow": true
            }),
            Some("Codex"),
            None,
            tx,
        )
        .unwrap();
        assert_eq!(r2["status"], "cow_staged");
    });
    rt.settle();

    // Unified single-line top review bar exposes Change List + unified Discard/Accept all
    // without manual CoW branch merge/discard jargon (#585 §3).
    assert!(rt.has_key("agent-inline-review-bar"));
    assert!(rt.has_key("agent-review-changes-trigger"));
    assert!(rt.has_key("agent-inline-keep-all"));
    assert!(rt.has_key("agent-inline-revert-all"));
    assert!(!rt.has_key("agent-cow-merge-all"));
    assert!(!rt.has_key("agent-cow-discard-all"));
    assert_eq!(
        rt.state.unified_review_pending_count(rt.main_win()),
        2,
        "status bar count must include active CoW branches"
    );

    // Triggering `OpenReview` keeps the user inside the live editor (no split panel).
    rt.update(|s, tx| {
        dispatch_command_effect(s, MAIN_WINDOW_KEY, CommandEffect::OpenReview, tx);
    });
    rt.settle();
    assert_eq!(rt.main_win().sub.active_surface, ActiveSurface::Document);

    // Merge both CoW branches via unified UI RPC -> surfaces 1 in-place conflict card.
    let mut merge_out = serde_json::Value::Null;
    rt.update(|s, tx| {
        merge_out = handle_cli_command(
            s,
            MAIN_WINDOW_KEY,
            Some(ws.as_path()),
            "ui_cow_merge",
            json!({}),
            Some("user"),
            None,
            tx,
        )
        .unwrap();
    });
    rt.settle();
    assert_eq!(merge_out["inline_conflicts"], 1);
    assert!(rt.has_key("agent-conflict-card-1"));
    assert!(rt.has_key("agent-conflict-keep-ours-1"));
    assert!(rt.has_key("agent-conflict-keep-both-1"));

    // Resolve the conflict by taking Codex's variant (branch 2) right in place.
    rt.update(|s, _| {
        assert!(
            inline_review_resolve_conflict(
                s,
                1,
                pica_mcp::MergeChoice::TakeVariant { branch_id: 2 }
            )
            .unwrap()
        );
    });
    rt.settle();
    assert!(!rt.has_key("agent-conflict-card-1"));
    let mut doc_text = String::new();
    rt.update(|s, tx| {
        doc_text = handle_cli_command(
            s,
            MAIN_WINDOW_KEY,
            Some(ws.as_path()),
            "doc_read",
            json!({"path": "plan.md"}),
            Some("human"),
            None,
            tx,
        )
        .unwrap()["text"]
            .as_str()
            .unwrap()
            .to_owned();
    });
    assert!(doc_text.contains("Codex shared."), "got: {doc_text}");
    assert!(!doc_text.contains("<<<<<<<"));
}

#[test]
fn review_prev_next_scrolls_and_centers_offscreen_hunks_and_conflicts_even_when_unfocused() {
    use crate::state::MAIN_WINDOW_KEY;
    use crate::test_support::TestWorkbench;
    use crate::workbench_host::handle_cli_command;

    // Build a tall virtualized document (> 64 top-level blocks) with offscreen targets
    // at middle (block ~45) and near the bottom (block ~90) so scrolling MUST actually move.
    let mut md = String::from("# Long Review Doc\n\n");
    for i in 1..=85 {
        if i == 42 {
            md.push_str("## Mid Target\n\nOriginal middle paragraph.\n\n## Middle Spacer\n\n");
        } else if i == 80 {
            md.push_str(
                "## Bottom Conflict\n\nOriginal bottom conflict paragraph.\n\n## Tail Spacer\n\n",
            );
        } else {
            md.push_str(&format!(
                "Spacer paragraph #{i}: keeps review targets strictly offscreen below the initial viewport.\n\n"
            ));
        }
    }

    let mut rt = TestWorkbench::new()
        .with_file("long.md", &md)
        .enable_all_plugins()
        .open_markdown("long.md")
        .live()
        .boot_strict((1200.0, 720.0), false);
    let ws = rt.state.workspace.root().to_path_buf();

    // Explicitly blur the editor (`editor_focused = false`) to reproduce the real-world
    // case where `EDITOR_CARET` is NOT mounted before clicking `↑` / `↓`.
    rt.main_win_mut().editor_focused = false;
    rt.invalidate();
    rt.settle();
    assert!(
        rt.find(crate::view::EDITOR_CARET).is_none(),
        "precondition: editor starts unfocused with no mounted caret"
    );
    assert!(
        rt.main_win().editor_scroll_y.get() < 5.0,
        "precondition: viewport starts at top"
    );

    let mut rev0 = 0u64;
    rt.update(|s, tx| {
        rev0 = handle_cli_command(
            s,
            MAIN_WINDOW_KEY,
            Some(ws.as_path()),
            "doc_read",
            json!({"path": "long.md"}),
            Some("claude"),
            None,
            tx,
        )
        .unwrap()["revision"]
            .as_u64()
            .unwrap();
    });

    // Stage 1 clean middle edit (Claude) + 2 conflicting bottom edits (Claude & Codex) via CoW.
    rt.update(|s, tx| {
        handle_cli_command(
            s,
            MAIN_WINDOW_KEY,
            Some(ws.as_path()),
            "doc_edit_section",
            json!({
                "path": "long.md",
                "expected_revision": rev0,
                "section_slug": "mid-target",
                "mode": "replace",
                "markdown": "## Mid Target\n\nUpdated middle paragraph by Claude.",
                "cow": true
            }),
            Some("Claude Code"),
            None,
            tx,
        )
        .unwrap();
        handle_cli_command(
            s,
            MAIN_WINDOW_KEY,
            Some(ws.as_path()),
            "doc_edit_section",
            json!({
                "path": "long.md",
                "expected_revision": rev0,
                "section_slug": "bottom-conflict",
                "mode": "replace",
                "markdown": "## Bottom Conflict\n\nClaude bottom text.",
                "cow": true
            }),
            Some("Claude Code"),
            None,
            tx,
        )
        .unwrap();
        handle_cli_command(
            s,
            MAIN_WINDOW_KEY,
            Some(ws.as_path()),
            "doc_edit_section",
            json!({
                "path": "long.md",
                "expected_revision": rev0,
                "section_slug": "bottom-conflict",
                "mode": "replace",
                "markdown": "## Bottom Conflict\n\nCodex bottom text.",
                "cow": true
            }),
            Some("Codex"),
            None,
            tx,
        )
        .unwrap();
        handle_cli_command(
            s,
            MAIN_WINDOW_KEY,
            Some(ws.as_path()),
            "ui_cow_merge",
            json!({}),
            Some("user"),
            None,
            tx,
        )
        .unwrap();
    });
    // Ensure editor stays unfocused right before clicking `↓`!
    rt.main_win_mut().editor_focused = false;
    rt.invalidate();
    rt.settle();
    assert!(rt.state.app.inline_review.total_count() >= 1);
    assert_eq!(rt.state.app.inline_review.total_conflicts(), 1);
    assert_eq!(
        rt.element("agent-inline-nav-counter").text.as_deref(),
        Some("0/2")
    );

    let scroll_rect = rt.element_rect("document-scroll");

    // Click `↓` #1: MUST jump & scroll down to middle hunk (1/2), even though editor was unfocused!
    rt.click("agent-inline-next");
    for _ in 0..120 {
        if !rt.frame(1.0 / 60.0) {
            break;
        }
    }
    let y_mid = rt.main_win().editor_scroll_y.get();
    assert!(
        y_mid > 400.0,
        "clicking ↓ while unfocused must scroll viewport down to offscreen middle hunk, got scroll_y={y_mid}"
    );
    assert_eq!(
        rt.element("agent-inline-nav-counter").text.as_deref(),
        Some("1/2")
    );
    let mid_card = rt
        .elements()
        .into_iter()
        .find(|e| {
            e.key
                .as_deref()
                .is_some_and(|k| k.starts_with("agent-hunk-card-"))
        })
        .expect("middle hunk card must be mounted in viewport after ↓");
    assert!(
        mid_card.rect[1] + mid_card.rect[3] >= scroll_rect[1]
            && mid_card.rect[1] <= scroll_rect[1] + scroll_rect[3],
        "middle hunk card must be visible inside document-scroll: card={:?}, vp={scroll_rect:?}",
        mid_card.rect
    );

    // Click `↓` #2: MUST jump further down to bottom merge conflict (2/2)!
    rt.click("agent-inline-next");
    for _ in 0..120 {
        if !rt.frame(1.0 / 60.0) {
            break;
        }
    }
    let y_bot = rt.main_win().editor_scroll_y.get();
    assert!(
        y_bot > y_mid + 300.0,
        "clicking ↓ a second time must scroll further down to offscreen merge conflict: y_mid={y_mid}, y_bot={y_bot}"
    );
    assert_eq!(
        rt.element("agent-inline-nav-counter").text.as_deref(),
        Some("2/2")
    );
    let conflict_rect = rt.element_rect("agent-conflict-card-1");
    assert!(
        conflict_rect[1] + conflict_rect[3] >= scroll_rect[1]
            && conflict_rect[1] <= scroll_rect[1] + scroll_rect[3],
        "conflict card must be visible inside document-scroll: card={conflict_rect:?}, vp={scroll_rect:?}"
    );

    // Click `↑`: MUST jump & scroll back up to middle hunk (1/2)!
    rt.click("agent-inline-prev");
    for _ in 0..120 {
        if !rt.frame(1.0 / 60.0) {
            break;
        }
    }
    let y_back = rt.main_win().editor_scroll_y.get();
    assert!(
        (y_back - y_mid).abs() < 150.0,
        "clicking ↑ must jump back up to middle hunk: y_mid={y_mid}, y_back={y_back}"
    );
    assert_eq!(
        rt.element("agent-inline-nav-counter").text.as_deref(),
        Some("1/2")
    );
}

#[test]
fn open_editorial_review_highlights_only_inserted_words_and_eliminates_duplicate_rendering() {
    use crate::state::MAIN_WINDOW_KEY;
    use crate::test_support::TestWorkbench;
    use crate::workbench_host::handle_cli_command;

    let initial = "# Editorial Diff\n\n我们支持高精度排版引擎。\n\n第二段末尾。\n";
    let mut rt = TestWorkbench::new()
        .with_file("diff.md", initial)
        .enable_all_plugins()
        .open_markdown("diff.md")
        .live()
        .boot_strict((1200.0, 760.0), false);
    let ws = rt.state.workspace.root().to_path_buf();

    // 1. Replacement edit on paragraph 1 + pure insertion on paragraph 2.
    let mut rev = 0u64;
    rt.update(|s, tx| {
        rev = handle_cli_command(
            s,
            MAIN_WINDOW_KEY,
            Some(ws.as_path()),
            "doc_read",
            json!({"path": "diff.md"}),
            Some("claude"),
            None,
            tx,
        )
        .unwrap()["revision"]
            .as_u64()
            .unwrap();
    });
    let doc_id = rt.state.active_doc_id(MAIN_WINDOW_KEY).unwrap();
    let p1_old = "我们支持高精度排版引擎。";
    let p1_new = "我们支持高精度且零抖动排版引擎。";
    let p1_start = initial.find(p1_old).unwrap();
    let p2_end = initial.find("第二段末尾。").unwrap() + "第二段末尾。".len();
    rt.update(|s, tx| {
        handle_cli_command(
            s,
            MAIN_WINDOW_KEY,
            Some(ws.as_path()),
            "doc_apply_edits",
            json!({
                "path": "diff.md",
                "expected_revision": rev,
                "edits": [
                    { "range": { "start": p1_start, "end": p1_start + p1_old.len() }, "replacement": p1_new },
                    { "range": { "start": p2_end, "end": p2_end }, "replacement": "新增尾巴" }
                ]
            }),
            Some("Claude Code"),
            Some("inline-review"),
            tx,
        )
        .unwrap();
    });
    rt.settle();

    // Word/CJK-level inserted ranges must pinpoint ONLY "且零抖动" and "新增尾巴",
    // never highlighting the unchanged prefix "我们支持高精度".
    let doc = rt.state.workspace.document(doc_id).unwrap();
    let snaps = rt.state.app.inline_review.snapshots_for_doc(doc_id, doc);
    let ins_ranges = rt.state.app.inline_review.inserted_buffer_ranges(&snaps);
    let ins_slices: Vec<String> = ins_ranges
        .iter()
        .map(|r| doc.text().slice(r.clone()).into_owned())
        .collect();
    assert_eq!(
        ins_slices,
        vec!["且零抖动".to_owned(), "新增尾巴".to_owned()]
    );

    // Pure insertion hunks (zero deletions) must render ZERO `agent-hunk-diff-*` deletion strip!
    assert!(
        rt.keys_with_prefix("agent-hunk-diff-").is_empty(),
        "pure insertions must not mount an empty deleted-text strip"
    );

    // Clean mode must return zero highlight ranges.
    rt.click_settle("agent-inline-mode-clean");
    assert!(
        rt.state
            .app
            .inline_review
            .inserted_buffer_ranges(&snaps)
            .is_empty()
    );

    // Split mode must embed the live editable leaf directly inside the right column of
    // `agent-hunk-split-*` (1:1 comparison, zero 3rd duplicate copy below).
    rt.click_settle("agent-inline-mode-split");
    let splits = rt.keys_with_prefix("agent-hunk-split-");
    assert_eq!(splits.len(), 2);
    let split_rect = rt.element_rect(&splits[0]);
    let live_leaf = rt
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref().is_some_and(|t| t.contains("且零抖动")))
        .expect("live leaf inside split right column");
    assert!(
        live_leaf.rect[0] >= split_rect[0] + split_rect[2] * 0.45
            && live_leaf.rect[1] >= split_rect[1] - 2.0
            && live_leaf.rect[1] + live_leaf.rect[3] <= split_rect[1] + split_rect[3] + 2.0,
        "live edited leaf must sit inside Split right column: leaf={:?}, split={split_rect:?}",
        live_leaf.rect
    );
}

#[test]
fn staged_review_required_proposal_renders_inline_and_jumps_in_virtualized_document() {
    use crate::state::MAIN_WINDOW_KEY;
    use crate::test_support::TestWorkbench;
    use crate::workbench_host::{ActiveSurface, handle_cli_command};

    let mut body = String::from("# Long Proposal Doc\n\n");
    for i in 1..=85 {
        body.push_str(&format!(
            "Paragraph {i} padding content for virtualization.\n\n"
        ));
    }
    body.push_str("## Deep Target\n\nOriginal deep target paragraph.\n");

    let mut rt = TestWorkbench::new()
        .with_file("deep.md", &body)
        .enable_all_plugins()
        .open_markdown("deep.md")
        .live()
        .boot_strict((1200.0, 720.0), false);
    let ws = rt.state.workspace.root().to_path_buf();

    let mut rev0 = 0u64;
    rt.update(|s, tx| {
        rev0 = handle_cli_command(
            s,
            MAIN_WINDOW_KEY,
            Some(ws.as_path()),
            "doc_read",
            json!({"path": "deep.md"}),
            Some("claude"),
            None,
            tx,
        )
        .unwrap()["revision"]
            .as_u64()
            .unwrap();
        let res = handle_cli_command(
            s,
            MAIN_WINDOW_KEY,
            Some(ws.as_path()),
            "doc_edit_section",
            json!({
                "path": "deep.md",
                "expected_revision": rev0,
                "section_slug": "deep-target",
                "mode": "replace",
                "markdown": "## Deep Target\n\nProposed deep replacement by Claude."
            }),
            Some("Claude Code"),
            Some("review-required"),
            tx,
        )
        .unwrap();
        assert_eq!(res["status"], "pending_review");
    });
    rt.settle();

    // Must stay unified inside the live editor with working `0/1` nav controls.
    assert_eq!(rt.main_win().sub.active_surface, ActiveSurface::Document);
    assert!(rt.has_key("agent-inline-review-bar"));
    assert_eq!(
        rt.element("agent-inline-nav-counter").text.as_deref(),
        Some("0/1")
    );

    // Clicking `↓` must jump straight down into the offscreen virtualized block and
    // mount the inline proposal card visible inside `document-scroll`.
    let scroll_rect = rt.element_rect("document-scroll");
    rt.click("agent-inline-next");
    for _ in 0..120 {
        if !rt.frame(1.0 / 60.0) {
            break;
        }
    }
    let y = rt.main_win().editor_scroll_y.get();
    assert!(
        y > 400.0,
        "clicking ↓ on a staged proposal must scroll deep into virtualized doc, got scroll_y={y}"
    );
    assert_eq!(
        rt.element("agent-inline-nav-counter").text.as_deref(),
        Some("1/1")
    );
    let card = rt
        .elements()
        .into_iter()
        .find(|e| {
            e.key
                .as_deref()
                .is_some_and(|k| k.starts_with("agent-proposal-card-"))
        })
        .expect("inline proposal card must be mounted in viewport after ↓");
    assert!(
        card.rect[1] + card.rect[3] >= scroll_rect[1]
            && card.rect[1] <= scroll_rect[1] + scroll_rect[3],
        "inline proposal card must be visible inside document-scroll: card={:?}, vp={scroll_rect:?}",
        card.rect
    );

    // Accepting directly from the inline card applies the edit and clears the queue.
    let accept_key = rt
        .keys_with_prefix("agent-proposal-accept-")
        .into_iter()
        .next()
        .expect("inline proposal accept button");
    rt.click_settle(&accept_key);
    assert_eq!(rt.state.workspace.mcp().proposals().count(), 0);
    assert!(
        !rt.state.app.inline_review.has_any_pending(),
        "accepting a staged proposal must finish review instead of re-spawning a duplicate inline hunk"
    );
    let doc_id = rt.state.active_doc_id(MAIN_WINDOW_KEY).unwrap();
    let final_text = rt
        .state
        .workspace
        .document(doc_id)
        .unwrap()
        .text()
        .to_string();
    assert!(final_text.contains("Proposed deep replacement by Claude."));
}

#[test]
fn inline_proposal_buttons_work_under_real_pointer_clicks_and_two_section_diff_modes() {
    use crate::state::MAIN_WINDOW_KEY;
    use crate::test_support::{TestRuntime, TestWorkbench};
    use crate::workbench_host::handle_cli_command;

    let original = "原始段落：开局先攒步数，走了第 1 步拿到 R_1，走了第 2 步拿到 R_2。";
    let proposed = "修改后段落：开局先预热，每步滚动更新传送带上的最新状态。";
    let md = format!("# 审阅测试\n\n{original}\n\n尾段正文。\n");
    let mut rt = TestWorkbench::new()
        .with_file("review.md", &md)
        .open_markdown("review.md")
        .live()
        .boot((1100.0, 720.0), true);
    let ws = rt.state.workspace.root().to_path_buf();

    let stage_proposal = |rt: &mut TestRuntime, replacement: &str| {
        let rep = replacement.to_owned();
        let ws = ws.clone();
        rt.update(move |s, tx| {
            let rev = handle_cli_command(
                s,
                MAIN_WINDOW_KEY,
                Some(ws.as_path()),
                "doc_read",
                json!({ "path": "review.md" }),
                Some("antigravity"),
                None,
                tx,
            )
            .unwrap()["revision"]
                .as_u64()
                .unwrap();
            let doc_id = s.active_doc_id(MAIN_WINDOW_KEY).unwrap();
            let full = s.workspace.document(doc_id).unwrap().text().to_string();
            let start = full.find("原始段落").unwrap();
            let end = start + original.len();
            let res = handle_cli_command(
                s,
                MAIN_WINDOW_KEY,
                Some(ws.as_path()),
                "doc_apply_edits",
                json!({
                    "path": "review.md",
                    "expected_revision": rev,
                    "edits": [{
                        "range": { "start": start, "end": end },
                        "replacement": rep,
                    }],
                }),
                Some("antigravity"),
                Some("review-required"),
                tx,
            )
            .unwrap();
            assert_eq!(res["status"], "pending_review");
        });
        rt.settle();
    };

    // Real mouse press with intervening frames + realistic 2px pointer jitter so
    // `on_any_press`, `on_drag`, and async `tx.pick` all run while the mouse is held.
    let real_mouse_click = |rt: &mut TestRuntime, key: &str| {
        let (x, y) = rt
            .find(key)
            .unwrap_or_else(|| panic!("missing pointer target {key:?}"));
        rt.pointer_move(x, y);
        rt.step();
        rt.pointer_down(x, y);
        rt.step();
        rt.pointer_move(x + 2.0, y + 1.0);
        rt.step();
        rt.pointer_up(x + 2.0, y + 1.0);
        rt.settle();
    };

    // Focus editor with caret at the heading so we can prove clicking review
    // buttons NEVER steals the caret down into the paragraph below.
    rt.focus_editor();
    rt.place_caret(2);
    rt.settle();
    let doc_id = rt.state.active_doc_id(MAIN_WINDOW_KEY).unwrap();

    // 1. Default stacked (`上下对照`) shows separate clean `Before` and `After` sections
    //    (never interleaving deleted and inserted text in one sentence), and real mouse
    //    pointer click on Reject (`拒绝整份提案`) must NOT be stolen by editor gap-snap.
    stage_proposal(&mut rt, proposed);
    let card_texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(
        card_texts.iter().any(|t| t == original) && card_texts.iter().any(|t| t == proposed),
        "stacked diff must render clean separate Before and After texts, got: {card_texts:?}"
    );
    let reject_key = rt
        .keys_with_prefix("agent-proposal-reject-")
        .into_iter()
        .next()
        .expect("proposal reject button");
    real_mouse_click(&mut rt, &reject_key);
    assert_eq!(
        rt.state.workspace.mcp().proposals().count(),
        0,
        "real pointer click on inline proposal Reject must dismiss the proposal"
    );
    assert_eq!(
        rt.caret_head(doc_id),
        2,
        "clicking inline proposal button must not steal editor caret into the block below"
    );
    assert!(
        rt.state
            .workspace
            .document(doc_id)
            .unwrap()
            .text()
            .to_string()
            .contains(original),
        "rejecting proposal must preserve original document text"
    );

    // 2. Stage again, switch to side-by-side (`左右对照`) via real pointer click,
    //    verify separate columns, then Accept (`接受整份提案`) via real pointer click!
    stage_proposal(&mut rt, proposed);
    real_mouse_click(&mut rt, "agent-inline-mode-split");
    assert_eq!(
        rt.state.app.inline_review.view_mode(),
        crate::agent_inline_review::InlineDiffViewMode::Split
    );
    let split_texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(
        split_texts.iter().any(|t| t == original) && split_texts.iter().any(|t| t == proposed),
        "split diff must render clean separate Before and After columns"
    );

    let accept_key = rt
        .keys_with_prefix("agent-proposal-accept-")
        .into_iter()
        .next()
        .expect("proposal accept button");
    real_mouse_click(&mut rt, &accept_key);
    assert_eq!(
        rt.state.workspace.mcp().proposals().count(),
        0,
        "real pointer click on inline proposal Accept must apply and clear proposal"
    );
    assert!(
        !rt.state.app.inline_review.has_any_pending(),
        "accepting staged proposal must not leave a duplicate inline hunk behind"
    );
    let after_doc = rt
        .state
        .workspace
        .document(doc_id)
        .unwrap()
        .text()
        .to_string();
    assert!(after_doc.contains(proposed));
    assert!(!after_doc.contains(original));
}

#[test]
fn stale_staged_proposal_accept_surfaces_warning_toast_instead_of_silent_noop() {
    use crate::state::MAIN_WINDOW_KEY;
    use crate::test_support::TestWorkbench;
    use crate::workbench_host::handle_cli_command;

    let md = "# Stale\n\nAlpha line.\n";
    let mut rt = TestWorkbench::new()
        .with_file("stale.md", md)
        .open_markdown("stale.md")
        .live()
        .boot((1000.0, 640.0), true);
    let ws = rt.state.workspace.root().to_path_buf();

    rt.update(|s, tx| {
        let rev = handle_cli_command(
            s,
            MAIN_WINDOW_KEY,
            Some(ws.as_path()),
            "doc_read",
            json!({ "path": "stale.md" }),
            Some("antigravity"),
            None,
            tx,
        )
        .unwrap()["revision"]
            .as_u64()
            .unwrap();
        let res = handle_cli_command(
            s,
            MAIN_WINDOW_KEY,
            Some(ws.as_path()),
            "doc_apply_edits",
            json!({
                "path": "stale.md",
                "expected_revision": rev,
                "edits": [{
                    "range": { "start": 9, "end": 14 },
                    "replacement": "Beta",
                }],
            }),
            Some("antigravity"),
            Some("review-required"),
            tx,
        )
        .unwrap();
        assert_eq!(res["status"], "pending_review");
    });
    rt.settle();

    // User edits the document so the staged proposal's base_revision becomes stale.
    rt.update(|s, _| {
        let doc_id = s.active_doc_id(MAIN_WINDOW_KEY).unwrap();
        let doc = s.workspace.document_mut(doc_id).unwrap();
        let rev = doc.revision();
        let edit_tx = Transaction::new(vec![TextEdit::insert(BufferOffset::new(0), "!")])
            .with_origin(TransactionOrigin::User)
            .with_undo_policy(UndoPolicy::Boundary);
        doc.commit(None, &edit_tx, Some(rev), Timestamp::from_millis(50))
            .unwrap();
    });
    rt.settle();

    let accept_key = rt
        .keys_with_prefix("agent-proposal-accept-")
        .into_iter()
        .next()
        .expect("proposal accept button");
    let (x, y) = rt.find(&accept_key).expect("proposal accept button rect");
    rt.pointer_move(x, y);
    rt.step();
    rt.pointer_down(x, y);
    rt.step();
    rt.step();
    rt.pointer_up(x, y);
    rt.settle();
    assert_eq!(
        rt.state.workspace.mcp().proposals().count(),
        1,
        "stale proposal must stay pending when revision conflicted"
    );
    assert!(
        !rt.main_win().sub.toasts.is_empty(),
        "failed accept must surface a warning toast instead of silently doing nothing"
    );
}

#[test]
fn multi_block_rendered_visual_diff_math_collapse_toggle_per_block_and_layout_audit() {
    use crate::state::MAIN_WINDOW_KEY;
    use crate::test_support::TestWorkbench;
    use crate::workbench_host::handle_cli_command;

    let original_section = concat!(
        "### 2.2 策略梯度定理及其推导\n\n",
        "策略参数会同时影响当前动作的选择和后续状态的访问概率。\n\n",
        "对贝尔曼期望方程 $v_\\pi(s) = \\sum_a \\pi(a\\mid s) q_\\pi(s,a)$ 求导。\n\n",
        "$$\n\\nabla_\\theta v_\\pi(s) = \\sum_a q_\\pi(s,a) \\nabla_\\theta \\pi(a\\mid s)\n$$\n\n",
        "| 变量 | 含义 |\n| --- | --- |\n| $s$ | 当前状态 |\n\n",
        "```mermaid\ngraph LR\n  A --> B\n```\n",
    );
    let proposed_section = concat!(
        "### 2.2 策略梯度定理及其推导\n\n",
        "策略参数会同时影响当前动作的选择和后续状态的访问概率。\n\n",
        "对动作价值方程 $q_\\pi(s,a) = r(s,a) + \\gamma \\sum_{s'} P(s'\\mid s,a) v_\\pi(s')$ 求导。\n\n",
        "$$\n\\nabla_\\theta v_\\pi(s) = \\sum_a q_\\pi(s,a) \\nabla_\\theta \\pi(a\\mid s) + \\sum_a \\pi(a\\mid s) \\nabla_\\theta q_\\pi(s,a)\n$$\n\n",
        "| 变量 | 含义 |\n| --- | --- |\n| $s$ | 马尔可夫状态 |\n\n",
        "```mermaid\ngraph LR\n  A --> C\n```\n",
    );

    let mut rt = TestWorkbench::new()
        .with_file("pg.md", original_section)
        .open_markdown("pg.md")
        .live()
        .boot((1280.0, 820.0), true);
    let ws = rt.state.workspace.root().to_path_buf();

    rt.update(|s, tx| {
        let rev = handle_cli_command(
            s,
            MAIN_WINDOW_KEY,
            Some(ws.as_path()),
            "doc_read",
            json!({ "path": "pg.md" }),
            Some("antigravity"),
            None,
            tx,
        )
        .unwrap()["revision"]
            .as_u64()
            .unwrap();
        let res = handle_cli_command(
            s,
            MAIN_WINDOW_KEY,
            Some(ws.as_path()),
            "doc_apply_edits",
            json!({
                "path": "pg.md",
                "expected_revision": rev,
                "edits": [{
                    "range": { "start": 0, "end": original_section.len() },
                    "replacement": proposed_section,
                }],
            }),
            Some("antigravity"),
            Some("review-required"),
            tx,
        )
        .unwrap();
        assert_eq!(res["status"], "pending_review");
    });
    crate::layout_audit::settle_math_and_layout(&mut rt);

    // 1. Default rendered mode mounts RaTeX math (`role == "img"`) INSIDE the proposal
    //    card itself and NEVER dumps raw `$$` / `\nabla_\theta` source inside the card.
    let elems = rt.elements();
    let card_el = elems
        .iter()
        .find(|e| {
            e.key
                .as_deref()
                .is_some_and(|k| k.starts_with("agent-proposal-card-"))
        })
        .expect("proposal card must mount");
    let in_card = |e: &rune::ElementInfo| -> bool {
        e.rect[2] > 0.0
            && e.rect[3] > 0.0
            && e.rect[0] >= card_el.rect[0] - 2.0
            && e.rect[1] >= card_el.rect[1] - 2.0
            && e.rect[0] + e.rect[2] <= card_el.rect[0] + card_el.rect[2] + 2.0
            && e.rect[1] + e.rect[3] <= card_el.rect[1] + card_el.rect[3] + 2.0
    };
    let card_math_imgs = elems
        .iter()
        .filter(|e| in_card(e) && e.role == "img")
        .count();
    assert!(
        card_math_imgs >= 2,
        "rendered visual diff card must mount Before & After RaTeX math images, got {card_math_imgs}"
    );
    let card_texts: Vec<String> = elems
        .iter()
        .filter(|e| in_card(e))
        .filter_map(|e| e.text.clone())
        .collect();
    assert!(
        !card_texts.iter().any(|t| t.contains("\\nabla_\\theta")),
        "rendered visual diff card must not dump raw LaTeX source in rendered mode, got: {card_texts:?}"
    );

    // 2. Unchanged heading + intro paragraph auto-collapse behind `agent-proposal-unchanged-*` pill.
    let unchanged_key = rt
        .keys_with_prefix("agent-proposal-unchanged-")
        .into_iter()
        .next()
        .expect("unchanged blocks must collapse behind toggle pill");
    assert!(
        !card_texts
            .iter()
            .any(|t| t == "策略参数会同时影响当前动作的选择和后续状态的访问概率。"),
        "collapsed unchanged paragraph must not render full prose inside card before expansion"
    );
    rt.click(&unchanged_key);
    rt.settle();
    let after_expand_texts: Vec<String> =
        rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(
        after_expand_texts
            .iter()
            .any(|t| t.contains("策略参数会同时影响当前动作的选择")),
        "clicking unchanged context pill must reveal the unchanged blocks"
    );
    // Collapse back for clean audit.
    rt.click(&unchanged_key);
    rt.settle();

    // 3. Layout audit passes in Stacked & Split at both wide (1280pt) and narrow (640pt).
    crate::layout_audit::settle_math_and_layout(&mut rt);
    crate::layout_audit::audit_runtime(&rt).assert_clean("visual-diff stacked wide");
    rt.click("agent-inline-mode-split");
    crate::layout_audit::settle_math_and_layout(&mut rt);
    crate::layout_audit::audit_runtime(&rt).assert_clean("visual-diff split wide");
    rt.set_viewport((640.0, 820.0), 1.0);
    crate::layout_audit::settle_math_and_layout(&mut rt);
    crate::layout_audit::audit_runtime(&rt).assert_clean("visual-diff split narrow");
    rt.click("agent-inline-mode-inline");
    crate::layout_audit::settle_math_and_layout(&mut rt);
    crate::layout_audit::audit_runtime(&rt).assert_clean("visual-diff stacked narrow");
    rt.set_viewport((1280.0, 820.0), 1.0);
    crate::layout_audit::settle_math_and_layout(&mut rt);

    // 4. Per-card `[源码]`/`[渲染]` toggle reveals raw source and switches cleanly back.
    rt.update(|_, tx| tx.scroll_to_instant("document-scroll", 0.0, 0.0));
    rt.settle();
    let toggle_key = rt
        .keys_with_prefix("agent-proposal-view-toggle-")
        .into_iter()
        .next()
        .expect("view mode toggle chip");
    rt.click(&toggle_key);
    rt.settle();
    let source_texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(
        source_texts.iter().any(|t| t.contains("\\nabla_\\theta")),
        "toggling card to source mode must reveal raw Markdown/LaTeX diff"
    );
    rt.click(&toggle_key);
    rt.settle();

    // 5. Per-block `[拒绝此块]` / `[接受此块]` resolves one block while keeping sibling blocks pending.
    rt.update(|_, tx| tx.scroll_to_instant("document-scroll", 0.0, 0.0));
    rt.settle();
    let doc_id = rt.state.active_doc_id(MAIN_WINDOW_KEY).unwrap();
    let reject_blk_key = rt
        .keys_with_prefix("agent-proposal-blk-reject-")
        .into_iter()
        .next()
        .expect("per-block reject button");
    rt.click(&reject_blk_key);
    rt.settle();
    assert_eq!(
        rt.state.workspace.mcp().proposals().count(),
        1,
        "rejecting one block in a multi-block proposal must keep remaining changed blocks pending"
    );

    rt.update(|_, tx| tx.scroll_to_instant("document-scroll", 0.0, 0.0));
    rt.settle();
    let accept_blk_key = rt
        .keys_with_prefix("agent-proposal-blk-accept-")
        .into_iter()
        .next()
        .expect("per-block accept button");
    rt.click(&accept_blk_key);
    rt.settle();
    assert_eq!(
        rt.state.workspace.mcp().proposals().count(),
        1,
        "accepting one block must apply only that block while keeping remaining blocks pending"
    );
    let mid_doc = rt
        .state
        .workspace
        .document(doc_id)
        .unwrap()
        .text()
        .to_string();
    assert!(
        mid_doc.contains("\\sum_a \\pi(a\\mid s) \\nabla_\\theta q_\\pi(s,a)"),
        "accepted display-math block must be applied into the live document"
    );
    assert!(
        mid_doc.contains("当前状态"),
        "undecided sibling table block must remain unchanged in the live document"
    );
}

#[test]
fn issue_585_unified_review_bar_change_list_focus_only_auto_advance_reading_and_human_takeover() {
    use crate::layout_audit::audit_runtime;
    use crate::state::{MAIN_WINDOW_KEY, WindowHost as _};
    use crate::test_support::TestWorkbench;
    use pica_editor::ProjectionPolicy;

    let doc_a = "# Guide\n\n第一段用于验证轻度修改的文中修订效果，保持原始语序与排版。\n\n第二段完全不同的旧文案将被整段重写为全新的架构说明内容。\n";
    let doc_b = "# Notes\n\n另一份文档里的待审段落内容。\n";

    let mut rt = TestWorkbench::new()
        .with_files(&[("a.md", doc_a), ("b.md", doc_b)])
        .open_markdown("a.md")
        .live()
        .boot((1280.0, 820.0), false);

    // 1. Light prose edit (< 40%) + heavy rewrite (>= 40%) on a.md, plus 1 edit on b.md.
    rt.apply_mcp_inline_edits(
        "claude",
        &[
            ("a.md", "文中修订效果", "智能文中修订效果"),
            (
                "a.md",
                "第二段完全不同的旧文案将被整段重写为全新的架构说明内容。",
                "彻底重写后的架构总结：单行审阅条、零卡片边框与跨文件自动推进全部就位。",
            ),
            ("b.md", "待审段落内容", "已润色段落内容"),
        ],
    );
    rt.settle();

    // Focus-only controls (#585 §4): 2 hunks on a.md, ONLY the active hunk shows action buttons!
    assert_eq!(rt.state.app.inline_review.total_count(), 3);
    let action_rows = rt.keys_with_prefix("agent-hunk-actions-");
    assert_eq!(
        action_rows.len(),
        1,
        "only the active focused hunk should show action controls, got {action_rows:?}"
    );
    audit_runtime(&rt).assert_clean("issue-585-editorial-light-and-heavy");

    // 2. Open Change List dropdown (`agent-review-changes-trigger`) -> lists both files cleanly!
    rt.click_settle("agent-review-changes-trigger");
    assert!(rt.has_key("agent-review-changes-popover"));
    assert!(rt.has_key("agent-review-change-file-0"));
    assert!(rt.has_key("agent-review-change-file-1"));
    audit_runtime(&rt).assert_clean("issue-585-change-list-popover");

    // Jump to b.md directly from the Change List dropdown.
    rt.click_settle("agent-review-change-file-1");
    assert!(!rt.has_key("agent-review-changes-popover"));
    let active_path = rt
        .state
        .active_doc_id(MAIN_WINDOW_KEY)
        .and_then(|id| rt.state.workspace.document_path(id))
        .map(|p| p.as_str().to_owned());
    assert_eq!(active_path.as_deref(), Some("b.md"));

    // 3. Reading-mode decision (#585 §5.3): switch b.md to Reading projection, then click Discard ->
    //    MUST revert b.md AND auto-advance back to a.md!
    rt.update(|s, _| {
        s.route(MAIN_WINDOW_KEY, |w| {
            w.set_projection(ProjectionPolicy::Reading);
        });
    });
    rt.settle();
    let revert_b = rt
        .keys_with_prefix("agent-hunk-revert-")
        .into_iter()
        .next()
        .expect("discard button must stay enabled in Reading projection");
    rt.click_settle(&revert_b);
    assert_eq!(
        rt.state.app.inline_review.total_count(),
        2,
        "Discard in Reading mode must NOT be silently ignored"
    );
    let b_id = rt
        .state
        .workspace
        .find_open(&rt.state.workspace.resolve("b.md").unwrap())
        .unwrap();
    assert!(
        rt.state
            .workspace
            .document(b_id)
            .unwrap()
            .text()
            .to_string()
            .contains("待审段落内容"),
        "discarded hunk in Reading mode must restore original text"
    );
    // Auto-advance switched back to a.md automatically!
    let jumped_back = rt
        .state
        .active_doc_id(MAIN_WINDOW_KEY)
        .and_then(|id| rt.state.workspace.document_path(id))
        .map(|p| p.as_str().to_owned());
    assert_eq!(jumped_back.as_deref(), Some("a.md"));

    // 4. Heavy rewrite Compare toggle (`agent-hunk-compare-toggle-*`) and Clean Preview mode.
    rt.click_settle("agent-inline-next");
    let cmp_key = rt
        .keys_with_prefix("agent-hunk-compare-toggle-")
        .into_iter()
        .next()
        .expect("Compare original toggle on focused hunk");
    rt.click_settle(&cmp_key);
    audit_runtime(&rt).assert_clean("issue-585-compare-original-expanded");
    rt.click_settle("agent-inline-mode-clean");
    assert!(
        rt.keys_with_prefix("agent-hunk-actions-").is_empty(),
        "Clean Preview must hide all review controls on blocks"
    );
    audit_runtime(&rt).assert_clean("issue-585-clean-preview");
    rt.click_settle("agent-inline-mode-inline");

    // 5. Human-edit takeover (#585 §5.3): typing directly inside hunk #1's block converges ONLY hunk #1,
    //    leaving hunk #2 in the second paragraph pending!
    let a_id = rt.state.active_doc_id(MAIN_WINDOW_KEY).unwrap();
    rt.update(|s, _| {
        let (h1_start, rev) = {
            let doc = s.workspace.document(a_id).unwrap();
            let snaps = s.app.inline_review.snapshots_for_doc(a_id, doc);
            assert_eq!(snaps.len(), 2);
            (snaps[0].range.start, doc.revision())
        };
        s.route(MAIN_WINDOW_KEY, |w| {
            w.select_buffer_range(h1_start..h1_start, false);
        });
        let pid = s
            .windows
            .get(MAIN_WINDOW_KEY)
            .and_then(|w| w.active_pane_id(a_id));
        let edit_tx = Transaction::new(vec![TextEdit::insert(h1_start, "人工微调")])
            .with_origin(TransactionOrigin::User)
            .with_undo_policy(UndoPolicy::Boundary);
        let doc_mut = s.workspace.document_mut(a_id).unwrap();
        doc_mut
            .commit(pid, &edit_tx, Some(rev), Timestamp::from_millis(99))
            .unwrap();
        s.app
            .inline_review
            .note_user_edit_in_pane(a_id, s.workspace.document_mut(a_id), pid);
    });
    rt.settle();
    assert_eq!(
        rt.state.app.inline_review.total_count(),
        1,
        "editing inside hunk #1 must converge ONLY hunk #1 and keep hunk #2 pending"
    );

    // 6. Keyboard flow (#585 §5.2): Alt+Enter accepts the remaining hunk and dismisses the review bar!
    rt.update(|s, tx| {
        assert!(
            crate::workbench_host::inline_review_decide_active_and_advance(
                s,
                MAIN_WINDOW_KEY,
                true,
                tx,
            )
        );
    });
    rt.settle();
    assert_eq!(rt.state.app.inline_review.total_count(), 0);
    assert!(!rt.has_key("agent-inline-review-bar"));
}

#[test]
fn issue_585_auto_apply_concurrent_distinct_agents_auto_3way_merge() {
    let dir = tempfile::tempdir().unwrap();
    let initial = "# Plan\n\n## Alpha\n\nOld alpha.\n\n## Beta\n\nOld beta.\n";
    std::fs::write(dir.path().join("plan.md"), initial).unwrap();
    let ws = WorkspaceSession::open_unwatched(dir.path(), WorkspaceConfig::default()).unwrap();
    let mut server = McpServer::new(
        ws,
        ServerConfig {
            mode: WriteMode::AutoApply,
            ..ServerConfig::default()
        },
    );

    let r0 = server
        .execute_command("Claude", "doc_read", json!({ "path": "plan.md" }), None)
        .unwrap()["revision"]
        .as_u64()
        .unwrap();

    // Agent A updates Alpha at r0 (persisted directly in AutoApply).
    let res_a = server
        .execute_command(
            "Claude",
            "doc_edit_section",
            json!({
                "path": "plan.md",
                "expected_revision": r0,
                "section_slug": "alpha",
                "mode": "replace",
                "markdown": "## Alpha\n\nNew alpha by Claude.",
            }),
            None,
        )
        .unwrap();
    assert_eq!(res_a["saved"], true);

    // Distinct Agent B concurrently updates Beta using the same base revision r0 ->
    // seamlessly 3-way CoW auto-merges and saves cleanly without RevisionConflict!
    let res_b = server
        .execute_command(
            "Codex",
            "doc_edit_section",
            json!({
                "path": "plan.md",
                "expected_revision": r0,
                "section_slug": "beta",
                "mode": "replace",
                "markdown": "## Beta\n\nNew beta by Codex.",
            }),
            None,
        )
        .unwrap();
    assert_eq!(res_b["status"], "cow_auto_merged");
    assert_eq!(res_b["clean"], true);
    assert_eq!(res_b["saved"], true);

    let on_disk = std::fs::read_to_string(dir.path().join("plan.md")).unwrap();
    assert!(on_disk.contains("New alpha by Claude."));
    assert!(on_disk.contains("New beta by Codex."));
}
