//! Crash-safe `Plan → Commit → Source Cleanup` Workspace handoff engine for
//! Quick Note Inbox items and standalone Markdown files.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use pica_buffer::{BufferMetadata, LineEnding, Rope};
use pica_markdown::{DialectFlags, SyntaxTree};
use pica_media::{Container, MediaKind, decode_raster, probe_reader};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tempfile::Builder;

use super::{DEFAULT_MAX_NAME_ATTEMPTS, format_numbered_filename};
use crate::asset::{
    AssetKind, AssetLedger, AssetOrigin, AssetProvenance, MEDIA_LEDGER_FILE,
    is_importable_media_path, ledger_lock, now_unix_secs, sanitize_generic_extension,
    stored_extension,
};
use crate::error::WorkspaceError;
use crate::link_scan::{
    DestinationSpan, apply_span_replacements, collect_destination_spans, resolve_local_wp,
    split_local_destination,
};
use crate::path::{WorkspacePath, markdown_name_parts};
use crate::session::WorkspaceConfig;
use crate::uri::{decode_link_component_lossy, encode_markdown_path};
use crate::{MANAGED_MEDIA_DIR, atomic, sandbox};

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
    /// Fail with [`WorkspaceError::AlreadyExists`] if the exact target path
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
    span_rewrites: Vec<PlannedSpanRewrite>,
    source_vault_asset_rels: BTreeSet<String>,
    remove_source: bool,
    clean_source_vault: bool,
}

impl NoteHandoffPlan {
    /// Returns `true` when preflight found zero blocking issues and the plan is
    /// safe to commit.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.blocking_issues.is_empty()
    }
}

/// Builds a side-effect-free [`NoteHandoffPlan`] by walking the lossless
/// `pica-markdown` CST via [`crate::link_scan::collect_destination_spans`],
/// classifying and hashing every referenced local resource, and surfacing any
/// preflight blockers before touching disk.
///
/// # Errors
///
/// Returns [`WorkspaceError`] if source/target paths or UTF-8 decoding are
/// invalid, or if the target path already exists under
/// [`TargetCollisionPolicy::FailIfExists`] (or exhausts bounded suffixes under
/// [`TargetCollisionPolicy::AutoSuffix`]).
pub fn plan_note_handoff(options: &NoteHandoffOptions) -> Result<NoteHandoffPlan, WorkspaceError> {
    let canonical_source_root = std::fs::canonicalize(&options.source_root)
        .map_err(|source| WorkspaceError::from_io(&options.source_root, source))?;
    let source_wp = sandbox::resolve(&canonical_source_root, &options.source_rel)?;
    let source_abs = sandbox::check_real(
        &canonical_source_root,
        &source_wp,
        Path::new(source_wp.as_str()),
    )?;
    if options.markdown_override.is_none() {
        match std::fs::metadata(&source_abs) {
            Ok(meta) if meta.is_file() => {}
            Ok(_) => return Err(WorkspaceError::NotAFile { path: source_abs }),
            Err(source) => return Err(WorkspaceError::from_io(&source_abs, source)),
        }
    }

    let (target_root_resolved, target_root_exists) = match std::fs::metadata(&options.target_root) {
        Ok(meta) if meta.is_dir() => (
            std::fs::canonicalize(&options.target_root)
                .map_err(|source| WorkspaceError::from_io(&options.target_root, source))?,
            true,
        ),
        Ok(_) => {
            return Err(WorkspaceError::InvalidPath {
                path: options.target_root.clone(),
                reason: "target workspace root is not a directory",
            });
        }
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => {
            (options.target_root.clone(), false)
        }
        Err(source) => return Err(WorkspaceError::from_io(&options.target_root, source)),
    };

    let target_dir = normalize_target_dir(&options.target_dir)?;
    let (desired_stem, desired_extension) = split_target_filename(&options.desired_filename)?;

    let (initial_target_rel, initial_attempt) = select_initial_target_rel(
        &target_root_resolved,
        target_root_exists,
        &target_dir,
        &desired_stem,
        &desired_extension,
        options.collision_policy,
    )?;

    let same_workspace = target_root_exists && canonical_source_root == target_root_resolved;

    // Decode source note losslessly, remembering UTF-8 BOM while keeping CRLF/LF verbatim.
    let (has_bom, source_text) = match &options.markdown_override {
        Some(text) => match text.strip_prefix('\u{FEFF}') {
            Some(stripped) => (true, stripped.to_owned()),
            None => (false, text.clone()),
        },
        None => {
            let raw_bytes = std::fs::read(&source_abs)
                .map_err(|source| WorkspaceError::from_io(&source_abs, source))?;
            let (rope, meta) =
                BufferMetadata::decode(&raw_bytes).map_err(|source| WorkspaceError::Decode {
                    path: source_abs.clone(),
                    source,
                })?;
            (meta.has_bom, rope.to_string())
        }
    };

    // Walk lossless CST via `pica-workspace::link_scan` (zero hand-rolled Markdown scanners).
    let rope = Rope::from(source_text.as_str());
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let mut spans: Vec<DestinationSpan> = Vec::new();
    collect_destination_spans(&tree, &rope, &source_text, &mut spans);

    let source_ledger = AssetLedger::load(&canonical_source_root.join(MANAGED_MEDIA_DIR));
    let mut resources: Vec<PlannedHandoffResource> = Vec::new();
    let mut resource_index_by_vault_rel: BTreeMap<String, usize> = BTreeMap::new();
    let mut analyzed_by_source: BTreeMap<PathBuf, Result<WorkspacePath, HandoffBlockingIssue>> =
        BTreeMap::new();
    let mut source_vault_asset_rels: BTreeSet<String> = BTreeSet::new();
    let mut span_rewrites: Vec<PlannedSpanRewrite> = Vec::new();
    let mut blocking_issues: Vec<HandoffBlockingIssue> = Vec::new();

    for span in spans {
        let Some((path_part, suffix_part)) = split_local_destination(&span.decoded) else {
            continue;
        };
        let raw_slice = source_text.get(span.byte_range.clone()).unwrap_or("");
        let suffix = extract_raw_suffix(raw_slice.trim(), suffix_part).to_owned();

        let Some(local_wp) = resolve_local_wp(&source_wp, path_part) else {
            let kind = if path_escapes_root(&source_wp, path_part) {
                HandoffBlockingIssueKind::EscapesSourceRoot
            } else {
                HandoffBlockingIssueKind::NotAFile
            };
            blocking_issues.push(HandoffBlockingIssue {
                kind,
                destination: span.decoded.clone(),
                message: format!(
                    "local reference `{}` resolves outside the source root or is not a file",
                    span.decoded
                ),
            });
            continue;
        };

        let canonical_ref = match sandbox::check_real(
            &canonical_source_root,
            &local_wp,
            Path::new(local_wp.as_str()),
        ) {
            Ok(path) => path,
            Err(WorkspaceError::OutsideWorkspace { .. }) => {
                blocking_issues.push(HandoffBlockingIssue {
                    kind: HandoffBlockingIssueKind::EscapesSourceRoot,
                    destination: span.decoded.clone(),
                    message: format!(
                        "local reference `{}` escapes the source folder",
                        span.decoded
                    ),
                });
                continue;
            }
            Err(err) => {
                blocking_issues.push(HandoffBlockingIssue {
                    kind: HandoffBlockingIssueKind::UnreadableAsset,
                    destination: span.decoded.clone(),
                    message: format!("cannot resolve local reference `{}`: {err}", span.decoded),
                });
                continue;
            }
        };

        let meta = match std::fs::metadata(&canonical_ref) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                blocking_issues.push(HandoffBlockingIssue {
                    kind: HandoffBlockingIssueKind::MissingLocalFile,
                    destination: span.decoded.clone(),
                    message: format!(
                        "referenced local file `{}` does not exist",
                        local_wp.as_str()
                    ),
                });
                continue;
            }
            Err(err) => {
                blocking_issues.push(HandoffBlockingIssue {
                    kind: HandoffBlockingIssueKind::UnreadableAsset,
                    destination: span.decoded.clone(),
                    message: format!("cannot inspect local file `{}`: {err}", local_wp.as_str()),
                });
                continue;
            }
        };

        if !meta.is_file() {
            blocking_issues.push(HandoffBlockingIssue {
                kind: HandoffBlockingIssueKind::NotAFile,
                destination: span.decoded.clone(),
                message: format!(
                    "referenced local path `{}` is not a regular file",
                    local_wp.as_str()
                ),
            });
            continue;
        }

        // Self-reference to the note being moved.
        if canonical_ref == source_abs {
            span_rewrites.push(PlannedSpanRewrite {
                byte_range: span.byte_range,
                target: RewriteTarget::SelfNote,
                suffix,
            });
            continue;
        }

        // Link to another Markdown note outside `.pica-assets/`.
        if local_wp.is_markdown() && !crate::is_managed_media_path(&local_wp) {
            if same_workspace {
                span_rewrites.push(PlannedSpanRewrite {
                    byte_range: span.byte_range,
                    target: RewriteTarget::SameWorkspacePath(local_wp),
                    suffix,
                });
            } else {
                blocking_issues.push(HandoffBlockingIssue {
                    kind: HandoffBlockingIssueKind::UnsupportedLocalReference,
                    destination: span.decoded.clone(),
                    message: format!(
                        "local link `{}` targets another Markdown note in the source folder",
                        local_wp.as_str()
                    ),
                });
            }
            continue;
        }

        let from_source_vault = crate::is_managed_media_path(&local_wp);
        if from_source_vault {
            source_vault_asset_rels.insert(local_wp.as_str().to_owned());
        }

        if let Some(cached) = analyzed_by_source.get(&canonical_ref) {
            match cached {
                Ok(vault_wp) => {
                    span_rewrites.push(PlannedSpanRewrite {
                        byte_range: span.byte_range,
                        target: RewriteTarget::VaultAsset(vault_wp.clone()),
                        suffix,
                    });
                }
                Err(issue) => blocking_issues.push(issue.clone()),
            }
            continue;
        }

        match analyze_local_asset(
            &local_wp,
            &canonical_ref,
            &meta,
            from_source_vault,
            &span.decoded,
            &source_ledger,
            &target_root_resolved,
            target_root_exists,
        ) {
            Ok(planned_resource) => {
                let target_vault_wp =
                    WorkspacePath::from_normalized(planned_resource.target_vault_rel.clone());
                if let Some(&existing_idx) =
                    resource_index_by_vault_rel.get(&planned_resource.target_vault_rel)
                {
                    let existing = &mut resources[existing_idx];
                    existing.extra_duplicate_sources += 1;
                    if existing.original_name.is_none() {
                        existing.original_name = planned_resource.original_name;
                    }
                    if existing.dimensions.is_none() {
                        existing.dimensions = planned_resource.dimensions;
                    }
                    for (profile, url) in planned_resource.public_urls {
                        existing.public_urls.entry(profile).or_insert(url);
                    }
                } else {
                    let idx = resources.len();
                    resource_index_by_vault_rel
                        .insert(planned_resource.target_vault_rel.clone(), idx);
                    resources.push(planned_resource);
                }
                analyzed_by_source.insert(canonical_ref, Ok(target_vault_wp.clone()));
                span_rewrites.push(PlannedSpanRewrite {
                    byte_range: span.byte_range,
                    target: RewriteTarget::VaultAsset(target_vault_wp),
                    suffix,
                });
            }
            Err(issue) => {
                analyzed_by_source.insert(canonical_ref, Err(issue.clone()));
                blocking_issues.push(issue);
            }
        }
    }

    let planned_rewrites = span_rewrites.len();
    Ok(NoteHandoffPlan {
        source_root: canonical_source_root,
        source_rel: source_wp.as_str().to_owned(),
        source_abs,
        target_root: target_root_resolved,
        target_dir,
        desired_stem,
        desired_extension,
        initial_target_rel,
        collision_policy: options.collision_policy,
        has_bom,
        resources,
        planned_rewrites,
        blocking_issues,
        initial_attempt,
        source_text,
        span_rewrites,
        source_vault_asset_rels,
        remove_source: options.remove_source,
        clean_source_vault: options.clean_source_vault,
    })
}

