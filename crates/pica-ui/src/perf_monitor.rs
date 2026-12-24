//! Opt-in live Rune frame & cache performance monitor (`PICA_PERF_MONITOR=1` or
//! Command Palette toggle).
//!
//! Uses Rune's zero-overhead [`rune::FrameGate`] + [`rune::App::on_frame_observation_when`]
//! so idle/production sessions pay only a single relaxed atomic check per redraw attempt
//! with zero allocations, zero clocks, and zero background threads.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rune::{
    El, FrameEncoded, FrameGate, FrameObservation, FrameOutcome, FrameStage, FrameStageEvent,
    StageBoundary, row, text,
};

use crate::theme::WorkbenchTheme;

/// Key of the opt-in status-bar performance HUD pill.
pub(crate) const PERF_HUD_KEY: &str = "perf-monitor-hud";

/// Rolling sample capacity for update/encode frame timings.
const SAMPLE_WINDOW: usize = 60;

/// Snapshot of recent Rune frame timings, cache hit ratios, and startup readiness.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct PerfSnapshot {
    /// Whether live frame collection is currently enabled.
    pub enabled: bool,
    /// First-frame readiness elapsed time from process launch (`App::on_ready`), in ms.
    pub first_frame_ready_ms: Option<f64>,
    /// Total `Drawn` frames observed while active.
    pub drawn_frames: u64,
    /// Total `Unchanged` frames observed while active.
    pub unchanged_frames: u64,
    /// Total `Skipped` frames observed while active.
    pub skipped_frames: u64,
    /// Latest display refresh rate reported by Rune, in Hz.
    pub refresh_hz: Option<f64>,
    /// Latest CPU update duration (view + layout + paint), in ms.
    pub last_update_ms: Option<f64>,
    /// Latest CPU encode/upload duration, in ms.
    pub last_encode_ms: Option<f64>,
    /// Rolling mean CPU update duration over the last [`SAMPLE_WINDOW`] drawn frames.
    pub avg_update_ms: Option<f64>,
    /// Rolling mean CPU encode duration over the last [`SAMPLE_WINDOW`] drawn frames.
    pub avg_encode_ms: Option<f64>,
    /// Cumulative `memo`/`region` subtree hits across observed drawn frames.
    pub memo_hits: u64,
    /// Cumulative `memo`/`region` subtree misses across observed drawn frames.
    pub memo_misses: u64,
    /// Cumulative retained paint-keep hits across observed drawn frames.
    pub paint_hits: u64,
    /// Cumulative retained paint-keep misses across observed drawn frames.
    pub paint_misses: u64,
    /// Latest measured `View` stage duration, in ms.
    pub last_view_ms: Option<f64>,
    /// Latest measured `Layout` stage duration, in ms.
    pub last_layout_ms: Option<f64>,
}

impl PerfSnapshot {
    /// Percentage of `memo`/`region` lookups that hit cache, or `None` if unexercised.
    #[must_use]
    pub(crate) fn memo_hit_pct(&self) -> Option<u32> {
        let total = self.memo_hits.saturating_add(self.memo_misses);
        if total == 0 {
            return None;
        }
        Some(((self.memo_hits as f64 / total as f64) * 100.0).round() as u32)
    }

    /// Percentage of retained nodes reused via paint-keep, or `None` if unexercised.
    #[must_use]
    pub(crate) fn paint_hit_pct(&self) -> Option<u32> {
        let total = self.paint_hits.saturating_add(self.paint_misses);
        if total == 0 {
            return None;
        }
        Some(((self.paint_hits as f64 / total as f64) * 100.0).round() as u32)
    }

