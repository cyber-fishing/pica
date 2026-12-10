//! Local-only document word counts, workspace corpus & media insights, and
//! persistent Pica usage duration / open-frequency analytics.
//!
//! - **Zero main-thread I/O**: workspace scanning runs on a background thread
//!   (`rune::task::spawn`) and wakes Rune via its installed [`Waker`].
//! - **Zero idle redraw spin**: active usage duration is accrued lazily from
//!   wall-clock deltas on user/poll ticks (clamping idle gaps > 2 minutes) and
//!   persisted atomically at most once per minute (and on drop), strictly
//!   in-memory whenever `isolated` is true.
//! - **Accurate CJK + Latin counting**: every CJK ideograph / kana / hangul
//!   counts as 1 editorial word, and every contiguous non-CJK alphanumeric run
//!   counts as 1 word (matching Typora / iA Writer / Bear conventions).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use chrono::{Duration as ChronoDuration, Local};
use pica_buffer::Revision;
use pica_settings::user_data_dir;
use pica_workspace::{
    CollectDisposition, CollectProgress, DocumentId, EmptyDirsPlan, EmptyDirsReport,
    MANAGED_MEDIA_DIR, MediaCollectPlan, MediaCollectReport, MediaGcReport, MediaVaultReport,
    VaultKindStats, WorkspaceConfig, WorkspacePath, collect_scattered_media_with_progress,
    finalize_collected_originals_with_protected, gc_media_vault, plan_media_collection,
    prune_empty_dirs, scan_empty_dirs, scan_media_vault,
};
use rune::{Cursor, El, Icon, TextStyle, Waker, col, el, icon, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Spinner};
use serde::{Deserialize, Serialize};

use crate::i18n::{text as i18n_text, tr};
use crate::theme::WorkbenchTheme;

/// Standard editorial reading speed in CJK/mixed words per minute.
pub(crate) const WORDS_PER_MINUTE: u64 = 300;
/// Maximum idle gap (seconds) counted as continuous active session time.
const MAX_ACTIVE_TICK_GAP_SECS: u64 = 120;
/// Minimum interval between background disk flushes of `usage_stats.json`.
const PERSIST_MIN_INTERVAL: Duration = Duration::from_secs(60);
/// Hard cap on visited directory entries during one workspace scan.
const MAX_SCAN_ENTRIES: usize = 120_000;
/// Maximum Markdown file size (8 MiB) read for line/word counting during scan.
const MAX_SCAN_MD_BYTES: u64 = 8 * 1024 * 1024;
/// Maximum daily buckets retained in `usage_stats.json`.
const MAX_DAILY_BUCKETS: usize = 365;

/// Clean 16×16 bar-chart stroke icon for the Statistics section & status trigger.
pub(crate) static ICON_STATS: Icon = Icon {
    name: "pica-stats-chart",
    view: 16.0,
    body: r#"<path d="M3 13V8.5M8 13V4M13 13V6.5M2 13.5H14" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// Exact editorial text statistics for one Markdown document or text slice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DocumentTextStats {
    /// Editorial word count (CJK characters + contiguous Latin/alphanumeric words).
    pub words: usize,
    /// Non-whitespace Unicode scalar count.
    pub chars_no_ws: usize,
    /// Logical line count (`0` when empty).
    pub lines: usize,
    /// Estimated reading time in seconds at [`WORDS_PER_MINUTE`].
    pub reading_seconds: u64,
}

/// Active document word count readout shown in the bottom status bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ActiveDocWordCount {
    /// Full-document text statistics.
    pub total: DocumentTextStats,
    /// Selected word count when the primary selection is non-empty.
    pub selected_words: Option<usize>,
}

/// Counts CJK + Latin editorial words, non-whitespace chars, lines, and reading time.
#[must_use]
pub(crate) fn count_text_stats(text: &str) -> DocumentTextStats {
    if text.is_empty() {
        return DocumentTextStats::default();
    }
    let mut words = 0_usize;
    let mut chars_no_ws = 0_usize;
    let mut in_latin_word = false;

    for ch in text.chars() {
        if !ch.is_whitespace() {
            chars_no_ws += 1;
        }
        if is_cjk_char(ch) {
            words += 1;
            in_latin_word = false;
        } else if ch.is_alphanumeric() {
            if !in_latin_word {
                words += 1;
                in_latin_word = true;
            }
        } else {
            in_latin_word = false;
        }
    }

    let lines = text.lines().count();
    let reading_seconds = reading_seconds_for_words(words as u64);
    DocumentTextStats {
        words,
        chars_no_ws,
        lines,
        reading_seconds,
    }
}

/// Zero-allocation streaming CJK + Latin word, character, line, and reading-time
/// counter directly over [`pica_buffer::Rope::chunks`].
#[must_use]
pub(crate) fn count_rope_stats(rope: &pica_buffer::Rope) -> DocumentTextStats {
    if rope.is_empty() {
        return DocumentTextStats::default();
    }
    let mut words = 0_usize;
    let mut chars_no_ws = 0_usize;
    let mut in_latin_word = false;
    let mut newlines = 0_usize;
    let mut ends_with_newline = false;

    for chunk in rope.chunks() {
        for ch in chunk.chars() {
            if ch == '\n' {
                newlines += 1;
                ends_with_newline = true;
            } else {
                ends_with_newline = false;
            }
            if !ch.is_whitespace() {
                chars_no_ws += 1;
            }
            if is_cjk_char(ch) {
                words += 1;
                in_latin_word = false;
            } else if ch.is_alphanumeric() {
                if !in_latin_word {
                    words += 1;
                    in_latin_word = true;
                }
            } else {
                in_latin_word = false;
            }
        }
    }

    let lines = if ends_with_newline {
        newlines
    } else {
        newlines + 1
    };
    let reading_seconds = reading_seconds_for_words(words as u64);
    DocumentTextStats {
        words,
        chars_no_ws,
        lines,
        reading_seconds,
    }
}

/// Estimated reading duration in seconds for `words` at [`WORDS_PER_MINUTE`].
#[must_use]
pub(crate) const fn reading_seconds_for_words(words: u64) -> u64 {
    if words == 0 {
        0
    } else {
        (words.saturating_mul(60)).div_ceil(WORDS_PER_MINUTE)
    }
}

fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3040..=0x30FF // Hiragana & Katakana
            | 0x3400..=0x4DBF // CJK Unified Ideographs Extension A
            | 0x4E00..=0x9FFF // CJK Unified Ideographs
            | 0xAC00..=0xD7AF // Hangul Syllables
            | 0xF900..=0xFAFF // CJK Compatibility Ideographs
            | 0x20000..=0x2EBEF // CJK Extensions B..F
    )
}

/// Single-entry O(1) cache for the active document's word count so `view()`
/// never re-scans the document on scroll, hover, or cursor blink.
#[derive(Clone, Debug, Default)]
pub(crate) struct DocWordStatsCache {
    cached: Option<(DocumentId, Revision, DocumentTextStats)>,
}

impl DocWordStatsCache {
    /// Returns cached stats for `(doc_id, rev)`, recomputing only on revision change.
    #[allow(dead_code)]
    pub(crate) fn get_or_compute(
        &mut self,
        doc_id: DocumentId,
        rev: Revision,
        text_fn: impl FnOnce() -> String,
    ) -> DocumentTextStats {
        if let Some((cid, crev, stats)) = self.cached
            && cid == doc_id
            && crev == rev
        {
            return stats;
        }
        let stats = count_text_stats(&text_fn());
        self.cached = Some((doc_id, rev, stats));
        stats
    }

    /// Zero-allocation variant computing stats directly over `rope.chunks()`.
    pub(crate) fn get_or_compute_rope(
        &mut self,
        doc_id: DocumentId,
        rev: Revision,
        rope: &pica_buffer::Rope,
    ) -> DocumentTextStats {
        if let Some((cid, crev, stats)) = self.cached
            && cid == doc_id
            && crev == rev
        {
            return stats;
        }
        let stats = count_rope_stats(rope);
        self.cached = Some((doc_id, rev, stats));
        stats
    }

    /// Reads the cached stats for `(doc_id, rev)` without mutating or allocating.
    #[must_use]
    pub(crate) fn peek(&self, doc_id: DocumentId, rev: Revision) -> Option<DocumentTextStats> {
        self.cached
            .and_then(|(cid, crev, stats)| (cid == doc_id && crev == rev).then_some(stats))
    }

    /// Reads the most recent cached stats for `doc_id` regardless of revision,
    /// avoiding synchronous full-document rescans inside `view()` during rapid typing.
    #[must_use]
    pub(crate) fn peek_latest(&self, doc_id: DocumentId) -> Option<DocumentTextStats> {
        self.cached
            .and_then(|(cid, _, stats)| (cid == doc_id).then_some(stats))
    }
}

