//! Pure-stdlib Server-Sent Events (SSE) byte-buffered parser, encoder, and
//! thread-safe broadcaster.
//!
//! Enforces strict memory bounds ([`SSE_MAX_LINE_BYTES`] = 1 MiB per line,
//! [`SSE_MAX_FRAME_BYTES`] = 4 MiB per event frame) and accumulates raw bytes
//! until line terminators so multi-byte UTF-8 sequences split across arbitrary
//! TCP chunks never panic or corrupt characters.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use serde::{Deserialize, Serialize};

/// Maximum length of one SSE line (1 MiB).
pub const SSE_MAX_LINE_BYTES: usize = 1 << 20;
/// Maximum accumulated size of one SSE event frame (4 MiB).
pub const SSE_MAX_FRAME_BYTES: usize = 4 << 20;

const DEFAULT_SUBSCRIBER_CAPACITY: usize = 256;

/// One parsed or outbound Server-Sent Event frame.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SseEvent {
    /// Optional event type (`event:` field).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
    /// Optional event identifier (`id:` field).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Optional client retry hint in milliseconds (`retry:` field).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_ms: Option<u64>,
    /// Joined payload from one or more `data:` lines.
    pub data: String,
}

impl SseEvent {
    /// Creates an event carrying `event` type and string `data`.
    #[must_use]
    pub fn new(event: impl Into<String>, data: impl Into<String>) -> Self {
        Self {
            event: Some(event.into()),
            id: None,
            retry_ms: None,
            data: data.into(),
        }
    }

    /// Creates a JSON-encoded event payload.
    ///
    /// # Errors
    ///
    /// Returns a JSON serialization error if `payload` cannot be encoded.
    pub fn json(
        event: impl Into<String>,
        payload: &serde_json::Value,
    ) -> Result<Self, serde_json::Error> {
        Ok(Self {
            event: Some(event.into()),
            id: None,
            retry_ms: None,
            data: serde_json::to_string(payload)?,
        })
    }

    /// Attaches an SSE `id:` field.
    #[must_use]
    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Attaches an SSE `retry:` hint in milliseconds.
    #[must_use]
    pub const fn with_retry_ms(mut self, retry_ms: u64) -> Self {
        self.retry_ms = Some(retry_ms);
        self
    }

    /// Encodes the event as a valid `text/event-stream` wire frame terminated by `\n\n`.
    #[must_use]
    pub fn to_wire_bytes(&self) -> Vec<u8> {
        let mut out = String::new();
        if let Some(id) = &self.id {
            let safe = strip_line_breaks(id);
            out.push_str("id: ");
            out.push_str(&safe);
            out.push('\n');
        }
        if let Some(event) = &self.event {
            let safe = strip_line_breaks(event);
            out.push_str("event: ");
            out.push_str(&safe);
            out.push('\n');
        }
        if let Some(retry_ms) = self.retry_ms {
            out.push_str("retry: ");
            out.push_str(&retry_ms.to_string());
            out.push('\n');
        }
        if self.data.is_empty() {
            out.push_str("data:\n");
        } else {
            // Split on `\r\n`, `\n`, and bare `\r` so no raw CR can ever
            // truncate data or inject extra SSE fields/events on the wire.
            let bytes = self.data.as_bytes();
            let mut start = 0;
            let mut i = 0;
            while i < bytes.len() {
                if bytes[i] == b'\r' || bytes[i] == b'\n' {
                    out.push_str("data: ");
                    out.push_str(&self.data[start..i]);
                    out.push('\n');
                    if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
                        i += 2;
                    } else {
                        i += 1;
                    }
                    start = i;
                } else {
                    i += 1;
                }
            }
            out.push_str("data: ");
            out.push_str(&self.data[start..]);
            out.push('\n');
        }
        out.push('\n');
        out.into_bytes()
    }
}

fn strip_line_breaks(input: &str) -> String {
    input
        .chars()
        .filter(|&c| c != '\r' && c != '\n' && c != '\0')
        .collect()
}

/// Errors returned by [`SseParser`] when a stream violates byte limits or UTF-8.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SseParseError {
    /// A single SSE line exceeded the configured byte cap.
    #[error("SSE line exceeds the {limit}-byte limit")]
    LineTooLong {
        /// Maximum allowed bytes per line.
        limit: usize,
    },
    /// One event frame accumulated more bytes than the configured frame cap.
    #[error("SSE frame exceeds the {limit}-byte limit")]
    FrameTooLarge {
        /// Maximum allowed bytes per frame.
        limit: usize,
    },
    /// A completed line was not valid UTF-8.
    #[error("SSE stream contains invalid UTF-8")]
    InvalidUtf8,
}

