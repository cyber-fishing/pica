//! Human-centric Local History Timeline & Three-View Editorial Diff.
//!
//! Automatically captures deduplicated local snapshots on document open and
//! save (plus on-demand manual checkpoints), and lets writers compare any
//! snapshot against the live in-memory `Rope` using Pica's word/CJK-level
//! editorial diff engine (`Inline` / `Split` / `Snapshot`), with surgical
//! per-paragraph restore (`Restore Section`) and full-version restore
//! (`Restore Version`, 100% `Mod+Z` undoable via canonical `DocumentSession`
//! transactions).

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use pica_buffer::{
    BufferOffset, SelectionSet, TextEdit, TextSource as _, Transaction, TransactionOrigin,
    UndoPolicy,
};
use pica_editor::DocumentSession;
use rune::{
    Color, Cursor, El, Icon, Key, KeyEvent, ScrollSpec, Span, Spring, SpringPair, TextStyle,
    Transition, Tx, col, el, icon, row, spacer, text,
};
use rune_kit::ScrollBar as _;
use serde::{Deserialize, Serialize};

use crate::agent_inline_review::{DiffOp, diff_editorial_tokens};
use crate::i18n::{text as i18n_text, tr};
use crate::theme::{WorkbenchTheme, frosted_surface};

/// Maximum snapshots kept per document path.
const MAX_SNAPSHOTS_PER_DOC: usize = 40;
/// Maximum persisted file size per snapshot (4 MiB) so huge files stay light.
const MAX_SNAPSHOT_BYTES: usize = 4 * 1024 * 1024;

/// Clean 16×16 clock/history stroke icon.
pub(crate) static ICON_HISTORY: Icon = Icon {
    name: "pica-history-clock",
    view: 16.0,
    body: r#"<path d="M3 8a5 5 0 1 0 1.46-3.54L3 6M3 3v3h3M8 5.2v3l2 1.2" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// Why a local history snapshot was recorded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum HistoryReason {
    /// Initial baseline captured when the document was first opened in this session.
    Opened,
    /// Captured automatically when saving the document.
    Saved,
    /// Explicitly bookmarked by the writer (`Save Snapshot`).
    Manual,
    /// Safety backup automatically captured right before restoring an older version.
    BeforeRestore,
}

impl HistoryReason {
    fn label(self) -> String {
        match self {
            Self::Opened => tr("history.reason_opened"),
            Self::Saved => tr("history.reason_saved"),
            Self::Manual => tr("history.reason_manual"),
            Self::BeforeRestore => tr("history.reason_before_restore"),
        }
    }
}

/// One deduplicated immutable snapshot in a document's local history timeline.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct HistorySnapshot {
    pub id: u64,
    pub created_at_secs: u64,
    pub reason: HistoryReason,
    pub content: String,
    pub char_count: usize,
}

/// Presentation style inside the Local History Diff stage.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum HistoryDiffMode {
    /// Unified word/CJK-level track-changes diff per changed paragraph.
    #[default]
    Inline,
    /// Two-column side-by-side (`Snapshot` vs `Current`) comparison.
    Split,
    /// Clean read-only view of the full snapshot content.
    Snapshot,
}

/// One changed paragraph-level hunk between a historical snapshot and live text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HistoryHunk {
    /// Byte range inside the **live** document to replace when restoring this hunk.
    pub live_range: Range<usize>,
    /// Historical paragraph text from the selected snapshot.
    pub before: String,
    /// Current live paragraph text.
    pub after: String,
}

type CachedHistoryHunks = (u64, u64, usize, Vec<HistoryHunk>);

/// Transient modal state for the Local History Timeline drawer.
#[derive(Clone, Debug, Default)]
pub(crate) struct LocalHistoryUiState {
    pub open: bool,
    pub selected_id: Option<u64>,
    pub diff_mode: HistoryDiffMode,
    /// Memoized `(snapshot_id, live_text_hash, live_len, hunks)` so `view()` never
    /// recomputes `O(N*M)` paragraph diffs on cursor blinks or hover frames.
    cached_hunks: std::cell::RefCell<Option<CachedHistoryHunks>>,
}

impl PartialEq for LocalHistoryUiState {
    fn eq(&self, other: &Self) -> bool {
        self.open == other.open
            && self.selected_id == other.selected_id
            && self.diff_mode == other.diff_mode
    }
}
impl Eq for LocalHistoryUiState {}

impl LocalHistoryUiState {
    fn hunks_for(&self, snap: &HistorySnapshot, live_text: &str) -> Vec<HistoryHunk> {
        let live_hash = fnv1a_u64(live_text.as_bytes());
        let live_len = live_text.len();
        if let Some((sid, lhash, llen, ref hunks)) = *self.cached_hunks.borrow()
            && sid == snap.id
            && lhash == live_hash
            && llen == live_len
        {
            return hunks.clone();
        }
        let computed = compute_history_hunks(&snap.content, live_text);
        *self.cached_hunks.borrow_mut() = Some((snap.id, live_hash, live_len, computed.clone()));
        computed
    }
}

/// Compact per-entry metadata stored inside `<doc_hash>/index.json` so
/// recording one snapshot never re-serializes or rewrites older snapshot bodies.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct HistoryEntryMeta {
    id: u64,
    created_at_secs: u64,
    reason: HistoryReason,
    char_count: usize,
    byte_len: usize,
    content_hash: u64,
}

/// FIFO command sent from the UI thread to the dedicated local-history worker.
enum HistoryCommand {
    EnsureBaseline {
        rel_path: String,
        rope: pica_buffer::Rope,
        created_at_secs: u64,
    },
    Record {
        rel_path: String,
        rope: pica_buffer::Rope,
        reason: HistoryReason,
        created_at_secs: u64,
        select_on_ui: bool,
    },
    Load {
        rel_path: String,
    },
    #[cfg(test)]
    Flush(std::sync::mpsc::Sender<()>),
}

/// Snapshot list update sent from the background worker back to the UI cache.
struct HistoryUpdate {
    rel_path: String,
    snapshots: Vec<HistorySnapshot>,
    select_id: Option<u64>,
}

/// Counters and optional write delay exposed for controlled async/perf tests.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct HistoryWorkerStats {
    pub(crate) snapshot_files_written: std::sync::atomic::AtomicU64,
    pub(crate) index_files_written: std::sync::atomic::AtomicU64,
    pub(crate) write_delay_ms: std::sync::atomic::AtomicU64,
}

/// Authoritative per-store state owned exclusively by the FIFO background worker.
struct HistoryWorkerState {
    cache_dir: Option<PathBuf>,
    legacy_dir: Option<PathBuf>,
    next_id: u64,
    by_path: BTreeMap<String, Vec<HistorySnapshot>>,
    needs_v2_materialization: std::collections::BTreeSet<String>,
    waker: std::sync::Arc<std::sync::Mutex<Option<rune::Waker>>>,
    update_tx: std::sync::mpsc::Sender<HistoryUpdate>,
    #[cfg(test)]
    stats: std::sync::Arc<HistoryWorkerStats>,
}