/// Commits a validated [`NoteHandoffPlan`] using the crash-safe order:
/// `Assets → Target Ledger → Atomic No-Clobber Target Note → Source Cleanup`.
///
/// # Errors
///
/// Refuses to write if `plan` has any [`NoteHandoffPlan::blocking_issues`], and
/// rolls back newly created target artifacts (never deleting pre-existing shared
/// target assets or the source note) if any commit step fails.
pub fn commit_note_handoff(plan: &NoteHandoffPlan) -> Result<NoteMigrationReport, WorkspaceError> {
    commit_note_handoff_with_hooks(plan, None)
}

/// Like [`commit_note_handoff`], invoking `hook` before each mutating stage so
/// callers and tests can observe progress or deterministically inject failures.
///
/// # Errors
///
/// As [`commit_note_handoff`].
pub fn commit_note_handoff_with_hooks(
    plan: &NoteHandoffPlan,
    hook: Option<HandoffStageHook<'_>>,
) -> Result<NoteMigrationReport, WorkspaceError> {
    if let Some(first_issue) = plan.blocking_issues.first() {
        return Err(blocking_issue_to_error(first_issue));
    }

    let mut rollback = CommitRollback::new(plan.target_root.join(MANAGED_MEDIA_DIR));

    if !plan.target_root.exists() {
        create_dir_all_tracked(&plan.target_root, &mut rollback.created_dirs)?;
    }
    let canonical_target_root = std::fs::canonicalize(&plan.target_root)
        .map_err(|source| WorkspaceError::from_io(&plan.target_root, source))?;
    let target_vault_abs = canonical_target_root.join(MANAGED_MEDIA_DIR);
    rollback.target_vault_abs = target_vault_abs.clone();

    let initial_target_wp = sandbox::resolve(&canonical_target_root, &plan.initial_target_rel)?;

    // Stage A: Materialize all non-deduplicated target assets FIRST.
    let mut migrated_media = 0usize;
    let mut deduplicated_media = 0usize;
    let mut migrated_files = 0usize;
    let mut deduplicated_files = 0usize;
    let mut pending_provenance: Vec<AssetProvenance> = Vec::with_capacity(plan.resources.len());

    for (index, res) in plan.resources.iter().enumerate() {
        let dest_wp = match sandbox::resolve(&canonical_target_root, &res.target_vault_rel) {
            Ok(wp) => wp,
            Err(err) => {
                rollback.rollback();
                return Err(err);
            }
        };
        let dest_abs = match sandbox::check_real(
            &canonical_target_root,
            &dest_wp,
            Path::new(dest_wp.as_str()),
        ) {
            Ok(abs) => abs,
            Err(err) => {
                rollback.rollback();
                return Err(err);
            }
        };

        let copy_outcome = match std::fs::metadata(&dest_abs) {
            Ok(_) => verify_existing_asset(&dest_abs, res.bytes, &res.sha256).map(|()| true),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                if let Err(io_err) = invoke_hook(
                    hook,
                    &HandoffStage::CopyAsset {
                        target_rel: res.target_vault_rel.clone(),
                        index,
                    },
                ) {
                    Err(WorkspaceError::from_io(&dest_abs, io_err))
                } else {
                    materialize_asset_noclobber(
                        &canonical_target_root,
                        &dest_wp,
                        res,
                        &mut rollback,
                    )
                }
            }
            Err(err) => Err(WorkspaceError::from_io(&dest_abs, err)),
        };

        let reused = match copy_outcome {
            Ok(reused) => reused,
            Err(err) => {
                rollback.rollback();
                return Err(err);
            }
        };

        match res.kind {
            AssetKind::Image | AssetKind::Audio | AssetKind::Video => {
                if reused {
                    deduplicated_media += 1;
                } else {
                    migrated_media += 1;
                }
                deduplicated_media += res.extra_duplicate_sources;
            }
            AssetKind::File => {
                if reused {
                    deduplicated_files += 1;
                } else {
                    migrated_files += 1;
                }
                deduplicated_files += res.extra_duplicate_sources;
            }
        }

        pending_provenance.push(AssetProvenance {
            asset_id: format!("sha256:{}", res.sha256),
            relative_path: res.target_vault_rel.clone(),
            kind: res.kind,
            bytes: res.bytes,
            dimensions: res.dimensions,
            imported_at_secs: res.imported_at_secs,
            origin: res.origin,
            original_name: res.original_name.clone(),
            first_inserted_in: Some(initial_target_wp.as_str().to_owned()),
            public_urls: res.public_urls.clone(),
        });
    }

    // Stage B: Persist target `.pica-assets/ledger.json` SECOND (before target note).
    if !pending_provenance.is_empty() {
        let ledger_path = target_vault_abs.join(MEDIA_LEDGER_FILE);
        if let Err(io_err) = invoke_hook(hook, &HandoffStage::CommitLedger) {
            rollback.rollback();
            return Err(WorkspaceError::from_io(&ledger_path, io_err));
        }
        let ledger_result = {
            let _guard = ledger_lock()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            rollback.ledger_existed_before = ledger_path.is_file();
            let mut ledger = AssetLedger::load(&target_vault_abs);
            for prov in &pending_provenance {
                rollback.touched_ledger_entries.push((
                    prov.asset_id.clone(),
                    ledger.entries.get(&prov.asset_id).cloned(),
                ));
                ledger.upsert(prov.clone());
            }
            if !target_vault_abs.exists() {
                if let Err(err) =
                    create_dir_all_tracked(&target_vault_abs, &mut rollback.created_dirs)
                {
                    Err(err)
                } else {
                    ledger.save(&target_vault_abs)
                }
            } else {
                ledger.save(&target_vault_abs)
            }
        };
        if let Err(err) = ledger_result {
            rollback.rollback();
            return Err(err);
        }
        rollback.ledger_committed = true;
    }

    // Stage C: Atomically commit target Markdown note THIRD with no-clobber semantics.
    let target_parent_abs = if plan.target_dir.is_empty() {
        canonical_target_root.clone()
    } else {
        let dir_wp = match sandbox::resolve(&canonical_target_root, &plan.target_dir) {
            Ok(wp) => wp,
            Err(err) => {
                rollback.rollback();
                return Err(err);
            }
        };
        match sandbox::check_real(&canonical_target_root, &dir_wp, Path::new(dir_wp.as_str())) {
            Ok(abs) => abs,
            Err(err) => {
                rollback.rollback();
                return Err(err);
            }
        }
    };
    if !target_parent_abs.exists()
        && let Err(err) = create_dir_all_tracked(&target_parent_abs, &mut rollback.created_dirs)
    {
        rollback.rollback();
        return Err(err);
    }

    if let Err(io_err) = invoke_hook(
        hook,
        &HandoffStage::CommitTargetNote {
            target_rel: initial_target_wp.as_str().to_owned(),
        },
    ) {
        let initial_abs = target_parent_abs.join(initial_target_wp.file_name());
        rollback.rollback();
        return Err(WorkspaceError::from_io(&initial_abs, io_err));
    }

    let (final_target_wp, final_target_abs, written_len, rewritten_links) =
        match commit_target_note_noclobber(plan, &canonical_target_root, &initial_target_wp) {
            Ok(committed) => committed,
            Err(err) => {
                rollback.rollback();
                return Err(err);
            }
        };

    // If a concurrent writer claimed `initial_target_wp` under `AutoSuffix`,
    // update `first_inserted_in` for newly inserted entries to the actual final path.
    if final_target_wp != initial_target_wp && rollback.ledger_committed {
        let patch_result = patch_ledger_first_inserted_in(
            &target_vault_abs,
            &rollback.touched_ledger_entries,
            final_target_wp.as_str(),
        );
        if let Err(err) = patch_result {
            let _ = std::fs::remove_file(&final_target_abs);
            rollback.rollback();
            return Err(err);
        }
    }

    // Verify committed target note exists with exact byte length before disarming rollback.
    match std::fs::metadata(&final_target_abs) {
        Ok(meta) if meta.is_file() && meta.len() == written_len as u64 => {}
        Ok(_) => {
            let _ = std::fs::remove_file(&final_target_abs);
            rollback.rollback();
            return Err(WorkspaceError::Io {
                path: final_target_abs,
                source: std::io::Error::other("committed target note verification failed"),
            });
        }
        Err(err) => {
            rollback.rollback();
            return Err(WorkspaceError::from_io(&final_target_abs, err));
        }
    }

    // Target assets, target ledger, and target note are all persisted and verified.
    rollback.disarm();

    // Stage D: Source cleanup LAST, surfacing any failure as an explicit warning.
    let mut removed_source = false;
    let mut cleaned_source_orphans = 0usize;
    let mut warnings: Vec<String> = Vec::new();

    if plan.remove_source && plan.source_root != canonical_target_root {
        if let Err(io_err) = invoke_hook(hook, &HandoffStage::DeleteSourceNote) {
            warnings.push(format!(
                "failed to remove source note `{}`: {io_err}",
                plan.source_rel
            ));
        } else {
            match std::fs::remove_file(&plan.source_abs) {
                Ok(()) => removed_source = true,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => removed_source = true,
                Err(err) => warnings.push(format!(
                    "failed to remove source note `{}`: {err}",
                    plan.source_rel
                )),
            }
        }

        let source_vault_abs = plan.source_root.join(MANAGED_MEDIA_DIR);
        if removed_source
            && plan.clean_source_vault
            && !plan.source_vault_asset_rels.is_empty()
            && source_vault_abs.is_dir()
        {
            if let Err(io_err) = invoke_hook(hook, &HandoffStage::CleanupSourceOrphans) {
                warnings.push(format!(
                    "failed to clean orphaned source vault assets: {io_err}"
                ));
            } else {
                cleanup_source_vault_orphans(
                    &plan.source_root,
                    &source_vault_abs,
                    &plan.source_vault_asset_rels,
                    &mut cleaned_source_orphans,
                    &mut warnings,
                );
            }
        }
    }

    let source_cleanup_warning = (!warnings.is_empty()).then(|| warnings.join("; "));

    Ok(NoteMigrationReport {
        target_rel_path: final_target_wp.as_str().to_owned(),
        target_abs_path: final_target_abs,
        migrated_media,
        deduplicated_media,
        migrated_files,
        deduplicated_files,
        rewritten_links,
        cleaned_source_orphans,
        removed_source,
        source_cleanup_warning,
    })
}

