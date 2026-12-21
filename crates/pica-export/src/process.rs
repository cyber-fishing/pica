//! Running a child process with a timeout, cancellation and bounded output.
//!
//! The child is started from an argument array (never through a shell). Its
//! standard input is fed from a scoped thread that writes straight from the
//! caller's data (no copy), so a full pipe cannot deadlock, and its output is
//! drained from further threads so the child can never block on a full pipe
//! either. A child that exits without reading everything (a closed pipe) is
//! not an error of the feed; any other write failure is.
//!
//! The child inherits nothing: its environment is exactly `Job::env`.
//!
//! On Unix the child leads its own process group and a timeout or
//! cancellation kills the whole group, so helpers the child started cannot outlive the export. On other platforms only the
//! child itself is killed; its descendants may keep running.

use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use crate::error::ExportError;
use crate::pandoc::CancelToken;

/// At most this many bytes of each output stream are kept.
pub(crate) const OUTPUT_LIMIT: usize = 64 * 1024;
/// How often the child is polled.
const POLL_INTERVAL: Duration = Duration::from_millis(5);
/// How long to wait for the output readers after the child has exited. A
/// grandchild that inherited the pipes could otherwise block forever.
const DRAIN_WAIT: Duration = Duration::from_millis(500);

/// Writes everything a child should read from its standard input.
pub(crate) type Feed<'a> = dyn Fn(&mut (dyn Write + '_)) -> io::Result<()> + Sync + 'a;

/// A process to run.
pub(crate) struct Job<'a> {
    pub program: &'a Path,
    pub args: &'a [OsString],
    /// The complete environment: nothing is inherited.
    pub env: &'a [(OsString, OsString)],
    /// The working directory; never the user's workspace.
    pub current_dir: &'a Path,
    /// Produces the child's standard input; `None` closes it at once.
    pub stdin: Option<&'a Feed<'a>>,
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
/// (and on Unix its process group) was killed and reaped, [`ExportError::RuntimeUnavailable`] when the program
/// does not exist, [`ExportError::Io`] for other failures.
pub(crate) fn run(job: &Job<'_>) -> Result<Captured, ExportError> {
    let mut command = Command::new(job.program);
    command
        .args(job.args)
        .env_clear()
        .envs(job.env.iter().map(|(key, value)| (key, value)))
        .current_dir(job.current_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = spawn_with_etxtbsy_retry(&mut command, job.program)?;

    thread::scope(|scope| supervise(scope, &mut child, job))
}

/// Spawns `command`, retrying briefly on Unix `ETXTBSY` (`ExecutableFileBusy`).
///
/// On Linux, a concurrent thread executing `fork` while another thread writes a
/// fresh helper script can temporarily inherit the writable fd until that
/// sibling calls `exec`, causing `execve` to fail transiently with `ETXTBSY`.
fn spawn_with_etxtbsy_retry(command: &mut Command, program: &Path) -> Result<Child, ExportError> {
    const MAX_ATTEMPTS: usize = 12;
    let mut delay = Duration::from_millis(5);
    for attempt in 0..MAX_ATTEMPTS {
        match command.spawn() {
            Ok(child) => return Ok(child),
            Err(error) if is_executable_file_busy(&error) && attempt + 1 < MAX_ATTEMPTS => {
                thread::sleep(delay);
                delay = (delay * 2).min(Duration::from_millis(50));
            }
            Err(error) => {
                return Err(match error.kind() {
                    io::ErrorKind::NotFound => ExportError::RuntimeUnavailable {
                        detail: format!("{} could not be found", program.display()),
                    },
                    _ => ExportError::io(format!("starting {}", program.display()), error),
                });
            }
        }
    }
    unreachable!("retry loop always returns on final attempt")
}

fn is_executable_file_busy(error: &io::Error) -> bool {
    #[cfg(unix)]
    {
        error.kind() == io::ErrorKind::ExecutableFileBusy || error.raw_os_error() == Some(26)
    }
    #[cfg(not(unix))]
    {
        error.kind() == io::ErrorKind::ExecutableFileBusy
    }
}

/// Feeds the child, collects its output and waits for it, within the job's
/// timeout and cancellation.
fn supervise<'scope, 'env>(
    scope: &'scope thread::Scope<'scope, 'env>,
    child: &mut Child,
    job: &'env Job<'env>,
) -> Result<Captured, ExportError> {
    let stdin = child.stdin.take();
    let (fed, feed_result) = mpsc::channel();
    scope.spawn(move || {
        let result = match (job.stdin, stdin) {
            (Some(feed), Some(mut stdin)) => feed(&mut stdin),
            _ => Ok(()),
        };
        // The pipe is closed here, and only here: dropping it earlier would
        // truncate the input.
        let _ = fed.send(result);
    });
    let stdout = spawn_reader(child.stdout.take());
    let stderr = spawn_reader(child.stderr.take());

    let started = Instant::now();
    // The feed's outcome, once it has reported it (the channel yields it once).
    let mut fed = None;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(error) => {
                terminate(child);
                return Err(ExportError::io("waiting for the process", error));
            }
        }
        if job.cancel.is_some_and(CancelToken::is_cancelled) {
            terminate(child);
            return Err(ExportError::Cancelled);
        }
        if started.elapsed() >= job.timeout {
            terminate(child);
            return Err(ExportError::Timeout);
        }
        fed = fed.or_else(|| feed_result.try_recv().ok());
        if let Some(Err(error)) = fed.take_if(is_feed_failure) {
            terminate(child);
            return Err(feed_failure(error));
        }
        thread::sleep(POLL_INTERVAL);
    };
    // An exit status is reported as such; only a feed that really failed
    // (not a closed pipe) takes precedence, because the child then saw
    // truncated input.
    if fed.is_none() {
        fed = feed_result.recv_timeout(DRAIN_WAIT).ok();
        if fed.is_none() {
            // A grandchild that inherited the pipe keeps the feed blocked;
            // killing the group lets the scope end.
            terminate(child);
        }
    }
    if let Some(Err(error)) = fed.take_if(is_feed_failure) {
        return Err(feed_failure(error));
    }
    Ok(Captured {
        status,
        stdout: stdout.recv_timeout(DRAIN_WAIT).unwrap_or_default(),
        stderr: stderr.recv_timeout(DRAIN_WAIT).unwrap_or_default(),
    })
}

