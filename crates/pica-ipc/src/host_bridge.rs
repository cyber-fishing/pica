//! Shared channel-backed HTTP/RPC adapter and bounded SSE event ring for Pica's
//! persistent single-writer hosts (`pica daemon` and `pica-desktop --serve`).

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::{
    EventBroadcaster, HttpHandler, HttpRpcRequest, Response, SseEvent, TokenScope,
    redact_sensitive_json, required_scope_for_command,
};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(180);
const POLL_SLICE: Duration = Duration::from_millis(25);

/// One serialized RPC command sent from an IPC or HTTP peer thread to the host loop.
pub struct HostRequest {
    /// Target workspace directory, if supplied.
    pub workspace: Option<PathBuf>,
    /// Semantic command slug (e.g. `"daemon_status"`, `"workspace_search_structured"`).
    pub command: String,
    /// JSON command arguments.
    pub args: Value,
    /// Client identifier recorded for attribution and logging.
    pub client: String,
    /// Optional write-mode override (`"read-only"`, `"auto-apply"`, etc.).
    pub mode: Option<String>,
    /// Optional HTTP bearer scope used by single-host servers.
    pub scope: Option<TokenScope>,
    /// One-shot response channel awaited by the peer thread.
    pub reply_tx: SyncSender<Response>,
}

/// Host-specific labels and response flags for [`ChannelHttpHandler`].
#[derive(Clone, Copy, Debug)]
pub struct HostHttpConfig {
    /// Status command dispatched on `GET /v1/status`.
    pub status_command: &'static str,
    /// Short human label used in timeout/shutdown error messages.
    pub host_label: &'static str,
    /// Whether synthetic/fallback status responses include `"live": bool`.
    pub include_live_field: bool,
}

/// [`HttpHandler`] that forwards `/v1/*` requests to a single-writer host thread.
pub struct ChannelHttpHandler {
    tx: Sender<HostRequest>,
    shutdown: Arc<AtomicBool>,
    config: HostHttpConfig,
}

impl ChannelHttpHandler {
    /// Creates a new channel-backed HTTP handler.
    #[must_use]
    pub fn new(tx: Sender<HostRequest>, shutdown: Arc<AtomicBool>, config: HostHttpConfig) -> Self {
        Self {
            tx,
            shutdown,
            config,
        }
    }

    fn send_and_wait(&self, req: HostRequest, reply_rx: &Receiver<Response>) -> Response {
        let label = self.config.host_label;
        if self.tx.send(req).is_err() {
            return Response::error("shutting_down", format!("{label} is shutting down"));
        }
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        loop {
            if self.shutdown.load(Ordering::Acquire) {
                return Response::error("shutting_down", format!("{label} is shutting down"));
            }
            let now = Instant::now();
            if now >= deadline {
                return Response::error(
                    "timeout",
                    format!("{label} timed out processing HTTP request"),
                );
            }
            let slice = (deadline - now).min(POLL_SLICE);
            match reply_rx.recv_timeout(slice) {
                Ok(resp) => return resp,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Response::error("shutting_down", format!("{label} disconnected"));
                }
            }
        }
    }
}

impl HttpHandler for ChannelHttpHandler {
    fn status(&self, scope: TokenScope) -> Value {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let req = HostRequest {
            workspace: None,
            command: self.config.status_command.to_owned(),
            args: json!({}),
            client: "pica-http".to_owned(),
            mode: Some("read-only".to_owned()),
            scope: Some(scope),
            reply_tx,
        };
        match self.send_and_wait(req, &reply_rx) {
            Response::CommandResult { mut data } => {
                if let Some(obj) = data.as_object_mut() {
                    obj.insert("scope".to_owned(), json!(scope.as_str()));
                }
                redact_sensitive_json(&data)
            }
            Response::Error {
                code,
                message,
                hint,
            } => {
                if self.config.include_live_field {
                    json!({
                        "live": false,
                        "running": false,
                        "error": { "code": code, "message": message, "hint": hint },
                    })
                } else {
                    json!({
                        "running": false,
                        "error": { "code": code, "message": message, "hint": hint },
                    })
                }
            }
            Response::Opened | Response::Ready { .. } => {
                if self.config.include_live_field {
                    json!({ "live": true, "running": true })
                } else {
                    json!({ "running": true })
                }
            }
        }
    }

    fn rpc(&self, scope: TokenScope, request: HttpRpcRequest) -> Result<Value, (String, String)> {
        let required = required_scope_for_command(&request.command);
        if !scope.satisfies(required) {
            return Err((
                "forbidden".to_owned(),
                format!(
                    "scope '{}' cannot invoke '{}' (requires '{}')",
                    scope.as_str(),
                    request.command,
                    required.as_str(),
                ),
            ));
        }
        let effective_mode = if scope == TokenScope::ReadOnly {
            Some("read-only".to_owned())
        } else {
            request.mode
        };
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let req = HostRequest {
            workspace: request.workspace,
            command: request.command,
            args: request.args,
            client: request.client.unwrap_or_else(|| "pica-http".to_owned()),
            mode: effective_mode,
            scope: Some(scope),
            reply_tx,
        };
        match self.send_and_wait(req, &reply_rx) {
            Response::CommandResult { data } => Ok(redact_sensitive_json(&data)),
            Response::Error { code, message, .. } => Err((code, message)),
            Response::Opened | Response::Ready { .. } => Ok(json!({ "opened": true })),
        }
    }
}

