//! Integration tests for `pica_workbench::review_engine` (Issue #505).

use std::fs;

use pica_mcp::{AgentTouch, ConcurrentAgentWarning};
use pica_workbench::tasks::TaskActor;
use pica_workbench::{
    AgentAttribution, AgentSourceKind, ArtifactDiffLineKind, ArtifactHistoryService,
    ArtifactServiceError, CollisionScope, detect_workspace_collisions,
    summarize_collision_warnings,
};
use pica_workspace::{ArtifactRecordInput, ArtifactStore, WorkspacePath};

#[test]
fn agent_attribution_normalizes_known_and_custom_clients_and_formats_collisions() {
    let known = [
        ("claude-code", "claude-code", "Claude Code"),
        ("CLAUDECODE", "claude-code", "Claude Code"),
        ("codex", "codex", "Codex"),
        ("CODEX_SANDBOX", "codex", "Codex"),
        ("cursor", "cursor", "Cursor"),
        ("CURSOR_TRACE_ID", "cursor", "Cursor"),
        ("gemini-cli", "gemini-cli", "Gemini CLI"),
        ("GEMINI_CLI", "gemini-cli", "Gemini CLI"),
        ("opencode", "opencode", "OpenCode"),
        ("OPENCODE", "opencode", "OpenCode"),
        ("aider", "aider", "Aider"),
        ("AIDER_MODEL", "aider", "Aider"),
    ];
    for (raw, expected_id, expected_label) in known {
        let attr = AgentAttribution::from_client(raw);
        assert_eq!(
            (attr.id.as_str(), attr.display_name.as_str()),
            (expected_id, expected_label)
        );
        assert_eq!(attr.source_kind, AgentSourceKind::ExplicitClient);
        let actor: TaskActor = attr.clone().into();
        assert_eq!(actor, TaskActor::Agent(Some(expected_label.to_owned())));
        assert_eq!(attr.to_task_actor(), actor);
    }

    let custom = AgentAttribution::from_mcp_client_info("  My\tCustom\nBot  ");
    assert_eq!(
        (custom.id.as_str(), custom.display_name.as_str()),
        ("my-custom-bot", "My Custom Bot")
    );
    assert_eq!(custom.source_kind, AgentSourceKind::McpClientInfo);
    assert_eq!(
        custom.to_task_actor(),
        TaskActor::Agent(Some("My Custom Bot".to_owned()))
    );

    let from_env = AgentAttribution::resolve_with_env(None, None, |k| {
        (k == "CLAUDECODE").then(|| "1".to_owned())
    })
    .expect("env");
    assert_eq!(
        (from_env.display_name.as_str(), from_env.source_kind),
        ("Claude Code", AgentSourceKind::Environment)
    );

    let from_mcp = AgentAttribution::resolve_with_env(None, Some("cursor-ide"), |k| {
        (k == "CLAUDECODE").then(|| "1".to_owned())
    })
    .expect("mcp");
    assert_eq!(
        (from_mcp.display_name.as_str(), from_mcp.source_kind),
        ("Cursor", AgentSourceKind::McpClientInfo)
    );

    let from_explicit =
        AgentAttribution::resolve_with_env(Some("codex"), Some("cursor-ide"), |_| None)
            .expect("explicit");
    assert_eq!(
        (
            from_explicit.display_name.as_str(),
            from_explicit.source_kind
        ),
        ("Codex", AgentSourceKind::ExplicitClient)
    );

    let warnings = vec![
        ConcurrentAgentWarning {
            agent: "codex".to_owned(),
            doc_path: "guide.md".to_owned(),
            target: Some("#2~k7f2".to_owned()),
            overlap: "block",
            last_touched_ms: 4_000,
            command: "doc_apply_edits".to_owned(),
            is_write: true,
        },
        ConcurrentAgentWarning {
            agent: "cursor".to_owned(),
            doc_path: "guide.md".to_owned(),
            target: Some("setup".to_owned()),
            overlap: "section",
            last_touched_ms: 3_000,
            command: "doc_edit_section".to_owned(),
            is_write: false,
        },
    ];
    let banners = summarize_collision_warnings(&warnings);
    assert_eq!(banners.len(), 1);
    assert_eq!(banners[0].scope, CollisionScope::Block);
    assert_eq!(banners[0].peer_agents, vec!["Codex", "Cursor"]);
    assert!(banners[0].has_peer_write);
    assert!(
        banners[0].banner_en.contains("Codex and Cursor")
            && banners[0].banner_en.contains("#2~k7f2")
    );
    assert!(
        banners[0].banner_zh.contains("Codex、Cursor") && banners[0].banner_zh.contains("#2~k7f2")
    );

    let touches = vec![AgentTouch {
        doc_path: "guide.md".to_owned(),
        target: Some("setup".to_owned()),
        agent_name: "CLAUDECODE".to_owned(),
        timestamp_ms: 10_000,
        command: "doc_edit_section".to_owned(),
        is_write: true,
    }];
    let live =
        detect_workspace_collisions("codex", "guide.md", Some("setup"), &touches, 12_000, 60_000)
            .expect("collision");
    assert_eq!(live.scope, CollisionScope::Section);
    assert_eq!(live.peer_agents, vec!["Claude Code"]);
    assert!(live.banner_en.contains("section 'setup'") && live.banner_zh.contains("章节「setup」"));
}

