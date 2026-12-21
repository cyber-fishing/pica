//! Ephemeral in-memory / tempdir Copy-on-Write Mock Test Suite (`pica op test` /
//! `pica op mock`) so Agents and developers can verify skills, multi-agent CoW
//! concurrency, 3-way merge conflict resolution, and custom multi-step plans
//! without ever modifying real user files on disk.

use std::io::{BufRead, Write};
use std::path::Path;

use pica_mcp::{McpServer, MergeChoice, ServerConfig, WriteMode, apply_conflict_resolution};
use pica_workspace::{WorkspaceConfig, WorkspaceSession};
use serde_json::json;

use crate::cli::OpTestSuite;
use crate::commands::Outcome;
use crate::error::CliError;
use crate::output::write_json_pretty;

/// Outcome of one mock verification case.
struct CaseResult {
    name: &'static str,
    suite: &'static str,
    passed: bool,
    detail: String,
}

impl CaseResult {
    fn ok(name: &'static str, suite: &'static str, detail: impl Into<String>) -> Self {
        Self {
            name,
            suite,
            passed: true,
            detail: detail.into(),
        }
    }

    fn fail(name: &'static str, suite: &'static str, detail: impl Into<String>) -> Self {
        Self {
            name,
            suite,
            passed: false,
            detail: detail.into(),
        }
    }
}

/// Runs either a custom declarative JSON mock scenario or the built-in suite.
pub(super) fn run(
    suite: OpTestSuite,
    scenario: Option<&Path>,
    as_json: bool,
    input: &mut dyn BufRead,
    output: &mut dyn Write,
) -> Result<Outcome, CliError> {
    if let Some(path) = scenario {
        return super::op_scenario::run_custom_scenario(path, as_json, input, output);
    }

    let mut results = Vec::new();
    let run_all = suite == OpTestSuite::All;
    if run_all || suite == OpTestSuite::Skill {
        results.push(case_skill_contract());
    }
    if run_all || suite == OpTestSuite::Cow {
        results.push(case_cow_isolation_zero_disk_mutation());
    }
    if run_all || suite == OpTestSuite::Merge {
        results.push(case_multi_agent_non_overlapping_merge());
        results.push(case_multi_agent_conflict_and_resolution());
        results.push(case_human_edit_plus_agent_cow_merge());
    }
    if run_all || suite == OpTestSuite::Review {
        results.push(case_unified_inline_review_auto_merge());
    }

    let passed = results.iter().filter(|r| r.passed).count();
    let failed = results.len() - passed;
    let all_ok = failed == 0;

    if as_json {
        let payload = json!({
            "ok": all_ok,
            "mock_sandbox": true,
            "real_files_touched": false,
            "passed": passed,
            "failed": failed,
            "total": results.len(),
            "cases": results.iter().map(|r| json!({
                "name": r.name,
                "suite": r.suite,
                "passed": r.passed,
                "detail": r.detail,
            })).collect::<Vec<_>>(),
        });
        write_json_pretty(output, &payload)?;
    } else {
        writeln!(
            output,
            "Pica Ephemeral Mock Suite: {passed}/{} passed (zero real files touched)",
            results.len()
        )
        .map_err(|err| CliError::io("writing mock report", err))?;
        for r in &results {
            let mark = if r.passed { "PASS" } else { "FAIL" };
            writeln!(output, "  [{mark}] ({}) {} — {}", r.suite, r.name, r.detail)
                .map_err(|err| CliError::io("writing mock case", err))?;
        }
    }

    Ok(if all_ok {
        Outcome::Success
    } else {
        Outcome::Problems
    })
}

pub(super) fn open_ephemeral_server(
    files: &[(&str, &str)],
) -> Result<(tempfile::TempDir, McpServer), String> {
    let dir = tempfile::tempdir().map_err(|e| format!("tempdir failed: {e}"))?;
    for (rel, body) in files {
        let full = dir.path().join(rel);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {e}"))?;
        }
        std::fs::write(&full, body).map_err(|e| format!("write fixture failed: {e}"))?;
    }
    let root = dir
        .path()
        .canonicalize()
        .map_err(|e| format!("canonicalize failed: {e}"))?;
    let ws = WorkspaceSession::open(&root, WorkspaceConfig::default())
        .map_err(|e| format!("open workspace failed: {e}"))?;
    let mut srv = McpServer::new(
        ws,
        ServerConfig {
            mode: WriteMode::InlineReview,
            ..ServerConfig::default()
        },
    );
    srv.enable_live();
    Ok((dir, srv))
}