/// Count and total disk bytes for one media asset family.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct MediaBucket {
    pub count: usize,
    pub bytes: u64,
}

/// Complete workspace corpus, media, and disk-usage snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct WorkspaceStats {
    pub workspace_name: String,
    pub markdown_files: usize,
    pub markdown_lines: u64,
    pub markdown_words: u64,
    pub markdown_chars: u64,
    pub markdown_bytes: u64,
    pub reading_seconds: u64,
    pub images: MediaBucket,
    pub videos: MediaBucket,
    pub audio: MediaBucket,
    pub pdfs: MediaBucket,
    pub git_bytes: u64,
    pub other_bytes: u64,
    pub total_bytes: u64,
    pub total_files: usize,
    pub truncated: bool,
    pub media_vault: Option<MediaVaultReport>,
    pub scattered_media: Option<MediaCollectPlan>,
    pub empty_dirs: Option<EmptyDirsPlan>,
}

impl WorkspaceStats {
    /// Combined byte size of images, videos, audio, and PDFs.
    #[must_use]
    pub(crate) const fn media_bytes(&self) -> u64 {
        self.images
            .bytes
            .saturating_add(self.videos.bytes)
            .saturating_add(self.audio.bytes)
            .saturating_add(self.pdfs.bytes)
    }

    /// Combined file count of images, videos, audio, and PDFs.
    #[must_use]
    pub(crate) const fn media_count(&self) -> usize {
        self.images
            .count
            .saturating_add(self.videos.count)
            .saturating_add(self.audio.count)
            .saturating_add(self.pdfs.count)
    }
}

/// Scans `root` on a worker thread (or directly in unit tests) for Markdown
/// volume, media assets, and total workspace disk size (with `.git` breakdown).
#[must_use]
pub(crate) fn scan_workspace_stats(root: &Path) -> WorkspaceStats {
    let workspace_name = root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("Workspace")
        .to_owned();
    let mut stats = WorkspaceStats {
        workspace_name,
        ..WorkspaceStats::default()
    };
    let mut visited = 0_usize;
    let mut stack: Vec<(PathBuf, bool)> = vec![(root.to_path_buf(), false)];

    while let Some((dir, inside_git)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > MAX_SCAN_ENTRIES {
                stats.truncated = true;
                break;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let path = entry.path();
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if ft.is_dir() {
                if name_str == ".git" {
                    stack.push((path, true));
                } else if !inside_git
                    && matches!(name_str.as_ref(), "target" | "node_modules" | ".pica-cache")
                {
                    // Skip ephemeral build/cache folders when measuring notes & media,
                    // while still measuring real repository & `.git` footprint cleanly.
                    continue;
                } else {
                    stack.push((path, inside_git));
                }
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            let len = entry.metadata().map_or(0, |m| m.len());
            stats.total_bytes = stats.total_bytes.saturating_add(len);
            stats.total_files = stats.total_files.saturating_add(1);
            if inside_git {
                stats.git_bytes = stats.git_bytes.saturating_add(len);
                continue;
            }
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase);
            match ext.as_deref() {
                Some("md" | "markdown") => {
                    stats.markdown_files += 1;
                    stats.markdown_bytes = stats.markdown_bytes.saturating_add(len);
                    if len <= MAX_SCAN_MD_BYTES
                        && let Ok(text) = fs::read_to_string(&path)
                    {
                        let doc = count_text_stats(&text);
                        stats.markdown_lines =
                            stats.markdown_lines.saturating_add(doc.lines as u64);
                        stats.markdown_words =
                            stats.markdown_words.saturating_add(doc.words as u64);
                        stats.markdown_chars =
                            stats.markdown_chars.saturating_add(doc.chars_no_ws as u64);
                    }
                }
                Some(
                    "png" | "jpg" | "jpeg" | "webp" | "gif" | "svg" | "avif" | "bmp" | "ico"
                    | "heic" | "tif" | "tiff",
                ) => {
                    stats.images.count += 1;
                    stats.images.bytes = stats.images.bytes.saturating_add(len);
                }
                Some("mp4" | "mov" | "webm" | "mkv" | "avi" | "m4v" | "flv" | "wmv") => {
                    stats.videos.count += 1;
                    stats.videos.bytes = stats.videos.bytes.saturating_add(len);
                }
                Some("mp3" | "wav" | "flac" | "m4a" | "ogg" | "aac" | "opus") => {
                    stats.audio.count += 1;
                    stats.audio.bytes = stats.audio.bytes.saturating_add(len);
                }
                Some("pdf") => {
                    stats.pdfs.count += 1;
                    stats.pdfs.bytes = stats.pdfs.bytes.saturating_add(len);
                }
                _ => {
                    stats.other_bytes = stats.other_bytes.saturating_add(len);
                }
            }
        }
        if stats.truncated {
            break;
        }
    }

    stats.reading_seconds = reading_seconds_for_words(stats.markdown_words);
    stats.media_vault =
        scan_media_vault(root, &WorkspaceConfig::default(), MANAGED_MEDIA_DIR, &[]).ok();
    stats.scattered_media =
        plan_media_collection(root, &WorkspaceConfig::default(), MANAGED_MEDIA_DIR, &[]).ok();
    stats.empty_dirs = scan_empty_dirs(root).ok();
    stats
}

/// Completed background Media Vault GC reply.
pub(crate) struct MediaGcOutcome {
    pub notify_user: bool,
    pub result: Result<MediaGcReport, String>,
}

/// Non-blocking per-window background workspace stats scanner, Media Vault GC,
/// and scattered-media consolidation runner.
pub(crate) struct WorkspaceStatsHost {
    root: PathBuf,
    tx: Sender<(u64, WorkspaceStats)>,
    rx: Receiver<(u64, WorkspaceStats)>,
    gc_tx: Sender<MediaGcOutcome>,
    gc_rx: Receiver<MediaGcOutcome>,
    collect_tx: Sender<Result<MediaCollectReport, String>>,
    collect_rx: Receiver<Result<MediaCollectReport, String>>,
    collect_progress_tx: Sender<CollectProgress>,
    collect_progress_rx: Receiver<CollectProgress>,
    finalize_tx: Sender<MediaCollectReport>,
    finalize_rx: Receiver<MediaCollectReport>,
    empty_clean_tx: Sender<Result<EmptyDirsReport, String>>,
    empty_clean_rx: Receiver<Result<EmptyDirsReport, String>>,
    waker: Option<Waker>,
    generation: u64,
    scanning: bool,
    gc_running: bool,
    collect_running: bool,
    empty_clean_running: bool,
    collect_progress: Option<CollectProgress>,
    collect_wake_pending: std::sync::Arc<std::sync::atomic::AtomicBool>,
    latest: Option<WorkspaceStats>,
}

impl WorkspaceStatsHost {
    /// Creates an idle scanner targeting `root` (does zero disk I/O until [`Self::refresh`]).
    #[must_use]
    pub(crate) fn new(root: PathBuf) -> Self {
        let (tx, rx) = mpsc::channel();
        let (gc_tx, gc_rx) = mpsc::channel();
        let (collect_tx, collect_rx) = mpsc::channel();
        let (collect_progress_tx, collect_progress_rx) = mpsc::channel();
        let (finalize_tx, finalize_rx) = mpsc::channel();
        let (empty_clean_tx, empty_clean_rx) = mpsc::channel();
        Self {
            root,
            tx,
            rx,
            gc_tx,
            gc_rx,
            collect_tx,
            collect_rx,
            collect_progress_tx,
            collect_progress_rx,
            finalize_tx,
            finalize_rx,
            empty_clean_tx,
            empty_clean_rx,
            waker: None,
            generation: 0,
            scanning: false,
            gc_running: false,
            collect_running: false,
            empty_clean_running: false,
            collect_progress: None,
            collect_wake_pending: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            latest: None,
        }
    }

    /// Installs the Rune [`Waker`] so completed background scans wake `poll_all`.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    /// Starts an asynchronous scan of the workspace root on Rune's worker pool.
    pub(crate) fn refresh(&mut self) {
        self.generation = self.generation.saturating_add(1);
        let scan_gen = self.generation;
        self.scanning = true;
        let root = self.root.clone();
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        let _ = rune::task::spawn("pica-workspace-stats", move || {
            let stats = scan_workspace_stats(&root);
            let _ = tx.send((scan_gen, stats));
            if let Some(waker) = waker {
                waker();
            }
        });
    }

