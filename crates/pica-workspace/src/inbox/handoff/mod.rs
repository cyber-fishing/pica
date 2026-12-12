//! Crash-safe `Plan → Commit → Source Cleanup` Workspace handoff engine for
//! Quick Note Inbox items and standalone Markdown files.

mod cleanup;
mod commit;
mod io;
mod paths;
mod plan;

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::asset::{AssetKind, AssetOrigin};
use crate::path::WorkspacePath;

pub use self::commit::{
    commit_note_handoff, commit_note_handoff_with_hooks, handoff_note_to_workspace,
    handoff_note_to_workspace_with_hooks, migrate_note_to_workspace_with_options,
};
pub use self::plan::plan_note_handoff;

#[cfg(unix)]
const NEW_FILE_MODE: u32 = 0o644;

/// How target filename collisions are handled during Workspace handoff.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetCollisionPolicy {
    /// Atomically append `-2`, `-3`, ... (bounded) when the desired target
    /// filename already exists, returning the actual final target path.
    #[default]
    AutoSuffix,
    /// Fail with [`crate::error::WorkspaceError::AlreadyExists`] if the exact target path
    /// already exists.
    FailIfExists,
}

/// Options for [`plan_note_handoff`], [`handoff_note_to_workspace`], and
/// [`handoff_note_to_workspace_with_hooks`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoteHandoffOptions {
    /// Source root directory (e.g. Inbox directory or Single-File parent directory).
    pub source_root: PathBuf,
    /// Workspace-relative path of the source Markdown note inside `source_root`.
    pub source_rel: String,
    /// Optional in-memory Markdown override instead of reading `source_rel` from disk.
    pub markdown_override: Option<String>,
    /// Target Workspace root directory.
    pub target_root: PathBuf,
    /// Optional relative subdirectory inside `target_root` (`""` = workspace root).
    pub target_dir: String,
    /// Desired destination filename (e.g. `"Architecture Notes.md"` or `"Architecture Notes"`).
    pub desired_filename: String,
    /// Collision resolution policy for the destination note filename.
    pub collision_policy: TargetCollisionPolicy,
    /// Whether to remove the source Markdown note after target commit succeeds.
    pub remove_source: bool,
    /// Whether to GC newly-orphaned assets inside `source_root/.pica-assets/`
    /// after source removal.
    pub clean_source_vault: bool,
}

/// Summary returned by [`migrate_note_to_workspace_with_options`],
/// [`handoff_note_to_workspace`], and [`commit_note_handoff`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteMigrationReport {
    /// Final workspace-relative path written inside the target workspace.
    pub target_rel_path: String,
    /// Absolute filesystem path written inside the target workspace.
    pub target_abs_path: PathBuf,
    /// Number of referenced media files (images/audio/video) newly imported into target `.pica-assets/`.
    pub migrated_media: usize,
    /// Number of media files deduplicated against hashes already in target `.pica-assets/`.
    pub deduplicated_media: usize,
    /// Number of generic local file attachments (PDFs, etc.) newly imported into target `.pica-assets/files/`.
    #[serde(default)]
    pub migrated_files: usize,
    /// Number of generic local file attachments deduplicated against hashes already in target `.pica-assets/files/`.
    #[serde(default)]
    pub deduplicated_files: usize,
    /// Number of Markdown/HTML links rewritten to target relative paths.
    pub rewritten_links: usize,
    /// Number of orphaned vault assets cleaned from the source Inbox after removal.
    pub cleaned_source_orphans: usize,
    /// Whether the original source note was removed after successful migration.
    pub removed_source: bool,
    /// Explicit warning when target commit succeeded but post-commit source cleanup
    /// (source note removal or source orphan GC) encountered an error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_cleanup_warning: Option<String>,
}

/// Category of a preflight issue that blocks Workspace handoff before any disk
/// mutation occurs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandoffBlockingIssueKind {
    /// Local reference points to a file that does not exist on disk.
    MissingLocalFile,
    /// Local reference escapes the source root via `..` traversal or symlink.
    EscapesSourceRoot,
    /// Local reference points to a directory or non-regular file.
    NotAFile,
    /// Local reference is a corrupt/invalid media file, exceeds its size cap,
    /// or collides on short content hash with different bytes in the target vault.
    InvalidAsset,
    /// Local reference could not be read from disk.
    UnreadableAsset,
    /// Local reference points to another Markdown note in a different workspace
    /// that would become a broken link upon single-note handoff.
    UnsupportedLocalReference,
}

/// One preflight issue discovered during [`plan_note_handoff`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffBlockingIssue {
    /// Structured kind of the blocking issue.
    pub kind: HandoffBlockingIssueKind,
    /// Original link destination text as written in the source note.
    pub destination: String,
    /// Human-readable diagnostic explanation.
    pub message: String,
}

