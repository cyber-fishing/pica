//! Lossless CST Media Consolidation: collects scattered images, audio, and video
//! referenced by Markdown notes into the unified categorized media vault
//! (`.pica-assets/{images,audio,video}/`), records unique SHA-256 provenance in
//! `ledger.json`, rewrites every referencing note cleanly via CST byte spans,
//! and safely trashes (or keeps) the original scattered files.
//!
//! Zero regex: walks `pica_markdown::SyntaxTree` directly, skipping code fences,
//! indented code blocks, and inline code spans.

mod execute;
mod finalize;
mod plan;

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub use self::execute::{collect_scattered_media, collect_scattered_media_with_progress};
pub use self::finalize::finalize_collected_originals_with_protected;
pub use self::plan::plan_media_collection;
use super::kind::AssetKind;
use crate::path::WorkspacePath;

/// Live stage-by-stage progress emitted during [`collect_scattered_media_with_progress`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CollectProgress {
    /// Walking Markdown CSTs to locate scattered media references.
    Scanning {
        /// Number of notes scanned so far.
        done_notes: usize,
        /// Total Markdown notes to inspect.
        total_notes: usize,
    },
    /// Hashing, deduplicating, and copying scattered media into `.pica-assets/`.
    Importing {
        /// Number of media files processed so far.
        done_files: usize,
        /// Total distinct scattered media files to consolidate.
        total_files: usize,
        /// Number of files deduplicated against existing vault hashes so far.
        deduplicated: usize,
        /// Workspace-relative path of the file currently being processed.
        current_file: String,
    },
    /// Losslessly rewriting Markdown/HTML link destination spans.
    Rewriting {
        /// Number of notes rewritten so far.
        done_notes: usize,
        /// Total notes requiring link updates.
        total_notes: usize,
    },
    /// Moving processed originals to Trash (or removing) and pruning empty folders.
    Cleaning {
        /// Number of original files cleaned so far.
        done_files: usize,
        /// Total eligible original files to dispose.
        total_files: usize,
    },
}

impl CollectProgress {
    /// Smooth monotonic completion ratio in `0.0..=1.0` for UI progress bars.
    #[must_use]
    pub fn fraction(&self) -> f32 {
        let ratio = |done: usize, total: usize| -> f32 {
            if total == 0 {
                1.0
            } else {
                (done as f32 / total as f32).clamp(0.0, 1.0)
            }
        };
        match *self {
            Self::Scanning {
                done_notes,
                total_notes,
            } => 0.18 * ratio(done_notes, total_notes),
            Self::Importing {
                done_files,
                total_files,
                ..
            } => 0.18 + 0.58 * ratio(done_files, total_files),
            Self::Rewriting {
                done_notes,
                total_notes,
            } => 0.76 + 0.16 * ratio(done_notes, total_notes),
            Self::Cleaning {
                done_files,
                total_files,
            } => 0.92 + 0.08 * ratio(done_files, total_files),
        }
    }
}

/// What to do with original scattered media files after they have been safely
/// imported into `.pica-assets/` and all referencing notes have been updated.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CollectDisposition {
    /// Move collected originals into the OS Trash / Recycle Bin (recommended, reversible).
    #[default]
    TrashOriginals,
    /// Leave original scattered files untouched on disk (copy-only migration).
    KeepOriginals,
    /// Permanently remove collected originals after every referencing note succeeds.
    RemoveOriginals,
}

/// One scattered media file found outside the managed media vault.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScatteredMediaItem {
    /// Normalized workspace-relative path of the scattered file (e.g. `"ch01/fig.png"`).
    pub source_path: String,
    /// Content-probed media category (`image`, `audio`, or `video`).
    pub kind: AssetKind,
    /// File size on disk in bytes.
    pub bytes: u64,
    /// Sorted workspace-relative Markdown note paths referencing this file.
    pub referenced_by: Vec<String>,
}

/// Read-only preview returned by [`plan_media_collection`] before mutating anything.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaCollectPlan {
    /// Target managed vault directory (e.g. `".pica-assets"`).
    pub vault_dir: String,
    /// Total distinct scattered media files eligible for consolidation.
    pub total_files: usize,
    /// Total byte size across all scattered media files.
    pub total_bytes: u64,
    /// Number of scattered images.
    pub images: usize,
    /// Number of scattered audio files.
    pub audio: usize,
    /// Number of scattered video files.
    pub video: usize,
    /// Sorted list of Markdown notes whose links will be rewritten.
    pub affected_notes: Vec<String>,
    /// Detailed per-file consolidation preview.
    pub items: Vec<ScatteredMediaItem>,
    /// Legacy media-only directories (e.g. `assets/`, `images/`, `*.assets/`)
    /// that contain only media files and/or OS junk and can be removed cleanly.
    #[serde(default)]
    pub legacy_asset_dirs: Vec<String>,
    /// Unreferenced leftover media files inside `legacy_asset_dirs` that will
    /// be moved to Trash / removed alongside those legacy directories.
    #[serde(default)]
    pub unreferenced_asset_files: usize,
}

