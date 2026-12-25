//! Randomized concurrency, wire-streaming, and security-redaction walker for `pica-ipc`.
//!
//! Exercises:
//! 1. **SSE Wire Round-Trip & Frame-Injection Fuzzer**: arbitrary `SseEvent`
//!    payloads (including bare `\r`, `\r\n`, `\n`, CJK, ZWJ emoji, leading
//!    spaces, `event: injected`, `\0`) split into random 1..7 byte chunks across
//!    UTF-8 and CRLF boundaries. Verifies zero frame injection, exact field
//!    fidelity, and bounded error recovery on oversized lines/frames/bad UTF-8.
//! 2. **Secret Redaction Monotonicity & Compound-Key Fuzzer**: random nested
//!    JSON trees with prefixed/suffixed credential keys (`github_api_key`,
//!    `ssh_private_key`, `aws_access_key`, `vault_encryption_key`,
//!    `oauthApiKey`, `user_session_key`, `jwt_signing_key`, `sync_master_key`,
//!    `proxy_auth_header`, `x_set_cookie`, etc.) vs harmless metadata fields.
//!    Verifies zero secret canary leaks anywhere in serialized JSON.
//! 3. **Concurrent Loopback HTTP/SSE & SingleInstance Race Walker**:
//!    - Multiple threads racing `SingleInstance::acquire` against the same
//!      endpoint (exactly 1 winner per round; stale lock recovery).
//!    - Real `LocalHttpServer` under 6 concurrent clients sending randomized
//!      scoped requests, 1-byte chunked TCP writes, conflicting `Content-Length`,
//!      `Transfer-Encoding`, oversized bodies, abrupt disconnects, and live
//!      `/v1/events` SSE subscribers while events flood the broadcaster.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Barrier};
use std::time::Duration;

use pica_ipc::{
    ClientKind, Endpoint, HttpDiscoveryRecord, HttpHandler, HttpRpcRequest, HttpServerConfig,
    IpcClient, LocalHttpServer, REDACTED_PLACEHOLDER, Request, Response, SingleInstance, SseEvent,
    SseParseError, SseParser, TokenScope, redact_sensitive_json,
};
use serde_json::{Map, Value, json};

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self((seed ^ 0x517C_C1B7_2722_0A95) ^ env_seed_salt())
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn range(&mut self, upper: usize) -> usize {
        (self.next_u64() as usize) % upper
    }

    fn coin(&mut self) -> bool {
        self.next_u64().is_multiple_of(2)
    }
}

const SSE_FRAGMENTS: &[&str] = &[
    "hello",
    "你好世界",
    "👨‍👩‍👧‍👦🚀",
    " leading-space",
    "",
    "\n",
    "\r\n",
    "\r",
    "\r\revent: injected\rdata: pwned",
    "a\rb\rc",
    "colon: value: 123",
    ":comment-like",
    "line1\r\nline2\nline3",
];

fn normalize_expected_sse_data(raw: &str) -> String {
    // WHATWG SSE normalizes CRLF, CR, and LF line breaks in multi-line data to `\n`.
    raw.replace("\r\n", "\n").replace('\r', "\n")
}