    /// Starts an off-thread orphan media GC job against `vault_dir` while protecting
    /// any media referenced by unsaved `open_documents`.
    pub(crate) fn start_media_gc(
        &mut self,
        vault_dir: String,
        open_documents: Vec<(WorkspacePath, String)>,
        min_age_secs: u64,
        notify_user: bool,
    ) {
        if self.gc_running {
            return;
        }
        self.gc_running = true;
        let root = self.root.clone();
        let gc_tx = self.gc_tx.clone();
        let waker = self.waker.clone();
        let _ = rune::task::spawn("pica-media-vault-gc", move || {
            let result = gc_media_vault(
                &root,
                &WorkspaceConfig::default(),
                &vault_dir,
                &open_documents,
                min_age_secs,
                false,
            )
            .map_err(|err| err.to_string());
            let _ = gc_tx.send(MediaGcOutcome {
                notify_user,
                result,
            });
            if let Some(waker) = waker {
                waker();
            }
        });
    }

    /// Drains any completed background Media Vault GC run.
    pub(crate) fn poll_media_gc(&mut self) -> Option<MediaGcOutcome> {
        let mut latest_outcome = None;
        while let Ok(outcome) = self.gc_rx.try_recv() {
            self.gc_running = false;
            latest_outcome = Some(outcome);
        }
        latest_outcome
    }

    /// Whether a Media Vault orphan GC job is currently running.
    #[must_use]
    pub(crate) const fn is_gc_running(&self) -> bool {
        self.gc_running
    }

    /// Starts an off-thread scattered-media consolidation job targeting `vault_dir`,
    /// keeping open documents untouched on disk so the desktop host applies their
    /// rewritten text through undoable `DocumentSession` transactions.
    pub(crate) fn start_media_collect(
        &mut self,
        vault_dir: String,
        open_documents: Vec<(WorkspacePath, String)>,
        disposition: CollectDisposition,
    ) {
        if self.collect_running {
            return;
        }
        self.collect_running = true;
        self.collect_progress = Some(CollectProgress::Scanning {
            done_notes: 0,
            total_notes: 0,
        });
        let root = self.root.clone();
        let collect_tx = self.collect_tx.clone();
        let progress_tx = self.collect_progress_tx.clone();
        let waker = self.waker.clone();
        let progress_waker = self.waker.clone();
        self.collect_wake_pending
            .store(false, std::sync::atomic::Ordering::Release);
        let wake_gate = std::sync::Arc::clone(&self.collect_wake_pending);
        let _ = rune::task::spawn("pica-media-collect", move || {
            let result = collect_scattered_media_with_progress(
                &root,
                &WorkspaceConfig::default(),
                &vault_dir,
                &open_documents,
                disposition,
                false,
                move |p| {
                    let _ = progress_tx.send(p);
                    if !wake_gate.swap(true, std::sync::atomic::Ordering::AcqRel)
                        && let Some(w) = &progress_waker
                    {
                        w();
                    }
                },
            )
            .map_err(|err| err.to_string());
            let _ = collect_tx.send(result);
            if let Some(waker) = waker {
                waker();
            }
        });
    }

    /// Drains live stage-by-stage progress updates for an active consolidation job,
    /// returning `true` when visible progress changed.
    pub(crate) fn poll_collect_progress(&mut self) -> bool {
        self.collect_wake_pending
            .store(false, std::sync::atomic::Ordering::Release);
        let mut updated = false;
        while let Ok(p) = self.collect_progress_rx.try_recv() {
            if self.collect_running {
                self.collect_progress = Some(p);
                updated = true;
            }
        }
        updated
    }

    /// Latest live consolidation progress snapshot while a consolidation job runs.
    #[must_use]
    pub(crate) const fn collect_progress(&self) -> Option<&CollectProgress> {
        self.collect_progress.as_ref()
    }

    /// Drains a completed background media consolidation run.
    pub(crate) fn poll_media_collect(&mut self) -> Option<Result<MediaCollectReport, String>> {
        let mut latest = None;
        while let Ok(outcome) = self.collect_rx.try_recv() {
            self.collect_running = false;
            self.collect_progress = None;
            latest = Some(outcome);
        }
        latest
    }

    /// Finishes trashing/removing deferred originals referenced by open notes off-thread
    /// once every referencing open editor buffer has committed cleanly.
    pub(crate) fn start_finalize_originals(
        &mut self,
        source_rel_paths: Vec<String>,
        protected_rel_paths: Vec<String>,
        disposition: CollectDisposition,
        mut report: MediaCollectReport,
    ) {
        self.collect_running = true;
        self.collect_progress = Some(CollectProgress::Cleaning {
            done_files: 0,
            total_files: source_rel_paths.len(),
        });
        let root = self.root.clone();
        let finalize_tx = self.finalize_tx.clone();
        let waker = self.waker.clone();
        let _ = rune::task::spawn("pica-media-collect-finalize", move || {
            let (cleaned, removed_dirs, warnings) = finalize_collected_originals_with_protected(
                &root,
                &source_rel_paths,
                &protected_rel_paths,
                &[],
                disposition,
            );
            report.cleaned_originals = report.cleaned_originals.saturating_add(cleaned);
            report.removed_empty_dirs = report.removed_empty_dirs.saturating_add(removed_dirs);
            report.warnings.extend(warnings);
            let _ = finalize_tx.send(report);
            if let Some(waker) = waker {
                waker();
            }
        });
    }

    /// Drains a completed off-thread deferred-originals cleanup run.
    pub(crate) fn poll_finalize_originals(&mut self) -> Option<MediaCollectReport> {
        let mut latest = None;
        while let Ok(report) = self.finalize_rx.try_recv() {
            self.collect_running = false;
            self.collect_progress = None;
            latest = Some(report);
        }
        latest
    }

    /// Whether a scattered-media consolidation job is currently running.
    #[must_use]
    pub(crate) const fn is_collect_running(&self) -> bool {
        self.collect_running
    }

    /// Starts an off-thread empty-folder pruning job strictly inside the workspace root.
    pub(crate) fn start_clean_empty_dirs(&mut self) {
        if self.empty_clean_running {
            return;
        }
        self.empty_clean_running = true;
        let root = self.root.clone();
        let tx = self.empty_clean_tx.clone();
        let waker = self.waker.clone();
        let _ = rune::task::spawn("pica-clean-empty-dirs", move || {
            let result = prune_empty_dirs(&root, false).map_err(|err| err.to_string());
            let _ = tx.send(result);
            if let Some(waker) = waker {
                waker();
            }
        });
    }

    /// Drains a completed background empty-folder cleanup run.
    pub(crate) fn poll_clean_empty_dirs(&mut self) -> Option<Result<EmptyDirsReport, String>> {
        let mut latest = None;
        while let Ok(outcome) = self.empty_clean_rx.try_recv() {
            self.empty_clean_running = false;
            latest = Some(outcome);
        }
        latest
    }

    /// Whether an empty-folder cleanup job is currently running.
    #[must_use]
    pub(crate) const fn is_empty_clean_running(&self) -> bool {
        self.empty_clean_running
    }

    /// Starts an initial scan only if no scan has completed or is in flight yet.
    pub(crate) fn ensure_scanned(&mut self) {
        if self.latest.is_none() && !self.scanning {
            self.refresh();
        }
    }

    /// Drains completed scans and returns `Some(&WorkspaceStats)` when a fresh scan landed.
    pub(crate) fn poll(&mut self) -> Option<&WorkspaceStats> {
        let mut updated = false;
        while let Ok((scan_gen, stats)) = self.rx.try_recv() {
            if scan_gen == self.generation {
                self.latest = Some(stats);
                self.scanning = false;
                updated = true;
            }
        }
        if updated { self.latest.as_ref() } else { None }
    }

    /// Whether a background scan is currently running.
    #[must_use]
    pub(crate) const fn is_scanning(&self) -> bool {
        self.scanning
    }

    /// Most recently completed workspace snapshot, if any.
    #[must_use]
    pub(crate) const fn latest(&self) -> Option<&WorkspaceStats> {
        self.latest.as_ref()
    }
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
    pub workspace: Option<WorkspaceStats>,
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
    data: PersistedUsageStats,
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
        let mut data = storage_path
            .as_ref()
            .and_then(|p| fs::read(p).ok())
            .and_then(|bytes| serde_json::from_slice::<PersistedUsageStats>(&bytes).ok())
            .unwrap_or_default();
        let today = today_key();
        data.total_opens = data.total_opens.saturating_add(1);
        let entry = data.daily.entry(today).or_default();
        entry.opens = entry.opens.saturating_add(1);
        trim_daily_buckets(&mut data.daily);
        let now = Instant::now();
        let mut tracker = Self {
            storage_path,
            data,
            last_tick: now,
            last_persist: now,
            dirty: true,
        };
        tracker.persist_if_due(true);
        tracker
    }

    /// Creates a tracker backed by an explicit path (used in unit tests).
    #[cfg(test)]
    pub(crate) fn load_at(path: PathBuf) -> Self {
        let mut data = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<PersistedUsageStats>(&bytes).ok())
            .unwrap_or_default();
        let today = today_key();
        data.total_opens = data.total_opens.saturating_add(1);
        let entry = data.daily.entry(today).or_default();
        entry.opens = entry.opens.saturating_add(1);
        trim_daily_buckets(&mut data.daily);
        let now = Instant::now();
        let mut tracker = Self {
            storage_path: Some(path),
            data,
            last_tick: now,
            last_persist: now,
            dirty: true,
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
        workspace: Option<WorkspaceStats>,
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

        let active_days = self.data.daily.len().max(1);
        let avg_opens_per_day = self.data.total_opens as f64 / active_days as f64;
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

    fn persist_if_due(&mut self, force: bool) {
        if !self.dirty {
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
            let _ = rune::task::spawn("pica-save-usage-stats", move || {
                write_atomic(&path, &bytes);
            });
        }
    }
}