/// Byte-buffered incremental parser for `text/event-stream` streams.
///
/// Accumulates raw bytes per line until `\n`, `\r\n`, or `\r` so UTF-8
/// multi-byte characters split arbitrarily across chunk boundaries decode
/// losslessly without panicking.
#[derive(Debug)]
pub struct SseParser {
    max_line_bytes: usize,
    max_frame_bytes: usize,
    line_buf: Vec<u8>,
    pending_cr: bool,
    seen_first_line: bool,
    discarding_line: bool,
    discarding_frame: bool,
    frame_bytes: usize,
    event: Option<String>,
    id: Option<String>,
    retry_ms: Option<u64>,
    data: String,
    has_data: bool,
}

impl Default for SseParser {
    fn default() -> Self {
        Self::new()
    }
}

impl SseParser {
    /// Creates a parser with default limits ([`SSE_MAX_LINE_BYTES`] = 1 MiB,
    /// [`SSE_MAX_FRAME_BYTES`] = 4 MiB).
    #[must_use]
    pub const fn new() -> Self {
        Self::with_limits(SSE_MAX_LINE_BYTES, SSE_MAX_FRAME_BYTES)
    }

    /// Creates a parser with explicit line and frame byte limits.
    #[must_use]
    pub const fn with_limits(max_line_bytes: usize, max_frame_bytes: usize) -> Self {
        Self {
            max_line_bytes,
            max_frame_bytes,
            line_buf: Vec::new(),
            pending_cr: false,
            seen_first_line: false,
            discarding_line: false,
            discarding_frame: false,
            frame_bytes: 0,
            event: None,
            id: None,
            retry_ms: None,
            data: String::new(),
            has_data: false,
        }
    }

    /// Feeds an arbitrary slice of raw bytes and returns all completed events.
    ///
    /// Returns an explicit [`SseParseError`] immediately when a line exceeds
    /// `max_line_bytes`, a frame exceeds `max_frame_bytes`, or a line contains
    /// invalid UTF-8, resetting oversized buffers so memory remains strictly
    /// bounded.
    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<SseEvent>, SseParseError> {
        let mut events = Vec::new();
        let mut idx = 0;

        while idx < chunk.len() {
            let byte = chunk[idx];
            idx += 1;

            if self.pending_cr {
                self.pending_cr = false;
                if byte == b'\n' {
                    continue;
                }
            }

            if byte == b'\n' || byte == b'\r' {
                if byte == b'\r' {
                    self.pending_cr = true;
                }
                if self.discarding_line {
                    self.discarding_line = false;
                    self.line_buf.clear();
                    continue;
                }
                if let Some(ev) = self.process_complete_line()? {
                    events.push(ev);
                }
                continue;
            }

            if self.discarding_line {
                continue;
            }

            if self.line_buf.len() >= self.max_line_bytes {
                self.line_buf.clear();
                self.clear_frame();
                self.discarding_line = true;
                self.discarding_frame = true;
                return Err(SseParseError::LineTooLong {
                    limit: self.max_line_bytes,
                });
            }
            self.line_buf.push(byte);
        }

        Ok(events)
    }

    /// Flushes any trailing buffered line/frame at EOF.
    pub fn finish(&mut self) -> Result<Option<SseEvent>, SseParseError> {
        if self.discarding_line {
            self.line_buf.clear();
            self.clear_frame();
            self.discarding_line = false;
            self.discarding_frame = false;
            return Ok(None);
        }
        if !self.line_buf.is_empty() {
            let _ = self.process_complete_line()?;
        }
        if self.discarding_frame {
            self.clear_frame();
            self.discarding_frame = false;
            return Ok(None);
        }
        Ok(self.take_event())
    }

    fn process_complete_line(&mut self) -> Result<Option<SseEvent>, SseParseError> {
        let raw_line = std::mem::take(&mut self.line_buf);
        let text = std::str::from_utf8(&raw_line).map_err(|_| {
            self.clear_frame();
            SseParseError::InvalidUtf8
        })?;
        let line = if !self.seen_first_line {
            self.seen_first_line = true;
            text.strip_prefix('\u{feff}').unwrap_or(text)
        } else {
            text
        };

        if line.is_empty() {
            if self.discarding_frame {
                self.discarding_frame = false;
                self.clear_frame();
                return Ok(None);
            }
            return Ok(self.take_event());
        }

        if self.discarding_frame {
            return Ok(None);
        }

        // Comment line (`: ...`) is ignored.
        if line.starts_with(':') {
            return Ok(None);
        }

        let (field, value) = match line.split_once(':') {
            Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
            None => (line, ""),
        };

        // Account for frame bytes strictly before mutating frame buffers.
        let added = match field {
            "data" => value.len().saturating_add(usize::from(self.has_data)),
            "event" | "id" => value.len(),
            _ => 0,
        };
        let next_frame_bytes = self.frame_bytes.saturating_add(added);
        if next_frame_bytes > self.max_frame_bytes {
            self.clear_frame();
            self.discarding_frame = true;
            return Err(SseParseError::FrameTooLarge {
                limit: self.max_frame_bytes,
            });
        }
        self.frame_bytes = next_frame_bytes;

        match field {
            "data" => {
                if self.has_data {
                    self.data.push('\n');
                }
                self.data.push_str(value);
                self.has_data = true;
            }
            "event" => {
                self.event = Some(value.to_owned());
            }
            "id" => {
                if !value.contains('\0') {
                    self.id = Some(value.to_owned());
                }
            }
            "retry" => {
                if !value.is_empty()
                    && value.bytes().all(|b| b.is_ascii_digit())
                    && let Ok(ms) = value.parse::<u64>()
                {
                    self.retry_ms = Some(ms);
                }
            }
            _ => {}
        }
        Ok(None)
    }

