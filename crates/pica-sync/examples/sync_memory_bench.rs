//! Standalone release memory & latency benchmark for `pica-sync`.
//!
//! Usage:
//! `cargo run --release --locked -p pica-sync --example sync_memory_bench -- [--files N] [--snapshots K]`

#![allow(missing_docs, clippy::print_stdout, clippy::print_stderr)]

use std::fs;
use std::hint::black_box;
use std::mem::size_of;
use std::process::ExitCode;
use std::time::Instant;

use pica_sync::{
    BackendConfig, LocalDirBackend, RepoSecrets, SnapshotEntry, SnapshotManifest, SnapshotSummary,
    SyncEngine, SyncRepoConfig,
};
use serde::Serialize;

#[derive(Serialize)]
struct OpSample {
    elapsed_ms: f64,
    before_rss_bytes: Option<u64>,
    after_rss_bytes: Option<u64>,
    before_footprint_bytes: Option<u64>,
    after_footprint_bytes: Option<u64>,
    delta_footprint_bytes: Option<i64>,
    peak_footprint_bytes: Option<u64>,
    retained_heap_estimate_bytes: Option<usize>,
    count: usize,
}

#[derive(Serialize)]
struct SyncBenchReport {
    schema: u32,
    files: usize,
    snapshots: usize,
    seed_elapsed_ms: f64,
    count_snapshots: OpSample,
    list_snapshot_summaries: OpSample,
    list_snapshots: OpSample,
    latest_snapshot: OpSample,
    plan_backup_unchanged: OpSample,
    backup_incremental_1_file: OpSample,
    plan_sync_clean: OpSample,
    plan_garbage_collect: OpSample,
}

fn estimate_manifest_heap_bytes(manifests: &[SnapshotManifest], outer_cap: usize) -> usize {
    let outer = outer_cap.saturating_mul(size_of::<SnapshotManifest>());
    let inner = manifests.iter().fold(0_usize, |acc, m| {
        let entries_vec = m
            .entries
            .capacity()
            .saturating_mul(size_of::<SnapshotEntry>());
        let entry_strs = m.entries.iter().fold(0_usize, |ea, e| {
            ea.saturating_add(e.path.capacity())
                .saturating_add(e.sha256.capacity())
        });
        acc.saturating_add(m.id.capacity())
            .saturating_add(m.device.capacity())
            .saturating_add(m.note.capacity())
            .saturating_add(m.parent_id.as_ref().map_or(0, String::capacity))
            .saturating_add(entries_vec)
            .saturating_add(entry_strs)
    });
    outer.saturating_add(inner)
}

fn estimate_summary_heap_bytes(summaries: &[SnapshotSummary], outer_cap: usize) -> usize {
    let outer = outer_cap.saturating_mul(size_of::<SnapshotSummary>());
    let inner = summaries.iter().fold(0_usize, |acc, s| {
        acc.saturating_add(s.id.capacity())
            .saturating_add(s.device.capacity())
            .saturating_add(s.note.capacity())
            .saturating_add(s.parent_id.as_ref().map_or(0, String::capacity))
    });
    outer.saturating_add(inner)
}

fn delta_bytes(before: Option<u64>, after: Option<u64>) -> Option<i64> {
    let (b, a) = (before?, after?);
    Some(i64::try_from(a).unwrap_or(i64::MAX) - i64::try_from(b).unwrap_or(i64::MAX))
}

fn measure<T>(
    f: impl FnOnce() -> Result<T, String>,
    inspect: impl FnOnce(&T) -> (usize, Option<usize>),
) -> Result<OpSample, String> {
    let before = procwatch::memory_usage();
    let t0 = Instant::now();
    let value = f()?;
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let (count, retained_heap_estimate_bytes) = inspect(&value);
    let after = procwatch::memory_usage();
    black_box(&value);
    drop(value);
    Ok(OpSample {
        elapsed_ms,
        before_rss_bytes: before.resident,
        after_rss_bytes: after.resident,
        before_footprint_bytes: before.footprint,
        after_footprint_bytes: after.footprint,
        delta_footprint_bytes: delta_bytes(before.footprint, after.footprint),
        peak_footprint_bytes: after.footprint_peak,
        retained_heap_estimate_bytes,
        count,
    })
}