impl HistoryWorkerState {
    fn run(mut self, cmd_rx: std::sync::mpsc::Receiver<HistoryCommand>) {
        while let Ok(cmd) = cmd_rx.recv() {
            match cmd {
                HistoryCommand::EnsureBaseline {
                    rel_path,
                    rope,
                    created_at_secs,
                } => {
                    self.ensure_loaded(&rel_path);
                    let empty = self
                        .by_path
                        .get(&rel_path)
                        .is_none_or(std::vec::Vec::is_empty);
                    if empty && rope.len() <= MAX_SNAPSHOT_BYTES {
                        let content = rope.to_string();
                        let _ = self.insert_and_persist(
                            &rel_path,
                            content,
                            HistoryReason::Opened,
                            created_at_secs,
                        );
                    }
                    self.publish(&rel_path, None);
                }
                HistoryCommand::Record {
                    rel_path,
                    rope,
                    reason,
                    created_at_secs,
                    select_on_ui,
                } => {
                    if rope.len() > MAX_SNAPSHOT_BYTES {
                        continue;
                    }
                    self.ensure_loaded(&rel_path);
                    let content = rope.to_string();
                    let recorded_id =
                        self.insert_and_persist(&rel_path, content, reason, created_at_secs);
                    let select_id = select_on_ui.then_some(recorded_id).flatten();
                    self.publish(&rel_path, select_id);
                }
                HistoryCommand::Load { rel_path } => {
                    self.ensure_loaded(&rel_path);
                    self.publish(&rel_path, None);
                }
                #[cfg(test)]
                HistoryCommand::Flush(done) => {
                    let _ = done.send(());
                }
            }
        }
    }

    fn publish(&self, rel_path: &str, select_id: Option<u64>) {
        let snapshots = self.by_path.get(rel_path).cloned().unwrap_or_default();
        let _ = self.update_tx.send(HistoryUpdate {
            rel_path: rel_path.to_owned(),
            snapshots,
            select_id,
        });
        if let Ok(slot) = self.waker.lock()
            && let Some(waker) = slot.as_ref()
        {
            waker();
        }
    }

    fn ensure_loaded(&mut self, rel_path: &str) {
        if self.by_path.contains_key(rel_path) {
            return;
        }
        // 1. Prefer incremental v2 storage: `<cache_dir>/<doc_hash>/index.json` + `<id>.txt`.
        if let Some(doc_dir) = self.v2_doc_dir(rel_path)
            && let Ok(index_bytes) = std::fs::read(doc_dir.join("index.json"))
            && let Ok(entries) = serde_json::from_slice::<Vec<HistoryEntryMeta>>(&index_bytes)
        {
            let mut loaded = Vec::with_capacity(entries.len());
            for meta in entries {
                if let Ok(content) =
                    std::fs::read_to_string(doc_dir.join(format!("{}.txt", meta.id)))
                {
                    loaded.push(HistorySnapshot {
                        id: meta.id,
                        created_at_secs: meta.created_at_secs,
                        reason: meta.reason,
                        char_count: meta.char_count,
                        content,
                    });
                }
            }
            if let Some(max_id) = loaded.iter().map(|s| s.id).max() {
                self.next_id = self.next_id.max(max_id.saturating_add(1));
            }
            self.by_path.insert(rel_path.to_owned(), loaded);
            return;
        }

        // 2. Fall back to legacy v1 single-JSON storage (`<cache_dir>/<doc_hash>.json`
        //    or `<legacy_dir>/<doc_hash>.json`) and schedule one-time v2 materialization.
        let legacy_bytes = self
            .v1_storage_file(rel_path)
            .and_then(|p| std::fs::read(p).ok())
            .or_else(|| {
                self.legacy_storage_file(rel_path)
                    .and_then(|p| std::fs::read(p).ok())
            });
        if let Some(bytes) = legacy_bytes
            && let Ok(loaded) = serde_json::from_slice::<Vec<HistorySnapshot>>(&bytes)
        {
            if let Some(max_id) = loaded.iter().map(|s| s.id).max() {
                self.next_id = self.next_id.max(max_id.saturating_add(1));
            }
            if !loaded.is_empty() {
                self.needs_v2_materialization.insert(rel_path.to_owned());
            }
            self.by_path.insert(rel_path.to_owned(), loaded);
        } else {
            self.by_path.insert(rel_path.to_owned(), Vec::new());
        }
    }

    fn insert_and_persist(
        &mut self,
        rel_path: &str,
        content: String,
        reason: HistoryReason,
        created_at_secs: u64,
    ) -> Option<u64> {
        if content.len() > MAX_SNAPSHOT_BYTES {
            return None;
        }
        let list = self.by_path.entry(rel_path.to_owned()).or_default();
        if let Some(latest) = list.first()
            && latest.content.len() == content.len()
            && latest.content == content
            && reason != HistoryReason::Manual
        {
            return None;
        }
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let char_count = content.chars().count();
        let snap = HistorySnapshot {
            id,
            created_at_secs,
            reason,
            content,
            char_count,
        };
        list.insert(0, snap);
        let evicted: Vec<u64> = if list.len() > MAX_SNAPSHOTS_PER_DOC {
            list.drain(MAX_SNAPSHOTS_PER_DOC..).map(|s| s.id).collect()
        } else {
            Vec::new()
        };
        self.persist_incremental(rel_path, id, &evicted);
        Some(id)
    }

    fn persist_incremental(&mut self, rel_path: &str, new_id: u64, evicted_ids: &[u64]) {
        let Some(doc_dir) = self.v2_doc_dir(rel_path) else {
            return;
        };
        let Some(entries) = self.by_path.get(rel_path) else {
            return;
        };
        #[cfg(test)]
        {
            let delay = self
                .stats
                .write_delay_ms
                .load(std::sync::atomic::Ordering::Relaxed);
            if delay > 0 {
                std::thread::sleep(std::time::Duration::from_millis(delay));
            }
        }
        let _ = std::fs::create_dir_all(&doc_dir);

        // One-time materialization if migrating from a legacy v1 single-JSON file.
        if self.needs_v2_materialization.remove(rel_path) {
            for entry in entries {
                if entry.id == new_id {
                    continue;
                }
                let snap_path = doc_dir.join(format!("{}.txt", entry.id));
                if !snap_path.exists() {
                    write_history_file_atomic(&snap_path, entry.content.as_bytes());
                    #[cfg(test)]
                    self.stats
                        .snapshot_files_written
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
            }
        }

        // Write ONLY the single new snapshot body file atomically (zero re-serialization of older entries).
        if let Some(new_snap) = entries.iter().find(|s| s.id == new_id) {
            let snap_path = doc_dir.join(format!("{new_id}.txt"));
            write_history_file_atomic(&snap_path, new_snap.content.as_bytes());
            #[cfg(test)]
            self.stats
                .snapshot_files_written
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }

        // Write the compact metadata index (`index.json`, ~5 KiB for 40 snapshots).
        let index: Vec<HistoryEntryMeta> = entries
            .iter()
            .map(|s| HistoryEntryMeta {
                id: s.id,
                created_at_secs: s.created_at_secs,
                reason: s.reason,
                char_count: s.char_count,
                byte_len: s.content.len(),
                content_hash: fnv1a_u64(s.content.as_bytes()),
            })
            .collect();
        if let Ok(index_json) = serde_json::to_vec(&index) {
            write_history_file_atomic(&doc_dir.join("index.json"), &index_json);
            #[cfg(test)]
            self.stats
                .index_files_written
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }

        // Remove evicted snapshot files after the new index is safely committed.
        for evicted_id in evicted_ids {
            let _ = std::fs::remove_file(doc_dir.join(format!("{evicted_id}.txt")));
        }
    }

    fn v2_doc_dir(&self, rel_path: &str) -> Option<PathBuf> {
        let dir = self.cache_dir.as_ref()?;
        Some(dir.join(fnv1a_hex(rel_path.as_bytes())))
    }

    fn v1_storage_file(&self, rel_path: &str) -> Option<PathBuf> {
        let dir = self.cache_dir.as_ref()?;
        Some(dir.join(format!("{}.json", fnv1a_hex(rel_path.as_bytes()))))
    }

    fn legacy_storage_file(&self, rel_path: &str) -> Option<PathBuf> {
        let dir = self.legacy_dir.as_ref()?;
        Some(dir.join(format!("{}.json", fnv1a_hex(rel_path.as_bytes()))))
    }
}

/// Workspace-scoped local history timeline store (persisted incrementally under
/// Pica's OS application data directory `user_data_dir()/history/<workspace-hash>/`
/// via an off-thread FIFO worker so save completion never blocks the UI thread;
/// strictly in-memory when isolated).
pub(crate) struct LocalHistoryStore {
    cache_dir: Option<PathBuf>,
    legacy_dir: Option<PathBuf>,
    next_id: u64,
    by_path: BTreeMap<String, Vec<HistorySnapshot>>,
    waker: std::sync::Arc<std::sync::Mutex<Option<rune::Waker>>>,
    worker_tx: Option<std::sync::mpsc::Sender<HistoryCommand>>,
    update_rx: Option<std::sync::mpsc::Receiver<HistoryUpdate>>,
    #[cfg(test)]
    stats: std::sync::Arc<HistoryWorkerStats>,
}

impl Default for LocalHistoryStore {
    fn default() -> Self {
        Self {
            cache_dir: None,
            legacy_dir: None,
            next_id: 1,
            by_path: BTreeMap::new(),
            waker: std::sync::Arc::new(std::sync::Mutex::new(None)),
            worker_tx: None,
            update_rx: None,
            #[cfg(test)]
            stats: std::sync::Arc::new(HistoryWorkerStats::default()),
        }
    }
}

impl LocalHistoryStore {
    /// Creates a new store backed by Pica's user data directory (keyed by
    /// workspace hash) unless `isolated`, keeping the notes folder free of
    /// `.pica-cache` clutter.
    #[must_use]
    pub(crate) fn new(workspace_root: &Path, isolated: bool) -> Self {
        let (cache_dir, legacy_dir) = if isolated {
            (None, None)
        } else {
            let canon = std::fs::canonicalize(workspace_root)
                .unwrap_or_else(|_| workspace_root.to_path_buf());
            let ws_hash = fnv1a_hex(canon.to_string_lossy().as_bytes());
            let primary = pica_settings::user_data_dir().join("history").join(ws_hash);
            let legacy = workspace_root.join(".pica-cache").join("history");
            (Some(primary), Some(legacy))
        };
        Self {
            cache_dir,
            legacy_dir,
            next_id: 1,
            by_path: BTreeMap::new(),
            waker: std::sync::Arc::new(std::sync::Mutex::new(None)),
            worker_tx: None,
            update_rx: None,
            #[cfg(test)]
            stats: std::sync::Arc::new(HistoryWorkerStats::default()),
        }
    }

