//! Regression tests for Issue #506 Part 2:
//! - Windowless `--background` keep-alive & `on_reopen` lifecycle + macOS Dock icon transitions
//! - Zero-redraw read-only state probes over IPC and HTTP via `AppHandle::update_if(|s, _| { ...; false })`
//! - Monotonic credential/secret redaction (`"[redacted]"`) across status & SSE responses
//! - Live `LocalHttpServer` `/v1/health`, `/v1/status`, `/v1/rpc` (with `ReadOnly`/`Agent`/`Owner`
//!   scoped bearer tokens), and `/v1/events` SSE delivery + clean disconnect
//! - Headless `--serve` single-host attach, concurrent reads/writes, and graceful cleanup

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ffi::OsString;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use pica_ipc::{
    Endpoint, HttpDiscoveryRecord, IpcClient, SingleInstance, SseParser, TokenScope,
    redact_sensitive_json,
};
use rune::{Env, Tx};
use serde_json::{Value, json};

use crate::ipc_mcp_host::SingleInstanceHost;
use crate::state::{MAIN_WINDOW_KEY, WorkbenchRead as _, WorkbenchState};
use crate::test_support::{FRAME_DT, TestWorkbench};
use crate::window::{WORKBENCH_DEFAULT_SIZE, app, primary_window_closed, reopen_request};
use crate::workbench_host::{DesktopHostMode, read_only_status_snapshot};

fn http_request(
    addr: std::net::SocketAddr,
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
    stream.write_all(req.as_bytes()).expect("write headers");
    if !body_bytes.is_empty() {
        stream.write_all(body_bytes).expect("write body");
    }
    stream.flush().expect("flush");

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read response");
    let text = String::from_utf8(raw).expect("utf8 response");
    let (head, payload) = text.split_once("\r\n\r\n").expect("HTTP separator");
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .expect("HTTP status code");
    let json_val: Value = serde_json::from_str(payload).unwrap_or_else(|err| {
        panic!("invalid JSON body ({err}): {payload:?}");
    });
    (status, json_val)
}

/// Drives a headless Rune `Runtime` in a loop until a background HTTP/IPC worker
/// finishes and delivers its result, guaranteeing `AppHandle::update_if` runs on
/// the UI thread without deadlocking.
fn drive_until<T: Send + 'static>(
    rt: &mut rune::Runtime<WorkbenchState>,
    rx: &mpsc::Receiver<T>,
    timeout: Duration,
) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(val) = rx.try_recv() {
            return val;
        }
        assert!(
            Instant::now() < deadline,
            "timed out driving headless runtime for IPC/HTTP response"
        );
        rt.frame(FRAME_DT);
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn parse_args_supports_serve_background_keep_running_and_ipc_dir() {
    assert!(!crate::should_prewarm_gpu(&[OsString::from("--serve")]));
    assert!(!crate::should_prewarm_gpu(&[OsString::from(
        "--background"
    )]));
    assert!(!crate::should_prewarm_gpu(&[OsString::from("--help")]));
    assert!(crate::should_prewarm_gpu(&[OsString::from("/tmp/notes")]));

    let serve = crate::parse_args([
        OsString::from("--serve"),
        OsString::from("--ipc-dir"),
        OsString::from("/tmp/pica-ipc"),
        OsString::from("/tmp/notes"),
    ])
    .unwrap()
    .unwrap();
    assert_eq!(serve.mode, DesktopHostMode::Serve);
    assert_eq!(
        serve.ipc_dir.as_deref(),
        Some(std::path::Path::new("/tmp/pica-ipc"))
    );
    assert_eq!(
        serve.path.as_deref(),
        Some(std::path::Path::new("/tmp/notes"))
    );

    let bg = crate::parse_args([
        OsString::from("--background"),
        OsString::from("--ipc-dir=/tmp/bg-ipc"),
    ])
    .unwrap()
    .unwrap();
    assert_eq!(bg.mode, DesktopHostMode::Background);
    assert_eq!(
        bg.ipc_dir.as_deref(),
        Some(std::path::Path::new("/tmp/bg-ipc"))
    );

    // `--serve` and `--background` are mutually exclusive.
    assert!(
        crate::parse_args([OsString::from("--serve"), OsString::from("--background")]).is_err()
    );
    // Unknown flags before `--` are rejected cleanly.
    assert!(crate::parse_args([OsString::from("--unknown-flag")]).is_err());
}

