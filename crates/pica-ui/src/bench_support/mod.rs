//! Thin benchmark drivers used exclusively by `benches/layout_and_render.rs`
//! and `examples/perf_memory_bench.rs`.
//!
//! Kept `#[doc(hidden)]` so Criterion benchmarks and standalone release runners can
//! measure the real layout engine, RaTeX direct rasterizer, sync startup behavior,
//! and headless Rune `Runtime` pipeline without widening the public API of `pica-ui`.

mod fixture;
mod sync_bench;

use std::path::Path;
use std::time::{Duration, Instant};

use pica_editor::ProjectionPolicy;
use rune::{Env, Key, KeyEvent, Mods, Runtime};
use serde::Serialize;

use crate::rich_islands::BudgetSnapshot;
use crate::state::{MAIN_WINDOW_KEY, WindowHost, WorkbenchRead, WorkbenchState};

pub use self::fixture::{
    HeadlessWorkbenchBench, RICH_BENCH_MD, bench_extract_math_keys, bench_rasterize_math_direct,
    bench_resolve_stylesheet, large_40k_markdown,
};
pub use self::sync_bench::{SyncPanelStartupReport, run_sync_panel_startup_bench};

/// Summary percentiles (in milliseconds) for a batch of frame latencies.
#[derive(Clone, Debug, Default, Serialize)]
pub struct LatencySummary {
    /// Number of samples recorded.
    pub samples: usize,
    /// Median latency (P50) in milliseconds.
    pub p50_ms: f64,
    /// 95th percentile latency (P95) in milliseconds.
    pub p95_ms: f64,
    /// 99th percentile latency (P99) in milliseconds.
    pub p99_ms: f64,
    /// Maximum observed latency in milliseconds.
    pub max_ms: f64,
    /// Arithmetic mean latency in milliseconds.
    pub mean_ms: f64,
}

impl LatencySummary {
    fn from_samples(mut samples_ms: Vec<f64>) -> Self {
        if samples_ms.is_empty() {
            return Self::default();
        }
        samples_ms.sort_by(f64::total_cmp);
        let n = samples_ms.len();
        let sum: f64 = samples_ms.iter().sum();
        let p50 = samples_ms[n / 2];
        let p95 = samples_ms[((n * 95).saturating_sub(1)) / 100];
        let p99 = samples_ms[((n * 99).saturating_sub(1)) / 100];
        let max = samples_ms[n - 1];
        Self {
            samples: n,
            p50_ms: p50,
            p95_ms: p95,
            p99_ms: p99,
            max_ms: max,
            mean_ms: sum / (n as f64),
        }
    }
}

/// Per-subsystem `RichIslandMemoryBudget` byte breakdown recorded at peak.
#[derive(Clone, Debug, Default, Serialize)]
pub struct IslandBreakdownReport {
    /// Decoded local image bytes.
    pub media_bytes: usize,
    /// Rasterized math formula bytes.
    pub math_bytes: usize,
    /// Rasterized Mermaid diagram bytes.
    pub mermaid_bytes: usize,
    /// Rasterized PDF page bytes.
    pub pdf_bytes: usize,
    /// Cached syntax highlight span bytes.
    pub highlight_bytes: usize,
}

impl From<BudgetSnapshot> for IslandBreakdownReport {
    fn from(snap: BudgetSnapshot) -> Self {
        Self {
            media_bytes: snap.media_bytes,
            math_bytes: snap.math_bytes,
            mermaid_bytes: snap.mermaid_bytes,
            pdf_bytes: snap.pdf_bytes,
            highlight_bytes: snap.highlight_bytes,
        }
    }
}

