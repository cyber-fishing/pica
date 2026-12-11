//! Serializable plan, report, warning, progress, and incremental manifest types
//! for batch and single-document exports.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::ExportError;
use crate::runtime::RuntimeStatus;

/// Manifest file stored inside a batch export output directory for ownership
/// verification and `--incremental` skip detection.
pub const BATCH_MANIFEST_FILE: &str = ".pica-export-manifest.json";

/// Schema version of [`BatchManifest`].
pub const BATCH_MANIFEST_VERSION: u32 = 1;

/// Machine-readable category of a non-fatal (or `--strict`-fatal) export warning.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchWarningKind {
    /// A local link points to a file that does not exist.
    BrokenLink,
    /// An embedded media resource (image/audio/video) is missing or unreadable.
    MissingMedia,
    /// A link points to a Markdown note in the workspace outside the current batch.
    OutOfBatchLink,
    /// A local link or media path attempts to escape the workspace sandbox.
    SandboxEscape,
    /// Frontmatter `draft`/`publish` was malformed or unclear under visibility filtering.
    UnclearVisibility,
    /// The bundled Pandoc/Typst runtime is not ready (reported in `--dry-run`).
    RuntimeUnavailable,
    /// Other informational diagnostic (e.g. `.picaignore` syntax warning).
    Other,
}

/// One structured warning emitted during planning or execution.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchWarning {
    /// Machine-readable warning kind.
    pub kind: BatchWarningKind,
    /// Workspace-relative source note path (empty for batch-level warnings).
    pub source: String,
    /// The offending destination or item.
    pub target: String,
    /// Human-readable explanation.
    pub message: String,
}

/// Readiness summary of the bundled Pandoc/Typst runtime.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchRuntimeCheck {
    /// Whether the chosen format/options require the bundled Pandoc/Typst runtime.
    pub required: bool,
    /// `true` when the runtime is not required or verified ready.
    pub ready: bool,
    /// Verified Pandoc version when ready and required.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pandoc_version: Option<String>,
    /// Verified Typst version when ready and required.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub typst_version: Option<String>,
    /// Diagnostic detail when `required && !ready`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

impl BatchRuntimeCheck {
    /// Builds a check snapshot when no external runtime is required.
    #[must_use]
    pub fn not_required() -> Self {
        Self {
            required: false,
            ready: true,
            pandoc_version: None,
            typst_version: None,
            problem: None,
        }
    }

    /// Builds a check snapshot from a verified [`RuntimeStatus`].
    #[must_use]
    pub fn from_status(status: &RuntimeStatus) -> Self {
        match status {
            RuntimeStatus::Ready(rt) => Self {
                required: true,
                ready: true,
                pandoc_version: Some(rt.pandoc().version.clone()),
                typst_version: Some(rt.typst().version.clone()),
                problem: None,
            },
            _ => Self {
                required: true,
                ready: false,
                pandoc_version: None,
                typst_version: None,
                problem: Some(status.problem().unwrap_or("unknown").to_owned()),
            },
        }
    }
}

/// Execution status of one exported (or planned) note item.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchItemStatus {
    /// Planned to be exported (`--dry-run`).
    Planned,
    /// Successfully exported in this run.
    Exported,
    /// Skipped cleanly (unchanged under `--incremental`, or unstarted after `--fail-fast`).
    Skipped,
    /// Failed during conversion.
    Failed,
}

/// One planned or completed item in a batch or single export report.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchExportItem {
    /// Source note path (workspace-relative for batch, display path for single).
    pub source: String,
    /// Output path (batch-relative for batch, target file/dir for single).
    pub output: String,
    /// Outcome status.
    pub status: BatchItemStatus,
    /// Output size in bytes (0 in `--dry-run` unless preserved by `--incremental`).
    pub bytes: u64,
    /// Number of media assets referenced/copied for this item.
    pub assets: usize,
    /// Per-item warnings (broken links, missing media, out-of-batch links, etc.).
    pub warnings: Vec<BatchWarning>,
    /// Error message when `status == BatchItemStatus::Failed`.
    pub error: Option<String>,
}

