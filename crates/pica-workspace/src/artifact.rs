//! Pure-Markdown Artifact publishing ledger, revision history, CST validation,
//! and version diffing.
//!
//! Metadata and immutable prior revision snapshots are stored under
//! `<workspace>/.pica-cache/artifacts/` (with a local `.gitignore`), which
//! [`crate::visibility`] and site/backup scanners already exclude from the
//! user-visible workspace file tree.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use chrono::{Local, Utc};
use pica_buffer::Rope;
use pica_markdown::cst::{child_of_kind, has_token, link_target};
use pica_markdown::frontmatter::Frontmatter;
use pica_markdown::{DialectFlags, RedNode, SyntaxKind, SyntaxTree, TokenKind, outline, slugify};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use similar::{ChangeTag, TextDiff};

use crate::atomic::write_atomic;
use crate::error::WorkspaceError;
use crate::path::WorkspacePath;
use crate::resources::{TargetPathError, collect_targets_cancellable, resolve_target};
use crate::sandbox;
use crate::scan::ScanCancel;
use crate::session::WorkspaceConfig;

/// Subdirectory inside [`crate::WORKSPACE_CACHE_DIR`] (`.pica-cache`) holding artifact metadata.
pub const ARTIFACTS_SUBDIR: &str = "artifacts";
/// Ledger file name inside `.pica-cache/artifacts/`.
pub const ARTIFACT_LEDGER_FILE: &str = "ledger.json";
/// Current schema version of `ledger.json`.
pub const ARTIFACT_LEDGER_VERSION: u32 = 1;
/// Maximum UTF-8 byte length of an artifact identifier (`--id`).
pub const ARTIFACT_ID_MAX_BYTES: usize = 128;

/// Category of a pre-publish Markdown validation failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactValidationIssueKind {
    /// Required YAML/TOML frontmatter block is missing or malformed.
    MissingFrontmatterBlock,
    /// A required frontmatter key is absent or empty.
    MissingFrontmatterField,
    /// A required Markdown heading is absent from the CST outline.
    MissingHeading,
    /// A local image reference is missing, outside the workspace sandbox, or not a regular file.
    BrokenLocalImage,
}

/// One structured validation failure produced before writing an artifact.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactValidationIssue {
    /// Machine-readable issue category.
    pub kind: ArtifactValidationIssueKind,
    /// Missing key name, missing heading title, or broken image target.
    pub item: String,
    /// Clear, actionable explanation for the user or AI agent.
    pub message: String,
}

/// Structured result of validating candidate Markdown against a template before publishing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactValidationReport {
    /// `true` only when zero blocking validation issues were found.
    pub ok: bool,
    /// Best title inferred from frontmatter `title` or the first H1 heading.
    pub extracted_title: Option<String>,
    /// Date inferred from frontmatter `date` (`YYYY-MM-DD`), if present and valid.
    pub extracted_date: Option<String>,
    /// Frontmatter keys parsed from the leading YAML/TOML block.
    pub frontmatter_keys: Vec<String>,
    /// Top-level heading titles extracted from the `pica-markdown` CST.
    pub headings: Vec<String>,
    /// Blocking issues that must be resolved before publishing.
    pub issues: Vec<ArtifactValidationIssue>,
}

/// One immutable historical revision snapshot of a published artifact.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactRevision {
    /// Monotonic 1-based version number (`1`, `2`, `3`, ...).
    pub version: u32,
    /// RFC 3339 UTC timestamp when this version was recorded.
    pub published_at: String,
    /// Workspace-relative Markdown file path written for this version.
    pub path: String,
    /// Display title recorded for this version.
    pub title: String,
    /// Template ID used when publishing this version.
    pub template: String,
    /// Lowercase hex SHA-256 digest of the exact Markdown bytes.
    pub sha256: String,
    /// UTF-8 byte length of the published Markdown document.
    pub bytes: usize,
    /// Relative path inside `.pica-cache/artifacts/` to the saved snapshot file.
    pub snapshot_rel: String,
}