    /// Compact single-line HUD summary formatted for the status bar or stderr log.
    #[must_use]
    pub(crate) fn summary_line(&self) -> String {
        let mut parts: Vec<String> = Vec::with_capacity(6);
        if let Some(hz) = self.refresh_hz {
            parts.push(format!("{}Hz", hz.round() as u32));
        }
        if let Some(upd) = self.avg_update_ms.or(self.last_update_ms) {
            parts.push(format!("upd {upd:.1}ms"));
        }
        if let Some(enc) = self.avg_encode_ms.or(self.last_encode_ms) {
            parts.push(format!("enc {enc:.1}ms"));
        }
        if let Some(pct) = self.memo_hit_pct() {
            parts.push(format!("memo {pct}%"));
        }
        if let Some(pct) = self.paint_hit_pct() {
            parts.push(format!("keep {pct}%"));
        }
        if parts.is_empty() {
            if let Some(ready) = self.first_frame_ready_ms {
                format!("PERF ready {ready:.0}ms")
            } else {
                "PERF active".to_owned()
            }
        } else {
            format!("PERF {}", parts.join(" · "))
        }
    }
}

struct PerfData {
    first_frame_ready_ms: Option<f64>,
    drawn_frames: u64,
    unchanged_frames: u64,
    skipped_frames: u64,
    refresh_hz: Option<f64>,
    last_update_ms: Option<f64>,
    last_encode_ms: Option<f64>,
    update_ring: [f64; SAMPLE_WINDOW],
    update_count: usize,
    update_cursor: usize,
    encode_ring: [f64; SAMPLE_WINDOW],
    encode_count: usize,
    encode_cursor: usize,
    memo_hits: u64,
    memo_misses: u64,
    paint_hits: u64,
    paint_misses: u64,
    view_begin: Option<rune::time::Instant>,
    layout_begin: Option<rune::time::Instant>,
    last_view_ms: Option<f64>,
    last_layout_ms: Option<f64>,
    log_to_stderr: bool,
}

impl Default for PerfData {
    fn default() -> Self {
        Self {
            first_frame_ready_ms: None,
            drawn_frames: 0,
            unchanged_frames: 0,
            skipped_frames: 0,
            refresh_hz: None,
            last_update_ms: None,
            last_encode_ms: None,
            update_ring: [0.0; SAMPLE_WINDOW],
            update_count: 0,
            update_cursor: 0,
            encode_ring: [0.0; SAMPLE_WINDOW],
            encode_count: 0,
            encode_cursor: 0,
            memo_hits: 0,
            memo_misses: 0,
            paint_hits: 0,
            paint_misses: 0,
            view_begin: None,
            layout_begin: None,
            last_view_ms: None,
            last_layout_ms: None,
            log_to_stderr: false,
        }
    }
}

impl PerfData {
    fn push_update(&mut self, ms: f64) {
        if !ms.is_finite() || ms < 0.0 {
            return;
        }
        self.last_update_ms = Some(ms);
        self.update_ring[self.update_cursor] = ms;
        self.update_cursor = (self.update_cursor + 1) % SAMPLE_WINDOW;
        self.update_count = (self.update_count + 1).min(SAMPLE_WINDOW);
    }

    fn push_encode(&mut self, ms: f64) {
        if !ms.is_finite() || ms < 0.0 {
            return;
        }
        self.last_encode_ms = Some(ms);
        self.encode_ring[self.encode_cursor] = ms;
        self.encode_cursor = (self.encode_cursor + 1) % SAMPLE_WINDOW;
        self.encode_count = (self.encode_count + 1).min(SAMPLE_WINDOW);
    }

    fn avg_update(&self) -> Option<f64> {
        (self.update_count > 0).then(|| {
            self.update_ring[..self.update_count].iter().sum::<f64>() / self.update_count as f64
        })
    }

    fn avg_encode(&self) -> Option<f64> {
        (self.encode_count > 0).then(|| {
            self.encode_ring[..self.encode_count].iter().sum::<f64>() / self.encode_count as f64
        })
    }

    fn snapshot(&self, enabled: bool) -> PerfSnapshot {
        PerfSnapshot {
            enabled,
            first_frame_ready_ms: self.first_frame_ready_ms,
            drawn_frames: self.drawn_frames,
            unchanged_frames: self.unchanged_frames,
            skipped_frames: self.skipped_frames,
            refresh_hz: self.refresh_hz,
            last_update_ms: self.last_update_ms,
            last_encode_ms: self.last_encode_ms,
            avg_update_ms: self.avg_update(),
            avg_encode_ms: self.avg_encode(),
            memo_hits: self.memo_hits,
            memo_misses: self.memo_misses,
            paint_hits: self.paint_hits,
            paint_misses: self.paint_misses,
            last_view_ms: self.last_view_ms,
            last_layout_ms: self.last_layout_ms,
        }
    }
}