/// Runs the complete `Plan → Commit → Source Cleanup` Workspace handoff flow.
///
/// # Errors
///
/// Returns [`WorkspaceError`] on preflight rejection or commit failure (with
/// rollback of newly created target artifacts and zero loss of the source note).
pub fn handoff_note_to_workspace(
    options: &NoteHandoffOptions,
) -> Result<NoteMigrationReport, WorkspaceError> {
    handoff_note_to_workspace_with_hooks(options, None)
}

/// Like [`handoff_note_to_workspace`], invoking `hook` before each mutating
/// commit and cleanup stage.
///
/// # Errors
///
/// As [`handoff_note_to_workspace`].
pub fn handoff_note_to_workspace_with_hooks(
    options: &NoteHandoffOptions,
    hook: Option<HandoffStageHook<'_>>,
) -> Result<NoteMigrationReport, WorkspaceError> {
    let plan = plan_note_handoff(options)?;
    commit_note_handoff_with_hooks(&plan, hook)
}

/// Migrates one Markdown note together with every referenced local media file
/// and attachment into `target_root/<target_rel>`.
///
/// This backward-compatible entry point delegates directly to the crash-safe
/// `Plan → Commit → Source Cleanup` engine with
/// [`TargetCollisionPolicy::FailIfExists`]. For automatic atomic suffixing on
/// collision, prefer [`handoff_note_to_workspace`].
///
/// # Errors
///
/// Returns [`WorkspaceError`] if source/target paths are invalid, the target
/// file already exists, any local reference fails preflight, asset import or
/// ledger update fails, or writing the destination note fails.
pub fn migrate_note_to_workspace_with_options(
    source_root: &Path,
    source_rel: &str,
    markdown_override: Option<&str>,
    target_root: &Path,
    target_rel: &str,
    remove_source: bool,
    clean_source_vault: bool,
) -> Result<NoteMigrationReport, WorkspaceError> {
    let normalized_target = if target_root.is_dir() {
        let canonical_target_root = std::fs::canonicalize(target_root)
            .map_err(|source| WorkspaceError::from_io(target_root, source))?;
        sandbox::resolve(&canonical_target_root, target_rel)?
            .as_str()
            .to_owned()
    } else {
        normalize_rel_path_lexical(target_rel)?
    };
    let (target_dir, desired_filename) = match normalized_target.rsplit_once('/') {
        Some((dir, file)) => (dir.to_owned(), file.to_owned()),
        None => (String::new(), normalized_target),
    };

    let options = NoteHandoffOptions {
        source_root: source_root.to_path_buf(),
        source_rel: source_rel.to_owned(),
        markdown_override: markdown_override.map(str::to_owned),
        target_root: target_root.to_path_buf(),
        target_dir,
        desired_filename,
        collision_policy: TargetCollisionPolicy::FailIfExists,
        remove_source,
        clean_source_vault,
    };
    handoff_note_to_workspace(&options)
}