/// Bounded ring buffer of redacted workspace events published over SSE.
pub struct EventRing {
    source: &'static str,
    max_events: usize,
    events: VecDeque<(u64, Value)>,
    latest_seq: u64,
}

impl EventRing {
    /// Creates an empty event ring tagged with `source` and capped at `max_events`.
    #[must_use]
    pub fn new(source: &'static str, max_events: usize) -> Self {
        Self {
            source,
            max_events,
            events: VecDeque::new(),
            latest_seq: 0,
        }
    }

    /// Redacts, stamps, appends, and broadcasts one event over `broadcaster`.
    pub fn push(
        &mut self,
        workspace: &Path,
        event_name: &str,
        extra: Value,
        broadcaster: &EventBroadcaster,
    ) {
        self.latest_seq = self.latest_seq.saturating_add(1);
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0_u64, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        let clean_extra = redact_sensitive_json(&extra);
        let mut payload = json!({
            "seq": self.latest_seq,
            "event": event_name,
            "source": self.source,
            "timestamp_ms": ts,
            "workspace": workspace.display().to_string(),
        });
        if let (Some(obj), Some(map)) = (payload.as_object_mut(), clean_extra.as_object()) {
            obj.extend(map.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        if self.events.len() >= self.max_events {
            self.events.pop_front();
        }
        self.events.push_back((self.latest_seq, payload.clone()));
        if let Ok(sse_ev) = SseEvent::json(event_name, &payload) {
            let _ = broadcaster.publish(sse_ev.with_id(self.latest_seq.to_string()));
        }
    }

    /// Returns copies of all retained events with `seq > since`.
    #[must_use]
    pub fn events_since(&self, since: u64) -> Vec<Value> {
        self.events
            .iter()
            .filter(|(seq, _)| *seq > since)
            .map(|(_, payload)| payload.clone())
            .collect()
    }

    /// Returns the most recent sequence number assigned by this ring.
    #[must_use]
    pub const fn latest_seq(&self) -> u64 {
        self.latest_seq
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_ring_caps_redacts_and_broadcasts_sse() {
        let broadcaster = EventBroadcaster::new();
        let sub = broadcaster.subscribe().expect("subscribe");
        let mut ring = EventRing::new("test", 2);
        let ws = Path::new("/tmp/ws");
        ring.push(
            ws,
            "document_saved",
            json!({ "path": "a.md", "token": "super-secret" }),
            &broadcaster,
        );
        ring.push(
            ws,
            "file_changed",
            json!({ "paths": ["b.md"] }),
            &broadcaster,
        );
        ring.push(ws, "workspace_rescan", json!({}), &broadcaster);
        assert_eq!(ring.latest_seq(), 3);
        let kept = ring.events_since(1);
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0]["seq"], 2);
        assert_eq!(kept[1]["seq"], 3);
        let first_sse = sub
            .recv_timeout(Duration::from_millis(50))
            .expect("sse event");
        assert!(!first_sse.data.contains("super-secret"));
        assert!(first_sse.data.contains(crate::REDACTED_PLACEHOLDER));
    }

    #[test]
    fn channel_http_handler_enforces_scope_and_roundtrips_status_and_rpc() {
        let (tx, rx) = mpsc::channel::<HostRequest>();
        let shutdown = Arc::new(AtomicBool::new(false));
        let handler = ChannelHttpHandler::new(
            tx,
            shutdown,
            HostHttpConfig {
                status_command: "ui_status",
                host_label: "headless host",
                include_live_field: true,
            },
        );
        let worker = std::thread::spawn(move || {
            for req in rx {
                let _ = req.reply_tx.send(Response::CommandResult {
                    data: json!({ "cmd": req.command, "mode": req.mode }),
                });
            }
        });
        let status = handler.status(TokenScope::ReadOnly);
        assert_eq!(status["cmd"], "ui_status");
        assert_eq!(status["scope"], "read_only");

        let denied = handler.rpc(
            TokenScope::ReadOnly,
            HttpRpcRequest {
                workspace: None,
                command: "doc_apply_edits".to_owned(),
                args: json!({}),
                client: None,
                mode: None,
            },
        );
        assert_eq!(denied.unwrap_err().0, "forbidden");

        let read_ok = handler
            .rpc(
                TokenScope::ReadOnly,
                HttpRpcRequest {
                    workspace: None,
                    command: "doc_read".to_owned(),
                    args: json!({ "path": "a.md" }),
                    client: None,
                    mode: Some("auto-apply".to_owned()),
                },
            )
            .expect("read ok");
        assert_eq!(read_ok["mode"], "read-only");
        drop(handler);
        worker.join().expect("worker");
    }
}
