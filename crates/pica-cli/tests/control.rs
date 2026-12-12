//! End-to-end tests for the `pica` CLI control plane (`status`, `open`, `ui`,
//! `doc`, `proposal`, `call`), covering both headless CST execution and real
//! Unix-socket live IPC round-trips.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod common;

use std::fs;
#[cfg(unix)]
use std::thread;

use common::{run, run_with_stdin, s, workspace};
use pica_cli::Outcome;
#[cfg(unix)]
use pica_ipc::{ClientKind, Endpoint, Request, Response, SingleInstance};
#[cfg(unix)]
use pica_mcp::{McpServer, ServerConfig, WriteMode};
#[cfg(unix)]
use pica_workspace::{WorkspaceConfig, WorkspaceSession};
use serde_json::Value;
#[cfg(unix)]
use serde_json::json;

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

#[cfg(unix)]
#[test]
fn multiprocess_pica_cli_binary_roundtrips_status_style_reload_and_ui_audit_over_unix_ipc() {
    use std::process::Command;

    let dir = workspace(&[("spec.md", b"# Spec\n\n**Bold** text.\n")]);
    let ipc_dir = tempfile::tempdir().unwrap();
    let cfg_dir = tempfile::tempdir().unwrap();
    let endpoint = Endpoint::new(ipc_dir.path().to_path_buf());
    let listener = SingleInstance::acquire(endpoint).unwrap().unwrap();
    let ws_path = dir.path().to_path_buf();
    let cfg_path = cfg_dir.path().join("settings.toml");

    // Background daemon/desktop host serving real Unix-socket requests from real `pica` child processes.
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
        let mut live_settings = pica_settings::Settings::default();
        let mut reload_count = 0_usize;

        // Serve 7 sequential live IPC commands:
        // 1) ui_status, 2) doc_read, 3) ui_reload_settings (preset technical),
        // 4) ui_reload_settings (set strong.color), 5) ui_reload_settings (set font_family),
        // 6) ui_audit, 7) ui_reload_settings (reset)
        for _ in 0..7 {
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
                } => match command.as_str() {
                    "ui_status" => Response::CommandResult {
                        data: json!({
                            "live": true,
                            "workspace": ws_path.display().to_string(),
                            "active_document": "spec.md",
                            "active_document_dirty": false,
                            "projection": "live",
                            "write_mode": "auto-apply",
                            "pending_proposals": 0,
                        }),
                    },
                    "ui_reload_settings" => {
                        // Reload from canonical on-disk settings.toml written by the `pica` subprocess!
                        let raw = fs::read_to_string(&cfg_path).unwrap();
                        live_settings = pica_settings::Settings::from_toml(&raw).unwrap();
                        reload_count += 1;
                        Response::CommandResult {
                            data: json!({
                                "reloaded": true,
                                "accent": live_settings.appearance.accent.slug(),
                                "reload_count": reload_count,
                            }),
                        }
                    }
                    "ui_audit" => Response::CommandResult {
                        data: json!({
                            "live": true,
                            "has_workspace": true,
                            "workspace": ws_path.display().to_string(),
                            "active_document": "spec.md",
                            "appearance": {
                                "accent": live_settings.appearance.accent.slug(),
                            },
                            "typography": {
                                "font_family": live_settings.typography.font_family,
                            },
                            "stylesheet": {
                                "styles_customized": !live_settings.styles.is_empty(),
                                "invariants_ok": true,
                                "invariant_violations": [],
                            },
                        }),
                    },
                    _ => match mcp.execute_command(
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
                    },
                },
                other => panic!("unexpected request: {other:?}"),
            };
            conn.respond(&resp).unwrap();
        }
        (live_settings, reload_count)
    });

    let pica_bin = env!("CARGO_BIN_EXE_pica");
    let run_proc = |args: &[&str]| -> String {
        let out = Command::new(pica_bin)
            .args(args)
            .env("PICA_IPC_DIR", ipc_dir.path())
            .env("PICA_CONFIG_DIR", cfg_dir.path())
            .output()
            .expect("spawn pica binary");
        assert!(
            out.status.success(),
            "pica {:?} failed ({:?}): stderr={}",
            args,
            out.status.code(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };

    // 1. Real subprocess `pica status --json`
    let status: Value = serde_json::from_str(&run_proc(&["status", "--json"])).unwrap();
    assert_eq!(status["live"], Value::Bool(true));
    assert_eq!(status["active_document"], "spec.md");

    // 2. Real subprocess `pica doc read spec.md --live --json`
    let doc_read: Value = serde_json::from_str(&run_proc(&[
        "doc",
        "--workspace",
        s(dir.path()),
        "--live",
        "--json",
        "read",
        "spec.md",
    ]))
    .unwrap();
    assert!(doc_read["text"].as_str().unwrap().contains("**Bold**"));

    // 3. Real subprocess `pica style presets --json` (offline metadata, no IPC needed)
    let presets: Value = serde_json::from_str(&run_proc(&["style", "presets", "--json"])).unwrap();
    assert_eq!(presets["presets"].as_array().unwrap().len(), 5);

    // 4. Real subprocess `pica style preset technical --json` -> persists TOML + live reloads daemon!
    let preset_out: Value =
        serde_json::from_str(&run_proc(&["style", "preset", "technical", "--json"])).unwrap();
    assert_eq!(preset_out["preset"], "technical");
    assert_eq!(preset_out["live_reloaded"], Value::Bool(true));
    assert_eq!(preset_out["styles"]["strong"]["color"], "amber");

    // 5. Real subprocess `pica style set strong.color #E5A93C --json`
    let hex_out: Value = serde_json::from_str(&run_proc(&[
        "style",
        "set",
        "strong.color",
        "#E5A93C",
        "--json",
    ]))
    .unwrap();
    assert_eq!(hex_out["styles"]["strong"]["color"], "#E5A93C");
    assert_eq!(hex_out["live_reloaded"], Value::Bool(true));

    // 6. Real subprocess `pica style set typography.font_family "Georgia, serif" --json`
    let font_out: Value = serde_json::from_str(&run_proc(&[
        "style",
        "set",
        "typography.font_family",
        "Georgia, serif",
        "--json",
    ]))
    .unwrap();
    assert_eq!(font_out["typography"]["font_family"], "Georgia, serif");
    assert_eq!(font_out["live_reloaded"], Value::Bool(true));

    // 7. Real subprocess `pica style get --toml`
    let toml_out = run_proc(&["style", "get", "--toml"]);
    assert!(toml_out.contains("#E5A93C"), "{toml_out}");

    // 8. Real subprocess `pica ui audit --json` verifies daemon reloaded the exact live settings!
    let audit: Value = serde_json::from_str(&run_proc(&["ui", "audit", "--json"])).unwrap();
    assert_eq!(audit["live"], Value::Bool(true));
    assert_eq!(audit["appearance"]["accent"], "indigo");
    assert_eq!(audit["typography"]["font_family"], "Georgia, serif");
    assert_eq!(audit["stylesheet"]["styles_customized"], Value::Bool(true));
    assert_eq!(audit["stylesheet"]["invariants_ok"], Value::Bool(true));

    // 9. Real subprocess `pica style reset --json`
    let reset_out: Value = serde_json::from_str(&run_proc(&["style", "reset", "--json"])).unwrap();
    assert_eq!(reset_out["accent"], "indigo");
    assert_eq!(reset_out["typography"]["font_family"], Value::Null);
    assert_eq!(reset_out["live_reloaded"], Value::Bool(true));

    let (final_settings, reload_count) = server_thread.join().unwrap();
    assert_eq!(reload_count, 4);
    assert!(final_settings.styles.is_empty());
    assert_eq!(final_settings.typography.font_family, None);
}
