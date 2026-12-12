//! Shared helpers: a temporary workspace and in-process command runs.

#![allow(dead_code)] // Each test binary uses a different subset of the helpers.

use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;

use clap::Parser;
use pica_cli::{Cli, CliError, Outcome};
use tempfile::TempDir;

/// Creates a temporary workspace holding `files` (relative path, bytes).
pub fn workspace(files: &[(&str, &[u8])]) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, bytes) in files {
        let path = dir.path().join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, bytes).unwrap();
    }
    dir
}

/// The result of one in-process run.
pub struct Run {
    pub result: Result<Outcome, CliError>,
    pub stdout: String,
}

/// Parses `args` (without the program name) and runs them with empty stdin.
pub fn run(args: &[&str]) -> Run {
    run_with_stdin(args, "")
}

/// Like [`run`] with the given standard input.
pub fn run_with_stdin(args: &[&str], stdin: &str) -> Run {
    let cli = Cli::try_parse_from(std::iter::once("pica").chain(args.iter().copied())).unwrap();
    let mut out = Vec::new();
    let mut input = stdin.as_bytes();
    let result = pica_cli::run(&cli, &mut input, &mut out);
    Run {
        result,
        stdout: String::from_utf8(out).unwrap(),
    }
}

/// The path as a `&str`.
pub fn s(path: &Path) -> &str {
    path.to_str().unwrap()
}

/// Spawns `pica daemon start` capturing stdout/stderr via temp files rather
/// than anonymous pipes so Windows' `bInheritHandles = TRUE` grandchild
/// (`pica daemon serve`) never holds the test runner's pipe write-end open.
pub fn run_daemon_start(
    pica_bin: &str,
    ipc: &str,
    ws: &str,
) -> (std::process::ExitStatus, Vec<u8>, Vec<u8>) {
    let capture = tempfile::tempdir().unwrap();
    let out_path = capture.path().join("stdout.bin");
    let err_path = capture.path().join("stderr.bin");
    let out_file = std::fs::File::create(&out_path).unwrap();
    let err_file = std::fs::File::create(&err_path).unwrap();
    let status = std::process::Command::new(pica_bin)
        .args([
            "daemon",
            "--ipc-dir",
            ipc,
            "--json",
            "start",
            "--workspace",
            ws,
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::from(out_file))
        .stderr(std::process::Stdio::from(err_file))
        .status()
        .unwrap();
    let stdout = std::fs::read(&out_path).unwrap_or_default();
    let stderr = std::fs::read(&err_path).unwrap_or_default();
    (status, stdout, stderr)
}

/// Stops a detached test daemon cleanly on drop without blocking on inherited pipes.
pub struct DaemonStopGuard<'a>(pub &'a str, pub &'a str);

impl Drop for DaemonStopGuard<'_> {
    fn drop(&mut self) {
        let _ = std::process::Command::new(self.0)
            .args(["daemon", "--ipc-dir", self.1, "--json", "stop"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

/// A copy of the `pica` binary with a fake export runtime installed next to
/// it, the way a real installation is laid out. The runtime is found relative
/// to the executable, so a test cannot reach it any other way.
#[cfg(unix)]
pub struct Installed {
    dir: TempDir,
}

#[cfg(unix)]
impl Installed {
    /// Installs a copy of the `pica` binary beside a copy of `runtime`.
    pub fn new(runtime: &pica_export::testing::FakeRuntime) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("pica");
        let source = env!("CARGO_BIN_EXE_pica");
        if std::fs::hard_link(source, &binary).is_err() {
            std::fs::copy(source, &binary).unwrap();
        }
        copy_tree(&runtime.root, &dir.path().join("export-runtime"));
        Self { dir }
    }

    /// The `pica` command of this installation with an empty environment.
    pub fn command(&self) -> std::process::Command {
        let mut command = std::process::Command::new(self.dir.path().join("pica"));
        command.env_clear();
        command.env("PICA_DATA_DIR", self.dir.path().join("data"));
        command
    }

    /// The installed runtime's `bin` directory, where the fakes record.
    pub fn bin(&self) -> PathBuf {
        self.dir.path().join("export-runtime/bin")
    }
}

#[cfg(unix)]
fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            // `fs::copy` keeps the permission bits the executables need.
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}
