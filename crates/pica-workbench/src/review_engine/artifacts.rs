//! `#425` Artifact revision history, arbitrary-pair diffing, and safe restore service.
//!
//! Interoperates 100% directly with the existing [`pica_workspace::ArtifactStore`]
//! stored at `<workspace>/.pica-cache/artifacts/` (`ledger.json` +
//! `revisions/<sanitized-id>-<sha256-10>/v<version:04>.md`), ensuring CLI
//! `pica artifact publish/list/diff` and desktop review views share identical
//! storage, revision IDs, and SHA-256 checksums.

use std::fs;
use std::path::{Component, Path, PathBuf};

use pica_workspace::{
    ArtifactRecord, ArtifactRecordInput, ArtifactRevision, ArtifactStore, WorkspaceError,
    WorkspacePath, validate_artifact_id,
};

use crate::plugin_security::sha256_hex;

use super::artifact_diff::diff_text;
pub use super::artifact_diff::{ArtifactDiffLine, ArtifactDiffLineKind, ArtifactDiffReport};

/// Reserved workspace-internal top-level directories that artifact restore refuses to target.
const RESERVED_INTERNAL_DIRS: &[&str] = &[
    ".pica-cache",
    ".pica-assets",
    ".pica-meta",
    ".pica-comments",
    ".git",
];

/// Errors produced by [`ArtifactHistoryService`].
#[derive(Debug, thiserror::Error)]
pub enum ArtifactServiceError {
    /// Requested artifact ID does not exist in `.pica-cache/artifacts/ledger.json`.
    #[error("artifact '{0}' was not found in the workspace ledger")]
    ArtifactNotFound(String),
    /// Requested revision number does not exist for this artifact.
    #[error("artifact '{id}' has no revision v{version}")]
    RevisionNotFound {
        /// Artifact identifier.
        id: String,
        /// Missing 1-based revision number.
        version: u32,
    },
    /// Snapshot bytes on disk failed SHA-256 verification against `ledger.json`.
    #[error(
        "artifact '{id}' v{version} snapshot integrity check failed (expected {expected}, got {actual})"
    )]
    IntegrityMismatch {
        /// Artifact identifier.
        id: String,
        /// Revision number.
        version: u32,
        /// Expected SHA-256 hex digest from `ledger.json`.
        expected: String,
        /// Actual SHA-256 hex digest of the snapshot bytes.
        actual: String,
    },
    /// `snapshot_rel` in `ledger.json` escaped `.pica-cache/artifacts/`.
    #[error("artifact '{id}' v{version} has unsafe snapshot path '{snapshot_rel}'")]
    InvalidSnapshotPath {
        /// Artifact identifier.
        id: String,
        /// Revision number.
        version: u32,
        /// Rejected relative snapshot path.
        snapshot_rel: String,
    },
    /// Restore target path violated workspace sandbox or internal directory guards.
    #[error("unsafe artifact restore target '{path}': {reason}")]
    UnsafeTargetPath {
        /// Target workspace path.
        path: String,
        /// Explanation.
        reason: String,
    },
    /// Underlying workspace store or sandbox error.
    #[error(transparent)]
    Workspace(#[from] WorkspaceError),
    /// Filesystem I/O error outside [`WorkspaceError`].
    #[error("artifact service I/O error at {}: {source}", path.display())]
    Io {
        /// Path involved in the failed I/O operation.
        path: PathBuf,
        /// Underlying OS error.
        #[source]
        source: std::io::Error,
    },
}

/// Compact summary row for listing published `#425` artifacts in desktop sidebars.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactSummary {
    /// Stable artifact identifier (`--id`).
    pub id: String,
    /// Current artifact display title.
    pub title: String,
    /// Workspace-relative Markdown target path.
    pub path: String,
    /// Template ID used by the latest publish.
    pub template: String,
    /// Latest monotonic 1-based version number.
    pub latest_version: u32,
    /// Total number of recorded historical revisions.
    pub revision_count: usize,
    /// RFC 3339 UTC timestamp of initial publish.
    pub created_at: String,
    /// RFC 3339 UTC timestamp of most recent publish.
    pub updated_at: String,
    /// Lowercase hex SHA-256 digest of the latest snapshot, if present.
    pub latest_sha256: Option<String>,
    /// Whether the target workspace file currently exists on disk.
    pub live_file_exists: bool,
    /// Whether the live workspace file's bytes differ from the latest published snapshot.
    pub live_differs_from_latest: bool,
}