/// Structured performance and memory report emitted by `perf_memory_bench`.
#[derive(Clone, Debug, Serialize)]
pub struct PerfBenchReport {
    /// Files opened in this scenario.
    pub files: Vec<String>,
    /// Primary document source length in UTF-8 bytes.
    pub source_bytes: usize,
    /// Primary document source length in Unicode scalar values.
    pub source_chars: usize,
    /// Primary document top-level CST block count.
    pub top_level_blocks: usize,
    /// Retained Green CST heap bytes for the primary document.
    pub green_cst_bytes: usize,
    /// Green CST bytes divided by source UTF-8 bytes.
    pub green_bytes_per_source_byte: f64,
    /// Green CST bytes divided by source Unicode scalar values.
    pub green_bytes_per_char: f64,
    /// Cold workbench startup through empty first frame (ms).
    pub cold_start_ms: f64,
    /// Document open + initial parse + first frame time (ms).
    pub open_and_first_frame_ms: f64,
    /// 100-character continuous typing frame latency stats.
    pub typing: LatencySummary,
    /// 100-character continuous backspace frame latency stats.
    pub backspace: LatencySummary,
    /// 60-step rapid wheel scroll frame latency stats.
    pub scroll: LatencySummary,
    /// 40-step tab switching latency stats (present when multiple files are opened).
    pub tab_switch: Option<LatencySummary>,
    /// Peak layout node count seen across open, typing, and scroll.
    pub max_layout_nodes: usize,
    /// Process RSS after empty window startup (bytes).
    pub idle_rss_bytes: Option<u64>,
    /// Process RSS after opening and settling all files in the scenario (bytes).
    pub after_open_rss_bytes: Option<u64>,
    /// Peak process RSS observed after typing and scrolling (bytes).
    pub peak_rss_bytes: Option<u64>,
    /// Process RSS after closing all tabs and waiting `close_wait_secs` (bytes).
    pub after_close_rss_bytes: Option<u64>,
    /// RSS after Rune has retired outgoing views and released unused runtime caches.
    pub after_rest_rss_bytes: Option<u64>,
    /// Process physical footprint after empty window startup (bytes).
    pub idle_footprint_bytes: Option<u64>,
    /// Process physical footprint after opening and settling all files (bytes).
    pub after_open_footprint_bytes: Option<u64>,
    /// Peak physical footprint sampled across typing and scrolling (bytes).
    pub peak_footprint_bytes: Option<u64>,
    /// OS high-water mark physical footprint reported by `procwatch` (bytes).
    pub peak_footprint_hwm_bytes: Option<u64>,
    /// Process physical footprint after closing all tabs and waiting (bytes).
    pub after_close_footprint_bytes: Option<u64>,
    /// Process physical footprint after Rune `rest()` reclamation (bytes).
    pub after_rest_footprint_bytes: Option<u64>,
    /// Configured `RichIslandMemoryBudget` ceiling in bytes.
    pub island_budget_limit_bytes: usize,
    /// Active island cache bytes after open + scroll.
    pub island_budget_peak_bytes: usize,
    /// Active island cache bytes after closing all tabs.
    pub island_budget_after_close_bytes: usize,
    /// Per-subsystem island cache breakdown at peak.
    pub island_budget_breakdown: IslandBreakdownReport,
    /// Cached `SyncPanelState` snapshot summary count at peak.
    pub sync_panel_snapshots_count: usize,
    /// Cached `SyncPanelState` snapshot summary heap bytes at peak.
    pub sync_panel_snapshots_bytes: usize,
}

/// Runs a full headless release benchmark against `workspace_dir` opening `files`,
/// exercising 100 typing frames, 100 backspace frames, 60 rapid wheel scrolls,
/// optional 40 tab switches, and closing all tabs with `close_wait_secs` idle wait.
pub fn run_workspace_perf_bench(
    workspace_dir: &Path,
    files: &[String],
    close_wait_secs: u64,
) -> Result<PerfBenchReport, String> {
    run_workspace_perf_cycles(workspace_dir, files, close_wait_secs, 1)?
        .pop()
        .ok_or_else(|| "missing benchmark cycle".to_owned())
}

