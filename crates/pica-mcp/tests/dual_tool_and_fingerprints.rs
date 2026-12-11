//! Integration tests for #505 Part 1 in `pica-mcp`:
//! - CST self-verifying `block_ref` (`#path~4char`) in `doc_outline`, `doc_read`,
//!   `doc_apply_edits`, and `doc_edit_section` (exact, auto-tracked move, `STALE_REF`,
//!   and coexistence with `expected_revision`)
//! - Compact dual-tool MCP facade (`tools/list`, `tools/call` for `pica`,
//!   `pica_batch` with `dry_run` + `atomic` rollback, `pica_guide`, and response
//!   character budget cap)
//! - `agent_from_env` / `clientInfo` auto attribution
//! - Multi-agent `concurrent_agents` collision alerts across sessions

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::io::Cursor;

use common::{fixture, fixture_with};
use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
use pica_mcp::{
    AGENT_ENV_FINGERPRINTS, DEFAULT_MAX_RESPONSE_CHARS, McpServer, ServerConfig, WriteMode,
    agent_from_env_lookup,
};
use pica_workspace::{WorkspaceConfig, WorkspaceSession};
use serde_json::{Value, json};

const SAMPLE_DOC: &str = "\
# Guide

Intro paragraph.

## Setup

Install dependencies here.

## Usage

Run the tool daily.
";