struct CommitRollback {
    target_vault_abs: PathBuf,
    created_asset_files: Vec<PathBuf>,
    created_dirs: Vec<PathBuf>,
    ledger_committed: bool,
    ledger_existed_before: bool,
    touched_ledger_entries: Vec<(String, Option<AssetProvenance>)>,
    armed: bool,
}

impl CommitRollback {
    fn new(target_vault_abs: PathBuf) -> Self {
        Self {
            target_vault_abs,
            created_asset_files: Vec::new(),
            created_dirs: Vec::new(),
            ledger_committed: false,
            ledger_existed_before: false,
            touched_ledger_entries: Vec::new(),
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }

    fn rollback(mut self) {
        if !self.armed {
            return;
        }
        self.armed = false;

        // 1. Delete ONLY target asset files newly created during this commit.
        for path in self.created_asset_files.drain(..).rev() {
            let _ = std::fs::remove_file(&path);
        }

        // 2. Restore target `ledger.json` entries modified by this commit.
        if self.ledger_committed {
            let _guard = ledger_lock()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut ledger = AssetLedger::load(&self.target_vault_abs);
            for (asset_id, previous) in self.touched_ledger_entries.drain(..) {
                match previous {
                    Some(prev) => {
                        ledger.entries.insert(asset_id, prev);
                    }
                    None => {
                        ledger.entries.remove(&asset_id);
                    }
                }
            }
            let ledger_path = self.target_vault_abs.join(MEDIA_LEDGER_FILE);
            if !self.ledger_existed_before && ledger.entries.is_empty() {
                let _ = std::fs::remove_file(&ledger_path);
            } else {
                let _ = ledger.save(&self.target_vault_abs);
            }
        }

        // 3. Remove any directories newly created during this commit if now empty.
        for dir in self.created_dirs.drain(..).rev() {
            let _ = std::fs::remove_dir(&dir);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn analyze_local_asset(
    local_wp: &WorkspacePath,
    canonical_ref: &Path,
    meta: &std::fs::Metadata,
    from_source_vault: bool,
    original_destination: &str,
    source_ledger: &AssetLedger,
    target_root: &Path,
    target_root_exists: bool,
) -> Result<PlannedHandoffResource, HandoffBlockingIssue> {
    let mut file = File::open(canonical_ref).map_err(|err| HandoffBlockingIssue {
        kind: HandoffBlockingIssueKind::UnreadableAsset,
        destination: original_destination.to_owned(),
        message: format!("cannot open `{}`: {err}", local_wp.as_str()),
    })?;
    let probe = probe_reader(&mut file).map_err(|err| HandoffBlockingIssue {
        kind: HandoffBlockingIssueKind::UnreadableAsset,
        destination: original_destination.to_owned(),
        message: format!("cannot probe `{}`: {err}", local_wp.as_str()),
    })?;
    file.seek(SeekFrom::Start(0))
        .map_err(|err| HandoffBlockingIssue {
            kind: HandoffBlockingIssueKind::UnreadableAsset,
            destination: original_destination.to_owned(),
            message: format!("cannot rewind `{}`: {err}", local_wp.as_str()),
        })?;

    let bytes_len = meta.len();
    let (kind, ext, sha256, dimensions) = if let Some(probe) = probe {
        let kind = AssetKind::from(probe.kind);
        if bytes_len > kind.max_bytes() {
            return Err(HandoffBlockingIssue {
                kind: HandoffBlockingIssueKind::InvalidAsset,
                destination: original_destination.to_owned(),
                message: format!(
                    "asset `{}` ({bytes_len} bytes) exceeds the {}-byte limit",
                    local_wp.as_str(),
                    kind.max_bytes()
                ),
            });
        }
        if probe.kind == MediaKind::Image && probe.container != Container::Svg {
            let mut raw = Vec::with_capacity(usize::try_from(bytes_len).unwrap_or(0));
            let (hashed_len, digest) = read_and_hash_bounded(&mut file, &mut raw, kind.max_bytes())
                .map_err(|err| HandoffBlockingIssue {
                    kind: HandoffBlockingIssueKind::UnreadableAsset,
                    destination: original_destination.to_owned(),
                    message: format!("cannot read `{}`: {err}", local_wp.as_str()),
                })?;
            if hashed_len != bytes_len {
                return Err(HandoffBlockingIssue {
                    kind: HandoffBlockingIssueKind::UnreadableAsset,
                    destination: original_destination.to_owned(),
                    message: format!("image `{}` changed while reading", local_wp.as_str()),
                });
            }
            let decoded = decode_raster(&raw).map_err(|err| HandoffBlockingIssue {
                kind: HandoffBlockingIssueKind::InvalidAsset,
                destination: original_destination.to_owned(),
                message: format!("invalid image `{}`: {err}", local_wp.as_str()),
            })?;
            (
                AssetKind::Image,
                decoded.extension().to_owned(),
                digest,
                Some(decoded.dimensions()),
            )
        } else {
            let (hashed_len, digest) =
                hash_reader_bounded(&mut file, kind.max_bytes()).map_err(|err| {
                    HandoffBlockingIssue {
                        kind: HandoffBlockingIssueKind::UnreadableAsset,
                        destination: original_destination.to_owned(),
                        message: format!("cannot hash `{}`: {err}", local_wp.as_str()),
                    }
                })?;
            if hashed_len != bytes_len {
                return Err(HandoffBlockingIssue {
                    kind: HandoffBlockingIssueKind::UnreadableAsset,
                    destination: original_destination.to_owned(),
                    message: format!("media `{}` changed while hashing", local_wp.as_str()),
                });
            }
            (
                kind,
                stored_extension(&probe, canonical_ref).to_owned(),
                digest,
                None,
            )
        }
    } else {
        if is_importable_media_path(canonical_ref) {
            return Err(HandoffBlockingIssue {
                kind: HandoffBlockingIssueKind::InvalidAsset,
                destination: original_destination.to_owned(),
                message: format!(
                    "media file `{}` has unsupported or corrupt contents",
                    local_wp.as_str()
                ),
            });
        }
        if bytes_len > AssetKind::File.max_bytes() {
            return Err(HandoffBlockingIssue {
                kind: HandoffBlockingIssueKind::InvalidAsset,
                destination: original_destination.to_owned(),
                message: format!(
                    "attachment `{}` ({bytes_len} bytes) exceeds the {}-byte limit",
                    local_wp.as_str(),
                    AssetKind::File.max_bytes()
                ),
            });
        }
        let (hashed_len, digest) = hash_reader_bounded(&mut file, AssetKind::File.max_bytes())
            .map_err(|err| HandoffBlockingIssue {
                kind: HandoffBlockingIssueKind::UnreadableAsset,
                destination: original_destination.to_owned(),
                message: format!("cannot hash attachment `{}`: {err}", local_wp.as_str()),
            })?;
        if hashed_len != bytes_len {
            return Err(HandoffBlockingIssue {
                kind: HandoffBlockingIssueKind::UnreadableAsset,
                destination: original_destination.to_owned(),
                message: format!("attachment `{}` changed while hashing", local_wp.as_str()),
            });
        }
        (
            AssetKind::File,
            sanitize_generic_extension(canonical_ref),
            digest,
            None,
        )
    };

    let target_filename = if ext.is_empty() {
        format!("pica-{}", &sha256[..32])
    } else {
        format!("pica-{}.{ext}", &sha256[..32])
    };
    let target_vault_rel = format!(
        "{}/{}/{}",
        MANAGED_MEDIA_DIR,
        kind.vault_subdir(),
        target_filename
    );

    let target_already_exists = if target_root_exists {
        let dest_wp = sandbox::resolve(target_root, &target_vault_rel).map_err(|err| {
            HandoffBlockingIssue {
                kind: HandoffBlockingIssueKind::InvalidAsset,
                destination: original_destination.to_owned(),
                message: format!("invalid target vault path `{target_vault_rel}`: {err}"),
            }
        })?;
        let dest_abs = sandbox::check_real(target_root, &dest_wp, Path::new(dest_wp.as_str()))
            .map_err(|err| HandoffBlockingIssue {
                kind: HandoffBlockingIssueKind::InvalidAsset,
                destination: original_destination.to_owned(),
                message: format!("target vault path `{target_vault_rel}` is unsafe: {err}"),
            })?;
        if dest_abs.exists() {
            verify_existing_asset(&dest_abs, bytes_len, &sha256).map_err(|err| {
                HandoffBlockingIssue {
                    kind: HandoffBlockingIssueKind::InvalidAsset,
                    destination: original_destination.to_owned(),
                    message: format!("target asset collision at `{target_vault_rel}`: {err}"),
                }
            })?;
            true
        } else {
            false
        }
    } else {
        false
    };

    // Preserve provenance from source ledger when available; never flatten indiscriminately.
    let asset_id = format!("sha256:{sha256}");
    let source_prov = source_ledger
        .entries
        .get(&asset_id)
        .or_else(|| source_ledger.by_relative_path(local_wp.as_str()));

    let (origin, original_name, imported_at_secs, dimensions, public_urls) =
        if let Some(prov) = source_prov {
            (
                prov.origin,
                prov.original_name.clone(),
                prov.imported_at_secs,
                dimensions.or(prov.dimensions),
                prov.public_urls.clone(),
            )
        } else if from_source_vault {
            let modified_secs = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or_else(now_unix_secs, |d| d.as_secs());
            (
                AssetOrigin::Discovered,
                None,
                modified_secs,
                dimensions,
                BTreeMap::new(),
            )
        } else {
            let original_name = canonical_ref
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_owned);
            (
                AssetOrigin::ExternalImport,
                original_name,
                now_unix_secs(),
                dimensions,
                BTreeMap::new(),
            )
        };

    Ok(PlannedHandoffResource {
        source_rel: local_wp.as_str().to_owned(),
        source_abs: canonical_ref.to_path_buf(),
        kind,
        sha256,
        target_vault_rel,
        bytes: bytes_len,
        dimensions,
        target_already_exists,
        from_source_vault,
        origin,
        original_name,
        imported_at_secs,
        public_urls,
        extra_duplicate_sources: 0,
    })
}

fn materialize_asset_noclobber(
    canonical_target_root: &Path,
    dest_wp: &WorkspacePath,
    res: &PlannedHandoffResource,
    rollback: &mut CommitRollback,
) -> Result<bool, WorkspaceError> {
    let initial_dest =
        sandbox::check_real(canonical_target_root, dest_wp, Path::new(dest_wp.as_str()))?;
    if let Some(parent) = initial_dest.parent()
        && !parent.exists()
    {
        create_dir_all_tracked(parent, &mut rollback.created_dirs)?;
    }
    let dest_abs =
        sandbox::check_real(canonical_target_root, dest_wp, Path::new(dest_wp.as_str()))?;
    let parent = dest_abs
        .parent()
        .ok_or_else(|| WorkspaceError::InvalidPath {
            path: dest_abs.clone(),
            reason: "target asset path has no parent directory",
        })?;

    let mut builder = Builder::new();
    builder.prefix(".pica-handoff-asset-").suffix(".tmp");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(NEW_FILE_MODE));
    }
    let mut staging = builder
        .tempfile_in(parent)
        .map_err(|source| WorkspaceError::from_io(&dest_abs, source))?;

    let mut input = File::open(&res.source_abs)
        .map_err(|source| WorkspaceError::from_io(&res.source_abs, source))?;
    let mut hasher = Sha256::new();
    let mut buf = [0_u8; 32 * 1024];
    let mut total = 0_u64;
    loop {
        let n = input
            .read(&mut buf)
            .map_err(|source| WorkspaceError::from_io(&res.source_abs, source))?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > res.bytes {
            return Err(WorkspaceError::Io {
                path: res.source_abs.clone(),
                source: std::io::Error::other("source asset changed during handoff copy"),
            });
        }
        hasher.update(&buf[..n]);
        staging
            .as_file_mut()
            .write_all(&buf[..n])
            .map_err(|source| WorkspaceError::from_io(&dest_abs, source))?;
    }
    let digest = format_sha256_hex(hasher.finalize());
    if total != res.bytes || digest != res.sha256 {
        return Err(WorkspaceError::Io {
            path: res.source_abs.clone(),
            source: std::io::Error::other("source asset changed during handoff copy"),
        });
    }
    staging
        .as_file()
        .sync_all()
        .map_err(|source| WorkspaceError::from_io(&dest_abs, source))?;

    match staging.persist_noclobber(&dest_abs) {
        Ok(_) => {
            atomic::sync_directory(parent);
            rollback.created_asset_files.push(dest_abs);
            Ok(false)
        }
        Err(err) if err.error.kind() == std::io::ErrorKind::AlreadyExists => {
            verify_existing_asset(&dest_abs, res.bytes, &res.sha256)?;
            Ok(true)
        }
        Err(err) if is_hardlink_unsupported(&err.error) => {
            // Fallback for filesystems without hardlink support: copy with `create_new(true)`.
            drop(err.file);
            match write_file_create_new_from_source(
                &res.source_abs,
                &dest_abs,
                res.bytes,
                &res.sha256,
            ) {
                Ok(()) => {
                    atomic::sync_directory(parent);
                    rollback.created_asset_files.push(dest_abs);
                    Ok(false)
                }
                Err(WorkspaceError::AlreadyExists { .. }) => {
                    verify_existing_asset(&dest_abs, res.bytes, &res.sha256)?;
                    Ok(true)
                }
                Err(other) => Err(other),
            }
        }
        Err(err) => Err(WorkspaceError::from_io(&dest_abs, err.error)),
    }
}

fn commit_target_note_noclobber(
    plan: &NoteHandoffPlan,
    canonical_target_root: &Path,
    initial_target_wp: &WorkspacePath,
) -> Result<(WorkspacePath, PathBuf, usize, usize), WorkspaceError> {
    let has_self_rewrite = plan
        .span_rewrites
        .iter()
        .any(|item| matches!(item.target, RewriteTarget::SelfNote));

    match plan.collision_policy {
        TargetCollisionPolicy::FailIfExists => {
            let target_abs = sandbox::check_real(
                canonical_target_root,
                initial_target_wp,
                Path::new(initial_target_wp.as_str()),
            )?;
            let (bytes, rewritten_links) = build_rewritten_bytes(plan, initial_target_wp);
            write_new_atomic_noclobber(&target_abs, &bytes)?;
            Ok((
                initial_target_wp.clone(),
                target_abs,
                bytes.len(),
                rewritten_links,
            ))
        }
        TargetCollisionPolicy::AutoSuffix => {
            let mut cached = build_rewritten_bytes(plan, initial_target_wp);
            let mut last_candidate_abs = canonical_target_root.join(initial_target_wp.as_str());
            for attempt in plan.initial_attempt..=DEFAULT_MAX_NAME_ATTEMPTS {
                let candidate_rel = compose_target_rel(
                    &plan.target_dir,
                    &plan.desired_stem,
                    &plan.desired_extension,
                    attempt,
                );
                let candidate_wp = sandbox::resolve(canonical_target_root, &candidate_rel)?;
                let candidate_abs = sandbox::check_real(
                    canonical_target_root,
                    &candidate_wp,
                    Path::new(candidate_wp.as_str()),
                )?;
                last_candidate_abs = candidate_abs.clone();

                if has_self_rewrite && &candidate_wp != initial_target_wp {
                    cached = build_rewritten_bytes(plan, &candidate_wp);
                }

                match write_new_atomic_noclobber(&candidate_abs, &cached.0) {
                    Ok(()) => {
                        return Ok((candidate_wp, candidate_abs, cached.0.len(), cached.1));
                    }
                    Err(WorkspaceError::AlreadyExists { .. }) => continue,
                    Err(err) => return Err(err),
                }
            }
            Err(WorkspaceError::AlreadyExists {
                path: last_candidate_abs,
            })
        }
    }
}

fn build_rewritten_bytes(plan: &NoteHandoffPlan, target_wp: &WorkspacePath) -> (Vec<u8>, usize) {
    let mut edits: Vec<(std::ops::Range<usize>, String)> =
        Vec::with_capacity(plan.span_rewrites.len());
    for item in &plan.span_rewrites {
        let encoded_path = match &item.target {
            RewriteTarget::VaultAsset(asset_wp) | RewriteTarget::SameWorkspacePath(asset_wp) => {
                encode_markdown_path(&target_wp.relative_path_to(Some(asset_wp)))
            }
            RewriteTarget::SelfNote => encode_markdown_path(target_wp.file_name()),
        };
        edits.push((
            item.byte_range.clone(),
            format!("{encoded_path}{}", item.suffix),
        ));
    }
    let (rewritten, rewritten_links) = apply_span_replacements(&plan.source_text, &mut edits);
    let metadata = BufferMetadata {
        has_bom: plan.has_bom,
        line_ending: LineEnding::Lf,
    };
    let bytes = metadata.encode(&Rope::from(rewritten.as_str()));
    (bytes, rewritten_links)
}

fn write_new_atomic_noclobber(target_abs: &Path, bytes: &[u8]) -> Result<(), WorkspaceError> {
    let parent = target_abs
        .parent()
        .ok_or_else(|| WorkspaceError::InvalidPath {
            path: target_abs.to_path_buf(),
            reason: "target path has no parent directory",
        })?;
    let mut builder = Builder::new();
    builder.prefix(".pica-handoff-note-").suffix(".tmp");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(NEW_FILE_MODE));
    }
    let mut temp = builder
        .tempfile_in(parent)
        .map_err(|source| WorkspaceError::from_io(target_abs, source))?;
    temp.write_all(bytes)
        .map_err(|source| WorkspaceError::from_io(target_abs, source))?;
    temp.as_file()
        .sync_all()
        .map_err(|source| WorkspaceError::from_io(target_abs, source))?;

    match temp.persist_noclobber(target_abs) {
        Ok(_) => {
            atomic::sync_directory(parent);
            Ok(())
        }
        Err(err) if err.error.kind() == std::io::ErrorKind::AlreadyExists => {
            Err(WorkspaceError::AlreadyExists {
                path: target_abs.to_path_buf(),
            })
        }
        Err(err) if is_hardlink_unsupported(&err.error) => {
            drop(err.file);
            write_bytes_create_new(target_abs, bytes)?;
            atomic::sync_directory(parent);
            Ok(())
        }
        Err(err) => Err(WorkspaceError::from_io(target_abs, err.error)),
    }
}