/// Full revision history inspection view for one published artifact.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactHistoryView {
    /// Exact [`ArtifactRecord`] from `.pica-cache/artifacts/ledger.json`.
    pub record: ArtifactRecord,
    /// Historical revisions sorted newest-first (`vN` down to `v1`) for UI timelines.
    pub revisions_newest_first: Vec<ArtifactRevision>,
    /// Whether the workspace file at `record.path` currently exists on disk.
    pub live_file_exists: bool,
    /// SHA-256 hex digest of the current workspace file on disk, if readable.
    pub live_sha256: Option<String>,
    /// `true` if the live workspace file differs from the latest recorded revision.
    pub live_differs_from_latest: bool,
}

/// Verified snapshot content for one specific artifact revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactRevisionDetail {
    /// Exact [`ArtifactRevision`] metadata from `ledger.json`.
    pub revision: ArtifactRevision,
    /// Exact UTF-8 Markdown content verified against `revision.sha256`.
    pub content: String,
}

/// Verified, non-destructive plan for restoring a historical artifact revision.
///
/// Desktop UI hosts can apply `restored_content` through `DocumentSession` /
/// `McpServer` (preserving single-Rope truth and write-mode policies) and then
/// call [`ArtifactHistoryService::record_restored_revision`], or headless hosts
/// can execute [`ArtifactHistoryService::restore_revision_to_disk`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactRestorePlan {
    /// Stable artifact identifier.
    pub id: String,
    /// Sandboxed target [`WorkspacePath`] inside the workspace root.
    pub target_path: WorkspacePath,
    /// Historical revision number being restored (`vK`).
    pub target_version: u32,
    /// Latest recorded version prior to restore (`vN`).
    pub current_latest_version: u32,
    /// Monotonic version number assigned once recorded (`vN + 1`).
    pub next_version: u32,
    /// Title recorded for `target_version`.
    pub title: String,
    /// Template ID recorded for `target_version`.
    pub template: String,
    /// Integrity-verified Markdown text of `target_version`.
    pub restored_content: String,
    /// Verified lowercase SHA-256 hex digest of `restored_content`.
    pub restored_sha256: String,
    /// Diff from the latest published revision (`vN`) to the restored revision (`vK`).
    pub diff_vs_latest: Option<ArtifactDiffReport>,
    /// Diff from the current live file/buffer to the restored revision (`vK`).
    pub diff_vs_live: Option<ArtifactDiffReport>,
}

/// Outcome of executing [`ArtifactHistoryService::restore_revision_to_disk`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactRestoreResult {
    /// Verified plan that was executed.
    pub plan: ArtifactRestorePlan,
    /// Updated [`ArtifactRecord`] in `ledger.json` containing the new `v(N+1)` revision.
    pub updated_record: ArtifactRecord,
}

/// Headless `#425` Artifact revision history, diff, and safe restore service
/// backed directly by [`pica_workspace::ArtifactStore`].
#[derive(Clone, Debug)]
pub struct ArtifactHistoryService {
    store: ArtifactStore,
}

impl ArtifactHistoryService {
    /// Opens an artifact history service rooted at `workspace_root`.
    #[must_use]
    pub fn new(workspace_root: impl Into<PathBuf>) -> Self {
        Self {
            store: ArtifactStore::new(workspace_root),
        }
    }

    /// Wraps an existing [`ArtifactStore`] directly.
    #[must_use]
    pub const fn from_store(store: ArtifactStore) -> Self {
        Self { store }
    }

    /// Underlying [`ArtifactStore`] handle (shared with `pica artifact` CLI).
    #[must_use]
    pub const fn store(&self) -> &ArtifactStore {
        &self.store
    }

