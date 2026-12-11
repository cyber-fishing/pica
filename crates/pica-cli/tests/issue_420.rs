//! End-to-end verification tests for GitHub Issue #420:
//! - Background daemon lifecycle (`start|status|stop`) + 20x warm `search`/`outline` latency (< 50ms)
//! - Desktop live-first priority over warm daemon
//! - Unified `--dry-run` zero-mutation guarantees across all write commands & live buffers
//! - `pica watch --json --once --timeout` event stream
//! - AI semantic commands (`doc tags`, `doc context`, `doc metadata suggest`, `doc set-frontmatter`)

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::fs;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use common::{run, run_with_stdin, s, workspace};
use pica_cli::Outcome;
use pica_ipc::{ClientKind, Endpoint, Request, Response, SingleInstance};
use pica_mcp::{McpServer, ServerConfig, WriteMode};
use pica_workspace::{WorkspaceConfig, WorkspaceSession};
use serde_json::{Value, json};

fn tiny_png() -> Vec<u8> {
    vec![
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02, 0x08, 0x06, 0x00, 0x00, 0x00, 0x72,
        0xB6, 0x0D, 0x24, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x60,
        0x60, 0x60, 0xF8, 0x0F, 0x00, 0x01, 0x04, 0x01, 0x00, 0x5F, 0xE5, 0xC3, 0x4B, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ]
}

