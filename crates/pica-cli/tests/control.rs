//! End-to-end tests for the `pica` CLI control plane (`status`, `open`, `ui`,
//! `doc`, `proposal`, `call`), covering both headless CST execution and real
//! Unix-socket live IPC round-trips.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod common;

use std::fs;
use std::thread;

use common::{run, run_with_stdin, s, workspace};
use pica_cli::Outcome;
use pica_ipc::{ClientKind, Endpoint, Request, Response, SingleInstance};
use pica_mcp::{McpServer, ServerConfig, WriteMode};
use pica_workspace::{WorkspaceConfig, WorkspaceSession};
use serde_json::{Value, json};

#[test]
fn status_reports_offline_cleanly_when_desktop_is_not_running() {
    let dir = workspace(&[("note.md", b"# Hello\n")]);
    let ipc_dir = tempfile::tempdir().unwrap();
    let r = run(&[
        "status",
        "--workspace",
        s(dir.path()),
        "--ipc-dir",
        s(ipc_dir.path()),
        "--json",
    ]);
    assert_eq!(r.result.unwrap(), Outcome::Success);
    let parsed: Value = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(parsed["live"], Value::Bool(false));
}

#[test]
fn doc_headless_full_cst_workflow_read_outline_edit_section_frontmatter_and_rename() {
    let dir = workspace(&[
        (
            "guide.md",
            b"---\ntitle: Guide\n---\n\n# Guide\n\n## Setup\n\nOld instructions.\n\n## Usage\n\nSee [other](other.md).\n",
        ),
        ("other.md", b"# Other\n\nLink back to [guide](guide.md).\n"),
    ]);
    let ipc_dir = tempfile::tempdir().unwrap();
    let ws = s(dir.path());
    let ipc = s(ipc_dir.path());

    // 1. List files
    let list = run(&["doc", "--workspace", ws, "--ipc-dir", ipc, "--json", "list"]);
    assert_eq!(list.result.unwrap(), Outcome::Success);
    let list_json: Value = serde_json::from_str(&list.stdout).unwrap();
    assert!(list_json["entries"].as_array().unwrap().len() >= 2);

    // 2. Read + capture opaque revision
    let read = run(&[
        "doc",
        "--workspace",
        ws,
        "--ipc-dir",
        ipc,
        "--json",
        "read",
        "guide.md",
    ]);
    assert_eq!(read.result.unwrap(), Outcome::Success);
    let read_json: Value = serde_json::from_str(&read.stdout).unwrap();
    let rev = read_json["revision"].as_u64().unwrap();
    assert!(
        read_json["text"]
            .as_str()
            .unwrap()
            .contains("Old instructions.")
    );

    // 3. Outline
    let outline = run(&[
        "doc",
        "--workspace",
        ws,
        "--ipc-dir",
        ipc,
        "--json",
        "outline",
        "guide.md",
    ]);
    assert_eq!(outline.result.unwrap(), Outcome::Success);
    let outline_json: Value = serde_json::from_str(&outline.stdout).unwrap();
    let slugs: Vec<&str> = outline_json["headings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|h| h["slug"].as_str())
        .collect();
    assert!(slugs.contains(&"setup"), "{slugs:?}");

    // 4. Edit section via stdin
    let edit = run_with_stdin(
        &[
            "doc",
            "--workspace",
            ws,
            "--ipc-dir",
            ipc,
            "--json",
            "edit-section",
            "guide.md",
            "--revision",
            &rev.to_string(),
            "--section",
            "setup",
            "--op",
            "replace",
            "--stdin",
        ],
        "New lossless instructions.\n",
    );
    assert_eq!(edit.result.unwrap(), Outcome::Success);
    let edit_json: Value = serde_json::from_str(&edit.stdout).unwrap();
    let rev2 = edit_json["revision"].as_u64().unwrap();
    assert_ne!(rev2, rev);
    let disk_after_edit = fs::read_to_string(dir.path().join("guide.md")).unwrap();
    assert!(disk_after_edit.contains("New lossless instructions."));
    assert!(!disk_after_edit.contains("Old instructions."));
    assert!(disk_after_edit.contains("## Usage"));

    // 5. Patch frontmatter (in one-shot headless mode, omitted --revision resolves fresh disk revision;
    //    stale explicit --revision is still rejected with REVISION_CONFLICT!)
    let stale_fm = run(&[
        "doc",
        "--workspace",
        ws,
        "--ipc-dir",
        ipc,
        "--json",
        "set-frontmatter",
        "guide.md",
        "--revision",
        "999",
        "--patch-json",
        r#"{"status":"stale"}"#,
    ]);
    assert!(stale_fm.result.is_err(), "stale revision must be rejected");
    let fm = run(&[
        "doc",
        "--workspace",
        ws,
        "--ipc-dir",
        ipc,
        "--json",
        "set-frontmatter",
        "guide.md",
        "--patch-json",
        r#"{"status":"published"}"#,
    ]);
    assert_eq!(fm.result.unwrap(), Outcome::Success);
    let _ = rev2;
    let disk_after_fm = fs::read_to_string(dir.path().join("guide.md")).unwrap();
    assert!(
        disk_after_fm.contains("status: published"),
        "{disk_after_fm}"
    );

    // 6. Create new note via --content
    let create = run(&[
        "doc",
        "--workspace",
        ws,
        "--ipc-dir",
        ipc,
        "--json",
        "create",
        "notes/new.md",
        "--content",
        "# New Note\n",
    ]);
    assert_eq!(create.result.unwrap(), Outcome::Success);
    assert!(dir.path().join("notes/new.md").exists());

    // 7. Rename and rewrite backlinks automatically
    let rename = run(&[
        "doc",
        "--workspace",
        ws,
        "--ipc-dir",
        ipc,
        "--json",
        "rename",
        "guide.md",
        "manual.md",
    ]);
    assert_eq!(rename.result.unwrap(), Outcome::Success);
    assert!(!dir.path().join("guide.md").exists());
    assert!(dir.path().join("manual.md").exists());
    let other_after = fs::read_to_string(dir.path().join("other.md")).unwrap();
    assert!(
        other_after.contains("(manual.md)"),
        "expected rewritten backlink: {other_after}"
    );
}

#[test]
fn live_flag_refuses_headless_fallback_when_desktop_is_offline() {
    let dir = workspace(&[("a.md", b"# A\n")]);
    let ipc_dir = tempfile::tempdir().unwrap();
    let r = run(&[
        "doc",
        "--workspace",
        s(dir.path()),
        "--ipc-dir",
        s(ipc_dir.path()),
        "--live",
        "read",
        "a.md",
    ]);
    assert!(r.result.is_err(), "expected IPC error under --live");
}

#[test]
fn read_only_mode_blocks_writes_in_headless_mode() {
    let dir = workspace(&[("a.md", b"# A\n")]);
    let ipc_dir = tempfile::tempdir().unwrap();
    let r = run(&[
        "doc",
        "--workspace",
        s(dir.path()),
        "--ipc-dir",
        s(ipc_dir.path()),
        "--headless",
        "--mode",
        "read-only",
        "create",
        "b.md",
        "--content",
        "# B\n",
    ]);
    assert!(r.result.is_err());
    assert!(!dir.path().join("b.md").exists());
}

#[cfg(unix)]
#[test]
fn live_ipc_socket_round_trip_serves_status_and_in_memory_document_reads() {
    let dir = workspace(&[("live.md", b"# Disk Version\n")]);
    let ipc_dir = tempfile::tempdir().unwrap();
    let endpoint = Endpoint::new(ipc_dir.path().to_path_buf());
    let listener = SingleInstance::acquire(endpoint).unwrap().unwrap();
    let ws_path = dir.path().to_path_buf();

    // Simulate a running desktop process holding unsaved in-memory edits in ONE WorkspaceSession.
    let server_thread = thread::spawn(move || {
        let session = WorkspaceSession::open(&ws_path, WorkspaceConfig::default()).unwrap();
        let mut mcp = McpServer::new(
            session,
            ServerConfig {
                mode: WriteMode::AutoApply,
                ..ServerConfig::default()
            },
        );
        mcp.enable_live();
        // Open and mutate `live.md` in memory ONLY (not saved to disk) to prove CLI reads live RAM.
        let rel = mcp.workspace().resolve("live.md").unwrap();
        let id = mcp.workspace_mut().open_document(&rel).unwrap();
        {
            let doc = mcp.workspace_mut().document_mut(id).unwrap();
            let end = doc.text().len();
            let tx = pica_buffer::Transaction::new(vec![pica_buffer::TextEdit::replace(
                pica_buffer::BufferOffset::new(0)..pica_buffer::BufferOffset::new(end),
                "# Live Memory Version\n",
            )]);
            doc.commit(None, &tx, None, pica_buffer::Timestamp::from_millis(1))
                .unwrap();
        }

        // Serve 2 sequential CLI requests: `ui_status` and `doc_read`.
        for _ in 0..2 {
            let mut conn = loop {
                if let Some(pending) = listener.try_accept_pending().unwrap() {
                    break pending.handshake().unwrap();
                }
                thread::sleep(std::time::Duration::from_millis(2));
            };
            assert_eq!(conn.kind(), ClientKind::Cli);
            let req = conn.receive().unwrap().unwrap();
            let resp = match req {
                Request::Command {
                    command,
                    args,
                    client,
                    ..
                } => {
                    if command == "ui_status" {
                        Response::CommandResult {
                            data: json!({
                                "live": true,
                                "workspace": ws_path.display().to_string(),
                                "active_document": "live.md",
                                "active_document_dirty": true,
                                "projection": "live",
                                "write_mode": "auto-apply",
                                "pending_proposals": 0,
                            }),
                        }
                    } else {
                        match mcp.execute_command(
                            client.as_deref().unwrap_or("pica-cli"),
                            &command,
                            args,
                            None,
                        ) {
                            Ok(data) => Response::CommandResult { data },
                            Err(failure) => Response::Error {
                                code: failure.code.as_str().to_owned(),
                                message: failure.message,
                            },
                        }
                    }
                }
                other => panic!("unexpected request: {other:?}"),
            };
            conn.respond(&resp).unwrap();
        }
    });

    // 1. `pica status --json` sees live desktop
    let status = run(&[
        "status",
        "--workspace",
        s(dir.path()),
        "--ipc-dir",
        s(ipc_dir.path()),
        "--json",
    ]);
    assert_eq!(status.result.unwrap(), Outcome::Success);
    let status_json: Value = serde_json::from_str(&status.stdout).unwrap();
    assert_eq!(status_json["live"], Value::Bool(true));
    assert_eq!(status_json["active_document"], "live.md");

    // 2. `pica doc read live.md` reads the UNSAVED in-memory edit, NOT the stale disk content!
    let read = run(&[
        "doc",
        "--workspace",
        s(dir.path()),
        "--ipc-dir",
        s(ipc_dir.path()),
        "--live",
        "--json",
        "read",
        "live.md",
    ]);
    assert_eq!(read.result.unwrap(), Outcome::Success);
    let read_json: Value = serde_json::from_str(&read.stdout).unwrap();
    assert_eq!(read_json["text"], "# Live Memory Version\n");

    server_thread.join().unwrap();
}