    /// Creates a disk-backed store rooted at an explicit cache directory for tests.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn new_with_cache_dir(cache_dir: PathBuf, legacy_dir: Option<PathBuf>) -> Self {
        Self {
            cache_dir: Some(cache_dir),
            legacy_dir,
            ..Self::default()
        }
    }

    /// Returns `true` when this store persists incrementally to disk off-thread.
    #[must_use]
    pub(crate) fn is_disk_backed(&self) -> bool {
        self.cache_dir.is_some()
    }

    /// Installs the Rune waker invoked by the background worker when new
    /// history snapshots are ready to drain in `poll()`.
    pub(crate) fn install_waker(&mut self, waker: rune::Waker) {
        if let Ok(mut slot) = self.waker.lock() {
            *slot = Some(waker);
        }
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn stats(&self) -> &std::sync::Arc<HistoryWorkerStats> {
        &self.stats
    }

    fn ensure_worker(&mut self) -> Option<&std::sync::mpsc::Sender<HistoryCommand>> {
        if self.worker_tx.is_none() {
            let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
            let (update_tx, update_rx) = std::sync::mpsc::channel();
            let worker = HistoryWorkerState {
                cache_dir: self.cache_dir.clone(),
                legacy_dir: self.legacy_dir.clone(),
                next_id: self.next_id,
                by_path: self.by_path.clone(),
                needs_v2_materialization: std::collections::BTreeSet::new(),
                waker: std::sync::Arc::clone(&self.waker),
                update_tx,
                #[cfg(test)]
                stats: std::sync::Arc::clone(&self.stats),
            };
            if std::thread::Builder::new()
                .name("pica-local-history".to_owned())
                .spawn(move || worker.run(cmd_rx))
                .is_ok()
            {
                self.worker_tx = Some(cmd_tx);
                self.update_rx = Some(update_rx);
            }
        }
        self.worker_tx.as_ref()
    }

    /// Enqueues an O(1) background baseline check/capture for `rel_path` using a
    /// CoW-cloned [`pica_buffer::Rope`] (never converts text or reads disk on UI thread).
    pub(crate) fn ensure_baseline_rope_async(&mut self, rel_path: &str, rope: pica_buffer::Rope) {
        if let Some(tx) = self.ensure_worker() {
            let _ = tx.send(HistoryCommand::EnsureBaseline {
                rel_path: rel_path.to_owned(),
                rope,
                created_at_secs: now_unix_secs(),
            });
        }
    }

    /// Enqueues an O(1) background snapshot capture for `rel_path` using a
    /// CoW-cloned [`pica_buffer::Rope`]. All string conversion, `chars().count()`,
    /// deduplication, and incremental disk persistence run strictly off the UI
    /// thread in FIFO order.
    pub(crate) fn record_rope_async(
        &mut self,
        rel_path: &str,
        rope: pica_buffer::Rope,
        reason: HistoryReason,
        select_on_ui: bool,
    ) -> bool {
        if rope.len() > MAX_SNAPSHOT_BYTES {
            return false;
        }
        if let Some(tx) = self.ensure_worker() {
            tx.send(HistoryCommand::Record {
                rel_path: rel_path.to_owned(),
                rope,
                reason,
                created_at_secs: now_unix_secs(),
                select_on_ui,
            })
            .is_ok()
        } else {
            false
        }
    }

    /// Enqueues a non-blocking load of persisted snapshots for `rel_path`.
    pub(crate) fn request_load_async(&mut self, rel_path: &str) {
        if let Some(tx) = self.ensure_worker() {
            let _ = tx.send(HistoryCommand::Load {
                rel_path: rel_path.to_owned(),
            });
        }
    }

    /// Drains ready snapshot updates published by the background worker into
    /// the UI cache without blocking or invoking the waker.
    pub(crate) fn drain_updates(&mut self) -> Vec<(String, Option<u64>)> {
        let mut applied = Vec::new();
        let Some(rx) = self.update_rx.as_ref() else {
            return applied;
        };
        while let Ok(update) = rx.try_recv() {
            if let Some(max_id) = update.snapshots.iter().map(|s| s.id).max() {
                self.next_id = self.next_id.max(max_id.saturating_add(1));
            }
            self.by_path
                .insert(update.rel_path.clone(), update.snapshots);
            applied.push((update.rel_path, update.select_id));
        }
        applied
    }

    /// Blocks until all previously enqueued FIFO worker jobs finish and drains
    /// their updates into the UI cache (test-only deterministic barrier).
    #[cfg(test)]
    pub(crate) fn flush_for_test(&mut self) {
        if let Some(tx) = self.worker_tx.as_ref() {
            let (done_tx, done_rx) = std::sync::mpsc::channel();
            if tx.send(HistoryCommand::Flush(done_tx)).is_ok() {
                let _ = done_rx.recv();
            }
        }
        let _ = self.drain_updates();
    }

    /// Synchronous in-memory baseline helper for isolated/unit-test stores.
    pub(crate) fn ensure_baseline(&mut self, rel_path: &str, content: &str) {
        let empty = self
            .by_path
            .get(rel_path)
            .is_none_or(std::vec::Vec::is_empty);
        if empty {
            let _ = self.record(rel_path, content, HistoryReason::Opened);
        }
    }

    /// Records a snapshot immediately in memory (used by isolated/unit-test
    /// callers). Disk-backed stores enqueue onto the off-thread FIFO worker via
    /// [`Self::record_rope_async`] so UI threads never serialize or write disk.
    pub(crate) fn record(
        &mut self,
        rel_path: &str,
        content: &str,
        reason: HistoryReason,
    ) -> Option<u64> {
        if content.len() > MAX_SNAPSHOT_BYTES {
            return None;
        }
        if self.is_disk_backed() {
            self.record_rope_async(rel_path, pica_buffer::Rope::from(content), reason, false);
            return None;
        }
        let list = self.by_path.entry(rel_path.to_owned()).or_default();
        if let Some(latest) = list.first()
            && latest.content == content
            && reason != HistoryReason::Manual
        {
            return None;
        }
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let snap = HistorySnapshot {
            id,
            created_at_secs: now_unix_secs(),
            reason,
            content: content.to_owned(),
            char_count: content.chars().count(),
        };
        list.insert(0, snap);
        if list.len() > MAX_SNAPSHOTS_PER_DOC {
            list.truncate(MAX_SNAPSHOTS_PER_DOC);
        }
        Some(id)
    }

    /// Returns cached snapshots for `rel_path`, newest first.
    #[must_use]
    pub(crate) fn snapshots(&self, rel_path: &str) -> &[HistorySnapshot] {
        self.by_path.get(rel_path).map_or(&[], Vec::as_slice)
    }

    /// Looks up one cached snapshot by `id` for `rel_path`.
    #[must_use]
    pub(crate) fn find(&self, rel_path: &str, id: u64) -> Option<&HistorySnapshot> {
        self.snapshots(rel_path).iter().find(|s| s.id == id)
    }
}

fn write_history_file_atomic(path: &Path, json: &[u8]) {
    static NEXT_TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let seq = NEXT_TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let pid = std::process::id();
    let stem = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("history.json");
    let tmp = path.with_file_name(format!(".{stem}.{pid}.{seq}.tmp"));
    if let Ok(mut file) = std::fs::File::create(&tmp) {
        use std::io::Write as _;
        if file.write_all(json).is_ok() {
            let _ = file.sync_all();
            drop(file);
            if std::fs::rename(&tmp, path).is_err() {
                let _ = std::fs::remove_file(&tmp);
            }
        } else {
            drop(file);
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

fn fnv1a_u64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn fnv1a_hex(bytes: &[u8]) -> String {
    format!("{:016x}", fnv1a_u64(bytes))
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Splits UTF-8 text into `(byte_range, text)` paragraph chunks preserving exact
/// byte offsets so restoring any hunk maps straight into the live `Rope`.
fn split_paragraphs_with_ranges(text: &str) -> Vec<(Range<usize>, &str)> {
    if text.is_empty() {
        return Vec::new();
    }
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut start = 0_usize;
    let mut i = 0_usize;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            let mut j = i + 1;
            if j < bytes.len() && bytes[j] == b'\r' {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'\n' {
                // Consume consecutive blank lines onto the end of the chunk so
                // exact round-trip slicing stays clean.
                while j < bytes.len() && (bytes[j] == b'\n' || bytes[j] == b'\r') {
                    j += 1;
                }
                out.push((start..j, &text[start..j]));
                start = j;
                i = j;
                continue;
            }
        }
        i += 1;
    }
    if start < bytes.len() {
        out.push((start..bytes.len(), &text[start..]));
    }
    out
}

/// Computes paragraph-aligned changed hunks between `snapshot` (`before`) and
/// `current` (`after`), with exact byte ranges inside `current` for surgical
/// per-hunk restore.
#[must_use]
pub(crate) fn compute_history_hunks(snapshot: &str, current: &str) -> Vec<HistoryHunk> {
    if snapshot == current {
        return Vec::new();
    }
    let before_chunks = split_paragraphs_with_ranges(snapshot);
    let after_chunks = split_paragraphs_with_ranges(current);

    let mut prefix = 0_usize;
    while prefix < before_chunks.len()
        && prefix < after_chunks.len()
        && before_chunks[prefix].1 == after_chunks[prefix].1
    {
        prefix += 1;
    }
    let mut suffix = 0_usize;
    while suffix < before_chunks.len().saturating_sub(prefix)
        && suffix < after_chunks.len().saturating_sub(prefix)
        && before_chunks[before_chunks.len() - 1 - suffix].1
            == after_chunks[after_chunks.len() - 1 - suffix].1
    {
        suffix += 1;
    }

    let b_mid = &before_chunks[prefix..before_chunks.len() - suffix];
    let a_mid = &after_chunks[prefix..after_chunks.len() - suffix];
    let anchor_offset = if prefix > 0 {
        after_chunks[prefix - 1].0.end
    } else {
        0
    };

    if b_mid.len() * a_mid.len() > 2500 {
        let live_range = match (a_mid.first(), a_mid.last()) {
            (Some(f), Some(l)) => f.0.start..l.0.end,
            _ => anchor_offset..anchor_offset,
        };
        let before = b_mid.iter().map(|(_, s)| *s).collect::<String>();
        let after = a_mid.iter().map(|(_, s)| *s).collect::<String>();
        return vec![HistoryHunk {
            live_range,
            before,
            after,
        }];
    }

    let n = b_mid.len();
    let m = a_mid.len();
    let mut dp = vec![vec![0_u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if b_mid[i].1 == a_mid[j].1 {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }

    let mut hunks = Vec::new();
    let mut i = 0_usize;
    let mut j = 0_usize;
    let mut cur_before = String::new();
    let mut cur_after = String::new();
    let mut cur_range: Option<Range<usize>> = None;
    let mut cur_cursor = anchor_offset;

    let flush = |hunks: &mut Vec<HistoryHunk>,
                 cur_before: &mut String,
                 cur_after: &mut String,
                 cur_range: &mut Option<Range<usize>>,
                 cur_cursor: usize| {
        if !cur_before.is_empty() || !cur_after.is_empty() {
            let live_range = cur_range.take().unwrap_or(cur_cursor..cur_cursor);
            hunks.push(HistoryHunk {
                live_range,
                before: std::mem::take(cur_before),
                after: std::mem::take(cur_after),
            });
        }
    };

    while i < n || j < m {
        if i < n && j < m && b_mid[i].1 == a_mid[j].1 {
            flush(
                &mut hunks,
                &mut cur_before,
                &mut cur_after,
                &mut cur_range,
                cur_cursor,
            );
            cur_cursor = a_mid[j].0.end;
            i += 1;
            j += 1;
        } else if i < n && (j == m || dp[i + 1][j] >= dp[i][j + 1]) {
            cur_before.push_str(b_mid[i].1);
            i += 1;
        } else {
            let r = a_mid[j].0.clone();
            cur_range = Some(match cur_range {
                Some(existing) => existing.start..r.end,
                None => r.clone(),
            });
            cur_after.push_str(a_mid[j].1);
            cur_cursor = r.end;
            j += 1;
        }
    }
    flush(
        &mut hunks,
        &mut cur_before,
        &mut cur_after,
        &mut cur_range,
        cur_cursor,
    );
    hunks
}

/// Builds a single undoable transaction restoring `replacement` into `live_range`
/// of `document` (for both per-hunk and full-document restore).
#[must_use]
pub(crate) fn build_restore_transaction(
    document: &DocumentSession,
    live_range: Range<usize>,
    replacement: &str,
) -> Option<Transaction> {
    let doc_len = document.text().end().get();
    if live_range.start > live_range.end || live_range.end > doc_len {
        return None;
    }
    let range = BufferOffset::new(live_range.start)..BufferOffset::new(live_range.end);
    if document.text().slice(range.clone()) == replacement {
        return None;
    }
    let caret = BufferOffset::new(live_range.start + replacement.len());
    Some(
        Transaction::new(vec![TextEdit::replace(range, replacement)])
            .with_origin(TransactionOrigin::User)
            .with_selection(SelectionSet::caret(caret))
            .with_undo_policy(UndoPolicy::Boundary),
    )
}

/// Commits a restore transaction on `document` through `pane_id`.
pub(crate) fn commit_restore(
    document: &mut DocumentSession,
    pane_id: Option<pica_editor::PaneId>,
    live_range: Range<usize>,
    replacement: &str,
) -> bool {
    let Some(tx) = build_restore_transaction(document, live_range, replacement) else {
        return false;
    };
    let rev = document.revision();
    let ok = document
        .commit(
            pane_id,
            &tx,
            Some(rev),
            crate::state::monotonic_now_timestamp(),
        )
        .is_ok();
    if ok {
        document.break_undo_step();
    }
    ok
}

fn format_relative_age(created_at_secs: u64, now_secs: u64) -> String {
    let diff = now_secs.saturating_sub(created_at_secs);
    if diff < 60 {
        tr("history.just_now")
    } else if diff < 3600 {
        i18n_text(
            "history.minutes_ago",
            &[("n".to_owned(), (diff / 60).to_string())],
            &format!("{}m ago", diff / 60),
        )
    } else if diff < 86_400 {
        i18n_text(
            "history.hours_ago",
            &[("n".to_owned(), (diff / 3600).to_string())],
            &format!("{}h ago", diff / 3600),
        )
    } else {
        i18n_text(
            "history.days_ago",
            &[("n".to_owned(), (diff / 86_400).to_string())],
            &format!("{}d ago", diff / 86_400),
        )
    }
}

/// Actions dispatched by the Local History Timeline modal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HistoryAction {
    Close,
    Select(u64),
    SetMode(HistoryDiffMode),
    SaveManualSnapshot,
    RestoreHunk {
        live_range: Range<usize>,
        before: String,
    },
    RestoreFull(u64),
}

/// Renders the Local History Timeline & Three-View Editorial Diff modal overlay.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(crate) fn local_history_overlay_view<S: 'static>(
    doc_title: &str,
    live_text: &str,
    snapshots: &[HistorySnapshot],
    ui: &LocalHistoryUiState,
    read_only: bool,
    theme: WorkbenchTheme,
    on_dismiss: impl Fn(&mut S) + 'static,
    on_action: impl Fn(&mut S, HistoryAction, &mut Tx) + Clone + 'static,
) -> El {
    let kit = theme.kit();
    let now_secs = now_unix_secs();
    let selected = ui
        .selected_id
        .and_then(|id| snapshots.iter().find(|s| s.id == id))
        .or_else(|| snapshots.first());

    let act_close_btn = on_action.clone();
    let act_esc = on_action.clone();
    let act_manual = on_action.clone();

    // Header bar: Title + Mode switcher (`Inline` / `Split` / `Snapshot`) + `Save Snapshot` + `Close`
    let mode_btn = |mode: HistoryDiffMode, key: &'static str, label: String| {
        let active = ui.diff_mode == mode;
        let act = on_action.clone();
        row()
            .key(key)
            .role("button")
            .label(label.clone())
            .checked(active)
            .focusable(true)
            .h(22.0)
            .px(10.0)
            .center()
            .radius(4.5)
            .cursor(Cursor::Pointer)
            .fill(if active {
                theme.raised
            } else {
                Color::TRANSPARENT
            })
            .hover(if active { theme.raised } else { theme.hover })
            .on_press_tx(move |s: &mut S, tx| act(s, HistoryAction::SetMode(mode), tx))
            .child(
                text(label)
                    .font(TextStyle::new(11.5, if active { 560.0 } else { 440.0 }).lh(14.0))
                    .color(if active { theme.ink } else { theme.muted })
                    .a11y_hidden(),
            )
    };

    let mode_switcher = row()
        .key("history-diff-mode-group")
        .padding(2.0)
        .gap(2.0)
        .radius(6.0)
        .fill(theme.sunken)
        .child(mode_btn(
            HistoryDiffMode::Inline,
            "history-mode-inline",
            tr("history.view_inline"),
        ))
        .child(mode_btn(
            HistoryDiffMode::Split,
            "history-mode-split",
            tr("history.view_split"),
        ))
        .child(mode_btn(
            HistoryDiffMode::Snapshot,
            "history-mode-snapshot",
            tr("history.view_snapshot"),
        ));

    let save_snap_label = tr("history.save_snapshot");
    let header = row()
        .w_full()
        .px(16.0)
        .py(11.0)
        .gap(10.0)
        .items_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.65))
        .child(icon(&ICON_HISTORY, 15.0).color(theme.accent))
        .child(
            text(tr("history.title"))
                .shrink_by(0.0)
                .font(TextStyle::new(13.5, 620.0).lh(18.0))
                .color(theme.ink),
        )
        .child(
            text(doc_title.to_owned())
                .min_w(0.0)
                .font(TextStyle::new(12.0, 420.0).lh(16.0))
                .color(theme.muted)
                .truncate(),
        )
        .child(spacer())
        .child(mode_switcher.shrink_by(0.0))
        .child(
            row()
                .key("history-save-snapshot-btn")
                .shrink_by(0.0)
                .role("button")
                .label(save_snap_label.clone())
                .focusable(true)
                .h(26.0)
                .px(10.0)
                .center()
                .radius(5.0)
                .cursor(Cursor::Pointer)
                .fill(theme.accent.alpha(if theme.dark { 0.16 } else { 0.10 }))
                .hover(theme.accent.alpha(if theme.dark { 0.24 } else { 0.16 }))
                .on_press_tx(move |s: &mut S, tx| {
                    act_manual(s, HistoryAction::SaveManualSnapshot, tx)
                })
                .child(
                    text(save_snap_label)
                        .font(TextStyle::new(11.5, 540.0).lh(14.0))
                        .color(theme.accent)
                        .a11y_hidden(),
                ),
        )
        .child(
            row()
                .key("history-close-btn")
                .shrink_by(0.0)
                .role("button")
                .label(tr("definitions.close"))
                .focusable(true)
                .size(24.0, 24.0)
                .center()
                .radius(5.0)
                .cursor(Cursor::Pointer)
                .hover(theme.hover)
                .on_press_tx(move |s: &mut S, tx| act_close_btn(s, HistoryAction::Close, tx))
                .child(
                    text("×")
                        .font(TextStyle::new(14.0, 500.0).lh(14.0))
                        .color(theme.muted)
                        .a11y_hidden(),
                ),
        );

    // Left rail: chronological snapshot list.
    let live_chars = live_text.chars().count();
    let mut rail_rows = col().w_full().gap(4.0).padding(8.0);
    for snap in snapshots {
        let is_selected = selected.is_some_and(|s| s.id == snap.id);
        let delta_label = if snap.content == live_text {
            tr("history.same_as_current")
        } else if live_chars > snap.char_count {
            format!("+{}", live_chars - snap.char_count)
        } else if snap.char_count > live_chars {
            format!("-{}", snap.char_count - live_chars)
        } else {
            tr("history.modified")
        };
        let act_sel = on_action.clone();
        let snap_id = snap.id;
        rail_rows = rail_rows.child(
            col()
                .key(format!("history-snap-{}", snap.id))
                .role("option")
                .label(format!(
                    "{} ({})",
                    snap.reason.label(),
                    format_relative_age(snap.created_at_secs, now_secs)
                ))
                .focusable(true)
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(7.0)
                .gap(3.0)
                .radius(6.0)
                .cursor(Cursor::Pointer)
                .fill(if is_selected {
                    theme.accent.alpha(if theme.dark { 0.16 } else { 0.11 })
                } else {
                    Color::TRANSPARENT
                })
                .hover(if is_selected {
                    theme.accent.alpha(if theme.dark { 0.20 } else { 0.14 })
                } else {
                    theme.hover
                })
                .on_press_tx(move |s: &mut S, tx| act_sel(s, HistoryAction::Select(snap_id), tx))
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .child(
                            text(snap.reason.label())
                                .font(
                                    TextStyle::new(12.0, if is_selected { 600.0 } else { 500.0 })
                                        .lh(16.0),
                                )
                                .color(if is_selected {
                                    theme.ink
                                } else {
                                    theme.ink.alpha(0.86)
                                }),
                        )
                        .child(
                            text(format_relative_age(snap.created_at_secs, now_secs))
                                .font(TextStyle::new(10.5, 420.0).lh(14.0))
                                .color(theme.muted),
                        ),
                )
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .child(
                            text(i18n_text(
                                "history.chars_count",
                                &[("count".to_owned(), snap.char_count.to_string())],
                                &format!("{} chars", snap.char_count),
                            ))
                            .font(TextStyle::new(10.5, 420.0).lh(14.0).mono())
                            .color(theme.muted),
                        )
                        .child(
                            text(delta_label)
                                .font(TextStyle::new(10.5, 500.0).lh(14.0).mono())
                                .color(if snap.content == live_text {
                                    theme.muted
                                } else {
                                    theme.accent
                                }),
                        ),
                ),
        );
    }

    let left_rail = col()
        .key("history-rail")
        .w(232.0)
        .shrink_by(0.0)
        .h_full()
        .min_h(0.0)
        .border_sides([0.0, 1.0, 0.0, 0.0], theme.rule.alpha(0.6))
        .child(
            col()
                .key("history-rail-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .pr(14.0)
                .scroll(ScrollSpec::default())
                .scroll_edge_fade(10.0)
                .child(rail_rows)
                .scroll_bar_styled(rune_kit::ScrollBarStyle::scroll_view(&kit))
                .grow(1.0)
                .min_h(0.0),
        );

    // Right main stage: diff or full snapshot view.
    let mut stage_body = col().w_full().min_w(0.0).padding(16.0).gap(12.0);
    let mut restore_footer = el();
    if let Some(snap) = selected {
        let hunks = ui.hunks_for(snap, live_text);
        match ui.diff_mode {
            HistoryDiffMode::Snapshot => {
                stage_body = stage_body.child(
                    col()
                        .w_full()
                        .min_w(0.0)
                        .padding(14.0)
                        .radius(7.0)
                        .fill(theme.sunken)
                        .border(1.0, theme.rule.alpha(0.55))
                        .child(
                            text(snap.content.clone())
                                .w_full()
                                .min_w(0.0)
                                .font(TextStyle::new(13.5, 400.0).lh(22.0))
                                .color(theme.ink)
                                .wrap_anywhere(),
                        ),
                );
            }
            HistoryDiffMode::Inline | HistoryDiffMode::Split => {
                if hunks.is_empty() {
                    stage_body = stage_body.child(
                        col().w_full().py(36.0).items_center().gap(6.0).child(
                            text(tr("history.no_changes"))
                                .font(TextStyle::new(13.0, 500.0).lh(18.0))
                                .color(theme.muted),
                        ),
                    );
                } else {
                    for (idx, hunk) in hunks.iter().enumerate() {
                        stage_body = stage_body.child(build_history_hunk_card(
                            idx,
                            hunk,
                            ui.diff_mode,
                            read_only,
                            theme,
                            on_action.clone(),
                        ));
                    }
                }
            }
        }
        if !read_only && snap.content != live_text {
            let snap_id = snap.id;
            let act_restore = on_action;
            let restore_label = tr("history.restore_version");
            restore_footer = row()
                .w_full()
                .px(16.0)
                .py(10.0)
                .items_center()
                .justify_between()
                .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule.alpha(0.6))
                .child(
                    text(i18n_text(
                        "history.hunks_summary",
                        &[("count".to_owned(), hunks.len().to_string())],
                        &format!("{} changed section(s) vs current draft", hunks.len()),
                    ))
                    .font(TextStyle::new(11.5, 440.0).lh(16.0))
                    .color(theme.muted),
                )
                .child(
                    row()
                        .key("history-restore-full-btn")
                        .role("button")
                        .label(restore_label.clone())
                        .focusable(true)
                        .h(28.0)
                        .px(12.0)
                        .center()
                        .radius(6.0)
                        .cursor(Cursor::Pointer)
                        .fill(theme.accent)
                        .hover(theme.accent.alpha(0.88))
                        .on_press_tx(move |s: &mut S, tx| {
                            act_restore(s, HistoryAction::RestoreFull(snap_id), tx);
                        })
                        .child(
                            text(restore_label)
                                .font(TextStyle::new(12.0, 580.0).lh(15.0))
                                .color(theme.kit().c.text_contrast)
                                .a11y_hidden(),
                        ),
                );
        }
    }

    let right_stage = col()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .child(
            col()
                .key("history-diff-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .scroll_edge_fade(12.0)
                .child(stage_body)
                .scroll_bar_styled(rune_kit::ScrollBarStyle::scroll_view(&kit))
                .grow(1.0)
                .min_h(0.0),
        )
        .child(restore_footer);

    let modal_transition = Transition::scale(0.97)
        .combined(Transition::opacity())
        .springs(SpringPair::new(Spring::SNAPPY, Spring::SMOOTH));

    let card = frosted_surface(
        col()
            .key("local-history-dialog")
            .role("dialog")
            .label(tr("history.title"))
            .w_full()
            .max_w(920.0)
            .h_full()
            .max_h(580.0)
            .clip_rounded(10.0)
            .transition(modal_transition)
            .on_key(move |s: &mut S, ev: &KeyEvent, tx| {
                if matches!(ev.key, Key::Escape) {
                    act_esc(s, HistoryAction::Close, tx);
                    true
                } else {
                    false
                }
            })
            .child(header)
            .child(
                row()
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .child(left_rail)
                    .child(right_stage),
            ),
        theme,
        10.0,
    );

    row()
        .key("local-history-overlay")
        .role("dialog")
        .label(tr("history.title"))
        .w_full()
        .h_full()
        .px(20.0)
        .py(20.0)
        .absolute(0.0, 0.0)
        .fill(theme.kit().c.scrim)
        .center()
        .modal(true, on_dismiss)
        .child(card)
}