fn case_skill_contract() -> CaseResult {
    let md = super::op::render_skill_markdown();
    let version = env!("CARGO_PKG_VERSION");
    if !md.starts_with("---\nname: pica\n") || !md.contains(&format!("version: {version}")) {
        return CaseResult::fail(
            "skill_contract_matches_live_registry",
            "skill",
            "SKILL.md frontmatter or version header mismatch",
        );
    }
    let catalog = pica_mcp::command_catalog_json();
    let live_names: Vec<&str> = catalog["commands"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["name"].as_str())
        .collect();
    for required in [
        "doc_read",
        "doc_outline",
        "doc_edit_section",
        "doc_apply_edits",
        "doc_edit_table",
        "doc_update_frontmatter",
        "workspace_search",
        "cow_begin",
        "cow_status",
        "cow_read",
        "cow_merge",
        "cow_discard",
    ] {
        if !live_names.contains(&required) || !md.contains(required) {
            return CaseResult::fail(
                "skill_contract_matches_live_registry",
                "skill",
                format!("command `{required}` missing from skill or live catalog"),
            );
        }
    }
    CaseResult::ok(
        "skill_contract_matches_live_registry",
        "skill",
        format!(
            "v{version} frontmatter and {} live commands verified",
            live_names.len()
        ),
    )
}

fn case_cow_isolation_zero_disk_mutation() -> CaseResult {
    let initial = "# Draft\n\n## Intro\n\nOriginal intro.\n";
    let (dir, mut srv) = match open_ephemeral_server(&[("draft.md", initial)]) {
        Ok(pair) => pair,
        Err(e) => return CaseResult::fail("cow_branch_isolation_zero_disk_mutation", "cow", e),
    };
    let rev = match srv.execute_command("claude", "doc_read", json!({"path": "draft.md"}), None) {
        Ok(v) => v["revision"].as_u64().unwrap_or(0),
        Err(e) => {
            return CaseResult::fail("cow_branch_isolation_zero_disk_mutation", "cow", e.message);
        }
    };
    let staged = srv.execute_command(
        "Claude Code",
        "doc_edit_section",
        json!({
            "path": "draft.md",
            "expected_revision": rev,
            "section_slug": "intro",
            "mode": "replace",
            "markdown": "## Intro\n\nStaged in CoW.",
            "cow": true
        }),
        None,
    );
    if !matches!(&staged, Ok(v) if v["status"] == "cow_staged" && v["saved"] == false) {
        return CaseResult::fail(
            "cow_branch_isolation_zero_disk_mutation",
            "cow",
            format!("unexpected stage response: {staged:?}"),
        );
    }
    let disk_now = std::fs::read_to_string(dir.path().join("draft.md")).unwrap_or_default();
    let live_now = srv
        .execute_command("human", "doc_read", json!({"path": "draft.md"}), None)
        .ok()
        .and_then(|v| v["text"].as_str().map(str::to_owned))
        .unwrap_or_default();
    if disk_now != initial || live_now != initial {
        return CaseResult::fail(
            "cow_branch_isolation_zero_disk_mutation",
            "cow",
            "CoW stage leaked into canonical buffer or disk",
        );
    }
    let _ = srv.execute_command("Claude Code", "cow_discard", json!({}), None);
    if srv.cow_branch_count() != 0 {
        return CaseResult::fail(
            "cow_branch_isolation_zero_disk_mutation",
            "cow",
            "cow_discard failed to clear branch",
        );
    }
    CaseResult::ok(
        "cow_branch_isolation_zero_disk_mutation",
        "cow",
        "staged edit stayed isolated in CoW replica; canonical buffer and disk untouched",
    )
}

