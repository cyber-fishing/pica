//! Shared helpers: a temporary workspace and in-process command runs.

#![allow(dead_code)] // Each test binary uses a different subset of the helpers.

use std::path::Path;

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