    /// Lists all published artifacts ordered most-recently-updated first, with
    /// live-vs-latest drift indicators. Fails if `ledger.json` is unreadable or corrupt.
    pub fn list_artifacts(&self) -> Result<Vec<ArtifactSummary>, ArtifactServiceError> {
        let records = self.store.list()?;
        Ok(records
            .into_iter()
            .map(|record| {
                let latest_sha256 = record.revisions.last().map(|r| r.sha256.clone());
                let (live_file_exists, _, live_differs_from_latest) = self.live_drift(&record);
                ArtifactSummary {
                    id: record.id,
                    title: record.title,
                    path: record.path,
                    template: record.template,
                    latest_version: record.version,
                    revision_count: record.revisions.len(),
                    created_at: record.created_at,
                    updated_at: record.updated_at,
                    latest_sha256,
                    live_file_exists,
                    live_differs_from_latest,
                }
            })
            .collect())
    }

    /// Loads full revision history metadata for artifact `id`.
    pub fn inspect_history(&self, id: &str) -> Result<ArtifactHistoryView, ArtifactServiceError> {
        let record = self.require_record(id)?;
        let mut revisions_newest_first = record.revisions.clone();
        revisions_newest_first.sort_by_key(|rev| std::cmp::Reverse(rev.version));
        let (live_file_exists, live_sha256, live_differs_from_latest) = self.live_drift(&record);
        Ok(ArtifactHistoryView {
            record,
            revisions_newest_first,
            live_file_exists,
            live_sha256,
            live_differs_from_latest,
        })
    }

    /// Reads and SHA-256 verifies the exact Markdown snapshot for `(id, version)`.
    pub fn read_revision(
        &self,
        id: &str,
        version: u32,
    ) -> Result<ArtifactRevisionDetail, ArtifactServiceError> {
        let record = self.require_record(id)?;
        let revision = find_revision(&record, version)?.clone();
        let content = self.read_verified_snapshot(&record.id, &revision)?;
        Ok(ArtifactRevisionDetail { revision, content })
    }

    /// Computes a line-level diff report between any two recorded versions
    /// (`from_version` -> `to_version`) of artifact `id`.
    pub fn diff_revisions(
        &self,
        id: &str,
        from_version: u32,
        to_version: u32,
    ) -> Result<ArtifactDiffReport, ArtifactServiceError> {
        let record = self.require_record(id)?;
        let from_rev = find_revision(&record, from_version)?;
        let to_rev = find_revision(&record, to_version)?;
        let old_text = self.read_verified_snapshot(&record.id, from_rev)?;
        let new_text = self.read_verified_snapshot(&record.id, to_rev)?;
        Ok(diff_text(
            &record.id,
            &record.path,
            from_rev.version,
            to_rev.version,
            &old_text,
            &new_text,
        ))
    }

    /// Computes a diff report between the latest version (`vN`) and its immediate
    /// predecessor (`vN-1`), returning `Ok(None)` when the artifact has only 1 version.
    pub fn diff_latest(
        &self,
        id: &str,
    ) -> Result<Option<ArtifactDiffReport>, ArtifactServiceError> {
        let record = self.require_record(id)?;
        if record.revisions.len() < 2 {
            return Ok(None);
        }
        let prev = record.revisions[record.revisions.len() - 2].version;
        let latest = record.revisions[record.revisions.len() - 1].version;
        self.diff_revisions(&record.id, prev, latest).map(Some)
    }

    /// Compares a recorded revision `version` against the live document text
    /// (`live_content_override` if open in an editor buffer, otherwise disk at `record.path`).
    pub fn diff_against_live(
        &self,
        id: &str,
        version: u32,
        live_content_override: Option<&str>,
    ) -> Result<ArtifactDiffReport, ArtifactServiceError> {
        let record = self.require_record(id)?;
        let rev = find_revision(&record, version)?;
        let snapshot_text = self.read_verified_snapshot(&record.id, rev)?;
        let live_text = match live_content_override {
            Some(text) => text.to_owned(),
            None => self.read_live_file_text(&record.path)?,
        };
        Ok(diff_text(
            &record.id,
            &record.path,
            rev.version,
            record.version,
            &snapshot_text,
            &live_text,
        ))
    }

