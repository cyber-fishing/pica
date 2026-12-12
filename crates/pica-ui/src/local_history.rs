//! Human-centric Local History Timeline & Three-View Editorial Diff.
//!
//! Automatically captures deduplicated local snapshots on document open and
//! save (plus on-demand manual checkpoints), and lets writers compare any
//! snapshot against the live in-memory `Rope` using Pica's word/CJK-level
//! editorial diff engine (`Inline` / `Split` / `Snapshot`), with surgical
//! per-paragraph restore (`Restore Section`) and full-version restore
//! (`Restore Version`, 100% `Mod+Z` undoable via canonical `DocumentSession`
//! transactions).

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use pica_buffer::{
    BufferOffset, SelectionSet, TextEdit, TextSource as _, Transaction, TransactionOrigin,
    UndoPolicy,
};
use pica_editor::DocumentSession;
use rune::{
    Color, Cursor, El, Icon, Key, KeyEvent, ScrollSpec, Tx, col, el, icon, row, spacer, text,
};
use rune_kit::ScrollBar as _;
use serde::{Deserialize, Serialize};

use crate::agent_inline_review::diff_editorial_tokens;
use crate::diff_ui::{
    EditorialDiffStyle, editorial_inline_diff_el, editorial_split_diff_el, empty_virtual_row,
    hunk_header_bar, virtual_diff_list,
};
use crate::i18n::{tr, tr_fmt};
use crate::theme::WorkbenchTheme;
use crate::ui_kit::{Tone, action_chip_tx, empty_state, icon_button_tx, modal_shell, sunken_card};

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

type CachedHistoryHunks = (u64, u64, usize, Rc<[HistoryHunk]>);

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
    pub(crate) fn dismiss(&mut self) {
        self.open = false;
        self.selected_id = None;
        self.cached_hunks.get_mut().take();
    }

    fn hunks_for(
        &self,
        snap: &HistorySnapshot,
        live_text: &str,
        live_hash: u64,
    ) -> Rc<[HistoryHunk]> {
        let live_len = live_text.len();
        if let Some((sid, lhash, llen, ref hunks)) = *self.cached_hunks.borrow()
            && sid == snap.id
            && lhash == live_hash
            && llen == live_len
        {
            return hunks.clone();
        }
        let computed: Rc<[HistoryHunk]> = compute_history_hunks(&snap.content, live_text).into();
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

impl HistoryEntryMeta {
    fn from_snapshot(snap: &HistorySnapshot) -> Self {
        Self {
            id: snap.id,
            created_at_secs: snap.created_at_secs,
            reason: snap.reason,
            char_count: snap.char_count,
            byte_len: snap.content.len(),
            content_hash: fnv1a_u64(snap.content.as_bytes()),
        }
    }
}

/// Replacing the UI ticket cancels superseded previews without cancelling saves.
struct Preview {
    ticket: std::sync::Weak<()>,
    preferred: Option<u64>,
}

impl Preview {
    fn cancelled(&self) -> bool {
        self.ticket.strong_count() == 0
    }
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
        preview: Option<Preview>,
    },
    Load {
        rel_path: String,
        preview: Preview,
    },
    #[cfg(test)]
    Flush(std::sync::mpsc::Sender<()>),
}

#[derive(Clone, Copy)]
enum HistoryIssue {
    InvalidIndex,
    WriteFailed,
}