/// Aggregate counters for the export report.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchExportSummary {
    /// Total notes in the plan/run.
    pub total: usize,
    /// Notes freshly exported (0 in `--dry-run`).
    pub exported: usize,
    /// Notes skipped (`--incremental` hit or `--fail-fast` unstarted).
    pub skipped: usize,
    /// Notes that failed.
    pub failed: usize,
    /// Distinct media asset files copied/staged during this run.
    pub assets_copied: usize,
    /// Total bytes written (or preserved) across exported outputs.
    pub total_bytes: u64,
    /// Wall-clock elapsed time in milliseconds.
    pub duration_ms: u64,
}

/// Stage reported to progress listeners (CLI or desktop Task Center).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchStage {
    /// Discovering inputs, filtering, and checking links/media.
    Planning,
    /// Converting notes concurrently into staging.
    Exporting,
    /// Writing manifest and atomically publishing staged output.
    Publishing,
    /// Finished.
    Completed,
}

/// Progress notification delivered via `&mut dyn FnMut(BatchExportProgress)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchExportProgress {
    /// Current pipeline stage.
    pub stage: BatchStage,
    /// Notes completed (exported, skipped, or failed) so far.
    pub done: usize,
    /// Total notes in the batch.
    pub total: usize,
    /// Workspace-relative source path of the note most recently processed.
    pub current_source: Option<String>,
}

/// Internal per-note plan metadata carried from `plan()` into `run()`.
#[derive(Clone, Debug)]
pub(crate) struct PlannedNoteDetail {
    /// Workspace-relative `/`-separated source path.
    pub source_rel: String,
    /// Canonical filesystem path of the source file.
    pub source_abs: PathBuf,
    /// Batch-relative `/`-separated output path.
    pub output_rel: String,
    /// Computed input fingerprint (source + media dependencies + cross-note map).
    pub input_digest: String,
    /// Whether this note can be skipped intact under `--incremental`.
    pub incremental_skip: bool,
    /// Existing intact output bytes when `incremental_skip` is true.
    pub existing_bytes: u64,
    /// Existing intact batch-relative asset paths when `incremental_skip` is true.
    pub existing_assets: Vec<String>,
    /// Per-note preflight warnings.
    pub warnings: Vec<BatchWarning>,
}

/// Complete, zero-write preflight plan returned by [`super::plan_batch_export`].
#[derive(Clone, Debug)]
pub struct BatchExportPlan {
    /// Canonical workspace root.
    pub workspace_root: PathBuf,
    /// Target output directory.
    pub output_dir: PathBuf,
    /// Canonical format name (e.g. `"markdown"`, `"pdf"`, `"json"`).
    pub format: String,
    /// Runtime readiness status.
    pub runtime: BatchRuntimeCheck,
    /// Planned items in deterministic sorted order.
    pub items: Vec<BatchExportItem>,
    /// Notes excluded by visibility/tag/glob filters.
    pub filtered_out: Vec<String>,
    /// Top-level and aggregated warnings.
    pub warnings: Vec<BatchWarning>,
    /// Aggregate summary for dry-run reporting.
    pub summary: BatchExportSummary,
    /// Internal plan metadata for execution.
    pub(crate) details: Vec<PlannedNoteDetail>,
    /// Batch-wide map from normalized source rel path to output rel path.
    pub(crate) target_map: BTreeMap<String, String>,
    /// Options digest stored into `.pica-export-manifest.json`.
    pub(crate) options_digest: String,
    /// Runtime fingerprint stored into `.pica-export-manifest.json`.
    pub(crate) runtime_fingerprint: String,
    /// Target directory state verified during planning.
    pub(crate) existing_dir: super::safety::ExistingBatchDir,
}

impl BatchExportPlan {
    /// Converts this dry-run plan into the canonical [`BatchExportReport`] JSON
    /// shape with `dry_run = true`.
    #[must_use]
    pub fn to_dry_run_report(&self, duration_ms: u64) -> BatchExportReport {
        let mut summary = self.summary;
        summary.duration_ms = duration_ms;
        BatchExportReport {
            mode: "batch".to_owned(),
            format: self.format.clone(),
            output_dir: self.output_dir.display().to_string(),
            dry_run: true,
            runtime: self.runtime.clone(),
            summary,
            items: self.items.clone(),
            warnings: self.warnings.clone(),
        }
    }
}