#[test]
fn outline_and_read_expose_block_refs_and_block_ref_edits_auto_track_moves() {
    let mut f = fixture(WriteMode::AutoApply, &[("guide.md", SAMPLE_DOC.as_bytes())]);

    let outline = f.ok("doc_outline", json!({ "path": "guide.md" }));
    let headings = outline["headings"].as_array().unwrap();
    assert_eq!(headings.len(), 3);
    let setup_heading_ref = headings[1]["block_ref"].as_str().unwrap().to_owned();
    assert!(setup_heading_ref.starts_with("#3~"), "{setup_heading_ref}");

    let blocks = outline["blocks"].as_array().unwrap();
    let usage_para_ref = blocks
        .iter()
        .find(|b| {
            b["excerpt"]
                .as_str()
                .unwrap()
                .contains("Run the tool daily.")
        })
        .unwrap()["block_ref"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(usage_para_ref.starts_with("#6~"), "{usage_para_ref}");

    // `doc_read` exposes `blocks` and supports reading a single block by `block_ref`.
    let single = f.ok(
        "doc_read",
        json!({ "path": "guide.md", "block_ref": usage_para_ref }),
    );
    assert_eq!(single["text"], "Run the tool daily.\n");
    assert_eq!(single["block_ref"], usage_para_ref);

    // Human edits the top of the document AND inserts a new paragraph above `## Setup`,
    // bumping the document revision and shifting block indices down by 1.
    let rel = f.server.workspace().resolve("guide.md").unwrap();
    let doc_id = f.server.workspace().find_open(&rel).unwrap();
    f.server
        .workspace_mut()
        .document_mut(doc_id)
        .unwrap()
        .commit(
            None,
            &Transaction::new(vec![TextEdit::insert(
                BufferOffset::new("# Guide\n\n".len()),
                "Human added preface.\n\n",
            )]),
            None,
            Timestamp::from_millis(10),
        )
        .unwrap();

    // Agent edits `usage_para_ref` (#6~xxxx) WITHOUT `expected_revision`:
    // auto-tracks to #7~xxxx cleanly!
    let edit_reply = f.ok(
        "doc_apply_edits",
        json!({
            "path": "guide.md",
            "edits": [{
                "block_ref": usage_para_ref,
                "position": "replace",
                "replacement": "Run the tool every morning."
            }]
        }),
    );
    assert_eq!(edit_reply["status"], "applied");
    let tracked = edit_reply["tracked_refs"].as_array().unwrap();
    assert_eq!(tracked.len(), 1);
    assert_eq!(tracked[0]["requested"], usage_para_ref);
    assert!(tracked[0]["resolved"].as_str().unwrap().starts_with("#7~"));
    assert!(f.text("guide.md").contains("Run the tool every morning.\n"));
    assert!(f.text("guide.md").contains("Human added preface."));

    // Agent also edits section by moved heading `block_ref` (`setup_heading_ref` moved #3 -> #4)!
    let sec_reply = f.ok(
        "doc_edit_section",
        json!({
            "path": "guide.md",
            "block_ref": setup_heading_ref,
            "mode": "append",
            "markdown": "Verify installation."
        }),
    );
    assert_eq!(sec_reply["status"], "applied");
    assert_eq!(sec_reply["tracked_refs"][0]["requested"], setup_heading_ref);
    assert!(
        sec_reply["tracked_refs"][0]["resolved"]
            .as_str()
            .unwrap()
            .starts_with("#4~")
    );
    assert!(f.text("guide.md").contains("Verify installation."));
}

#[test]
fn stale_block_ref_returns_structured_error_with_60_char_excerpt_and_coexists_with_revision() {
    let mut f = fixture(WriteMode::AutoApply, &[("doc.md", SAMPLE_DOC.as_bytes())]);
    let outline = f.ok("doc_outline", json!({ "path": "doc.md" }));
    let intro_ref = outline["blocks"][1]["block_ref"]
        .as_str()
        .unwrap()
        .to_owned();
    let rev1 = outline["revision"].as_u64().unwrap();

    // Update the intro paragraph via `block_ref` with a very long replacement (> 60 chars).
    let long_line = "This rewritten introduction is intentionally much longer than sixty characters with 中文🙂 text.";
    let ok = f.ok(
        "doc_apply_edits",
        json!({
            "path": "doc.md",
            "expected_revision": rev1,
            "edits": [{ "block_ref": intro_ref, "replacement": long_line }]
        }),
    );
    assert_eq!(ok["status"], "applied");

    // Reusing the old `intro_ref` now fails with `STALE_REF` and a <=60-char excerpt.
    let stale = f.fail(
        "doc_apply_edits",
        json!({
            "path": "doc.md",
            "edits": [{ "block_ref": intro_ref, "replacement": "Should fail" }]
        }),
    );
    assert_eq!(stale.code(), "STALE_REF");
    assert_eq!(stale.content["stale_ref"], true);
    assert_eq!(stale.content["requested_ref"], intro_ref);
    assert_eq!(stale.content["reason"], "content_changed");
    assert!(
        stale.content["current_ref"]
            .as_str()
            .unwrap()
            .starts_with("#2~")
    );
    let excerpt = stale.content["current_excerpt"].as_str().unwrap();
    assert!(
        excerpt.chars().count() <= 60,
        "excerpt too long: {excerpt:?}"
    );
    assert!(excerpt.ends_with('…'));
    assert!(
        !stale.content["suggested_action"]
            .as_str()
            .unwrap()
            .is_empty()
    );

    // Passing stale `expected_revision` alongside a fresh `block_ref` still enforces REVISION_CONFLICT.
    let fresh_ref = stale.content["current_ref"].as_str().unwrap().to_owned();
    let rev_conflict = f.fail(
        "doc_apply_edits",
        json!({
            "path": "doc.md",
            "expected_revision": rev1,
            "edits": [{ "block_ref": fresh_ref, "replacement": "Nope" }]
        }),
    );
    assert_eq!(rev_conflict.code(), "REVISION_CONFLICT");
}

#[test]
fn block_ref_supports_before_after_and_delete_positions() {
    let mut f = fixture(
        WriteMode::AutoApply,
        &[("n.md", b"# H\n\nMiddle.\n\nEnd.\n")],
    );
    let blocks = f.ok("doc_outline", json!({ "path": "n.md" }))["blocks"]
        .as_array()
        .unwrap()
        .clone();
    let mid_ref = blocks[1]["block_ref"].as_str().unwrap().to_owned();

    f.ok(
        "doc_apply_edits",
        json!({
            "path": "n.md",
            "edits": [{ "block_ref": mid_ref, "position": "before", "replacement": "Before middle." }]
        }),
    );
    assert_eq!(f.text("n.md"), "# H\n\nBefore middle.\n\nMiddle.\n\nEnd.\n");

    // Old `mid_ref` moved from #2 to #3 and still auto-tracks for `after`!
    let after_res = f.ok(
        "doc_apply_edits",
        json!({
            "path": "n.md",
            "edits": [{ "block_ref": mid_ref, "position": "after", "replacement": "After middle." }]
        }),
    );
    assert_eq!(after_res["tracked_refs"][0]["requested"], mid_ref);
    assert_eq!(
        f.text("n.md"),
        "# H\n\nBefore middle.\n\nMiddle.\n\nAfter middle.\n\nEnd.\n"
    );

    // Delete `Middle.` via the original `mid_ref` (auto-tracks to #3!).
    f.ok(
        "doc_apply_edits",
        json!({
            "path": "n.md",
            "edits": [{ "block_ref": mid_ref, "position": "delete" }]
        }),
    );
    assert!(!f.text("n.md").contains("\nMiddle.\n"));
    assert!(f.text("n.md").contains("Before middle."));
    assert!(f.text("n.md").contains("After middle."));
}

#[test]
fn dual_tool_mcp_list_guide_dry_run_and_40k_response_cap() {
    let mut f = fixture_with(
        ServerConfig {
            mode: WriteMode::AutoApply,
            max_response_chars: 600,
            ..ServerConfig::default()
        },
        &[
            ("doc.md", SAMPLE_DOC.as_bytes()),
            (
                "big.md",
                "中文段落 🙂 repeated text.\n".repeat(200).as_bytes(),
            ),
        ],
    );
    assert_eq!(
        ServerConfig::default().max_response_chars,
        DEFAULT_MAX_RESPONSE_CHARS
    );
    assert_eq!(DEFAULT_MAX_RESPONSE_CHARS, 40_000);

    // 1. Compact `tools/list` exposes exactly 3 tools with minimal schemas (< 4 KB).
    let list_resp = f.rpc("tools/list", json!({}));
    let tools = list_resp["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["pica", "pica_batch", "pica_guide"]);
    assert!(
        list_resp.to_string().len() < 4096,
        "tools/list schema must stay compact: {} bytes",
        list_resp.to_string().len()
    );

    // 2. `pica_guide` documents every available command on demand.
    let guide_resp = f.rpc(
        "tools/call",
        json!({ "name": "pica_guide", "arguments": { "command": "doc_apply_edits" } }),
    );
    assert_eq!(guide_resp["result"]["isError"], false);
    assert_eq!(
        guide_resp["result"]["structuredContent"]["supports_block_ref"],
        true
    );
    for cmd in f.server.available_commands() {
        let info = f.server.command_guide(Some(cmd)).unwrap();
        assert_ne!(
            info["summary"].as_str().unwrap(),
            "Pica control-plane command.",
            "missing guide entry for {cmd}"
        );
    }

    // 3. `tools/call` -> `pica` with `dry_run: true` previews diff without mutating disk!
    let outline_call = f.rpc(
        "tools/call",
        json!({
            "name": "pica",
            "arguments": { "command": "doc_outline", "args": { "path": "doc.md" } }
        }),
    );
    assert_eq!(outline_call["result"]["isError"], false);
    let rev = f.revision("doc.md");
    let dry_call = f.rpc(
        "tools/call",
        json!({
            "name": "pica",
            "arguments": {
                "command": "doc_edit_section",
                "args": {
                    "path": "doc.md",
                    "expected_revision": rev,
                    "section_slug": "setup",
                    "mode": "replace",
                    "markdown": "Dry-run preview text."
                },
                "dry_run": true,
                "atomic": true
            }
        }),
    );
    assert_eq!(dry_call["result"]["isError"], false);
    assert_eq!(dry_call["result"]["structuredContent"]["dry_run"], true);
    assert_eq!(dry_call["result"]["structuredContent"]["applied"], false);
    assert_eq!(f.text("doc.md"), SAMPLE_DOC);
    assert_eq!(f.read("doc.md"), SAMPLE_DOC.as_bytes());

    // 4. Response budget cap truncates oversized `doc_read` responses cleanly on UTF-8 boundaries.
    let capped = f.rpc(
        "tools/call",
        json!({
            "name": "pica",
            "arguments": { "command": "doc_read", "args": { "path": "big.md" } }
        }),
    );
    assert_eq!(capped["result"]["isError"], false);
    let text = capped["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        text.chars().count() <= 600,
        "response exceeded 600-char cap: {} chars",
        text.chars().count()
    );
    let structured = &capped["result"]["structuredContent"];
    assert_eq!(structured["truncated"], true);
    assert_eq!(structured["max_response_chars"], 600);
    assert!(structured["original_chars"].as_u64().unwrap() > 600);
    assert!(
        structured["notice"]
            .as_str()
            .unwrap()
            .contains("doc_outline")
    );
    assert_eq!(structured["path"], "big.md");
}

#[test]
fn pica_batch_dry_run_and_atomic_rollback_across_auto_apply_and_review_modes() {
    // 1. AutoApply mode: op 0 edits `a.md`, op 1 creates `new.md`, op 2 fails on missing file ->
    //    both `a.md` and `new.md` roll back completely!
    let mut f = fixture(WriteMode::AutoApply, &[("a.md", b"# A\n\nOriginal A.\n")]);
    let outline = f.ok("doc_outline", json!({ "path": "a.md" }));
    let para_ref = outline["blocks"][1]["block_ref"]
        .as_str()
        .unwrap()
        .to_owned();

    // Dry-run batch previews without mutating anything.
    let dry = f.rpc(
        "tools/call",
        json!({
            "name": "pica_batch",
            "arguments": {
                "dry_run": true,
                "atomic": true,
                "operations": [
                    {
                        "command": "doc_apply_edits",
                        "args": { "path": "a.md", "edits": [{ "block_ref": para_ref, "replacement": "Preview A." }] }
                    },
                    {
                        "command": "doc_create",
                        "args": { "path": "new.md", "content": "# New\n" }
                    }
                ]
            }
        }),
    );
    assert_eq!(dry["result"]["isError"], false);
    assert_eq!(dry["result"]["structuredContent"]["dry_run"], true);
    assert_eq!(f.text("a.md"), "# A\n\nOriginal A.\n");
    assert!(!f.root.join("new.md").exists());

    // Real atomic batch whose 3rd op fails -> ops 0 & 1 roll back cleanly!
    let failed = f.rpc(
        "tools/call",
        json!({
            "name": "pica_batch",
            "arguments": {
                "atomic": true,
                "operations": [
                    {
                        "command": "doc_apply_edits",
                        "args": { "path": "a.md", "edits": [{ "block_ref": para_ref, "replacement": "Mutated A." }] }
                    },
                    {
                        "command": "doc_create",
                        "args": { "path": "new.md", "content": "# New\n" }
                    },
                    {
                        "command": "doc_apply_edits",
                        "args": { "path": "missing.md", "edits": [{ "block_ref": para_ref, "replacement": "Fail." }] }
                    }
                ]
            }
        }),
    );
    assert_eq!(failed["result"]["isError"], true);
    let err = &failed["result"]["structuredContent"];
    assert_eq!(err["code"], "NOT_FOUND");
    assert_eq!(err["failed_index"], 2);
    assert_eq!(err["rolled_back"], true);
    assert_eq!(f.text("a.md"), "# A\n\nOriginal A.\n");
    assert_eq!(f.read("a.md"), b"# A\n\nOriginal A.\n");
    assert!(!f.root.join("new.md").exists());

    // 2. ReviewRequired mode: failed atomic batch discards pending proposals queued by earlier ops.
    let mut rev_f = fixture(WriteMode::ReviewRequired, &[("a.md", b"# A\n\nBody.\n")]);
    let p_ref = rev_f.ok("doc_outline", json!({ "path": "a.md" }))["blocks"][1]["block_ref"]
        .as_str()
        .unwrap()
        .to_owned();
    let rev_fail = rev_f.rpc(
        "tools/call",
        json!({
            "name": "pica_batch",
            "arguments": {
                "atomic": true,
                "operations": [
                    {
                        "command": "doc_apply_edits",
                        "args": { "path": "a.md", "edits": [{ "block_ref": p_ref, "replacement": "Proposed." }] }
                    },
                    {
                        "command": "doc_create",
                        "args": { "path": "a.md", "content": "already exists -> fail" }
                    }
                ]
            }
        }),
    );
    assert_eq!(rev_fail["result"]["isError"], true);
    assert_eq!(rev_fail["result"]["structuredContent"]["rolled_back"], true);
    assert_eq!(rev_f.server.proposals().count(), 0);
}

#[test]
fn stdio_serve_handles_initialize_tools_list_and_tools_call_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("note.md"), "# Hello\n\nWorld.\n").unwrap();
    let workspace = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).unwrap();
    let mut server = McpServer::new(
        workspace,
        ServerConfig {
            mode: WriteMode::AutoApply,
            ..ServerConfig::default()
        },
    );

    let input = format!(
        "{}\n{}\n{}\n",
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18", "clientInfo": { "name": "Claude Code" } } }),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }),
        json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "pica", "arguments": { "command": "doc_outline", "args": { "path": "note.md" } } } }),
    );
    let mut out = Vec::new();
    server
        .serve(Cursor::new(input.as_bytes()), &mut out)
        .unwrap();
    let lines: Vec<Value> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(server.client(), "Claude Code");
    assert_eq!(lines[1]["result"]["tools"].as_array().unwrap().len(), 3);
    assert_eq!(lines[2]["result"]["isError"], false);
    assert!(
        lines[2]["result"]["structuredContent"]["headings"][0]["block_ref"]
            .as_str()
            .unwrap()
            .starts_with("#1~")
    );
}