fn write_bytes_create_new(target_abs: &Path, bytes: &[u8]) -> Result<(), WorkspaceError> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(NEW_FILE_MODE);
    }
    let mut file = opts
        .open(target_abs)
        .map_err(|source| WorkspaceError::from_io(target_abs, source))?;
    if let Err(source) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = std::fs::remove_file(target_abs);
        return Err(WorkspaceError::from_io(target_abs, source));
    }
    Ok(())
}

fn write_file_create_new_from_source(
    source_abs: &Path,
    dest_abs: &Path,
    expected_bytes: u64,
    expected_sha256: &str,
) -> Result<(), WorkspaceError> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(NEW_FILE_MODE);
    }
    let mut out = opts
        .open(dest_abs)
        .map_err(|source| WorkspaceError::from_io(dest_abs, source))?;
    let mut input =
        File::open(source_abs).map_err(|source| WorkspaceError::from_io(source_abs, source))?;
    let mut hasher = Sha256::new();
    let mut buf = [0_u8; 32 * 1024];
    let mut total = 0_u64;
    let write_res: Result<(), WorkspaceError> = (|| {
        loop {
            let n = input
                .read(&mut buf)
                .map_err(|source| WorkspaceError::from_io(source_abs, source))?;
            if n == 0 {
                break;
            }
            total = total.saturating_add(n as u64);
            if total > expected_bytes {
                return Err(WorkspaceError::Io {
                    path: source_abs.to_path_buf(),
                    source: std::io::Error::other("source asset changed during handoff copy"),
                });
            }
            hasher.update(&buf[..n]);
            out.write_all(&buf[..n])
                .map_err(|source| WorkspaceError::from_io(dest_abs, source))?;
        }
        let digest = format_sha256_hex(hasher.finalize());
        if total != expected_bytes || digest != expected_sha256 {
            return Err(WorkspaceError::Io {
                path: source_abs.to_path_buf(),
                source: std::io::Error::other("source asset changed during handoff copy"),
            });
        }
        out.sync_all()
            .map_err(|source| WorkspaceError::from_io(dest_abs, source))
    })();
    if let Err(err) = write_res {
        drop(out);
        let _ = std::fs::remove_file(dest_abs);
        return Err(err);
    }
    Ok(())
}