fn case_multi_agent_non_overlapping_merge() -> CaseResult {
    let initial = "# Spec\n\n## Alpha\n\nOld alpha.\n\n## Beta\n\nOld beta.\n";
    let (dir, mut srv) = match open_ephemeral_server(&[("spec.md", initial)]) {
        Ok(pair) => pair,
        Err(e) => return CaseResult::fail("multi_agent_concurrent_cow_merge_clean", "merge", e),
    };
    let rev = srv
        .execute_command("claude", "doc_read", json!({"path": "spec.md"}), None)
        .ok()
        .and_then(|v| v["revision"].as_u64())
        .unwrap_or(0);
    let r1 = srv.execute_command(
        "Claude Code",
        "doc_edit_section",
        json!({
            "path": "spec.md",
            "expected_revision": rev,
            "section_slug": "alpha",
            "mode": "replace",
            "markdown": "## Alpha\n\nClaude alpha.",
            "cow": true
        }),
        None,
    );
    let r2 = srv.execute_command(
        "Codex",
        "doc_edit_section",
        json!({
            "path": "spec.md",
            "expected_revision": rev,
            "section_slug": "beta",
            "mode": "replace",
            "markdown": "## Beta\n\nCodex beta.",
            "cow": true
        }),
        None,
    );
    if r1.is_err() || r2.is_err() {
        return CaseResult::fail(
            "multi_agent_concurrent_cow_merge_clean",
            "merge",
            format!("concurrent staging failed: r1={r1:?}, r2={r2:?}"),
        );
    }
    let merged = match srv.cow_merge_branches(None) {
        Ok(rep) => rep,
        Err(e) => {
            return CaseResult::fail("multi_agent_concurrent_cow_merge_clean", "merge", e.message);
        }
    };
    let final_text = srv
        .execute_command("human", "doc_read", json!({"path": "spec.md"}), None)
        .ok()
        .and_then(|v| v["text"].as_str().map(str::to_owned))
        .unwrap_or_default();
    let disk_after = std::fs::read_to_string(dir.path().join("spec.md")).unwrap_or_default();
    if !merged.clean
        || !final_text.contains("Claude alpha.")
        || !final_text.contains("Codex beta.")
        || disk_after != initial
    {
        return CaseResult::fail(
            "multi_agent_concurrent_cow_merge_clean",
            "merge",
            "merged output missing edits or mutated disk before Keep",
        );
    }
    CaseResult::ok(
        "multi_agent_concurrent_cow_merge_clean",
        "merge",
        "2 concurrent Agent branches merged cleanly (0 conflicts, disk preserved)",
    )
}

fn case_multi_agent_conflict_and_resolution() -> CaseResult {
    let initial = "# Shared\n\n## Core\n\nBase paragraph.\n";
    let (_dir, mut srv) = match open_ephemeral_server(&[("shared.md", initial)]) {
        Ok(pair) => pair,
        Err(e) => {
            return CaseResult::fail("multi_agent_overlap_conflict_and_resolution", "merge", e);
        }
    };
    let rev = srv
        .execute_command("claude", "doc_read", json!({"path": "shared.md"}), None)
        .ok()
        .and_then(|v| v["revision"].as_u64())
        .unwrap_or(0);
    let _ = srv.execute_command(
        "Claude Code",
        "doc_edit_section",
        json!({
            "path": "shared.md",
            "expected_revision": rev,
            "section_slug": "core",
            "mode": "replace",
            "markdown": "## Core\n\nClaude proposal.",
            "cow": true
        }),
        None,
    );
    let _ = srv.execute_command(
        "Codex",
        "doc_edit_section",
        json!({
            "path": "shared.md",
            "expected_revision": rev,
            "section_slug": "core",
            "mode": "replace",
            "markdown": "## Core\n\nCodex proposal.",
            "cow": true
        }),
        None,
    );
    let report = match srv.cow_merge_branches(None) {
        Ok(rep) => rep,
        Err(e) => {
            return CaseResult::fail(
                "multi_agent_overlap_conflict_and_resolution",
                "merge",
                e.message,
            );
        }
    };
    if report.clean || report.total_conflicts != 1 {
        return CaseResult::fail(
            "multi_agent_overlap_conflict_and_resolution",
            "merge",
            format!("expected 1 conflict, got {}", report.total_conflicts),
        );
    }
    let live = srv
        .execute_command("human", "doc_read", json!({"path": "shared.md"}), None)
        .ok()
        .and_then(|v| v["text"].as_str().map(str::to_owned))
        .unwrap_or_default();
    if live.contains("<<<<<<<") {
        return CaseResult::fail(
            "multi_agent_overlap_conflict_and_resolution",
            "merge",
            "conflict injected raw git markers into Markdown",
        );
    }
    let conflict = &report.files[0].conflicts[0];
    let resolved_codex = apply_conflict_resolution(
        &live,
        conflict,
        MergeChoice::TakeVariant {
            branch_id: conflict.variants[1].branch_id,
        },
    );
    if !resolved_codex
        .as_deref()
        .is_some_and(|s| s.contains("Codex proposal."))
    {
        return CaseResult::fail(
            "multi_agent_overlap_conflict_and_resolution",
            "merge",
            "TakeVariant resolution failed",
        );
    }
    CaseResult::ok(
        "multi_agent_overlap_conflict_and_resolution",
        "merge",
        "overlapping edits produced 1 structured conflict with clean variant resolution",
    )
}

