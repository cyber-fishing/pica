//! Non-blocking background workspace scan/maintenance host and durable local
//! application usage tracker.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{Duration as ChronoDuration, Local};
use pica_buffer::Revision;
use pica_markdown::SyntaxId;
use pica_settings::user_data_dir;
use pica_workspace::{
    CollectDisposition, CollectProgress, DocumentId, EmptyDirsReport, MediaCollectReport,
    MediaGcReport, WorkspaceConfig, WorkspacePath, WorkspaceSession,
    collect_scattered_media_with_progress, gc_media_vault, prune_empty_dirs,
};
use rune::Waker;
use serde::{Deserialize, Serialize};

use super::text_stats::{DocumentTextStats, WorkspaceStats, scan_workspace_stats};
use crate::async_slot::{ProgressTaskSlot, TaskSlot, WakerSlot};
use crate::ui_kit::write_atomic;

/// Maximum idle gap (seconds) counted as continuous active session time.
const MAX_ACTIVE_TICK_GAP_SECS: u64 = 120;
/// Minimum interval between background disk flushes of `usage_stats.json`.
const PERSIST_MIN_INTERVAL: Duration = Duration::from_secs(60);
/// Maximum daily buckets retained in `usage_stats.json`.
const MAX_DAILY_BUCKETS: usize = 365;

/// Completed background Media Vault GC reply.
pub(crate) struct MediaGcOutcome {
    pub notify_user: bool,
    pub result: Result<MediaGcReport, String>,
}

/// Non-blocking per-window background workspace stats scanner, Media Vault GC,
/// and scattered-media consolidation runner.
pub(crate) struct WorkspaceStatsHost {
    root: PathBuf,
    waker: WakerSlot,
    scan: TaskSlot<WorkspaceStats>,
    gc: TaskSlot<MediaGcOutcome>,
    collect: ProgressTaskSlot<CollectProgress, Result<MediaCollectReport, String>>,
    finalize: ProgressTaskSlot<CollectProgress, MediaCollectReport>,
    empty_clean: TaskSlot<Result<EmptyDirsReport, String>>,
    latest: Option<Arc<WorkspaceStats>>,
    refresh_queued: bool,
    auto_gc_pending: bool,
}

impl WorkspaceStatsHost {
    /// Creates an idle scanner targeting `root` (does zero disk I/O until [`Self::refresh`]).
    #[must_use]
    pub(crate) fn new(root: PathBuf) -> Self {
        let waker = WakerSlot::new();
        Self {
            root,
            scan: TaskSlot::with_waker(waker.clone()),
            gc: TaskSlot::with_waker(waker.clone()),
            collect: ProgressTaskSlot::with_waker(waker.clone()),
            finalize: ProgressTaskSlot::with_waker(waker.clone()),
            empty_clean: TaskSlot::with_waker(waker.clone()),
            waker,
            latest: None,
            refresh_queued: false,
            auto_gc_pending: false,
        }
    }