fn patch_ledger_first_inserted_in(
    target_vault_abs: &Path,
    touched: &[(String, Option<AssetProvenance>)],
    final_target_rel: &str,
) -> Result<(), WorkspaceError> {
    let _guard = ledger_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut ledger = AssetLedger::load(target_vault_abs);
    let mut dirty = false;
    for (asset_id, prev) in touched {
        let should_update = match prev {
            None => true,
            Some(old) => old.first_inserted_in.is_none(),
        };
        if should_update && let Some(entry) = ledger.entries.get_mut(asset_id) {
            entry.first_inserted_in = Some(final_target_rel.to_owned());
            dirty = true;
        }
    }
    if dirty {
        ledger.save(target_vault_abs)?;
    }
    Ok(())
}

fn cleanup_source_vault_orphans(
    source_root: &Path,
    source_vault_abs: &Path,
    source_vault_asset_rels: &BTreeSet<String>,
    cleaned_source_orphans: &mut usize,
    warnings: &mut Vec<String>,
) {
    let report = match crate::scan_media_vault(
        source_root,
        &WorkspaceConfig::default(),
        MANAGED_MEDIA_DIR,
        &[],
    ) {
        Ok(report) => report,
        Err(err) => {
            warnings.push(format!(
                "failed to audit source vault for orphan cleanup: {err}"
            ));
            return;
        }
    };

    let mut removed_ids = BTreeSet::new();
    for item in &report.items {
        if !item.referenced_by.is_empty()
            || !source_vault_asset_rels.contains(&item.provenance.relative_path)
        {
            continue;
        }
        let Ok(wp) = sandbox::resolve(source_root, &item.provenance.relative_path) else {
            continue;
        };
        let Ok(real) = sandbox::check_real(source_root, &wp, Path::new(wp.as_str())) else {
            continue;
        };
        if !real.is_file() {
            continue;
        }
        let removed = if trash::delete(&real).is_ok() || !real.exists() {
            true
        } else {
            match std::fs::remove_file(&real) {
                Ok(()) => true,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => true,
                Err(err) => {
                    warnings.push(format!(
                        "failed to delete orphaned source asset `{}`: {err}",
                        item.provenance.relative_path
                    ));
                    false
                }
            }
        };
        if removed {
            removed_ids.insert(item.provenance.asset_id.clone());
            *cleaned_source_orphans += 1;
        }
    }

    if !removed_ids.is_empty() {
        let _guard = ledger_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut ledger = AssetLedger::load(source_vault_abs);
        ledger.entries.retain(|id, entry| {
            !removed_ids.contains(id) && source_root.join(&entry.relative_path).is_file()
        });
        if let Err(err) = ledger.save(source_vault_abs) {
            warnings.push(format!(
                "failed to update source inbox ledger after orphan cleanup: {err}"
            ));
        }
    }
}