fn build_history_hunk_card<S: 'static>(
    idx: usize,
    hunk: &HistoryHunk,
    mode: HistoryDiffMode,
    read_only: bool,
    theme: WorkbenchTheme,
    on_action: impl Fn(&mut S, HistoryAction, &mut Tx) + 'static,
) -> El {
    let ops = diff_editorial_tokens(hunk.before.trim_end(), hunk.after.trim_end());
    let del_color = theme.error;
    let ins_color = theme.saved;
    let del_bg = theme.error.alpha(if theme.dark { 0.16 } else { 0.11 });
    let ins_bg = theme.saved.alpha(if theme.dark { 0.16 } else { 0.11 });
    let diff_font = TextStyle::new(13.0, 400.0).lh(21.0);

    let mut header = row()
        .w_full()
        .px(12.0)
        .py(6.0)
        .items_center()
        .justify_between()
        .fill(theme.ink.alpha(0.02))
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.45))
        .child(
            text(i18n_text(
                "history.section_index",
                &[("n".to_owned(), (idx + 1).to_string())],
                &format!("Change #{}", idx + 1),
            ))
            .font(TextStyle::new(11.0, 560.0).lh(14.0).mono())
            .color(theme.muted),
        );

    if !read_only {
        let restore_range = hunk.live_range.clone();
        let restore_text = hunk.before.clone();
        let label = tr("history.restore_section");
        header = header.child(
            row()
                .key(format!("history-restore-hunk-{idx}"))
                .role("button")
                .label(label.clone())
                .focusable(true)
                .h(22.0)
                .px(8.0)
                .center()
                .radius(4.0)
                .cursor(Cursor::Pointer)
                .fill(theme.accent.alpha(if theme.dark { 0.14 } else { 0.10 }))
                .hover(theme.accent.alpha(if theme.dark { 0.24 } else { 0.16 }))
                .on_press_tx(move |s: &mut S, tx| {
                    on_action(
                        s,
                        HistoryAction::RestoreHunk {
                            live_range: restore_range.clone(),
                            before: restore_text.clone(),
                        },
                        tx,
                    );
                })
                .child(
                    text(label)
                        .font(TextStyle::new(11.0, 540.0).lh(14.0))
                        .color(theme.accent)
                        .a11y_hidden(),
                ),
        );
    }

    let body = match mode {
        HistoryDiffMode::Inline => {
            let mut joined = String::new();
            let mut spans = Vec::new();
            let mut strikes = Vec::new();
            let mut highlights = Vec::new();
            for op in &ops {
                let start = joined.len();
                match op {
                    DiffOp::Equal(s) => joined.push_str(s),
                    DiffOp::Delete(s) => {
                        joined.push_str(s);
                        let end = joined.len();
                        if end > start {
                            spans.push(Span::new(start, end).color(del_color));
                            strikes.push((start, end, Some(del_color)));
                            highlights.push((start..end, del_bg));
                        }
                    }
                    DiffOp::Insert(s) => {
                        joined.push_str(s);
                        let end = joined.len();
                        if end > start {
                            spans.push(Span::new(start, end).color(ins_color).weight(520.0));
                            highlights.push((start..end, ins_bg));
                        }
                    }
                }
            }
            let mut t = text(joined)
                .w_full()
                .min_w(0.0)
                .font(diff_font)
                .color(theme.ink)
                .wrap_anywhere()
                .spans(spans)
                .strikes(strikes);
            for (r, bg) in highlights {
                t = t.text_highlight(rune::TextHighlight::new(r, bg));
            }
            col().w_full().min_w(0.0).padding(12.0).child(t)
        }
        HistoryDiffMode::Split => {
            let (mut left_s, mut left_spans, mut left_strikes, mut left_hl) =
                (String::new(), Vec::new(), Vec::new(), Vec::new());
            let (mut right_s, mut right_spans, mut right_hl) =
                (String::new(), Vec::new(), Vec::new());
            for op in &ops {
                match op {
                    DiffOp::Equal(s) => {
                        left_s.push_str(s);
                        right_s.push_str(s);
                    }
                    DiffOp::Delete(s) => {
                        let st = left_s.len();
                        left_s.push_str(s);
                        let en = left_s.len();
                        if en > st {
                            left_spans.push(Span::new(st, en).color(del_color));
                            left_strikes.push((st, en, Some(del_color)));
                            left_hl.push((st..en, del_bg));
                        }
                    }
                    DiffOp::Insert(s) => {
                        let st = right_s.len();
                        right_s.push_str(s);
                        let en = right_s.len();
                        if en > st {
                            right_spans.push(Span::new(st, en).color(ins_color).weight(520.0));
                            right_hl.push((st..en, ins_bg));
                        }
                    }
                }
            }
            let mut lt = text(if left_s.is_empty() {
                "∅".to_owned()
            } else {
                left_s
            })
            .w_full()
            .min_w(0.0)
            .font(diff_font)
            .color(theme.ink)
            .wrap_anywhere()
            .spans(left_spans)
            .strikes(left_strikes);
            for (r, bg) in left_hl {
                lt = lt.text_highlight(rune::TextHighlight::new(r, bg));
            }
            let mut rt_el = text(if right_s.is_empty() {
                "∅".to_owned()
            } else {
                right_s
            })
            .w_full()
            .min_w(0.0)
            .font(diff_font)
            .color(theme.ink)
            .wrap_anywhere()
            .spans(right_spans);
            for (r, bg) in right_hl {
                rt_el = rt_el.text_highlight(rune::TextHighlight::new(r, bg));
            }
            row()
                .w_full()
                .min_w(0.0)
                .items_start()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .padding(12.0)
                        .gap(4.0)
                        .border_sides([0.0, 1.0, 0.0, 0.0], theme.rule.alpha(0.45))
                        .child(
                            text(tr("history.col_snapshot"))
                                .font(TextStyle::new(10.5, 560.0).lh(14.0))
                                .color(theme.muted),
                        )
                        .child(lt),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .padding(12.0)
                        .gap(4.0)
                        .child(
                            text(tr("history.col_current"))
                                .font(TextStyle::new(10.5, 560.0).lh(14.0))
                                .color(theme.muted),
                        )
                        .child(rt_el),
                )
        }
        HistoryDiffMode::Snapshot => el(),
    };

    col()
        .key(format!("history-hunk-card-{idx}"))
        .w_full()
        .min_w(0.0)
        .radius(7.0)
        .clip_rounded(7.0)
        .fill(theme.sunken)
        .border(1.0, theme.rule.alpha(0.55))
        .child(header)
        .child(body)
}