impl Drop for AppUsageTracker {
    fn drop(&mut self) {
        self.tick_activity(Instant::now(), true);
        self.persist_if_due(true);
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("json.tmp");
    if fs::write(&tmp, bytes).is_ok() {
        let _ = fs::rename(&tmp, path);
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

// -----------------------------------------------------------------------------
// Formatting helpers (locale-aware: 万字 in zh-CN, k words in en, human bytes)
// -----------------------------------------------------------------------------

/// Formats an integer with ASCII thousands separators (`123456` -> `"123,456"`).
#[must_use]
pub(crate) fn format_grouped(n: u64) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(bytes.len() + bytes.len() / 3);
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

/// Formats total word volume (`12.4 万字` in zh-CN when >= 10,000; `124.4k` in en).
#[must_use]
pub(crate) fn format_word_volume(words: u64) -> String {
    if crate::i18n::current_locale() == crate::i18n::SIMPLIFIED_CHINESE {
        if words >= 10_000 {
            let wan = words as f64 / 10_000.0;
            i18n_text(
                "stats.words_wan",
                &[("n".to_owned(), format!("{wan:.2}"))],
                &format!("{wan:.2} 万字"),
            )
        } else {
            i18n_text(
                "stats.words_exact",
                &[("n".to_owned(), format_grouped(words))],
                &format!("{} 字", format_grouped(words)),
            )
        }
    } else if words >= 10_000 {
        let k = words as f64 / 1_000.0;
        i18n_text(
            "stats.words_wan",
            &[("n".to_owned(), format!("{k:.1}"))],
            &format!("{k:.1}k words"),
        )
    } else {
        i18n_text(
            "stats.words_exact",
            &[("n".to_owned(), format_grouped(words))],
            &format!("{} words", format_grouped(words)),
        )
    }
}

/// Formats a byte count cleanly (`0 B`, `842 B`, `14.2 KB`, `42.8 MB`, `1.24 GB`).
#[must_use]
pub(crate) fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MB {
        format!("{:.1} KB", b / KB)
    } else if b < GB {
        format!("{:.1} MB", b / MB)
    } else {
        format!("{:.2} GB", b / GB)
    }
}

/// Formats reading or active duration cleanly (`< 1 min`, `8 min`, `2h 15m`).
#[must_use]
pub(crate) fn format_duration_human(seconds: u64) -> String {
    if seconds == 0 {
        return tr("stats.duration_zero");
    }
    if seconds < 60 {
        return tr("stats.duration_under_min");
    }
    let total_mins = seconds / 60;
    let hours = total_mins / 60;
    let mins = total_mins % 60;
    if hours == 0 {
        i18n_text(
            "stats.duration_mins",
            &[("m".to_owned(), mins.to_string())],
            &format!("{mins}m"),
        )
    } else if mins == 0 {
        i18n_text(
            "stats.duration_hours",
            &[("h".to_owned(), hours.to_string())],
            &format!("{hours}h"),
        )
    } else {
        i18n_text(
            "stats.duration_hours_mins",
            &[
                ("h".to_owned(), hours.to_string()),
                ("m".to_owned(), mins.to_string()),
            ],
            &format!("{hours}h {mins}m"),
        )
    }
}

/// Formats the concise bottom status bar word count readout.
#[must_use]
pub(crate) fn format_status_word_count(wc: ActiveDocWordCount, compact: bool) -> String {
    if let Some(sel) = wc.selected_words
        && sel > 0
    {
        return i18n_text(
            "status.word_count_selected",
            &[
                ("selected".to_owned(), format_grouped(sel as u64)),
                ("total".to_owned(), format_grouped(wc.total.words as u64)),
            ],
            &format!("{sel} / {} words", wc.total.words),
        );
    }
    let words_str = format_grouped(wc.total.words as u64);
    if compact || wc.total.words == 0 {
        return i18n_text(
            "status.word_count_short",
            &[("count".to_owned(), words_str)],
            &format!("{} words", wc.total.words),
        );
    }
    let read_str = format_duration_human(wc.total.reading_seconds);
    i18n_text(
        "status.word_count_with_read",
        &[
            ("count".to_owned(), words_str),
            ("read".to_owned(), read_str),
        ],
        &format!("{} words", wc.total.words),
    )
}

// -----------------------------------------------------------------------------
// Settings -> Statistics Dashboard View (calm, editorial, non-green, WCAG AA)
// -----------------------------------------------------------------------------

/// Renders the Settings → Statistics dashboard card (`settings-card-statistics`).
#[allow(clippy::too_many_lines)]
pub(crate) fn statistics_section_view<S: 'static>(
    snap: &UsageInsightsSnapshot,
    theme: WorkbenchTheme,
    on_refresh: impl Fn(&mut S) + 'static,
    on_gc_media: impl Fn(&mut S) + 'static,
    on_toggle_keep_originals: impl Fn(&mut S) + 'static,
    on_collect_media: impl Fn(&mut S) + 'static,
    on_clean_empty_dirs: impl Fn(&mut S) + 'static,
) -> El {
    let kit = theme.kit();
    let ws = snap.workspace.as_ref();

    // Header row with quiet Refresh control.
    let mut refresh_slot = row().shrink_by(0.0).items_center().gap(8.0);
    if snap.workspace_scanning {
        refresh_slot = refresh_slot
            .child(Spinner::new().size(13.0).build(&kit))
            .child(
                text(tr("stats.scanning"))
                    .font(theme.detail)
                    .color(theme.muted),
            );
    }
    refresh_slot = refresh_slot.child(
        Button::new(tr("stats.refresh"))
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Small)
            .on_press(on_refresh)
            .build(&kit)
            .key("stats-refresh-btn"),
    );

    let header = row()
        .w_full()
        .min_w(0.0)
        .items_start()
        .justify_between()
        .gap(12.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .child(
                    row()
                        .items_center()
                        .gap(6.0)
                        .child(icon(&ICON_STATS, 15.0).color(theme.accent))
                        .child(
                            text(tr("stats.section_title"))
                                .font(TextStyle::new(15.0, 620.0).lh(20.0))
                                .color(theme.ink),
                        ),
                )
                .child(
                    text(tr("stats.section_description"))
                        .font(theme.detail)
                        .color(theme.muted)
                        .wrap_anywhere(),
                ),
        )
        .child(refresh_slot);

    // 4 KPI Cards in 2×2 rows so cards stay crisp and never overflow 720px max width.
    let ws_lines = ws.map_or(0, |w| w.markdown_lines);
    let ws_md_files = ws.map_or(0, |w| w.markdown_files);
    let ws_words = ws.map_or(0, |w| w.markdown_words);
    let ws_read = ws.map_or(0, |w| w.reading_seconds);
    let ws_total_bytes = ws.map_or(0, |w| w.total_bytes);

    let kpi_lines = metric_card(
        "stats-kpi-lines",
        tr("stats.kpi_lines_title"),
        i18n_text(
            "stats.lines_value",
            &[(
                "n".to_owned(),
                format_grouped(snap.lifetime_lines_processed),
            )],
            &format!("{} lines", format_grouped(snap.lifetime_lines_processed)),
        ),
        i18n_text(
            "stats.kpi_lines_sub",
            &[
                ("ws_lines".to_owned(), format_grouped(ws_lines)),
                ("files".to_owned(), format_grouped(ws_md_files as u64)),
            ],
            &format!("{ws_lines} workspace lines · {ws_md_files} notes"),
        ),
        theme,
    );

    let kpi_words = metric_card(
        "stats-kpi-words",
        tr("stats.kpi_words_title"),
        format_word_volume(ws_words),
        i18n_text(
            "stats.kpi_words_sub",
            &[
                ("read".to_owned(), format_duration_human(ws_read)),
                (
                    "lifetime".to_owned(),
                    format_word_volume(snap.lifetime_words_processed),
                ),
            ],
            &format!("~{} read", format_duration_human(ws_read)),
        ),
        theme,
    );