impl MediaCollectPlan {
    /// True when no referenced scattered media exists outside the managed vault.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.total_files == 0
    }

    /// True when either referenced scattered media or leftover pure-media legacy
    /// asset directories (e.g. `assets/` with `.DS_Store` or unreferenced images)
    /// can be consolidated or cleaned up.
    #[must_use]
    pub fn has_cleanup_work(&self) -> bool {
        self.total_files > 0 || !self.legacy_asset_dirs.is_empty()
    }
}

/// Updated content for a Markdown document that is currently open in the editor,
/// returned so the desktop host applies it through a single undoable transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewrittenOpenNote {
    /// Workspace-relative path of the open Markdown document.
    pub path: WorkspacePath,
    /// Exact original snapshot text that was analyzed (for conflict check before apply).
    pub expected_original: String,
    /// Losslessly rewritten Markdown text pointing into `.pica-assets/{images,audio,video}/`.
    pub updated_text: String,
    /// Number of link/embed destinations rewritten in this document.
    pub rewritten_links: usize,
    /// Workspace-relative paths of scattered media originals referenced by this note.
    pub source_paths: Vec<String>,
}

/// Result returned by [`collect_scattered_media`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaCollectReport {
    /// Whether this run only previewed consolidation without modifying disk.
    pub dry_run: bool,
    /// Disposition applied to original scattered files.
    pub disposition: CollectDisposition,
    /// Total distinct scattered source files consolidated into the vault.
    pub collected_files: usize,
    /// Number of scattered files whose SHA-256 content already existed in the vault.
    pub deduplicated_files: usize,
    /// Total bytes across all consolidated source files.
    pub total_bytes: u64,
    /// Number of Markdown notes rewritten (closed + open).
    pub rewritten_notes: usize,
    /// Total link/embed destinations rewritten across all notes.
    pub rewritten_links: usize,
    /// Number of original scattered files moved to Trash or removed.
    pub cleaned_originals: usize,
    /// Number of newly emptied old media directories removed.
    pub removed_empty_dirs: usize,
    /// Count of images consolidated.
    pub images: usize,
    /// Count of audio clips consolidated.
    pub audio: usize,
    /// Count of video clips consolidated.
    pub video: usize,
    /// Non-fatal warnings or files that could not be processed.
    pub warnings: Vec<String>,
    /// Rewritten texts for currently open editor buffers (applied via `DocumentSession`
    /// transaction by the desktop host; skipped in JSON serialization).
    #[serde(skip)]
    pub updated_open_notes: Vec<RewrittenOpenNote>,
    /// Originals referenced by at least one open editor buffer whose cleanup is
    /// deferred until the desktop host applies every referencing open-note transaction
    /// and calls [`finalize_collected_originals_with_protected`].
    #[serde(skip)]
    pub pending_open_originals: Vec<String>,
    /// Copy locations and their content digests, retained until deferred cleanup.
    #[serde(skip)]
    pub(super) copies: BTreeMap<String, (WorkspacePath, String)>,
}

pub(super) enum NoteSource {
    Open(String),
    /// Exact disk bytes, including a possible UTF-8 BOM, at analysis time.
    Disk([u8; 32]),
}

pub(super) struct AnalyzedNote {
    pub(super) path: WorkspacePath,
    pub(super) source: NoteSource,
    /// `(byte_range, target_source_rel_path, suffix)`
    pub(super) hits: Vec<(Range<usize>, String, String)>,
}

pub(super) struct AnalyzedWorkspace {
    pub(super) root: PathBuf,
    pub(super) vault_prefix: String,
    pub(super) plan: MediaCollectPlan,
    /// `source_rel_path -> (canonical_real_path, AssetKind, bytes, stored_extension)`
    pub(super) sources: BTreeMap<String, (PathBuf, AssetKind, u64, &'static str)>,
    pub(super) notes: Vec<AnalyzedNote>,
    /// Source relative paths still referenced by `.gitignore`d or hidden notes that were not
    /// rewritten in `notes`, so their original files stay intact on disk.
    pub(super) protected_by_hidden_notes: Vec<String>,
}