/// Snapshot list update sent from the background worker back to the UI cache.
struct HistoryUpdate {
    issue: Option<HistoryIssue>,
    preview: Option<Preview>,
    rel_path: String,
    index: Vec<HistoryEntryMeta>,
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

mod worker;

/// Workspace-scoped local history timeline store (persisted incrementally under
/// Pica's OS application data directory `user_data_dir()/history/<workspace-hash>/`
/// via an off-thread FIFO worker so save completion never blocks the UI thread;
/// strictly in-memory when isolated).
pub(crate) struct LocalHistoryStore {
    cache_dir: Option<PathBuf>,
    legacy_dir: Option<PathBuf>,
    next_id: u64,
    by_path: BTreeMap<String, Vec<HistorySnapshot>>,
    viewing: Option<String>,
    ticket: std::sync::Arc<()>,
    loading: bool,
    index: Vec<HistoryEntryMeta>,
    pending_warning: Option<(String, HistoryIssue)>,
    preferred: Option<u64>,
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
            viewing: None,
            ticket: std::sync::Arc::default(),
            loading: false,
            index: Vec::new(),
            pending_warning: None,
            preferred: None,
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
            viewing: None,
            ticket: std::sync::Arc::default(),
            loading: false,
            index: Vec::new(),
            pending_warning: None,
            preferred: None,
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
            let worker = worker::HistoryWorkerState::new(self, update_tx);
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
        let preview = (self.viewing.as_deref() == Some(rel_path)).then(|| Preview {
            ticket: std::sync::Arc::downgrade(&self.ticket),
            preferred: self.preferred,
        });
        if let Some(tx) = self.ensure_worker() {
            tx.send(HistoryCommand::Record {
                preview,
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
        if self.is_disk_backed() {
            self.dismiss_timeline();
            self.viewing = Some(rel_path.to_owned());
        }
        self.enqueue_preview(rel_path, None);
    }

    fn enqueue_preview(&mut self, path: &str, preferred: Option<u64>) {
        self.preferred = preferred;
        self.ticket = std::sync::Arc::default();
        let preview = Preview {
            ticket: std::sync::Arc::downgrade(&self.ticket),
            preferred,
        };
        self.loading = self.ensure_worker().is_some_and(|tx| {
            tx.send(HistoryCommand::Load {
                rel_path: path.to_owned(),
                preview,
            })
            .is_ok()
        });
    }

    /// The list needs metadata for every revision, the diff only needs the selected body.
    pub(crate) fn preview(&mut self, id: u64) {
        let Some(path) = self.viewing.clone() else {
            return;
        };
        if self.preferred != Some(id) || self.find(&path, id).is_none() {
            self.enqueue_preview(&path, Some(id));
        }
    }

    fn rows(&self, path: &str) -> Cow<'_, [HistoryEntryMeta]> {
        if self.is_disk_backed() {
            if self.viewing.as_deref() == Some(path) {
                Cow::Borrowed(&self.index)
            } else {
                Cow::Borrowed(&[])
            }
        } else {
            Cow::Owned(
                self.snapshots(path)
                    .iter()
                    .map(HistoryEntryMeta::from_snapshot)
                    .collect(),
            )
        }
    }

    pub(crate) fn cached_body_bytes(&self) -> usize {
        self.by_path
            .values()
            .flatten()
            .map(|s| s.content.len())
            .sum()
    }

    /// Only the visible disk timeline owns loaded bodies. In-memory stores
    /// have no second copy to reload from and must retain their snapshots.
    pub(crate) fn dismiss_timeline(&mut self) {
        if let Some(path) = self.viewing.take() {
            self.by_path.remove(&path);
            self.index.clear();
            self.ticket = std::sync::Arc::default();
            self.loading = false;
            self.preferred = None;
        }
    }

    pub(crate) fn take_warning(&mut self) -> Option<String> {
        let (path, issue) = self.pending_warning.take()?;
        Some(match issue {
            HistoryIssue::InvalidIndex => tr_fmt!("history.invalid_index",path=>path),
            HistoryIssue::WriteFailed => tr_fmt!("history.write_failed",path=>path),
        })
    }

    /// Drains ready snapshot updates published by the background worker into
    /// the UI cache without blocking or invoking the waker.
    pub(crate) fn drain_updates(&mut self) -> Vec<(String, Option<u64>)> {
        let mut applied = Vec::new();
        let Some(rx) = self.update_rx.as_ref() else {
            return applied;
        };
        while let Ok(update) = rx.try_recv() {
            if let Some(issue) = update.issue {
                if update.preview.as_ref().is_some_and(Preview::cancelled) {
                    continue;
                }
                if update.preview.is_some() && self.viewing.as_ref() == Some(&update.rel_path) {
                    self.loading = false;
                    applied.push((update.rel_path.clone(), None));
                }
                self.pending_warning = Some((update.rel_path, issue));
                continue;
            }
            if update.preview.as_ref().is_some_and(Preview::cancelled)
                || (self.is_disk_backed() && self.viewing.as_ref() != Some(&update.rel_path))
            {
                continue;
            }
            self.loading = false;
            if self.is_disk_backed() {
                self.index = update.index;
                if let Some(id) = update.select_id {
                    self.preferred = Some(id);
                }
            }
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

    /// Prefer the previous version when the most recent save matches the editor.
    pub(crate) fn initial_selection(
        &mut self,
        path: &str,
        live: &pica_buffer::Rope,
    ) -> Option<u64> {
        let snaps = self.snapshots(path);
        let first = snaps.first()?;
        let id = if let Some(previous) = snaps.get(1)
            && first.content.len() == live.len()
            && first.content == live.to_string()
        {
            previous.id
        } else {
            first.id
        };
        self.preferred = Some(id);
        Some(id)
    }

    /// Loaded bodies only. The complete disk timeline is available through `rows`.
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
/// `current` (`after`) via `similar`'s Myers algorithm, with exact byte ranges
/// inside `current` for surgical per-hunk restore.
#[must_use]
pub(crate) fn compute_history_hunks(snapshot: &str, current: &str) -> Vec<HistoryHunk> {
    if snapshot == current {
        return Vec::new();
    }
    let before_chunks = split_paragraphs_with_ranges(snapshot);
    let after_chunks = split_paragraphs_with_ranges(current);
    let before_texts: Vec<&str> = before_chunks.iter().map(|(_, s)| *s).collect();
    let after_texts: Vec<&str> = after_chunks.iter().map(|(_, s)| *s).collect();

    let mut hunks = Vec::new();
    for op in similar::capture_diff_slices(similar::Algorithm::Myers, &before_texts, &after_texts) {
        match op {
            similar::DiffOp::Equal { .. } => {}
            similar::DiffOp::Delete {
                old_index,
                old_len,
                new_index,
            } => {
                let anchor = if new_index > 0 {
                    after_chunks[new_index - 1].0.end
                } else {
                    0
                };
                hunks.push(HistoryHunk {
                    live_range: anchor..anchor,
                    before: before_texts[old_index..old_index + old_len].concat(),
                    after: String::new(),
                });
            }
            similar::DiffOp::Insert {
                new_index, new_len, ..
            } => {
                let live_range =
                    after_chunks[new_index].0.start..after_chunks[new_index + new_len - 1].0.end;
                hunks.push(HistoryHunk {
                    live_range,
                    before: String::new(),
                    after: after_texts[new_index..new_index + new_len].concat(),
                });
            }
            similar::DiffOp::Replace {
                old_index,
                old_len,
                new_index,
                new_len,
            } => {
                let live_range =
                    after_chunks[new_index].0.start..after_chunks[new_index + new_len - 1].0.end;
                hunks.push(HistoryHunk {
                    live_range,
                    before: before_texts[old_index..old_index + old_len].concat(),
                    after: after_texts[new_index..new_index + new_len].concat(),
                });
            }
        }
    }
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
        tr_fmt!("history.minutes_ago", n => diff / 60)
    } else if diff < 86_400 {
        tr_fmt!("history.hours_ago", n => diff / 3600)
    } else {
        tr_fmt!("history.days_ago", n => diff / 86_400)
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
#[allow(clippy::too_many_arguments)]
pub(crate) fn local_history_overlay_view<S: 'static>(
    doc_title: &str,
    live_text: &str,
    timeline: (&LocalHistoryStore, &str),
    ui: &LocalHistoryUiState,
    read_only: bool,
    theme: WorkbenchTheme,
    on_dismiss: impl Fn(&mut S) + 'static,
    on_action: impl Fn(&mut S, HistoryAction, &mut Tx) + Clone + 'static,
) -> El {
    let kit = theme.kit();
    let now_secs = now_unix_secs();
    let (store, path) = timeline;
    let rows = store.rows(path);
    let selected_id = ui.selected_id.or_else(|| rows.first().map(|s| s.id));
    let selected = selected_id.and_then(|id| store.find(path, id));
    let live_hash = fnv1a_u64(live_text.as_bytes());

    let act_close_btn = on_action.clone();
    let act_esc = on_action.clone();
    let act_manual = on_action.clone();

    let mode_btn = |mode: HistoryDiffMode, key: &'static str, label: String| {
        let act = on_action.clone();
        action_chip_tx(
            key,
            label,
            Tone::Neutral,
            ui.diff_mode == mode,
            false,
            theme,
            move |s: &mut S, tx| act(s, HistoryAction::SetMode(mode), tx),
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
                .font(theme.heading_sm)
                .color(theme.ink),
        )
        .child(
            text(doc_title.to_owned())
                .min_w(0.0)
                .font(theme.detail)
                .color(theme.muted)
                .truncate(),
        )
        .child(spacer())
        .child(mode_switcher.shrink_by(0.0))
        .child(action_chip_tx(
            "history-save-snapshot-btn",
            tr("history.save_snapshot"),
            Tone::Accent,
            true,
            false,
            theme,
            move |s: &mut S, tx| act_manual(s, HistoryAction::SaveManualSnapshot, tx),
        ))
        .child(icon_button_tx(
            "history-close-btn",
            "×",
            tr("definitions.close"),
            24.0,
            theme,
            move |s: &mut S, tx| act_close_btn(s, HistoryAction::Close, tx),
        ));

    // Left rail: chronological snapshot list.
    let live_chars = live_text.chars().count();
    let mut rail_rows = col().w_full().gap(4.0).padding(8.0);
    for snap in rows.iter() {
        let is_selected = selected_id == Some(snap.id);
        let unchanged = snap.byte_len == live_text.len() && snap.content_hash == live_hash;
        let delta_label = if unchanged {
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
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    act_sel(s, HistoryAction::Select(snap_id), tx)
                })
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .child(
                            text(snap.reason.label())
                                .font(if is_selected {
                                    theme.label_sm
                                } else {
                                    theme.detail
                                })
                                .color(if is_selected {
                                    theme.ink
                                } else {
                                    theme.ink.alpha(0.86)
                                }),
                        )
                        .child(
                            text(format_relative_age(snap.created_at_secs, now_secs))
                                .font(theme.micro)
                                .color(theme.muted),
                        ),
                )
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .child(
                            text(tr_fmt!("history.chars_count", count => snap.char_count))
                                .font(theme.mono_xs)
                                .color(theme.muted),
                        )
                        .child(text(delta_label).font(theme.mono_xs).color(if unchanged {
                            theme.muted
                        } else {
                            theme.accent
                        })),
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

    // Right main stage: virtualized diff hunks (`El::virtual_rows`) or full snapshot view.
    let mut restore_footer = el();
    let stage_scroll = if let Some(snap) = selected {
        let hunks = ui.hunks_for(snap, live_text, live_hash);
        if !read_only && snap.content != live_text {
            let snap_id = snap.id;
            let act_restore = on_action.clone();
            restore_footer = row()
                .w_full()
                .px(16.0)
                .py(10.0)
                .items_center()
                .justify_between()
                .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule.alpha(0.6))
                .child(
                    text(tr_fmt!("history.hunks_summary", count => hunks.len()))
                        .font(theme.caption)
                        .color(theme.muted),
                )
                .child(action_chip_tx(
                    "history-restore-full-btn",
                    tr("history.restore_version"),
                    Tone::Primary,
                    true,
                    false,
                    theme,
                    move |s: &mut S, tx| act_restore(s, HistoryAction::RestoreFull(snap_id), tx),
                ));
        }
        match ui.diff_mode {
            HistoryDiffMode::Snapshot => col()
                .key("history-diff-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .scroll_edge_fade(12.0)
                .child(
                    col().w_full().min_w(0.0).padding(16.0).child(
                        sunken_card(theme).padding(14.0).child(
                            text(snap.content.clone())
                                .w_full()
                                .min_w(0.0)
                                .font(theme.ui)
                                .color(theme.ink)
                                .wrap_anywhere(),
                        ),
                    ),
                )
                .scroll_bar_styled(rune_kit::ScrollBarStyle::scroll_view(&kit))
                .grow(1.0)
                .min_h(0.0),
            HistoryDiffMode::Inline | HistoryDiffMode::Split if hunks.is_empty() => col()
                .key("history-diff-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .padding(16.0)
                .child(empty_state(
                    "history-diff-empty",
                    tr("history.no_changes"),
                    None,
                    theme,
                )),
            HistoryDiffMode::Inline | HistoryDiffMode::Split => {
                let count = hunks.len();
                let version = snap
                    .id
                    .wrapping_mul(31)
                    .wrapping_add(live_hash)
                    .wrapping_add((ui.diff_mode as u64) << 56)
                    .wrapping_add(u64::from(read_only) << 60)
                    ^ theme.cache_signature();
                let mode = ui.diff_mode;
                virtual_diff_list(
                    "history-diff-scroll",
                    "history-diff-rows",
                    count,
                    148.0,
                    version,
                    16.0,
                    &kit,
                    move |_s: &S, idx: usize| Cow::Owned(format!("history-hunk-row-{idx}")),
                    move |_s: &S, idx: usize| {
                        let Some(hunk) = hunks.get(idx) else {
                            return empty_virtual_row(148.0);
                        };
                        col()
                            .w_full()
                            .min_w(0.0)
                            .pb(12.0)
                            .child(build_history_hunk_card(
                                idx,
                                hunk,
                                mode,
                                read_only,
                                theme,
                                on_action.clone(),
                            ))
                    },
                )
            }
        }
    } else {
        col()
            .key("history-diff-scroll")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .center()
            .child(
                text(tr(if store.loading {
                    "history.loading"
                } else {
                    "history.unavailable"
                }))
                .font(theme.ui)
                .color(theme.muted),
            )
    };

    let right_stage = col()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .child(stage_scroll)
        .child(restore_footer);

    let panel = col()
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
        );

    modal_shell(
        "local-history-overlay",
        "local-history-dialog",
        tr("history.title"),
        920.0,
        580.0,
        theme,
        on_dismiss,
        panel,
    )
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
    let style = EditorialDiffStyle::history(theme);

    let restore_btn = (!read_only).then(|| {
        let restore_range = hunk.live_range.clone();
        let restore_text = hunk.before.clone();
        action_chip_tx(
            format!("history-restore-hunk-{idx}"),
            tr("history.restore_section"),
            Tone::Accent,
            true,
            false,
            theme,
            move |s: &mut S, tx| {
                on_action(
                    s,
                    HistoryAction::RestoreHunk {
                        live_range: restore_range.clone(),
                        before: restore_text.clone(),
                    },
                    tx,
                );
            },
        )
    });

    let header = hunk_header_bar(
        tr_fmt!("history.section_index", n => idx + 1),
        restore_btn,
        theme,
    );

    let body = match mode {
        HistoryDiffMode::Inline => col()
            .w_full()
            .min_w(0.0)
            .padding(12.0)
            .child(editorial_inline_diff_el(&ops, style)),
        HistoryDiffMode::Split => editorial_split_diff_el(
            &ops,
            tr("history.col_snapshot"),
            tr("history.col_current"),
            style,
            theme,
        ),
        HistoryDiffMode::Snapshot => el(),
    };

    sunken_card(theme)
        .key(format!("history-hunk-card-{idx}"))
        .px(0.0)
        .py(0.0)
        .gap(0.0)
        .clip_rounded(7.0)
        .child(header)
        .child(body)
}

#[cfg(test)]
#[path = "local_history_tests.rs"]
mod tests;
