//! Running the system `git`: an argument array (no shell), a cleared and
//! allow-listed environment, a deadline, cancellation and bounded output.
//! The deadline covers transient executable-busy retries during process startup.

use std::ffi::OsString;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use crate::cancel::CancelToken;
use crate::env::GitEnv;
use crate::error::GitError;
use crate::push::PushCommand;

/// How long a process may run, by what it does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timeouts {
    /// Local reads: status, diff, rev-parse.
    pub read: Duration,
    /// Local writes: add, commit, resolve.
    pub write: Duration,
    /// Anything that talks to a remote: fetch, push.
    pub network: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            read: Duration::from_secs(30),
            write: Duration::from_secs(60),
            network: Duration::from_secs(120),
        }
    }
}

impl Timeouts {
    /// Budgets for the desktop site publisher, where a transfer can include
    /// the entire generated site and its assets.
    #[must_use]
    pub fn site_publish() -> Self {
        Self {
            network: Duration::from_secs(600),
            ..Self::default()
        }
    }
}

/// How to run git: which program, with which environment and budgets, and
/// which command pushes.
#[derive(Clone, Debug)]
pub struct GitConfig {
    pub(crate) program: PathBuf,
    pub(crate) env: GitEnv,
    pub(crate) timeouts: Timeouts,
    push: PushCommand,
}

impl GitConfig {
    /// `git` from `PATH` with the filtered process environment.
    #[must_use]
    pub fn system() -> Self {
        Self {
            program: PathBuf::from("git"),
            env: GitEnv::from_process(),
            timeouts: Timeouts::default(),
            push: PushCommand::Push,
        }
    }

    /// Runs `program` with `env` in place of the system `git`. Test support
    /// only: a product build always runs the `git` on `PATH`.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn new(program: impl Into<PathBuf>, env: GitEnv) -> Self {
        Self {
            program: program.into(),
            env,
            timeouts: Timeouts::default(),
            push: PushCommand::Push,
        }
    }

    /// Replaces the per-kind time budgets.
    #[must_use]
    pub fn with_timeouts(mut self, timeouts: Timeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    /// The same git, with every push made by [`PushCommand`] instead of
    /// `git push`. A configuration that does not say so pushes with `git push`.
    #[must_use]
    pub fn with_push(mut self, push: PushCommand) -> Self {
        self.push = push;
        self
    }

    /// The command every push runs.
    #[must_use]
    pub fn push(&self) -> PushCommand {
        self.push
    }
}

/// What a command does, which decides its budget and locking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Read,
    Write,
    Network,
}

/// One invocation.
pub(crate) struct Call<'a> {
    pub(crate) cwd: &'a Path,
    pub(crate) args: Vec<OsString>,
    pub(crate) kind: Kind,
    /// Variables set on top of the allow-listed environment.
    pub(crate) env: Vec<(OsString, OsString)>,
    /// Optional bytes written to stdin before closing it.
    pub(crate) stdin: Option<Vec<u8>>,
    /// Stdout beyond this many bytes is dropped and reported as truncated.
    pub(crate) stdout_limit: usize,
}

impl<'a> Call<'a> {
    pub(crate) fn new<I, S>(cwd: &'a Path, kind: Kind, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        Self {
            cwd,
            args: args.into_iter().map(Into::into).collect(),
            kind,
            env: Vec::new(),
            stdin: None,
            stdout_limit: 4 * 1024 * 1024,
        }
    }

    pub(crate) fn with_env(mut self, env: Vec<(OsString, OsString)>) -> Self {
        self.env = env;
        self
    }

    pub(crate) fn with_stdin(mut self, bytes: Vec<u8>) -> Self {
        self.stdin = Some(bytes);
        self
    }

    #[cfg_attr(not(all(test, unix)), allow(dead_code))]
    pub(crate) fn limit(mut self, bytes: usize) -> Self {
        self.stdout_limit = bytes;
        self
    }
}

/// What a finished process printed.
#[derive(Debug)]
pub(crate) struct Output {
    pub(crate) code: Option<i32>,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: String,
    #[cfg_attr(not(all(test, unix)), allow(dead_code))]
    pub(crate) truncated: bool,
}

impl Output {
    pub(crate) fn success(&self) -> bool {
        self.code == Some(0)
    }

