//! Streaming CJK + Latin document text statistics, workspace corpus scanning,
//! and locale-aware number/duration formatting helpers.

use std::fs;
use std::path::{Path, PathBuf};

mod index;
pub(crate) use index::DocWordStatsCache;
use pica_workspace::{
    EmptyDirsPlan, FileStamp, MANAGED_MEDIA_DIR, MediaCollectPlan, MediaVaultReport, TextStats,
    TextStatsScanner, WorkspaceCatalog, WorkspaceConfig, plan_media_collection, scan_empty_dirs,
    scan_media_vault,
};

use crate::i18n::{tr, tr_fmt};
pub(crate) use crate::ui_kit::format_bytes;

/// Standard editorial reading speed in CJK/mixed words per minute.
pub(crate) const WORDS_PER_MINUTE: u64 = 300;
/// Hard cap on visited directory entries during one workspace scan.
const MAX_SCAN_ENTRIES: usize = 120_000;
/// Maximum Markdown file size (8 MiB) read for line/word counting during scan.
const MAX_SCAN_MD_BYTES: u64 = 8 * 1024 * 1024;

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

impl From<TextStats> for DocumentTextStats {
    fn from(stats: TextStats) -> Self {
        Self {
            words: stats.words,
            chars_no_ws: stats.chars_no_ws,
            lines: stats.lines,
            reading_seconds: reading_seconds_for_words(stats.words as u64),
        }
    }
}

/// Counts CJK + Latin editorial words, non-whitespace chars, lines, and reading time.
#[cfg(test)]
#[must_use]
pub(crate) fn count_text_stats(text: &str) -> DocumentTextStats {
    pica_workspace::count_text_stats(text).into()
}

/// Zero-allocation streaming CJK + Latin word, character, line, and reading-time
/// counter directly over [`pica_buffer::Rope::chunks`].
#[cfg(test)]
#[must_use]
pub(crate) fn count_rope_stats(rope: &pica_buffer::Rope) -> DocumentTextStats {
    pica_workspace::count_rope_stats(rope).into()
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

/// Count and total disk bytes for one media asset family.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct MediaBucket {
    pub count: usize,
    pub bytes: u64,
}