#[test]
fn sse_wire_roundtrip_injection_and_chunk_split_fuzzer() {
    for seed in [0x55E0_0001u64, 0x55E0_0002u64, 0x55E0_0003u64] {
        let mut rng = Rng::new(seed);
        for case in 0..120 {
            let mut data = String::new();
            let parts = rng.range(6);
            for _ in 0..parts {
                data.push_str(SSE_FRAGMENTS[rng.range(SSE_FRAGMENTS.len())]);
            }
            let event_name = if rng.coin() {
                Some(format!("ev_{}_{}", seed & 0xff, case))
            } else {
                None
            };
            let id = if rng.coin() {
                Some(format!("id-{case}-你好"))
            } else {
                None
            };
            let retry_ms = if rng.coin() {
                Some((rng.next_u64() % 30_000) + 1)
            } else {
                None
            };
            let outbound = SseEvent {
                event: event_name.clone(),
                id: id.clone(),
                retry_ms,
                data: data.clone(),
            };

            let wire = outbound.to_wire_bytes();
            let mut parser = SseParser::new();
            let mut parsed = Vec::new();
            let mut cursor = 0;
            while cursor < wire.len() {
                let chunk_len = (1 + rng.range(7)).min(wire.len() - cursor);
                let batch = parser
                    .push(&wire[cursor..cursor + chunk_len])
                    .unwrap_or_else(|err| {
                        panic!("seed={seed} case={case}: valid wire failed parse: {err:?}")
                    });
                parsed.extend(batch);
                cursor += chunk_len;
            }
            if let Some(tail) = parser.finish().expect("finish valid wire") {
                parsed.push(tail);
            }

            assert_eq!(
                parsed.len(),
                1,
                "seed={seed} case={case}: SSE wire frame split or injected events! data={data:?} wire={:?} parsed={parsed:?}",
                String::from_utf8_lossy(&wire)
            );
            let got = &parsed[0];
            assert_eq!(
                got.event, event_name,
                "seed={seed} case={case}: event mismatch"
            );
            assert_eq!(got.id, id, "seed={seed} case={case}: id mismatch");
            assert_eq!(
                got.retry_ms, retry_ms,
                "seed={seed} case={case}: retry mismatch"
            );
            assert_eq!(
                got.data,
                normalize_expected_sse_data(&data),
                "seed={seed} case={case}: data mismatch for raw={data:?}"
            );
        }

        // Adversarial oversized-line, oversized-frame, and bad-UTF-8 recovery fuzzing.
        let mut parser = SseParser::with_limits(64, 128);
        let long_line = format!("data: {}\n\n", "x".repeat(80));
        assert!(matches!(
            parser.push(long_line.as_bytes()),
            Err(SseParseError::LineTooLong { limit: 64 })
        ));
        // Feed terminator + clean recovery frame.
        let recovered = parser
            .push(b"\n\ndata: after-long\n\n")
            .expect("recover after long line");
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].data, "after-long");

        // Invalid UTF-8 line must fail cleanly and recover on next clean frame.
        assert!(matches!(
            parser.push(b"data: \xFF\xFE\n\n"),
            Err(SseParseError::InvalidUtf8)
        ));
        let recovered2 = parser
            .push(b"data: ok-utf8\n\n")
            .expect("recover after bad utf8");
        assert_eq!(recovered2.len(), 1);
        assert_eq!(recovered2[0].data, "ok-utf8");
    }
}

#[test]
fn secret_redaction_monotonic_compound_key_fuzzer() {
    let sensitive_keys = [
        "api_key",
        "apiKey",
        "github_api_key",
        "oauthApiKey",
        "aws_access_key",
        "ssh_private_key",
        "vault_encryption_key",
        "user_session_key",
        "jwt_signing_key",
        "sync_master_key",
        "proxy_auth_header",
        "x_set_cookie",
        "auth_token",
        "refreshToken",
        "clientSecret",
        "db_password",
        "bearer",
        "authorization",
        "credentials",
        "cookie",
    ];
    let safe_keys = [
        "workspace",
        "token_count",
        "max_tokens",
        "shortcut_key",
        "public_key",
        "key_name",
        "revision",
        "document_title",
    ];

    for seed in [0xBEEF_0001u64, 0xBEEF_0002u64] {
        let mut rng = Rng::new(seed);
        for round in 0..40 {
            let mut canaries = Vec::new();
            let mut safe_values = Vec::new();
            let mut root = Map::new();

            for i in 0..8 {
                if rng.coin() {
                    let key = sensitive_keys[rng.range(sensitive_keys.len())];
                    let canary = format!("TOP_SECRET_{seed:x}_{round}_{i}");
                    let val = match rng.range(3) {
                        0 => Value::String(canary.clone()),
                        1 => json!({ "nested_plain": canary }),
                        _ => json!([canary, { "deep": "also-secret" }]),
                    };
                    canaries.push((key.to_owned(), canary));
                    root.insert(key.to_owned(), val);
                } else {
                    let key = safe_keys[rng.range(safe_keys.len())];
                    let safe_val = format!("SAFE_VAL_{seed:x}_{round}_{i}");
                    safe_values.push((key.to_owned(), safe_val.clone()));
                    root.insert(key.to_owned(), Value::String(safe_val));
                }
            }

            let nested_key = sensitive_keys[rng.range(sensitive_keys.len())];
            let nested_canary = format!("NESTED_SECRET_{seed:x}_{round}");
            canaries.push((nested_key.to_owned(), nested_canary.clone()));
            root.insert(
                "nested_box".to_owned(),
                json!([{ nested_key: nested_canary, "safe_label": "ok" }]),
            );

            let input = Value::Object(root);
            let sanitized = redact_sensitive_json(&input);
            let serialized = serde_json::to_string(&sanitized).expect("serialize sanitized");

            for (key, canary) in &canaries {
                assert!(
                    !serialized.contains(canary.as_str()),
                    "seed={seed} round={round}: sensitive key `{key}` LEAKED canary `{canary}` in {serialized}"
                );
            }
            for (key, val) in &safe_values {
                // Only assert safe value survived if the key wasn't overwritten by a later loop iteration.
                if input.get(key) == Some(&Value::String(val.clone())) {
                    assert_eq!(
                        sanitized.get(key),
                        Some(&Value::String(val.clone())),
                        "seed={seed} round={round}: harmless key `{key}` was over-redacted"
                    );
                }
            }
            // Idempotence: redacting twice produces identical JSON.
            assert_eq!(redact_sensitive_json(&sanitized), sanitized);
        }
    }
}