    /// Installs the Rune [`Waker`] so completed background scans wake `poll_all`.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.waker.install(waker);
    }

    /// Starts an asynchronous scan of the workspace root on Rune's worker pool.
    pub(crate) fn refresh(&mut self) {
        // A new receiver would abandon the old reply but not stop its expensive scan.
        if self.scan.is_running() {
            self.refresh_queued = true;
            return;
        }
        let root = self.root.clone();
        self.scan
            .spawn("pica-workspace-stats", move || scan_workspace_stats(&root));
    }

    /// Wait for recovery and session restore before considering startup cleanup.
    pub(crate) fn queue_startup_gc(&mut self) {
        self.auto_gc_pending = true;
    }

    pub(crate) fn take_startup_gc(&mut self) -> bool {
        std::mem::take(&mut self.auto_gc_pending)
    }

    /// Starts an off-thread orphan media GC job against `vault_dir` while protecting
    /// any media referenced by unsaved `open_documents`.
    pub(crate) fn start_media_gc(
        &mut self,
        vault_dir: String,
        open_documents: Vec<(WorkspacePath, pica_buffer::Rope)>,
        min_age_secs: u64,
        notify_user: bool,
    ) {
        let root = self.root.clone();
        let _ = self.gc.start_if_idle("pica-media-vault-gc", move || {
            if !notify_user
                && !pica_workspace::media_gc_due(&root, &vault_dir, min_age_secs).unwrap_or(false)
            {
                return MediaGcOutcome {
                    notify_user,
                    result: Ok(MediaGcReport::default()),
                };
            }
            let open_documents = materialize_documents(open_documents);
            let result = gc_media_vault(
                &root,
                &WorkspaceConfig::default(),
                &vault_dir,
                &open_documents,
                min_age_secs,
                false,
            )
            .map_err(|err| err.to_string());
            MediaGcOutcome {
                notify_user,
                result,
            }
        });
    }

    /// Drains any completed background Media Vault GC run.
    pub(crate) fn poll_media_gc(&mut self) -> Option<MediaGcOutcome> {
        self.gc.poll()
    }

    /// Whether a Media Vault orphan GC job is currently running.
    #[must_use]
    pub(crate) const fn is_gc_running(&self) -> bool {
        self.gc.is_running()
    }

    /// Starts an off-thread scattered-media consolidation job targeting `vault_dir`,
    /// keeping open documents untouched on disk so the desktop host applies their
    /// rewritten text through undoable `DocumentSession` transactions.
    pub(crate) fn start_media_collect(
        &mut self,
        vault_dir: String,
        open_documents: Vec<(WorkspacePath, pica_buffer::Rope)>,
        disposition: CollectDisposition,
    ) {
        if self.is_collect_running() {
            return;
        }
        let root = self.root.clone();
        let _ = self.collect.start(
            "pica-media-collect",
            Some(CollectProgress::Scanning {
                done_notes: 0,
                total_notes: 0,
            }),
            move |reporter| {
                let open_documents = materialize_documents(open_documents);
                collect_scattered_media_with_progress(
                    &root,
                    &WorkspaceConfig::default(),
                    &vault_dir,
                    &open_documents,
                    disposition,
                    false,
                    move |p| reporter.report(p),
                )
                .map_err(|err| err.to_string())
            },
        );
    }

    /// Cancels any active scattered-media collection or finalization job (#556).
    pub(crate) fn cancel_media_collect(&mut self) {
        self.collect.cancel();
        self.finalize.cancel();
    }

    /// Drains live stage-by-stage progress updates for an active consolidation job,
    /// returning `true` when visible progress changed.
    pub(crate) fn poll_collect_progress(&mut self) -> bool {
        self.collect.poll_progress()
    }

    /// Latest live consolidation progress snapshot while a consolidation job runs.
    #[must_use]
    pub(crate) const fn collect_progress(&self) -> Option<&CollectProgress> {
        match self.collect.latest_progress() {
            Some(p) => Some(p),
            None => self.finalize.latest_progress(),
        }
    }

    /// Drains a completed background media consolidation run.
    pub(crate) fn poll_media_collect(&mut self) -> Option<Result<MediaCollectReport, String>> {
        self.collect.poll_result()
    }

    /// Finishes trashing/removing deferred originals referenced by open notes off-thread
    /// once every referencing open editor buffer has committed cleanly.
    pub(crate) fn start_finalize_originals(
        &mut self,
        protected_rel_paths: Vec<String>,
        mut report: MediaCollectReport,
    ) {
        let root = self.root.clone();
        let total_files = report.pending_open_originals.len();
        let _ = self.finalize.start(
            "pica-media-collect-finalize",
            Some(CollectProgress::Cleaning {
                done_files: 0,
                total_files,
            }),
            move |_reporter| {
                report.finalize_pending(&root, &protected_rel_paths);
                report
            },
        );
    }

    /// Drains a completed off-thread deferred-originals cleanup run.
    pub(crate) fn poll_finalize_originals(&mut self) -> Option<MediaCollectReport> {
        self.finalize.poll_result()
    }

    /// Whether a scattered-media consolidation job is currently running.
    #[must_use]
    pub(crate) const fn is_collect_running(&self) -> bool {
        self.collect.is_running() || self.finalize.is_running()
    }

    /// Starts an off-thread empty-folder pruning job strictly inside the workspace root.
    pub(crate) fn start_clean_empty_dirs(&mut self) {
        let root = self.root.clone();
        let _ = self
            .empty_clean
            .start_if_idle("pica-clean-empty-dirs", move || {
                prune_empty_dirs(&root, false).map_err(|err| err.to_string())
            });
    }

    /// Drains a completed background empty-folder cleanup run.
    pub(crate) fn poll_clean_empty_dirs(&mut self) -> Option<Result<EmptyDirsReport, String>> {
        self.empty_clean.poll()
    }

    /// Whether an empty-folder cleanup job is currently running.
    #[must_use]
    pub(crate) const fn is_empty_clean_running(&self) -> bool {
        self.empty_clean.is_running()
    }

    /// Starts an initial scan only if no scan has completed or is in flight yet.
    pub(crate) fn ensure_scanned(&mut self) {
        if self.latest.is_none() && !self.scan.is_running() {
            self.refresh();
        }
    }

    /// Drains completed scans and returns `Some(&WorkspaceStats)` when a fresh scan landed.
    pub(crate) fn poll(&mut self) -> Option<&WorkspaceStats> {
        if let Some(stats) = self.scan.poll() {
            self.latest = Some(Arc::new(stats));
            if std::mem::take(&mut self.refresh_queued) {
                self.refresh();
            }
            self.latest.as_deref()
        } else {
            None
        }
    }

    /// Whether a background scan is currently running.
    #[must_use]
    pub(crate) const fn is_scanning(&self) -> bool {
        self.scan.is_running()
    }

    /// Most recently completed workspace snapshot, if any.
    #[must_use]
    pub(crate) const fn latest(&self) -> Option<&Arc<WorkspaceStats>> {
        self.latest.as_ref()
    }
}