fn run() -> Result<SyncBenchReport, String> {
    let mut files = 20_000_usize;
    let mut snapshots = 15_usize;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--files" => {
                files = args
                    .next()
                    .and_then(|v| v.parse::<usize>().ok())
                    .filter(|&n| n > 0)
                    .ok_or_else(|| "--files requires a positive integer".to_owned())?;
            }
            "--snapshots" => {
                snapshots = args
                    .next()
                    .and_then(|v| v.parse::<usize>().ok())
                    .filter(|&n| n > 0)
                    .ok_or_else(|| "--snapshots requires a positive integer".to_owned())?;
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let ws = tmp.path().join("ws");
    let repo = tmp.path().join("repo");
    fs::create_dir_all(ws.join("notes")).map_err(|e| e.to_string())?;

    let seed_t0 = Instant::now();
    for i in 0..files {
        let dir = ws.join("notes").join(format!("dir_{:02}", i % 50));
        let _ = fs::create_dir_all(&dir);
        fs::write(
            dir.join(format!("doc_{i:05}.md")),
            format!("# Note {i}\n\nBenchmark body line for file {i}.\n"),
        )
        .map_err(|e| e.to_string())?;
    }
    let cfg = SyncRepoConfig::new(
        "sync-mem-bench".to_owned(),
        BackendConfig::LocalDir { path: repo.clone() },
        false,
    );
    let backend = LocalDirBackend::new(repo).map_err(|e| e.to_string())?;
    let engine = SyncEngine::open(&ws, &cfg, &backend, &RepoSecrets::default())
        .map_err(|e| e.to_string())?;
    for s in 0..snapshots {
        fs::write(
            ws.join("notes/dir_00/doc_00000.md"),
            format!("# Note 0\n\nRevision {s}.\n"),
        )
        .map_err(|e| e.to_string())?;
        engine
            .backup(&format!("seed-{s}"), |_| {})
            .map_err(|e| e.to_string())?;
    }
    let seed_elapsed_ms = seed_t0.elapsed().as_secs_f64() * 1000.0;

    let count_snapshots = measure(
        || engine.count_snapshots().map_err(|e| e.to_string()),
        |n| (*n, Some(0)),
    )?;
    let list_snapshot_summaries = measure(
        || engine.list_snapshot_summaries().map_err(|e| e.to_string()),
        |v| (v.len(), Some(estimate_summary_heap_bytes(v, v.capacity()))),
    )?;
    let list_snapshots = measure(
        || engine.list_snapshots().map_err(|e| e.to_string()),
        |v| (v.len(), Some(estimate_manifest_heap_bytes(v, v.capacity()))),
    )?;
    let latest_snapshot = measure(
        || engine.latest_snapshot().map_err(|e| e.to_string()),
        |m| match m {
            Some(s) => (
                s.entries.len(),
                Some(estimate_manifest_heap_bytes(std::slice::from_ref(s), 1)),
            ),
            None => (0, Some(0)),
        },
    )?;
    let plan_backup_unchanged = measure(
        || engine.plan_backup().map_err(|e| e.to_string()),
        |p| (p.total_files, None),
    )?;
    fs::write(
        ws.join("notes/dir_00/doc_00000.md"),
        format!("# Note 0\n\nIncremental edit after {snapshots}.\n"),
    )
    .map_err(|e| e.to_string())?;
    let backup_incremental_1_file = measure(
        || engine.backup("inc", |_| {}).map_err(|e| e.to_string()),
        |r| (r.total_files, None),
    )?;
    let plan_sync_clean = measure(
        || engine.plan_sync().map_err(|e| e.to_string()),
        |p| (p.conflicts.len(), None),
    )?;
    let plan_garbage_collect = measure(
        || engine.plan_garbage_collect(5).map_err(|e| e.to_string()),
        |p| (p.pruned_snapshots, None),
    )?;

    Ok(SyncBenchReport {
        schema: 1,
        files,
        snapshots,
        seed_elapsed_ms,
        count_snapshots,
        list_snapshot_summaries,
        list_snapshots,
        latest_snapshot,
        plan_backup_unchanged,
        backup_incremental_1_file,
        plan_sync_clean,
        plan_garbage_collect,
    })
}

fn main() -> ExitCode {
    match run() {
        Ok(report) => match serde_json::to_string(&report) {
            Ok(json) => {
                println!("{json}");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("serialize failed: {err}");
                ExitCode::FAILURE
            }
        },
        Err(err) => {
            eprintln!("sync_memory_bench failed: {err}");
            ExitCode::FAILURE
        }
    }
}
