//! End-to-end binary regression tests for `pica-desktop`:
//! - Debug / automated Profile Safety Guard refuses real user config/data dirs
//!   unless isolated (`PICA_DATA_DIR`/`PICA_CONFIG_DIR`) or opted in (`PICA_ALLOW_USER_DATA=1`).
//! - `--help` always exits 0 without touching profile directories.
//! - `--serve` runs pure headless single-host IPC + local `127.0.0.1` HTTP `/v1/*` + SSE
//!   without initializing AppKit/GUI, and cleans up discovery files on shutdown.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(_prefix: &str) -> Self {
        static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // Keep Unix domain socket paths well below macOS's 104-byte `SUN_LEN`
        // limit (where `std::env::temp_dir()` is `/var/folders/.../T`, ~49 bytes).
        #[cfg(unix)]
        let base = {
            let short = Path::new("/tmp");
            if short.is_dir() {
                short.to_path_buf()
            } else {
                std::env::temp_dir()
            }
        };
        #[cfg(not(unix))]
        let base = std::env::temp_dir();
        let dir = base.join(format!("pica-t-{}-{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct ChildGuard(Option<Child>);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn extract_json_string(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let idx = json.find(&needle)?;
    let rest = &json[idx + needle.len()..];
    let colon = rest.find(':')?;
    let after = rest[colon + 1..].trim_start();
    let after_quote = after.strip_prefix('"')?;
    let end = after_quote.find('"')?;
    Some(after_quote[..end].to_owned())
}

fn extract_json_u16(json: &str, key: &str) -> Option<u16> {
    let needle = format!("\"{key}\"");
    let idx = json.find(&needle)?;
    let rest = &json[idx + needle.len()..];
    let colon = rest.find(':')?;
    let after = rest[colon + 1..].trim_start();
    let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

fn raw_http(
    addr: SocketAddr,
    method: &str,
    path: &str,
    bearer: Option<&str>,
    body: Option<&str>,
) -> (u16, String) {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .expect("write timeout");
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n");
    if let Some(tok) = bearer {
        req.push_str(&format!("Authorization: Bearer {tok}\r\n"));
    }
    if let Some(b) = body {
        req.push_str("Content-Type: application/json\r\n");
        req.push_str(&format!("Content-Length: {}\r\n", b.len()));
        req.push_str("\r\n");
        req.push_str(b);
    } else {
        req.push_str("\r\n");
    }
    stream.write_all(req.as_bytes()).expect("write");
    stream.flush().expect("flush");
    let mut resp = String::new();
    stream.read_to_string(&mut resp).expect("read");
    let (head, payload) = resp.split_once("\r\n\r\n").expect("HTTP separator");
    let code = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .expect("status code");
    (code, payload.to_owned())
}

#[test]
fn desktop_help_succeeds_without_profile_env_overrides() {
    let out = Command::new(env!("CARGO_BIN_EXE_pica-desktop"))
        .arg("--help")
        .env_remove("PICA_DATA_DIR")
        .env_remove("PICA_CONFIG_DIR")
        .env_remove("PICA_ALLOW_USER_DATA")
        .output()
        .expect("run pica-desktop --help");
    assert!(
        out.status.success(),
        "expected --help exit 0, stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("--serve"), "{stderr}");
    assert!(stderr.contains("--background"), "{stderr}");
}

#[test]
fn debug_desktop_binary_blocks_default_user_dir_without_isolation_or_opt_in() {
    let fake_home = TempDirGuard::new("pica-guard-home");
    let ipc_dir = TempDirGuard::new("pica-guard-ipc");

    // In debug builds (cargo test), running `pica-desktop` or `pica-desktop --serve`
    // without PICA_DATA_DIR / PICA_CONFIG_DIR / PICA_ALLOW_USER_DATA=1 must fail cleanly.
    let out = Command::new(env!("CARGO_BIN_EXE_pica-desktop"))
        .args(["--serve", "--ipc-dir"])
        .arg(ipc_dir.path())
        .env("HOME", fake_home.path())
        .env("XDG_CONFIG_HOME", fake_home.path().join(".config"))
        .env("XDG_DATA_HOME", fake_home.path().join(".local/share"))
        .env_remove("PICA_DATA_DIR")
        .env_remove("PICA_CONFIG_DIR")
        .env_remove("PICA_ALLOW_USER_DATA")
        .output()
        .expect("run pica-desktop --serve without isolation");
    assert!(
        !out.status.success(),
        "expected profile guard refusal in debug build"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("PICA_DATA_DIR"), "{stderr}");
    assert!(stderr.contains("PICA_CONFIG_DIR"), "{stderr}");
    assert!(stderr.contains("PICA_ALLOW_USER_DATA=1"), "{stderr}");
}

#[test]
fn desktop_serve_binary_succeeds_when_isolated_and_cleans_up_on_owner_shutdown() {
    let root = TempDirGuard::new("pica-serve-bin");
    let ws = root.path().join("notes");
    let ipc = root.path().join("ipc");
    let data = root.path().join("data");
    let cfg = root.path().join("config");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&ipc).unwrap();
    fs::write(ws.join("index.md"), "# Serve Binary\n\nHello 中文🙂.\n").unwrap();

    let child = Command::new(env!("CARGO_BIN_EXE_pica-desktop"))
        .arg("--serve")
        .arg("--ipc-dir")
        .arg(&ipc)
        .arg(&ws)
        .env("PICA_DATA_DIR", &data)
        .env("PICA_CONFIG_DIR", &cfg)
        .env_remove("PICA_ALLOW_USER_DATA")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn pica-desktop --serve");
    let mut guard = ChildGuard(Some(child));

    let discovery = ipc.join("desktop.http.json");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !discovery.exists() && Instant::now() < deadline {
        if let Some(child) = guard.0.as_mut()
            && let Ok(Some(status)) = child.try_wait()
        {
            let mut err_buf = String::new();
            if let Some(mut stderr) = child.stderr.take() {
                let _ = stderr.read_to_string(&mut err_buf);
            }
            panic!("pica-desktop --serve exited early: {status}, stderr={err_buf}");
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(discovery.exists(), "desktop.http.json must be created");

    let raw_disc = fs::read_to_string(&discovery).expect("read discovery");
    let port = extract_json_u16(&raw_disc, "port").expect("port");
    let ro_tok = extract_json_string(&raw_disc, "read_only").expect("read_only token");
    let owner_tok = extract_json_string(&raw_disc, "owner").expect("owner token");
    let addr = SocketAddr::from(([127, 0, 0, 1], port));

    let (code, body) = raw_http(addr, "GET", "/v1/status", Some(&ro_tok), None);
    assert_eq!(code, 200, "{body}");
    assert!(body.contains("\"host_mode\":\"serve\""), "{body}");

    // ReadOnly cannot stop the host.
    let (denied, _) = raw_http(
        addr,
        "POST",
        "/v1/rpc",
        Some(&ro_tok),
        Some(r#"{"command":"daemon_stop","args":{}}"#),
    );
    assert_eq!(denied, 403);

    // Owner stops the host cleanly.
    let (stopped, stop_body) = raw_http(
        addr,
        "POST",
        "/v1/rpc",
        Some(&owner_tok),
        Some(r#"{"command":"daemon_stop","args":{}}"#),
    );
    assert_eq!(stopped, 200, "{stop_body}");

    let status = guard
        .0
        .take()
        .unwrap()
        .wait()
        .expect("wait for clean serve exit");
    assert!(status.success(), "expected clean exit, got {status}");
    assert!(
        !discovery.exists(),
        "desktop.http.json must be removed on graceful shutdown"
    );
}

#[test]
fn desktop_serve_binary_succeeds_with_explicit_allow_user_data_opt_in() {
    let root = TempDirGuard::new("pica-serve-optin");
    let ipc = root.path().join("ipc");
    fs::create_dir_all(&ipc).unwrap();

    let child = Command::new(env!("CARGO_BIN_EXE_pica-desktop"))
        .arg("--serve")
        .arg("--ipc-dir")
        .arg(&ipc)
        .env("HOME", root.path())
        .env_remove("PICA_DATA_DIR")
        .env_remove("PICA_CONFIG_DIR")
        .env("PICA_ALLOW_USER_DATA", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn pica-desktop --serve with PICA_ALLOW_USER_DATA=1");
    let mut guard = ChildGuard(Some(child));

    let discovery = ipc.join("desktop.http.json");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !discovery.exists() && Instant::now() < deadline {
        if let Some(child) = guard.0.as_mut()
            && let Ok(Some(status)) = child.try_wait()
        {
            let mut err_buf = String::new();
            if let Some(mut stderr) = child.stderr.take() {
                let _ = stderr.read_to_string(&mut err_buf);
            }
            panic!("pica-desktop --serve opt-in exited early: {status}, stderr={err_buf}");
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(
        discovery.exists(),
        "opt-in run must start and write discovery"
    );
    let raw_disc = fs::read_to_string(&discovery).unwrap();
    let port = extract_json_u16(&raw_disc, "port").unwrap();
    let owner_tok = extract_json_string(&raw_disc, "owner").unwrap();
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let (stopped, _) = raw_http(
        addr,
        "POST",
        "/v1/rpc",
        Some(&owner_tok),
        Some(r#"{"command":"daemon_stop","args":{}}"#),
    );
    assert_eq!(stopped, 200);
    let status = guard.0.take().unwrap().wait().unwrap();
    assert!(status.success());
}

#[test]
fn desktop_self_test_two_phase_durable_roundtrip_and_non_empty_refusal() {
    let dir = TempDirGuard::new("pica-self-test-bin");
    let out = Command::new(env!("CARGO_BIN_EXE_pica-desktop"))
        .arg("--self-test")
        .arg(dir.path())
        .env_remove("PICA_DATA_DIR")
        .env_remove("PICA_CONFIG_DIR")
        .env_remove("PICA_ALLOW_USER_DATA")
        .output()
        .expect("run pica-desktop --self-test");
    assert!(
        out.status.success(),
        "expected --self-test exit 0, stdout={}, stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("\"ok\": true"), "unexpected JSON: {stdout}");
    assert!(
        stdout.contains("author_and_persist") && stdout.contains("reopen_and_verify"),
        "expected both phases in report: {stdout}"
    );
    assert!(
        dir.path().join("文档库 Library").join("note.md").is_file(),
        "expected persisted CJK+space workspace note"
    );

    // Re-running on the same now-non-empty directory must refuse cleanly.
    let second = Command::new(env!("CARGO_BIN_EXE_pica-desktop"))
        .arg("--self-test")
        .arg(dir.path())
        .output()
        .expect("run pica-desktop --self-test on non-empty dir");
    assert!(
        !second.status.success(),
        "expected --self-test to refuse non-empty dir"
    );
    let stderr = String::from_utf8_lossy(&second.stderr);
    assert!(stderr.contains("non-empty"), "{stderr}");
}

#[test]
fn desktop_unified_cli_dispatch_via_flag_and_argv0_symlink() {
    let exe = PathBuf::from(env!("CARGO_BIN_EXE_pica-desktop"));
    let version = env!("CARGO_PKG_VERSION");

    // 1. `--cli --version` dispatches straight into embedded `pica` CLI.
    let out = Command::new(&exe)
        .args(["--cli", "--version"])
        .output()
        .expect("run pica-desktop --cli --version");
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!("pica {version}")
    );

    // 2. `--cli op test --json` runs the built-in CLI mock suite cleanly.
    let op = Command::new(&exe)
        .args(["--cli", "op", "test", "--json"])
        .output()
        .expect("run pica-desktop --cli op test --json");
    assert!(
        op.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&op.stderr)
    );
    assert!(
        String::from_utf8_lossy(&op.stdout).contains("\"ok\": true"),
        "stdout={}",
        String::from_utf8_lossy(&op.stdout)
    );

    // 3. Unix `pica -> pica-desktop` symlink dispatches via `argv[0]`.
    #[cfg(unix)]
    {
        let dir = TempDirGuard::new("pica-argv0-link");
        let link = dir.path().join("pica");
        std::os::unix::fs::symlink(&exe, &link).expect("create symlink");
        let linked_out = Command::new(&link)
            .arg("--version")
            .output()
            .expect("run symlinked pica --version");
        assert!(
            linked_out.status.success(),
            "stderr={}",
            String::from_utf8_lossy(&linked_out.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&linked_out.stdout).trim(),
            format!("pica {version}")
        );
    }
}