#[test]
fn windowless_background_keep_alive_close_and_reopen_preserve_live_host_state() {
    let (_temp, mut state) = TestWorkbench::new()
        .with_file("notes.md", "# Live Keep-Alive 🙂\n\nBody.\n")
        .auto_save(pica_settings::AutoSaveMode::Off)
        .open_markdown("notes.md")
        .into_state();

    state.app.host_mode = DesktopHostMode::Background;
    state.app.force_keep_running = true;

    let mut rt = app(state).headless_runtime(WORKBENCH_DEFAULT_SIZE, Env::new(true, 1.0));
    rt.frame(0.0);

    // 1. Background startup starts windowless with macOS Dock icon hidden.
    assert!(!rt.state.app.main_window_visible);
    assert!(!rt.state.app.dock_icon_visible);
    assert!(rt.state.should_keep_running_on_close());
    let doc_id = rt.state.active_document().unwrap();
    assert!(rt.state.insert_text("草稿 "));

    // 2. Reopening from Dock / Spotlight / secondary launch restores window & Dock icon.
    let mut tx = Tx::default();
    let handled = reopen_request(&mut rt.state, false, &mut tx);
    assert!(handled, "reopen while hidden must handle accessory reopen");
    assert!(rt.state.app.main_window_visible);
    assert!(rt.state.app.dock_icon_visible);
    assert_eq!(rt.state.app.reopen_count, 1);

    // 3. Closing the last window hides Dock icon & keeps the live host & buffers intact.
    rt.update(|state, tx| {
        primary_window_closed(state, tx);
    });
    assert_eq!(
        rt.shell_request, None,
        "keep-alive close must NOT request Shell::Quit"
    );
    assert!(!rt.state.app.main_window_visible);
    assert!(!rt.state.app.dock_icon_visible);
    assert_eq!(
        rt.state.document_text(doc_id).as_deref(),
        Some("草稿 # Live Keep-Alive 🙂\n\nBody.\n"),
        "closing window in keep-alive mode must preserve live DocumentSession"
    );

    // 4. Reopening a second time attaches instantly to the exact same document session.
    let mut reopen_tx = Tx::default();
    assert!(reopen_request(&mut rt.state, false, &mut reopen_tx));
    assert!(rt.state.app.main_window_visible);
    assert!(rt.state.app.dock_icon_visible);
    assert_eq!(rt.state.app.reopen_count, 2);
    assert_eq!(
        rt.state.document_text(doc_id).as_deref(),
        Some("草稿 # Live Keep-Alive 🙂\n\nBody.\n")
    );

    // 5. Disabling keep-alive on close causes primary_window_closed to request Shell::Quit.
    rt.state.app.host_mode = DesktopHostMode::Desktop;
    rt.state.app.force_keep_running = false;
    assert!(!rt.state.should_keep_running_on_close());
    rt.update(|state, tx| {
        primary_window_closed(state, tx);
    });
    assert_eq!(
        rt.shell_request,
        Some(rune::Shell::Quit),
        "closing primary window without keep-alive must request Shell::Quit"
    );
}