fn materialize_documents(
    docs: Vec<(WorkspacePath, pica_buffer::Rope)>,
) -> Vec<(WorkspacePath, String)> {
    docs.into_iter()
        .map(|(path, text)| (path, text.to_string()))
        .collect()
}

/// One calendar day's local usage summary.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DailyUsage {
    pub opens: u32,
    pub active_seconds: u64,
    pub lines_edited: u64,
    pub words_edited: u64,
}

/// Per-workspace high-water mark stored by hashed workspace key (privacy-safe).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct WorkspaceHighwater {
    pub max_markdown_lines: u64,
    pub max_markdown_words: u64,
}

/// Durable local-only usage file persisted at `<user_data_dir>/usage_stats.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct PersistedUsageStats {
    version: u32,
    total_active_seconds: u64,
    total_opens: u64,
    lifetime_lines_edited: u64,
    lifetime_words_edited: u64,
    daily: BTreeMap<String, DailyUsage>,
    #[serde(default)]
    workspaces: BTreeMap<String, WorkspaceHighwater>,
}

impl Default for PersistedUsageStats {
    fn default() -> Self {
        Self {
            version: 1,
            total_active_seconds: 0,
            total_opens: 0,
            lifetime_lines_edited: 0,
            lifetime_words_edited: 0,
            daily: BTreeMap::new(),
            workspaces: BTreeMap::new(),
        }
    }
}

/// One day entry for the 7-day open-frequency mini chart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DailyChartBar {
    /// Short calendar label such as `"12-10"`.
    pub label: String,
    /// Number of launches recorded on that day.
    pub opens: u32,
    /// Active seconds recorded on that day.
    pub active_seconds: u64,
    /// True when this bar represents today.
    pub is_today: bool,
}

/// Read-only combined snapshot rendered by the Settings → Statistics section.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct UsageInsightsSnapshot {
    pub lifetime_lines_processed: u64,
    pub lifetime_words_processed: u64,
    pub lifetime_lines_edited: u64,
    pub total_active_seconds: u64,
    pub total_opens: u64,
    pub active_days: usize,
    pub avg_opens_per_day: f64,
    pub today_opens: u32,
    pub today_active_seconds: u64,
    pub last_7_days: Vec<DailyChartBar>,
    pub workspace: Option<Arc<WorkspaceStats>>,
    pub workspace_scanning: bool,
    pub media_gc_running: bool,
    pub media_collect_running: bool,
    pub empty_clean_running: bool,
    pub media_collect_progress: Option<CollectProgress>,
    pub media_collect_keep_originals: bool,
    pub active_doc_name: Option<String>,
    pub active_doc_stats: Option<DocumentTextStats>,
}

/// Application-wide persistent local usage tracker (owned by `AppSubsystems`).
pub(crate) struct AppUsageTracker {
    storage_path: Option<PathBuf>,
    corrupt_on_disk: bool,
    persist_slot: TaskSlot<()>,
    data: PersistedUsageStats,
    observed: BTreeMap<DocumentId, (SyntaxId, Revision, DocumentTextStats)>,
    last_tick: Instant,
    last_persist: Instant,
    dirty: bool,
}

impl AppUsageTracker {
    /// Loads local usage data (or starts fresh in memory when `isolated`) and
    /// records one app launch for today.
    #[must_use]
    pub(crate) fn load(isolated: bool) -> Self {
        let storage_path = (!isolated).then(|| user_data_dir().join("usage_stats.json"));
        Self::load_with_path(storage_path)
    }

