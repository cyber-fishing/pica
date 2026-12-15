//! Zero-write single-document preflight planning (`--dry-run` / `--json`).

use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::Path;
use std::time::Instant;

use pica_buffer::BufferMetadata;
use pica_markdown::{CustomSyntaxRuleSet, DialectFlags, GlossaryEntry, SyntaxTree};
use pica_workspace::link_scan::split_local_destination;

use crate::ast::GlossaryExportMode;
use crate::environment::ExportEnvironment;
use crate::error::ExportError;
use crate::markdown_bundle::validate_assets_dir;
use crate::portable::{ensure_free, supports_portable_directory};

use super::BatchTargetFormat;
use super::discover::{is_strict_blocking, path_to_slash_rel, prepare_for_scan};
use super::links::{ResolvedLocal, collect_cst_references, resolve_local_in_workspace};
use super::report::{
    BatchExportItem, BatchExportReport, BatchExportSummary, BatchItemStatus, BatchRuntimeCheck,
    BatchWarning, BatchWarningKind,
};

/// Parameters for zero-write single-file `--dry-run` planning.
#[derive(Clone, Debug)]
pub struct SinglePlanRequest<'a> {
    /// Input Markdown file path.
    pub input: &'a Path,
    /// Optional workspace root (defaults to `input`'s parent directory).
    pub workspace_root: Option<&'a Path>,
    /// Target output path (`None` for `--to json` stdout).
    pub output: Option<&'a Path>,
    /// Target export format.
    pub format: BatchTargetFormat,
    /// Portable bundle/directory flag.
    pub portable: bool,
    /// Relative assets directory when `--portable` is set.
    pub assets_dir: &'a str,
    /// Optional CDN base URL for `--portable` Markdown.
    pub media_base_url: Option<&'a str>,
    /// Active custom syntax rules.
    pub custom_syntax: &'a CustomSyntaxRuleSet,
    /// Workspace/global glossary entries.
    pub workspace_glossary: &'a [GlossaryEntry],
    /// Optional glossary mode.
    pub glossary_mode: Option<GlossaryExportMode>,
    /// Strict check mode.
    pub strict: bool,
}