/// One published artifact tracked in the workspace ledger.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactRecord {
    /// Stable artifact identifier (`--id`).
    pub id: String,
    /// Current workspace-relative Markdown path.
    pub path: String,
    /// Template ID used by the latest publish.
    pub template: String,
    /// Current artifact title.
    pub title: String,
    /// Current 1-based version number.
    pub version: u32,
    /// RFC 3339 UTC timestamp of initial publish.
    pub created_at: String,
    /// RFC 3339 UTC timestamp of most recent publish.
    pub updated_at: String,
    /// Ordered history of all published revisions (`v1`..=`vN`).
    pub revisions: Vec<ArtifactRevision>,
}

/// Persisted JSON ledger of all artifacts published into a workspace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactLedger {
    /// Ledger schema version ([`ARTIFACT_LEDGER_VERSION`]).
    pub version: u32,
    /// Tracked artifacts sorted by `updated_at` / insertion order.
    pub artifacts: Vec<ArtifactRecord>,
}

impl Default for ArtifactLedger {
    fn default() -> Self {
        Self {
            version: ARTIFACT_LEDGER_VERSION,
            artifacts: Vec::new(),
        }
    }
}

/// Result of diffing two versions of a published artifact.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactDiff {
    /// Artifact identifier.
    pub id: String,
    /// Current workspace-relative Markdown path.
    pub path: String,
    /// Baseline version number (`vN-1`).
    pub from_version: u32,
    /// Newer version number (`vN`).
    pub to_version: u32,
    /// Whether any line changed between the two versions.
    pub changed: bool,
    /// Number of inserted lines.
    pub added_lines: usize,
    /// Number of deleted lines.
    pub removed_lines: usize,
    /// Standard unified diff text (`similar`).
    pub unified_diff: String,
}

/// Inputs for recording one published artifact revision into [`ArtifactStore`].
#[derive(Clone, Debug)]
pub struct ArtifactRecordInput<'a> {
    /// Stable artifact identifier.
    pub id: &'a str,
    /// Workspace-relative target Markdown path.
    pub path: &'a WorkspacePath,
    /// Template ID used.
    pub template: &'a str,
    /// Resolved human-readable title.
    pub title: &'a str,
    /// Exact Markdown text written for this revision.
    pub content: &'a str,
}

/// Workspace-scoped artifact ledger and revision snapshot store rooted at
/// `<workspace>/.pica-cache/artifacts/`.
#[derive(Clone, Debug)]
pub struct ArtifactStore {
    root: PathBuf,
    store_dir: PathBuf,
}

impl ArtifactStore {
    /// Opens an artifact store handle for a workspace rooted at `workspace_root`.
    /// Does not create directories until a write occurs.
    #[must_use]
    pub fn new(workspace_root: impl Into<PathBuf>) -> Self {
        let root = workspace_root.into();
        let store_dir = root.join(crate::WORKSPACE_CACHE_DIR).join(ARTIFACTS_SUBDIR);
        Self { root, store_dir }
    }

    /// Canonical workspace root path.
    #[must_use]
    pub fn workspace_root(&self) -> &Path {
        &self.root
    }

    /// Directory containing `ledger.json` and `revisions/`.
    #[must_use]
    pub fn store_dir(&self) -> &Path {
        &self.store_dir
    }

    /// Resolves a workspace-relative path against this store's canonical workspace root.
    pub fn resolve_path(&self, rel: &str) -> Result<WorkspacePath, WorkspaceError> {
        let canonical_root =
            fs::canonicalize(&self.root).map_err(|err| WorkspaceError::from_io(&self.root, err))?;
        sandbox::resolve(&canonical_root, rel)
    }

    /// Loads the current ledger, returning an empty default ledger when none exists yet.
    pub fn load_ledger(&self) -> Result<ArtifactLedger, WorkspaceError> {
        let ledger_path = self.store_dir.join(ARTIFACT_LEDGER_FILE);
        match fs::read_to_string(&ledger_path) {
            Ok(raw) => {
                serde_json::from_str::<ArtifactLedger>(&raw).map_err(|err| WorkspaceError::Io {
                    path: ledger_path,
                    source: std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!("corrupt artifact ledger: {err}"),
                    ),
                })
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(ArtifactLedger::default()),
            Err(err) => Err(WorkspaceError::from_io(&ledger_path, err)),
        }
    }

