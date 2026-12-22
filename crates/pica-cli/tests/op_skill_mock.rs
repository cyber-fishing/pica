//! Integration tests for `pica --skill`, `pica op skill`, `pica op capabilities`,
//! and the zero-mutation ephemeral CoW mock test suite (`pica op test` / `mock`).

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::io::Cursor;

use clap::{CommandFactory, Parser};
use pica_cli::{Cli, CliError, Outcome, run};
use serde_json::Value;

fn run_cli(args: &[&str], stdin_data: &str) -> (Outcome, String) {
    let cli = Cli::try_parse_from(args).expect("parse cli");
    let mut input = Cursor::new(stdin_data.as_bytes());
    let mut out = Vec::new();
    let outcome = run(&cli, &mut input, &mut out).expect("run cli");
    (outcome, String::from_utf8(out).expect("utf8 output"))
}

#[test]
fn help_directs_ai_agents_to_version_pinned_skill_command() {
    let version = env!("CARGO_PKG_VERSION");
    let help = Cli::command().render_long_help().to_string();
    assert!(
        help.contains("AI Agents") && help.contains("pica skill"),
        "top-level --help must instruct AI agents to run `pica skill`: {help}"
    );
    assert!(
        help.contains(&format!("Pica v{version}"))
            && help.contains(&format!("--expect-version {version}")),
        "top-level --help must pin the current version v{version}: {help}"
    );
}

#[test]
fn top_level_skill_command_is_version_pinned_and_matches_aliases() {
    let version = env!("CARGO_PKG_VERSION");
    let (o0, top_md) = run_cli(&["pica", "skill"], "");
    let (o1, flag_md) = run_cli(&["pica", "--skill"], "");
    let (o2, sub_md) = run_cli(&["pica", "op", "skill"], "");
    assert_eq!(o0, Outcome::Success);
    assert_eq!(o1, Outcome::Success);
    assert_eq!(o2, Outcome::Success);
    assert_eq!(top_md, flag_md);
    assert_eq!(flag_md, sub_md);
    assert!(top_md.starts_with("---\nname: pica\n"));
    assert!(top_md.contains(&format!("version: {version}\n")));
    assert!(top_md.contains(&format!("pica_version: \"={version}\"\n")));
    assert!(top_md.contains("skill_fingerprint: \"v"));
    assert!(top_md.contains("pica op test"));
    assert!(top_md.contains("cow_merge"));

    // Matching `--expect-version` (bare or `v`-prefixed) succeeds and exposes fingerprint in JSON.
    let (ok_bare, json_out) = run_cli(
        &["pica", "skill", "--expect-version", version, "--json"],
        "",
    );
    assert_eq!(ok_bare, Outcome::Success);
    let parsed_skill: Value = serde_json::from_str(&json_out).unwrap();
    assert_eq!(parsed_skill["version"], version);
    assert_eq!(parsed_skill["pica_version"], format!("={version}"));
    assert!(
        parsed_skill["skill_fingerprint"]
            .as_str()
            .unwrap()
            .starts_with(&format!("v{version}-"))
    );

    let (ok_v, _) = run_cli(
        &["pica", "skill", "--expect-version", &format!("v{version}")],
        "",
    );
    assert_eq!(ok_v, Outcome::Success);

    // Mismatched `--expect-version` fails cleanly with SKILL_VERSION_MISMATCH.
    let mismatch_cli =
        Cli::try_parse_from(["pica", "skill", "--expect-version", "0.0.1"]).expect("parse");
    let mut input = Cursor::new(b"".as_slice());
    let mut out = Vec::new();
    let err = run(&mismatch_cli, &mut input, &mut out).expect_err("must reject stale version");
    assert!(
        matches!(err, CliError::CommandFailed { ref code, .. } if code == "SKILL_VERSION_MISMATCH"),
        "expected SKILL_VERSION_MISMATCH, got {err:?}"
    );

    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("skills/pica");

    // Dry-run install previews without creating any file.
    let (o3, dry_json) = run_cli(
        &[
            "pica",
            "op",
            "skill",
            "--install",
            target.to_str().unwrap(),
            "--dry-run",
            "--json",
        ],
        "",
    );
    assert_eq!(o3, Outcome::Success);
    let parsed: Value = serde_json::from_str(&dry_json).unwrap();
    assert_eq!(parsed["dry_run"], true);
    assert_eq!(parsed["written"], false);
    assert!(!target.join("SKILL.md").exists());

    // Real install writes the exact SKILL.md.
    let (o4, real_json) = run_cli(
        &[
            "pica",
            "op",
            "skill",
            "--install",
            target.to_str().unwrap(),
            "--json",
        ],
        "",
    );
    assert_eq!(o4, Outcome::Success);
    let parsed: Value = serde_json::from_str(&real_json).unwrap();
    assert_eq!(parsed["written"], true);
    assert_eq!(
        std::fs::read_to_string(target.join("SKILL.md")).unwrap(),
        flag_md
    );
}

