//! Running a child process with a timeout, cancellation and bounded output.
//!
//! The child is started from an argument array (never through a shell). Its
//! standard input is fed from a separate thread so a full pipe cannot
//! deadlock, and its output is drained from further threads so the child can
//! never block on a full pipe either.
//!
//! On Unix the child leads its own process group and a timeout or
//! cancellation kills the whole group, so helpers pandoc started (a PDF
//! engine, a filter) cannot outlive the export. On other platforms only the
//! child itself is killed; its descendants may keep running.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use super::locate::with_fallback_dirs;
use super::run::CancelToken;
use crate::error::ExportError;

/// At most this many bytes of each output stream are kept.
pub(crate) const OUTPUT_LIMIT: usize = 64 * 1024;
/// How often the child is polled.
const POLL_INTERVAL: Duration = Duration::from_millis(5);
/// How long to wait for the output readers after the child has exited. A
/// grandchild that inherited the pipes could otherwise block forever.
const DRAIN_WAIT: Duration = Duration::from_millis(500);

/// A process to run.
pub(crate) struct Job<'a> {
    pub program: &'a Path,
    pub args: &'a [OsString],
    /// Bytes written to the child's standard input; `None` closes it at once.
    pub stdin: Option<Vec<u8>>,
    pub timeout: Duration,
    pub cancel: Option<&'a CancelToken>,
}

/// What a finished process produced.
pub(crate) struct Captured {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Reads a stream to its end, keeping the first [`OUTPUT_LIMIT`] bytes.
fn read_bounded(mut stream: impl Read) -> Vec<u8> {
    let mut kept = Vec::new();
    let mut chunk = [0_u8; 8192];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return kept,
            Ok(count) => {
                let room = OUTPUT_LIMIT.saturating_sub(kept.len());
                kept.extend_from_slice(chunk.get(..count.min(room)).unwrap_or_default());
            }
        }
    }
}

fn spawn_reader(stream: Option<impl Read + Send + 'static>) -> mpsc::Receiver<Vec<u8>> {
    let (sender, receiver) = mpsc::channel();
    match stream {
        Some(stream) => {
            thread::spawn(move || {
                // The receiver may be gone after a timeout; that is fine.
                let _ = sender.send(read_bounded(stream));
            });
        }
        None => {
            let _ = sender.send(Vec::new());
        }
    }
    receiver
}

/// How long to wait for the members of a killed process group to disappear.
#[cfg(unix)]
const GROUP_REAP_WAIT: Duration = Duration::from_secs(2);

/// Kills the child (and on Unix its whole process group) and reaps it.
fn terminate(child: &mut Child) {
    #[cfg(unix)]
    let group = i32::try_from(child.id())
        .ok()
        .and_then(rustix::process::Pid::from_raw);
    // The group is signalled while the leader is still unreaped, so its id
    // cannot have been reused.
    #[cfg(unix)]
    if let Some(group) = group {
        let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
    }
    // The child may already have exited; both calls can fail harmlessly.
    let _ = child.kill();
    let _ = child.wait();
    // SIGKILL is delivered asynchronously: wait until no member is left, so
    // the caller can safely remove files the group was writing.
    #[cfg(unix)]
    if let Some(group) = group {
        let deadline = Instant::now() + GROUP_REAP_WAIT;
        while rustix::process::test_kill_process_group(group).is_ok() && Instant::now() < deadline {
            thread::sleep(POLL_INTERVAL);
        }
    }
}

/// Runs `job` to completion.
///
/// # Errors
///
/// [`ExportError::Timeout`] and [`ExportError::Cancelled`] after the child
/// (and on Unix its process group) was killed and reaped, [`ExportError::PandocNotFound`] when the program
/// does not exist, [`ExportError::Io`] for other failures.
pub(crate) fn run(job: &Job<'_>) -> Result<Captured, ExportError> {
    let mut command = Command::new(job.program);
    command
        .args(job.args)
        // TeX (the PDF engine, and LaTeX math in other writers) may only
        // open and write files in or below the working directory, never
        // paths like `\\input{/etc/passwd}` or `\\openout` elsewhere.
        .env("openin_any", "p")
        .env("openout_any", "p")
        // A launcher-started app has a minimal PATH; pandoc must still find
        // the PDF engine Pica detected.
        .env(
            "PATH",
            with_fallback_dirs(std::env::var_os("PATH").as_deref()),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command.spawn().map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => ExportError::PandocNotFound,
        _ => ExportError::io(format!("starting {}", job.program.display()), error),
    })?;

    let stdin = child.stdin.take();
    let input = job.stdin.clone().unwrap_or_default();
    thread::spawn(move || {
        if let Some(mut stdin) = stdin {
            // A child that exits early closes the pipe; that surfaces as its
            // exit status, not as a write error.
            let _ = stdin.write_all(&input);
        }
    });
    let stdout = spawn_reader(child.stdout.take());
    let stderr = spawn_reader(child.stderr.take());

    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(error) => {
                terminate(&mut child);
                return Err(ExportError::io("waiting for the process", error));
            }
        }
        if job.cancel.is_some_and(CancelToken::is_cancelled) {
            terminate(&mut child);
            return Err(ExportError::Cancelled);
        }
        if started.elapsed() >= job.timeout {
            terminate(&mut child);
            return Err(ExportError::Timeout);
        }
        thread::sleep(POLL_INTERVAL);
    };
    Ok(Captured {
        status,
        stdout: stdout.recv_timeout(DRAIN_WAIT).unwrap_or_default(),
        stderr: stderr.recv_timeout(DRAIN_WAIT).unwrap_or_default(),
    })
}