#[test]
fn daemon_start_status_stop_and_20x_warm_search_outline_under_50ms() {
    let ws_dir = tempfile::tempdir().unwrap();
    for i in 0..25 {
        let content = format!(
            "---\ntitle: Note {i}\ntags:\n  - architecture\n  - rust\n---\n\n# Note {i}\n\n## Overview\n\nThis note discusses lossless CST pipeline milestone {i} and #daemon-perf.\n\n## Details\n\nParagraph {i} with searchable token `warm_cache_hit_{i:02}`.\n"
        );
        fs::write(ws_dir.path().join(format!("note-{i:02}.md")), content).unwrap();
    }
    let ipc_dir = tempfile::tempdir().unwrap();
    let pica_bin = env!("CARGO_BIN_EXE_pica");
    let ws = s(ws_dir.path());
    let ipc = s(ipc_dir.path());

    // 1. Initially stopped.
    let status0 = run(&["daemon", "--ipc-dir", ipc, "--json", "status"]);
    assert_eq!(status0.result.unwrap(), Outcome::Success);
    let s0: Value = serde_json::from_str(&status0.stdout).unwrap();
    assert_eq!(s0["running"], false);

    // 2. Start detached daemon via real `pica` binary.
    let start_out = Command::new(pica_bin)
        .args([
            "daemon",
            "--ipc-dir",
            ipc,
            "--json",
            "start",
            "--workspace",
            ws,
        ])
        .output()
        .expect("spawn pica daemon start");
    assert!(
        start_out.status.success(),
        "daemon start failed: stderr={}",
        String::from_utf8_lossy(&start_out.stderr)
    );
    let started: Value = serde_json::from_slice(&start_out.stdout).unwrap();
    assert_eq!(started["running"], true);
    assert_eq!(started["started"], true);
    assert!(started["pid"].as_u64().unwrap_or(0) > 0);
    assert!(started["cached_documents"].as_u64().unwrap_or(0) >= 25);

    // Ensure cleanup even on panic.
    struct StopGuard<'a>(&'a str, &'a str);
    impl Drop for StopGuard<'_> {
        fn drop(&mut self) {
            let _ = Command::new(self.0)
                .args(["daemon", "--ipc-dir", self.1, "--json", "stop"])
                .output();
        }
    }
    let _guard = StopGuard(pica_bin, ipc);

    // 3. `pica status --json` sees daemon running while desktop is offline.
    let status = run(&["status", "--workspace", ws, "--ipc-dir", ipc, "--json"]);
    assert_eq!(status.result.unwrap(), Outcome::Success);
    let st: Value = serde_json::from_str(&status.stdout).unwrap();
    assert_eq!(st["live"], false);
    assert_eq!(st["daemon_running"], true);

    // 4. 20 consecutive `pica doc search` calls routed to warm daemon: average < 50ms!
    let t_search = Instant::now();
    for i in 0..20 {
        let query = format!("warm_cache_hit_{:02}", i % 25);
        let r = run(&[
            "doc",
            "--workspace",
            ws,
            "--ipc-dir",
            ipc,
            "--json",
            "search",
            &query,
        ]);
        assert_eq!(r.result.unwrap(), Outcome::Success);
        let val: Value = serde_json::from_str(&r.stdout).unwrap();
        assert_eq!(val["cached"], true, "expected warm daemon hit: {val}");
        assert_eq!(val["hits"].as_array().unwrap().len(), 1);
    }
    let avg_search_ms = t_search.elapsed().as_secs_f64() * 1000.0 / 20.0;
    assert!(
        avg_search_ms < 50.0,
        "20x warm daemon search averaged {avg_search_ms:.2}ms (expected < 50ms)"
    );

    // 5. 20 consecutive `pica doc outline` calls routed to warm daemon: average < 50ms!
    let t_outline = Instant::now();
    for i in 0..20 {
        let path = format!("note-{:02}.md", i % 25);
        let r = run(&[
            "doc",
            "--workspace",
            ws,
            "--ipc-dir",
            ipc,
            "--json",
            "outline",
            &path,
        ]);
        assert_eq!(r.result.unwrap(), Outcome::Success);
        let val: Value = serde_json::from_str(&r.stdout).unwrap();
        assert_eq!(val["cached"], true, "expected warm daemon hit: {val}");
        assert_eq!(val["headings"].as_array().unwrap().len(), 3);
    }
    let avg_outline_ms = t_outline.elapsed().as_secs_f64() * 1000.0 / 20.0;
    assert!(
        avg_outline_ms < 50.0,
        "20x warm daemon outline averaged {avg_outline_ms:.2}ms (expected < 50ms)"
    );

    // 6. Desktop priority: if desktop owns `desktop.sock`, CLI hits desktop first!
    let desktop_ep = Endpoint::new(ipc_dir.path().to_path_buf());
    let desktop_listener = SingleInstance::acquire(desktop_ep).unwrap().unwrap();
    let ws_canon = fs::canonicalize(ws_dir.path()).unwrap();
    let desktop_thread = thread::spawn(move || {
        let mut conn = loop {
            if let Some(pending) = desktop_listener.try_accept_pending().unwrap() {
                break pending.handshake().unwrap();
            }
            thread::sleep(Duration::from_millis(2));
        };
        assert_eq!(conn.kind(), ClientKind::Cli);
        let req = conn.receive().unwrap().unwrap();
        assert!(matches!(req, Request::Command { ref command, .. } if command == "doc_read"));
        conn.respond(&Response::CommandResult {
            data: json!({
                "path": "note-00.md",
                "revision": 77,
                "text": "# From Desktop RAM\n",
                "workspace": ws_canon.display().to_string(),
            }),
        })
        .unwrap();
    });

    let read_live = run(&[
        "doc",
        "--workspace",
        ws,
        "--ipc-dir",
        ipc,
        "--json",
        "read",
        "note-00.md",
    ]);
    assert_eq!(read_live.result.unwrap(), Outcome::Success);
    let live_val: Value = serde_json::from_str(&read_live.stdout).unwrap();
    assert_eq!(live_val["text"], "# From Desktop RAM\n");
    desktop_thread.join().unwrap();

    // 7. Stop daemon cleanly and confirm status reports stopped.
    let stop = run(&["daemon", "--ipc-dir", ipc, "--json", "stop"]);
    assert_eq!(stop.result.unwrap(), Outcome::Success);
    let stopped: Value = serde_json::from_str(&stop.stdout).unwrap();
    assert_eq!(stopped["stopped"], true);
    assert_eq!(stopped["was_running"], true);

    let status_after = run(&["daemon", "--ipc-dir", ipc, "--json", "status"]);
    assert_eq!(status_after.result.unwrap(), Outcome::Success);
    let sa: Value = serde_json::from_str(&status_after.stdout).unwrap();
    assert_eq!(sa["running"], false);
}