    pub(crate) fn text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }
}

const STDERR_LIMIT: usize = 64 * 1024;
// The operating system can briefly hold an executable open for writing.
// Retry only a failed spawn, before the child could run any Git command.
const EXEC_BUSY_RETRY_WINDOW: Duration = Duration::from_millis(250);
const POLL_INTERVAL: Duration = Duration::from_millis(5);

/// A hooks directory that holds no hooks.
#[cfg(unix)]
const NO_HOOKS: &str = "core.hooksPath=/dev/null";
#[cfg(not(unix))]
const NO_HOOKS: &str = "core.hooksPath=NUL";

/// Applied to every call: no fsmonitor program and no hook from repository
/// config, no signing program, no `ext::` transports, literal pathspecs so
/// `*`, `?` and `[` in file names mean themselves. Other repository-local
/// settings that name a program are refused outright (see `safety`).
const GLOBAL_ARGS: &[&str] = &[
    "--literal-pathspecs",
    "-c",
    "core.fsmonitor=false",
    "-c",
    NO_HOOKS,
    "-c",
    "commit.gpgSign=false",
    "-c",
    "protocol.allow=never",
    "-c",
    "protocol.file.allow=always",
    "-c",
    "protocol.http.allow=always",
    "-c",
    "protocol.https.allow=always",
    "-c",
    "protocol.ssh.allow=always",
    "-c",
    "protocol.git.allow=always",
];

impl GitConfig {
    /// Runs `call` to completion, killing the whole process group on timeout
    /// or cancellation.
    pub(crate) fn run(&self, call: &Call<'_>, cancel: &CancelToken) -> Result<Output, GitError> {
        if cancel.is_cancelled() {
            return Err(GitError::Cancelled);
        }
        let budget = match call.kind {
            Kind::Read => self.timeouts.read,
            Kind::Write => self.timeouts.write,
            Kind::Network => self.timeouts.network,
        };
        let mut command = Command::new(&self.program);
        if call.kind == Kind::Read {
            command.arg("--no-optional-locks");
        }
        command
            .args(GLOBAL_ARGS)
            .args(&call.args)
            .current_dir(call.cwd)
            .env_clear()
            .envs(self.env.iter())
            .envs(call.env.iter().map(|(name, value)| (name, value)))
            .stdin(if call.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let start = Instant::now();
        let deadline = start.checked_add(budget);
        let retry_until = start
            .checked_add(EXEC_BUSY_RETRY_WINDOW)
            .map_or(deadline, |limit| {
                Some(deadline.map_or(limit, |d| d.min(limit)))
            });
        let mut child = loop {
            if cancel.is_cancelled() {
                return Err(GitError::Cancelled);
            }
            match command.spawn() {
                Ok(child) => break child,
                Err(error) if error.kind() == ErrorKind::ExecutableFileBusy => {
                    let remaining = retry_until.map_or(EXEC_BUSY_RETRY_WINDOW, |limit| {
                        limit.saturating_duration_since(Instant::now())
                    });
                    if remaining.is_zero() {
                        return Err(GitError::Io(error));
                    }
                    thread::sleep(POLL_INTERVAL.min(remaining));
                    if cancel.is_cancelled() {
                        return Err(GitError::Cancelled);
                    }
                    if retry_until.is_some_and(|limit| Instant::now() >= limit) {
                        return Err(GitError::Io(error));
                    }
                }
                // A missing working directory also reads as "not found".
                Err(error) if error.kind() == ErrorKind::NotFound && call.cwd.is_dir() => {
                    return Err(GitError::GitNotFound);
                }
                Err(error) => return Err(GitError::Io(error)),
            }
        };

        if let (Some(bytes), Some(mut pipe)) = (call.stdin.clone(), child.stdin.take()) {
            let _ = thread::Builder::new()
                .name("pica-git-stdin".into())
                .spawn(move || {
                    use std::io::Write as _;
                    let _ = pipe.write_all(&bytes);
                });
        }

        let stdout = child
            .stdout
            .take()
            .map(|pipe| drain(pipe, call.stdout_limit));
        let stderr = child.stderr.take().map(|pipe| drain(pipe, STDERR_LIMIT));
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if cancel.is_cancelled() {
                kill(&mut child);
                return Err(GitError::Cancelled);
            }
            if deadline.is_some_and(|limit| Instant::now() >= limit) {
                kill(&mut child);
                return Err(GitError::Timeout(budget));
            }
            thread::sleep(POLL_INTERVAL);
        };
        let (stdout, truncated) = collect(stdout);
        let (stderr, _) = collect(stderr);
        Ok(Output {
            code: status.code(),
            stdout,
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
            truncated,
        })
    }