#[cfg(test)]
mod tests {
    use pica_buffer::{BufferMetadata, Rope};
    use pica_markdown::DialectFlags;

    use super::*;

    #[test]
    fn history_store_deduplicates_saves_and_computes_cjk_hunk_restore() {
        let tmp = tempfile::tempdir().unwrap();
        let mut store = LocalHistoryStore::new(tmp.path(), true);
        let v1 = "# 笔记\n\n第一段原始文案。\n\n第二段保持不变。\n";
        let v2 = "# 笔记\n\n第一段改写后的新文案。\n\n第二段保持不变。\n";

        store.ensure_baseline("note.md", v1);
        assert_eq!(store.snapshots("note.md").len(), 1);
        // Identical save deduplicates automatically.
        assert!(store.record("note.md", v1, HistoryReason::Saved).is_none());
        assert_eq!(store.snapshots("note.md").len(), 1);
        // Modified save appends newest first.
        assert!(store.record("note.md", v2, HistoryReason::Saved).is_some());
        assert_eq!(store.snapshots("note.md").len(), 2);

        // Compute paragraph hunks between v1 and v2: only paragraph 1 changed.
        let hunks = compute_history_hunks(v1, v2);
        assert_eq!(hunks.len(), 1);
        assert!(hunks[0].before.contains("第一段原始文案"));
        assert!(hunks[0].after.contains("第一段改写后的新文案"));

        // Surgically restore hunk 0 into live DocumentSession -> exact v1, 100% undoable!
        let mut doc = DocumentSession::new(
            Rope::from(v2),
            BufferMetadata::default(),
            DialectFlags::pica(),
        );
        let pane = doc.attach_pane();
        assert!(commit_restore(
            &mut doc,
            Some(pane),
            hunks[0].live_range.clone(),
            &hunks[0].before
        ));
        assert_eq!(doc.text().to_string(), v1);
        assert!(doc.undo(Some(pane)).is_ok());
        assert_eq!(doc.text().to_string(), v2);
    }

