//! Independent-process release performance and memory benchmark driver for Issue #419.
//!
//! Invoked by `scripts/bench-perf-memory.py`:
//! `perf_memory_bench <workspace_dir> [--close-wait <secs>] <file1.md> [file2.md ...]`
//! Prints one structured JSON object to stdout.

#![allow(missing_docs, clippy::print_stdout, clippy::print_stderr)]

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let Some(workspace) = args.next().map(PathBuf::from) else {
        eprintln!(
            "Usage: perf_memory_bench <workspace_dir> [--close-wait <secs>] <file1.md> [file2.md ...]"
        );
        return ExitCode::FAILURE;
    };

    let mut close_wait_secs = 2_u64;
    let mut files = Vec::new();
    while let Some(arg) = args.next() {
        if arg == "--close-wait" {
            let Some(val) = args.next() else {
                eprintln!("--close-wait requires an integer argument");
                return ExitCode::FAILURE;
            };
            match val.parse::<u64>() {
                Ok(secs) => close_wait_secs = secs,
                Err(err) => {
                    eprintln!("invalid --close-wait value '{val}': {err}");
                    return ExitCode::FAILURE;
                }
            }
        } else {
            files.push(arg);
        }
    }

    match pica_ui::bench_support::run_workspace_perf_bench(&workspace, &files, close_wait_secs) {
        Ok(report) => match serde_json::to_string(&report) {
            Ok(json) => {
                println!("{json}");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("serialize report failed: {err}");
                ExitCode::FAILURE
            }
        },
        Err(err) => {
            eprintln!("benchmark failed: {err}");
            ExitCode::FAILURE
        }
    }
}