    /// Lists all tracked artifacts ordered with the most recently updated first.
    pub fn list(&self) -> Result<Vec<ArtifactRecord>, WorkspaceError> {
        let mut ledger = self.load_ledger()?;
        ledger.artifacts.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(ledger.artifacts)
    }

    /// Looks up one artifact record by exact or ASCII case-insensitive `id`.
    pub fn get(&self, id: &str) -> Result<Option<ArtifactRecord>, WorkspaceError> {
        let needle = id.trim();
        let ledger = self.load_ledger()?;
        Ok(ledger
            .artifacts
            .into_iter()
            .find(|rec| rec.id.eq_ignore_ascii_case(needle)))
    }

    /// Reads the saved Markdown text for one specific revision of an artifact.
    pub fn read_revision_content(
        &self,
        revision: &ArtifactRevision,
    ) -> Result<String, WorkspaceError> {
        let path = self.store_dir.join(&revision.snapshot_rel);
        fs::read_to_string(&path).map_err(|err| WorkspaceError::from_io(&path, err))
    }

    /// Reads the latest recorded revision content for `id`, if tracked.
    pub fn read_latest_content(&self, id: &str) -> Result<Option<String>, WorkspaceError> {
        let Some(record) = self.get(id)? else {
            return Ok(None);
        };
        let Some(latest) = record.revisions.last() else {
            return Ok(None);
        };
        Ok(Some(self.read_revision_content(latest)?))
    }

    /// Records a newly published or updated artifact revision, writing its
    /// immutable snapshot and updating `ledger.json` atomically.
    pub fn record_publish(
        &self,
        input: &ArtifactRecordInput<'_>,
    ) -> Result<ArtifactRecord, WorkspaceError> {
        let id = validate_artifact_id(input.id)?;
        self.ensure_store_dir()?;
        let mut ledger = self.load_ledger()?;
        let now = Utc::now().to_rfc3339();
        let digest = sha256_hex(input.content.as_bytes());
        let path_str = input.path.as_str().to_owned();

        let existing_idx = ledger
            .artifacts
            .iter()
            .position(|rec| rec.id.eq_ignore_ascii_case(&id));
        let next_version = existing_idx
            .map(|idx| ledger.artifacts[idx].version.saturating_add(1))
            .unwrap_or(1);

        let rev_dir_name = sanitize_revision_dir(&id);
        let snapshot_rel = format!("revisions/{rev_dir_name}/v{next_version:04}.md");
        let snapshot_abs = self.store_dir.join(&snapshot_rel);
        if let Some(parent) = snapshot_abs.parent() {
            fs::create_dir_all(parent).map_err(|err| WorkspaceError::from_io(parent, err))?;
        }
        write_atomic(&snapshot_abs, input.content.as_bytes())?;

        let revision = ArtifactRevision {
            version: next_version,
            published_at: now.clone(),
            path: path_str.clone(),
            title: input.title.to_owned(),
            template: input.template.to_owned(),
            sha256: digest,
            bytes: input.content.len(),
            snapshot_rel,
        };

        let updated_record = if let Some(idx) = existing_idx {
            let record = &mut ledger.artifacts[idx];
            record.path = path_str;
            record.template = input.template.to_owned();
            record.title = input.title.to_owned();
            record.version = next_version;
            record.updated_at = now;
            record.revisions.push(revision);
            record.clone()
        } else {
            let record = ArtifactRecord {
                id,
                path: path_str,
                template: input.template.to_owned(),
                title: input.title.to_owned(),
                version: next_version,
                created_at: now.clone(),
                updated_at: now,
                revisions: vec![revision],
            };
            ledger.artifacts.push(record.clone());
            record
        };

        self.save_ledger(&ledger)?;
        Ok(updated_record)
    }

    /// Computes a unified diff between the latest version (`vN`) and the
    /// immediately preceding version (`vN-1`) of artifact `id`.
    ///
    /// Returns `Ok(None)` when the artifact exists but only has a single version (`v1`).
    pub fn diff_latest(&self, id: &str) -> Result<Option<ArtifactDiff>, WorkspaceError> {
        let Some(record) = self.get(id)? else {
            return Err(WorkspaceError::NotFound {
                path: PathBuf::from(id),
            });
        };
        if record.revisions.len() < 2 {
            return Ok(None);
        }
        let prev = &record.revisions[record.revisions.len() - 2];
        let latest = &record.revisions[record.revisions.len() - 1];
        let old_text = self.read_revision_content(prev)?;
        let new_text = self.read_revision_content(latest)?;
        Ok(Some(compute_artifact_diff(
            &record.id,
            &record.path,
            prev.version,
            latest.version,
            &old_text,
            &new_text,
        )))
    }