struct PerfMonitorInner {
    enabled: AtomicBool,
    gate: FrameGate,
    data: Mutex<PerfData>,
}

/// Thread-safe handle shared between `App` observability hooks and `WorkbenchState`.
#[derive(Clone)]
pub(crate) struct PerfMonitorHandle {
    inner: Arc<PerfMonitorInner>,
}

impl Default for PerfMonitorHandle {
    fn default() -> Self {
        Self::new(false, false)
    }
}

impl PerfMonitorHandle {
    /// Creates a handle with explicit initial `enabled` and `log_to_stderr` flags.
    #[must_use]
    pub(crate) fn new(enabled: bool, log_to_stderr: bool) -> Self {
        Self {
            inner: Arc::new(PerfMonitorInner {
                enabled: AtomicBool::new(enabled),
                gate: FrameGate::new(enabled),
                data: Mutex::new(PerfData {
                    log_to_stderr,
                    ..PerfData::default()
                }),
            }),
        }
    }

    /// Reads `PICA_PERF_MONITOR` from the process environment (`1`/`true`/`on`/`log`).
    /// Isolated test instances always start disabled unless explicitly toggled.
    #[must_use]
    pub(crate) fn from_env(isolated: bool) -> Self {
        if isolated {
            return Self::new(false, false);
        }
        let raw = std::env::var("PICA_PERF_MONITOR").unwrap_or_default();
        let trimmed = raw.trim().to_ascii_lowercase();
        match trimmed.as_str() {
            "1" | "true" | "on" | "yes" => Self::new(true, false),
            "log" | "verbose" => Self::new(true, true),
            _ => Self::new(false, false),
        }
    }

    /// Returns the Rune [`FrameGate`] wired into `App::on_frame_observation_when`.
    #[must_use]
    pub(crate) fn gate(&self) -> FrameGate {
        self.inner.gate.clone()
    }

    /// Returns `true` when performance monitoring is active.
    #[must_use]
    pub(crate) fn is_enabled(&self) -> bool {
        self.inner.enabled.load(Ordering::Relaxed)
    }

    /// Enables or disables live collection on the shared [`FrameGate`].
    pub(crate) fn set_enabled(&self, enabled: bool) {
        self.inner.enabled.store(enabled, Ordering::Relaxed);
        self.inner.gate.set_enabled(enabled);
    }

    /// Flips live collection on/off and returns the new enabled state.
    pub(crate) fn toggle(&self) -> bool {
        let next = !self.is_enabled();
        self.set_enabled(next);
        next
    }

    /// Records `App::on_ready` first-frame readiness latency in milliseconds.
    pub(crate) fn record_ready_ms(&self, ready_ms: f64) {
        if !ready_ms.is_finite() || ready_ms < 0.0 {
            return;
        }
        let mut data = lock(&self.inner.data);
        if data.first_frame_ready_ms.is_none() {
            data.first_frame_ready_ms = Some(ready_ms);
            if data.log_to_stderr {
                eprintln!("[pica-perf] App::on_ready at {ready_ms:.1}ms");
            }
        }
    }

    /// Consumes a gated [`FrameObservation`] from `App::on_frame_observation_when`.
    pub(crate) fn record_observation(&self, obs: FrameObservation<'_>) {
        match obs {
            FrameObservation::Stage(stage) => self.record_stage(stage),
            FrameObservation::Encoded(frame) => self.record_encoded(frame),
            FrameObservation::Interrupted => {
                let mut data = lock(&self.inner.data);
                data.view_begin = None;
                data.layout_begin = None;
            }
            _ => {}
        }
    }