/// One validated local media or file attachment planned for handoff into target
/// `.pica-assets/{images,audio,video,files}/`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedHandoffResource {
    /// Source workspace-relative path of the primary source file.
    pub source_rel: String,
    /// Canonical absolute path of the primary source file on disk.
    pub source_abs: PathBuf,
    /// Categorized managed vault kind (`image`, `audio`, `video`, or `file`).
    pub kind: AssetKind,
    /// Full lowercase SHA-256 hex digest of the file's bytes.
    pub sha256: String,
    /// Target workspace-relative path inside `.pica-assets/`.
    pub target_vault_rel: String,
    /// Exact byte size on disk.
    pub bytes: u64,
    /// Pixel dimensions for decoded raster images, if applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<(u32, u32)>,
    /// Whether an identical content-addressed file already existed in target
    /// `.pica-assets/` during planning.
    pub target_already_exists: bool,
    /// Whether the source file resided inside `source_root/.pica-assets/`.
    pub from_source_vault: bool,
    /// Preserved provenance origin resolved from the source ledger or inferred.
    pub origin: AssetOrigin,
    /// Preserved original human filename, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_name: Option<String>,
    /// Preserved import timestamp (Unix seconds).
    pub imported_at_secs: u64,
    /// Preserved published public/CDN URLs from the source ledger.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub public_urls: BTreeMap<String, String>,
    /// Additional distinct source files in the same note that hashed to this
    /// exact same content-addressed target asset.
    #[serde(default)]
    pub extra_duplicate_sources: usize,
}

/// Execution stages of the crash-safe Workspace handoff pipeline
/// (`Commit Assets → Commit Ledger → Commit Target Note → Cleanup Source`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HandoffStage {
    /// About to copy a non-deduplicated asset into target `.pica-assets/`.
    CopyAsset {
        /// Target workspace-relative destination path of the asset.
        target_rel: String,
        /// Zero-based index of the asset in [`NoteHandoffPlan::resources`].
        index: usize,
    },
    /// About to atomically persist target `.pica-assets/ledger.json`.
    CommitLedger,
    /// About to atomically create the rewritten target Markdown note.
    CommitTargetNote {
        /// Candidate target workspace-relative path being written.
        target_rel: String,
    },
    /// About to delete the source Inbox note (only after target commit succeeded).
    DeleteSourceNote,
    /// About to garbage-collect newly-orphaned assets from source `.pica-assets/`.
    CleanupSourceOrphans,
}

/// Optional lifecycle callback invoked immediately before each mutating stage
/// of [`commit_note_handoff_with_hooks`] / [`handoff_note_to_workspace_with_hooks`].
///
/// Returning `Err(io::Error)` aborts that stage deterministically, allowing
/// callers to observe progress, cancel in flight, or inject stage faults in tests.
pub type HandoffStageHook<'a> = &'a dyn Fn(&HandoffStage) -> Result<(), std::io::Error>;

#[derive(Clone, Debug, PartialEq, Eq)]
enum RewriteTarget {
    VaultAsset(WorkspacePath),
    SameWorkspacePath(WorkspacePath),
    SelfNote,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PlannedSpanRewrite {
    byte_range: std::ops::Range<usize>,
    target: RewriteTarget,
    suffix: String,
}

/// Side-effect-free validated plan produced by [`plan_note_handoff`].
///
/// Planning reads the source note and probes/hashes every referenced local
/// resource without modifying any files in either the source or target workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoteHandoffPlan {
    /// Canonical source root directory.
    pub source_root: PathBuf,
    /// Normalized source note relative path inside `source_root`.
    pub source_rel: String,
    /// Canonical absolute path of the source note on disk.
    pub source_abs: PathBuf,
    /// Target workspace root directory (canonicalized when already existing).
    pub target_root: PathBuf,
    /// Normalized target subdirectory inside `target_root` (`""` for root).
    pub target_dir: String,
    /// Desired target filename stem (without extension).
    pub desired_stem: String,
    /// Desired target filename extension (`"md"` or `"markdown"`).
    pub desired_extension: String,
    /// Initial non-colliding workspace-relative target path selected during planning.
    pub initial_target_rel: String,
    /// Collision handling policy applied during commit.
    pub collision_policy: TargetCollisionPolicy,
    /// Whether the source Markdown file started with a UTF-8 BOM (`\xEF\xBB\xBF`).
    pub has_bom: bool,
    /// Unique local assets planned for copy or deduplication into target `.pica-assets/`.
    pub resources: Vec<PlannedHandoffResource>,
    /// Number of destination spans that will be rewritten in the target note.
    pub planned_rewrites: usize,
    /// Preflight blocking issues; commit is refused whenever this list is non-empty.
    pub blocking_issues: Vec<HandoffBlockingIssue>,
    initial_attempt: u32,
    source_text: String,
    source_base: Option<crate::RecoveryBase>,
    span_rewrites: Vec<PlannedSpanRewrite>,
    source_vault_asset_rels: BTreeMap<String, String>,
    remove_source: bool,
    clean_source_vault: bool,
}

impl NoteHandoffPlan {
    /// Check that the source on disk is still the baseline of the editor
    /// buffer being moved, including for unsaved edits.
    #[must_use]
    pub fn matches_document(
        &self,
        workspace: &crate::WorkspaceSession,
        id: crate::DocumentId,
    ) -> bool {
        let Some(open) = workspace.registry.get(id) else {
            return false;
        };
        let loaded = open.fingerprint.recovery_base();
        self.source_root == workspace.root()
            && self.source_rel == open.path.as_str()
            && self
                .source_base
                .is_some_and(|base| base.len == loaded.len && base.checksum == loaded.checksum)
    }

    /// Returns `true` when preflight found zero blocking issues and the plan is
    /// safe to commit.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.blocking_issues.is_empty()
    }
}