fn verify_existing_asset(
    dest_abs: &Path,
    expected_bytes: u64,
    expected_sha256: &str,
) -> Result<(), WorkspaceError> {
    let meta =
        std::fs::metadata(dest_abs).map_err(|source| WorkspaceError::from_io(dest_abs, source))?;
    if !meta.is_file() {
        return Err(WorkspaceError::NotAFile {
            path: dest_abs.to_path_buf(),
        });
    }
    if meta.len() != expected_bytes {
        return Err(WorkspaceError::Io {
            path: dest_abs.to_path_buf(),
            source: std::io::Error::other("target asset content hash collision (size mismatch)"),
        });
    }
    let mut file =
        File::open(dest_abs).map_err(|source| WorkspaceError::from_io(dest_abs, source))?;
    let (actual_len, actual_sha256) = hash_reader_bounded(&mut file, expected_bytes)
        .map_err(|source| WorkspaceError::from_io(dest_abs, source))?;
    if actual_len == expected_bytes && actual_sha256 == expected_sha256 {
        Ok(())
    } else {
        Err(WorkspaceError::Io {
            path: dest_abs.to_path_buf(),
            source: std::io::Error::other("target asset content hash collision (digest mismatch)"),
        })
    }
}

fn hash_reader_bounded(reader: &mut impl Read, max_bytes: u64) -> std::io::Result<(u64, String)> {
    let mut hasher = Sha256::new();
    let mut buf = [0_u8; 32 * 1024];
    let mut total = 0_u64;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > max_bytes {
            return Err(std::io::Error::other("asset exceeds size limit"));
        }
        hasher.update(&buf[..n]);
    }
    Ok((total, format_sha256_hex(hasher.finalize())))
}

fn read_and_hash_bounded(
    reader: &mut impl Read,
    out: &mut Vec<u8>,
    max_bytes: u64,
) -> std::io::Result<(u64, String)> {
    let mut hasher = Sha256::new();
    let mut buf = [0_u8; 32 * 1024];
    let mut total = 0_u64;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > max_bytes {
            return Err(std::io::Error::other("asset exceeds size limit"));
        }
        hasher.update(&buf[..n]);
        out.extend_from_slice(&buf[..n]);
    }
    Ok((total, format_sha256_hex(hasher.finalize())))
}