    /// Records a [`FrameStageEvent`] boundary.
    pub(crate) fn record_stage(&self, event: &FrameStageEvent) {
        let mut data = lock(&self.inner.data);
        match (event.stage(), event.boundary()) {
            (FrameStage::View, StageBoundary::Begin) => {
                data.view_begin = Some(event.at());
            }
            (FrameStage::View, StageBoundary::End) => {
                if let Some(start) = data.view_begin.take() {
                    data.last_view_ms =
                        Some(event.at().duration_since(start).as_secs_f64() * 1000.0);
                }
            }
            (FrameStage::Layout, StageBoundary::Begin) => {
                data.layout_begin = Some(event.at());
            }
            (FrameStage::Layout, StageBoundary::End) => {
                if let Some(start) = data.layout_begin.take() {
                    data.last_layout_ms =
                        Some(event.at().duration_since(start).as_secs_f64() * 1000.0);
                }
            }
            _ => {}
        }
    }

    /// Records a completed [`FrameEncoded`] report.
    pub(crate) fn record_encoded(&self, frame: &FrameEncoded) {
        let mut data = lock(&self.inner.data);
        match frame.outcome() {
            FrameOutcome::Drawn => {
                data.drawn_frames = data.drawn_frames.saturating_add(1);
                if let Some(hz) = frame.refresh_hz() {
                    data.refresh_hz = Some(hz);
                }
                if let Some(ms) = frame.update_ms() {
                    data.push_update(ms);
                }
                if let Some(ms) = frame.encode_ms() {
                    data.push_encode(ms);
                }
                if let Some(counts) = frame.cache_counts() {
                    data.memo_hits = data.memo_hits.saturating_add(u64::from(counts.memo_hits));
                    data.memo_misses = data
                        .memo_misses
                        .saturating_add(u64::from(counts.memo_misses));
                    data.paint_hits = data.paint_hits.saturating_add(u64::from(counts.paint_hits));
                    data.paint_misses = data
                        .paint_misses
                        .saturating_add(u64::from(counts.paint_misses));
                }
                if data.log_to_stderr && data.drawn_frames.is_multiple_of(60) {
                    let snap = data.snapshot(true);
                    eprintln!("[pica-perf] {}", snap.summary_line());
                }
            }
            FrameOutcome::Unchanged => {
                data.unchanged_frames = data.unchanged_frames.saturating_add(1);
            }
            FrameOutcome::Skipped => {
                data.skipped_frames = data.skipped_frames.saturating_add(1);
            }
            _ => {}
        }
    }

    /// Captures a point-in-time [`PerfSnapshot`].
    #[must_use]
    pub(crate) fn snapshot(&self) -> PerfSnapshot {
        let enabled = self.is_enabled();
        lock(&self.inner.data).snapshot(enabled)
    }
}

