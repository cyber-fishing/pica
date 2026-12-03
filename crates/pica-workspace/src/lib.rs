//! Folder workspace engine for Pica.
//!
//! Owns the single-instance document registry, the `.gitignore`-aware file tree,
//! cross-file search, sandboxed paths and atomic file I/O.
//! See `docs/mcp-server.zh-CN.md` §2. This crate must never depend on `gpui`.

mod asset;
mod atomic;
mod changes;
mod diagnostics;
mod disk;
mod embedded;
mod error;
mod file_link;
mod files;
mod folder_view_rules;
mod fuzzy;
mod import;
mod index;
mod media;
mod media_files;
mod path;
mod publish_state;
mod recovery;
mod registry;
mod rename;
mod resource;
mod resources;
mod sandbox;
mod save;
mod scan;
mod search;
mod session;
mod site_config;
mod site_visibility;
mod snapshot;
mod staged_open;
mod tree;
pub mod uri;
mod visibility;
mod watch;

pub use asset::{
    AssetError, AssetKind, AssetStore, ImportHooks, MAX_ASSET_DIMENSION, MAX_AUDIO_BYTES,
    MAX_IMAGE_BYTES, MAX_VIDEO_BYTES, StoredAsset, is_importable_media_path,
};
pub use changes::FileChanges;
pub use diagnostics::{
    PreparedSafeFix, WorkspaceDiagnosticFile, WorkspaceDiagnosticReport,
    WorkspaceDiagnosticsCancel, WorkspaceDiagnosticsSnapshot, WorkspaceFixError,
    WorkspaceFixFileResult, WorkspaceFixOutcome, WorkspaceFixReport, safe_workspace_fix_edits,
};
pub use disk::DiskState;
pub use error::WorkspaceError;
pub use folder_view_rules::FolderViewRules;
pub use fuzzy::{FuzzyMatch, RankedPath, fuzzy_match, rank_paths, rank_paths_cancellable};
pub use import::{ImportOutcome, ImportPlan, ImportRequest, MAX_IMPORT_BYTES, MAX_IMPORT_ENTRIES};
pub use index::{IndexedDocument, LinkStatus, WorkspaceIndex, WorkspaceLink};
pub use media::{MediaProbeError, MediaProber, ResolvedMedia};
pub use media_files::MediaFiles;
pub use path::{WorkspacePath, markdown_name_parts};
pub use publish_state::{MAX_PUBLISH_STATE_BYTES, PUBLISH_STATE_DIR, PUBLISH_STATE_FILE};
pub use recovery::{
    RECOVERY_VERSION, RecoveryBase, RecoveryDraft, RecoveryError, RecoveryReport, RecoveryStore,
    RecoveryWarning,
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
pub use site_config::{SITE_CONFIG_FILE, SiteConfigSnapshot};
pub use site_visibility::{
    HiddenBy, PageVisibility, SiteConfigError, SiteVisibility, front_matter_visibility,
    page_front_matter_visibility, page_hidden_by_front_matter,
};
pub use snapshot::WorkspaceSnapshot;
pub use staged_open::{LoadedDocument, OpenStart, StagedOpen};
/// The reserved directory for rebuildable workspace-local Pica artifacts.
pub const WORKSPACE_CACHE_DIR: &str = ".pica-cache";

pub use watch::FileWatchUpdate;