#[test]
fn multi_agent_collision_alerts_trigger_across_sessions_and_suppress_self_warnings() {
    // Test all 6 env var mappings deterministically via pure lookup.
    assert_eq!(AGENT_ENV_FINGERPRINTS.len(), 6);
    for (env_var, expected) in [
        ("CLAUDECODE", "Claude Code"),
        ("CODEX_SANDBOX", "Codex"),
        ("CURSOR_TRACE_ID", "Cursor"),
        ("GEMINI_CLI", "Gemini CLI"),
        ("OPENCODE", "OpenCode"),
        ("AIDER_MODEL", "Aider"),
    ] {
        assert_eq!(
            agent_from_env_lookup(|k| (k == env_var).then(|| "1".to_owned())),
            Some(expected)
        );
    }

    // Two distinct McpServer sessions opened over the SAME workspace root!
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("shared.md"), SAMPLE_DOC).unwrap();
    std::fs::write(dir.path().join("other.md"), "# Other\n\nSeparate.\n").unwrap();

    let ws1 = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).unwrap();
    let ws2 = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).unwrap();
    let mut server_claude = McpServer::new(
        ws1,
        ServerConfig {
            mode: WriteMode::AutoApply,
            ..ServerConfig::default()
        },
    );
    let mut server_codex = McpServer::new(
        ws2,
        ServerConfig {
            mode: WriteMode::AutoApply,
            ..ServerConfig::default()
        },
    );

    // Initialize each server with its own agent identity.
    for (srv, name) in [
        (&mut server_claude, "Claude Code"),
        (&mut server_codex, "Codex"),
    ] {
        let init = srv
            .handle_message(
                &json!({
                    "jsonrpc": "2.0", "id": 1, "method": "initialize",
                    "params": { "protocolVersion": "2025-06-18", "clientInfo": { "name": name } }
                })
                .to_string(),
            )
            .unwrap();
        let val: Value = serde_json::from_str(&init).unwrap();
        assert!(val.get("result").is_some());
    }

    // 1. Claude Code edits section "setup" of `shared.md` -> no concurrent_agents warning yet.
    let rev = server_claude
        .execute_command(
            "Claude Code",
            "doc_read",
            json!({ "path": "shared.md" }),
            None,
        )
        .unwrap()["revision"]
        .as_u64()
        .unwrap();
    let claude_edit = server_claude
        .execute_command(
            "Claude Code",
            "doc_edit_section",
            json!({
                "path": "shared.md",
                "expected_revision": rev,
                "section_slug": "setup",
                "mode": "append",
                "markdown": "Claude setup note."
            }),
            None,
        )
        .unwrap();
    assert!(claude_edit.get("concurrent_agents").is_none());

    // 2. Codex touches `other.md` -> different document, no collision warning.
    let codex_other = server_codex
        .execute_command("Codex", "doc_read", json!({ "path": "other.md" }), None)
        .unwrap();
    assert!(codex_other.get("concurrent_agents").is_none());

    // 3. Codex touches `shared.md` section "setup" via MCP `tools/call` ->
    //    receives structured `concurrent_agents` collision alert naming "Claude Code" with overlap "section"!
    let codex_resp: Value = serde_json::from_str(
        &server_codex
            .handle_message(
                &json!({
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "tools/call",
                    "params": {
                        "name": "pica",
                        "arguments": {
                            "command": "doc_read",
                            "args": { "path": "shared.md", "section_slug": "setup" }
                        }
                    }
                })
                .to_string(),
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(codex_resp["result"]["isError"], false);
    let warnings = codex_resp["result"]["structuredContent"]["concurrent_agents"]
        .as_array()
        .expect("expected concurrent_agents collision warning");
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0]["agent"], "Claude Code");
    assert_eq!(warnings[0]["doc_path"], "shared.md");
    assert_eq!(warnings[0]["target"], "setup");
    assert_eq!(warnings[0]["overlap"], "section");
    assert_eq!(warnings[0]["is_write"], true);
}
