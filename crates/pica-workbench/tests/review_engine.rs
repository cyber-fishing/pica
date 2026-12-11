//! Integration tests for `pica_workbench::review_engine` (Issue #505).

use std::fs;

use pica_mcp::{AgentTouch, ConcurrentAgentWarning};
use pica_workbench::tasks::TaskActor;
use pica_workbench::{
    AgentAttribution, AgentSourceKind, ArtifactDiffLineKind, ArtifactHistoryService,
    ArtifactServiceError, CollisionScope, EffectiveVerdict, ReviewQueueItem, ReviewVerdict,
    RiskLevel, RiskReason, VerdictInvalidation, VerdictPin, VerdictStore, ViewportReadStore,
    ViewportReadTracker, classify_path, classify_paths, content_fingerprint,
    detect_workspace_collisions, sort_review_queue, summarize_collision_warnings,
};
use pica_workspace::{ArtifactRecordInput, ArtifactStore, WorkspacePath};

#[test]
fn risk_classifier_covers_instructions_configs_scripts_prompts_and_notes() {
    use RiskLevel::{High, Medium, Normal};
    use RiskReason::{
        AgentInstructions, AutomationScript, PromptTemplate, StandardDocument, WorkspaceConfig,
    };

    let cases = [
        ("CLAUDE.md", High, AgentInstructions),
        ("AGENTS.md", High, AgentInstructions),
        ("GEMINI.md", High, AgentInstructions),
        (".cursorrules", High, AgentInstructions),
        ("docs/nested/CLAUDE.md", High, AgentInstructions),
        (".github/copilot-instructions.md", High, AgentInstructions),
        ("settings.toml", High, WorkspaceConfig),
        (".pica-syntax.toml", High, WorkspaceConfig),
        (".pica-sync.toml", High, WorkspaceConfig),
        (".picaignore", High, WorkspaceConfig),
        (".pica-packs/nordic/pica-pack.toml", High, WorkspaceConfig),
        ("plugin.toml", High, WorkspaceConfig),
        ("action.toml", High, WorkspaceConfig),
        ("Cargo.toml", High, WorkspaceConfig),
        ("scripts/check.sh", High, AutomationScript),
        ("scripts\\deploy.ps1", High, AutomationScript),
        (".github/workflows/ci.yml", High, AutomationScript),
        ("tools/sync.py", High, AutomationScript),
        ("prompts/daily-brief.md", Medium, PromptTemplate),
        ("templates/system-prompt.md", Medium, PromptTemplate),
        ("notes/meeting.md", Normal, StandardDocument),
        ("00-日报/2026-12-11.md", Normal, StandardDocument),
    ];

    for (path, level, reason) in cases {
        let assessed = classify_path(path);
        assert_eq!(
            (assessed.level, assessed.reason),
            (level, reason),
            "path={path:?}"
        );
    }

    let multi = classify_paths(&["notes/intro.md", "prompts/review.md", "CLAUDE.md"]);
    assert_eq!((multi.level, multi.reason), (High, AgentInstructions));
}

#[test]
fn review_queue_sorts_high_first_then_medium_then_normal_with_pending_priority() {
    let mut queue = vec![
        ReviewQueueItem::from_path("n2", "notes/zebra.md", true, 100),
        ReviewQueueItem::from_path("m1", "prompts/daily-brief.md", true, 120),
        ReviewQueueItem::from_path("h-done", "CLAUDE.md", false, 500),
        ReviewQueueItem::from_path("n1", "notes/alpha.md", true, 50),
        ReviewQueueItem::from_path("h-ci", ".github/workflows/ci.yml", true, 80),
        ReviewQueueItem::from_path("h-syntax", ".pica-syntax.toml", true, 90),
        ReviewQueueItem::from_path("h-agents", "AGENTS.md", true, 70),
        ReviewQueueItem::from_path("h-script", "scripts/check.sh", true, 60),
        ReviewQueueItem::from_path("n-done", "notes/aardvark.md", false, 999),
        ReviewQueueItem::from_path("m-done", "prompts/a-done.md", false, 999),
    ];

    sort_review_queue(&mut queue);

    let ordered: Vec<(&str, RiskLevel, bool)> = queue
        .iter()
        .map(|item| (item.doc_path.as_str(), item.risk.level, item.is_pending))
        .collect();

    assert_eq!(
        ordered,
        vec![
            (".github/workflows/ci.yml", RiskLevel::High, true),
            (".pica-syntax.toml", RiskLevel::High, true),
            ("AGENTS.md", RiskLevel::High, true),
            ("scripts/check.sh", RiskLevel::High, true),
            ("CLAUDE.md", RiskLevel::High, false),
            ("prompts/daily-brief.md", RiskLevel::Medium, true),
            ("prompts/a-done.md", RiskLevel::Medium, false),
            ("notes/alpha.md", RiskLevel::Normal, true),
            ("notes/zebra.md", RiskLevel::Normal, true),
            ("notes/aardvark.md", RiskLevel::Normal, false),
        ]
    );
}