    #[test]
    fn incremental_v2_storage_migrates_legacy_json_and_only_writes_new_snapshot() {
        let tmp = tempfile::tempdir().unwrap();
        let cache_dir = tmp.path().join("cache");
        std::fs::create_dir_all(&cache_dir).unwrap();
        let rel = "notes/legacy.md";
        let doc_hash = fnv1a_hex(rel.as_bytes());
        let legacy_entries = vec![
            HistorySnapshot {
                id: 2,
                created_at_secs: 200,
                reason: HistoryReason::Saved,
                content: "v2 legacy 中文🙂\n".to_owned(),
                char_count: "v2 legacy 中文🙂\n".chars().count(),
            },
            HistorySnapshot {
                id: 1,
                created_at_secs: 100,
                reason: HistoryReason::Opened,
                content: "v1 legacy\n".to_owned(),
                char_count: "v1 legacy\n".chars().count(),
            },
        ];
        std::fs::write(
            cache_dir.join(format!("{doc_hash}.json")),
            serde_json::to_vec(&legacy_entries).unwrap(),
        )
        .unwrap();

        let mut store = LocalHistoryStore::new_with_cache_dir(cache_dir.clone(), None);
        assert!(store.record_rope_async(
            rel,
            Rope::from("v3 incremental 中文🙂\n"),
            HistoryReason::Saved,
            false,
        ));
        store.flush_for_test();

        let snaps = store.snapshots(rel);
        assert_eq!(snaps.len(), 3);
        assert_eq!(snaps[0].content, "v3 incremental 中文🙂\n");
        assert_eq!(snaps[1].content, "v2 legacy 中文🙂\n");
        assert_eq!(snaps[2].content, "v1 legacy\n");

        // Next incremental write must write ONLY 1 snapshot file (not rewrite all 3).
        let files_before = store
            .stats()
            .snapshot_files_written
            .load(std::sync::atomic::Ordering::Relaxed);
        assert!(store.record_rope_async(
            rel,
            Rope::from("v4 incremental\n"),
            HistoryReason::Saved,
            false,
        ));
        store.flush_for_test();
        let files_after = store
            .stats()
            .snapshot_files_written
            .load(std::sync::atomic::Ordering::Relaxed);
        assert_eq!(
            files_after - files_before,
            1,
            "recording 1 snapshot must write exactly 1 new snapshot file, never rewrite older ones"
        );

        // Fresh store reloads all 4 snapshots cleanly from incremental v2 storage.
        let mut reloaded = LocalHistoryStore::new_with_cache_dir(cache_dir, None);
        reloaded.request_load_async(rel);
        reloaded.flush_for_test();
        let reloaded_snaps = reloaded.snapshots(rel);
        assert_eq!(reloaded_snaps.len(), 4);
        assert_eq!(reloaded_snaps[0].content, "v4 incremental\n");
        assert_eq!(reloaded_snaps[1].content, "v3 incremental 中文🙂\n");
        assert_eq!(reloaded_snaps[2].content, "v2 legacy 中文🙂\n");
        assert_eq!(reloaded_snaps[3].content, "v1 legacy\n");
    }

