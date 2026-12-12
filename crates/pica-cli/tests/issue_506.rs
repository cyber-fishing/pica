//! End-to-end CLI regression tests for Issue #506 Part 2:
//! - Single-host attach: when a primary `desktop.*` host is running, `pica daemon status`,
//!   `pica daemon start`, and concurrent `pica doc` reads/writes share the exact same host
//!   with zero duplicate daemon spawns or lock contention.
//! - `pica daemon stop` cleanly stops headless `--serve` hosts while refusing to kill an
//!   active interactive desktop GUI window.
//! - `pica daemon serve` exposes local `127.0.0.1` HTTP `/v1/status`, `/v1/rpc` (with
//!   `ReadOnly`/`Agent`/`Owner` token enforcement), and `/v1/events` SSE with graceful cleanup.
//! - Debug / automated Profile Safety Guard blocks CLI commands targeting default user
//!   config/data directories without overrides (`PICA_CONFIG_DIR`/`PICA_DATA_DIR`) or
//!   explicit opt-in (`PICA_ALLOW_USER_DATA=1`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::process::Command;
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, Instant};

use common::{run, s, workspace};
use pica_cli::Outcome;
use pica_ipc::{
    Endpoint, HttpDiscoveryRecord, Request, Response, SingleInstance, SseParser, TokenScope,
};
use pica_mcp::{McpServer, ServerConfig, WriteMode};
use pica_workspace::{WorkspaceConfig, WorkspaceSession};
use serde_json::{Value, json};

fn http_call(
    addr: SocketAddr,
    method: &str,
    path: &str,
    bearer: Option<&str>,
    body: Option<&str>,
) -> (u16, Value) {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .expect("write timeout");
    let body_bytes = body.unwrap_or("").as_bytes();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n");
    if let Some(tok) = bearer {
        req.push_str(&format!("Authorization: Bearer {tok}\r\n"));
    }
    if body.is_some() {
        req.push_str("Content-Type: application/json\r\n");
        req.push_str(&format!("Content-Length: {}\r\n", body_bytes.len()));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).expect("write head");
    if !body_bytes.is_empty() {
        stream.write_all(body_bytes).expect("write body");
    }
    stream.flush().expect("flush");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read");
    let text = String::from_utf8(raw).expect("utf8");
    let (head, payload) = text.split_once("\r\n\r\n").expect("separator");
    let code = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .expect("status");
    (code, serde_json::from_str(payload).expect("json"))
}

#[test]
fn cli_profile_guard_blocks_default_user_config_in_debug_and_allows_isolated_or_opt_in() {
    let pica_bin = env!("CARGO_BIN_EXE_pica");
    let fake_home = tempfile::tempdir().unwrap();

    // 1. `pica style get` and `pica plugins list` targeting default user config dir fail cleanly.
    for argv in [&["style", "get"][..], &["plugins", "list"][..]] {
        let out = Command::new(pica_bin)
            .args(argv)
            .env("HOME", fake_home.path())
            .env("XDG_CONFIG_HOME", fake_home.path().join(".config"))
            .env("XDG_DATA_HOME", fake_home.path().join(".local/share"))
            .env_remove("PICA_DATA_DIR")
            .env_remove("PICA_CONFIG_DIR")
            .env_remove("PICA_ALLOW_USER_DATA")
            .output()
            .expect("spawn pica");
        assert!(
            !out.status.success(),
            "expected profile guard refusal for {argv:?}"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("PICA_DATA_DIR"), "{stderr}");
        assert!(stderr.contains("PICA_CONFIG_DIR"), "{stderr}");
        assert!(stderr.contains("PICA_ALLOW_USER_DATA=1"), "{stderr}");
    }

    // 2. Setting PICA_CONFIG_DIR allows `pica style get --json`.
    let iso_cfg = tempfile::tempdir().unwrap();
    let ok_iso = Command::new(pica_bin)
        .args(["style", "--json", "get"])
        .env("HOME", fake_home.path())
        .env("PICA_CONFIG_DIR", iso_cfg.path())
        .env_remove("PICA_DATA_DIR")
        .env_remove("PICA_ALLOW_USER_DATA")
        .output()
        .expect("spawn isolated pica");
    assert!(
        ok_iso.status.success(),
        "isolated PICA_CONFIG_DIR should pass: stderr={}",
        String::from_utf8_lossy(&ok_iso.stderr)
    );

    // 3. Explicit PICA_ALLOW_USER_DATA=1 allows access cleanly.
    let ok_optin = Command::new(pica_bin)
        .args(["style", "--json", "get"])
        .env("HOME", fake_home.path())
        .env("XDG_CONFIG_HOME", fake_home.path().join(".config"))
        .env_remove("PICA_DATA_DIR")
        .env_remove("PICA_CONFIG_DIR")
        .env("PICA_ALLOW_USER_DATA", "1")
        .output()
        .expect("spawn opt-in pica");
    assert!(
        ok_optin.status.success(),
        "PICA_ALLOW_USER_DATA=1 should pass: stderr={}",
        String::from_utf8_lossy(&ok_optin.stderr)
    );
}

