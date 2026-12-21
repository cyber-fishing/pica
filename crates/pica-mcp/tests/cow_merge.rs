//! End-to-end tests for Copy-on-Write multi-agent branches, 3-way & N-branch
//! Markdown merge, sub-line token merge, conflict resolution, and automatic
//! concurrent merge in `InlineReview` mode.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use pica_mcp::{
    AgentBranchInput, McpServer, MergeChoice, ServerConfig, WriteMode, apply_conflict_resolution,
    command_catalog_json, multi_branch_merge, three_way_merge,
};
use pica_workspace::{WorkspaceConfig, WorkspaceSession};
use serde_json::json;

fn server(mode: WriteMode, files: &[(&str, &str)]) -> (tempfile::TempDir, McpServer) {
    let dir = tempfile::tempdir().expect("tempdir");
    for (path, content) in files {
        let full = dir.path().join(path);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).expect("mkdir");
        }
        std::fs::write(full, content).expect("write fixture");
    }
    let root = dir.path().canonicalize().expect("canonicalize");
    let ws = WorkspaceSession::open(&root, WorkspaceConfig::default()).expect("open workspace");
    let cfg = ServerConfig {
        mode,
        ..ServerConfig::default()
    };
    let mut srv = McpServer::new(ws, cfg);
    srv.enable_live();
    (dir, srv)
}

#[test]
fn three_way_merge_combines_disjoint_lines_and_same_line_tokens() {
    let base = "# Doc\n\nAlpha line.\n\nBeta line.\n\nGamma line.\n";
    let ours = "# Doc\n\nAlpha updated by human.\n\nBeta line.\n\nGamma line.\n";
    let theirs = "# Doc\n\nAlpha line.\n\nBeta line.\n\nGamma updated by Agent.\n";
    let out = three_way_merge(base, ours, theirs, 1, "Claude Code");
    assert!(out.clean);
    assert!(out.conflicts.is_empty());
    assert_eq!(
        out.merged_text,
        "# Doc\n\nAlpha updated by human.\n\nBeta line.\n\nGamma updated by Agent.\n"
    );

    // Sub-line word/CJK token merge on the same paragraph line.
    let line_base = "中文标题 — hello world end\n";
    let line_ours = "中文新标题 — hello world end\n";
    let line_theirs = "中文标题 — hello pica end\n";
    let sub = three_way_merge(line_base, line_ours, line_theirs, 2, "Codex");
    assert!(sub.clean);
    assert_eq!(sub.merged_text, "中文新标题 — hello pica end\n");
}

#[test]
fn multi_branch_merge_detects_overlap_and_resolves_cleanly() {
    let base = "# Title\n\nShared paragraph.\n\nFooter.\n";
    let res = multi_branch_merge(
        base,
        base,
        &[
            AgentBranchInput {
                branch_id: 1,
                client: "Claude Code",
                text: "# Title\n\nClaude version.\n\nFooter.\n",
            },
            AgentBranchInput {
                branch_id: 2,
                client: "Codex",
                text: "# Title\n\nCodex version.\n\nFooter.\n",
            },
        ],
    );
    assert!(!res.clean);
    assert_eq!(res.conflicts.len(), 1);
    assert_eq!(res.merged_text, base, "conflicts never inject raw markers");
    let c = &res.conflicts[0];
    assert_eq!(c.variants.len(), 2);

    let take_claude = apply_conflict_resolution(
        &res.merged_text,
        c,
        MergeChoice::TakeVariant { branch_id: 1 },
    )
    .unwrap();
    assert_eq!(take_claude, "# Title\n\nClaude version.\n\nFooter.\n");

    let take_codex = apply_conflict_resolution(
        &res.merged_text,
        c,
        MergeChoice::TakeVariant { branch_id: 2 },
    )
    .unwrap();
    assert_eq!(take_codex, "# Title\n\nCodex version.\n\nFooter.\n");

    let keep_both = apply_conflict_resolution(&res.merged_text, c, MergeChoice::KeepBoth).unwrap();
    assert!(keep_both.contains("Shared paragraph."));
    assert!(keep_both.contains("Claude version."));
    assert!(keep_both.contains("Codex version."));
}

