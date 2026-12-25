#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::io::{self, Cursor, Read, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;

use crate::deadline::StreamTimeout;
use crate::framing::{FramedConnection, FramedStream, read_json, write_json};
use crate::http::{HttpDiscoveryRecord, HttpServerConfig, ScopedTokens, TokenScope};
use crate::protocol::{ClientKind, Handshake, LEGACY_VERSION, PROTOCOL_VERSION, Request, Response};
use crate::sse::{EventBroadcaster, SseEvent, SseParseError, SseParser};
use crate::transport::{IpcError, MAX_HANDSHAKE_BYTES, MAX_MESSAGE_BYTES};

#[derive(Default)]
struct MockInner {
    read: Cursor<Vec<u8>>,
    write: Vec<u8>,
    interrupt_once: bool,
    read_timeouts: Vec<Option<Duration>>,
    write_timeouts: Vec<Option<Duration>>,
}

#[derive(Clone, Default)]
struct MockStream(Arc<Mutex<MockInner>>);

impl MockStream {
    fn with_input(bytes: Vec<u8>) -> Self {
        Self(Arc::new(Mutex::new(MockInner {
            read: Cursor::new(bytes),
            ..MockInner::default()
        })))
    }

    fn written(&self) -> Vec<u8> {
        self.0.lock().unwrap().write.clone()
    }
}

impl Read for MockStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.read_stream(buf)
    }
}

impl Write for MockStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().write.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl StreamTimeout for MockStream {
    fn set_stream_read_timeout(&self, dur: Option<Duration>) -> io::Result<()> {
        self.0.lock().unwrap().read_timeouts.push(dur);
        Ok(())
    }

    fn set_stream_write_timeout(&self, dur: Option<Duration>) -> io::Result<()> {
        self.0.lock().unwrap().write_timeouts.push(dur);
        Ok(())
    }

    fn read_stream(&self, buf: &mut [u8]) -> io::Result<usize> {
        let mut inner = self.0.lock().unwrap();
        if inner.interrupt_once {
            inner.interrupt_once = false;
            return Err(io::Error::new(io::ErrorKind::Interrupted, "retry"));
        }
        inner.read.read(buf)
    }
}

fn encode_frame<T: serde::Serialize>(val: &T) -> Vec<u8> {
    let mut out = Vec::new();
    write_json(&mut out, val, MAX_MESSAGE_BYTES).unwrap();
    out
}