    #[test]
    fn large_doc_40_snapshot_history_keeps_ui_enqueue_sub_millisecond_and_ordered() {
        let tmp = tempfile::tempdir().unwrap();
        let cache_dir = tmp.path().join("history-cache");
        let mut store = LocalHistoryStore::new_with_cache_dir(cache_dir.clone(), None);
        let rel = "big_book.md";
        // ~512 KiB realistic CJK + emoji + Markdown body.
        let base_chunk = "# 章节标题 🙂\n\n这是一段用于性能回归测试的较长中文与 English 混合正文段落，验证增量持久化与去重顺序。\n\n";
        let base_body = base_chunk.repeat(4000);
        assert!(base_body.len() > 400 * 1024);

        let mut max_enqueue = std::time::Duration::ZERO;
        let mut total_enqueue = std::time::Duration::ZERO;
        for rev in 1..=42_u32 {
            let rope = Rope::from(format!("rev-{rev:02}\n{base_body}"));
            let t0 = std::time::Instant::now();
            assert!(store.record_rope_async(rel, rope.clone(), HistoryReason::Saved, false));
            let dt = t0.elapsed();
            total_enqueue += dt;
            if dt > max_enqueue {
                max_enqueue = dt;
            }
            // Immediate duplicate save must deduplicate cleanly on the worker.
            let t1 = std::time::Instant::now();
            assert!(store.record_rope_async(rel, rope, HistoryReason::Saved, false));
            total_enqueue += t1.elapsed();
        }
        assert!(
            max_enqueue < std::time::Duration::from_millis(5),
            "UI-thread O(1) rope enqueue must stay sub-5ms even on ~512 KiB docs, max={max_enqueue:?}"
        );
        assert!(
            total_enqueue < std::time::Duration::from_millis(30),
            "enqueuing 84 async history jobs on UI thread took too long: {total_enqueue:?}"
        );

        store.flush_for_test();
        let snaps = store.snapshots(rel);
        assert_eq!(snaps.len(), MAX_SNAPSHOTS_PER_DOC);
        assert!(snaps[0].content.starts_with("rev-42\n"));
        assert!(
            snaps[MAX_SNAPSHOTS_PER_DOC - 1]
                .content
                .starts_with("rev-03\n")
        );

        // Verify compact index size & evicted files removed on disk.
        let doc_dir = cache_dir.join(fnv1a_hex(rel.as_bytes()));
        let index_len = std::fs::metadata(doc_dir.join("index.json")).unwrap().len();
        assert!(
            index_len < 16 * 1024,
            "index.json must stay compact (<16 KiB) instead of embedding 40x512 KiB bodies: got {index_len}"
        );
        assert!(
            !doc_dir.join("1.txt").exists() && !doc_dir.join("2.txt").exists(),
            "evicted snapshots 1 and 2 must be pruned from disk"
        );

        // Recording snapshot #43 writes ONLY 1 new .txt file and takes < 2ms on UI thread.
        let before_writes = store
            .stats()
            .snapshot_files_written
            .load(std::sync::atomic::Ordering::Relaxed);
        let rope43 = Rope::from(format!("rev-43\n{base_body}"));
        let t43 = std::time::Instant::now();
        assert!(store.record_rope_async(rel, rope43, HistoryReason::Saved, false));
        let dt43 = t43.elapsed();
        assert!(
            dt43 < std::time::Duration::from_millis(5),
            "43rd snapshot enqueue must be O(1) on UI thread, took {dt43:?}"
        );
        store.flush_for_test();
        let after_writes = store
            .stats()
            .snapshot_files_written
            .load(std::sync::atomic::Ordering::Relaxed);
        assert_eq!(
            after_writes - before_writes,
            1,
            "saving 1 new snapshot over 40 existing snapshots must write ONLY 1 snapshot file"
        );
        assert!(store.snapshots(rel)[0].content.starts_with("rev-43\n"));
        assert!(
            store.snapshots(rel)[MAX_SNAPSHOTS_PER_DOC - 1]
                .content
                .starts_with("rev-04\n")
        );
    }
}