#[test]
fn explicit_cow_branches_isolate_two_agents_and_merge_without_touching_disk() {
    let initial = "# Spec\n\n## Intro\n\nOld intro.\n\n## Details\n\nOld details.\n";
    let (dir, mut srv) = server(WriteMode::InlineReview, &[("spec.md", initial)]);

    let read = srv
        .execute_command("claude", "doc_read", json!({"path": "spec.md"}), None)
        .unwrap();
    let base_rev = read["revision"].as_u64().unwrap();

    // Agent A opens a CoW branch and edits Intro.
    let b1 = srv
        .execute_command("Claude Code", "cow_begin", json!({"label": "intro"}), None)
        .unwrap();
    assert_eq!(b1["branch_id"], 1);
    let s1 = srv
        .execute_command(
            "Claude Code",
            "doc_edit_section",
            json!({
                "path": "spec.md",
                "expected_revision": base_rev,
                "section_slug": "intro",
                "mode": "replace",
                "markdown": "## Intro\n\nClaude intro."
            }),
            None,
        )
        .unwrap();
    assert_eq!(s1["status"], "cow_staged");
    assert_eq!(s1["applied"], false);
    assert_eq!(s1["saved"], false);

    // Agent B concurrently stages Details via `cow: true` against the SAME base_rev!
    let s2 = srv
        .execute_command(
            "Codex",
            "doc_edit_section",
            json!({
                "path": "spec.md",
                "expected_revision": base_rev,
                "section_slug": "details",
                "mode": "replace",
                "markdown": "## Details\n\nCodex details.",
                "cow": true
            }),
            None,
        )
        .unwrap();
    assert_eq!(s2["status"], "cow_staged");
    assert_eq!(s2["branch_id"], 2);

    // Canonical disk and live buffer are 100% untouched before merge.
    assert_eq!(
        std::fs::read_to_string(dir.path().join("spec.md")).unwrap(),
        initial
    );
    let live_before = srv
        .execute_command("human", "doc_read", json!({"path": "spec.md"}), None)
        .unwrap();
    assert_eq!(live_before["text"], initial);

    // cow_read sees each agent's own private replica.
    let cow_a = srv
        .execute_command("Claude Code", "cow_read", json!({"path": "spec.md"}), None)
        .unwrap();
    assert_eq!(cow_a["source"], "cow_branch");
    assert!(cow_a["text"].as_str().unwrap().contains("Claude intro."));
    assert!(!cow_a["text"].as_str().unwrap().contains("Codex details."));

    // Merge both branches via 3-way/N-branch merge.
    let merged = srv
        .execute_command("Claude Code", "cow_merge", json!({}), None)
        .unwrap();
    assert_eq!(merged["status"], "merged");
    assert_eq!(merged["inline_review"], true);
    assert_eq!(merged["saved"], false);
    assert_eq!(srv.cow_branch_count(), 0);

    let live_after = srv
        .execute_command("human", "doc_read", json!({"path": "spec.md"}), None)
        .unwrap();
    let content = live_after["text"].as_str().unwrap();
    assert!(content.contains("Claude intro."));
    assert!(content.contains("Codex details."));
    // Disk is still untouched until human Keeps in InlineReview!
    assert_eq!(
        std::fs::read_to_string(dir.path().join("spec.md")).unwrap(),
        initial
    );
    // Distinct per-agent changes were emitted for the unified inline review layer.
    let changes = srv.take_agent_changes();
    assert!(changes.len() >= 2);
}

#[test]
fn inline_review_auto_merges_concurrent_agents_using_common_base_snapshot() {
    let initial = "# Notes\n\n## Part A\n\nOriginal A.\n\n## Part B\n\nOriginal B.\n";
    let (_dir, mut srv) = server(WriteMode::InlineReview, &[("notes.md", initial)]);

    let r0 = srv
        .execute_command("claude", "doc_read", json!({"path": "notes.md"}), None)
        .unwrap()["revision"]
        .as_u64()
        .unwrap();

    // Agent 1 edits Part A directly in InlineReview (no explicit `cow: true`).
    let a1 = srv
        .execute_command(
            "Claude Code",
            "doc_edit_section",
            json!({
                "path": "notes.md",
                "expected_revision": r0,
                "section_slug": "part-a",
                "mode": "replace",
                "markdown": "## Part A\n\nEdited by Claude."
            }),
            None,
        )
        .unwrap();
    assert_eq!(a1["inline_review"], true);

    // Agent 2 ALSO read r0 concurrently and now edits Part B using stale r0!
    // Instead of failing with REVISION_CONFLICT, Pica auto-merges via CoW 3-way merge!
    let a2 = srv
        .execute_command(
            "Codex",
            "doc_edit_section",
            json!({
                "path": "notes.md",
                "expected_revision": r0,
                "section_slug": "part-b",
                "mode": "replace",
                "markdown": "## Part B\n\nEdited by Codex."
            }),
            None,
        )
        .unwrap();
    assert_eq!(a2["status"], "cow_auto_merged");
    assert_eq!(a2["clean"], true);
    assert_eq!(a2["merged_from_revision"], r0);

    let final_doc = srv
        .execute_command("human", "doc_read", json!({"path": "notes.md"}), None)
        .unwrap();
    let text = final_doc["text"].as_str().unwrap();
    assert!(text.contains("Edited by Claude."));
    assert!(text.contains("Edited by Codex."));
    assert!(srv.take_merge_conflicts().is_empty());

    // Now a third agent concurrently edits Part A against r0 (overlapping Claude):
    // produces a structured conflict instead of overwriting Claude!
    let a3 = srv
        .execute_command(
            "Cursor",
            "doc_edit_section",
            json!({
                "path": "notes.md",
                "expected_revision": r0,
                "section_slug": "part-a",
                "mode": "replace",
                "markdown": "## Part A\n\nCompeting Cursor rewrite."
            }),
            None,
        )
        .unwrap();
    assert_eq!(a3["status"], "cow_merged_with_conflicts");
    assert_eq!(a3["clean"], false);
    let conflicts = srv.take_merge_conflicts();
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].conflict.variants[0].client, "Cursor");
    assert!(
        conflicts[0].conflict.variants[0]
            .text
            .contains("Competing Cursor rewrite.")
    );
}

#[test]
fn command_catalog_advertises_cow_tools() {
    let catalog = command_catalog_json();
    assert_eq!(catalog["cow_merge"], true);
    assert_eq!(catalog["unified_inline_review"], true);
    let names: Vec<&str> = catalog["commands"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["name"].as_str())
        .collect();
    for expected in [
        "cow_begin",
        "cow_status",
        "cow_read",
        "cow_merge",
        "cow_discard",
    ] {
        assert!(names.contains(&expected), "missing {expected} in catalog");
    }
}