#[test]
fn framing_write_read_handshakes_and_rpc_branches_without_sockets() {
    // BoundedBuffer overflow.
    let mut sink = Vec::new();
    assert!(matches!(
        write_json(&mut sink, &"x".repeat(64), 16),
        Err(IpcError::FrameTooLarge { limit: 16 })
    ));

    // Clean EOF, truncated length header, oversized length, invalid JSON.
    assert!(matches!(
        read_json::<Response>(&mut Cursor::new(Vec::<u8>::new()), 128),
        Ok(None)
    ));
    assert!(read_json::<Response>(&mut Cursor::new(vec![0, 0]), 128).is_err());
    assert!(matches!(
        read_json::<Response>(&mut Cursor::new(200_u32.to_be_bytes().to_vec()), 128),
        Err(IpcError::FrameTooLarge { limit: 128 })
    ));
    let mut bad_json = 3_u32.to_be_bytes().to_vec();
    bad_json.extend_from_slice(b"{no");
    assert!(matches!(
        read_json::<Response>(&mut Cursor::new(bad_json), 128),
        Err(IpcError::Protocol(_))
    ));

    // FramedStream accessors, Debug, timeouts.
    let mut fs = FramedStream::new(MockStream::default());
    assert!(format!("{fs:?}").contains("FramedStream"));
    let _ = fs.get_ref();
    let _ = fs.get_mut();
    fs.use_long_request_timeout().unwrap();
    let resp = Response::Opened;
    fs.write_frame(&resp, MAX_HANDSHAKE_BYTES).unwrap();
    let written = fs.into_inner().written();
    let mut reader = FramedStream::new(MockStream::with_input(written));
    assert_eq!(
        reader.read_frame::<Response>(MAX_HANDSHAKE_BYTES).unwrap(),
        Some(Response::Opened)
    );

    // accept_handshake: missing, invalid JSON, bad token, version mismatch, legacy, valid.
    assert!(FramedStream::accept_handshake(MockStream::with_input(Vec::new()), None).is_err());
    let mut garbage = 3_u32.to_be_bytes().to_vec();
    garbage.extend_from_slice(b"abc");
    assert!(FramedStream::accept_handshake(MockStream::with_input(garbage), None).is_err());

    let no_tok = encode_frame(&Handshake::new(ClientKind::Cli));
    assert!(
        FramedStream::accept_handshake(MockStream::with_input(no_tok), Some("secret")).is_err()
    );

    let bad_ver = encode_frame(&Handshake {
        version: 99,
        kind: ClientKind::Cli,
        workspace: None,
        auth_token: Some("secret".to_owned()),
    });
    assert!(matches!(
        FramedStream::accept_handshake(MockStream::with_input(bad_ver), Some("secret")),
        Err(IpcError::VersionMismatch { .. })
    ));

    let legacy = encode_frame(&Handshake {
        version: LEGACY_VERSION,
        kind: ClientKind::Desktop,
        workspace: None,
        auth_token: Some("secret".to_owned()),
    });
    let (server, hs) =
        FramedStream::accept_handshake(MockStream::with_input(legacy), Some("secret")).unwrap();
    assert_eq!(hs.version, LEGACY_VERSION);
    let _ = server;

    let valid_hs = encode_frame(&Handshake {
        version: PROTOCOL_VERSION,
        kind: ClientKind::Cli,
        workspace: None,
        auth_token: Some("secret".to_owned()),
    });
    let conn = FramedConnection::accept(MockStream::with_input(valid_hs), Some("secret")).unwrap();
    assert_eq!(conn.kind(), ClientKind::Cli);
    assert!(conn.workspace().is_none());

    // connect_handshake: Ready match, Ready mismatch, Remote error, unexpected variant, EOF.
    let hs = Handshake {
        version: PROTOCOL_VERSION,
        kind: ClientKind::Cli,
        workspace: None,
        auth_token: None,
    };
    assert!(
        FramedStream::connect_handshake(
            MockStream::with_input(encode_frame(&Response::Ready {
                version: PROTOCOL_VERSION
            })),
            &hs
        )
        .is_ok()
    );
    assert!(matches!(
        FramedStream::connect_handshake(
            MockStream::with_input(encode_frame(&Response::Ready { version: 99 })),
            &hs
        ),
        Err(IpcError::VersionMismatch { .. })
    ));
    assert!(matches!(
        FramedStream::connect_handshake(
            MockStream::with_input(encode_frame(&Response::error_with_hint(
                "busy", "wait", "retry"
            ))),
            &hs
        ),
        Err(IpcError::Remote { .. })
    ));
    assert!(
        FramedStream::connect_handshake(
            MockStream::with_input(encode_frame(&Response::Opened)),
            &hs
        )
        .is_err()
    );
    assert!(FramedStream::connect_handshake(MockStream::with_input(Vec::new()), &hs).is_err());

    // receive_request: EOF, Interrupted retry + valid frame.
    let mut eof_s = FramedStream::new(MockStream::with_input(Vec::new()));
    assert!(eof_s.receive_request().unwrap().is_none());
    let req_bytes = encode_frame(&Request::Activate);
    let retry_stream = MockStream::with_input(req_bytes);
    retry_stream.0.lock().unwrap().interrupt_once = true;
    let mut retry_s = FramedStream::new(retry_stream);
    assert_eq!(retry_s.receive_request().unwrap(), Some(Request::Activate));
    retry_s.respond(&Response::Opened).unwrap();

    // request + command_request branches.
    let mut ok_cmd = FramedStream::new(MockStream::with_input(encode_frame(
        &Response::CommandResult {
            data: json!({"ok": true}),
        },
    )));
    assert_eq!(
        ok_cmd
            .command_request(None, "ui_status", json!({}), Some("test".to_owned()), None)
            .unwrap(),
        json!({"ok": true})
    );
    let mut bad_cmd = FramedStream::new(MockStream::with_input(encode_frame(&Response::Opened)));
    assert!(
        bad_cmd
            .command_request(None, "ui_status", json!({}), None, None)
            .is_err()
    );
    let mut err_req = FramedStream::new(MockStream::with_input(encode_frame(&Response::error(
        "denied", "no",
    ))));
    assert!(matches!(
        err_req.request(&Request::Activate),
        Err(IpcError::Remote { .. })
    ));
    let mut eof_req = FramedStream::new(MockStream::with_input(Vec::new()));
    assert!(eof_req.request(&Request::Activate).is_err());
}

