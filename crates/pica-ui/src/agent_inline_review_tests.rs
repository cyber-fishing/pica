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

    // Unified top review bar shows CoW merge/discard controls right inside the editor.
    assert!(rt.has_key("agent-inline-review-bar"));
    assert!(rt.has_key("agent-cow-merge-all"));
    assert!(rt.has_key("agent-cow-discard-all"));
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
