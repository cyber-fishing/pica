//! Headless `SyncPanelState` startup & lazy-summary memory benchmark driver.

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use pica_sync::{
    BackendConfig, LocalDirBackend, MemorySyncCredentials, RepoSecrets, SyncEngine, SyncRepoConfig,
};
use serde::Serialize;

use crate::sync_panel::SyncPanelState;

/// Structured report verifying `SyncPanelState` lazy loading and summary memory bounds.
#[derive(Clone, Debug, Serialize)]
pub struct SyncPanelStartupReport {
    /// Number of workspace files seeded per snapshot.
    pub files: usize,
    /// Number of snapshots seeded in the backup repository.
    pub snapshots: usize,
    /// Time for startup `tick_auto_backup` config-only load to settle (ms).
    pub startup_ms: f64,
    /// Snapshot count retained after startup with Backup settings closed (expected: 0).
    pub startup_snapshot_count: usize,
    /// Estimated snapshot summary heap bytes after startup (expected: 0).
    pub startup_snapshot_bytes: usize,
    /// Process RSS after startup config-only load (bytes).
    pub startup_rss_bytes: Option<u64>,
    /// Process physical footprint after startup config-only load (bytes).
    pub startup_footprint_bytes: Option<u64>,
    /// Time to lazily load snapshot summaries when opening Backup settings (ms).
    pub panel_open_ms: f64,
    /// Snapshot count retained after opening Backup settings (expected: `snapshots`).
    pub after_open_snapshot_count: usize,
    /// Estimated snapshot summary heap bytes after opening Backup settings.
    pub after_open_snapshot_bytes: usize,
    /// Process RSS after opening Backup settings (bytes).
    pub after_open_rss_bytes: Option<u64>,
    /// Process physical footprint after opening Backup settings (bytes).
    pub after_open_footprint_bytes: Option<u64>,
    /// Snapshot count retained after closing settings and calling `trim_idle_capacity` (expected: 0).
    pub after_close_trim_count: usize,
    /// Estimated snapshot summary heap bytes after closing settings and trimming (expected: 0).
    pub after_close_trim_bytes: usize,
    /// Process physical footprint after closing settings and trimming (bytes).
    pub after_close_footprint_bytes: Option<u64>,
}

fn wait_panel_idle(panel: &mut SyncPanelState) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        let _ = panel.poll();
        if !panel.is_running() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Err("sync panel worker timed out after 30s".to_owned())
}

/// Seeds a workspace under `workspace_dir` with `files` files and `snapshots` local backups
/// (`auto_backup_on_save = false`), then measures `SyncPanelState` memory and latency across
/// startup config-only load, Backup settings open, and close + `trim_idle_capacity`.
pub fn run_sync_panel_startup_bench(
    workspace_dir: &Path,
    files: usize,
    snapshots: usize,
) -> Result<SyncPanelStartupReport, String> {
    if files == 0 || snapshots == 0 {
        return Err("files and snapshots must both be positive".to_owned());
    }
    let ws = workspace_dir.join("ws");
    let repo = workspace_dir.join("repo");
    fs::create_dir_all(ws.join("notes")).map_err(|e| format!("create bench ws: {e}"))?;
    for i in 0..files {
        let dir = ws.join("notes").join(format!("dir_{:02}", i % 50));
        let _ = fs::create_dir_all(&dir);
        fs::write(
            dir.join(format!("doc_{i:05}.md")),
            format!("# Doc {i}\n\nStartup sync benchmark content {i}.\n"),
        )
        .map_err(|e| format!("seed file: {e}"))?;
    }

    let mut cfg = SyncRepoConfig::new(
        "bench-sync-startup".to_owned(),
        BackendConfig::LocalDir { path: repo.clone() },
        false,
    );
    cfg.auto_backup_on_save = false;
    cfg.save_to_workspace(&ws)
        .map_err(|e| format!("save sync config: {e}"))?;
    let backend = LocalDirBackend::new(repo).map_err(|e| format!("open local backend: {e}"))?;
    let engine = SyncEngine::open(&ws, &cfg, &backend, &RepoSecrets::default())
        .map_err(|e| format!("open sync engine: {e}"))?;
    for s in 0..snapshots {
        fs::write(
            ws.join("notes/dir_00/doc_00000.md"),
            format!("# Doc 0\n\nStartup seed snapshot {s}.\n"),
        )
        .map_err(|e| format!("update seed file: {e}"))?;
        engine
            .backup(&format!("startup-{s}"), |_| {})
            .map_err(|e| format!("seed backup {s}: {e}"))?;
    }

    let creds = Arc::new(MemorySyncCredentials::default());
    let mut panel = SyncPanelState::with_credentials(&ws, false, creds);

    let t0 = Instant::now();
    panel.tick_auto_backup(t0, true);
    wait_panel_idle(&mut panel)?;
    let startup_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let startup_usage = procwatch::memory_usage();
    let startup_snapshot_count = panel.cached_snapshot_count();
    let startup_snapshot_bytes = panel.cached_snapshot_bytes();

    let t1 = Instant::now();
    panel.set_visible(true);
    wait_panel_idle(&mut panel)?;
    let panel_open_ms = t1.elapsed().as_secs_f64() * 1000.0;
    let open_usage = procwatch::memory_usage();
    let after_open_snapshot_count = panel.cached_snapshot_count();
    let after_open_snapshot_bytes = panel.cached_snapshot_bytes();

    panel.set_visible(false);
    panel.trim_idle_capacity();
    let close_usage = procwatch::memory_usage();
    let after_close_trim_count = panel.cached_snapshot_count();
    let after_close_trim_bytes = panel.cached_snapshot_bytes();

    Ok(SyncPanelStartupReport {
        files,
        snapshots,
        startup_ms,
        startup_snapshot_count,
        startup_snapshot_bytes,
        startup_rss_bytes: startup_usage.resident,
        startup_footprint_bytes: startup_usage.footprint,
        panel_open_ms,
        after_open_snapshot_count,
        after_open_snapshot_bytes,
        after_open_rss_bytes: open_usage.resident,
        after_open_footprint_bytes: open_usage.footprint,
        after_close_trim_count,
        after_close_trim_bytes,
        after_close_footprint_bytes: close_usage.footprint,
    })
}
