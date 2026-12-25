//! Zero-write preflight planning for batch exports (`plan_batch_export`).

use std::collections::HashSet;
use std::io::ErrorKind;
use std::path::Path;

use pica_buffer::BufferMetadata;
use pica_markdown::{CustomSyntaxRuleSet, DialectFlags, SyntaxTree, WORKSPACE_SYNTAX_FILE};
use pica_workspace::{
    PageVisibility, SiteVisibility, WorkspaceConfig, WorkspaceSession, page_front_matter_visibility,
};

use crate::environment::ExportEnvironment;
use crate::error::ExportError;
use crate::markdown_bundle::validate_assets_dir;
use crate::portable::supports_portable_directory;
use crate::runtime::RuntimeStatus;
use crate::site::collect_visibility;

use super::discover::{
    LoadedCandidate, analyze_note_references, assign_output_paths, check_incremental_hit,
    compute_options_digest, discover_candidates, is_strict_blocking,
};
use super::glob::{GlobPattern, matches_filters};
use super::links::build_folded_map;
use super::report::{
    BatchExportItem, BatchExportPlan, BatchExportSummary, BatchItemStatus, BatchManifest,
    BatchRuntimeCheck, BatchWarning, BatchWarningKind, PlannedNoteDetail,
};
use super::safety::{ExistingBatchDir, check_batch_output_dir};
use super::tags::{extract_note_tags_lower, normalize_tag_lower};
use super::{
    BatchExportRequest, BatchMediaLayout, BatchOutputMode, BatchTargetFormat,
    BatchVisibilityFilter, LinkPolicy,
};

/// Loads `<workspace_root>/.pica-syntax.toml` (when present) and merges it over
/// `global`, returning the enabled, conflict-free subset ready for export.
///
/// # Errors
///
/// Returns an [`ExportError`] if `.pica-syntax.toml` exists but cannot be read
/// or contains invalid TOML.
pub fn load_workspace_custom_syntax(
    workspace_root: &Path,
    global: &CustomSyntaxRuleSet,
) -> Result<CustomSyntaxRuleSet, ExportError> {
    let path = workspace_root.join(WORKSPACE_SYNTAX_FILE);
    let workspace_rules = match std::fs::read_to_string(&path) {
        Ok(text) => CustomSyntaxRuleSet::from_toml(&text).map_err(|error| {
            ExportError::io(
                format!("parsing {}", path.display()),
                std::io::Error::new(ErrorKind::InvalidData, error.to_string()),
            )
        })?,
        Err(error) if error.kind() == ErrorKind::NotFound => CustomSyntaxRuleSet::default(),
        Err(error) => {
            return Err(ExportError::io(
                format!("reading {}", path.display()),
                error,
            ));
        }
    };
    Ok(CustomSyntaxRuleSet::merge(global, &workspace_rules)
        .with_builtin_defaults()
        .active_safe_subset())
}

