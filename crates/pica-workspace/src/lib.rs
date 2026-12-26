//! Folder workspace engine for Pica.
//!
//! Owns the single-instance document registry, the `.gitignore`-aware file tree,
//! cross-file search, sandboxed paths and atomic file I/O.
//! See `docs/mcp-server.zh-CN.md` §2. This crate must never depend on `gpui`.

mod artifact;
mod asset;
mod atomic;
mod catalog;
mod changes;
mod cleanup;
mod diagnostics;
mod diagnostics_cache;
mod diagnostics_scan;
mod disk;
mod embedded;
mod error;
mod file_link;
mod files;
mod folder_view_rules;
mod fuzzy;
mod glossary;
mod import;
mod inbox;
mod index;
pub mod link_scan;
mod media;
mod media_files;
mod path;
mod publish_state;
mod recovery;
mod registry;
mod rename;
mod resource;
mod resources;
mod resources_targets;
mod sandbox;
mod save;
mod scan;
mod search;
mod session;
pub mod sidecar;
mod site_config;
mod site_visibility;
mod snapshot;
mod staged_open;
mod text_stats;
mod tree;
pub mod uri;
mod visibility;
mod watch;

pub use artifact::{
    ARTIFACT_ID_MAX_BYTES, ARTIFACT_LEDGER_FILE, ARTIFACT_LEDGER_VERSION, ARTIFACTS_SUBDIR,
    ArtifactDiff, ArtifactLedger, ArtifactRecord, ArtifactRecordInput, ArtifactRevision,
    ArtifactStore, ArtifactValidationIssue, ArtifactValidationIssueKind, ArtifactValidationReport,
    compute_artifact_diff, inspect_artifact_metadata, resolve_artifact_target_path,
    validate_artifact_id, validate_artifact_markdown,
};
pub use asset::{
    AssetError, AssetImportMeta, AssetKind, AssetLedger, AssetOrigin, AssetProvenance, AssetStore,
    CollectDisposition, CollectProgress, DEFAULT_AUTO_GC_GRACE_SECS, ImportHooks,
    MAX_ASSET_DIMENSION, MAX_AUDIO_BYTES, MAX_FILE_BYTES, MAX_IMAGE_BYTES, MAX_VIDEO_BYTES,
    MEDIA_LEDGER_FILE, MediaCollectPlan, MediaCollectReport, MediaGcReport, MediaVaultReport,
    RewrittenOpenNote, ScatteredMediaItem, StoredAsset, VaultAssetStatus, VaultKindStats,
    collect_scattered_media, collect_scattered_media_with_progress,
    finalize_collected_originals_with_protected, gc_media_vault, is_importable_media_path,
    media_gc_due, plan_media_collection, scan_media_vault,
};
pub use catalog::{CATALOG_FILE_NAME, FileStamp, WorkspaceCatalog};
pub use changes::FileChanges;
pub use cleanup::{
    EmptyDirsPlan, EmptyDirsReport, OrphanedSidecarPlan, OrphanedSidecarReport,
    clean_orphaned_sidecars, prune_empty_dirs, scan_empty_dirs, scan_orphaned_sidecars,
};
pub use diagnostics::{
    PreparedSafeFix, WorkspaceDiagnosticFile, WorkspaceDiagnosticReport,
    WorkspaceDiagnosticsCancel, WorkspaceDiagnosticsSnapshot, WorkspaceFixError,
    WorkspaceFixFileResult, WorkspaceFixOutcome, WorkspaceFixReport, safe_workspace_fix_edits,
};
pub use diagnostics_cache::{WorkspaceDiagnosticsCache, WorkspaceDiagnosticsCacheStats};
pub use disk::DiskState;
pub use error::WorkspaceError;
pub use folder_view_rules::FolderViewRules;
pub use fuzzy::{FuzzyMatch, RankedPath, fuzzy_match, rank_paths, rank_paths_cancellable};
pub use glossary::{
    GLOSSARY_VAULT_DIR, GlossaryFilter, GlossaryRecord, GlossaryScope, GlossarySort,
    GlossaryUpsert, GlossaryVault, GlossaryWriteResult, LEGACY_GLOSSARY_FILE,
    is_glossary_vault_rel, render_term_markdown, term_slug,
};
pub use import::{ImportOutcome, ImportPlan, ImportRequest, MAX_IMPORT_BYTES, MAX_IMPORT_ENTRIES};
pub use inbox::{
    CreatedInboxNote, DEFAULT_MAX_NAME_ATTEMPTS, HandoffBlockingIssue, HandoffBlockingIssueKind,
    HandoffStage, HandoffStageHook, InboxNoteEntry, MarkdownSummary, NoteHandoffOptions,
    NoteHandoffPlan, NoteMigrationReport, PendingNoteSync, PlannedHandoffResource,
    TargetCollisionPolicy, commit_note_handoff, commit_note_handoff_with_hooks,
    create_quick_note_file, create_quick_note_file_at, default_inbox_dir,
    extract_markdown_headings, extract_markdown_preview, extract_markdown_summary,
    extract_markdown_title, handoff_note_to_workspace, handoff_note_to_workspace_with_hooks,
    list_inbox_notes, list_inbox_notes_cancellable, markdown_preview_prefix,
    migrate_note_to_workspace_with_options, next_quick_note_filename, plan_note_handoff,
    reserve_quick_note, resolve_inbox_dir, suggest_note_filename, unique_target_rel_path,
};
pub use index::{IndexedDocument, LinkStatus, WorkspaceIndex, WorkspaceLink};
pub use media::{MediaProbeError, MediaProber, ResolvedMedia, sniff_image_header};
pub use media_files::MediaFiles;
pub use path::{WorkspacePath, markdown_name_parts};
pub use publish_state::{MAX_PUBLISH_STATE_BYTES, PUBLISH_STATE_DIR, PUBLISH_STATE_FILE};
pub use recovery::{
    RECOVERY_VERSION, RecoveryBase, RecoveryDraft, RecoveryEntry, RecoveryError, RecoveryIndex,
    RecoveryReport, RecoverySnapshot, RecoveryStore, RecoveryWarning,
};
pub use rename::{ReferenceResult, ReferenceUpdate, RenameReferences, RenameReport};
pub use resource::{
    BinaryReason, ClassifiedResource, MAX_RESOURCE_TEXT_BYTES, ResourceClass, ResourceClassifier,
};
pub use resources::{AnalysisSnapshot, AsyncDiagnostics};
pub use save::{SaveOutcome, SavePlan, SaveReceipt};
pub use scan::{ScanCancel, ScanProgress};
pub use search::{SearchCancel, SearchHit, SearchQuery, SearchResults};
pub use session::{
    DocumentId, EntryKind, FileLister, LINT_CONFIG_FILE, TreeEntry, WorkspaceConfig,
    WorkspaceSession,
};
pub use sidecar::{
    AnchorMatch, BlockPresentation, BookmarkRecord, COMMENTS_FILE_VERSION, CellMerge, CommentReply,
    CommentStatus, CommentThread, DocumentCommentsFile, DocumentFingerprints,
    DocumentPresentationRecord, FoldBlockKind, FoldFingerprint, HlcClock, HlcStamp, LwwEntry,
    LwwValue, META_SHARD_VERSION, MetaShardFile, NewCommentInput, NewReplyInput, PresentationIndex,
    PruneStalePresentationReport, ResolvedBlockPresentation, ResolvedBookmark,
    ResolvedCommentThread, ResolvedDocumentPresentation, ResolvedDocumentSidecar,
    ResolvedTablePresentation, SELECTOR_CONTEXT_CHARS, SHARD_COUNT, SIDECAR_COMMENTS_DIR,
    SIDECAR_META_DIR, SidecarError, SidecarStore, SidecarWorkspaceMode, TableFingerprint,
    TablePresentation, TextQuoteSelector, build_line_bookmark_record,
    compute_document_fingerprints, compute_document_fingerprints_from_tree,
    compute_document_fingerprints_with_rules, document_comments_hash, fnv1a_64, fnv1a_64_hex,
    is_sidecar_rel, relocate_selector, resolve_bookmarks, resolve_presentation, sha1_digest,
    sha1_hex, shard_file_name, shard_index,
};
pub use site_config::{SITE_CONFIG_FILE, SiteConfigSnapshot};
pub use site_visibility::{
    HiddenBy, PageVisibility, SiteConfigError, SiteVisibility, front_matter_visibility,
    page_front_matter_visibility, page_hidden_by_front_matter,
};
pub use snapshot::WorkspaceSnapshot;
pub use staged_open::{LoadedDocument, OpenStart, StagedOpen};
pub use text_stats::{TextStats, TextStatsScanner, count_rope_stats, count_text_stats};
/// The reserved directory for rebuildable workspace-local Pica artifacts.
pub const WORKSPACE_CACHE_DIR: &str = ".pica-cache";
/// The unified hidden workspace vault for managed media (`images/`, `audio/`, `video/` + `ledger.json`).
pub const MANAGED_MEDIA_DIR: &str = ".pica-assets";

/// Returns `true` when `path` resides inside the unified managed media vault (`.pica-assets`).
#[must_use]
pub fn is_managed_media_path(path: &WorkspacePath) -> bool {
    path.components()
        .next()
        .is_some_and(|head| head.eq_ignore_ascii_case(MANAGED_MEDIA_DIR))
}

/// Returns `true` when normalized workspace-relative string `rel` resides inside `.pica-assets`.
#[must_use]
pub fn is_managed_media_rel(rel: &str) -> bool {
    let head = rel.split('/').next().unwrap_or("");
    head.eq_ignore_ascii_case(MANAGED_MEDIA_DIR)
}

#[cfg(test)]
mod coverage_tests;

pub use watch::{FileWatchUpdate, WatchWaker};