fn format_sha256_hex(digest: impl AsRef<[u8]>) -> String {
    digest
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn invoke_hook(
    hook: Option<HandoffStageHook<'_>>,
    stage: &HandoffStage,
) -> Result<(), std::io::Error> {
    if let Some(callback) = hook {
        callback(stage)?;
    }
    Ok(())
}

fn create_dir_all_tracked(
    dir: &Path,
    created_dirs: &mut Vec<PathBuf>,
) -> Result<(), WorkspaceError> {
    if dir.exists() {
        return Ok(());
    }
    let mut missing = Vec::new();
    let mut current = dir.to_path_buf();
    while !current.exists() {
        missing.push(current.clone());
        if !current.pop() {
            break;
        }
    }
    for next in missing.into_iter().rev() {
        match std::fs::create_dir(&next) {
            Ok(()) => created_dirs.push(next),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(WorkspaceError::from_io(&next, err)),
        }
    }
    Ok(())
}

fn normalize_target_dir(raw: &str) -> Result<String, WorkspaceError> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.starts_with('/') {
        return Err(WorkspaceError::OutsideWorkspace {
            path: PathBuf::from(raw),
        });
    }
    if trimmed.contains(['\\', '\0']) || trimmed.chars().any(char::is_control) {
        return Err(WorkspaceError::InvalidPath {
            path: PathBuf::from(raw),
            reason: "target subdirectory contains invalid characters",
        });
    }
    let mut parts = Vec::new();
    for segment in trimmed.split('/') {
        match segment {
            "" | "." => {
                return Err(WorkspaceError::InvalidPath {
                    path: PathBuf::from(raw),
                    reason: "target subdirectory contains empty or `.` components",
                });
            }
            ".." => {
                return Err(WorkspaceError::OutsideWorkspace {
                    path: PathBuf::from(raw),
                });
            }
            other => parts.push(other),
        }
    }
    Ok(parts.join("/"))
}

fn split_target_filename(raw: &str) -> Result<(String, String), WorkspaceError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains(['/', '\\', '\0'])
        || trimmed.chars().any(char::is_control)
    {
        return Err(WorkspaceError::InvalidPath {
            path: PathBuf::from(raw),
            reason: "invalid target Markdown filename",
        });
    }
    if let Some((stem, ext)) = markdown_name_parts(trimmed) {
        if stem.is_empty() {
            return Err(WorkspaceError::InvalidPath {
                path: PathBuf::from(raw),
                reason: "target Markdown filename has an empty stem",
            });
        }
        Ok((stem.to_owned(), ext.to_owned()))
    } else {
        Ok((trimmed.to_owned(), "md".to_owned()))
    }
}

fn normalize_rel_path_lexical(raw: &str) -> Result<String, WorkspaceError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains(['\\', '\0']) || trimmed.chars().any(char::is_control)
    {
        return Err(WorkspaceError::InvalidPath {
            path: PathBuf::from(raw),
            reason: "invalid target path",
        });
    }
    if trimmed.starts_with('/') {
        return Err(WorkspaceError::OutsideWorkspace {
            path: PathBuf::from(raw),
        });
    }
    let mut parts = Vec::new();
    for segment in trimmed.split('/') {
        match segment {
            "" | "." => {
                return Err(WorkspaceError::InvalidPath {
                    path: PathBuf::from(raw),
                    reason: "target path contains empty or `.` components",
                });
            }
            ".." => {
                return Err(WorkspaceError::OutsideWorkspace {
                    path: PathBuf::from(raw),
                });
            }
            other => parts.push(other),
        }
    }
    Ok(parts.join("/"))
}

fn compose_target_rel(dir: &str, stem: &str, ext: &str, attempt: u32) -> String {
    let filename = format_numbered_filename(stem, ext, attempt);
    if dir.is_empty() {
        filename
    } else {
        format!("{dir}/{filename}")
    }
}

fn select_initial_target_rel(
    target_root: &Path,
    target_root_exists: bool,
    target_dir: &str,
    stem: &str,
    ext: &str,
    policy: TargetCollisionPolicy,
) -> Result<(String, u32), WorkspaceError> {
    let first_rel = compose_target_rel(target_dir, stem, ext, 1);
    if !target_root_exists {
        return Ok((first_rel, 1));
    }

    match policy {
        TargetCollisionPolicy::FailIfExists => {
            let wp = sandbox::resolve(target_root, &first_rel)?;
            let abs = sandbox::check_real(target_root, &wp, Path::new(wp.as_str()))?;
            if abs.exists() {
                return Err(WorkspaceError::AlreadyExists { path: abs });
            }
            Ok((wp.as_str().to_owned(), 1))
        }
        TargetCollisionPolicy::AutoSuffix => {
            let mut last_abs = target_root.join(&first_rel);
            for attempt in 1..=DEFAULT_MAX_NAME_ATTEMPTS {
                let candidate_rel = compose_target_rel(target_dir, stem, ext, attempt);
                let wp = sandbox::resolve(target_root, &candidate_rel)?;
                let abs = sandbox::check_real(target_root, &wp, Path::new(wp.as_str()))?;
                last_abs = abs.clone();
                if !abs.exists() {
                    return Ok((wp.as_str().to_owned(), attempt));
                }
            }
            Err(WorkspaceError::AlreadyExists { path: last_abs })
        }
    }
}

fn path_escapes_root(note: &WorkspacePath, raw_path: &str) -> bool {
    let decoded = decode_link_component_lossy(raw_path);
    let (mut depth, rel) = if let Some(from_root) = decoded.strip_prefix('/') {
        (0usize, from_root)
    } else {
        let base_depth = note.parent().map_or(0, |p| p.components().count());
        (base_depth, decoded.as_str())
    };
    for component in Path::new(rel).components() {
        match component {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::ParentDir => {
                if depth == 0 {
                    return true;
                }
                depth -= 1;
            }
            Component::RootDir | Component::Prefix(_) => return true,
        }
    }
    false
}

fn extract_raw_suffix<'a>(raw_slice: &'a str, fallback_suffix: &'a str) -> &'a str {
    if fallback_suffix.is_empty() {
        return "";
    }
    let bytes = raw_slice.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\\' && index + 1 < bytes.len() {
            index += 2;
            continue;
        }
        if matches!(bytes[index], b'?' | b'#') {
            return &raw_slice[index..];
        }
        index += 1;
    }
    fallback_suffix
}

fn blocking_issue_to_error(issue: &HandoffBlockingIssue) -> WorkspaceError {
    let path = PathBuf::from(&issue.destination);
    match issue.kind {
        HandoffBlockingIssueKind::MissingLocalFile => WorkspaceError::NotFound { path },
        HandoffBlockingIssueKind::EscapesSourceRoot => WorkspaceError::OutsideWorkspace { path },
        HandoffBlockingIssueKind::NotAFile => WorkspaceError::NotAFile { path },
        HandoffBlockingIssueKind::UnsupportedLocalReference => WorkspaceError::InvalidPath {
            path,
            reason: "local reference points to another Markdown note in the source workspace",
        },
        HandoffBlockingIssueKind::InvalidAsset | HandoffBlockingIssueKind::UnreadableAsset => {
            WorkspaceError::Io {
                path,
                source: std::io::Error::other(issue.message.clone()),
            }
        }
    }
}

fn is_hardlink_unsupported(err: &std::io::Error) -> bool {
    if err.kind() == std::io::ErrorKind::Unsupported {
        return true;
    }
    #[cfg(unix)]
    {
        // EOPNOTSUPP (95 on Linux / 45 on macOS), ENOSYS (38 / 78), EXDEV (18).
        matches!(err.raw_os_error(), Some(18 | 38 | 45 | 78 | 95))
    }
    #[cfg(not(unix))]
    {
        false
    }
}