    let kpi_usage = metric_card(
        "stats-kpi-usage",
        tr("stats.kpi_usage_title"),
        format_duration_human(snap.total_active_seconds),
        i18n_text(
            "stats.kpi_usage_sub",
            &[
                ("freq".to_owned(), format!("{:.1}", snap.avg_opens_per_day)),
                ("opens".to_owned(), format_grouped(snap.total_opens)),
                ("days".to_owned(), snap.active_days.to_string()),
            ],
            &format!(
                "{:.1}/day · {} opens",
                snap.avg_opens_per_day, snap.total_opens
            ),
        ),
        theme,
    );

    let kpi_size = metric_card(
        "stats-kpi-size",
        tr("stats.kpi_size_title"),
        format_bytes(ws_total_bytes),
        ws.map_or_else(
            || tr("stats.scanning"),
            |w| {
                i18n_text(
                    "stats.kpi_size_sub",
                    &[
                        ("md".to_owned(), format_bytes(w.markdown_bytes)),
                        ("media".to_owned(), format_bytes(w.media_bytes())),
                        ("git".to_owned(), format_bytes(w.git_bytes)),
                    ],
                    &format!(
                        "MD {} · Media {} · .git {}",
                        format_bytes(w.markdown_bytes),
                        format_bytes(w.media_bytes()),
                        format_bytes(w.git_bytes),
                    ),
                )
            },
        ),
        theme,
    );

    let kpi_grid = col()
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(10.0)
                .child(kpi_lines)
                .child(kpi_words),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(10.0)
                .child(kpi_usage)
                .child(kpi_size),
        );

    let mut content = col()
        .w_full()
        .min_w(0.0)
        .gap(16.0)
        .child(header)
        .child(kpi_grid);

    let scattered_present = ws
        .and_then(|w| w.scattered_media.as_ref())
        .is_some_and(MediaCollectPlan::has_cleanup_work);
    let mut vault_card_slot = ws.and_then(|w| {
        let scattered = w.scattered_media.as_ref().filter(|p| p.has_cleanup_work());
        if w.media_vault.is_some() || scattered.is_some() {
            let fallback_vault = MediaVaultReport {
                vault_dir: MANAGED_MEDIA_DIR.to_owned(),
                ..MediaVaultReport::default()
            };
            let vault_ref = w.media_vault.as_ref().unwrap_or(&fallback_vault);
            Some(media_vault_card(
                vault_ref,
                scattered,
                snap.media_gc_running,
                snap.media_collect_running,
                snap.media_collect_progress.as_ref(),
                snap.media_collect_keep_originals,
                theme,
                &kit,
                on_gc_media,
                on_toggle_keep_originals,
                on_collect_media,
            ))
        } else {
            None
        }
    });

    // When scattered media awaits consolidation, promote the Media Vault card
    // right below the KPI grid so clicking "Details" from the banner shows it
    // immediately above the fold without requiring manual scrolling.
    if scattered_present && let Some(card) = vault_card_slot.take() {
        content = content.child(card);
    }

    // Current Active Document Breakdown (if open)
    if let (Some(doc_name), Some(doc_stats)) = (&snap.active_doc_name, snap.active_doc_stats) {
        content = content.child(
            col()
                .key("stats-active-doc-card")
                .w_full()
                .min_w(0.0)
                .px(14.0)
                .py(12.0)
                .gap(8.0)
                .radius(8.0)
                .fill(theme.sunken)
                .border(1.0, theme.rule.alpha(0.75))
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .items_center()
                        .justify_between()
                        .gap(8.0)
                        .child(
                            text(tr("stats.active_doc_title"))
                                .font(TextStyle::new(12.0, 600.0).lh(16.0))
                                .color(theme.ink),
                        )
                        .child(
                            text(doc_name.clone())
                                .min_w(0.0)
                                .font(TextStyle::new(11.5, 420.0).lh(15.0).mono())
                                .color(theme.muted)
                                .truncate(),
                        ),
                )
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(10.0)
                        .child(inline_stat_pill(
                            tr("stats.doc_words"),
                            format_grouped(doc_stats.words as u64),
                            theme,
                        ))
                        .child(inline_stat_pill(
                            tr("stats.doc_chars"),
                            format_grouped(doc_stats.chars_no_ws as u64),
                            theme,
                        ))
                        .child(inline_stat_pill(
                            tr("stats.doc_lines"),
                            format_grouped(doc_stats.lines as u64),
                            theme,
                        ))
                        .child(inline_stat_pill(
                            tr("stats.doc_reading"),
                            format_duration_human(doc_stats.reading_seconds),
                            theme,
                        )),
                ),
        );
    }

    // 7-Day Daily Open Frequency Chart + Today summary
    content = content.child(daily_frequency_card(snap, theme));

    // Media Assets & Workspace Storage Breakdown
    if let Some(w) = ws {
        content = content.child(media_and_storage_card(w, theme));
        if let Some(card) = vault_card_slot.take() {
            content = content.child(card);
        }
        if let Some(empty_plan) = w.empty_dirs.as_ref() {
            content = content.child(empty_dirs_card(
                empty_plan,
                snap.empty_clean_running,
                theme,
                &kit,
                on_clean_empty_dirs,
            ));
        }
    }

    col()
        .key("settings-card-statistics")
        .w_full()
        .min_w(0.0)
        .max_w(720.0)
        .px(20.0)
        .py(16.0)
        .radius(10.0)
        .fill(theme.paper)
        .border(1.0, theme.rule)
        .child(content)
}

fn metric_card(
    key: &'static str,
    title: String,
    value: String,
    subtitle: String,
    theme: WorkbenchTheme,
) -> El {
    col()
        .key(key)
        .grow(1.0)
        .min_w(0.0)
        .px(14.0)
        .py(12.0)
        .gap(5.0)
        .radius(8.0)
        .fill(theme.sunken)
        .border(1.0, theme.rule.alpha(0.75))
        .child(
            text(title)
                .font(TextStyle::new(11.5, 500.0).lh(15.0))
                .color(theme.muted)
                .truncate(),
        )
        .child(
            text(value)
                .font(TextStyle::new(20.0, 640.0).lh(25.0).mono())
                .color(theme.ink)
                .truncate(),
        )
        .child(
            text(subtitle)
                .w_full()
                .min_w(0.0)
                .font(TextStyle::new(11.0, 420.0).lh(15.0))
                .color(theme.muted)
                .wrap_anywhere(),
        )
}

fn inline_stat_pill(label: String, value: String, theme: WorkbenchTheme) -> El {
    col()
        .grow(1.0)
        .min_w(0.0)
        .px(10.0)
        .py(7.0)
        .gap(2.0)
        .radius(6.0)
        .fill(theme.paper)
        .border(1.0, theme.rule.alpha(0.55))
        .child(
            text(label)
                .font(TextStyle::new(10.5, 460.0).lh(14.0))
                .color(theme.muted)
                .truncate(),
        )
        .child(
            text(value)
                .font(TextStyle::new(13.5, 600.0).lh(18.0).mono())
                .color(theme.ink)
                .truncate(),
        )
}

fn daily_frequency_card(snap: &UsageInsightsSnapshot, theme: WorkbenchTheme) -> El {
    let max_opens = snap
        .last_7_days
        .iter()
        .map(|d| d.opens)
        .max()
        .unwrap_or(1)
        .max(1);
    let max_bar_h = 54.0_f32;
    let mut bars = row().w_full().min_w(0.0).gap(8.0).items_end();
    for (idx, day) in snap.last_7_days.iter().enumerate() {
        let ratio = (day.opens as f32 / max_opens as f32).clamp(0.0, 1.0);
        let bar_h = if day.opens == 0 {
            3.0
        } else {
            (ratio * max_bar_h).max(8.0)
        };
        let fill = if day.opens == 0 {
            theme.rule.alpha(0.65)
        } else if day.is_today {
            theme.accent
        } else {
            theme.accent.alpha(if theme.dark { 0.56 } else { 0.48 })
        };
        bars = bars.child(
            col()
                .key(format!("stats-day-bar-{idx}"))
                .grow(1.0)
                .min_w(0.0)
                .items_center()
                .gap(4.0)
                .child(
                    text(day.opens.to_string())
                        .font(TextStyle::new(10.0, 500.0).lh(13.0).mono())
                        .color(if day.is_today {
                            theme.accent
                        } else {
                            theme.muted
                        }),
                )
                .child(
                    col()
                        .w_full()
                        .h(max_bar_h)
                        .justify_end()
                        .items_center()
                        .child(el().w(24.0).h(bar_h).radius(3.5).fill(fill)),
                )
                .child(
                    text(day.label.clone())
                        .font(
                            TextStyle::new(10.0, if day.is_today { 600.0 } else { 420.0 })
                                .lh(13.0)
                                .mono(),
                        )
                        .color(if day.is_today { theme.ink } else { theme.muted }),
                ),
        );
    }

    let today_summary = i18n_text(
        "stats.today_summary",
        &[
            ("opens".to_owned(), snap.today_opens.to_string()),
            (
                "duration".to_owned(),
                format_duration_human(snap.today_active_seconds),
            ),
        ],
        &format!(
            "Today: {} opens · {}",
            snap.today_opens,
            format_duration_human(snap.today_active_seconds)
        ),
    );

    col()
        .key("stats-frequency-card")
        .w_full()
        .min_w(0.0)
        .px(14.0)
        .py(12.0)
        .gap(10.0)
        .radius(8.0)
        .fill(theme.sunken)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    text(tr("stats.daily_frequency_title"))
                        .font(TextStyle::new(12.0, 600.0).lh(16.0))
                        .color(theme.ink),
                )
                .child(
                    text(today_summary)
                        .font(TextStyle::new(11.0, 440.0).lh(15.0))
                        .color(theme.muted)
                        .truncate(),
                ),
        )
        .child(bars)
}