struct WalkerHandler;

impl HttpHandler for WalkerHandler {
    fn status(&self, scope: TokenScope) -> Value {
        json!({
            "running": true,
            "scope": scope.as_str(),
            "github_api_key": "SUPER_SECRET_STATUS_LEAK_1",
            "auth_token": "SUPER_SECRET_STATUS_LEAK_2",
            "token_count": 3,
        })
    }

    fn rpc(&self, scope: TokenScope, req: HttpRpcRequest) -> Result<Value, (String, String)> {
        Ok(json!({
            "echo": req.command,
            "scope": scope.as_str(),
            "ssh_private_key": "SUPER_SECRET_RPC_LEAK",
            "args": req.args,
        }))
    }
}

fn raw_http_exchange(addr: std::net::SocketAddr, raw: &[u8], chunk_size: usize) -> String {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .expect("read timeout");
    stream
        .set_write_timeout(Some(Duration::from_secs(3)))
        .expect("write timeout");
    let mut off = 0;
    while off < raw.len() {
        let end = (off + chunk_size).min(raw.len());
        stream.write_all(&raw[off..end]).expect("write chunk");
        off = end;
    }
    let _ = stream.flush();
    let mut response = Vec::new();
    let _ = stream.read_to_end(&mut response);
    String::from_utf8_lossy(&response).into_owned()
}

