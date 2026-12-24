//! Independent-process release performance and memory benchmark driver for Issue #419 / #592.
//!
//! Invoked by `scripts/bench-perf-memory.py`:
//! - `perf_memory_bench <workspace_dir> [--close-wait <secs>] [--cycles <n>] <file1.md> [file2.md ...]`
//! - `perf_memory_bench --sync-startup <workspace_dir> [--files <n>] [--snapshots <k>]`
//!
//! Prints one JSON object, or an array of per-cycle reports with `--cycles`.

#![allow(missing_docs, clippy::print_stdout, clippy::print_stderr)]

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let Some(first) = args.next() else {
        eprintln!(
            "Usage:\n  perf_memory_bench <workspace_dir> [--close-wait <secs>] [--cycles <n>] <file1.md> [file2.md ...]\n  perf_memory_bench --sync-startup <workspace_dir> [--files <n>] [--snapshots <k>]"
        );
        return ExitCode::FAILURE;
    };

    if first == "--sync-startup" {
        let Some(workspace) = args.next().map(PathBuf::from) else {
            eprintln!("--sync-startup requires <workspace_dir>");
            return ExitCode::FAILURE;
        };
        let mut files = 10_000_usize;
        let mut snapshots = 15_usize;
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--files" => {
                    let Some(v) = args
                        .next()
                        .and_then(|s| s.parse::<usize>().ok())
                        .filter(|&n| n > 0)
                    else {
                        eprintln!("--files requires a positive integer");
                        return ExitCode::FAILURE;
                    };
                    files = v;
                }
                "--snapshots" => {
                    let Some(v) = args
                        .next()
                        .and_then(|s| s.parse::<usize>().ok())
                        .filter(|&n| n > 0)
                    else {
                        eprintln!("--snapshots requires a positive integer");
                        return ExitCode::FAILURE;
                    };
                    snapshots = v;
                }
                other => {
                    eprintln!("unknown argument '{other}'");
                    return ExitCode::FAILURE;
                }
            }
        }
        return match pica_ui::bench_support::run_sync_panel_startup_bench(
            &workspace, files, snapshots,
        ) {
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
                eprintln!("sync startup benchmark failed: {err}");
                ExitCode::FAILURE
            }
        };
    }

    let workspace = PathBuf::from(first);
    let mut close_wait_secs = 2_u64;
    let mut cycles = None;
    let mut files = Vec::new();
    while let Some(arg) = args.next() {
        if arg == "--cycles" {
            let Some(n) = args
                .next()
                .and_then(|v| v.parse::<usize>().ok())
                .filter(|&n| n > 0)
            else {
                eprintln!("--cycles requires a positive integer");
                return ExitCode::FAILURE;
            };
            cycles = Some(n);
        } else if arg == "--close-wait" {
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

    let result = if let Some(n) = cycles {
        pica_ui::bench_support::run_workspace_perf_cycles(&workspace, &files, close_wait_secs, n)
            .map(|reports| serde_json::to_string(&reports))
    } else {
        pica_ui::bench_support::run_workspace_perf_bench(&workspace, &files, close_wait_secs)
            .map(|report| serde_json::to_string(&report))
    };
    match result {
        Ok(report) => match report {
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