#[test]
fn revision_pinned_verdicts_invalidate_on_single_byte_edit_and_roundtrip_json() {
    let mut store = VerdictStore::new();
    let doc = "notes/architecture.md";
    let v1_text = "# Architecture\n\nInitial design draft.\n";
    let v1_fp = content_fingerprint(v1_text);

    assert_eq!(
        store.effective_verdict(doc, &v1_fp, Some(1)),
        EffectiveVerdict::Pending
    );

    let pin_v1 = VerdictPin::for_content(doc, v1_text, Some(1), Some("#2~k7f2".to_owned()));
    store.record_verdict_with_meta(
        pin_v1.clone(),
        ReviewVerdict::Approved,
        1_733_950_000_000,
        Some("Human".to_owned()),
        Some("LGTM".to_owned()),
    );
    assert_eq!(
        store.effective_verdict(doc, &v1_fp, Some(1)),
        EffectiveVerdict::Active {
            verdict: ReviewVerdict::Approved,
            pin: pin_v1.clone(),
        }
    );

    // 1-byte content edit invalidates Approved back to Pending.
    let v2_fp = content_fingerprint("# Architecture\n\nInitial design draft!\n");
    let invalidated = store.effective_verdict(doc, &v2_fp, Some(2));
    assert!(invalidated.is_invalidated());
    assert!(invalidated.is_pending());
    assert_eq!(invalidated.as_verdict(), ReviewVerdict::Pending);
    assert_eq!(
        invalidated,
        EffectiveVerdict::Invalidated {
            previous: ReviewVerdict::Approved,
            reason: VerdictInvalidation::ContentChanged,
            previous_pin: pin_v1.clone(),
        }
    );

    // Revision divergence and hunk divergence also invalidate deterministically.
    assert_eq!(
        store.effective_verdict(doc, &v1_fp, Some(2)),
        EffectiveVerdict::Invalidated {
            previous: ReviewVerdict::Approved,
            reason: VerdictInvalidation::RevisionChanged,
            previous_pin: pin_v1.clone(),
        }
    );
    assert_eq!(
        store.effective_verdict_with_hunk(doc, &v1_fp, Some(1), Some("#2~z9x8")),
        EffectiveVerdict::Invalidated {
            previous: ReviewVerdict::Approved,
            reason: VerdictInvalidation::HunkChanged,
            previous_pin: pin_v1,
        }
    );

    // Dismissed verdict also invalidates on UTF-8/CJK edit; tests >2^53 u64 revision fidelity.
    let cjk_doc = "00-日报/简报.md";
    let cjk_v1 = "今日完成审查。\n";
    let cjk_v2 = "今日完成审查！\n";
    let big_rev = u64::MAX - 5;
    let dismiss_pin = VerdictPin::for_content(cjk_doc, cjk_v1, Some(big_rev), None);
    store.record_verdict(dismiss_pin.clone(), ReviewVerdict::Dismissed);
    assert_eq!(
        store.effective_verdict(cjk_doc, &content_fingerprint(cjk_v1), Some(big_rev)),
        EffectiveVerdict::Active {
            verdict: ReviewVerdict::Dismissed,
            pin: dismiss_pin.clone(),
        }
    );
    assert_eq!(
        store.effective_verdict(cjk_doc, &content_fingerprint(cjk_v2), Some(big_rev + 1)),
        EffectiveVerdict::Invalidated {
            previous: ReviewVerdict::Dismissed,
            reason: VerdictInvalidation::ContentChanged,
            previous_pin: dismiss_pin,
        }
    );

    // Deterministic persistence round-trip & stale pruning.
    let dir = tempfile::tempdir().expect("tempdir");
    let store_path = dir.path().join("verdicts.json");
    store.save(&store_path).expect("save verdicts");
    let mut reloaded = VerdictStore::load(&store_path).expect("load verdicts");
    assert_eq!(reloaded, store);
    assert_eq!(reloaded.to_json_string(), store.to_json_string());

    let pruned = reloaded.prune_stale(|path| match path {
        p if p == doc => Some((v2_fp.clone(), Some(2))),
        p if p == cjk_doc => Some((content_fingerprint(cjk_v1), Some(big_rev))),
        _ => None,
    });
    assert_eq!(pruned, vec![doc.to_owned()]);
    assert_eq!(reloaded.len(), 1);
    assert!(reloaded.get(cjk_doc).is_some());
}