#[test]
fn unified_dry_run_guarantees_zero_mutation_across_all_write_commands() {
    let initial_guide = "---\ntitle: Guide\n---\n\n# Guide\n\n## Intro\n\nOriginal body.\n\n## Link\n\nSee [other](other.md).\n";
    let initial_other = "# Other\n\nBack to [guide](guide.md).\n";
    let unformatted = "# Title\n\n* item 1\n* item 2\n\n\n\nTrailing\n";
    let dir = workspace(&[
        ("guide.md", initial_guide.as_bytes()),
        ("other.md", initial_other.as_bytes()),
        ("messy.md", unformatted.as_bytes()),
    ]);
    fs::create_dir_all(dir.path().join("empty_folder")).unwrap();
    let ipc_dir = tempfile::tempdir().unwrap();
    let cfg_dir = tempfile::tempdir().unwrap();
    let ws = s(dir.path());
    let ipc = s(ipc_dir.path());

    // 1. `pica doc create --dry-run`
    let r = run(&[
        "doc",
        "--workspace",
        ws,
        "--ipc-dir",
        ipc,
        "--headless",
        "--json",
        "create",
        "brand_new.md",
        "--content",
        "# Brand New\n",
        "--dry-run",
    ]);
    assert_eq!(r.result.unwrap(), Outcome::Success);
    let v: Value = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(v["dry_run"], true);
    assert_eq!(v["applied"], false);
    assert!(!dir.path().join("brand_new.md").exists());

    // 2. `pica doc edit-section --dry-run`
    let r = run(&[
        "doc",
        "--workspace",
        ws,
        "--ipc-dir",
        ipc,
        "--headless",
        "--json",
        "edit-section",
        "guide.md",
        "--section",
        "intro",
        "--op",
        "replace",
        "--markdown",
        "Replaced body.\n",
        "--dry-run",
    ]);
    assert_eq!(r.result.unwrap(), Outcome::Success);
    let v: Value = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(v["dry_run"], true);
    assert!(!v["hunks"].as_array().unwrap().is_empty());
    assert_eq!(
        fs::read_to_string(dir.path().join("guide.md")).unwrap(),
        initial_guide
    );

    // 3. `pica doc insert --dry-run`, `replace --dry-run`, `delete --dry-run`, `edit --dry-run`
    let r = run(&[
        "doc",
        "--workspace",
        ws,
        "--ipc-dir",
        ipc,
        "--headless",
        "--json",
        "insert",
        "guide.md",
        "--line",
        "7",
        "--text",
        "Inserted line\n",
        "--dry-run",
    ]);
    assert_eq!(r.result.unwrap(), Outcome::Success);
    assert_eq!(
        serde_json::from_str::<Value>(&r.stdout).unwrap()["dry_run"],
        true
    );

    let r = run_with_stdin(
        &[
            "doc",
            "--workspace",
            ws,
            "--ipc-dir",
            ipc,
            "--headless",
            "--json",
            "replace",
            "guide.md",
            "--start",
            "0",
            "--end",
            "3",
            "--stdin",
            "--dry-run",
        ],
        "---",
    );
    assert_eq!(r.result.unwrap(), Outcome::Success);
    assert_eq!(
        serde_json::from_str::<Value>(&r.stdout).unwrap()["dry_run"],
        true
    );

    let r = run(&[
        "doc",
        "--workspace",
        ws,
        "--ipc-dir",
        ipc,
        "--headless",
        "--json",
        "delete",
        "guide.md",
        "--start",
        "0",
        "--end",
        "4",
        "--dry-run",
    ]);
    assert_eq!(r.result.unwrap(), Outcome::Success);
    assert_eq!(
        serde_json::from_str::<Value>(&r.stdout).unwrap()["dry_run"],
        true
    );

    let r = run(&[
        "doc",
        "--workspace",
        ws,
        "--ipc-dir",
        ipc,
        "--headless",
        "--json",
        "edit",
        "guide.md",
        "--edits-json",
        r#"[{"range":{"start":0,"end":3},"replacement":"---"}]"#,
        "--dry-run",
    ]);
    assert_eq!(r.result.unwrap(), Outcome::Success);
    assert_eq!(
        serde_json::from_str::<Value>(&r.stdout).unwrap()["dry_run"],
        true
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("guide.md")).unwrap(),
        initial_guide
    );

    // 4. `pica doc set-frontmatter --title --summary --tags --dry-run`
    let r = run(&[
        "doc",
        "--workspace",
        ws,
        "--ipc-dir",
        ipc,
        "--headless",
        "--json",
        "set-frontmatter",
        "guide.md",
        "--title",
        "Updated Guide",
        "--summary",
        "Short summary.",
        "--tags",
        "rust,cli",
        "--dry-run",
    ]);
    assert_eq!(r.result.unwrap(), Outcome::Success);
    let v: Value = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(v["dry_run"], true);
    assert!(
        v["hunks"][0]["after"]
            .as_str()
            .unwrap()
            .contains("Updated Guide")
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("guide.md")).unwrap(),
        initial_guide
    );

    // 5. `pica doc rename` (and alias `move`) `--dry-run`
    let r = run(&[
        "doc",
        "--workspace",
        ws,
        "--ipc-dir",
        ipc,
        "--headless",
        "--json",
        "move",
        "guide.md",
        "manual.md",
        "--dry-run",
    ]);
    assert_eq!(r.result.unwrap(), Outcome::Success);
    let v: Value = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(v["dry_run"], true);
    assert!(dir.path().join("guide.md").exists());
    assert!(!dir.path().join("manual.md").exists());
    assert_eq!(
        fs::read_to_string(dir.path().join("other.md")).unwrap(),
        initial_other
    );

    // 6. `pica format --dry-run --json`
    let r = run(&[
        "format",
        "--workspace",
        ws,
        "--dry-run",
        "--json",
        "messy.md",
    ]);
    assert_eq!(r.result.unwrap(), Outcome::Success);
    let v: Value = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(v["dry_run"], true);
    assert_eq!(v["write"], false);
    assert_eq!(
        fs::read_to_string(dir.path().join("messy.md")).unwrap(),
        unformatted
    );

    // 7. `pica clean --dry-run --json`
    let r = run(&["clean", "--workspace", ws, "--dry-run", "--json"]);
    assert_eq!(r.result.unwrap(), Outcome::Success);
    let v: Value = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(v["dry_run"], true);
    assert!(dir.path().join("empty_folder").is_dir());

    // 8. `pica style set --dry-run --json`
    let r = run(&[
        "style",
        "--config-dir",
        s(cfg_dir.path()),
        "--ipc-dir",
        ipc,
        "--dry-run",
        "--json",
        "set",
        "accent",
        "coral",
    ]);
    assert_eq!(r.result.unwrap(), Outcome::Success);
    let v: Value = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(v["dry_run"], true);
    assert_eq!(v["saved"], false);
    assert!(!cfg_dir.path().join("settings.toml").exists());

    // 9. Verify zero in-memory buffer & proposal mutation in live McpServer under dry_run!
    let session = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).unwrap();
    let mut mcp = McpServer::new(
        session,
        ServerConfig {
            mode: WriteMode::ReviewRequired,
            ..ServerConfig::default()
        },
    );
    mcp.enable_live();
    let read = mcp
        .execute_command("agent", "doc_read", json!({ "path": "guide.md" }), None)
        .unwrap();
    let rev = read["revision"].as_u64().unwrap();
    let preview = mcp
        .execute_command(
            "agent",
            "doc_edit_section",
            json!({
                "path": "guide.md",
                "expected_revision": rev,
                "section_slug": "intro",
                "mode": "replace",
                "markdown": "Preview only.\n",
                "dry_run": true,
            }),
            None,
        )
        .unwrap();
    assert_eq!(preview["dry_run"], true);
    assert_eq!(preview["applied"], false);
    assert_eq!(mcp.proposals().count(), 0);
    let read_after = mcp
        .execute_command("agent", "doc_read", json!({ "path": "guide.md" }), None)
        .unwrap();
    assert_eq!(read_after["revision"], rev);
    assert_eq!(read_after["text"], initial_guide);
}