    /// Creates a tracker backed by an explicit path (used in unit tests).
    #[cfg(test)]
    pub(crate) fn load_at(path: PathBuf) -> Self {
        Self::load_with_path(Some(path))
    }

    fn load_with_path(storage_path: Option<PathBuf>) -> Self {
        let (mut data, corrupt_on_disk) = match storage_path.as_ref() {
            None => (PersistedUsageStats::default(), false),
            Some(path) => match fs::read(path) {
                Ok(bytes) => match serde_json::from_slice::<PersistedUsageStats>(&bytes) {
                    Ok(parsed) => (parsed, false),
                    Err(_) => (PersistedUsageStats::default(), true),
                },
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    (PersistedUsageStats::default(), false)
                }
                Err(_) => (PersistedUsageStats::default(), true),
            },
        };
        let today = today_key();
        data.total_opens = data.total_opens.saturating_add(1);
        let entry = data.daily.entry(today).or_default();
        entry.opens = entry.opens.saturating_add(1);
        trim_daily_buckets(&mut data.daily);
        let now = Instant::now();
        let mut tracker = Self {
            storage_path,
            corrupt_on_disk,
            persist_slot: TaskSlot::new(),
            data,
            observed: BTreeMap::new(),
            last_tick: now,
            last_persist: now,
            dirty: !corrupt_on_disk,
        };
        tracker.persist_if_due(true);
        tracker
    }

    /// Accrues active elapsed wall-clock seconds since the previous tick,
    /// ignoring long idle sleeps (> [`MAX_ACTIVE_TICK_GAP_SECS`]).
    ///
    /// When `force` is `false`, waits until at least 15 seconds have elapsed so
    /// steady-state polls never churn visible state on every second boundary.
    pub(crate) fn tick_activity(&mut self, now: Instant, force: bool) {
        let elapsed = now.saturating_duration_since(self.last_tick).as_secs();
        if elapsed == 0 || (!force && elapsed < 15) {
            return;
        }
        self.last_tick = now;
        let counted = elapsed.min(MAX_ACTIVE_TICK_GAP_SECS);
        if counted > 0 {
            self.data.total_active_seconds = self.data.total_active_seconds.saturating_add(counted);
            let entry = self.data.daily.entry(today_key()).or_default();
            entry.active_seconds = entry.active_seconds.saturating_add(counted);
            trim_daily_buckets(&mut self.data.daily);
            self.dirty = true;
            self.persist_if_due(false);
        }
    }

    /// All windows share this watermark. A late result from another view
    /// must not rewind it, and undo, reload and agent writes reset it.
    pub(super) fn observe(
        &mut self,
        ws: &WorkspaceSession,
        id: DocumentId,
        baseline: SyntaxId,
        rev: Revision,
        stats: DocumentTextStats,
    ) {
        if self.observed.len() >= 64 && !self.observed.contains_key(&id) {
            self.observed.retain(|key, _| ws.document(*key).is_some());
        }
        if let Some(&(prior_baseline, before, previous)) = self.observed.get(&id)
            && prior_baseline == baseline
        {
            if before >= rev {
                return;
            }
            self.record_edit_delta(
                stats.lines.saturating_sub(previous.lines) as u64,
                stats.words.saturating_sub(previous.words) as u64,
            );
        }
        self.observed.insert(id, (baseline, rev, stats));
    }

    /// Records edited line/word delta when a document is saved or edited.
    pub(crate) fn record_edit_delta(&mut self, lines: u64, words: u64) {
        if lines == 0 && words == 0 {
            return;
        }
        self.data.lifetime_lines_edited = self.data.lifetime_lines_edited.saturating_add(lines);
        self.data.lifetime_words_edited = self.data.lifetime_words_edited.saturating_add(words);
        let entry = self.data.daily.entry(today_key()).or_default();
        entry.lines_edited = entry.lines_edited.saturating_add(lines);
        entry.words_edited = entry.words_edited.saturating_add(words);
        trim_daily_buckets(&mut self.data.daily);
        self.dirty = true;
        self.persist_if_due(false);
    }

    /// Updates the privacy-hashed high-water mark for `workspace_root` from a scan.
    pub(crate) fn record_workspace_scan(&mut self, workspace_root: &Path, stats: &WorkspaceStats) {
        let key = hash_workspace_path(workspace_root);
        let hw = self.data.workspaces.entry(key).or_default();
        let mut changed = false;
        if stats.markdown_lines > hw.max_markdown_lines {
            hw.max_markdown_lines = stats.markdown_lines;
            changed = true;
        }
        if stats.markdown_words > hw.max_markdown_words {
            hw.max_markdown_words = stats.markdown_words;
            changed = true;
        }
        if changed {
            self.dirty = true;
            self.persist_if_due(false);
        }
    }

    /// Builds a read-only [`UsageInsightsSnapshot`] combining lifetime analytics,
    /// workspace scan metrics, and the currently open document's stats.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn snapshot(
        &self,
        workspace: Option<Arc<WorkspaceStats>>,
        workspace_scanning: bool,
        media_gc_running: bool,
        media_collect_running: bool,
        empty_clean_running: bool,
        media_collect_progress: Option<CollectProgress>,
        media_collect_keep_originals: bool,
        active_doc_name: Option<String>,
        active_doc_stats: Option<DocumentTextStats>,
    ) -> UsageInsightsSnapshot {
        let ws_lines_sum: u64 = self
            .data
            .workspaces
            .values()
            .map(|w| w.max_markdown_lines)
            .sum();
        let ws_words_sum: u64 = self
            .data
            .workspaces
            .values()
            .map(|w| w.max_markdown_words)
            .sum();
        let cur_ws_lines = workspace.as_ref().map_or(0, |w| w.markdown_lines);
        let cur_ws_words = workspace.as_ref().map_or(0, |w| w.markdown_words);
        let lifetime_lines_processed = ws_lines_sum
            .max(cur_ws_lines)
            .saturating_add(self.data.lifetime_lines_edited);
        let lifetime_words_processed = ws_words_sum
            .max(cur_ws_words)
            .saturating_add(self.data.lifetime_words_edited);

        // The daily buffer is bounded. Never divide lifetime launches by retained days.
        let active_days = self.data.daily.len();
        let recorded_opens: u64 = self
            .data
            .daily
            .values()
            .map(|day| u64::from(day.opens))
            .sum();
        let avg_opens_per_day = recorded_opens as f64 / active_days.max(1) as f64;
        let today = today_key();
        let today_entry = self.data.daily.get(&today).cloned().unwrap_or_default();

        let now_local = Local::now().date_naive();
        let mut last_7_days = Vec::with_capacity(7);
        for offset in (0..7).rev() {
            let date = now_local - ChronoDuration::days(offset);
            let key = date.format("%Y-%m-%d").to_string();
            let label = date.format("%m-%d").to_string();
            let day = self.data.daily.get(&key);
            last_7_days.push(DailyChartBar {
                label,
                opens: day.map_or(0, |d| d.opens),
                active_seconds: day.map_or(0, |d| d.active_seconds),
                is_today: offset == 0,
            });
        }

        UsageInsightsSnapshot {
            lifetime_lines_processed,
            lifetime_words_processed,
            lifetime_lines_edited: self.data.lifetime_lines_edited,
            total_active_seconds: self.data.total_active_seconds,
            total_opens: self.data.total_opens,
            active_days,
            avg_opens_per_day,
            today_opens: today_entry.opens,
            today_active_seconds: today_entry.active_seconds,
            last_7_days,
            workspace,
            workspace_scanning,
            media_gc_running,
            media_collect_running,
            empty_clean_running,
            media_collect_progress,
            media_collect_keep_originals,
            active_doc_name,
            active_doc_stats,
        }
    }

    pub(super) fn persist_if_due(&mut self, force: bool) {
        if !self.dirty || self.corrupt_on_disk {
            self.dirty = false;
            return;
        }
        let Some(path) = self.storage_path.clone() else {
            self.dirty = false;
            return;
        };
        let now = Instant::now();
        if !force && now.saturating_duration_since(self.last_persist) < PERSIST_MIN_INTERVAL {
            return;
        }
        self.last_persist = now;
        self.dirty = false;
        let Ok(bytes) = serde_json::to_vec(&self.data) else {
            return;
        };
        if force {
            write_atomic(&path, &bytes);
        } else {
            self.persist_slot
                .spawn("pica-save-usage-stats", move || write_atomic(&path, &bytes));
        }
    }
}

impl Drop for AppUsageTracker {
    fn drop(&mut self) {
        self.tick_activity(Instant::now(), true);
        self.persist_if_due(true);
    }
}

fn today_key() -> String {
    Local::now().format("%Y-%m-%d").to_string()
}

fn trim_daily_buckets(daily: &mut BTreeMap<String, DailyUsage>) {
    while daily.len() > MAX_DAILY_BUCKETS {
        if let Some(oldest) = daily.keys().next().cloned() {
            daily.remove(&oldest);
        } else {
            break;
        }
    }
}

fn hash_workspace_path(path: &Path) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in path.to_string_lossy().as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}