#[test]
fn viewport_read_tracker_tracks_partial_full_and_resets_on_revision_change() {
    let fp1 = content_fingerprint("block0\nblock1\nblock2\nblock3\nblock4\n");
    let mut tracker = ViewportReadTracker::new("docs/spec.md", &fp1, 5).with_revision(Some(1));

    let p0 = tracker.progress();
    assert_eq!(
        (p0.read_units, p0.total_units, p0.fully_read),
        (0, 5, false)
    );
    assert_eq!(p0.unread_indices, vec![0, 1, 2, 3, 4]);

    // Partial scroll & idempotency.
    assert_eq!(tracker.mark_visible_range(0..2), 2);
    assert_eq!(tracker.mark_visible_range(0..2), 0);
    let p1 = tracker.progress();
    assert_eq!(p1.read_units, 2);
    assert!((p1.ratio - 0.4).abs() < 1e-6);
    assert!(!p1.fully_read);
    assert_eq!(p1.unread_indices, vec![2, 3, 4]);

    // Full scroll (clamped cleanly to total_units).
    assert_eq!(tracker.mark_visible_range(2..10), 3);
    let p2 = tracker.progress();
    assert_eq!((p2.read_units, p2.fully_read), (5, true));
    assert_eq!(p2.ratio, 1.0);
    assert!(p2.unread_indices.is_empty());

    // Unchanged fingerprint preserves progress; edit resets to 0%.
    assert!(!tracker.sync_document(&fp1, Some(1), 5));
    assert!(tracker.progress().fully_read);
    let fp2 = content_fingerprint("block0\nblock1 edited\nblock2\nblock3\nblock4\n");
    assert!(tracker.sync_document(&fp2, Some(2), 5));
    let reset = tracker.progress();
    assert_eq!(
        (reset.read_units, reset.ratio, reset.fully_read),
        (0, 0.0, false)
    );
    assert_eq!(reset.unread_indices, vec![0, 1, 2, 3, 4]);

    // Line-range mode (including zero-width deletion marker) & revision reset.
    let mut lines =
        ViewportReadTracker::from_line_ranges("docs/spec.md", &fp2, vec![10..15, 40..40, 80..95])
            .with_revision(Some(2));
    assert_eq!(lines.mark_line_range_read(0..25), 1);
    assert_eq!(lines.progress().unread_indices, vec![1, 2]);
    assert_eq!(lines.mark_line_range_read(35..50), 1);
    assert_eq!(lines.mark_line_range_read(75..100), 1);
    assert!(lines.progress().fully_read);
    assert!(!lines.sync_line_ranges(&fp2, Some(2), vec![10..15, 40..40, 80..95]));
    assert!(lines.progress().fully_read);
    assert!(lines.sync_line_ranges(&fp2, Some(3), vec![10..15, 40..40, 80..95]));
    assert_eq!(lines.progress().read_units, 0);

    // Multi-document store isolates resets to changed documents.
    let mut multi = ViewportReadStore::new();
    multi
        .tracker_for("a.md", "fp-a1", Some(1), 2)
        .mark_visible_range(0..2);
    multi
        .tracker_for("b.md", "fp-b1", Some(1), 2)
        .mark_visible_range(0..1);
    let agg = multi.aggregate_progress();
    assert_eq!(
        (agg.read_units, agg.total_units, agg.fully_read),
        (3, 4, false)
    );
    assert!((agg.ratio - 0.75).abs() < 1e-6);
    multi.tracker_for("b.md", "fp-b2", Some(2), 2);
    assert_eq!(multi.aggregate_progress().read_units, 2);
}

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
