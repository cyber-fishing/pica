//! 7-task automated Agent CLI evaluation suite (inspired by Quiet.md CLI eval).
//!
//! Exercises the exact workflows autonomous AI agents follow against the real
//! `pica` CLI binary: version-pinned discovery, self-verifying `block_ref` edit
//! & `STALE_REF` recovery, concurrent 2-agent CoW + 3-way merge, overlapping
//! CoW structured conflict, structured `--json` error `hint` recovery,
//! non-focus `pica open <file>#<anchor> --dry-run --json`, and zero-mutation
//! `pica op mock` verification.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::io::Write as _;
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use tempfile::TempDir;

fn pica_bin() -> &'static str {
    env!("CARGO_BIN_EXE_pica")
}

fn run_pica(args: &[&str], stdin_data: Option<&str>) -> (i32, String, String) {
    let mut cmd = Command::new(pica_bin());
    cmd.args(args)
        .env("PICA_ISOLATED", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if stdin_data.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    let mut child = cmd.spawn().expect("spawn pica CLI");
    if let Some(body) = stdin_data {
        child
            .stdin
            .as_mut()
            .expect("stdin pipe")
            .write_all(body.as_bytes())
            .expect("write stdin");
    }
    let out = child.wait_with_output().expect("wait pica CLI");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn task_1_version_pinned_skill_and_capabilities_discovery() {
    let (code, stdout, stderr) = run_pica(&["skill", "--json"], None);
    assert_eq!(code, 0, "stderr: {stderr}");
    let skill: Value = serde_json::from_str(&stdout).expect("skill json");
    let version = skill["version"].as_str().expect("version string");
    assert!(!version.is_empty());
    assert!(
        skill["markdown"]
            .as_str()
            .unwrap_or("")
            .contains("block_ref"),
        "skill markdown must document block_ref workflow"
    );
    assert!(
        skill["markdown"]
            .as_str()
            .unwrap_or("")
            .contains("pica open"),
        "skill markdown must document non-focus pica open"
    );

    let (code_ok, _, _) = run_pica(&["skill", "--expect-version", version, "--json"], None);
    assert_eq!(code_ok, 0);

    let (code_bad, _, stderr_bad) = run_pica(
        &["skill", "--expect-version", "0.0.0-mismatch", "--json"],
        None,
    );
    assert_eq!(code_bad, 2);
    let err_json: Value = serde_json::from_str(&stderr_bad).expect("structured json error");
    assert_eq!(err_json["ok"], false);
    assert_eq!(err_json["error"]["code"], "SKILL_VERSION_MISMATCH");
    assert_eq!(err_json["error"]["expected"], "0.0.0-mismatch");
    assert_eq!(err_json["error"]["actual"], version);
    assert_eq!(
        err_json["error"]["repository"],
        "https://github.com/cyber-fishing/pica"
    );
    assert!(
        err_json["error"]["reinstall_skill"]
            .as_array()
            .is_some_and(|cmds| cmds
                .iter()
                .any(|c| c.as_str().unwrap_or("").contains("npx skills add")))
    );
    assert!(
        err_json["error"]["upgrade_pica"]["macos_homebrew"]
            .as_str()
            .unwrap_or("")
            .contains("brew upgrade --cask pica")
    );
    assert!(
        err_json["error"]["hint"]
            .as_str()
            .unwrap_or("")
            .contains("pica skill")
    );

    let (cap_code, cap_out, _) = run_pica(&["op", "capabilities", "--json"], None);
    assert_eq!(cap_code, 0);
    let caps: Value = serde_json::from_str(&cap_out).expect("capabilities json");
    assert!(caps["command_count"].as_u64().unwrap_or(0) >= 15);
}

#[test]
fn task_2_block_ref_edit_and_stale_ref_self_recovery() {
    let ws = TempDir::new().expect("ws");
    let note = ws.path().join("guide.md");
    fs::write(
        &note,
        "# Guide\n\nFirst paragraph.\n\nSecond target paragraph.\n",
    )
    .unwrap();
    let ws_s = ws.path().to_str().unwrap();

    let (code, out, err) = run_pica(
        &[
            "doc",
            "outline",
            "guide.md",
            "--headless",
            "--workspace",
            ws_s,
            "--json",
        ],
        None,
    );
    assert_eq!(code, 0, "stderr: {err}");
    let outline: Value = serde_json::from_str(&out).unwrap();
    let target_block = outline["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| {
            b["excerpt"]
                .as_str()
                .unwrap_or("")
                .contains("Second target")
        })
        .expect("second target block");
    let old_ref = target_block["block_ref"].as_str().unwrap().to_owned();

    // Mutate the block externally so `old_ref` becomes stale.
    fs::write(
        &note,
        "# Guide\n\nFirst paragraph.\n\nSecond target paragraph revised externally.\n",
    )
    .unwrap();

    let edits_stale = json!([{ "block_ref": old_ref, "replacement": "Agent update." }]).to_string();
    let (stale_code, stale_out, _) = run_pica(
        &[
            "doc",
            "edit",
            "guide.md",
            "--edits-json",
            &edits_stale,
            "--headless",
            "--workspace",
            ws_s,
            "--json",
        ],
        None,
    );
    assert_eq!(stale_code, 3, "STALE_REF must exit with code 3");
    let stale_json: Value = serde_json::from_str(&stale_out).unwrap();
    let refreshed_ref = stale_json["current_ref"]
        .as_str()
        .expect("current_ref for self-recovery")
        .to_owned();

    // Recover using `current_ref`.
    let edits_ok =
        json!([{ "block_ref": refreshed_ref, "replacement": "Agent update." }]).to_string();
    let (ok_code, _, ok_err) = run_pica(
        &[
            "doc",
            "edit",
            "guide.md",
            "--edits-json",
            &edits_ok,
            "--headless",
            "--workspace",
            ws_s,
            "--json",
        ],
        None,
    );
    assert_eq!(ok_code, 0, "stderr: {ok_err}");
    let final_md = fs::read_to_string(&note).unwrap();
    assert!(final_md.contains("Agent update."));
}

#[test]
fn task_3_and_4_concurrent_cow_merge_and_structured_conflict_mock() {
    let (code, stdout, stderr) = run_pica(&["op", "test", "--json"], None);
    assert_eq!(code, 0, "stderr: {stderr}");
    let report: Value = serde_json::from_str(&stdout).expect("op test json");
    assert_eq!(report["ok"], true, "op test failed: {report}");
    assert!(
        report["passed"].as_u64().unwrap_or(0) >= 2 && report["failed"].as_u64().unwrap_or(1) == 0,
        "must pass CoW 3-way merge & structured conflict cases: {report}"
    );
}

#[test]
fn task_5_json_error_envelope_with_actionable_hint() {
    let ws = TempDir::new().expect("ws");
    fs::write(ws.path().join("note.md"), "# Intro\n\nBody.\n").unwrap();
    let ws_s = ws.path().to_str().unwrap();

    let (code, _stdout, stderr) = run_pica(
        &[
            "doc",
            "edit-section",
            "note.md",
            "--section",
            "nonexistent-slug",
            "--op",
            "replace",
            "--markdown",
            "x",
            "--headless",
            "--workspace",
            ws_s,
            "--json",
        ],
        None,
    );
    assert_eq!(code, 2);
    let envelope: Value = serde_json::from_str(&stderr).expect("json error on stderr");
    assert_eq!(envelope["ok"], false);
    assert!(
        envelope["error"]["code"]
            .as_str()
            .unwrap_or("")
            .to_ascii_uppercase()
            .contains("SECTION"),
        "expected section error code, got: {envelope}"
    );
    assert!(
        envelope["error"]["hint"]
            .as_str()
            .unwrap_or("")
            .contains("doc outline"),
        "expected actionable hint mentioning `doc outline`, got: {envelope}"
    );
}

#[test]
fn task_6_non_focus_open_with_anchor_dry_run() {
    let ws = TempDir::new().expect("ws");
    let note = ws.path().join("plan.md");
    fs::write(&note, "# Plan\n\n## Architecture\n\nDetails.\n").unwrap();
    let target = format!("{}#architecture", note.display());

    let (code, stdout, stderr) = run_pica(&["open", &target, "--dry-run", "--json"], None);
    assert_eq!(code, 0, "stderr: {stderr}");
    let preview: Value = serde_json::from_str(&stdout).expect("open dry-run json");
    assert_eq!(preview["dry_run"], true);
    assert_eq!(
        preview["focus"], false,
        "pica open must default to non-focus"
    );
    assert_eq!(preview["bg"], false);
    assert_eq!(preview["anchor"], "architecture");
    assert!(
        preview["path"].as_str().unwrap_or("").ends_with("plan.md"),
        "anchor must be stripped from path: {preview}"
    );

    let (focus_code, focus_out, _) =
        run_pica(&["open", &target, "--focus", "--dry-run", "--json"], None);
    assert_eq!(focus_code, 0);
    let focus_preview: Value = serde_json::from_str(&focus_out).unwrap();
    assert_eq!(focus_preview["focus"], true);
}

#[test]
fn task_7_zero_mutation_op_mock_scenario() {
    let ws = TempDir::new().expect("ws");
    let real_file = ws.path().join("untouched.md");
    fs::write(&real_file, "# Real\n\nDo not mutate.\n").unwrap();

    let scenario = json!({
        "name": "agent-eval-dry-mock",
        "files": {
            "draft.md": "# Draft\n\n## Alpha\n\nOriginal A.\n\n## Beta\n\nOriginal B.\n"
        },
        "steps": [
            {
                "agent": "AgentA",
                "command": "doc_edit_section",
                "cow": true,
                "args": {
                    "path": "draft.md",
                    "section_slug": "alpha",
                    "mode": "replace",
                    "markdown": "## Alpha\n\nEdited by A."
                }
            },
            {
                "agent": "AgentB",
                "command": "doc_edit_section",
                "cow": true,
                "args": {
                    "path": "draft.md",
                    "section_slug": "beta",
                    "mode": "replace",
                    "markdown": "## Beta\n\nEdited by B."
                }
            }
        ],
        "merge": true,
        "expect": {
            "clean": true,
            "conflicts": 0,
            "contains": {
                "draft.md": ["Edited by A.", "Edited by B."]
            }
        }
    })
    .to_string();

    let (code, stdout, stderr) = run_pica(
        &["op", "mock", "--scenario", "-", "--json"],
        Some(&scenario),
    );
    assert_eq!(code, 0, "stderr: {stderr}");
    let out: Value = serde_json::from_str(&stdout).expect("mock output json");
    assert_eq!(out["ok"], true, "mock scenario failed: {out}");
    assert_eq!(
        fs::read_to_string(&real_file).unwrap(),
        "# Real\n\nDo not mutate.\n"
    );
}