/// Repeats the same workload in one process and window to expose retained state.
pub fn run_workspace_perf_cycles(
    workspace_dir: &Path,
    files: &[String],
    close_wait_secs: u64,
    cycles: usize,
) -> Result<Vec<PerfBenchReport>, String> {
    if cycles == 0 {
        return Err("cycles must be positive".to_owned());
    }
    if files.is_empty() {
        return Err("at least one markdown file must be provided".to_owned());
    }

    let cold_t0 = Instant::now();
    let mut state = WorkbenchState::open_for_tests(workspace_dir)
        .map_err(|e| format!("open workspace: {e}"))?;
    if let Some(w) = state.windows.get_mut(MAIN_WINDOW_KEY) {
        let all = pica_workbench::plugins::all_plugins_enabled();
        for plugin in pica_workbench::plugins::OFFICIAL_PLUGINS {
            w.settings_panel
                .set_plugin_enabled(plugin.id, all.enabled(plugin.id));
        }
        let _ = w.settings_panel.save();
    }
    let mut rt = crate::window::app(state).headless_runtime((1440.0, 900.0), Env::new(true, 1.0));
    rt.check_live_only(false);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    let cold_start_ms = cold_t0.elapsed().as_secs_f64() * 1000.0;
    let mut reports = Vec::new();
    for _ in 0..cycles {
        reports.push(run_cycle(&mut rt, files, close_wait_secs, cold_start_ms)?);
    }
    Ok(reports)
}