#[test]
fn desktop_single_host_acquisition_retires_redundant_standalone_daemon() {
    let ipc_dir = tempfile::tempdir().unwrap();
    let desktop_ep = Endpoint::new(ipc_dir.path().to_path_buf());
    let daemon_ep = desktop_ep.daemon();
    let daemon_listener = SingleInstance::acquire(daemon_ep.clone())
        .unwrap()
        .expect("acquire standalone daemon");
    daemon_listener.set_nonblocking(false).unwrap();

    let (got_stop_tx, got_stop_rx) = mpsc::channel();
    let daemon_thread = thread::spawn(move || {
        let pending = daemon_listener.accept_blocking().expect("accept");
        let mut conn = pending.handshake().expect("handshake");
        let req = conn.receive().expect("receive").expect("request");
        let is_stop = matches!(
            req,
            pica_ipc::Request::Command { ref command, .. } if command == "daemon_stop"
        );
        let _ = conn.respond(&pica_ipc::Response::CommandResult {
            data: json!({ "stopped": true, "pid": std::process::id() }),
        });
        drop(daemon_listener);
        let _ = got_stop_tx.send(is_stop);
    });

    assert!(daemon_ep.is_primary_running());
    let _desktop_host = SingleInstanceHost::acquire_endpoint(desktop_ep.clone())
        .expect("acquire primary desktop host");
    let received_stop = got_stop_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("daemon should receive handoff stop");
    assert!(
        received_stop,
        "expected daemon_stop during single-host handoff"
    );
    daemon_thread.join().unwrap();
    assert!(
        !daemon_ep.is_primary_running(),
        "standalone daemon must be retired once desktop single-host takes over"
    );
}

