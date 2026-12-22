//! A loopback HTTP server for tests. It binds `127.0.0.1:0`, answers one
//! request per connection with the next canned reply, and keeps what it was
//! sent. Nothing leaves the machine.

use std::fmt;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

use crate::endpoints::Endpoints;
use crate::lock_or_recover;

/// A fake access token. It must never appear in an error, a `Debug` output or
/// a file; tests look for it.
pub const ACCESS: &str = "gho_canary_access_7f3a";
/// A fake refresh token, held to the same rule as [`ACCESS`].
pub const REFRESH: &str = "ghr_canary_refresh_9c1d";

/// Code the server runs on its own thread, just before it sends an answer.
#[derive(Clone)]
struct Hook(Arc<dyn Fn() + Send + Sync>);

impl fmt::Debug for Hook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Hook")
    }
}

/// One canned answer.
#[derive(Clone, Debug)]
pub struct Canned {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    before: Option<Hook>,
    dropped: bool,
}

impl Canned {
    /// An answer with a JSON body.
    pub fn json(status: u16, body: &str) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".into(), "application/json".into())],
            body: body.as_bytes().to_vec(),
            before: None,
            dropped: false,
        }
    }

    /// An answer with an arbitrary raw byte body.
    pub fn bytes(status: u16, body: Vec<u8>) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body,
            before: None,
            dropped: false,
        }
    }

    /// A request whose connection is closed without an answer: a transient
    /// network failure as far as the client can tell.
    pub fn dropped() -> Self {
        Self {
            dropped: true,
            ..Self::json(500, "")
        }
    }

    /// The same answer with one more header.
    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }

    /// The same answer, with `hook` run on the server's thread just before the
    /// answer is sent. A test uses it to act at the moment GitHub answers.
    pub fn before_reply(mut self, hook: impl Fn() + Send + Sync + 'static) -> Self {
        self.before = Some(Hook(Arc::new(hook)));
        self
    }
}

/// One request the server received.
#[derive(Clone, Debug)]
pub struct Seen {
    /// The HTTP method, such as `POST`.
    pub method: String,
    /// The request target, without the host.
    pub path: String,
    headers: Vec<(String, String)>,
    /// The request body as text.
    pub body: String,
}

impl Seen {
    /// A header by its lower-case name.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

/// A running server. Its thread ends with the test process.
pub struct Server {
    base: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Server {
    /// Starts answering with `replies` in order. A request beyond them gets a 500.
    ///
    /// # Errors
    ///
    /// The error of binding a loopback port or reading its address.
    pub fn start(replies: Vec<Canned>) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        let mut replies = replies.into_iter();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let reply = replies
                    .next()
                    .unwrap_or_else(|| Canned::json(500, r#"{"message":"no canned reply"}"#));
                serve(stream, &reply, &log);
            }
        });
        Ok(Self {
            base: format!("http://127.0.0.1:{port}"),
            seen,
        })
    }

    /// The address the server listens on, `http://127.0.0.1:<port>`.
    pub fn base(&self) -> &str {
        &self.base
    }

    /// Endpoints that send both sign-in and REST calls to this server.
    pub fn endpoints(&self) -> Endpoints {
        Endpoints::local(&self.base, &self.base)
    }

    /// Every request received so far, in order.
    pub fn seen(&self) -> Vec<Seen> {
        lock_or_recover(&self.seen).clone()
    }
}

/// A loopback port with nothing listening on it.
///
/// # Errors
///
/// The error of binding a loopback port or reading its address.
pub fn closed_port() -> std::io::Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    drop(listener);
    Ok(port)
}

/// Reads one request from `stream`, records it and writes `reply`.
fn serve(stream: TcpStream, reply: &Canned, log: &Mutex<Vec<Seen>>) {
    let Ok(reading) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(reading);
    let Some(request) = read_request(&mut reader) else {
        return;
    };
    lock_or_recover(log).push(request);
    if reply.dropped {
        return;
    }
    if let Some(Hook(hook)) = &reply.before {
        hook();
    }
    let mut writing = stream;
    write_reply(&mut writing, reply).ok();
}

fn read_request(reader: &mut impl BufRead) -> Option<Seen> {
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_owned();
    let path = parts.next()?.to_owned();
    let headers = read_headers(reader)?;
    let length = headers
        .iter()
        .find(|(name, _)| name == "content-length")
        .and_then(|(_, value)| value.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    Some(Seen {
        method,
        path,
        headers,
        body: String::from_utf8_lossy(&body).into_owned(),
    })
}

fn read_headers(reader: &mut impl BufRead) -> Option<Vec<(String, String)>> {
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        let line = line.trim_end();
        if line.is_empty() {
            return Some(headers);
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_owned()));
        }
    }
}

fn write_reply(stream: &mut TcpStream, reply: &Canned) -> std::io::Result<()> {
    let mut head = format!("HTTP/1.1 {} {}\r\n", reply.status, reason(reply.status));
    for (name, value) in &reply.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        reply.body.len()
    ));
    stream.write_all(head.as_bytes())?;
    stream.write_all(&reply.body)?;
    stream.flush()
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        302 => "Found",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        422 => "Unprocessable Entity",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        _ => "Status",
    }
}