fn run_cycle(
    rt: &mut Runtime<WorkbenchState>,
    files: &[String],
    close_wait_secs: u64,
    cold_start_ms: f64,
) -> Result<PerfBenchReport, String> {
    let idle_mem = procwatch::memory_usage();

    let open_t0 = Instant::now();
    let mut opened_ids = Vec::with_capacity(files.len());
    for file in files {
        let id = rt
            .state
            .open_markdown(file)
            .map_err(|e| format!("open {file}: {e}"))?;
        opened_ids.push(id);
    }
    let _ = rt.state.route(MAIN_WINDOW_KEY, |w| {
        w.set_projection(ProjectionPolicy::LiveWysiwyg);
    });
    rt.invalidate();
    rt.frame(1.0 / 60.0);
    let open_and_first_frame_ms = open_t0.elapsed().as_secs_f64() * 1000.0;

    let settle_deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < settle_deadline {
        let changed = rt.state.app.islands.poll(1.0);
        if changed {
            rt.invalidate();
            rt.frame(1.0 / 60.0);
        }
        if rt.state.app.islands.is_settled() {
            break;
        }
        std::thread::sleep(Duration::from_millis(8));
    }
    rt.frame(1.0 / 60.0);

    let after_open_mem = procwatch::memory_usage();
    let mut max_layout_nodes = rt.stats.layout_nodes;

    let active_id = WorkbenchRead::active_document(&rt.state)
        .ok_or_else(|| "no active document after open".to_owned())?;
    let (source_bytes, source_chars, top_level_blocks, green_cst_bytes) = {
        let doc = rt
            .state
            .workspace
            .document(active_id)
            .ok_or_else(|| "active document missing".to_owned())?;
        let text = doc.text();
        (
            text.len(),
            text.to_string().chars().count(),
            doc.syntax().top_level_count(),
            doc.syntax().green_memory_bytes(),
        )
    };

    if let Some(leaf_key) = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k.starts_with("leaf-")))
        .and_then(|e| e.key)
    {
        let _ = rt.try_click(&leaf_key);
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);
    }

    rt.key(KeyEvent {
        key: Key::Text("X".to_owned()),
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);

    let chars = ["a", "b", "c", "1", "2", "测", "试", "性", "能", "!"];
    let mut typing_ms = Vec::with_capacity(100);
    for idx in 0..100 {
        let t0 = Instant::now();
        rt.key(KeyEvent {
            key: Key::Text(chars[idx % chars.len()].to_owned()),
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        typing_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        max_layout_nodes = max_layout_nodes.max(rt.stats.layout_nodes);
    }

    let mut backspace_ms = Vec::with_capacity(100);
    for _ in 0..100 {
        let t0 = Instant::now();
        rt.key(KeyEvent {
            key: Key::Backspace,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        backspace_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        max_layout_nodes = max_layout_nodes.max(rt.stats.layout_nodes);
    }

    let scroll_pt = rt.find("document-scroll").unwrap_or((720.0, 450.0));
    let mut scroll_ms = Vec::with_capacity(60);
    for _ in 0..60 {
        let t0 = Instant::now();
        rt.wheel(scroll_pt.0, scroll_pt.1, -320.0);
        rt.frame(1.0 / 60.0);
        scroll_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        max_layout_nodes = max_layout_nodes.max(rt.stats.layout_nodes);
    }

    let tab_switch = if opened_ids.len() > 1 {
        let mut switch_ms = Vec::with_capacity(40);
        for idx in 0..40 {
            let target = opened_ids[idx % opened_ids.len()];
            let t0 = Instant::now();
            let _ = rt.state.route(MAIN_WINDOW_KEY, |w| {
                w.activate(target);
            });
            rt.invalidate();
            rt.frame(1.0 / 60.0);
            switch_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            max_layout_nodes = max_layout_nodes.max(rt.stats.layout_nodes);
        }
        Some(LatencySummary::from_samples(switch_ms))
    } else {
        None
    };

    let _ = rt.state.app.islands.poll(1.0);
    let budget_snap = rt.state.app.islands.budget.snapshot();
    let sync_panel_snapshots_count: usize = rt
        .state
        .windows
        .values()
        .map(|w| w.sub.sync_panel.cached_snapshot_count())
        .sum();
    let sync_panel_snapshots_bytes: usize = rt
        .state
        .windows
        .values()
        .map(|w| w.sub.sync_panel.cached_snapshot_bytes())
        .sum();
    let peak_mem = procwatch::memory_usage();
    let peak_rss_bytes = peak_mem
        .resident
        .into_iter()
        .chain(after_open_mem.resident)
        .max();
    let peak_footprint_bytes = peak_mem
        .footprint
        .into_iter()
        .chain(after_open_mem.footprint)
        .max();

    for id in opened_ids {
        let path = rt
            .state
            .workspace
            .document_path(id)
            .map(|p| p.as_str().to_owned());
        let _ = rt.state.route(MAIN_WINDOW_KEY, |w| {
            w.force_close(id);
        });
        if let Some(path) = path {
            rt.state.app.islands.remove_document(&path);
        }
    }
    rt.state.app.islands.release_idle_caches();
    rt.invalidate();
    rt.frame(1.0 / 60.0);
    if close_wait_secs > 0 {
        std::thread::sleep(Duration::from_secs(close_wait_secs));
    }
    let after_close_mem = procwatch::memory_usage();
    let island_budget_after_close_bytes = rt.state.app.islands.budget.total_bytes();
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    rt.rest();
    let after_rest_mem = procwatch::memory_usage();

    Ok(PerfBenchReport {
        files: files.to_vec(),
        source_bytes,
        source_chars,
        top_level_blocks,
        green_cst_bytes,
        green_bytes_per_source_byte: if source_bytes > 0 {
            green_cst_bytes as f64 / source_bytes as f64
        } else {
            0.0
        },
        green_bytes_per_char: if source_chars > 0 {
            green_cst_bytes as f64 / source_chars as f64
        } else {
            0.0
        },
        cold_start_ms,
        open_and_first_frame_ms,
        typing: LatencySummary::from_samples(typing_ms),
        backspace: LatencySummary::from_samples(backspace_ms),
        scroll: LatencySummary::from_samples(scroll_ms),
        tab_switch,
        max_layout_nodes,
        idle_rss_bytes: idle_mem.resident,
        after_open_rss_bytes: after_open_mem.resident,
        peak_rss_bytes,
        after_close_rss_bytes: after_close_mem.resident,
        after_rest_rss_bytes: after_rest_mem.resident,
        idle_footprint_bytes: idle_mem.footprint,
        after_open_footprint_bytes: after_open_mem.footprint,
        peak_footprint_bytes,
        peak_footprint_hwm_bytes: after_rest_mem.footprint_peak,
        after_close_footprint_bytes: after_close_mem.footprint,
        after_rest_footprint_bytes: after_rest_mem.footprint,
        island_budget_limit_bytes: budget_snap.limit_bytes,
        island_budget_peak_bytes: budget_snap.total_bytes,
        island_budget_after_close_bytes,
        island_budget_breakdown: IslandBreakdownReport::from(budget_snap),
        sync_panel_snapshots_count,
        sync_panel_snapshots_bytes,
    })
}