    /// Allocates a fresh unique artifact ID derived from `seed` (used when `--id` is omitted).
    pub fn next_unique_id(&self, seed: &str) -> Result<String, WorkspaceError> {
        let ledger = self.load_ledger()?;
        let base = sanitize_artifact_id_seed(seed);
        let exists = |cand: &str| {
            ledger
                .artifacts
                .iter()
                .any(|rec| rec.id.eq_ignore_ascii_case(cand))
        };
        if !exists(&base) {
            return Ok(base);
        }
        for idx in 2..=9999_u32 {
            let candidate = format!("{base}-{idx}");
            if !exists(&candidate) {
                return Ok(candidate);
            }
        }
        Ok(format!("{base}-{}", Utc::now().timestamp()))
    }

    fn ensure_store_dir(&self) -> Result<(), WorkspaceError> {
        fs::create_dir_all(&self.store_dir)
            .map_err(|err| WorkspaceError::from_io(&self.store_dir, err))?;
        let gitignore = self.store_dir.join(".gitignore");
        if !gitignore.exists() {
            write_atomic(&gitignore, b"*\n")?;
        }
        Ok(())
    }

    fn save_ledger(&self, ledger: &ArtifactLedger) -> Result<(), WorkspaceError> {
        let ledger_path = self.store_dir.join(ARTIFACT_LEDGER_FILE);
        let encoded = serde_json::to_vec_pretty(ledger).map_err(|err| WorkspaceError::Io {
            path: ledger_path.clone(),
            source: std::io::Error::other(format!("serializing artifact ledger: {err}")),
        })?;
        write_atomic(&ledger_path, &encoded)
    }
}

/// Computes a unified diff between two Markdown versions using `similar`.
#[must_use]
pub fn compute_artifact_diff(
    id: &str,
    path: &str,
    from_version: u32,
    to_version: u32,
    old_text: &str,
    new_text: &str,
) -> ArtifactDiff {
    let diff = TextDiff::from_lines(old_text, new_text);
    let mut added_lines = 0_usize;
    let mut removed_lines = 0_usize;
    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Insert => added_lines += 1,
            ChangeTag::Delete => removed_lines += 1,
            ChangeTag::Equal => {}
        }
    }
    let from_header = format!("{path} (v{from_version})");
    let to_header = format!("{path} (v{to_version})");
    let unified = diff
        .unified_diff()
        .context_radius(3)
        .header(&from_header, &to_header)
        .to_string();
    ArtifactDiff {
        id: id.to_owned(),
        path: path.to_owned(),
        from_version,
        to_version,
        changed: added_lines > 0 || removed_lines > 0,
        added_lines,
        removed_lines,
        unified_diff: unified,
    }
}

