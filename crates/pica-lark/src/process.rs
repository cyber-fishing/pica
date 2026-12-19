//! Supervised `lark-cli` processes: argument arrays, a private empty cwd,
//! streaming stdin, bounded concurrent output, cancellation and deadlines.

use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crate::env::LarkEnv;
use crate::error::LarkError;

const POLL_INTERVAL: Duration = Duration::from_millis(5);
const DRAIN_WAIT: Duration = Duration::from_millis(750);
#[cfg(unix)]
const GROUP_REAP_WAIT: Duration = Duration::from_secs(2);
pub(crate) const STDERR_LIMIT: usize = 64 * 1024;

/// Cooperative cancellation for one process or sync task.
#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    /// Creates an unset token.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Requests cancellation. Clones observe the same state.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    /// Returns whether cancellation was requested.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// Writes a frozen body to stdin without joining rope chunks first.
pub(crate) type Feed = dyn Fn(&mut (dyn Write + '_)) -> io::Result<()> + Send + Sync + 'static;

pub(crate) struct Job<'a> {
    pub program: &'a Path,
    pub args: &'a [OsString],
    pub env: &'a LarkEnv,
    pub stdin: Option<Arc<Feed>>,
    pub timeout: Duration,
    pub stdout_limit: usize,
    pub cancel: &'a CancelToken,
}

pub(crate) struct Captured {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
}

struct Drained {
    bytes: Vec<u8>,
    truncated: bool,
    error: Option<io::Error>,
}

/// Creates a fresh, empty directory only the current user can enter.
pub(crate) fn private_dir() -> Result<tempfile::TempDir, LarkError> {
    let directory = tempfile::Builder::new()
        .prefix(".pica-lark-")
        .tempdir()
        .map_err(|error| LarkError::io("creating a private CLI directory", error))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
            .map_err(|error| LarkError::io("protecting the private CLI directory", error))?;
    }
    Ok(directory)
}

/// Runs one command in a newly created private directory. Nothing from the
/// parent environment or workspace is inherited implicitly.
pub(crate) fn run(job: &Job<'_>) -> Result<Captured, LarkError> {
    if job.cancel.is_cancelled() {
        return Err(LarkError::Cancelled);
    }
    let directory = private_dir()?;
    run_in(job, directory.path())
}

/// Retries transient Linux `ETXTBSY` errors that occur when another thread writes
/// and closes a fresh executable script concurrently with `fork`/`exec`.
fn spawn_retry_etxtbsy(command: &mut Command) -> io::Result<Child> {
    for attempt in 0..8_u32 {
        match command.spawn() {
            Err(err) if err.kind() == io::ErrorKind::ExecutableFileBusy && attempt < 7 => {
                thread::sleep(Duration::from_millis(10));
            }
            result => return result,
        }
    }
    command.spawn()
}