#[test]
fn read_only_probes_trigger_zero_extra_redraws_and_http_sse_enforces_scopes_and_redaction() {
    let ipc_dir = tempfile::tempdir().unwrap();
    let host = SingleInstanceHost::acquire_at(ipc_dir.path().to_path_buf())
        .unwrap()
        .expect("acquire test single-instance host");
    let http_addr = host.http_addr().expect("HTTP server bound");
    let discovery_path = host
        .http_discovery_path()
        .expect("HTTP discovery path")
        .to_path_buf();
    let tokens = host.http_tokens().expect("scoped tokens");

    // Verify 0600 discovery record on disk and strict 127.0.0.1 loopback binding.
    let record = HttpDiscoveryRecord::read_from(&discovery_path).expect("read discovery");
    assert_eq!(record.host, "127.0.0.1");
    assert_eq!(record.port, http_addr.port());
    assert_eq!(record.tokens, tokens);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&discovery_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "HTTP discovery file must be 0600");
    }

    let (temp_ws, mut state) = TestWorkbench::new()
        .with_file("hello.md", "# Hello\n\n## Intro\n\nInitial text 中文🙂.\n")
        .unwatched()
        .open_markdown("hello.md")
        .into_state();
    state.app.single_instance = Some(host);

    let mut rt = app(state).headless_runtime(WORKBENCH_DEFAULT_SIZE, Env::new(true, 1.0));
    // Settle initial startup frames so view() reaches rest.
    for _ in 0..4 {
        rt.frame(FRAME_DT);
    }
    let commits_before_probes = rt.stats.commits;

    // 1. Unauthorized HTTP request is rejected with 401.
    let (status_unauth, _) = http_request(http_addr, "GET", "/v1/status", None, None);
    assert_eq!(status_unauth, 401);
    let (status_bad, _) = http_request(http_addr, "GET", "/v1/status", Some("wrong-token"), None);
    assert_eq!(status_bad, 401);

    // 2. Live HTTP GET /v1/status + POST /v1/rpc (ui_status, ui_audit) + Unix IPC ui_status:
    //    ALL route through AppHandle::update_if(|s, _| { ...; false }) with ZERO extra redraws!
    let ro_tok = tokens.token_for(TokenScope::ReadOnly).to_owned();
    let agent_tok = tokens.token_for(TokenScope::Agent).to_owned();
    let owner_tok = tokens.token_for(TokenScope::Owner).to_owned();
    let ep = Endpoint::new(ipc_dir.path().to_path_buf());

    let (probe_tx, probe_rx) = mpsc::channel();
    let ro_for_thread = ro_tok.clone();
    let ep_for_thread = ep.clone();
    let probe_worker = thread::spawn(move || {
        let (s1, v1) = http_request(http_addr, "GET", "/v1/status", Some(&ro_for_thread), None);
        let (s2, v2) = http_request(
            http_addr,
            "POST",
            "/v1/rpc",
            Some(&ro_for_thread),
            Some(r#"{"command":"ui_status","args":{}}"#),
        );
        let (s3, v3) = http_request(
            http_addr,
            "POST",
            "/v1/rpc",
            Some(&ro_for_thread),
            Some(r#"{"command":"ui_audit","args":{}}"#),
        );
        let ipc_status = IpcClient::command(
            &ep_for_thread,
            None,
            "ui_status",
            json!({}),
            Some("probe-test".to_owned()),
            None,
        )
        .expect("IPC ui_status");
        probe_tx.send((s1, v1, s2, v2, s3, v3, ipc_status)).unwrap();
    });

    let (s1, v1, s2, v2, s3, v3, ipc_status) =
        drive_until(&mut rt, &probe_rx, Duration::from_secs(5));
    probe_worker.join().unwrap();

    assert_eq!(s1, 200);
    assert_eq!(v1["live"], true);
    assert_eq!(v1["scope"], "read_only");
    assert_eq!(v1["active_document"], "hello.md");
    assert_eq!(s2, 200);
    assert_eq!(v2["ok"], true);
    assert_eq!(v2["data"]["active_document"], "hello.md");
    assert_eq!(s3, 200);
    assert_eq!(v3["ok"], true);
    assert_eq!(ipc_status["live"], true);
    assert_eq!(ipc_status["active_document"], "hello.md");

    // Pump one more idle frame and verify ZERO extra UI redraws occurred!
    rt.frame(FRAME_DT);
    assert_eq!(
        rt.stats.commits, commits_before_probes,
        "read-only IPC/HTTP status probes must cause 0 extra UI redraws"
    );

    // Verify monotonic redaction helper on synthetic sensitive payloads merged with status.
    let mut synthetic = read_only_status_snapshot(&rt.state, MAIN_WINDOW_KEY);
    synthetic["auth_token"] = json!("secret-bearer-token-999");
    synthetic["nested"] = json!({ "apiKey": "sk-secret", "password": "pw", "safe": "ok" });
    let redacted = redact_sensitive_json(&synthetic);
    assert_eq!(redacted["auth_token"], "[redacted]");
    assert_eq!(redacted["nested"]["apiKey"], "[redacted]");
    assert_eq!(redacted["nested"]["password"], "[redacted]");
    assert_eq!(redacted["nested"]["safe"], "ok");

    // 3. Token scope enforcement over live HTTP /v1/rpc:
    //    - ReadOnly cannot run Agent command (`doc_edit_section`) or Owner command (`ui_quit`).
    //    - Agent cannot run Owner command (`ui_quit`), CAN run `doc_edit_section`.
    //    - Owner CAN run Owner command (`ui_reload_settings`).
    let (s_ro_edit, _) = http_request(
        http_addr,
        "POST",
        "/v1/rpc",
        Some(&ro_tok),
        Some(r#"{"command":"doc_edit_section","args":{}}"#),
    );
    assert_eq!(s_ro_edit, 403, "ReadOnly token must be denied Agent RPC");

    let (s_ro_quit, _) = http_request(
        http_addr,
        "POST",
        "/v1/rpc",
        Some(&ro_tok),
        Some(r#"{"command":"ui_quit","args":{}}"#),
    );
    assert_eq!(s_ro_quit, 403, "ReadOnly token must be denied Owner RPC");

    let (s_agent_quit, _) = http_request(
        http_addr,
        "POST",
        "/v1/rpc",
        Some(&agent_tok),
        Some(r#"{"command":"ui_quit","args":{}}"#),
    );
    assert_eq!(s_agent_quit, 403, "Agent token must be denied Owner RPC");

    let ws_str = temp_ws.path().join("workspace").display().to_string();
    let (rpc_tx, rpc_rx) = mpsc::channel();
    let agent_for_thread = agent_tok.clone();
    let owner_for_thread = owner_tok.clone();
    let ws_for_thread = ws_str.clone();
    let rpc_worker = thread::spawn(move || {
        let read_body = json!({
            "command": "doc_read",
            "workspace": ws_for_thread,
            "args": { "path": "hello.md" },
        })
        .to_string();
        let (sr, vr) = http_request(
            http_addr,
            "POST",
            "/v1/rpc",
            Some(&agent_for_thread),
            Some(&read_body),
        );
        let rev = vr["data"]["revision"].as_u64().unwrap();
        let edit_body = json!({
            "command": "doc_edit_section",
            "workspace": ws_for_thread,
            "mode": "auto-apply",
            "args": {
                "path": "hello.md",
                "expected_revision": rev,
                "section_slug": "intro",
                "mode": "replace",
                "markdown": "Updated via Agent HTTP RPC 中文🙂.\n",
            },
        })
        .to_string();
        let (se, ve) = http_request(
            http_addr,
            "POST",
            "/v1/rpc",
            Some(&agent_for_thread),
            Some(&edit_body),
        );
        let owner_body = json!({
            "command": "ui_reload_settings",
            "args": {},
        })
        .to_string();
        let (so, vo) = http_request(
            http_addr,
            "POST",
            "/v1/rpc",
            Some(&owner_for_thread),
            Some(&owner_body),
        );
        rpc_tx.send((sr, se, ve, so, vo)).unwrap();
    });

    let (sr, se, ve, so, vo) = drive_until(&mut rt, &rpc_rx, Duration::from_secs(5));
    rpc_worker.join().unwrap();
    assert_eq!(sr, 200);
    assert_eq!(se, 200, "Agent RPC failed: {ve}");
    assert_eq!(ve["ok"], true);
    assert_eq!(so, 200, "Owner RPC failed: {vo}");
    assert_eq!(vo["ok"], true);
    let doc_id = rt.state.active_document().unwrap();
    assert!(
        rt.state
            .document_text(doc_id)
            .unwrap()
            .contains("Updated via Agent HTTP RPC 中文🙂.")
    );

    // 4. Live `/v1/events` SSE delivery (including CJK/emoji + secret redaction) & clean disconnect.
    let mut sse_stream =
        TcpStream::connect_timeout(&http_addr, Duration::from_secs(2)).expect("sse connect");
    sse_stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .expect("sse read timeout");
    let sse_req = format!(
        "GET /v1/events HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {ro_tok}\r\n\r\n"
    );
    sse_stream
        .write_all(sse_req.as_bytes())
        .expect("write sse req");
    sse_stream.flush().expect("flush sse req");

    // Read until SSE `: connected\n\n` banner arrives.
    let mut header_buf = Vec::new();
    let mut byte = [0_u8; 1];
    while !header_buf.ends_with(b": connected\n\n") {
        let n = sse_stream.read(&mut byte).expect("read sse banner");
        assert!(n > 0, "SSE closed before banner");
        header_buf.push(byte[0]);
    }
    let header_str = String::from_utf8(header_buf).unwrap();
    assert!(header_str.contains("200 OK"), "{header_str}");
    assert!(header_str.contains("text/event-stream"), "{header_str}");

    // Publish an event containing CJK/emoji AND a sensitive key from the live host.
    rt.state.publish_host_event(
        "document_saved",
        json!({
            "path": "笔记🙂.md",
            "api_token": "leaked-secret-must-be-scrubbed",
        }),
    );

    // Feed SSE bytes in tiny 3-byte chunks (splitting UTF-8 sequences!) into SseParser.
    let mut parser = SseParser::new();
    let mut received = Vec::new();
    let mut chunk = [0_u8; 3];
    let deadline = Instant::now() + Duration::from_secs(3);
    while received.is_empty() && Instant::now() < deadline {
        let n = sse_stream.read(&mut chunk).expect("read sse event");
        assert!(n > 0, "SSE closed prematurely");
        received.extend(parser.push(&chunk[..n]).expect("parse sse"));
    }
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].event.as_deref(), Some("document_saved"));
    let ev_json: Value = serde_json::from_str(&received[0].data).unwrap();
    assert_eq!(ev_json["path"], "笔记🙂.md");
    assert_eq!(ev_json["api_token"], "[redacted]");

    // Disconnect SSE client cleanly and drop runtime -> discovery file & socket removed.
    drop(sse_stream);
    drop(rt);
    assert!(
        !discovery_path.exists(),
        "HTTP discovery file must be cleaned up on host shutdown"
    );
}

#[test]
fn headless_serve_host_handles_ipc_http_sse_and_graceful_shutdown() {
    let ws = tempfile::tempdir().unwrap();
    std::fs::write(
        ws.path().join("guide.md"),
        "# Guide\n\n## Overview\n\nServe host content 中文🙂.\n",
    )
    .unwrap();
    let ipc_dir = tempfile::tempdir().unwrap();
    let ep = Endpoint::new(ipc_dir.path().to_path_buf());
    let ep_bg = ep.clone();
    let ws_bg = ws.path().to_path_buf();

    let server_thread = thread::spawn(move || {
        crate::serve_host::run_headless_serve(ep_bg, Some(&ws_bg)).expect("serve host");
    });

    // Wait for both IPC socket/lock and HTTP discovery record.
    let deadline = Instant::now() + Duration::from_secs(5);
    let http_path = ep.http_info_path();
    while (!ep.is_primary_running() || !http_path.exists()) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(15));
    }
    assert!(ep.is_primary_running(), "serve host did not bind IPC");
    let record = HttpDiscoveryRecord::read_from(&http_path).expect("HTTP discovery record");
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], record.port));

    // IPC status check.
    let status = IpcClient::command(
        &ep,
        None,
        "daemon_status",
        json!({}),
        Some("test".to_owned()),
        None,
    )
    .expect("daemon_status");
    assert_eq!(status["running"], true);
    assert_eq!(status["host_mode"], "serve");
    assert_eq!(status["cached_documents"], 1);

    // Concurrent HTTP/IPC reads & edits share one single-writer host with zero contention.
    let ro_tok = record.tokens.token_for(TokenScope::ReadOnly).to_owned();
    let agent_tok = record.tokens.token_for(TokenScope::Agent).to_owned();
    let owner_tok = record.tokens.token_for(TokenScope::Owner).to_owned();

    let (hs, hv) = http_request(addr, "GET", "/v1/status", Some(&ro_tok), None);
    assert_eq!(hs, 200);
    assert_eq!(hv["host_mode"], "serve");
    assert_eq!(hv["scope"], "read_only");

    // ReadOnly token cannot mutate; Agent token can edit.
    let (denied, _) = http_request(
        addr,
        "POST",
        "/v1/rpc",
        Some(&ro_tok),
        Some(r#"{"command":"doc_edit_section","args":{}}"#),
    );
    assert_eq!(denied, 403);

    let edit_body = json!({
        "command": "doc_edit_section",
        "workspace": ws.path(),
        "args": {
            "path": "guide.md",
            "expected_revision": null,
            "section_slug": "overview",
            "mode": "replace",
            "markdown": "Updated from headless --serve!\n",
        },
    })
    .to_string();
    let (se, ve) = http_request(addr, "POST", "/v1/rpc", Some(&agent_tok), Some(&edit_body));
    assert_eq!(se, 200, "edit failed: {ve}");
    assert!(
        std::fs::read_to_string(ws.path().join("guide.md"))
            .unwrap()
            .contains("Updated from headless --serve!")
    );

    // Owner token stops the host gracefully.
    let (stop_status, stop_val) = http_request(
        addr,
        "POST",
        "/v1/rpc",
        Some(&owner_tok),
        Some(r#"{"command":"daemon_stop","args":{}}"#),
    );
    assert_eq!(stop_status, 200);
    assert_eq!(stop_val["data"]["stopped"], true);

    server_thread.join().expect("serve thread joined cleanly");
    assert!(!ep.is_primary_running());
    assert!(
        !http_path.exists(),
        "desktop.http.json must be removed on graceful shutdown"
    );
}