fn media_and_storage_card(ws: &WorkspaceStats, theme: WorkbenchTheme) -> El {
    let media_tile = |key: &'static str, title: String, bucket: MediaBucket| -> El {
        col()
            .key(key)
            .grow(1.0)
            .min_w(0.0)
            .px(10.0)
            .py(8.0)
            .gap(2.0)
            .radius(6.0)
            .fill(theme.paper)
            .border(1.0, theme.rule.alpha(0.55))
            .child(
                text(title)
                    .font(TextStyle::new(11.0, 480.0).lh(14.0))
                    .color(theme.muted)
                    .truncate(),
            )
            .child(
                text(format_grouped(bucket.count as u64))
                    .font(TextStyle::new(15.0, 620.0).lh(20.0).mono())
                    .color(theme.ink)
                    .truncate(),
            )
            .child(
                text(format_bytes(bucket.bytes))
                    .font(TextStyle::new(10.5, 420.0).lh(14.0).mono())
                    .color(theme.muted)
                    .truncate(),
            )
    };

    // Proportional storage breakdown bar (Markdown / Media / Other / .git)
    let total = ws.total_bytes.max(1) as f32;
    let segments = [
        (
            tr("stats.storage_markdown"),
            ws.markdown_bytes,
            theme.accent,
        ),
        (tr("stats.storage_media"), ws.media_bytes(), theme.warning),
        (tr("stats.storage_other"), ws.other_bytes, theme.info),
        (
            tr("stats.storage_git"),
            ws.git_bytes,
            theme.muted.alpha(0.55),
        ),
    ];
    let mut bar_row = row()
        .w_full()
        .h(7.0)
        .radius(3.5)
        .clip_rounded(3.5)
        .fill(theme.rule.alpha(0.45));
    for (_, bytes, color) in &segments {
        if *bytes > 0 {
            let weight = (*bytes as f32 / total).max(0.015);
            bar_row = bar_row.child(el().grow(weight).h_full().fill(*color));
        }
    }

    let mut legend = row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .gap(12.0)
        .items_center();
    for (label, bytes, color) in segments {
        legend = legend.child(
            row()
                .shrink_by(0.0)
                .items_center()
                .gap(5.0)
                .child(el().size(7.0, 7.0).radius(3.5).fill(color))
                .child(
                    text(format!("{label} {}", format_bytes(bytes)))
                        .font(TextStyle::new(10.5, 440.0).lh(14.0).mono())
                        .color(theme.muted),
                ),
        );
    }

    let summary_text = i18n_text(
        "stats.media_summary",
        &[
            ("count".to_owned(), format_grouped(ws.media_count() as u64)),
            ("size".to_owned(), format_bytes(ws.media_bytes())),
        ],
        &format!(
            "{} files · {}",
            ws.media_count(),
            format_bytes(ws.media_bytes())
        ),
    );

    col()
        .key("stats-media-storage-card")
        .w_full()
        .min_w(0.0)
        .px(14.0)
        .py(12.0)
        .gap(10.0)
        .radius(8.0)
        .fill(theme.sunken)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    text(tr("stats.media_title"))
                        .font(TextStyle::new(12.0, 600.0).lh(16.0))
                        .color(theme.ink),
                )
                .child(
                    text(summary_text)
                        .font(TextStyle::new(11.0, 440.0).lh(15.0).mono())
                        .color(theme.muted),
                ),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(media_tile(
                    "stats-media-images",
                    tr("stats.media_images"),
                    ws.images,
                ))
                .child(media_tile(
                    "stats-media-videos",
                    tr("stats.media_videos"),
                    ws.videos,
                ))
                .child(media_tile(
                    "stats-media-audio",
                    tr("stats.media_audio"),
                    ws.audio,
                ))
                .child(media_tile(
                    "stats-media-pdfs",
                    tr("stats.media_pdfs"),
                    ws.pdfs,
                )),
        )
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .pt(4.0)
                .gap(6.0)
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .child(
                            text(tr("stats.workspace_storage_title"))
                                .font(TextStyle::new(11.5, 560.0).lh(15.0))
                                .color(theme.ink),
                        )
                        .child(
                            text(i18n_text(
                                "stats.total_files_size",
                                &[
                                    ("files".to_owned(), format_grouped(ws.total_files as u64)),
                                    ("size".to_owned(), format_bytes(ws.total_bytes)),
                                ],
                                &format!(
                                    "{} files · {}",
                                    ws.total_files,
                                    format_bytes(ws.total_bytes)
                                ),
                            ))
                            .font(TextStyle::new(11.0, 460.0).lh(15.0).mono())
                            .color(theme.muted),
                        ),
                )
                .child(bar_row)
                .child(legend),
        )
}