#[test]
fn op_capabilities_and_builtin_mock_test_suite_pass_without_disk_mutation() {
    let (oc, caps_str) = run_cli(&["pica", "op", "capabilities", "--json"], "");
    assert_eq!(oc, Outcome::Success);
    let caps: Value = serde_json::from_str(&caps_str).unwrap();
    assert_eq!(caps["cow_merge"], true);
    assert_eq!(caps["unified_inline_review"], true);
    assert!(caps["command_count"].as_u64().unwrap() >= 25);

    let (ot, test_str) = run_cli(&["pica", "op", "test", "--json"], "");
    assert_eq!(ot, Outcome::Success);
    let report: Value = serde_json::from_str(&test_str).unwrap();
    assert_eq!(report["ok"], true);
    assert_eq!(report["mock_sandbox"], true);
    assert_eq!(report["real_files_touched"], false);
    assert_eq!(report["failed"], 0);
    assert!(report["passed"].as_u64().unwrap() >= 6);
}

#[test]
fn op_mock_alias_runs_custom_multi_agent_scenarios_from_stdin() {
    let clean_scenario = serde_json::json!({
        "name": "two-agents-clean-merge",
        "files": {
            "plan.md": "# Plan\n\n## Goals\n\nOld goals.\n\n## Risks\n\nOld risks.\n"
        },
        "steps": [
            {
                "agent": "Claude Code",
                "command": "doc_edit_section",
                "cow": true,
                "args": {
                    "path": "plan.md",
                    "section_slug": "goals",
                    "mode": "replace",
                    "markdown": "## Goals\n\nShip v1.0.3 with CoW merge."
                }
            },
            {
                "agent": "Codex",
                "command": "doc_edit_section",
                "cow": true,
                "args": {
                    "path": "plan.md",
                    "section_slug": "risks",
                    "mode": "replace",
                    "markdown": "## Risks\n\nZero regressions across CI."
                }
            }
        ],
        "merge": true,
        "expect": {
            "clean": true,
            "conflicts": 0,
            "disk_unchanged": true,
            "contains": {
                "plan.md": ["Ship v1.0.3 with CoW merge.", "Zero regressions across CI."]
            }
        }
    });
    let (outcome, out) = run_cli(
        &["pica", "op", "mock", "--scenario", "-", "--json"],
        &clean_scenario.to_string(),
    );
    assert_eq!(outcome, Outcome::Success, "stdout: {out}");
    let parsed: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(parsed["ok"], true);
    assert_eq!(parsed["disk_unchanged"], true);
    assert_eq!(parsed["merge_report"]["clean"], true);
    assert_eq!(parsed["merge_report"]["total_conflicts"], 0);

    // Now test an intentional overlap conflict scenario.
    let conflict_scenario = serde_json::json!({
        "name": "two-agents-overlap-conflict",
        "files": {
            "shared.md": "# Doc\n\n## Body\n\nBase body.\n"
        },
        "steps": [
            {
                "agent": "Claude Code",
                "command": "doc_edit_section",
                "cow": true,
                "args": {
                    "path": "shared.md",
                    "section_slug": "body",
                    "mode": "replace",
                    "markdown": "## Body\n\nClaude body."
                }
            },
            {
                "agent": "Codex",
                "command": "doc_edit_section",
                "cow": true,
                "args": {
                    "path": "shared.md",
                    "section_slug": "body",
                    "mode": "replace",
                    "markdown": "## Body\n\nCodex body."
                }
            }
        ],
        "merge": true,
        "expect": {
            "clean": false,
            "conflicts": 1,
            "disk_unchanged": true
        }
    });
    let (c_outcome, c_out) = run_cli(
        &["pica", "op", "mock", "--scenario", "-", "--json"],
        &conflict_scenario.to_string(),
    );
    assert_eq!(c_outcome, Outcome::Success, "stdout: {c_out}");
    let c_parsed: Value = serde_json::from_str(&c_out).unwrap();
    assert_eq!(c_parsed["ok"], true);
    assert_eq!(c_parsed["merge_report"]["total_conflicts"], 1);
}