fn case_human_edit_plus_agent_cow_merge() -> CaseResult {
    let initial = "# Notes\n\n## Human\n\nLine 1.\n\n## Agent\n\nLine 2.\n";
    let (_dir, mut srv) = match open_ephemeral_server(&[("notes.md", initial)]) {
        Ok(pair) => pair,
        Err(e) => return CaseResult::fail("human_live_edit_plus_agent_cow_merge", "merge", e),
    };
    let r0 = srv
        .execute_command("agent", "doc_read", json!({"path": "notes.md"}), None)
        .ok()
        .and_then(|v| v["revision"].as_u64())
        .unwrap_or(0);
    // Agent stages edit on ## Agent against r0 in CoW branch.
    let _ = srv.execute_command(
        "Claude Code",
        "doc_edit_section",
        json!({
            "path": "notes.md",
            "expected_revision": r0,
            "section_slug": "agent",
            "mode": "replace",
            "markdown": "## Agent\n\nAgent improved line 2.",
            "cow": true
        }),
        None,
    );
    // Human edits ## Human in live buffer concurrently.
    let _ = srv.execute_command(
        "human",
        "doc_edit_section",
        json!({
            "path": "notes.md",
            "expected_revision": r0,
            "section_slug": "human",
            "mode": "replace",
            "markdown": "## Human\n\nHuman edited line 1."
        }),
        None,
    );
    let report = match srv.cow_merge_branches(None) {
        Ok(r) => r,
        Err(e) => {
            return CaseResult::fail("human_live_edit_plus_agent_cow_merge", "merge", e.message);
        }
    };
    let merged = srv
        .execute_command("human", "doc_read", json!({"path": "notes.md"}), None)
        .ok()
        .and_then(|v| v["text"].as_str().map(str::to_owned))
        .unwrap_or_default();
    if !report.clean
        || !merged.contains("Human edited line 1.")
        || !merged.contains("Agent improved line 2.")
    {
        return CaseResult::fail(
            "human_live_edit_plus_agent_cow_merge",
            "merge",
            "3-way merge failed to preserve both human and Agent edits",
        );
    }
    CaseResult::ok(
        "human_live_edit_plus_agent_cow_merge",
        "merge",
        "3-way merge preserved concurrent human typing and Agent CoW branch cleanly",
    )
}

fn case_unified_inline_review_auto_merge() -> CaseResult {
    let initial = "# Unified\n\n## One\n\nFirst.\n\n## Two\n\nSecond.\n";
    let (_dir, mut srv) = match open_ephemeral_server(&[("u.md", initial)]) {
        Ok(pair) => pair,
        Err(e) => {
            return CaseResult::fail(
                "unified_inline_review_auto_merge_no_split_queue",
                "review",
                e,
            );
        }
    };
    let r0 = srv
        .execute_command("a", "doc_read", json!({"path": "u.md"}), None)
        .ok()
        .and_then(|v| v["revision"].as_u64())
        .unwrap_or(0);
    let _ = srv.execute_command(
        "Claude Code",
        "doc_edit_section",
        json!({
            "path": "u.md",
            "expected_revision": r0,
            "section_slug": "one",
            "mode": "replace",
            "markdown": "## One\n\nFirst updated."
        }),
        None,
    );
    let second = srv.execute_command(
        "Codex",
        "doc_edit_section",
        json!({
            "path": "u.md",
            "expected_revision": r0,
            "section_slug": "two",
            "mode": "replace",
            "markdown": "## Two\n\nSecond updated."
        }),
        None,
    );
    let ok = matches!(&second, Ok(v) if v["status"] == "cow_auto_merged" && v["inline_review"] == true)
        && srv.proposals().next().is_none();
    if !ok {
        return CaseResult::fail(
            "unified_inline_review_auto_merge_no_split_queue",
            "review",
            format!("expected unified inline auto-merge with 0 split proposals, got {second:?}"),
        );
    }
    CaseResult::ok(
        "unified_inline_review_auto_merge_no_split_queue",
        "review",
        "concurrent edits auto-merged directly into single inline review with 0 split proposals",
    )
}