/// Validates candidate Markdown against a template's required frontmatter keys,
/// required headings, and local image paths using Pica's lossless CST (`pica-markdown`).
#[must_use]
pub fn validate_artifact_markdown(
    workspace_root: &Path,
    workspace_config: WorkspaceConfig,
    target_path: &WorkspacePath,
    markdown: &str,
    required_frontmatter: &[String],
    required_headings: &[String],
) -> ArtifactValidationReport {
    let _ = workspace_config;
    let rope = Rope::from(markdown);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());

    let mut issues = Vec::new();
    let mut frontmatter_keys = Vec::new();
    let mut extracted_title: Option<String> = None;
    let mut extracted_date: Option<String> = None;

    // 1. Frontmatter via CST (SyntaxKind::Frontmatter + Frontmatter::read).
    let frontmatter_map = tree
        .top_level_block(0)
        .and_then(|block| Frontmatter::read(&rope, &block))
        .and_then(|fm| fm.metadata());

    match &frontmatter_map {
        Some(map) => {
            frontmatter_keys = map.keys().cloned().collect();
            if let Some(title) = map.get("title").and_then(non_empty_metadata_string) {
                extracted_title = Some(title);
            }
            if let Some(date) = map.get("date").and_then(non_empty_metadata_string)
                && is_iso_date(&date)
            {
                extracted_date = Some(date);
            }
            for req in required_frontmatter {
                let key = req.trim();
                if key.is_empty() {
                    continue;
                }
                let present = map.get(key).is_some_and(metadata_value_non_empty);
                if !present {
                    issues.push(ArtifactValidationIssue {
                        kind: ArtifactValidationIssueKind::MissingFrontmatterField,
                        item: key.to_owned(),
                        message: format!("Frontmatter is missing required non-empty field `{key}`"),
                    });
                }
            }
        }
        None => {
            if !required_frontmatter.is_empty() {
                issues.push(ArtifactValidationIssue {
                    kind: ArtifactValidationIssueKind::MissingFrontmatterBlock,
                    item: "frontmatter".to_owned(),
                    message:
                        "Missing or invalid leading YAML (`---`) / TOML (`+++`) frontmatter block"
                            .to_owned(),
                });
                for req in required_frontmatter {
                    let key = req.trim();
                    if !key.is_empty() {
                        issues.push(ArtifactValidationIssue {
                            kind: ArtifactValidationIssueKind::MissingFrontmatterField,
                            item: key.to_owned(),
                            message: format!("Frontmatter is missing required field `{key}`"),
                        });
                    }
                }
            }
        }
    }

    // 2. Headings via CST (`pica_markdown::outline`).
    let outline_items = outline(&tree, &rope);
    let headings: Vec<String> = outline_items
        .iter()
        .map(|item| item.title.clone())
        .collect();
    if extracted_title.is_none() {
        extracted_title = outline_items
            .iter()
            .find(|item| item.level == 1 && !item.title.trim().is_empty())
            .or_else(|| {
                outline_items
                    .iter()
                    .find(|item| !item.title.trim().is_empty())
            })
            .map(|item| item.title.clone());
    }
    for req in required_headings {
        let needed = req.trim();
        if needed.is_empty() {
            continue;
        }
        let needed_slug = slugify(needed);
        let found = outline_items.iter().any(|item| {
            item.title.trim().eq_ignore_ascii_case(needed)
                || (!needed_slug.is_empty() && slugify(&item.title) == needed_slug)
        });
        if !found {
            issues.push(ArtifactValidationIssue {
                kind: ArtifactValidationIssueKind::MissingHeading,
                item: needed.to_owned(),
                message: format!("Document is missing required heading `## {needed}`"),
            });
        }
    }

    // 3. Local image link verification via CST (NO regex).
    let mut seen_broken = BTreeSet::new();
    let mut targets = Vec::new();
    collect_targets_cancellable(&tree, &rope, &mut targets, &ScanCancel::new());
    for target in targets.iter().filter(|t| t.embed) {
        let check_err = match resolve_target(target_path, target) {
            Ok(Some(resolved)) => {
                match sandbox::check_real(workspace_root, &resolved, Path::new(resolved.as_str())) {
                    Ok(real) => match fs::metadata(&real) {
                        Ok(meta) if meta.is_file() => None,
                        Ok(_) => Some(format!(
                            "Local image target is not a regular file: `{}`",
                            target.destination
                        )),
                        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Some(format!(
                            "Local image does not exist in workspace: `{}` (resolved to `{}`)",
                            target.destination,
                            resolved.as_str()
                        )),
                        Err(err) => Some(format!(
                            "Local image cannot be read: `{}` ({err})",
                            target.destination
                        )),
                    },
                    Err(_) => Some(format!(
                        "Local image is outside the workspace sandbox or unresolvable: `{}`",
                        target.destination
                    )),
                }
            }
            Ok(None) => Some(format!(
                "Local image target is empty: `{}`",
                target.destination
            )),
            Err(TargetPathError::InvalidEncoding) => Some(format!(
                "Local image target has invalid percent-encoding: `{}`",
                target.destination
            )),
            Err(TargetPathError::OutsideWorkspace) => Some(format!(
                "Local image escapes the workspace directory: `{}`",
                target.destination
            )),
        };
        if let Some(message) = check_err
            && seen_broken.insert(target.destination.clone())
        {
            issues.push(ArtifactValidationIssue {
                kind: ArtifactValidationIssueKind::BrokenLocalImage,
                item: target.destination.clone(),
                message,
            });
        }
    }

    // Also catch absolute filesystem paths or `file:` URIs inside CST `SyntaxKind::Image` nodes,
    // which `resources::is_local` skips because they are not workspace-relative.
    for dest in collect_disallowed_absolute_images(&tree, &rope) {
        if seen_broken.insert(dest.clone()) {
            issues.push(ArtifactValidationIssue {
                kind: ArtifactValidationIssueKind::BrokenLocalImage,
                item: dest.clone(),
                message: format!(
                    "Image target must be a workspace-relative path, not an absolute/file path: `{dest}`"
                ),
            });
        }
    }

    ArtifactValidationReport {
        ok: issues.is_empty(),
        extracted_title,
        extracted_date,
        frontmatter_keys,
        headings,
        issues,
    }
}