#[allow(clippy::too_many_arguments)]
fn media_vault_card<S: 'static>(
    vault: &MediaVaultReport,
    scattered: Option<&MediaCollectPlan>,
    gc_running: bool,
    collect_running: bool,
    collect_progress: Option<&CollectProgress>,
    keep_originals: bool,
    theme: WorkbenchTheme,
    kit: &rune_kit::Kit,
    on_gc_media: impl Fn(&mut S) + 'static,
    on_toggle_keep_originals: impl Fn(&mut S) + 'static,
    on_collect_media: impl Fn(&mut S) + 'static,
) -> El {
    let vault_tile = |key: &'static str, title: String, stats: VaultKindStats| -> El {
        let detail = i18n_text(
            "media_vault.kind_detail",
            &[
                ("linked".to_owned(), stats.referenced_count.to_string()),
                ("orphans".to_owned(), stats.orphan_count.to_string()),
                ("size".to_owned(), format_bytes(stats.total_bytes)),
            ],
            &format!(
                "{} linked · {} orphan · {}",
                stats.referenced_count,
                stats.orphan_count,
                format_bytes(stats.total_bytes)
            ),
        );
        col()
            .key(key)
            .grow(1.0)
            .min_w(0.0)
            .px(10.0)
            .py(8.0)
            .gap(3.0)
            .radius(6.0)
            .fill(theme.paper)
            .border(1.0, theme.rule.alpha(0.55))
            .child(
                text(title)
                    .font(TextStyle::new(11.0, 500.0).lh(14.0))
                    .color(theme.muted)
                    .truncate(),
            )
            .child(
                text(format_grouped(stats.total_count as u64))
                    .font(TextStyle::new(15.0, 620.0).lh(20.0).mono())
                    .color(theme.ink)
                    .truncate(),
            )
            .child(
                text(detail)
                    .font(TextStyle::new(10.5, 420.0).lh(14.0))
                    .color(if stats.orphan_count > 0 {
                        theme.warning
                    } else {
                        theme.muted
                    })
                    .wrap_anywhere(),
            )
    };

    let summary = i18n_text(
        "media_vault.summary",
        &[
            ("total".to_owned(), vault.total_assets.to_string()),
            ("referenced".to_owned(), vault.referenced_assets.to_string()),
            ("orphans".to_owned(), vault.orphan_assets.to_string()),
        ],
        &format!(
            "{} tracked · {} linked · {} orphan",
            vault.total_assets, vault.referenced_assets, vault.orphan_assets
        ),
    );

    let status_line = if vault.orphan_assets == 0 {
        text(tr("media_vault.all_clean"))
            .font(theme.detail)
            .color(theme.saved)
            .wrap_anywhere()
    } else {
        text(i18n_text(
            "media_vault.orphans_reclaimable",
            &[
                ("count".to_owned(), vault.orphan_assets.to_string()),
                ("size".to_owned(), format_bytes(vault.orphan_bytes)),
            ],
            &format!(
                "{} unreferenced ({})",
                vault.orphan_assets,
                format_bytes(vault.orphan_bytes)
            ),
        ))
        .font(theme.detail)
        .color(theme.warning)
        .wrap_anywhere()
    };

    let gc_label = if gc_running {
        tr("media_vault.gc_running")
    } else {
        tr("media_vault.gc_button")
    };

    let mut card = col()
        .key("stats-media-vault-card")
        .w_full()
        .min_w(0.0)
        .px(14.0)
        .py(12.0)
        .gap(10.0)
        .radius(8.0)
        .fill(theme.sunken)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    row()
                        .items_center()
                        .gap(6.0)
                        .child(
                            text(tr("media_vault.title"))
                                .font(TextStyle::new(12.0, 600.0).lh(16.0))
                                .color(theme.ink),
                        )
                        .child(
                            text(vault.vault_dir.clone())
                                .font(TextStyle::new(11.0, 440.0).lh(15.0).mono())
                                .color(theme.muted),
                        ),
                )
                .child(
                    text(summary)
                        .font(TextStyle::new(11.0, 440.0).lh(15.0).mono())
                        .color(theme.muted),
                ),
        )
        .child(
            text(tr("media_vault.subtitle"))
                .w_full()
                .min_w(0.0)
                .font(TextStyle::new(11.0, 420.0).lh(15.5))
                .color(theme.muted)
                .wrap_anywhere(),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(vault_tile(
                    "stats-vault-images",
                    tr("media_vault.kind_images"),
                    vault.images,
                ))
                .child(vault_tile(
                    "stats-vault-audio",
                    tr("media_vault.kind_audio"),
                    vault.audio,
                ))
                .child(vault_tile(
                    "stats-vault-video",
                    tr("media_vault.kind_video"),
                    vault.video,
                )),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .justify_between()
                .gap(10.0)
                .child(status_line.grow(1.0).min_w(0.0))
                .child(
                    Button::new(gc_label)
                        .variant(if vault.orphan_assets > 0 {
                            ButtonVariant::Submit
                        } else {
                            ButtonVariant::Outline
                        })
                        .control_size(ControlSize::Small)
                        .disabled(gc_running || vault.orphan_assets == 0)
                        .on_press(on_gc_media)
                        .build(kit)
                        .key("stats-media-vault-gc-btn"),
                ),
        );

    if let Some(plan) = scattered {
        let (collect_summary, breakdown) = if plan.total_files == 0
            && !plan.legacy_asset_dirs.is_empty()
        {
            let dirs_sample = plan
                .legacy_asset_dirs
                .iter()
                .take(3)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            (
                i18n_text(
                    "media_vault.collect_summary_legacy_dirs",
                    &[
                        ("dirs".to_owned(), plan.legacy_asset_dirs.len().to_string()),
                        (
                            "files".to_owned(),
                            plan.unreferenced_asset_files.to_string(),
                        ),
                    ],
                    &format!(
                        "{} legacy folders · {} leftover files",
                        plan.legacy_asset_dirs.len(),
                        plan.unreferenced_asset_files,
                    ),
                ),
                i18n_text(
                    "media_vault.collect_breakdown_legacy_dirs",
                    &[
                        ("dirs".to_owned(), dirs_sample.clone()),
                        (
                            "files".to_owned(),
                            plan.unreferenced_asset_files.to_string(),
                        ),
                    ],
                    &format!(
                        "Found leftover media folders ({dirs_sample}) with {} unreferenced files that can be safely moved to Trash and removed.",
                        plan.unreferenced_asset_files,
                    ),
                ),
            )
        } else {
            (
                i18n_text(
                    "media_vault.collect_summary",
                    &[
                        ("files".to_owned(), plan.total_files.to_string()),
                        ("notes".to_owned(), plan.affected_notes.len().to_string()),
                        ("size".to_owned(), format_bytes(plan.total_bytes)),
                    ],
                    &format!(
                        "{} files · {} notes · {}",
                        plan.total_files,
                        plan.affected_notes.len(),
                        format_bytes(plan.total_bytes)
                    ),
                ),
                i18n_text(
                    "media_vault.collect_breakdown",
                    &[
                        ("images".to_owned(), plan.images.to_string()),
                        ("audio".to_owned(), plan.audio.to_string()),
                        ("video".to_owned(), plan.video.to_string()),
                    ],
                    &format!(
                        "Found scattered media ({} images · {} audio · {} video).",
                        plan.images, plan.audio, plan.video
                    ),
                ),
            )
        };
        let mode_label = if keep_originals {
            tr("media_vault.collect_keep_originals")
        } else {
            tr("media_vault.collect_trash_originals")
        };
        let btn_label = if collect_running {
            tr("media_vault.collect_running")
        } else {
            tr("media_vault.collect_button")
        };
        let mut collect_box = col()
            .key("stats-media-collect-card")
            .w_full()
            .min_w(0.0)
            .px(12.0)
            .py(10.0)
            .gap(8.0)
            .radius(6.0)
            .fill(theme.paper)
            .border(
                1.0,
                theme.accent.alpha(if theme.dark { 0.34 } else { 0.28 }),
            )
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .child(
                        text(tr("media_vault.collect_title"))
                            .font(TextStyle::new(11.5, 600.0).lh(15.0))
                            .color(theme.ink),
                    )
                    .child(
                        text(collect_summary)
                            .font(TextStyle::new(10.5, 460.0).lh(14.0).mono())
                            .color(theme.accent),
                    ),
            )
            .child(
                text(breakdown)
                    .w_full()
                    .min_w(0.0)
                    .font(TextStyle::new(11.0, 420.0).lh(15.5))
                    .color(theme.muted)
                    .wrap_anywhere(),
            );
        if let Some(progress) = collect_progress {
            collect_box = collect_box.child(collect_progress_bar(progress, theme));
        }
        collect_box = collect_box.child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    Button::new(mode_label)
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .disabled(collect_running)
                        .on_press(on_toggle_keep_originals)
                        .build(kit)
                        .key("stats-media-keep-originals-toggle"),
                )
                .child(
                    Button::new(btn_label)
                        .variant(ButtonVariant::Submit)
                        .control_size(ControlSize::Small)
                        .disabled(collect_running)
                        .on_press(on_collect_media)
                        .build(kit)
                        .key("stats-media-collect-btn"),
                ),
        );
        card = card.child(collect_box);
    }

    card
}

fn empty_dirs_card<S: 'static>(
    plan: &EmptyDirsPlan,
    running: bool,
    theme: WorkbenchTheme,
    kit: &rune_kit::Kit,
    on_clean_empty_dirs: impl Fn(&mut S) + 'static,
) -> El {
    let count = plan.empty_dirs.len();
    let count_badge = if count == 0 {
        tr("workspace_clean.status_clean")
    } else {
        i18n_text(
            "workspace_clean.count_badge",
            &[("count".to_owned(), count.to_string())],
            &format!("{count} empty folders"),
        )
    };
    let description = if count == 0 {
        tr("workspace_clean.all_clean")
    } else {
        let sample = plan
            .top_level_empty_dirs
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        i18n_text(
            "workspace_clean.found_summary",
            &[
                ("count".to_owned(), count.to_string()),
                ("sample".to_owned(), sample.clone()),
            ],
            &format!(
                "Found {count} empty folders ({sample}), including folders containing only OS metadata (.DS_Store)."
            ),
        )
    };
    let btn_label = if running {
        tr("workspace_clean.cleaning")
    } else {
        tr("workspace_clean.button")
    };

    col()
        .key("stats-empty-dirs-card")
        .w_full()
        .min_w(0.0)
        .px(14.0)
        .py(12.0)
        .gap(10.0)
        .radius(8.0)
        .fill(theme.sunken)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    text(tr("workspace_clean.title"))
                        .font(TextStyle::new(12.0, 560.0).lh(16.0))
                        .color(theme.ink),
                )
                .child(
                    text(count_badge)
                        .font(TextStyle::new(11.0, 460.0).lh(15.0).mono())
                        .color(if count > 0 { theme.accent } else { theme.muted }),
                ),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .justify_between()
                .gap(12.0)
                .child(
                    text(description)
                        .grow(1.0)
                        .min_w(0.0)
                        .font(TextStyle::new(11.0, 420.0).lh(15.5))
                        .color(theme.muted)
                        .wrap_anywhere(),
                )
                .child(
                    Button::new(btn_label)
                        .variant(if count > 0 {
                            ButtonVariant::Submit
                        } else {
                            ButtonVariant::Outline
                        })
                        .control_size(ControlSize::Small)
                        .disabled(running || count == 0)
                        .on_press(on_clean_empty_dirs)
                        .build(kit)
                        .key("stats-clean-empty-dirs-btn"),
                ),
        )
}