#[test]
fn sse_parser_and_broadcaster_cover_errors_and_lifecycle() {
    let mut parser = SseParser::default();
    let evs = parser
        .push(b"\xef\xbb\xbf: comment\r\nevent: ping\r\nid: a\x00b\nid: 7\nretry: 1500\nretry: bad\nflag\ndata: hello\ndata: world\n\n")
        .unwrap();
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0].event.as_deref(), Some("ping"));
    assert_eq!(evs[0].id.as_deref(), Some("7"));
    assert_eq!(evs[0].retry_ms, Some(1500));
    assert_eq!(evs[0].data, "hello\nworld");

    // Trailing frame flushed by finish() without empty line.
    assert!(parser.push(b"data: tail").unwrap().is_empty());
    assert_eq!(parser.finish().unwrap().unwrap().data, "tail");

    // LineTooLong discard + finish.
    let mut line_cap = SseParser::with_limits(8, 64);
    assert!(matches!(
        line_cap.push(b"data: 1234567890"),
        Err(SseParseError::LineTooLong { limit: 8 })
    ));
    assert!(line_cap.finish().unwrap().is_none());
    assert!(matches!(
        line_cap.push(b"data: 1234567890\n\n"),
        Err(SseParseError::LineTooLong { limit: 8 })
    ));

    // FrameTooLarge discard + recovery.
    let mut frame_cap = SseParser::with_limits(64, 8);
    assert!(matches!(
        frame_cap.push(b"data: 12345\ndata: 67890\n"),
        Err(SseParseError::FrameTooLarge { limit: 8 })
    ));
    assert!(frame_cap.finish().unwrap().is_none());

    // Invalid UTF-8.
    let mut utf8_p = SseParser::new();
    assert!(matches!(
        utf8_p.push(b"data: \xff\xfe\n\n"),
        Err(SseParseError::InvalidUtf8)
    ));

    // Broadcaster subscribe, publish, drop pruning, and close.
    let b = EventBroadcaster::default();
    let sub1 = b.subscribe().unwrap();
    let sub2 = b.subscribe().unwrap();
    assert_eq!(b.subscriber_count(), 2);
    drop(sub2);
    let sent = b.publish(SseEvent::new("tick", "1"));
    assert_eq!(sent, 1);
    assert_eq!(b.subscriber_count(), 1);
    assert_eq!(
        sub1.recv_timeout(Duration::from_millis(200)).unwrap().data,
        "1"
    );
    b.close();
    assert!(b.subscribe().is_none());
    assert_eq!(b.publish(SseEvent::new("tick", "2")), 0);
}

#[test]
fn http_tokens_discovery_and_config_cover_validation_branches() {
    let tokens = ScopedTokens::generate().unwrap();
    assert_eq!(tokens.verify(""), None);
    assert_eq!(tokens.verify("wrong"), None);
    assert_eq!(
        tokens.verify(tokens.token_for(TokenScope::Owner)),
        Some(TokenScope::Owner)
    );
    assert_eq!(
        tokens.verify(tokens.token_for(TokenScope::Agent)),
        Some(TokenScope::Agent)
    );
    assert_eq!(
        tokens.verify(tokens.token_for(TokenScope::ReadOnly)),
        Some(TokenScope::ReadOnly)
    );

    let cfg = HttpServerConfig {
        tokens: Some(tokens.clone()),
        ..HttpServerConfig::default()
    };
    assert!(format!("{cfg:?}").contains("[redacted]"));

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("daemon.http.json");
    assert!(HttpDiscoveryRecord::read_from(&path).is_err());

    fs::write(&path, vec![b' '; MAX_HANDSHAKE_BYTES + 1]).unwrap();
    assert!(matches!(
        HttpDiscoveryRecord::read_from(&path),
        Err(IpcError::FrameTooLarge { .. })
    ));

    fs::write(&path, b"{bad").unwrap();
    assert!(HttpDiscoveryRecord::read_from(&path).is_err());

    let bad_ver = HttpDiscoveryRecord {
        version: 99,
        host: "127.0.0.1".to_owned(),
        port: 12345,
        pid: 1,
        tokens: tokens.clone(),
    };
    assert!(format!("{bad_ver:?}").contains("[redacted]"));
    fs::write(&path, serde_json::to_vec(&bad_ver).unwrap()).unwrap();
    assert!(matches!(
        HttpDiscoveryRecord::read_from(&path),
        Err(IpcError::VersionMismatch { .. })
    ));

    let bad_host = HttpDiscoveryRecord {
        version: 1,
        host: "0.0.0.0".to_owned(),
        port: 12345,
        pid: 1,
        tokens: tokens.clone(),
    };
    fs::write(&path, serde_json::to_vec(&bad_host).unwrap()).unwrap();
    assert!(HttpDiscoveryRecord::read_from(&path).is_err());

    let bad_port = HttpDiscoveryRecord {
        version: 1,
        host: "127.0.0.1".to_owned(),
        port: 0,
        pid: 1,
        tokens: tokens.clone(),
    };
    fs::write(&path, serde_json::to_vec(&bad_port).unwrap()).unwrap();
    assert!(HttpDiscoveryRecord::read_from(&path).is_err());

    let good = HttpDiscoveryRecord {
        version: 1,
        host: "127.0.0.1".to_owned(),
        port: 43210,
        pid: 42,
        tokens,
    };
    fs::write(&path, serde_json::to_vec(&good).unwrap()).unwrap();
    let loaded = HttpDiscoveryRecord::read_from(&path).unwrap();
    assert_eq!(loaded.port, 43210);
    assert_eq!(loaded.pid, 42);
}