    /// Runs `call` and turns a non-zero exit into a classified error.
    pub(crate) fn run_ok(
        &self,
        label: &str,
        call: &Call<'_>,
        cancel: &CancelToken,
    ) -> Result<Output, GitError> {
        let output = self.run(call, cancel)?;
        if output.success() {
            Ok(output)
        } else {
            Err(GitError::from_failure(label, output.code, &output.stderr))
        }
    }
}

type Drained = mpsc::Receiver<(Vec<u8>, bool)>;

/// Reads `pipe` to its end on a thread, keeping the first `limit` bytes.
/// Reading on until EOF keeps the child from blocking on a full pipe.
fn drain(mut pipe: impl Read + Send + 'static, limit: usize) -> Drained {
    let (sender, receiver) = mpsc::channel();
    let spawned = thread::Builder::new()
        .name("pica-git-drain".into())
        .spawn(move || {
            let mut kept = Vec::new();
            let mut truncated = false;
            let mut chunk = [0_u8; 16 * 1024];
            loop {
                match pipe.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(read) => {
                        let room = limit.saturating_sub(kept.len());
                        kept.extend_from_slice(&chunk[..read.min(room)]);
                        truncated |= read > room;
                    }
                    Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            // The receiver is gone when the call was abandoned.
            sender.send((kept, truncated)).ok();
        });
    if spawned.is_err() {
        let (sender, receiver) = mpsc::channel();
        sender.send((Vec::new(), false)).ok();
        return receiver;
    }
    receiver
}

/// How long to wait for a pipe to close after the process ended. A leftover
/// grandchild (an ssh control master) may hold it open; its output is lost.
const PIPE_GRACE: Duration = Duration::from_secs(2);

fn collect(drained: Option<Drained>) -> (Vec<u8>, bool) {
    drained
        .and_then(|receiver| receiver.recv_timeout(PIPE_GRACE).ok())
        .unwrap_or_default()
}

#[cfg(unix)]
fn kill(child: &mut Child) {
    use rustix::process::{Pid, Signal, kill_process_group};
    let group = i32::try_from(child.id()).ok().and_then(Pid::from_raw);
    match group {
        Some(group) => {
            kill_process_group(group, Signal::KILL).ok();
        }
        None => {
            child.kill().ok();
        }
    }
    child.wait().ok();
}

#[cfg(not(unix))]
fn kill(child: &mut Child) {
    child.kill().ok();
    child.wait().ok();
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    /// A stand-in `git`: a script that runs `body`.
    fn fake_git(dir: &Path, body: &str) -> std::io::Result<GitConfig> {
        let path = dir.join("fake-git");
        fs::write(&path, format!("#!/bin/sh\n{body}\n"))?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
        let env = GitEnv::from_vars([("PATH".into(), "/usr/bin:/bin".into())]);
        Ok(GitConfig::new(path, env))
    }

    fn call(dir: &Path, kind: Kind) -> Call<'_> {
        Call::new(dir, kind, ["status"])
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_temporarily_busy_executable_starts_after_its_writer_closes() {
        let dir = tempfile::tempdir().expect("dir");
        let config = fake_git(dir.path(), "printf 'ran once\n' >> invocations").expect("fake git");
        let writer = std::fs::OpenOptions::new()
            .write(true)
            .open(&config.program)
            .expect("open executable for writing");
        let first = Command::new(&config.program).spawn();
        assert!(
            matches!(&first, Err(error) if error.kind() == ErrorKind::ExecutableFileBusy),
            "{first:?}"
        );
        let release = thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            drop(writer);
        });
        let finished = config.run(&call(dir.path(), Kind::Read), &CancelToken::new());
        release.join().expect("writer closed");
        let output = finished.expect("spawn succeeds after the writer closes");
        assert!(output.success());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("invocations")).expect("child log"),
            "ran once\n"
        );
    }

    #[test]
    fn a_missing_program_is_reported_as_such() {
        let dir = tempfile::tempdir().expect("dir");
        let config = GitConfig::new(dir.path().join("nope"), GitEnv::from_vars([]));
        let error = config.run(&call(dir.path(), Kind::Read), &CancelToken::new());
        assert!(matches!(error, Err(GitError::GitNotFound)), "{error:?}");
    }

    #[test]
    fn the_child_sees_only_the_allow_listed_environment() {
        let dir = tempfile::tempdir().expect("dir");
        let config = fake_git(dir.path(), "/usr/bin/env").expect("fake git");
        let output = config
            .run(&call(dir.path(), Kind::Write), &CancelToken::new())
            .expect("run");
        let text = output.text();
        assert!(text.contains("PATH=/usr/bin:/bin"));
        assert!(text.contains("GIT_TERMINAL_PROMPT=0"));
        for line in text.lines() {
            let name = line.split('=').next().unwrap_or_default();
            assert!(
                [
                    "PATH",
                    "GIT_SSH_COMMAND",
                    "LC_ALL",
                    "GIT_TERMINAL_PROMPT",
                    "GCM_INTERACTIVE",
                    "GIT_PAGER",
                    "PWD",
                    "SHLVL",
                    "_",
                ]
                .contains(&name),
                "unexpected variable {name}"
            );
        }
    }

    #[test]
    fn arguments_reach_the_program_unmangled_by_any_shell() {
        let dir = tempfile::tempdir().expect("dir");
        let config =
            fake_git(dir.path(), r#"for a in "$@"; do echo "[$a]"; done"#).expect("fake git");
        let tricky = "note; rm -rf $HOME `x` 中文 🙂 *";
        let output = config
            .run(
                &Call::new(dir.path(), Kind::Write, ["commit", "-m", tricky]),
                &CancelToken::new(),
            )
            .expect("run");
        assert!(output.text().contains(&format!("[{tricky}]")));
    }

    #[test]
    fn a_hung_process_is_killed_at_the_deadline() {
        let dir = tempfile::tempdir().expect("dir");
        let config = fake_git(dir.path(), "sleep 30")
            .expect("fake git")
            .with_timeouts(Timeouts {
                read: Duration::from_millis(150),
                ..Timeouts::default()
            });
        let started = Instant::now();
        let error = config.run(&call(dir.path(), Kind::Read), &CancelToken::new());
        assert!(matches!(error, Err(GitError::Timeout(_))), "{error:?}");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn cancelling_kills_the_process_and_its_children() {
        let dir = tempfile::tempdir().expect("dir");
        let marker = dir.path().join("child-survived");
        let config = fake_git(
            dir.path(),
            &format!("(sleep 2; touch '{}') &\nsleep 30", marker.display()),
        )
        .expect("fake git");
        let cancel = CancelToken::new();
        let remote = cancel.clone();
        let canceller = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            remote.cancel();
        });
        let error = config.run(&call(dir.path(), Kind::Network), &cancel);
        canceller.join().expect("join");
        assert!(matches!(error, Err(GitError::Cancelled)), "{error:?}");
        thread::sleep(Duration::from_millis(2500));
        assert!(!marker.exists(), "a child of git survived the cancel");
    }

    #[test]
    fn output_beyond_the_limit_is_dropped_and_flagged() {
        let dir = tempfile::tempdir().expect("dir");
        let config =
            fake_git(dir.path(), "head -c 100000 /dev/zero | tr '\\0' x").expect("fake git");
        let output = config
            .run(
                &call(dir.path(), Kind::Read).limit(1000),
                &CancelToken::new(),
            )
            .expect("run");
        assert_eq!(output.stdout.len(), 1000);
        assert!(output.truncated);
    }

    #[test]
    fn a_failing_exit_becomes_a_classified_error() {
        let dir = tempfile::tempdir().expect("dir");
        let config = fake_git(
            dir.path(),
            "echo 'git@host: Permission denied (publickey).' >&2; exit 128",
        )
        .expect("fake git");
        let error = config.run_ok(
            "push",
            &call(dir.path(), Kind::Network),
            &CancelToken::new(),
        );
        assert!(
            matches!(error, Err(GitError::AuthenticationNeeded { .. })),
            "{error:?}"
        );
    }
}