/// Runs one command with `directory` as its working directory. The caller owns
/// the directory, so it can stage inputs before and collect outputs after.
pub(crate) fn run_in(job: &Job<'_>, directory: &Path) -> Result<Captured, LarkError> {
    if job.cancel.is_cancelled() {
        return Err(LarkError::Cancelled);
    }
    let mut command = Command::new(job.program);
    command
        .args(job.args)
        .env_clear()
        .envs(job.env.iter())
        .current_dir(directory)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = spawn_retry_etxtbsy(&mut command).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            LarkError::CliNotFound
        } else {
            LarkError::io("starting lark-cli", error)
        }
    })?;

    // Helpers own their pipes and frozen input. No scoped-thread join may keep
    // `run` blocked after a timeout merely because a non-Unix descendant
    // inherited a pipe. Such descendants are outside the direct-child kill
    // contract, but the caller still returns within its drain bound.
    let (feed_sender, feed_receiver) = mpsc::channel();
    let mut stdin = child.stdin.take();
    let feed = job.stdin.clone();
    thread::spawn(move || {
        let result = match (feed, stdin.as_mut()) {
            (Some(feed), Some(stdin)) => feed(stdin),
            _ => Ok(()),
        };
        // Closing stdin here, exactly once, signals the complete body.
        drop(stdin);
        let _ = feed_sender.send(result);
    });
    let stdout = spawn_reader(child.stdout.take(), job.stdout_limit);
    let stderr = spawn_reader(child.stderr.take(), STDERR_LIMIT);

    let started = Instant::now();
    let mut feed_result = None;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(error) => {
                terminate(&mut child);
                return Err(LarkError::io("waiting for lark-cli", error));
            }
        }
        if job.cancel.is_cancelled() {
            terminate(&mut child);
            return Err(LarkError::Cancelled);
        }
        if started.elapsed() >= job.timeout {
            terminate(&mut child);
            return Err(LarkError::Timeout(job.timeout));
        }
        feed_result = feed_result.or_else(|| feed_receiver.try_recv().ok());
        if let Some(Err(error)) = feed_result.take_if(is_feed_failure) {
            terminate(&mut child);
            return Err(LarkError::io("streaming Markdown to lark-cli", error));
        }
        thread::sleep(POLL_INTERVAL);
    };

    if feed_result.is_none() {
        feed_result = feed_receiver.recv_timeout(DRAIN_WAIT).ok();
        if feed_result.is_none() {
            terminate(&mut child);
        }
    }
    if let Some(Err(error)) = feed_result.take_if(is_feed_failure) {
        return Err(LarkError::io("streaming Markdown to lark-cli", error));
    }
    let stdout = collect(&mut child, stdout, "stdout")?;
    let stderr = collect(&mut child, stderr, "stderr")?;
    Ok(Captured {
        status,
        stdout: stdout.bytes,
        stderr: stderr.bytes,
        stdout_truncated: stdout.truncated,
        stderr_truncated: stderr.truncated,
    })
}

fn is_feed_failure(result: &mut io::Result<()>) -> bool {
    result
        .as_ref()
        .err()
        .is_some_and(|error| error.kind() != io::ErrorKind::BrokenPipe)
}

fn spawn_reader(
    stream: Option<impl Read + Send + 'static>,
    limit: usize,
) -> mpsc::Receiver<Drained> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut drained = Drained {
            bytes: Vec::new(),
            truncated: false,
            error: None,
        };
        if let Some(mut stream) = stream {
            let mut chunk = [0_u8; 16 * 1024];
            loop {
                match stream.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(count) => {
                        let room = limit.saturating_sub(drained.bytes.len());
                        drained.bytes.extend_from_slice(&chunk[..count.min(room)]);
                        drained.truncated |= count > room;
                    }
                    Err(error) => {
                        drained.error = Some(error);
                        break;
                    }
                }
            }
        }
        let _ = sender.send(drained);
    });
    receiver
}

fn collect(
    child: &mut Child,
    receiver: mpsc::Receiver<Drained>,
    stream: &'static str,
) -> Result<Drained, LarkError> {
    match receiver.recv_timeout(DRAIN_WAIT) {
        Ok(drained) => {
            if let Some(error) = drained.error {
                Err(LarkError::io("reading lark-cli output", error))
            } else {
                Ok(Drained {
                    bytes: drained.bytes,
                    truncated: drained.truncated,
                    error: None,
                })
            }
        }
        Err(_) => {
            terminate(child);
            Err(LarkError::InvalidOutput(match stream {
                "stdout" => "stdout did not close after the process exited",
                _ => "stderr did not close after the process exited",
            }))
        }
    }
}

#[cfg(unix)]
fn terminate(child: &mut Child) {
    use rustix::process::{Pid, Signal, kill_process_group, test_kill_process_group};

    let group = i32::try_from(child.id()).ok().and_then(Pid::from_raw);
    if let Some(group) = group {
        let _ = kill_process_group(group, Signal::KILL);
    }
    let _ = child.kill();
    let _ = child.wait();
    if let Some(group) = group {
        let deadline = Instant::now() + GROUP_REAP_WAIT;
        while test_kill_process_group(group).is_ok() && Instant::now() < deadline {
            thread::sleep(POLL_INTERVAL);
        }
    }
}