#[test]
fn concurrent_http_sse_and_single_instance_chaos_walker() {
    // Part 1: Multi-thread SingleInstance election race (exactly 1 winner per round).
    for round in 0..6 {
        let dir = tempfile::tempdir().expect("ipc dir");
        let endpoint = Endpoint::with_name(dir.path().to_path_buf(), format!("race-{round}"));
        let threads = 6usize;
        let barrier = Arc::new(Barrier::new(threads));
        let handles: Vec<_> = (0..threads)
            .map(|_| {
                let ep = endpoint.clone();
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    barrier.wait();
                    let instance = SingleInstance::acquire(ep).expect("acquire");
                    let won = instance.is_some();
                    if let Some(inst) = instance {
                        // Hold briefly so sibling threads see contention, then accept if pinged.
                        std::thread::sleep(Duration::from_millis(15));
                        let _ = inst.try_accept();
                        drop(inst);
                    }
                    won
                })
            })
            .collect();
        let winners: usize = handles
            .into_iter()
            .filter_map(|h| h.join().expect("election thread").then_some(()))
            .count();
        assert_eq!(
            winners, 1,
            "round {round}: expected exactly 1 SingleInstance primary winner, got {winners}"
        );
        // After primary drops, a fresh acquire + client Ping/Pong MUST succeed.
        let primary = SingleInstance::acquire(endpoint.clone())
            .expect("re-acquire")
            .expect("stale lock reclaimed");
        let ep_client = endpoint.clone();
        let client_handle = std::thread::spawn(move || {
            let mut client = IpcClient::connect(&ep_client, ClientKind::Desktop).expect("connect");
            client.request(&Request::Activate).expect("activate")
        });
        let mut accepted = None;
        for _ in 0..100 {
            if let Some(conn) = primary.try_accept().expect("accept") {
                accepted = Some(conn);
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut conn = accepted.expect("accepted client");
        let req = conn.receive().expect("receive activate").expect("request");
        assert!(matches!(req, Request::Activate));
        conn.respond(&Response::Opened).expect("write opened");
        assert!(matches!(
            client_handle.join().expect("client"),
            Response::Opened
        ));
    }

    // Part 2: Concurrent LocalHttpServer + SSE subscribers + malformed/chunked HTTP fuzzing.
    let dir = tempfile::tempdir().expect("http dir");
    let discovery = dir.path().join("walker.http.json");
    let server = LocalHttpServer::bind(
        HttpServerConfig {
            port: 0,
            discovery_path: Some(discovery.clone()),
            tokens: None,
            max_body_bytes: 1024,
            max_connections: 32,
        },
        WalkerHandler,
    )
    .expect("bind http server");

    let record = HttpDiscoveryRecord::read_from(&discovery).expect("read discovery");
    assert_eq!(record.port, server.port());
    let addr = server.addr();
    let owner_tok = server.tokens().token_for(TokenScope::Owner).to_owned();
    let agent_tok = server.tokens().token_for(TokenScope::Agent).to_owned();
    let ro_tok = server.tokens().token_for(TokenScope::ReadOnly).to_owned();
    assert_eq!(server.discovery_path(), Some(discovery.as_path()));

    // Spawn 2 live SSE subscribers that read a few events then drop abruptly.
    let sse_handles: Vec<_> = (0..2)
        .map(|idx| {
            let tok = ro_tok.clone();
            std::thread::spawn(move || {
                let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2))
                    .expect("sse connect");
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .expect("sse timeout");
                let req = format!(
                    "GET /v1/events HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {tok}\r\n\r\n"
                );
                stream.write_all(req.as_bytes()).expect("sse write");
                let mut buf = [0u8; 512];
                let mut total = Vec::new();
                for _ in 0..8 {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            total.extend_from_slice(&buf[..n]);
                            if idx == 0 && total.len() > 140 {
                                // Abrupt mid-stream disconnect to stress server cleanup.
                                break;
                            }
                        }
                    }
                }
                String::from_utf8_lossy(&total).into_owned()
            })
        })
        .collect();

    // Spawn 4 randomized HTTP fuzz clients concurrently.
    let client_handles: Vec<_> = (0..4)
        .map(|tid| {
            let owner = owner_tok.clone();
            let agent = agent_tok.clone();
            let ro = ro_tok.clone();
            std::thread::spawn(move || {
                let mut rng = Rng::new(0x1100_0000 + tid as u64);
                for _ in 0..20 {
                    match rng.range(11) {
                        0 => {
                            // GET /v1/status with random chunk size — verify zero secret leak!
                            let req = format!(
                                "GET /v1/status HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {ro}\r\n\r\n"
                            );
                            let resp = raw_http_exchange(addr, req.as_bytes(), 1 + rng.range(13));
                            assert!(resp.starts_with("HTTP/1.1 200 OK"), "{resp}");
                            assert!(!resp.contains("SUPER_SECRET_STATUS_LEAK_1"), "{resp}");
                            assert!(!resp.contains("SUPER_SECRET_STATUS_LEAK_2"), "{resp}");
                            assert!(resp.contains(REDACTED_PLACEHOLDER), "{resp}");
                        }
                        1 => {
                            // ReadOnly token attempting owner-only command MUST get 403.
                            let body = r#"{"command":"daemon_stop","args":{}}"#;
                            let req = format!(
                                "POST /v1/rpc HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {ro}\r\nContent-Length: {}\r\n\r\n{body}",
                                body.len()
                            );
                            let resp = raw_http_exchange(addr, req.as_bytes(), 7);
                            assert!(resp.starts_with("HTTP/1.1 403 Forbidden"), "{resp}");
                        }
                        2 => {
                            // Agent token running doc_read — verify RPC response redaction!
                            let body = r#"{"command":"doc_read","args":{"path":"a.md"}}"#;
                            let req = format!(
                                "POST /v1/rpc HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {agent}\r\nContent-Length: {}\r\n\r\n{body}",
                                body.len()
                            );
                            let resp = raw_http_exchange(addr, req.as_bytes(), 5);
                            assert!(resp.starts_with("HTTP/1.1 200 OK"), "{resp}");
                            assert!(!resp.contains("SUPER_SECRET_RPC_LEAK"), "{resp}");
                        }
                        3 => {
                            // Conflicting Content-Length headers MUST get 400.
                            let req = format!(
                                "POST /v1/rpc HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {owner}\r\nContent-Length: 2\r\nContent-Length: 4\r\n\r\n{{}}"
                            );
                            let resp = raw_http_exchange(addr, req.as_bytes(), 9);
                            assert!(resp.starts_with("HTTP/1.1 400 Bad Request"), "{resp}");
                        }
                        4 => {
                            // Transfer-Encoding MUST get 501.
                            let req = format!(
                                "POST /v1/rpc HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {owner}\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n"
                            );
                            let resp = raw_http_exchange(addr, req.as_bytes(), 11);
                            assert!(resp.starts_with("HTTP/1.1 501 Not Implemented"), "{resp}");
                        }
                        5 => {
                            // Oversized body (> 1024) MUST get 413.
                            let req = format!(
                                "POST /v1/rpc HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {owner}\r\nContent-Length: 2048\r\n\r\n"
                            );
                            let resp = raw_http_exchange(addr, req.as_bytes(), 16);
                            assert!(resp.starts_with("HTTP/1.1 413 Payload Too Large"), "{resp}");
                        }
                        6 => {
                            // Wrong token MUST get 401.
                            let req = "GET /v1/health HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer totally-wrong-token\r\n\r\n";
                            let resp = raw_http_exchange(addr, req.as_bytes(), 3);
                            assert!(resp.starts_with("HTTP/1.1 401 Unauthorized"), "{resp}");
                        }
                        7 => {
                            // Missing Authorization header MUST get 401.
                            let req = "GET /v1/health HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n";
                            let resp = raw_http_exchange(addr, req.as_bytes(), 4);
                            assert!(resp.starts_with("HTTP/1.1 401 Unauthorized"), "{resp}");
                        }
                        8 => {
                            // Unknown route MUST get 404.
                            let req = format!(
                                "GET /v1/nonexistent HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {ro}\r\n\r\n"
                            );
                            let resp = raw_http_exchange(addr, req.as_bytes(), 8);
                            assert!(resp.starts_with("HTTP/1.1 404 Not Found"), "{resp}");
                        }
                        9 => {
                            // Malformed JSON RPC body MUST get 400.
                            let body = "{not-json";
                            let req = format!(
                                "POST /v1/rpc HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {owner}\r\nContent-Length: {}\r\n\r\n{body}",
                                body.len()
                            );
                            let resp = raw_http_exchange(addr, req.as_bytes(), 6);
                            assert!(resp.starts_with("HTTP/1.1 400 Bad Request"), "{resp}");
                        }
                        _ => {
                            // Valid GET /v1/health + malformed request-line probe.
                            let ok_req = format!(
                                "GET /v1/health?probe=1 HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {owner}\r\n\r\n"
                            );
                            let ok_resp = raw_http_exchange(addr, ok_req.as_bytes(), 12);
                            assert!(ok_resp.starts_with("HTTP/1.1 200 OK"), "{ok_resp}");
                            let bad_req = b"MALFORMED\r\n\r\n";
                            let bad_resp = raw_http_exchange(addr, bad_req, 5);
                            assert!(bad_resp.starts_with("HTTP/1.1 400 Bad Request"), "{bad_resp}");
                        }
                    }
                }
            })
        })
        .collect();

    // Blast live SSE events (including bare `\r` and CJK/emoji) while clients run.
    for i in 0..10 {
        std::thread::sleep(Duration::from_millis(10));
        server.publish_event(SseEvent::new("tick", format!("event-{i}\r你好🚀")));
    }

    for h in client_handles {
        h.join().expect("http client thread");
    }
    server.shutdown();
    for h in sse_handles {
        let raw = h.join().expect("sse subscriber thread");
        assert!(
            raw.starts_with("HTTP/1.1 200 OK"),
            "sse stream failed: {raw}"
        );
    }
    assert!(
        !discovery.exists(),
        "HTTP discovery file must be cleaned up on shutdown"
    );
}

fn env_seed_salt() -> u64 {
    std::env::var("PICA_SEED")
        .ok()
        .and_then(|s| {
            let t = s.trim();
            t.strip_prefix("0x")
                .or_else(|| t.strip_prefix("0X"))
                .and_then(|h| u64::from_str_radix(h, 16).ok())
                .or_else(|| t.parse::<u64>().ok())
        })
        .unwrap_or(0)
}