    /// Prepares a verified, sandbox-checked restore plan for `(id, target_version)`
    /// without mutating the workspace or ledger.
    pub fn prepare_restore(
        &self,
        id: &str,
        target_version: u32,
        live_content_override: Option<&str>,
    ) -> Result<ArtifactRestorePlan, ArtifactServiceError> {
        let record = self.require_record(id)?;
        let _ = validate_artifact_id(&record.id)?;
        let target_rev = find_revision(&record, target_version)?;
        let restored_content = self.read_verified_snapshot(&record.id, target_rev)?;
        let target_path = self.resolve_safe_target_path(&record.path)?;
        let next_version = record.version.saturating_add(1);

        let diff_vs_latest = if let Some(latest_rev) = record.revisions.last() {
            let latest_text = self.read_verified_snapshot(&record.id, latest_rev)?;
            Some(diff_text(
                &record.id,
                target_path.as_str(),
                latest_rev.version,
                next_version,
                &latest_text,
                &restored_content,
            ))
        } else {
            None
        };

        let live_text = live_content_override
            .map(str::to_owned)
            .or_else(|| self.read_live_file_text(&record.path).ok());
        let diff_vs_live = live_text.map(|live| {
            diff_text(
                &record.id,
                target_path.as_str(),
                record.version,
                next_version,
                &live,
                &restored_content,
            )
        });

        Ok(ArtifactRestorePlan {
            id: record.id.clone(),
            target_path,
            target_version: target_rev.version,
            current_latest_version: record.version,
            next_version,
            title: target_rev.title.clone(),
            template: target_rev.template.clone(),
            restored_sha256: target_rev.sha256.clone(),
            restored_content,
            diff_vs_latest,
            diff_vs_live,
        })
    }

    /// Records a previously applied [`ArtifactRestorePlan`] as a new monotonic
    /// revision `v(N+1)` in `.pica-cache/artifacts/ledger.json`.
    pub fn record_restored_revision(
        &self,
        plan: &ArtifactRestorePlan,
    ) -> Result<ArtifactRecord, ArtifactServiceError> {
        let actual_sha = sha256_hex(plan.restored_content.as_bytes());
        if actual_sha != plan.restored_sha256 {
            return Err(ArtifactServiceError::IntegrityMismatch {
                id: plan.id.clone(),
                version: plan.target_version,
                expected: plan.restored_sha256.clone(),
                actual: actual_sha,
            });
        }
        let target_path = self.resolve_safe_target_path(plan.target_path.as_str())?;
        Ok(self.store.record_publish(&ArtifactRecordInput {
            id: &plan.id,
            path: &target_path,
            template: &plan.template,
            title: &plan.title,
            content: &plan.restored_content,
        })?)
    }

    /// Safely restores `(id, target_version)` to the workspace file on disk and records
    /// the restored content as a new monotonic revision `v(N+1)` in `ledger.json`.
    pub fn restore_revision_to_disk(
        &self,
        id: &str,
        target_version: u32,
    ) -> Result<ArtifactRestoreResult, ArtifactServiceError> {
        let plan = self.prepare_restore(id, target_version, None)?;
        let target_path = self.resolve_safe_target_path(plan.target_path.as_str())?;
        let canonical_root = canonicalize_io(self.store.workspace_root())?;
        let target_abs = canonical_root.join(target_path.as_str());
        if let Some(parent) = target_abs.parent() {
            fs::create_dir_all(parent).map_err(|source| io_err(parent, source))?;
            let real_parent = canonicalize_io(parent)?;
            if !real_parent.starts_with(&canonical_root) {
                return Err(ArtifactServiceError::UnsafeTargetPath {
                    path: target_path.as_str().to_owned(),
                    reason: "target parent directory escapes canonical workspace root".to_owned(),
                });
            }
        }
        let _ = self.store.resolve_path(target_path.as_str())?;
        pica_settings::write_atomic(&target_abs, plan.restored_content.as_bytes())
            .map_err(|err| io_err(&target_abs, std::io::Error::other(err.to_string())))?;
        let updated_record = self.record_restored_revision(&plan)?;
        Ok(ArtifactRestoreResult {
            plan,
            updated_record,
        })
    }

    fn require_record(&self, id: &str) -> Result<ArtifactRecord, ArtifactServiceError> {
        self.store
            .get(id)?
            .ok_or_else(|| ArtifactServiceError::ArtifactNotFound(id.trim().to_owned()))
    }