#[cfg(not(unix))]
fn terminate(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn script(directory: &Path, body: &str) -> io::Result<std::path::PathBuf> {
        let path = directory.join("fake-lark");
        fs::write(&path, format!("#!/bin/sh\n{body}\n"))?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
        Ok(path)
    }

    fn environment() -> LarkEnv {
        LarkEnv::from_vars([("PATH".into(), "/usr/bin:/bin".into())])
    }

    #[test]
    fn stdin_is_exact_and_the_child_has_an_empty_private_cwd() {
        let directory = tempfile::tempdir().expect("dir");
        let record = directory.path().join("record");
        let program = script(
            directory.path(),
            &format!(
                "/usr/bin/find . -mindepth 1 -maxdepth 1 > '{}'; /bin/cat",
                record.display()
            ),
        )
        .expect("script");
        let feed: Arc<Feed> = Arc::new(|output| output.write_all("中文 🙂\r\n".as_bytes()));
        let captured = run(&Job {
            program: &program,
            args: &[],
            env: &environment(),
            stdin: Some(feed),
            timeout: Duration::from_secs(5),
            stdout_limit: 1024,
            cancel: &CancelToken::new(),
        })
        .expect("run");
        assert_eq!(captured.stdout, "中文 🙂\r\n".as_bytes());
        assert_eq!(fs::read_to_string(record).expect("record"), "");
    }

    #[test]
    fn oversized_output_is_drained_and_flagged() {
        let directory = tempfile::tempdir().expect("dir");
        let program = script(
            directory.path(),
            "/usr/bin/head -c 100000 /dev/zero | /usr/bin/tr '\\0' x",
        )
        .expect("script");
        let captured = run(&Job {
            program: &program,
            args: &[],
            env: &environment(),
            stdin: None,
            timeout: Duration::from_secs(5),
            stdout_limit: 1000,
            cancel: &CancelToken::new(),
        })
        .expect("run");
        assert_eq!(captured.stdout.len(), 1000);
        assert!(captured.stdout_truncated);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_orphaned_pipe_writer_cannot_keep_run_blocked_after_child_exit() {
        let directory = tempfile::tempdir().expect("dir");
        let program = script(
            directory.path(),
            "/usr/bin/setsid /bin/sh -c 'sleep 2' &\nexit 0",
        )
        .expect("script");
        let started = Instant::now();
        let error = run(&Job {
            program: &program,
            args: &[],
            env: &environment(),
            stdin: None,
            timeout: Duration::from_secs(5),
            stdout_limit: 1000,
            cancel: &CancelToken::new(),
        });
        assert!(
            matches!(error, Err(LarkError::InvalidOutput(_))),
            "expected an open-pipe error"
        );
        assert!(
            started.elapsed() < Duration::from_millis(1800),
            "run waited for the orphaned writer instead of returning"
        );
        thread::sleep(Duration::from_millis(2100));
    }

    #[test]
    fn a_timeout_kills_the_process_group() {
        let directory = tempfile::tempdir().expect("dir");
        let marker = directory.path().join("child-survived");
        let program = script(
            directory.path(),
            &format!(
                "(sleep 2; /usr/bin/touch '{}') &\nsleep 30",
                marker.display()
            ),
        )
        .expect("script");
        let started = Instant::now();
        let error = run(&Job {
            program: &program,
            args: &[],
            env: &environment(),
            stdin: None,
            timeout: Duration::from_millis(100),
            stdout_limit: 1000,
            cancel: &CancelToken::new(),
        });
        assert!(
            matches!(&error, Err(LarkError::Timeout(_))),
            "expected timeout"
        );
        assert!(started.elapsed() < Duration::from_secs(5));
        thread::sleep(Duration::from_millis(2200));
        assert!(!marker.exists(), "a child survived the timeout");
    }
}