    fn take_event(&mut self) -> Option<SseEvent> {
        if !self.has_data {
            self.clear_frame();
            return None;
        }
        let ev = SseEvent {
            event: self.event.take(),
            id: self.id.take(),
            retry_ms: self.retry_ms.take(),
            data: std::mem::take(&mut self.data),
        };
        self.has_data = false;
        self.frame_bytes = 0;
        Some(ev)
    }

    fn clear_frame(&mut self) {
        self.event = None;
        self.id = None;
        self.retry_ms = None;
        self.data.clear();
        self.has_data = false;
        self.frame_bytes = 0;
    }
}

/// Thread-safe fan-out broadcaster for live SSE subscribers.
///
/// Uses bounded channels per subscriber (`try_send`) so one stalled client
/// cannot block publishers or other subscribers.
#[derive(Clone, Debug)]
pub struct EventBroadcaster {
    next_id: Arc<AtomicU64>,
    subscribers: Arc<Mutex<BroadcasterState>>,
}

#[derive(Debug, Default)]
struct BroadcasterState {
    closed: bool,
    senders: HashMap<u64, mpsc::SyncSender<SseEvent>>,
}

/// Active subscription handle that automatically unregisters on drop.
pub struct EventSubscription {
    id: u64,
    rx: mpsc::Receiver<SseEvent>,
    subscribers: Arc<Mutex<BroadcasterState>>,
}

impl EventSubscription {
    /// Waits up to `timeout` for the next broadcast event.
    pub fn recv_timeout(
        &self,
        timeout: std::time::Duration,
    ) -> Result<SseEvent, mpsc::RecvTimeoutError> {
        self.rx.recv_timeout(timeout)
    }
}

impl Drop for EventSubscription {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.subscribers.lock() {
            guard.senders.remove(&self.id);
        }
    }
}

impl Default for EventBroadcaster {
    fn default() -> Self {
        Self::new()
    }
}

impl EventBroadcaster {
    /// Creates an empty broadcaster.
    #[must_use]
    pub fn new() -> Self {
        Self {
            next_id: Arc::new(AtomicU64::new(1)),
            subscribers: Arc::new(Mutex::new(BroadcasterState::default())),
        }
    }

    /// Registers a new bounded subscriber, or returns `None` if already closed.
    #[must_use]
    pub fn subscribe(&self) -> Option<EventSubscription> {
        let mut guard = self.subscribers.lock().ok()?;
        if guard.closed {
            return None;
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::sync_channel(DEFAULT_SUBSCRIBER_CAPACITY);
        guard.senders.insert(id, tx);
        Some(EventSubscription {
            id,
            rx,
            subscribers: Arc::clone(&self.subscribers),
        })
    }

    /// Publishes `event` to all connected subscribers, pruning disconnected ones.
    /// Returns the number of subscribers that accepted the event.
    pub fn publish(&self, event: SseEvent) -> usize {
        let Ok(mut guard) = self.subscribers.lock() else {
            return 0;
        };
        if guard.closed {
            return 0;
        }
        let mut delivered = 0;
        let mut dead = Vec::new();
        for (&id, tx) in &guard.senders {
            match tx.try_send(event.clone()) {
                Ok(()) => delivered += 1,
                Err(mpsc::TrySendError::Disconnected(_)) => dead.push(id),
                Err(mpsc::TrySendError::Full(_)) => {}
            }
        }
        for id in dead {
            guard.senders.remove(&id);
        }
        delivered
    }

    /// Current number of live SSE subscribers.
    #[must_use]
    pub fn subscriber_count(&self) -> usize {
        self.subscribers
            .lock()
            .map_or(0, |guard| guard.senders.len())
    }

    /// Marks the broadcaster closed and drops all subscriber senders so waiting
    /// SSE threads exit immediately.
    pub fn close(&self) {
        if let Ok(mut guard) = self.subscribers.lock() {
            guard.closed = true;
            guard.senders.clear();
        }
    }
}