    fn resolve_safe_target_path(&self, rel: &str) -> Result<WorkspacePath, ArtifactServiceError> {
        let resolved = self.store.resolve_path(rel)?;
        if let Some(first) = resolved.as_str().split('/').next()
            && RESERVED_INTERNAL_DIRS
                .iter()
                .any(|reserved| first.eq_ignore_ascii_case(reserved))
        {
            return Err(ArtifactServiceError::UnsafeTargetPath {
                path: resolved.as_str().to_owned(),
                reason: format!("refusing to write into reserved directory '{first}'"),
            });
        }
        Ok(resolved)
    }

    fn read_verified_snapshot(
        &self,
        id: &str,
        revision: &ArtifactRevision,
    ) -> Result<String, ArtifactServiceError> {
        validate_snapshot_rel(id, revision)?;
        let store_dir = self.store.store_dir();
        let snapshot_abs = store_dir.join(&revision.snapshot_rel);
        let canonical_store = canonicalize_io(store_dir)?;
        let canonical_snapshot = canonicalize_io(&snapshot_abs)?;
        if !canonical_snapshot.starts_with(&canonical_store) {
            return Err(ArtifactServiceError::InvalidSnapshotPath {
                id: id.to_owned(),
                version: revision.version,
                snapshot_rel: revision.snapshot_rel.clone(),
            });
        }
        let content = self.store.read_revision_content(revision)?;
        let actual_sha = sha256_hex(content.as_bytes());
        if !actual_sha.eq_ignore_ascii_case(&revision.sha256) {
            return Err(ArtifactServiceError::IntegrityMismatch {
                id: id.to_owned(),
                version: revision.version,
                expected: revision.sha256.clone(),
                actual: actual_sha,
            });
        }
        Ok(content)
    }

    fn live_file_abs(&self, rel: &str) -> Result<PathBuf, ArtifactServiceError> {
        let resolved = self.store.resolve_path(rel)?;
        Ok(canonicalize_io(self.store.workspace_root())?.join(resolved.as_str()))
    }

    fn live_drift(&self, record: &ArtifactRecord) -> (bool, Option<String>, bool) {
        let (exists, live_sha) = match self
            .live_file_abs(&record.path)
            .and_then(|abs| fs::read(&abs).map_err(|source| io_err(&abs, source)))
        {
            Ok(bytes) => (true, Some(sha256_hex(&bytes))),
            Err(_) => (false, None),
        };
        let differs = match (record.revisions.last(), live_sha.as_deref()) {
            (Some(rev), Some(live)) => !rev.sha256.eq_ignore_ascii_case(live),
            (Some(_), None) => true,
            _ => false,
        };
        (exists, live_sha, differs)
    }

    fn read_live_file_text(&self, rel: &str) -> Result<String, ArtifactServiceError> {
        let abs = self.live_file_abs(rel)?;
        fs::read_to_string(&abs).map_err(|source| io_err(&abs, source))
    }
}

fn canonicalize_io(path: &Path) -> Result<PathBuf, ArtifactServiceError> {
    fs::canonicalize(path).map_err(|source| io_err(path, source))
}

fn io_err(path: &Path, source: std::io::Error) -> ArtifactServiceError {
    ArtifactServiceError::Io {
        path: path.to_path_buf(),
        source,
    }
}

fn find_revision(
    record: &ArtifactRecord,
    version: u32,
) -> Result<&ArtifactRevision, ArtifactServiceError> {
    record
        .revisions
        .iter()
        .find(|rev| rev.version == version)
        .ok_or_else(|| ArtifactServiceError::RevisionNotFound {
            id: record.id.clone(),
            version,
        })
}

fn validate_snapshot_rel(
    id: &str,
    revision: &ArtifactRevision,
) -> Result<(), ArtifactServiceError> {
    let rel = revision.snapshot_rel.trim();
    let mut parts = Path::new(rel).components();
    let valid = !rel.is_empty()
        && parts
            .next()
            .is_some_and(|c| matches!(c, Component::Normal(_)))
        && parts.all(|c| matches!(c, Component::Normal(_)));
    if valid {
        Ok(())
    } else {
        Err(ArtifactServiceError::InvalidSnapshotPath {
            id: id.to_owned(),
            version: revision.version,
            snapshot_rel: revision.snapshot_rel.clone(),
        })
    }
}