/// Validates request parameters, discovers notes, checks output safety and
/// runtime status, and computes a complete zero-write [`BatchExportPlan`].
///
/// # Errors
///
/// Returns [`ExportError`] on invalid options, sandbox escape on input paths,
/// unsafe/occupied output directory, flat filename collisions under
/// [`super::FlatCollisionPolicy::Error`], unreadable notes, or broken
/// links/media under `--strict` / [`LinkPolicy::Strict`].
pub fn plan_batch_export(
    req: &BatchExportRequest,
    environment: &dyn ExportEnvironment,
) -> Result<BatchExportPlan, ExportError> {
    validate_request(req)?;
    let canonical_workspace = std::fs::canonicalize(&req.workspace_root).map_err(|error| {
        ExportError::io(
            format!("resolving workspace {}", req.workspace_root.display()),
            error,
        )
    })?;
    if !canonical_workspace.is_dir() {
        return Err(ExportError::invalid_argument(format!(
            "workspace {} is not a directory",
            req.workspace_root.display()
        )));
    }
    let existing_dir =
        check_batch_output_dir(&canonical_workspace, &req.output_dir, req.overwrite)?;

    let (runtime_check, runtime_fingerprint, mut warnings) = check_runtime(req, environment);

    let session =
        WorkspaceSession::open_unwatched(&canonical_workspace, WorkspaceConfig::default())
            .map_err(|error| ExportError::io("opening workspace", std::io::Error::other(error)))?;
    let folder_rules = session.file_lister().folder_view_rules(false);
    if let Some(msg) = folder_rules.warning() {
        warnings.push(BatchWarning {
            kind: BatchWarningKind::Other,
            source: ".picaignore".to_owned(),
            target: ".picaignore".to_owned(),
            message: msg.to_owned(),
        });
    }
    let site_visibility = if req.visibility != BatchVisibilityFilter::All {
        collect_visibility(&session)?
    } else {
        SiteVisibility::default()
    };

    let candidates = discover_candidates(&session, &folder_rules, &canonical_workspace, req)?;
    let includes: Vec<GlobPattern> = req
        .include_globs
        .iter()
        .map(|g| GlobPattern::compile(g))
        .collect();
    let excludes: Vec<GlobPattern> = req
        .exclude_globs
        .iter()
        .map(|g| GlobPattern::compile(g))
        .collect();
    let wanted_tags: HashSet<String> = req
        .tags
        .iter()
        .filter_map(|t| normalize_tag_lower(t))
        .collect();

    let mut loaded: Vec<LoadedCandidate> = Vec::new();
    let mut filtered_out = Vec::new();
    for wp in candidates {
        let rel = wp.as_str().to_owned();
        if !matches_filters(&rel, &includes, &excludes) {
            filtered_out.push(rel);
            continue;
        }
        let abs = session.sandboxed_real_path(&wp).map_err(|error| {
            ExportError::io(
                format!("path outside workspace sandbox: {rel}"),
                std::io::Error::new(ErrorKind::PermissionDenied, error.to_string()),
            )
        })?;
        let bytes = std::fs::read(&abs)
            .map_err(|error| ExportError::io(format!("reading {}", abs.display()), error))?;
        let (rope, _) = BufferMetadata::decode(&bytes).map_err(|error| {
            ExportError::io(
                format!("decoding {rel}"),
                std::io::Error::new(ErrorKind::InvalidData, error.to_string()),
            )
        })?;
        let tree = SyntaxTree::parse(&rope, DialectFlags::pica());

        if req.visibility != BatchVisibilityFilter::All {
            if site_visibility.is_hidden(&rel) {
                filtered_out.push(rel);
                continue;
            }
            match page_front_matter_visibility(&tree, &rope) {
                PageVisibility::Published => {}
                PageVisibility::Hidden => {
                    filtered_out.push(rel);
                    continue;
                }
                PageVisibility::Unclear => {
                    warnings.push(BatchWarning {
                        kind: BatchWarningKind::UnclearVisibility,
                        source: rel.clone(),
                        target: rel.clone(),
                        message: "frontmatter draft/publish is unclear; note excluded".to_owned(),
                    });
                    filtered_out.push(rel);
                    continue;
                }
            }
        }

        if !wanted_tags.is_empty() {
            let note_tags = extract_note_tags_lower(&tree, &rope);
            if !wanted_tags.iter().any(|want| note_tags.contains(want)) {
                filtered_out.push(rel);
                continue;
            }
        }

        loaded.push(LoadedCandidate {
            source_rel: rel,
            source_abs: abs,
            bytes,
            rope,
            tree,
        });
    }

    let target_map = assign_output_paths(&loaded, req.format, req.layout)?;
    let folded_map = build_folded_map(&target_map);
    let options_digest = compute_options_digest(req, &target_map);
    let prev_manifest = if req.incremental && existing_dir == ExistingBatchDir::Manifest {
        BatchManifest::load(&req.output_dir)
    } else {
        None
    };

    let mut items = Vec::with_capacity(loaded.len());
    let mut details = Vec::with_capacity(loaded.len());
    let mut skipped_count = 0_usize;
    let mut total_bytes = 0_u64;
    let mut strict_blocking: Vec<BatchWarning> = Vec::new();
    let effective_strict = req.strict || req.link_policy == LinkPolicy::Strict;

    for cand in loaded {
        let output_rel = target_map
            .get(&cand.source_rel)
            .cloned()
            .unwrap_or_default();
        let analysis =
            analyze_note_references(&cand, &canonical_workspace, &target_map, &folded_map, req);
        for w in &analysis.warnings {
            if is_strict_blocking(w.kind) {
                strict_blocking.push(w.clone());
            }
        }
        warnings.extend(analysis.warnings.iter().cloned());

        let (incremental_skip, existing_bytes, existing_assets) = check_incremental_hit(
            prev_manifest.as_ref(),
            &req.output_dir,
            req.format.name(),
            &runtime_fingerprint,
            &options_digest,
            &cand.source_rel,
            &output_rel,
            &analysis.input_digest,
        );

        let status = if incremental_skip {
            skipped_count += 1;
            total_bytes += existing_bytes;
            BatchItemStatus::Skipped
        } else {
            BatchItemStatus::Planned
        };
        items.push(BatchExportItem {
            source: cand.source_rel.clone(),
            output: output_rel.clone(),
            status,
            bytes: existing_bytes,
            assets: analysis.planned_media_count,
            warnings: analysis.warnings.clone(),
            error: None,
        });
        details.push(PlannedNoteDetail {
            source_rel: cand.source_rel,
            source_abs: cand.source_abs,
            output_rel,
            input_digest: analysis.input_digest,
            incremental_skip,
            existing_bytes,
            existing_assets,
            warnings: analysis.warnings,
        });
    }

    if effective_strict && !strict_blocking.is_empty() {
        let first = &strict_blocking[0];
        return Err(ExportError::io(
            "strict export check failed",
            std::io::Error::new(
                ErrorKind::InvalidData,
                format!(
                    "{} broken link(s) or missing resource(s); first: {}: {}",
                    strict_blocking.len(),
                    first.source,
                    first.target
                ),
            ),
        ));
    }

    let summary = BatchExportSummary {
        total: items.len(),
        exported: 0,
        skipped: skipped_count,
        failed: 0,
        assets_copied: 0,
        total_bytes,
        duration_ms: 0,
    };

    Ok(BatchExportPlan {
        workspace_root: canonical_workspace,
        output_dir: req.output_dir.clone(),
        format: req.format.name().to_owned(),
        runtime: runtime_check,
        items,
        filtered_out,
        warnings,
        summary,
        details,
        target_map,
        options_digest,
        runtime_fingerprint,
        existing_dir,
    })
}