/// Formats a live [`CollectProgress`] phase into a localized status string.
#[must_use]
pub(crate) fn format_collect_progress(progress: &CollectProgress) -> String {
    match progress {
        CollectProgress::Scanning {
            done_notes,
            total_notes,
        } => i18n_text(
            "media_vault.progress_scanning",
            &[
                ("done".to_owned(), done_notes.to_string()),
                ("total".to_owned(), total_notes.to_string()),
            ],
            &format!("Scanning notes ({done_notes}/{total_notes})…"),
        ),
        CollectProgress::Importing {
            done_files,
            total_files,
            deduplicated,
            current_file,
        } => {
            let short_name = current_file.rsplit('/').next().unwrap_or(current_file);
            i18n_text(
                "media_vault.progress_importing",
                &[
                    ("done".to_owned(), done_files.to_string()),
                    ("total".to_owned(), total_files.to_string()),
                    ("dedup".to_owned(), deduplicated.to_string()),
                    ("file".to_owned(), short_name.to_owned()),
                ],
                &format!(
                    "Consolidating media ({done_files}/{total_files}, {deduplicated} dedup): {short_name}"
                ),
            )
        }
        CollectProgress::Rewriting {
            done_notes,
            total_notes,
        } => i18n_text(
            "media_vault.progress_rewriting",
            &[
                ("done".to_owned(), done_notes.to_string()),
                ("total".to_owned(), total_notes.to_string()),
            ],
            &format!("Rewriting Markdown links ({done_notes}/{total_notes})…"),
        ),
        CollectProgress::Cleaning {
            done_files,
            total_files,
        } => i18n_text(
            "media_vault.progress_cleaning",
            &[
                ("done".to_owned(), done_files.to_string()),
                ("total".to_owned(), total_files.to_string()),
            ],
            &format!("Cleaning original files ({done_files}/{total_files})…"),
        ),
    }
}

/// Renders a crisp matte horizontal progress bar + localized stage readout for
/// an active media consolidation job.
#[must_use]
pub(crate) fn collect_progress_bar(progress: &CollectProgress, theme: WorkbenchTheme) -> El {
    let frac = progress.fraction().clamp(0.03, 1.0);
    let pct = (progress.fraction() * 100.0).round() as u32;
    let mut track = row()
        .w_full()
        .h(4.0)
        .radius(2.0)
        .clip_rounded(2.0)
        .fill(theme.rule.alpha(0.45))
        .child(el().grow(frac).h_full().fill(theme.accent));
    if frac < 0.995 {
        track = track.child(el().grow(1.0 - frac).h_full());
    }
    col()
        .key("media-collect-progress")
        .w_full()
        .min_w(0.0)
        .gap(5.0)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    text(format_collect_progress(progress))
                        .grow(1.0)
                        .min_w(0.0)
                        .font(TextStyle::new(11.0, 440.0).lh(15.0))
                        .color(theme.ink)
                        .truncate(),
                )
                .child(
                    text(format!("{pct}%"))
                        .font(TextStyle::new(10.5, 560.0).lh(14.0).mono())
                        .color(theme.accent),
                ),
        )
        .child(track)
}

/// Renders a quiet clickable word-count chip for the bottom status bar.
pub(crate) fn status_word_count_chip<S: 'static>(
    key: &'static str,
    wc: ActiveDocWordCount,
    compact: bool,
    theme: WorkbenchTheme,
    on_press: impl Fn(&mut S, &mut rune::Tx) + 'static,
) -> El {
    let label = format_status_word_count(wc, compact);
    let tip = i18n_text(
        "status.word_count_tooltip",
        &[
            ("words".to_owned(), format_grouped(wc.total.words as u64)),
            (
                "chars".to_owned(),
                format_grouped(wc.total.chars_no_ws as u64),
            ),
            ("lines".to_owned(), format_grouped(wc.total.lines as u64)),
            (
                "read".to_owned(),
                format_duration_human(wc.total.reading_seconds),
            ),
        ],
        &format!(
            "{} words · {} chars · {} lines",
            wc.total.words, wc.total.chars_no_ws, wc.total.lines
        ),
    );
    row()
        .key(key)
        .role("button")
        .label(tip.clone())
        .help(tip)
        .focusable(true)
        .h(20.0)
        .px(6.0)
        .gap(4.0)
        .items_center()
        .radius(4.0)
        .cursor(Cursor::Pointer)
        .hover(theme.hover)
        .on_press_tx(on_press)
        .child(
            text(label)
                .font(TextStyle::new(11.5, 420.0).lh(15.0))
                .color(theme.muted.alpha(0.86))
                .a11y_hidden(),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_cjk_english_and_mixed_text_accurately() {
        let empty = count_text_stats("");
        assert_eq!(empty.words, 0);
        assert_eq!(empty.lines, 0);
        assert_eq!(empty.reading_seconds, 0);

        // "你好世界" (4 CJK) + "Pica" (1) + "2026" (1) = 6 words
        let mixed = count_text_stats("你好世界 Pica 2026\n第二行 hello-world");
        // Line 1: 你 好 世 界 Pica 2026 -> 6
        // Line 2: 第 二 行 hello world -> 5 (total 11)
        assert_eq!(mixed.words, 11);
        assert_eq!(mixed.lines, 2);
        assert!(mixed.reading_seconds > 0);
        assert_eq!(reading_seconds_for_words(600), 120);
    }

    #[test]
    fn scans_workspace_markdown_media_and_git_size() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::write(root.join("a.md"), "# 标题\n\n第一段中文正文。\n").unwrap();
        fs::create_dir_all(root.join("assets")).unwrap();
        fs::write(root.join("assets/pic.png"), vec![0_u8; 2048]).unwrap();
        fs::write(root.join("assets/demo.mp4"), vec![0_u8; 4096]).unwrap();
        fs::write(root.join("assets/voice.mp3"), vec![0_u8; 1024]).unwrap();
        fs::write(root.join("assets/paper.pdf"), vec![0_u8; 3072]).unwrap();
        fs::create_dir_all(root.join(".git/objects")).unwrap();
        fs::write(root.join(".git/objects/pack"), vec![0_u8; 8192]).unwrap();
        // Ignored cache dir must not inflate workspace stats
        fs::create_dir_all(root.join(".pica-cache")).unwrap();
        fs::write(root.join(".pica-cache/tmp.bin"), vec![0_u8; 99999]).unwrap();

        let stats = scan_workspace_stats(root);
        assert_eq!(stats.markdown_files, 1);
        assert_eq!(stats.markdown_lines, 3);
        assert_eq!(stats.markdown_words, 9); // 标 题 第 一 段 中 文 正 文
        assert_eq!(stats.images.count, 1);
        assert_eq!(stats.images.bytes, 2048);
        assert_eq!(stats.videos.count, 1);
        assert_eq!(stats.videos.bytes, 4096);
        assert_eq!(stats.audio.count, 1);
        assert_eq!(stats.audio.bytes, 1024);
        assert_eq!(stats.pdfs.count, 1);
        assert_eq!(stats.pdfs.bytes, 3072);
        assert_eq!(stats.git_bytes, 8192);
        assert_eq!(
            stats.total_bytes,
            stats.markdown_bytes + 2048 + 4096 + 1024 + 3072 + 8192
        );
    }

    #[test]
    fn tracker_persists_opens_edits_and_highwater_marks() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("usage_stats.json");
        let ws = tmp.path().join("notes");
        fs::create_dir(&ws).unwrap();

        {
            let mut t = AppUsageTracker::load_at(file.clone());
            t.record_edit_delta(42, 310);
            t.record_workspace_scan(
                &ws,
                &WorkspaceStats {
                    markdown_lines: 500,
                    markdown_words: 12_500,
                    ..WorkspaceStats::default()
                },
            );
            t.persist_if_due(true);
        }

        // Reopen: total_opens increments to 2, lifetime processed lines preserved!
        let t2 = AppUsageTracker::load_at(file);
        let snap = t2.snapshot(None, false, false, false, false, None, false, None, None);
        assert_eq!(snap.total_opens, 2);
        assert_eq!(snap.today_opens, 2);
        assert_eq!(snap.active_days, 1);
        assert_eq!(snap.lifetime_lines_processed, 542);
        assert_eq!(snap.lifetime_words_processed, 12_810);
        assert_eq!(snap.last_7_days.len(), 7);
        assert_eq!(snap.last_7_days.last().unwrap().opens, 2);
    }

    #[test]
    fn streaming_rope_stats_match_string_stats_across_chunks() {
        for sample in [
            "",
            "single line",
            "# 中文标题\n\nHello Pica 2026! 第二段🙂\n",
            "no trailing newline\nsecond line 中文 words",
        ] {
            let rope = pica_buffer::Rope::from(sample);
            assert_eq!(
                count_rope_stats(&rope),
                count_text_stats(sample),
                "{sample:?}"
            );
        }
        let multi_chunk = "# 章节\n\nHere is a multi-chunk document 混合统计 test.\n".repeat(400);
        let rope = pica_buffer::Rope::from(multi_chunk.as_str());
        assert_eq!(count_rope_stats(&rope), count_text_stats(&multi_chunk));
    }
}