/// Extracts metadata hints (`title` and `date`) from Markdown via CST before target path planning.
#[must_use]
pub fn inspect_artifact_metadata(markdown: &str) -> (Option<String>, Option<String>) {
    let rope = Rope::from(markdown);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let fm = tree
        .top_level_block(0)
        .and_then(|block| Frontmatter::read(&rope, &block))
        .and_then(|fm| fm.metadata());
    let mut title = fm
        .as_ref()
        .and_then(|map| map.get("title"))
        .and_then(non_empty_metadata_string);
    let date = fm
        .as_ref()
        .and_then(|map| map.get("date"))
        .and_then(non_empty_metadata_string)
        .filter(|d| is_iso_date(d));
    if title.is_none() {
        let items = outline(&tree, &rope);
        title = items
            .iter()
            .find(|item| item.level == 1 && !item.title.trim().is_empty())
            .or_else(|| items.iter().find(|item| !item.title.trim().is_empty()))
            .map(|item| item.title.clone());
    }
    (title, date)
}

/// Expands a template's `output_dir_template` + `filename_template` into a safe,
/// sandbox-checked [`WorkspacePath`] inside `workspace_root`.
pub fn resolve_artifact_target_path(
    workspace_root: &Path,
    output_dir_template: &str,
    filename_template: &str,
    template_id: &str,
    artifact_id: &str,
    title: &str,
    date_override: Option<&str>,
) -> Result<WorkspacePath, WorkspaceError> {
    let canonical_root = fs::canonicalize(workspace_root)
        .map_err(|err| WorkspaceError::from_io(workspace_root, err))?;
    let date = date_override
        .filter(|d| is_iso_date(d))
        .map(str::to_owned)
        .unwrap_or_else(|| Local::now().format("%Y-%m-%d").to_string());
    let slug_raw = slugify(title);
    let slug = if slug_raw.is_empty() {
        sanitize_path_token(artifact_id)
    } else {
        sanitize_path_token(&slug_raw)
    };
    let slug = if slug.is_empty() {
        "artifact".to_owned()
    } else {
        slug
    };
    let safe_id = sanitize_path_token(artifact_id);
    let safe_tpl = sanitize_path_token(template_id);

    let expand = |pattern: &str| -> String {
        pattern
            .replace("{date}", &date)
            .replace("{slug}", &slug)
            .replace("{id}", &safe_id)
            .replace("{template}", &safe_tpl)
    };

    let dir = expand(output_dir_template.trim());
    let mut file = expand(filename_template.trim());
    file = file.replace(['/', '\\'], "-");
    let lower = file.to_ascii_lowercase();
    if !lower.ends_with(".md") && !lower.ends_with(".markdown") {
        file.push_str(".md");
    }

    let combined = if dir.is_empty() {
        file
    } else {
        format!("{}/{file}", dir.trim_matches('/'))
    };
    sandbox::resolve(&canonical_root, &combined)
}

/// Validates an explicit `--id` value for safe storage in the ledger and snapshot directories.
pub fn validate_artifact_id(raw: &str) -> Result<String, WorkspaceError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > ARTIFACT_ID_MAX_BYTES {
        return Err(WorkspaceError::InvalidPath {
            path: PathBuf::from(raw),
            reason: "artifact id must be 1..=128 characters",
        });
    }
    if trimmed == "."
        || trimmed == ".."
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.chars().any(char::is_control)
    {
        return Err(WorkspaceError::InvalidPath {
            path: PathBuf::from(raw),
            reason: "artifact id must not contain path separators, '..' or control characters",
        });
    }
    Ok(trimmed.to_owned())
}