/// Aggregated Markdown note volume for one top-level workspace directory
/// (`name == ""` denotes `.md`/`.markdown` files directly in the workspace root).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct DirectoryNoteStats {
    pub name: String,
    pub notes: usize,
    pub lines: u64,
    pub words: u64,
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
    pub directory_notes: Vec<DirectoryNoteStats>,
    pub images: MediaBucket,
    pub videos: MediaBucket,
    pub audio: MediaBucket,
    pub pdfs: MediaBucket,
    pub git_bytes: u64,
    pub other_bytes: u64,
    pub total_bytes: u64,
    pub total_files: usize,
    pub truncated: bool,
    /// Incomplete volume and unavailable root must never appear as a valid zero.
    pub unavailable: bool,
    pub unreadable_entries: usize,
    pub skipped_notes: usize,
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
    let mut dir_buckets: std::collections::BTreeMap<String, DirectoryNoteStats> =
        std::collections::BTreeMap::new();
    let mut md_work: Vec<(PathBuf, String, String, Option<FileStamp>)> = Vec::new();
    let mut stack: Vec<(PathBuf, String, bool, Option<String>)> =
        vec![(root.to_path_buf(), String::new(), false, None)];

    while let Some((dir, rel_dir, inside_git, top_dir)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            if dir == root {
                stats.unavailable = true;
                return stats;
            }
            stats.unreadable_entries += 1;
            continue;
        };
        for entry in entries {
            let Ok(entry) = entry else {
                stats.unreadable_entries += 1;
                continue;
            };
            visited += 1;
            if visited > MAX_SCAN_ENTRIES {
                stats.truncated = true;
                break;
            }
            let Ok(ft) = entry.file_type() else {
                stats.unreadable_entries += 1;
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let path = entry.path();
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            let rel_path = if rel_dir.is_empty() {
                name_str.clone().into_owned()
            } else {
                format!("{rel_dir}/{name_str}")
            };
            if ft.is_dir() {
                if name_str == ".git" {
                    stack.push((path, rel_path, true, None));
                } else if !inside_git
                    && matches!(name_str.as_ref(), "target" | "node_modules" | ".pica-cache")
                {
                    // Skip ephemeral build/cache folders when measuring notes & media,
                    // while still measuring real repository & `.git` footprint cleanly.
                    continue;
                } else {
                    let next_top = top_dir.clone().or_else(|| Some(name_str.into_owned()));
                    stack.push((path, rel_path, inside_git, next_top));
                }
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                stats.unreadable_entries += 1;
                continue;
            };
            let len = meta.len();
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
                    let bucket_name = top_dir.as_deref().unwrap_or("");
                    let bucket = dir_buckets
                        .entry(bucket_name.to_owned())
                        .or_insert_with(|| DirectoryNoteStats {
                            name: bucket_name.to_owned(),
                            ..DirectoryNoteStats::default()
                        });
                    bucket.notes += 1;
                    bucket.bytes = bucket.bytes.saturating_add(len);
                    if len <= MAX_SCAN_MD_BYTES {
                        md_work.push((
                            path,
                            rel_path,
                            bucket_name.to_owned(),
                            FileStamp::from_metadata(&meta),
                        ));
                    } else {
                        stats.skipped_notes += 1;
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

    let catalog = WorkspaceCatalog::open(root);
    let mut misses: Vec<(PathBuf, String, String, Option<FileStamp>)> = Vec::new();
    let mut apply_doc = |bucket_name: &str, doc: Option<TextStats>| {
        if let Some(doc) = doc {
            let doc: DocumentTextStats = doc.into();
            stats.markdown_lines = stats.markdown_lines.saturating_add(doc.lines as u64);
            stats.markdown_words = stats.markdown_words.saturating_add(doc.words as u64);
            stats.markdown_chars = stats.markdown_chars.saturating_add(doc.chars_no_ws as u64);
            if let Some(bucket) = dir_buckets.get_mut(bucket_name) {
                bucket.lines = bucket.lines.saturating_add(doc.lines as u64);
                bucket.words = bucket.words.saturating_add(doc.words as u64);
            }
        } else {
            stats.skipped_notes += 1;
        }
    };
    for (path, rel_path, bucket_name, stamp) in md_work {
        if let Some(st) = stamp
            && let Some(cached) = catalog.get_text_stats(&rel_path, st)
        {
            apply_doc(&bucket_name, Some(cached));
        } else {
            misses.push((path, rel_path, bucket_name, stamp));
        }
    }
    let mut catalog_updates: Vec<(String, FileStamp, TextStats)> = Vec::new();
    if misses.len() <= 8 {
        for (path, rel_path, bucket_name, stamp) in &misses {
            let doc = fs::read_to_string(path)
                .ok()
                .map(|t| pica_workspace::count_text_stats(&t));
            if let (Some(st), Some(d)) = (stamp, doc) {
                catalog_updates.push((rel_path.clone(), *st, d));
            }
            apply_doc(bucket_name, doc);
        }
    } else {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let workers = std::thread::available_parallelism()
            .map_or(4, std::num::NonZeroUsize::get)
            .clamp(1, 8)
            .min(misses.len());
        let next_idx = AtomicUsize::new(0);
        let parts = std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(workers);
            for _ in 0..workers {
                let next_idx = &next_idx;
                let misses = &misses;
                handles.push(scope.spawn(move || {
                    let mut local = Vec::new();
                    loop {
                        let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                        let Some((path, rel_path, bucket_name, stamp)) = misses.get(idx) else {
                            break;
                        };
                        let doc = fs::read_to_string(path)
                            .ok()
                            .map(|t| pica_workspace::count_text_stats(&t));
                        local.push((rel_path.as_str(), bucket_name.as_str(), *stamp, doc));
                    }
                    local
                }));
            }
            handles
                .into_iter()
                .filter_map(|h| h.join().ok())
                .collect::<Vec<_>>()
        });
        for part in parts {
            for (rel_path, bucket_name, stamp, doc) in part {
                if let (Some(st), Some(d)) = (stamp, doc) {
                    catalog_updates.push((rel_path.to_owned(), st, d));
                }
                apply_doc(bucket_name, doc);
            }
        }
    }
    catalog.upsert_text_stats(catalog_updates);

    stats.directory_notes = dir_buckets.into_values().collect();
    stats.directory_notes.sort_by(|a, b| {
        b.lines
            .cmp(&a.lines)
            .then_with(|| b.notes.cmp(&a.notes))
            .then_with(|| a.name.cmp(&b.name))
    });
    stats.reading_seconds = reading_seconds_for_words(stats.markdown_words);
    let (vault_res, scattered_res, empty_res) = std::thread::scope(|scope| {
        let vault_job = scope.spawn(|| {
            scan_media_vault(root, &WorkspaceConfig::default(), MANAGED_MEDIA_DIR, &[]).ok()
        });
        let scattered_job = scope.spawn(|| {
            plan_media_collection(root, &WorkspaceConfig::default(), MANAGED_MEDIA_DIR, &[]).ok()
        });
        let empty_job = scope.spawn(|| scan_empty_dirs(root).ok());
        (
            vault_job.join().ok().flatten(),
            scattered_job.join().ok().flatten(),
            empty_job.join().ok().flatten(),
        )
    });
    stats.media_vault = vault_res;
    stats.scattered_media = scattered_res;
    // The UI uses aggregate counters and a few folder names. Do not retain
    // per-asset provenance and potentially thousands of backreferences.
    if let Some(vault) = &mut stats.media_vault {
        vault.items = Vec::new();
    }
    if let Some(plan) = &mut stats.scattered_media {
        plan.items = Vec::new();
    }
    stats.empty_dirs = empty_res;
    stats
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

/// Formats compact line count for the donut center (`8,420`, `18.4 万`, `184.2k`).
#[must_use]
pub(crate) fn format_compact_lines(lines: u64) -> String {
    if lines < 10_000 {
        format_grouped(lines)
    } else if crate::i18n::current_locale() == crate::i18n::SIMPLIFIED_CHINESE {
        let wan = lines as f64 / 10_000.0;
        tr_fmt!("stats.dir_lines_wan", n => format!("{wan:.1}"))
    } else {
        let k = lines as f64 / 1_000.0;
        tr_fmt!("stats.dir_lines_wan", n => format!("{k:.1}"))
    }
}

/// Formats total word volume (`12.4 万字` in zh-CN when >= 10,000; `124.4k` in en).
#[must_use]
pub(crate) fn format_word_volume(words: u64) -> String {
    if crate::i18n::current_locale() == crate::i18n::SIMPLIFIED_CHINESE {
        if words >= 10_000 {
            let wan = words as f64 / 10_000.0;
            tr_fmt!("stats.words_wan", n => format!("{wan:.2}"))
        } else {
            tr_fmt!("stats.words_exact", n => format_grouped(words))
        }
    } else if words >= 10_000 {
        let k = words as f64 / 1_000.0;
        tr_fmt!("stats.words_wan", n => format!("{k:.1}"))
    } else {
        tr_fmt!("stats.words_exact", n => format_grouped(words))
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
        tr_fmt!("stats.duration_mins", m => mins)
    } else if mins == 0 {
        tr_fmt!("stats.duration_hours", h => hours)
    } else {
        tr_fmt!("stats.duration_hours_mins", h => hours, m => mins)
    }
}

/// Formats the concise bottom status bar word count readout.
#[must_use]
pub(crate) fn format_status_word_count(wc: ActiveDocWordCount, compact: bool) -> String {
    if let Some(sel) = wc.selected_words
        && sel > 0
    {
        return tr_fmt!("status.word_count_selected", selected => format_grouped(sel as u64), total => format_grouped(wc.total.words as u64));
    }
    let words_str = format_grouped(wc.total.words as u64);
    if compact || wc.total.words == 0 {
        return tr_fmt!("status.word_count_short", count => words_str);
    }
    let read_str = format_duration_human(wc.total.reading_seconds);
    tr_fmt!("status.word_count_with_read", count => words_str, read => read_str)
}