/// Final machine-readable export report shared by single-file and batch modes
/// (both `--dry-run` and real execution).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchExportReport {
    /// `"single"` or `"batch"`.
    pub mode: String,
    /// Canonical target format name (`"markdown"`, `"pdf"`, `"json"`, ...).
    pub format: String,
    /// Output directory (or target file parent / `"stdout"` for single-file JSON).
    pub output_dir: String,
    /// `true` when produced by `--dry-run` with zero disk writes.
    pub dry_run: bool,
    /// Bundled runtime readiness snapshot.
    pub runtime: BatchRuntimeCheck,
    /// Aggregate counts and timing.
    pub summary: BatchExportSummary,
    /// Per-note results in deterministic order.
    pub items: Vec<BatchExportItem>,
    /// Aggregated warnings across all notes and preflight checks.
    pub warnings: Vec<BatchWarning>,
}

impl BatchExportReport {
    /// Constructs a completed single-file report with the shared JSON schema.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn single_exported(
        source: &Path,
        output: &Path,
        format: &str,
        runtime: BatchRuntimeCheck,
        bytes: u64,
        assets: usize,
        duration_ms: u64,
    ) -> Self {
        let output_dir = output
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .display()
            .to_string();
        Self {
            mode: "single".to_owned(),
            format: format.to_owned(),
            output_dir,
            dry_run: false,
            runtime,
            summary: BatchExportSummary {
                total: 1,
                exported: 1,
                skipped: 0,
                failed: 0,
                assets_copied: assets,
                total_bytes: bytes,
                duration_ms,
            },
            items: vec![BatchExportItem {
                source: source.display().to_string(),
                output: output.display().to_string(),
                status: BatchItemStatus::Exported,
                bytes,
                assets,
                warnings: Vec::new(),
                error: None,
            }],
            warnings: Vec::new(),
        }
    }
}

/// Persisted incremental manifest written to `<output_dir>/.pica-export-manifest.json`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BatchManifest {
    /// Schema version ([`BATCH_MANIFEST_VERSION`]).
    pub version: u32,
    /// Format name (e.g. `"markdown"`, `"pdf"`).
    pub format: String,
    /// Runtime fingerprint or `"pure-rust"`.
    pub runtime_fingerprint: String,
    /// Hex SHA-256 digest of all export options that affect output bytes.
    pub options_digest: String,
    /// Per-note records keyed by workspace-relative source path.
    pub entries: BTreeMap<String, ManifestEntry>,
}

/// One note's incremental manifest entry.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ManifestEntry {
    /// Workspace-relative source path.
    pub source: String,
    /// Batch-relative output path.
    pub output: String,
    /// Combined SHA-256 of source bytes, media dependencies, and target links.
    pub input_digest: String,
    /// SHA-256 of the exported output file.
    pub output_sha256: String,
    /// Byte length of the exported output file.
    pub bytes: u64,
    /// Batch-relative paths of media assets referenced by this output.
    #[serde(default)]
    pub assets: Vec<String>,
}

impl BatchManifest {
    /// Loads and validates `.pica-export-manifest.json` from `dir`, returning
    /// `None` if absent, corrupt, or from an incompatible schema version.
    #[must_use]
    pub fn load(dir: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(dir.join(BATCH_MANIFEST_FILE)).ok()?;
        let manifest: Self = serde_json::from_str(&text).ok()?;
        (manifest.version == BATCH_MANIFEST_VERSION).then_some(manifest)
    }

    /// Writes `.pica-export-manifest.json` into `dir`.
    ///
    /// # Errors
    ///
    /// Returns an I/O error if serialization or file write fails.
    pub fn write(&self, dir: &Path) -> Result<(), ExportError> {
        let json = serde_json::to_string_pretty(self).map_err(|error| {
            ExportError::io(
                "encoding batch export manifest",
                std::io::Error::other(error),
            )
        })?;
        std::fs::write(dir.join(BATCH_MANIFEST_FILE), format!("{json}\n"))
            .map_err(|error| ExportError::io("writing batch export manifest", error))
    }
}

/// Lowercase hex SHA-256 of `bytes`.
#[must_use]
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Lowercase hex SHA-256 of a file on disk.
pub(crate) fn sha256_file(path: &Path) -> std::io::Result<String> {
    use std::io::Read as _;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0_u8; 32 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}