#[test]
fn cli_daemon_commands_converge_to_single_desktop_host_without_spawning_duplicate() {
    let ws = workspace(&[
        ("doc.md", b"# Shared Host\n\n## Sec\n\nInitial body.\n"),
        ("other.md", b"# Other\n\nSearchable keyword_alpha.\n"),
    ]);
    let ipc_dir = tempfile::tempdir().unwrap();
    let desktop_ep = Endpoint::new(ipc_dir.path().to_path_buf());
    let listener = SingleInstance::acquire(desktop_ep.clone())
        .unwrap()
        .expect("acquire desktop primary");
    listener.set_nonblocking(false).unwrap();

    let ws_canon = fs::canonicalize(ws.path()).unwrap();
    let ws_for_server = ws_canon.clone();
    let stop_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop_flag);
    let ep_wake = desktop_ep.clone();

    // Simulated single headless `--serve` desktop host on `desktop.*`.
    let server_thread = thread::spawn(move || {
        let session = WorkspaceSession::open(&ws_for_server, WorkspaceConfig::default()).unwrap();
        let mut mcp = McpServer::new(
            session,
            ServerConfig {
                mode: WriteMode::AutoApply,
                ..ServerConfig::default()
            },
        );
        while !stop_bg.load(std::sync::atomic::Ordering::Acquire) {
            let Ok(pending) = listener.accept_blocking() else {
                break;
            };
            if stop_bg.load(std::sync::atomic::Ordering::Acquire) {
                break;
            }
            let Ok(mut conn) = pending.handshake() else {
                continue;
            };
            while let Ok(Some(req)) = conn.receive() {
                if let Request::Command {
                    command,
                    args,
                    client,
                    ..
                } = req
                {
                    let caller = client.as_deref().unwrap_or("pica-cli");
                    match command.as_str() {
                        "daemon_status" | "ui_status" => {
                            let _ = conn.respond(&Response::CommandResult {
                                data: json!({
                                    "live": true,
                                    "running": true,
                                    "host_mode": "serve",
                                    "window_visible": false,
                                    "pid": std::process::id(),
                                    "uptime_secs": 1,
                                    "workspace": ws_for_server.display().to_string(),
                                    "workspaces": [ws_for_server.display().to_string()],
                                    "cached_documents": 2,
                                }),
                            });
                        }
                        "daemon_warm" => {
                            let _ = conn.respond(&Response::CommandResult {
                                data: json!({
                                    "running": true,
                                    "warmed": true,
                                    "host_mode": "serve",
                                    "pid": std::process::id(),
                                    "cached_documents": 2,
                                }),
                            });
                        }
                        "daemon_stop" => {
                            let _ = conn.respond(&Response::CommandResult {
                                data: json!({
                                    "stopped": true,
                                    "pid": std::process::id(),
                                }),
                            });
                            stop_bg.store(true, std::sync::atomic::Ordering::Release);
                            break;
                        }
                        other => match mcp.execute_command(caller, other, args, None) {
                            Ok(data) => {
                                let _ = conn.respond(&Response::CommandResult { data });
                            }
                            Err(err) => {
                                let _ = conn.respond(&Response::Error {
                                    code: err.code.as_str().to_owned(),
                                    message: err.message,
                                });
                            }
                        },
                    }
                }
            }
        }
        drop(listener);
    });

    let ipc_s = s(ipc_dir.path());
    let ws_s = s(ws.path());

    // 1. `pica daemon status --json` sees the shared desktop host.
    let st = run(&["daemon", "--ipc-dir", ipc_s, "--json", "status"]);
    assert_eq!(st.result.unwrap(), Outcome::Success);
    let st_json: Value = serde_json::from_str(&st.stdout).unwrap();
    assert_eq!(st_json["running"], true);
    assert_eq!(st_json["shared_desktop_host"], true);
    assert_eq!(st_json["host_mode"], "serve");

    // 2. `pica daemon start` attaches to the shared desktop host without spawning a second daemon!
    let start = run(&[
        "daemon",
        "--ipc-dir",
        ipc_s,
        "--json",
        "start",
        "--workspace",
        ws_s,
    ]);
    assert_eq!(start.result.unwrap(), Outcome::Success);
    let start_json: Value = serde_json::from_str(&start.stdout).unwrap();
    assert_eq!(start_json["started"], false);
    assert_eq!(start_json["already_running"], true);
    assert_eq!(start_json["shared_desktop_host"], true);
    assert!(
        !desktop_ep.daemon().is_primary_running(),
        "must NOT spawn a duplicate standalone daemon when desktop host is running"
    );

    // 3. Concurrent CLI reads & writes hit the single host with zero lock contention.
    let barrier = Arc::new(Barrier::new(4));
    let mut handles = Vec::new();
    for i in 0..4 {
        let b = Arc::clone(&barrier);
        let ws_owned = ws_s.to_owned();
        let ipc_owned = ipc_s.to_owned();
        handles.push(thread::spawn(move || {
            b.wait();
            if i == 0 {
                let r = run(&[
                    "doc",
                    "--workspace",
                    &ws_owned,
                    "--ipc-dir",
                    &ipc_owned,
                    "--json",
                    "edit-section",
                    "doc.md",
                    "--section",
                    "sec",
                    "--op",
                    "replace",
                    "--markdown",
                    "Updated concurrently.\n",
                ]);
                assert_eq!(r.result.unwrap(), Outcome::Success);
            } else {
                let r = run(&[
                    "doc",
                    "--workspace",
                    &ws_owned,
                    "--ipc-dir",
                    &ipc_owned,
                    "--json",
                    "read",
                    "other.md",
                ]);
                assert_eq!(r.result.unwrap(), Outcome::Success);
                let v: Value = serde_json::from_str(&r.stdout).unwrap();
                assert!(v["text"].as_str().unwrap().contains("keyword_alpha"));
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    assert!(
        fs::read_to_string(ws.path().join("doc.md"))
            .unwrap()
            .contains("Updated concurrently.")
    );

    // 4. `pica daemon stop` cleanly shuts down the headless `--serve` host.
    let stop = run(&["daemon", "--ipc-dir", ipc_s, "--json", "stop"]);
    assert_eq!(stop.result.unwrap(), Outcome::Success);
    let stop_json: Value = serde_json::from_str(&stop.stdout).unwrap();
    assert_eq!(stop_json["stopped"], true);
    assert_eq!(stop_json["shared_desktop_host"], true);

    ep_wake.wake();
    server_thread.join().unwrap();
    assert!(!desktop_ep.is_primary_running());
}

#[test]
fn daemon_stop_does_not_kill_visible_interactive_desktop_gui_window() {
    let ipc_dir = tempfile::tempdir().unwrap();
    let desktop_ep = Endpoint::new(ipc_dir.path().to_path_buf());
    let listener = SingleInstance::acquire(desktop_ep.clone())
        .unwrap()
        .expect("acquire desktop");
    listener.set_nonblocking(false).unwrap();

    let server = thread::spawn(move || {
        let pending = listener.accept_blocking().expect("accept");
        let mut conn = pending.handshake().expect("handshake");
        let req = conn.receive().expect("recv").expect("cmd");
        assert!(matches!(
            req,
            Request::Command { ref command, .. } if command == "daemon_status"
        ));
        conn.respond(&Response::CommandResult {
            data: json!({
                "live": true,
                "running": true,
                "host_mode": "desktop",
                "window_visible": true,
                "pid": std::process::id(),
            }),
        })
        .unwrap();
        // Keep listener alive until CLI finishes checking.
        thread::sleep(Duration::from_millis(80));
        drop(listener);
    });

    let stop = run(&["daemon", "--ipc-dir", s(ipc_dir.path()), "--json", "stop"]);
    assert_eq!(stop.result.unwrap(), Outcome::Success);
    let val: Value = serde_json::from_str(&stop.stdout).unwrap();
    assert_eq!(val["stopped"], false);
    assert_eq!(val["desktop_host_running"], true);
    server.join().unwrap();
}

#[test]
fn daemon_serve_exposes_http_v1_scoped_tokens_and_live_sse_events() {
    let ws = workspace(&[("note.md", b"# Daemon HTTP\n\n## Intro\n\nHello.\n")]);
    let ipc_dir = tempfile::tempdir().unwrap();
    let pica_bin = env!("CARGO_BIN_EXE_pica");
    let ws_s = s(ws.path());
    let ipc_s = s(ipc_dir.path());

    let start_out = Command::new(pica_bin)
        .args([
            "daemon",
            "--ipc-dir",
            ipc_s,
            "--json",
            "start",
            "--workspace",
            ws_s,
        ])
        .output()
        .expect("spawn daemon start");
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
    let _guard = StopGuard(pica_bin, ipc_s);

    let daemon_ep = Endpoint::new(ipc_dir.path().to_path_buf()).daemon();
    let http_path = daemon_ep.http_info_path();
    assert!(http_path.exists(), "daemon.http.json must exist");
    let record = HttpDiscoveryRecord::read_from(&http_path).expect("read daemon.http.json");
    let addr = SocketAddr::from(([127, 0, 0, 1], record.port));

    let ro_tok = record.tokens.token_for(TokenScope::ReadOnly);
    let agent_tok = record.tokens.token_for(TokenScope::Agent);
    let owner_tok = record.tokens.token_for(TokenScope::Owner);

    // 1. GET /v1/status succeeds with ReadOnly token.
    let (s_status, v_status) = http_call(addr, "GET", "/v1/status", Some(ro_tok), None);
    assert_eq!(s_status, 200);
    assert_eq!(v_status["running"], true);
    assert_eq!(v_status["scope"], "read_only");

    // 2. Scope checks: ReadOnly denied Agent RPC; Agent denied Owner RPC.
    let (s_denied_ro, _) = http_call(
        addr,
        "POST",
        "/v1/rpc",
        Some(ro_tok),
        Some(r#"{"command":"doc_edit_section","args":{}}"#),
    );
    assert_eq!(s_denied_ro, 403);

    let (s_denied_agent, _) = http_call(
        addr,
        "POST",
        "/v1/rpc",
        Some(agent_tok),
        Some(r#"{"command":"daemon_stop","args":{}}"#),
    );
    assert_eq!(s_denied_agent, 403);

    // 3. Connect SSE subscriber on GET /v1/events, then edit via Agent HTTP RPC -> receive `document_saved` SSE event!
    let mut sse = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).expect("sse connect");
    sse.set_read_timeout(Some(Duration::from_secs(3)))
        .expect("sse timeout");
    let sse_req = format!(
        "GET /v1/events HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {ro_tok}\r\n\r\n"
    );
    sse.write_all(sse_req.as_bytes()).unwrap();
    sse.flush().unwrap();
    let mut banner = Vec::new();
    let mut b = [0_u8; 1];
    while !banner.ends_with(b": connected\n\n") {
        let n = sse.read(&mut b).expect("read banner");
        assert!(n > 0);
        banner.push(b[0]);
    }

    let edit_body = json!({
        "command": "doc_edit_section",
        "workspace": ws.path(),
        "args": {
            "path": "note.md",
            "expected_revision": null,
            "section_slug": "intro",
            "mode": "replace",
            "markdown": "SSE broadcast verified 中文🙂.\n",
        },
    })
    .to_string();
    let (se, ve) = http_call(addr, "POST", "/v1/rpc", Some(agent_tok), Some(&edit_body));
    assert_eq!(se, 200, "{ve}");

    let mut parser = SseParser::new();
    let mut events = Vec::new();
    let mut buf = [0_u8; 16];
    let deadline = Instant::now() + Duration::from_secs(3);
    while events.is_empty() && Instant::now() < deadline {
        let n = sse.read(&mut buf).expect("read sse frame");
        assert!(n > 0);
        events.extend(parser.push(&buf[..n]).expect("parse sse"));
    }
    assert!(
        events
            .iter()
            .any(|e| e.event.as_deref() == Some("document_saved")),
        "expected document_saved SSE event, got {events:?}"
    );
    drop(sse);

    // 4. Owner token stops daemon cleanly and removes daemon.http.json.
    let (s_stop, _) = http_call(
        addr,
        "POST",
        "/v1/rpc",
        Some(owner_tok),
        Some(r#"{"command":"daemon_stop","args":{}}"#),
    );
    assert_eq!(s_stop, 200);
    let stop_deadline = Instant::now() + Duration::from_secs(3);
    while (daemon_ep.is_primary_running() || http_path.exists()) && Instant::now() < stop_deadline {
        thread::sleep(Duration::from_millis(20));
    }
    assert!(!daemon_ep.is_primary_running());
    assert!(!http_path.exists());
}