fn validate_request(req: &BatchExportRequest) -> Result<(), ExportError> {
    if req.output_mode == BatchOutputMode::Merge {
        return Err(ExportError::invalid_argument(
            "merged anthology export (--merge) is reserved for a future release",
        ));
    }
    if !req.all && req.inputs.is_empty() {
        return Err(ExportError::invalid_argument(
            "provide one or more input paths, or set all=true for workspace export",
        ));
    }
    if req.allow_remote_images && req.format != BatchTargetFormat::Json {
        return Err(ExportError::invalid_argument(
            "--allow-remote-images only applies to --to json",
        ));
    }
    if req.portable {
        let dir = match &req.media_layout {
            BatchMediaLayout::SharedAssetsDir { dir } | BatchMediaLayout::PerNoteAssets { dir } => {
                dir.as_str()
            }
        };
        validate_assets_dir(dir)?;
        if let Some(export_fmt) = req.format.as_export_format()
            && !supports_portable_directory(export_fmt)
        {
            return Err(ExportError::invalid_argument(
                "portable mode is available for Markdown, HTML, LaTeX and Typst only",
            ));
        }
        if let Some(base) = req.media_base_url.as_deref() {
            let trimmed = base.trim();
            if !trimmed.is_empty()
                && !trimmed.starts_with("https://")
                && !trimmed.starts_with("http://")
            {
                return Err(ExportError::invalid_argument(
                    "media_base_url must start with https:// or http://",
                ));
            }
        }
    }
    Ok(())
}

fn check_runtime(
    req: &BatchExportRequest,
    environment: &dyn ExportEnvironment,
) -> (BatchRuntimeCheck, String, Vec<BatchWarning>) {
    if !req.format.needs_runtime() {
        return (
            BatchRuntimeCheck::not_required(),
            "pure-rust".to_owned(),
            Vec::new(),
        );
    }
    let status = environment.status();
    let check = BatchRuntimeCheck::from_status(&status);
    let mut warnings = Vec::new();
    let fingerprint = match &status {
        RuntimeStatus::Ready(rt) => {
            let fp = rt.fingerprint();
            let hex: String = fp.iter().map(|b| format!("{b:02x}")).collect();
            format!(
                "pandoc:{};typst:{};fp:{hex}",
                rt.pandoc().version,
                rt.typst().version
            )
        }
        _ => {
            warnings.push(BatchWarning {
                kind: BatchWarningKind::RuntimeUnavailable,
                source: String::new(),
                target: req.format.name().to_owned(),
                message: format!(
                    "bundled export runtime is not ready: {}",
                    check.problem.as_deref().unwrap_or("unknown")
                ),
            });
            "unavailable".to_owned()
        }
    };
    (check, fingerprint, warnings)
}
