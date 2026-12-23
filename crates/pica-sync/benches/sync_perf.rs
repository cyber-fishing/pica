//! Criterion benchmarks for `pica-sync` snapshot operations (`list_snapshot_summaries`
//! vs `list_snapshots`, `count_snapshots`, `latest_snapshot`, `plan_backup`, `plan_sync`,
//! and `plan_garbage_collect`).

#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

use std::fs;
use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use pica_sync::{BackendConfig, LocalDirBackend, RepoSecrets, SyncEngine, SyncRepoConfig};

fn seed_repo(
    files: usize,
    snapshots: usize,
) -> (
    tempfile::TempDir,
    SyncRepoConfig,
    std::path::PathBuf,
    std::path::PathBuf,
) {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    let repo = tmp.path().join("repo");
    fs::create_dir_all(ws.join("notes")).unwrap();
    for i in 0..files {
        let dir = ws.join("notes").join(format!("dir_{:02}", i % 20));
        let _ = fs::create_dir_all(&dir);
        fs::write(
            dir.join(format!("doc_{i:05}.md")),
            format!("# Doc {i}\n\nParagraph content for benchmark entry {i}.\n"),
        )
        .unwrap();
    }
    let cfg = SyncRepoConfig::new(
        "bench-sync".to_owned(),
        BackendConfig::LocalDir { path: repo.clone() },
        false,
    );
    let backend = LocalDirBackend::new(repo.clone()).unwrap();
    let engine = SyncEngine::open(&ws, &cfg, &backend, &RepoSecrets::default()).unwrap();
    for s in 0..snapshots {
        fs::write(
            ws.join("notes/dir_00/doc_00000.md"),
            format!("# Doc 0\n\nSnapshot revision {s}.\n"),
        )
        .unwrap();
        engine.backup(&format!("snap-{s}"), |_| {}).unwrap();
    }
    (tmp, cfg, ws, repo)
}

fn sync_perf_benches(c: &mut Criterion) {
    let (_tmp, cfg, ws, repo) = seed_repo(2_000, 10);
    let backend = LocalDirBackend::new(repo).unwrap();
    let engine = SyncEngine::open_readonly(&ws, &cfg, &backend, &RepoSecrets::default()).unwrap();

    let mut group = c.benchmark_group("pica_sync_2000x10");
    group.sample_size(10);

    group.bench_function("count_snapshots", |b| {
        b.iter(|| black_box(engine.count_snapshots().unwrap()));
    });
    group.bench_function("list_snapshot_summaries", |b| {
        b.iter(|| black_box(engine.list_snapshot_summaries().unwrap().len()));
    });
    group.bench_function("list_snapshots", |b| {
        b.iter(|| black_box(engine.list_snapshots().unwrap().len()));
    });
    group.bench_function("latest_snapshot", |b| {
        b.iter(|| black_box(engine.latest_snapshot().unwrap().map(|s| s.id)));
    });
    group.bench_function("plan_backup_unchanged", |b| {
        b.iter(|| black_box(engine.plan_backup().unwrap().unchanged));
    });
    group.bench_function("plan_sync_clean", |b| {
        b.iter(|| black_box(engine.plan_sync().unwrap().is_up_to_date()));
    });
    group.bench_function("plan_garbage_collect_keep_5", |b| {
        b.iter(|| black_box(engine.plan_garbage_collect(5).unwrap().pruned_snapshots));
    });

    group.finish();
}

criterion_group!(benches, sync_perf_benches);
criterion_main!(benches);
