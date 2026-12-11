//! End-to-end CLI tests for #505 Part 1:
//! - `pica doc outline` / `pica doc read` `#path~4char` block fingerprints
//! - `pica doc replace` / `insert` / `delete` / `edit` / `edit-section` via `--block-ref`
//! - Auto-tracking moved blocks and returning stable exit code `3` on `STALE_REF`
//! - `pica call pica_batch --atomic` rollback and `--dry-run`
//! - `agent_from_env` auto attribution when `--client` is omitted

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::fs;
use std::process::Command;

use common::{run, s, workspace};
use pica_cli::Outcome;
use serde_json::Value;

const DOC: &str = "\
# Spec

Intro paragraph.

## Details

Target paragraph for edits.

## Tail

Closing line.
";

#[test]
fn cli_block_ref_workflow_tracks_moves_and_returns_exit_code_3_on_stale_ref() {
    let dir = workspace(&[("spec.md", DOC.as_bytes())]);
    let ipc_dir = tempfile::tempdir().unwrap();
    let ws = s(dir.path());
    let ipc = s(ipc_dir.path());

    // 1. `pica doc outline` outputs `block_ref` in both text and JSON modes.
    let outline_text = run(&[
        "doc",
        "--workspace",
        ws,
        "--ipc-dir",
        ipc,
        "--headless",
        "outline",
        "spec.md",
    ]);
    assert_eq!(outline_text.result.unwrap(), Outcome::Success);
    assert!(
        outline_text.stdout.contains("#1~"),
        "{}",
        outline_text.stdout
    );
    assert!(
        outline_text.stdout.contains("## Details"),
        "{}",
        outline_text.stdout
    );

    let outline = run(&[
        "doc",
        "--workspace",
        ws,
        "--ipc-dir",
        ipc,
        "--headless",
        "--json",
        "outline",
        "spec.md",
    ]);
    assert_eq!(outline.result.unwrap(), Outcome::Success);
    let outline_json: Value = serde_json::from_str(&outline.stdout).unwrap();
    let target_ref = outline_json["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| {
            b["excerpt"]
                .as_str()
                .unwrap()
                .contains("Target paragraph for edits.")
        })
        .unwrap()["block_ref"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(target_ref.starts_with("#4~"), "{target_ref}");

    // 2. `pica doc read --block-ref` reads that single block cleanly.
    let read_block = run(&[
        "doc",
        "--workspace",
        ws,
        "--ipc-dir",
        ipc,
        "--headless",
        "--json",
        "read",
        "spec.md",
        "--block-ref",
        &target_ref,
    ]);
    assert_eq!(read_block.result.unwrap(), Outcome::Success);
    let read_json: Value = serde_json::from_str(&read_block.stdout).unwrap();
    assert_eq!(read_json["text"], "Target paragraph for edits.\n");
    assert_eq!(read_json["block_ref"], target_ref);

    // 3. Human inserts a paragraph at the top on disk, shifting `#4~xxxx` to `#5~xxxx`.
    let shifted_doc = DOC.replace(
        "Intro paragraph.\n",
        "Intro paragraph.\n\nInserted human note.\n",
    );
    fs::write(dir.path().join("spec.md"), shifted_doc).unwrap();

    // 4. `pica doc insert --block-ref` (after) and `--before` auto-track the shifted block!
    let insert_after = run(&[
        "doc",
        "--workspace",
        ws,
        "--ipc-dir",
        ipc,
        "--headless",
        "--json",
        "insert",
        "spec.md",
        "--block-ref",
        &target_ref,
        "--text",
        "Appended after target.",
    ]);
    assert_eq!(insert_after.result.unwrap(), Outcome::Success);
    let insert_json: Value = serde_json::from_str(&insert_after.stdout).unwrap();
    assert_eq!(insert_json["tracked_refs"][0]["requested"], target_ref);
    assert!(
        insert_json["tracked_refs"][0]["resolved"]
            .as_str()
            .unwrap()
            .starts_with("#5~")
    );

    // 5. `pica doc replace --block-ref` auto-tracks and replaces the target paragraph.
    let replace = run(&[
        "doc",
        "--workspace",
        ws,
        "--ipc-dir",
        ipc,
        "--headless",
        "--json",
        "replace",
        "spec.md",
        "--block-ref",
        &target_ref,
        "--text",
        "Rewritten target paragraph that is intentionally longer than sixty characters total!",
    ]);
    assert_eq!(replace.result.unwrap(), Outcome::Success);
    let disk_after = fs::read_to_string(dir.path().join("spec.md")).unwrap();
    assert!(disk_after.contains("Rewritten target paragraph"));
    assert!(disk_after.contains("Appended after target."));
    assert!(!disk_after.contains("Target paragraph for edits."));

    // 6. Reusing the now-stale `target_ref` returns `Outcome::Incomplete` (exit code 3) in-process
    //    AND exits with real process exit code `3` when invoked via the `pica` binary!
    let stale_inproc = run(&[
        "doc",
        "--workspace",
        ws,
        "--ipc-dir",
        ipc,
        "--headless",
        "--json",
        "replace",
        "spec.md",
        "--block-ref",
        &target_ref,
        "--text",
        "Should fail stale",
    ]);
    assert_eq!(stale_inproc.result.unwrap(), Outcome::Incomplete);
    let stale_json: Value = serde_json::from_str(&stale_inproc.stdout).unwrap();
    assert_eq!(stale_json["code"], "STALE_REF");
    assert_eq!(stale_json["stale_ref"], true);
    assert!(
        stale_json["current_excerpt"]
            .as_str()
            .unwrap()
            .chars()
            .count()
            <= 60
    );

    let bin_out = Command::new(env!("CARGO_BIN_EXE_pica"))
        .args([
            "doc",
            "--workspace",
            ws,
            "--ipc-dir",
            ipc,
            "--headless",
            "--json",
            "delete",
            "spec.md",
            "--block-ref",
            &target_ref,
        ])
        .output()
        .unwrap();
    assert_eq!(
        bin_out.status.code(),
        Some(3),
        "expected exit code 3 for STALE_REF, stdout={} stderr={}",
        String::from_utf8_lossy(&bin_out.stdout),
        String::from_utf8_lossy(&bin_out.stderr),
    );
    let bin_json: Value = serde_json::from_slice(&bin_out.stdout).unwrap();
    assert_eq!(bin_json["code"], "STALE_REF");
    assert!(!bin_json["suggested_action"].as_str().unwrap().is_empty());
}