/// Builds a compact status-bar HUD pill when `monitor` is enabled, or `None` when disabled.
#[must_use]
pub(crate) fn perf_hud_pill(monitor: &PerfMonitorHandle, theme: WorkbenchTheme) -> Option<El> {
    if !monitor.is_enabled() {
        return None;
    }
    let summary = monitor.snapshot().summary_line();
    Some(
        row()
            .key(PERF_HUD_KEY)
            .role("status")
            .label(summary.clone())
            .shrink_by(0.0)
            .h(18.0)
            .px(6.0)
            .items_center()
            .radius(4.0)
            .fill(theme.accent.alpha(if theme.dark { 0.16 } else { 0.10 }))
            .border(1.0, theme.accent.alpha(0.32))
            .child(
                text(summary)
                    .font(theme.mono_xs)
                    .color(theme.accent)
                    .a11y_hidden(),
            ),
    )
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Deterministic thread-local white-box workload counters for L5 performance regression gates (#599).
///
/// Tracks UI-thread work via thread-local cells so production builds pay zero atomic
/// contention and parallel `cargo test` threads never cross-contaminate one another.
pub(crate) mod whitebox {
    use std::cell::Cell;

    /// Point-in-time snapshot of white-box UI-thread workload counters.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub(crate) struct WhiteboxSnapshot {
        pub sync_math_rasterizes: u64,
        pub snapshot_cache_clears: u64,
        pub visual_diff_computes: u64,
        pub full_syntax_parses: u64,
        pub diagnostics_runs: u64,
        pub ipc_coalesced_batches: u64,
        pub ipc_frame_commits: u64,
    }

    thread_local! {
        static COUNTERS: Cell<WhiteboxSnapshot> = const {
            Cell::new(WhiteboxSnapshot {
                sync_math_rasterizes: 0,
                snapshot_cache_clears: 0,
                visual_diff_computes: 0,
                full_syntax_parses: 0,
                diagnostics_runs: 0,
                ipc_coalesced_batches: 0,
                ipc_frame_commits: 0,
            })
        };
    }

    #[cfg(test)]
    impl WhiteboxSnapshot {
        /// Computes the monotonic delta `self - earlier`.
        #[must_use]
        pub(crate) fn since(self, earlier: Self) -> Self {
            Self {
                sync_math_rasterizes: self
                    .sync_math_rasterizes
                    .saturating_sub(earlier.sync_math_rasterizes),
                snapshot_cache_clears: self
                    .snapshot_cache_clears
                    .saturating_sub(earlier.snapshot_cache_clears),
                visual_diff_computes: self
                    .visual_diff_computes
                    .saturating_sub(earlier.visual_diff_computes),
                full_syntax_parses: self
                    .full_syntax_parses
                    .saturating_sub(earlier.full_syntax_parses),
                diagnostics_runs: self
                    .diagnostics_runs
                    .saturating_sub(earlier.diagnostics_runs),
                ipc_coalesced_batches: self
                    .ipc_coalesced_batches
                    .saturating_sub(earlier.ipc_coalesced_batches),
                ipc_frame_commits: self
                    .ipc_frame_commits
                    .saturating_sub(earlier.ipc_frame_commits),
            }
        }
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn snapshot() -> WhiteboxSnapshot {
        COUNTERS.with(Cell::get)
    }

    #[inline]
    fn bump(f: impl FnOnce(&mut WhiteboxSnapshot)) {
        COUNTERS.with(|c| {
            let mut v = c.get();
            f(&mut v);
            c.set(v);
        });
    }

    #[inline]
    pub(crate) fn inc_sync_math_rasterize() {
        bump(|v| v.sync_math_rasterizes = v.sync_math_rasterizes.saturating_add(1));
    }

    #[inline]
    pub(crate) fn inc_snapshot_cache_clear() {
        bump(|v| v.snapshot_cache_clears = v.snapshot_cache_clears.saturating_add(1));
    }

    #[inline]
    pub(crate) fn inc_visual_diff_compute() {
        bump(|v| v.visual_diff_computes = v.visual_diff_computes.saturating_add(1));
    }

    #[inline]
    pub(crate) fn inc_full_syntax_parse(count: u64) {
        bump(|v| v.full_syntax_parses = v.full_syntax_parses.saturating_add(count));
    }

    #[inline]
    pub(crate) fn inc_diagnostics_run() {
        bump(|v| v.diagnostics_runs = v.diagnostics_runs.saturating_add(1));
    }

    #[inline]
    pub(crate) fn inc_ipc_coalesced_batch() {
        bump(|v| v.ipc_coalesced_batches = v.ipc_coalesced_batches.saturating_add(1));
    }

    #[inline]
    pub(crate) fn inc_ipc_frame_commit() {
        bump(|v| v.ipc_frame_commits = v.ipc_frame_commits.saturating_add(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn perf_monitor_starts_off_and_toggles_gate_cleanly() {
        let handle = PerfMonitorHandle::from_env(true);
        assert!(!handle.is_enabled());
        assert!(!handle.gate().enabled());
        assert!(perf_hud_pill(&handle, WorkbenchTheme::new(false)).is_none());

        assert!(handle.toggle());
        assert!(handle.is_enabled());
        assert!(handle.gate().enabled());
        assert!(perf_hud_pill(&handle, WorkbenchTheme::new(true)).is_some());

        handle.record_ready_ms(42.5);
        let snap = handle.snapshot();
        assert_eq!(snap.first_frame_ready_ms, Some(42.5));
        assert!(snap.summary_line().contains("42ms") || snap.summary_line().contains("43ms"));

        assert!(!handle.toggle());
        assert!(!handle.gate().enabled());
    }
}