fn publish_rev(
    store: &ArtifactStore,
    id: &str,
    path: &WorkspacePath,
    title: &str,
    content: &str,
) -> Result<(), pica_workspace::WorkspaceError> {
    store.record_publish(&ArtifactRecordInput {
        id,
        path,
        template: "daily-brief",
        title,
        content,
    })?;
    Ok(())
}

#[test]
fn artifact_history_service_interoperates_with_real_425_store_diffs_and_safe_restore() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = fs::canonicalize(dir.path()).expect("canonical root");
    let store = ArtifactStore::new(&root);
    let rel_str = "00-日报/2026-12-11-brief.md";
    let target_path = store.resolve_path(rel_str).expect("resolve path");
    fs::create_dir_all(root.join("00-日报")).expect("create dir");

    let id = "daily-2026-12-11";
    let v1_md = "---\ntitle: 每日简报\ndate: 2026-12-11\n---\n\n# 每日简报\n\n- 完成 A\n";
    let v2_md = "---\ntitle: 每日简报\ndate: 2026-12-11\n---\n\n# 每日简报\n\n- 完成 A\n- 新增 B\n";
    let v3_md = "---\ntitle: 每日简报（终版）\ndate: 2026-12-11\n---\n\n# 每日简报\n\n- 完成 A\n- 修改 B -> B2\n- 新增 C\n";

    publish_rev(&store, id, &target_path, "每日简报", v1_md).expect("v1");
    publish_rev(&store, id, &target_path, "每日简报", v2_md).expect("v2");
    publish_rev(&store, id, &target_path, "每日简报（终版）", v3_md).expect("v3");
    fs::write(root.join(rel_str), v3_md).expect("write live v3");

    let service = ArtifactHistoryService::new(&root);

    let summaries = service.list_artifacts().expect("list");
    assert_eq!(summaries.len(), 1);
    assert_eq!(
        (
            summaries[0].id.as_str(),
            summaries[0].latest_version,
            summaries[0].revision_count
        ),
        (id, 3, 3)
    );
    assert!(summaries[0].live_file_exists && !summaries[0].live_differs_from_latest);

    let history = service.inspect_history(id).expect("history");
    let versions: Vec<u32> = history
        .revisions_newest_first
        .iter()
        .map(|r| r.version)
        .collect();
    assert_eq!(versions, vec![3, 2, 1]);

    // Multi-revision diff (v1 -> v3) + parsed line rows.
    let diff_1_3 = service.diff_revisions(id, 1, 3).expect("diff v1->v3");
    assert_eq!(
        (diff_1_3.diff.from_version, diff_1_3.diff.to_version),
        (1, 3)
    );
    assert!(diff_1_3.diff.changed && diff_1_3.hunk_count >= 1);
    assert_eq!(
        (diff_1_3.diff.added_lines, diff_1_3.diff.removed_lines),
        (3, 1)
    );
    assert!(
        diff_1_3
            .lines
            .iter()
            .any(|l| l.kind == ArtifactDiffLineKind::Added && l.text == "- 新增 C")
    );

    let latest_diff = service.diff_latest(id).expect("diff_latest").expect("prev");
    assert_eq!(
        (latest_diff.diff.from_version, latest_diff.diff.to_version),
        (2, 3)
    );

    let live_diff = service
        .diff_against_live(id, 3, Some(&format!("{v3_md}- 临时备注\n")))
        .expect("live diff");
    assert!(live_diff.diff.changed && live_diff.diff.added_lines == 1);

    // Safe restore round-trip to v1 writes disk atomically and records monotonic v4.
    let restored = service.restore_revision_to_disk(id, 1).expect("restore v1");
    assert_eq!(
        (
            restored.plan.target_version,
            restored.plan.next_version,
            restored.updated_record.version
        ),
        (1, 4, 4)
    );
    assert_eq!(restored.updated_record.revisions.len(), 4);
    assert_eq!(fs::read_to_string(root.join(rel_str)).expect("read"), v1_md);

    let cli_diff = store.diff_latest(id).expect("cli diff").expect("v3->v4");
    assert_eq!(
        (cli_diff.from_version, cli_diff.to_version, cli_diff.changed),
        (3, 4, true)
    );
    assert_eq!(
        service.read_revision(id, 4).expect("read v4").content,
        v1_md
    );

    // Integrity & sandbox guards.
    let v2_snap = root
        .join(".pica-cache/artifacts")
        .join(&restored.updated_record.revisions[1].snapshot_rel);
    fs::write(&v2_snap, "# tampered\n").expect("tamper v2");
    assert!(matches!(
        service.prepare_restore(id, 2, None),
        Err(ArtifactServiceError::IntegrityMismatch { version: 2, .. })
    ));

    let ledger_path = root.join(".pica-cache/artifacts/ledger.json");
    let raw_ledger = fs::read_to_string(&ledger_path).expect("read ledger");
    fs::write(&ledger_path, raw_ledger.replace("revisions/", "../../")).expect("bad snap");
    assert!(matches!(
        service.read_revision(id, 1),
        Err(ArtifactServiceError::InvalidSnapshotPath { .. })
    ));

    fs::write(
        &ledger_path,
        raw_ledger.replace(rel_str, ".pica-cache/pwned.md"),
    )
    .expect("bad path");
    assert!(matches!(
        service.prepare_restore(id, 1, None),
        Err(ArtifactServiceError::UnsafeTargetPath { .. })
    ));
}