/// Produces a zero-write single-file dry-run report verifying input readability,
/// portable output safety, runtime readiness, referenced media, and broken links.
///
/// # Errors
///
/// Returns [`ExportError`] for invalid arguments, unreadable input, occupied
/// portable directory, or broken links/missing media under `strict`.
pub fn plan_single_export(
    req: &SinglePlanRequest<'_>,
    environment: &dyn ExportEnvironment,
) -> Result<BatchExportReport, ExportError> {
    let started = Instant::now();
    if req.portable {
        validate_assets_dir(req.assets_dir)?;
        if req.format == BatchTargetFormat::Markdown
            && let Some(base) = req.media_base_url
        {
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
        if let Some(export_fmt) = req.format.as_export_format()
            && !supports_portable_directory(export_fmt)
        {
            return Err(ExportError::invalid_argument(
                "a portable directory is available for HTML, Markdown, LaTeX and Typst only",
            ));
        }
        if let Some(output) = req.output {
            ensure_free(output)?;
        }
    }

    let bytes = std::fs::read(req.input)
        .map_err(|error| ExportError::io(format!("reading {}", req.input.display()), error))?;
    let (rope, _) = BufferMetadata::decode(&bytes).map_err(|error| {
        ExportError::io(
            format!("decoding {}", req.input.display()),
            std::io::Error::new(ErrorKind::InvalidData, error.to_string()),
        )
    })?;
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());

    let canonical_input = std::fs::canonicalize(req.input)
        .map_err(|error| ExportError::io(format!("resolving {}", req.input.display()), error))?;
    let doc_dir = canonical_input
        .parent()
        .ok_or_else(|| ExportError::invalid_argument("input file has no parent directory"))?;
    let workspace_root = match req.workspace_root {
        Some(ws) => std::fs::canonicalize(ws)
            .map_err(|error| ExportError::io(format!("resolving {}", ws.display()), error))?,
        None => doc_dir.to_path_buf(),
    };
    if !canonical_input.starts_with(&workspace_root) {
        return Err(ExportError::io(
            "path outside workspace sandbox",
            std::io::Error::new(
                ErrorKind::PermissionDenied,
                format!(
                    "{} is outside workspace {}",
                    req.input.display(),
                    workspace_root.display()
                ),
            ),
        ));
    }
    let source_rel = path_to_slash_rel(&canonical_input, &workspace_root)?;

    let (runtime_check, mut warnings) = if req.format.needs_runtime() {
        let status = environment.status();
        let check = BatchRuntimeCheck::from_status(&status);
        let mut w = Vec::new();
        if !check.ready {
            w.push(BatchWarning {
                kind: BatchWarningKind::RuntimeUnavailable,
                source: String::new(),
                target: req.format.name().to_owned(),
                message: format!(
                    "bundled export runtime is not ready: {}",
                    check.problem.as_deref().unwrap_or("unknown")
                ),
            });
        }
        (check, w)
    } else {
        (BatchRuntimeCheck::not_required(), Vec::new())
    };

    let (active_tree, active_rope) = prepare_for_scan(
        &tree,
        &rope,
        req.custom_syntax,
        req.format,
        req.workspace_glossary,
        req.glossary_mode,
    );
    let source_text = active_rope.to_string();
    let refs = collect_cst_references(&active_tree, &active_rope, &source_text);
    let mut item_warnings = Vec::new();
    let mut media_paths = BTreeSet::new();
    for r in refs {
        if r.dest_range.is_none() {
            continue;
        }
        let Some((path_part, _)) = split_local_destination(&r.decoded) else {
            continue;
        };
        match resolve_local_in_workspace(&workspace_root, &source_rel, path_part) {
            ResolvedLocal::SandboxEscape => item_warnings.push(BatchWarning {
                kind: BatchWarningKind::SandboxEscape,
                source: source_rel.clone(),
                target: r.decoded,
                message: "resource path escapes workspace sandbox".to_owned(),
            }),
            ResolvedLocal::Inside {
                normalized_rel,
                real,
            } => match real {
                Some(real_path) => {
                    if r.is_embed {
                        media_paths.insert(real_path);
                    }
                }
                None => item_warnings.push(BatchWarning {
                    kind: if r.is_embed {
                        BatchWarningKind::MissingMedia
                    } else {
                        BatchWarningKind::BrokenLink
                    },
                    source: source_rel.clone(),
                    target: r.decoded,
                    message: if r.is_embed {
                        format!("missing media resource ({normalized_rel})")
                    } else {
                        format!("broken local link ({normalized_rel})")
                    },
                }),
            },
        }
    }

    if req.strict {
        let blocking: Vec<&BatchWarning> = item_warnings
            .iter()
            .filter(|w| is_strict_blocking(w.kind))
            .collect();
        if let Some(first) = blocking.first() {
            return Err(ExportError::io(
                "strict export check failed",
                std::io::Error::new(
                    ErrorKind::InvalidData,
                    format!(
                        "{} broken link(s) or missing resource(s); first: {}: {}",
                        blocking.len(),
                        first.source,
                        first.target
                    ),
                ),
            ));
        }
    }
    warnings.extend(item_warnings.iter().cloned());

    let (output_dir_str, item_output) = match req.output {
        Some(out) if req.portable => {
            let fname = if req.format == BatchTargetFormat::Markdown {
                req.input
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("document.md")
                    .to_owned()
            } else {
                let stem = req
                    .input
                    .file_stem()
                    .and_then(|n| n.to_str())
                    .unwrap_or("document");
                format!("{stem}.{}", req.format.default_extension())
            };
            (
                out.display().to_string(),
                out.join(fname).display().to_string(),
            )
        }
        Some(out) => {
            let parent = out
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            (parent.display().to_string(), out.display().to_string())
        }
        None => ("stdout".to_owned(), "stdout".to_owned()),
    };

    let item = BatchExportItem {
        source: req.input.display().to_string(),
        output: item_output,
        status: BatchItemStatus::Planned,
        bytes: 0,
        assets: media_paths.len(),
        warnings: item_warnings,
        error: None,
    };

    Ok(BatchExportReport {
        mode: "single".to_owned(),
        format: req.format.name().to_owned(),
        output_dir: output_dir_str,
        dry_run: true,
        runtime: runtime_check,
        summary: BatchExportSummary {
            total: 1,
            exported: 0,
            skipped: 0,
            failed: 0,
            assets_copied: 0,
            total_bytes: 0,
            duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        },
        items: vec![item],
        warnings,
    })
}