#[test]
fn ai_semantic_commands_tags_context_metadata_suggest_and_set_frontmatter() {
    let dir = workspace(&[
        (
            "arch.md",
            b"---\ntitle: Architecture Overview\ntags:\n  - architecture\n  - rust\n---\n\n# Architecture Overview\n\nIntro prose with #architecture and #area/ipc and CJK #\xe6\x9e\xb6\xe6\x9e\x84.\n\nCode block must not count as tags:\n\n```rust\n// #fake-code-tag\n```\n\nInline `#fake-inline-tag`, [link](https://example.com/#anchor), and issue #123 are ignored.\n",
        ),
        (
            "guide.md",
            b"---\ntags: \"rust, cli-design\"\n---\n\n# CLI Guide\n\n## Setup\n\nSetup paragraph before diagram.\n\n![Diagram](img/diagram.png)\n\nExplanation after diagram.\n\n## Usage\n\nUsage steps.\n",
        ),
        (
            "draft.md",
            b"# Building a Rust Architecture CLI\n\nThis document explains how our Rust architecture and IPC daemon speed up CLI workflows.\n\nWith inline tag #workflow.\n",
        ),
    ]);
    fs::create_dir_all(dir.path().join("img")).unwrap();
    fs::write(dir.path().join("img/diagram.png"), tiny_png()).unwrap();
    let ipc_dir = tempfile::tempdir().unwrap();
    let ws = s(dir.path());
    let ipc = s(ipc_dir.path());

    // 1. `pica doc tags --json`
    let tags_run = run(&[
        "doc",
        "--workspace",
        ws,
        "--ipc-dir",
        ipc,
        "--headless",
        "--json",
        "tags",
    ]);
    assert_eq!(tags_run.result.unwrap(), Outcome::Success);
    let tags_json: Value = serde_json::from_str(&tags_run.stdout).unwrap();
    let tag_names: Vec<&str> = tags_json["tags"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["tag"].as_str())
        .collect();
    assert!(tag_names.contains(&"architecture"), "{tag_names:?}");
    assert!(tag_names.contains(&"rust"), "{tag_names:?}");
    assert!(tag_names.contains(&"area/ipc"), "{tag_names:?}");
    assert!(tag_names.contains(&"cli-design"), "{tag_names:?}");
    assert!(tag_names.contains(&"架构"), "{tag_names:?}");
    assert!(!tag_names.contains(&"fake-code-tag"), "{tag_names:?}");
    assert!(!tag_names.contains(&"fake-inline-tag"), "{tag_names:?}");
    assert!(!tag_names.contains(&"anchor"), "{tag_names:?}");
    assert!(!tag_names.contains(&"123"), "{tag_names:?}");

    // 2. `pica doc context guide.md --section setup --json` (exact reading order!)
    let ctx_run = run(&[
        "doc",
        "--workspace",
        ws,
        "--ipc-dir",
        ipc,
        "--headless",
        "--json",
        "context",
        "guide.md",
        "--section",
        "setup",
    ]);
    assert_eq!(ctx_run.result.unwrap(), Outcome::Success);
    let ctx: Value = serde_json::from_str(&ctx_run.stdout).unwrap();
    assert_eq!(ctx["active_section"]["slug"], "setup");
    assert_eq!(ctx["surrounding"]["next_section"]["slug"], "usage");
    assert_eq!(ctx["image_count"], 1);
    let segments = ctx["segments"].as_array().unwrap();
    let kinds: Vec<&str> = segments
        .iter()
        .filter_map(|seg| seg["kind"].as_str())
        .collect();
    assert_eq!(kinds, vec!["text", "image", "text"]);
    assert_eq!(segments[1]["resolved_path"], "img/diagram.png");
    assert_eq!(segments[1]["mime"], "image/png");
    assert_eq!(segments[1]["width"], 2);
    assert_eq!(segments[1]["height"], 2);

    // Also test `--line` resolution.
    let ctx_line = run(&[
        "doc",
        "--workspace",
        ws,
        "--ipc-dir",
        ipc,
        "--headless",
        "--json",
        "context",
        "guide.md",
        "--line",
        "15",
    ]);
    assert_eq!(ctx_line.result.unwrap(), Outcome::Success);
    let ctx_l: Value = serde_json::from_str(&ctx_line.stdout).unwrap();
    assert_eq!(ctx_l["active_section"]["slug"], "usage");

    // 3. `pica doc metadata suggest draft.md --json` reuses workspace tags!
    let suggest_run = run(&[
        "doc",
        "--workspace",
        ws,
        "--ipc-dir",
        ipc,
        "--headless",
        "--json",
        "metadata",
        "suggest",
        "draft.md",
    ]);
    assert_eq!(suggest_run.result.unwrap(), Outcome::Success);
    let sug: Value = serde_json::from_str(&suggest_run.stdout).unwrap();
    assert_eq!(
        sug["suggestions"]["title"],
        "Building a Rust Architecture CLI"
    );
    assert!(
        sug["suggestions"]["summary"]
            .as_str()
            .unwrap()
            .contains("Rust architecture")
    );
    let suggested_tags: Vec<&str> = sug["suggestions"]["tags"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(suggested_tags.contains(&"workflow"), "{suggested_tags:?}");
    assert!(
        suggested_tags.contains(&"architecture"),
        "{suggested_tags:?}"
    );
    assert!(suggested_tags.contains(&"rust"), "{suggested_tags:?}");

    // 4. `pica doc set-frontmatter` with ergonomic `--title`, `--summary`, `--tags`!
    let apply_fm = run(&[
        "doc",
        "--workspace",
        ws,
        "--ipc-dir",
        ipc,
        "--headless",
        "--json",
        "set-frontmatter",
        "draft.md",
        "--title",
        "Building a Rust Architecture CLI",
        "--summary",
        "How Pica's daemon accelerates CLI workflows.",
        "--tags",
        "architecture,rust,workflow",
    ]);
    assert_eq!(apply_fm.result.unwrap(), Outcome::Success);
    let updated = fs::read_to_string(dir.path().join("draft.md")).unwrap();
    assert!(updated.contains("Building a Rust Architecture CLI"));
    assert!(updated.contains("How Pica's daemon accelerates CLI workflows."));
    assert!(updated.contains("architecture"));
    assert!(updated.contains("# Building a Rust Architecture CLI"));
    // Also verify lossless round-trip via `pica doc frontmatter --json`.
    let fm_read = run(&[
        "doc",
        "--workspace",
        ws,
        "--ipc-dir",
        ipc,
        "--headless",
        "--json",
        "frontmatter",
        "draft.md",
    ]);
    assert_eq!(fm_read.result.unwrap(), Outcome::Success);
    let fm_val: Value = serde_json::from_str(&fm_read.stdout).unwrap();
    assert_eq!(
        fm_val["frontmatter"]["summary"],
        "How Pica's daemon accelerates CLI workflows."
    );
}

#[test]
fn watch_streams_ndjson_file_change_event_with_once_and_timeout() {
    let dir = workspace(&[("note.md", b"# Initial\n")]);
    let ipc_dir = tempfile::tempdir().unwrap();
    let ws_path = dir.path().to_path_buf();
    let ipc_path = ipc_dir.path().to_path_buf();

    // Writer thread touches a file shortly after `pica watch` starts.
    let writer = thread::spawn({
        let ws_path = ws_path.clone();
        move || {
            thread::sleep(Duration::from_millis(250));
            fs::write(ws_path.join("note.md"), "# Updated by watch test\n").unwrap();
        }
    });

    let r = run(&[
        "watch",
        "--workspace",
        s(&ws_path),
        "--ipc-dir",
        s(&ipc_path),
        "--json",
        "--once",
        "--timeout",
        "5",
        "--interval-ms",
        "50",
    ]);
    writer.join().unwrap();
    assert_eq!(r.result.unwrap(), Outcome::Success);
    let first_line = r.stdout.lines().next().expect("expected one NDJSON event");
    let ev: Value = serde_json::from_str(first_line).unwrap();
    assert!(
        matches!(
            ev["event"].as_str(),
            Some("file_changed" | "workspace_rescan")
        ),
        "unexpected event: {ev}"
    );
    assert!(ev["timestamp_ms"].as_u64().unwrap_or(0) > 0);
}

#[test]
fn daemon_and_headless_outline_and_structured_search_match_field_for_field() {
    let long_prefix = "prefix ".repeat(40);
    let note_body = format!(
        "---\ntitle: Parity Note\n---\n\n# 架构总览\n\n## 图表节\n\n{long_prefix}needle_token_中文🙂 suffix text.\n\n![Architecture Diagram](img/diagram.png)\n\n<img src=\"img/diagram.png\" alt=\"HTML图\" />\n\n### 子节\n\nAnother needle_token_中文🙂 inside subsection.\n"
    );
    let dir = workspace(&[("parity.md", note_body.as_bytes())]);
    fs::create_dir_all(dir.path().join("img")).unwrap();
    fs::write(dir.path().join("img/diagram.png"), tiny_png()).unwrap();
    let ipc_dir = tempfile::tempdir().unwrap();
    let pica_bin = env!("CARGO_BIN_EXE_pica");
    let ws = s(dir.path());
    let ipc = s(ipc_dir.path());

    // Start warm daemon against this workspace.
    let start_out = Command::new(pica_bin)
        .args([
            "daemon",
            "--ipc-dir",
            ipc,
            "--json",
            "start",
            "--workspace",
            ws,
        ])
        .output()
        .expect("spawn pica daemon start");
    assert!(
        start_out.status.success(),
        "daemon start failed: {}",
        String::from_utf8_lossy(&start_out.stderr)
    );
    struct StopGuard<'a>(&'a str, &'a str);
    impl Drop for StopGuard<'_> {
        fn drop(&mut self) {
            let _ = Command::new(self.0)
                .args(["daemon", "--ipc-dir", self.1, "--json", "stop"])
                .output();
        }
    }
    let _guard = StopGuard(pica_bin, ipc);

    // 1. Compare `pica doc outline parity.md --json` between daemon and headless.
    let daemon_outline = run(&[
        "doc",
        "--workspace",
        ws,
        "--ipc-dir",
        ipc,
        "--json",
        "outline",
        "parity.md",
    ]);
    assert_eq!(daemon_outline.result.unwrap(), Outcome::Success);
    let mut daemon_outline_json: Value = serde_json::from_str(&daemon_outline.stdout).unwrap();
    assert_eq!(daemon_outline_json["cached"], true);
    daemon_outline_json
        .as_object_mut()
        .unwrap()
        .remove("cached");

    let headless_outline = run(&[
        "doc",
        "--workspace",
        ws,
        "--ipc-dir",
        ipc,
        "--headless",
        "--json",
        "outline",
        "parity.md",
    ]);
    assert_eq!(headless_outline.result.unwrap(), Outcome::Success);
    let headless_outline_json: Value = serde_json::from_str(&headless_outline.stdout).unwrap();

    assert_eq!(daemon_outline_json["path"], headless_outline_json["path"]);
    assert_eq!(
        daemon_outline_json["headings"], headless_outline_json["headings"],
        "daemon and headless doc_outline headings must match field-for-field"
    );
    assert_eq!(
        daemon_outline_json["blocks"], headless_outline_json["blocks"],
        "daemon and headless doc_outline blocks must match field-for-field"
    );
    assert!(daemon_outline_json["revision"].as_u64().unwrap_or(0) >= 1);

    // 2. Compare `pica doc search needle_token_中文🙂 --json` between daemon and headless.
    let daemon_search = run(&[
        "doc",
        "--workspace",
        ws,
        "--ipc-dir",
        ipc,
        "--json",
        "search",
        "needle_token_中文🙂",
    ]);
    assert_eq!(daemon_search.result.unwrap(), Outcome::Success);
    let mut daemon_search_json: Value = serde_json::from_str(&daemon_search.stdout).unwrap();
    assert_eq!(daemon_search_json["cached"], true);
    daemon_search_json.as_object_mut().unwrap().remove("cached");

    let headless_search = run(&[
        "doc",
        "--workspace",
        ws,
        "--ipc-dir",
        ipc,
        "--headless",
        "--json",
        "search",
        "needle_token_中文🙂",
    ]);
    assert_eq!(headless_search.result.unwrap(), Outcome::Success);
    let headless_search_json: Value = serde_json::from_str(&headless_search.stdout).unwrap();

    assert_eq!(
        daemon_search_json, headless_search_json,
        "daemon and headless workspace_search_structured must match field-for-field"
    );
    // Confirm both Markdown image and HTML <img> were enriched identically.
    let first_hit_images = daemon_search_json["hits"][0]["section_images"]
        .as_array()
        .unwrap();
    assert_eq!(first_hit_images.len(), 2, "{first_hit_images:?}");
    assert_eq!(first_hit_images[0]["resolved_path"], "img/diagram.png");
    assert_eq!(first_hit_images[0]["mime"], "image/png");
    assert_eq!(first_hit_images[1]["alt"], "HTML图");
}