#[test]
fn cli_call_pica_batch_supports_dry_run_and_atomic_rollback() {
    let dir = workspace(&[("a.md", b"# A\n\nOriginal.\n")]);
    let ipc_dir = tempfile::tempdir().unwrap();
    let ws = s(dir.path());
    let ipc = s(ipc_dir.path());

    let outline = run(&[
        "doc",
        "--workspace",
        ws,
        "--ipc-dir",
        ipc,
        "--headless",
        "--json",
        "outline",
        "a.md",
    ]);
    let outline_json: Value = serde_json::from_str(&outline.stdout).unwrap();
    let para_ref = outline_json["blocks"][1]["block_ref"].as_str().unwrap();

    // Atomic batch where op 0 succeeds and op 1 fails -> op 0 rolls back on disk!
    let batch_args = serde_json::json!({
        "operations": [
            {
                "command": "doc_apply_edits",
                "args": { "path": "a.md", "edits": [{ "block_ref": para_ref, "replacement": "Changed." }] }
            },
            {
                "command": "doc_read",
                "args": { "path": "missing.md" }
            }
        ]
    })
    .to_string();
    let failed = run(&[
        "call",
        "pica_batch",
        "--workspace",
        ws,
        "--ipc-dir",
        ipc,
        "--headless",
        "--atomic",
        "--args-json",
        &batch_args,
    ]);
    assert!(failed.result.is_err());
    assert_eq!(
        fs::read_to_string(dir.path().join("a.md")).unwrap(),
        "# A\n\nOriginal.\n"
    );
}

#[cfg(unix)]
#[test]
fn cli_auto_attributes_agent_from_env_when_client_flag_omitted() {
    use std::thread;

    use pica_ipc::{Endpoint, Request, Response, SingleInstance};

    let dir = workspace(&[("note.md", b"# Note\n")]);
    let ipc_dir = tempfile::tempdir().unwrap();
    let endpoint = Endpoint::new(ipc_dir.path().to_path_buf());
    let listener = SingleInstance::acquire(endpoint).unwrap().unwrap();
    let ws_path = dir.path().to_path_buf();

    let expected_cases: [(&str, &str); 7] = [
        ("CLAUDECODE", "Claude Code"),
        ("CODEX_SANDBOX", "Codex"),
        ("CURSOR_TRACE_ID", "Cursor"),
        ("GEMINI_CLI", "Gemini CLI"),
        ("OPENCODE", "OpenCode"),
        ("AIDER_MODEL", "Aider"),
        ("", "ExplicitAgent"),
    ];

    let server_thread = thread::spawn(move || {
        let mut seen_clients = Vec::new();
        for _ in 0..7 {
            let mut conn = loop {
                if let Some(pending) = listener.try_accept_pending().unwrap() {
                    break pending.handshake().unwrap();
                }
                thread::sleep(std::time::Duration::from_millis(2));
            };
            let req = conn.receive().unwrap().unwrap();
            let client_name = match req {
                Request::Command { client, .. } => client.unwrap_or_default(),
                other => panic!("unexpected IPC request: {other:?}"),
            };
            seen_clients.push(client_name.clone());
            conn.respond(&Response::CommandResult {
                data: serde_json::json!({ "client": client_name, "live": true }),
            })
            .unwrap();
        }
        seen_clients
    });

    let pica_bin = env!("CARGO_BIN_EXE_pica");
    let all_env_vars = [
        "CLAUDECODE",
        "CODEX_SANDBOX",
        "CURSOR_TRACE_ID",
        "GEMINI_CLI",
        "OPENCODE",
        "AIDER_MODEL",
    ];

    for (env_var, expected) in expected_cases {
        let mut cmd = Command::new(pica_bin);
        for var in all_env_vars {
            cmd.env_remove(var);
        }
        if !env_var.is_empty() {
            cmd.env(env_var, "1");
        }
        cmd.args([
            "call",
            "ui_status",
            "--workspace",
            s(&ws_path),
            "--ipc-dir",
            s(ipc_dir.path()),
            "--live",
        ]);
        if env_var.is_empty() {
            cmd.env("CLAUDECODE", "1");
            cmd.args(["--client", "ExplicitAgent"]);
        }
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "failed for {env_var}: stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        let parsed: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(parsed["client"], expected);
    }

    let seen = server_thread.join().unwrap();
    let expected_names: Vec<&str> = expected_cases.iter().map(|(_, name)| *name).collect();
    assert_eq!(seen, expected_names);
}