/// A feed that failed for a reason other than the child closing its stdin.
fn is_feed_failure(result: &mut io::Result<()>) -> bool {
    result
        .as_ref()
        .err()
        .is_some_and(|error| error.kind() != io::ErrorKind::BrokenPipe)
}

fn feed_failure(error: io::Error) -> ExportError {
    ExportError::io("sending the document to the converter", error)
}

#[cfg(all(test, unix))]
mod tests {
    use std::ffi::OsString;
    use std::io;
    use std::path::Path;
    use std::time::Duration;

    use super::{Feed, Job, run};
    use crate::error::ExportError;

    fn run_sh(script: &str, feed: Option<&Feed<'_>>) -> Result<super::Captured, ExportError> {
        run(&Job {
            program: Path::new("/bin/sh"),
            args: &[OsString::from("-c"), OsString::from(script)],
            env: &[],
            current_dir: Path::new("/"),
            stdin: feed,
            timeout: Duration::from_secs(30),
            cancel: None,
        })
    }

    #[test]
    fn the_feed_reaches_the_child_without_a_copy() {
        let feed: &Feed<'_> = &|out| out.write_all("汉字 😀".as_bytes());
        let captured = run_sh("cat", Some(feed)).unwrap();
        assert_eq!(String::from_utf8(captured.stdout).unwrap(), "汉字 😀");
    }

    #[test]
    fn a_child_that_closes_stdin_early_is_not_a_feed_error() {
        let feed: &Feed<'_> = &|out| out.write_all(&vec![b'x'; 4 * 1024 * 1024]);
        let captured = run_sh("exec 0<&-; exit 0", Some(feed)).unwrap();
        assert!(captured.status.success());
    }

    #[test]
    fn a_failing_feed_kills_the_child_and_is_reported() {
        let feed: &Feed<'_> = &|_| Err(io::Error::new(io::ErrorKind::InvalidData, "too big"));
        // Without the kill this would sleep out the 30 s timeout.
        let error = run_sh("sleep 60", Some(feed)).err();
        assert!(matches!(error, Some(ExportError::Io { .. })), "{error:?}");
    }
}