fn sanitize_artifact_id_seed(seed: &str) -> String {
    let mut out = String::new();
    for ch in seed.trim().chars() {
        if ch.is_alphanumeric() || matches!(ch, '-' | '_' | '.') {
            for low in ch.to_lowercase() {
                out.push(low);
            }
        } else if ch.is_whitespace() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches(['-', '.', '_']);
    if trimmed.is_empty() {
        format!("artifact-{}", Local::now().format("%Y-%m-%d"))
    } else {
        let mut end = 0;
        for (idx, ch) in trimmed.char_indices() {
            let next = idx + ch.len_utf8();
            if next > ARTIFACT_ID_MAX_BYTES.saturating_sub(8) {
                break;
            }
            end = next;
        }
        trimmed[..end].to_owned()
    }
}

fn sanitize_path_token(raw: &str) -> String {
    raw.trim()
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
        .collect::<String>()
        .trim_matches('.')
        .to_owned()
}

fn sanitize_revision_dir(id: &str) -> String {
    // Keep readable ASCII prefix + short hash suffix so case-insensitive filesystems
    // and non-ASCII IDs never collide inside `.pica-cache/artifacts/revisions/`.
    let mut prefix: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .take(40)
        .collect();
    prefix = prefix.trim_matches('-').to_owned();
    if prefix.is_empty() {
        prefix = "artifact".to_owned();
    }
    let hash = sha256_hex(id.as_bytes());
    let short = hash.get(..10).unwrap_or(&hash);
    format!("{prefix}-{short}")
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn metadata_value_non_empty(val: &serde_json::Value) -> bool {
    match val {
        serde_json::Value::Null => false,
        serde_json::Value::Bool(_) | serde_json::Value::Number(_) => true,
        serde_json::Value::String(s) => !s.trim().is_empty(),
        serde_json::Value::Array(items) => items.iter().any(metadata_value_non_empty),
        serde_json::Value::Object(map) => !map.is_empty(),
    }
}

fn non_empty_metadata_string(val: &serde_json::Value) -> Option<String> {
    match val {
        serde_json::Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        serde_json::Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn is_iso_date(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[..4].iter().all(u8::is_ascii_digit)
        && bytes[5..7].iter().all(u8::is_ascii_digit)
        && bytes[8..10].iter().all(u8::is_ascii_digit)
}

fn collect_disallowed_absolute_images(tree: &SyntaxTree, source: &Rope) -> Vec<String> {
    let mut found = Vec::new();
    let mut stack = vec![tree.root()];
    while let Some(node) = stack.pop() {
        match node.kind() {
            SyntaxKind::InlineContent => {
                if has_token(&node, TokenKind::OpenBracket) {
                    let resolved = tree.inline(source, &node);
                    collect_inline_disallowed_images(source, tree, &resolved, &mut found);
                }
            }
            _ => stack.extend(node.child_nodes()),
        }
    }
    found
}

fn collect_inline_disallowed_images(
    source: &Rope,
    tree: &SyntaxTree,
    root: &RedNode,
    out: &mut Vec<String>,
) {
    let mut stack = vec![root.clone()];
    while let Some(node) = stack.pop() {
        if node.kind() == SyntaxKind::Image
            && has_token(&node, TokenKind::OpenParen)
            && child_of_kind(&node, SyntaxKind::Destination).is_some()
            && let Some(target) = link_target(source, tree, &node)
        {
            let dest = target.destination.trim();
            let lower = dest.to_ascii_lowercase();
            if dest.starts_with('/') || dest.starts_with('\\') || lower.starts_with("file:") {
                out.push(target.destination);
            }
        }
        stack.extend(
            node.child_nodes().filter(|child| {
                !matches!(child.kind(), SyntaxKind::Destination | SyntaxKind::Title)
            }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validation_catches_missing_frontmatter_headings_and_broken_images() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        fs::create_dir_all(root.join("00-日报")).expect("dir");
        fs::create_dir_all(root.join(".pica-assets/images")).expect("assets");
        fs::write(root.join(".pica-assets/images/ok.png"), b"png").expect("img");

        let canonical_root = fs::canonicalize(root).expect("canonical");
        let target =
            sandbox::resolve(&canonical_root, "00-日报/2026-12-11-brief.md").expect("path");
        let bad_md = "# 每日简报\n\n## 今日概览\n\n![ok](../.pica-assets/images/ok.png)\n![missing](images/missing.png)\n![abs](/etc/passwd)\n";
        let report = validate_artifact_markdown(
            &canonical_root,
            WorkspaceConfig::default(),
            &target,
            bad_md,
            &["title".to_owned(), "date".to_owned(), "tags".to_owned()],
            &["今日概览".to_owned(), "核心进展".to_owned()],
        );
        assert!(!report.ok);
        assert!(
            report
                .issues
                .iter()
                .any(|i| i.kind == ArtifactValidationIssueKind::MissingFrontmatterBlock)
        );
        assert!(report.issues.iter().any(|i| {
            i.kind == ArtifactValidationIssueKind::MissingHeading && i.item == "核心进展"
        }));
        assert!(report.issues.iter().any(|i| {
            i.kind == ArtifactValidationIssueKind::BrokenLocalImage
                && i.item == "images/missing.png"
        }));
        assert!(report.issues.iter().any(|i| {
            i.kind == ArtifactValidationIssueKind::BrokenLocalImage && i.item == "/etc/passwd"
        }));

        let good_md = "---\ntitle: 每日简报\ndate: 2026-12-11\ntags: [daily]\n---\n\n# 每日简报\n\n## 今日概览\n\nok\n\n## 核心进展\n\n![ok](../.pica-assets/images/ok.png)\n![remote](https://example.com/chart.png)\n";
        let good_report = validate_artifact_markdown(
            &canonical_root,
            WorkspaceConfig::default(),
            &target,
            good_md,
            &["title".to_owned(), "date".to_owned(), "tags".to_owned()],
            &["今日概览".to_owned(), "核心进展".to_owned()],
        );
        assert!(good_report.ok, "{good_report:?}");
        assert_eq!(good_report.extracted_title.as_deref(), Some("每日简报"));
        assert_eq!(good_report.extracted_date.as_deref(), Some("2026-12-11"));
    }

    #[test]
    fn ledger_versions_snapshots_and_diffs_cleanly_inside_pica_cache() {
        let dir = tempfile::tempdir().expect("tempdir");
        let canonical_root = fs::canonicalize(dir.path()).expect("canonical");
        let store = ArtifactStore::new(&canonical_root);
        let path = sandbox::resolve(&canonical_root, "00-日报/2026-12-11-brief.md").expect("path");

        let v1 = store
            .record_publish(&ArtifactRecordInput {
                id: "2026-12-11",
                path: &path,
                template: "daily-brief",
                title: "每日简报",
                content: "# 每日简报\n\n- 完成 A\n",
            })
            .expect("record v1");
        assert_eq!(v1.version, 1);
        assert_eq!(v1.revisions.len(), 1);
        assert!(
            dir.path()
                .join(".pica-cache/artifacts/.gitignore")
                .is_file()
        );
        assert!(store.diff_latest("2026-12-11").expect("diff v1").is_none());

        let v2 = store
            .record_publish(&ArtifactRecordInput {
                id: "2026-12-11",
                path: &path,
                template: "daily-brief",
                title: "每日简报（修订）",
                content: "# 每日简报\n\n- 完成 A\n- 新增 B\n",
            })
            .expect("record v2");
        assert_eq!(v2.version, 2);
        assert_eq!(v2.revisions.len(), 2);

        let diff = store
            .diff_latest("2026-12-11")
            .expect("diff v2")
            .expect("has previous revision");
        assert_eq!(diff.from_version, 1);
        assert_eq!(diff.to_version, 2);
        assert!(diff.changed);
        assert_eq!(diff.added_lines, 1);
        assert_eq!(diff.removed_lines, 0);
        assert!(
            diff.unified_diff.contains("+- 新增 B"),
            "{}",
            diff.unified_diff
        );

        let list = store.list().expect("list");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "2026-12-11");
    }
}
