//! Per-note conversion pipelines used by the batch export runner:
//! Pandoc JSON AST, pure-Rust lossless CST Markdown (portable or plain), and
//! bundled Pandoc/Typst conversion.

use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use std::path::Path;

use pica_buffer::{BufferMetadata, Rope};
use pica_markdown::{DialectFlags, ExportDegradeTarget, SyntaxTree};
use pica_workspace::link_scan::{apply_span_replacements, split_local_destination};

use crate::assets::{PrepareOptions, degrade_if_enabled, prepare_export_within};
use crate::ast::{AstOptions, ImagePolicy, to_pandoc_with_glossary};
use crate::budget::Budget;
use crate::environment::ExportEnvironment;
use crate::error::ExportError;
use crate::glossary::export_markdown_with_glossary;
use crate::pandoc::{CancelToken, ExportFormat, ExportRequest};
use crate::portable::{PortableInput, SharedAssets, prepare_portable, supports_portable_directory};
use crate::runtime::ReadyRuntime;

use super::links::{
    ResolvedLocal, collect_cst_references, is_markdown_path, lookup_batch_target,
    relative_output_href, resolve_local_in_workspace, rewrite_pandoc_batch_links,
};
use super::media_store::SharedBatchMedia;
use super::report::{BatchExportPlan, PlannedNoteDetail, sha256_file, sha256_hex};
use super::{BatchExportRequest, BatchMediaLayout, BatchTargetFormat, LinkPolicy};

pub(super) struct RunContext<'a> {
    pub req: &'a BatchExportRequest,
    pub plan: &'a BatchExportPlan,
    pub environment: &'a dyn ExportEnvironment,
    pub runtime: Option<&'a ReadyRuntime>,
    pub cancel: &'a CancelToken,
    pub stage_root: &'a Path,
    pub shared_media: &'a SharedBatchMedia<'a>,
    pub shared_pandoc_assets: &'a SharedAssets,
    pub folded_map: &'a HashMap<String, Vec<String>>,
}

pub(super) enum ItemOutcome {
    Exported {
        bytes: u64,
        assets_used: Vec<String>,
        output_sha256: String,
    },
    IncrementalSkipped {
        bytes: u64,
        assets_used: Vec<String>,
        output_sha256: String,
    },
    Failed {
        message: String,
    },
}

pub(super) fn run_single_item(
    ctx: &RunContext<'_>,
    detail: &PlannedNoteDetail,
) -> Result<ItemOutcome, ExportError> {
    if ctx.cancel.is_cancelled() {
        return Err(ExportError::Cancelled);
    }
    if detail.incremental_skip {
        return copy_incremental_item(ctx, detail);
    }

    let result = match ctx.req.format {
        BatchTargetFormat::Json => export_note_json(ctx, detail),
        BatchTargetFormat::Markdown => export_note_markdown(ctx, detail),
        other => {
            let fmt = other
                .as_export_format()
                .ok_or_else(|| ExportError::invalid_argument("unexpected format"))?;
            export_note_pandoc(ctx, detail, fmt)
        }
    };

    match result {
        Ok((bytes, assets_used, output_sha256)) => Ok(ItemOutcome::Exported {
            bytes,
            assets_used,
            output_sha256,
        }),
        Err(ExportError::Cancelled) => Err(ExportError::Cancelled),
        Err(error) => Ok(ItemOutcome::Failed {
            message: error.to_string(),
        }),
    }
}

fn copy_incremental_item(
    ctx: &RunContext<'_>,
    detail: &PlannedNoteDetail,
) -> Result<ItemOutcome, ExportError> {
    let src_file = ctx.req.output_dir.join(&detail.output_rel);
    let dst_file = ctx.stage_root.join(&detail.output_rel);
    if let Some(parent) = dst_file.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| ExportError::io("creating staged output directory", e))?;
    }
    std::fs::copy(&src_file, &dst_file)
        .map_err(|e| ExportError::io("preserving incremental output", e))?;

    for asset_rel in &detail.existing_assets {
        ctx.shared_media
            .preserve_existing_asset(&ctx.req.output_dir, asset_rel)?;
    }

    let output_sha256 =
        sha256_file(&dst_file).map_err(|e| ExportError::io("hashing preserved output", e))?;
    Ok(ItemOutcome::IncrementalSkipped {
        bytes: detail.existing_bytes,
        assets_used: detail.existing_assets.clone(),
        output_sha256,
    })
}

fn read_note(detail: &PlannedNoteDetail) -> Result<(Rope, SyntaxTree), ExportError> {
    let bytes = std::fs::read(&detail.source_abs)
        .map_err(|e| ExportError::io(format!("reading {}", detail.source_abs.display()), e))?;
    let (rope, _) = BufferMetadata::decode(&bytes).map_err(|e| {
        ExportError::io(
            format!("decoding {}", detail.source_rel),
            std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()),
        )
    })?;
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    Ok((rope, tree))
}

fn export_note_json(
    ctx: &RunContext<'_>,
    detail: &PlannedNoteDetail,
) -> Result<(u64, Vec<String>, String), ExportError> {
    let (rope, tree) = read_note(detail)?;
    let degraded = degrade_if_enabled(
        &tree,
        &rope,
        Some(&ctx.req.custom_syntax),
        ExportDegradeTarget::Markdown,
    );
    let (active_tree, active_rope) = match &degraded {
        Some((r, t)) => (t, r),
        None => (&tree, &rope),
    };
    let options = AstOptions {
        images: if ctx.req.allow_remote_images {
            ImagePolicy::AllowRemote
        } else {
            ImagePolicy::WorkspaceRelative
        },
        glossary_mode: ctx.req.glossary_mode.unwrap_or_default(),
        ..AstOptions::default()
    };
    let mut doc = to_pandoc_with_glossary(
        active_tree,
        active_rope,
        &options,
        &ctx.req.workspace_glossary,
    );
    rewrite_pandoc_batch_links(
        doc.as_value_mut(),
        &ctx.plan.workspace_root,
        &detail.source_rel,
        &detail.output_rel,
        &ctx.plan.target_map,
        ctx.folded_map,
        ctx.req.link_policy,
    );
    let json = doc.to_json();
    write_staged_output(
        ctx.stage_root,
        &detail.output_rel,
        json.as_bytes(),
        Vec::new(),
    )
}

fn export_note_markdown(
    ctx: &RunContext<'_>,
    detail: &PlannedNoteDetail,
) -> Result<(u64, Vec<String>, String), ExportError> {
    let (mut rope, mut tree) = read_note(detail)?;
    if let Some((r, t)) = degrade_if_enabled(
        &tree,
        &rope,
        Some(&ctx.req.custom_syntax),
        ExportDegradeTarget::Markdown,
    ) {
        rope = r;
        tree = t;
    }
    if let Some(mode) = ctx.req.glossary_mode {
        let rendered =
            export_markdown_with_glossary(&tree, &rope, &ctx.req.workspace_glossary, mode);
        rope = Rope::from(rendered.as_str());
        tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    }

    let source_text = rope.to_string();
    let refs = collect_cst_references(&tree, &rope, &source_text);
    let mut replacements: Vec<(Range<usize>, String)> = Vec::new();
    let mut assets_used: BTreeSet<String> = BTreeSet::new();

    for r in refs {
        let Some((path_part, suffix_part)) = split_local_destination(&r.decoded) else {
            continue;
        };
        let ResolvedLocal::Inside {
            normalized_rel,
            real,
        } = resolve_local_in_workspace(&ctx.plan.workspace_root, &detail.source_rel, path_part)
        else {
            if !r.is_embed
                && ctx.req.link_policy == LinkPolicy::Plain
                && let Some((open, close)) = r.plain_unwrap
            {
                replacements.push((open, String::new()));
                replacements.push((close, String::new()));
            }
            continue;
        };

        if !r.is_embed
            && let Some(target_out) =
                lookup_batch_target(&ctx.plan.target_map, ctx.folded_map, &normalized_rel)
        {
            match ctx.req.link_policy {
                LinkPolicy::Plain => {
                    if let Some((open, close)) = r.plain_unwrap {
                        replacements.push((open, String::new()));
                        replacements.push((close, String::new()));
                    }
                }
                LinkPolicy::Rewrite | LinkPolicy::Strict => {
                    if let Some(dest_range) = r.dest_range {
                        let rewritten = format!(
                            "{}{suffix_part}",
                            relative_output_href(&detail.output_rel, target_out, true)
                        );
                        replacements.push((dest_range, rewritten));
                    }
                }
            }
            continue;
        }

        if ctx.req.portable
            && let Some(dest_range) = r.dest_range
            && let Some(real_path) = real.as_deref()
            && let Some((asset_rel, link_url)) =
                ctx.shared_media
                    .stage_media(real_path, &detail.output_rel, ctx.cancel)?
        {
            assets_used.insert(asset_rel);
            let rewritten = if suffix_part.is_empty() {
                link_url
            } else {
                format!("{link_url}{suffix_part}")
            };
            replacements.push((dest_range, rewritten));
            continue;
        }

        if !r.is_embed
            && ctx.req.link_policy == LinkPolicy::Plain
            && (real.is_none() || is_markdown_path(&normalized_rel))
            && let Some((open, close)) = r.plain_unwrap
        {
            replacements.push((open, String::new()));
            replacements.push((close, String::new()));
        }
    }

    let (output_md, _) = apply_span_replacements(&source_text, &mut replacements);
    write_staged_output(
        ctx.stage_root,
        &detail.output_rel,
        output_md.as_bytes(),
        assets_used.into_iter().collect(),
    )
}

fn export_note_pandoc(
    ctx: &RunContext<'_>,
    detail: &PlannedNoteDetail,
    format: ExportFormat,
) -> Result<(u64, Vec<String>, String), ExportError> {
    let runtime = ctx.runtime.ok_or_else(|| ExportError::RuntimeUnavailable {
        detail: "bundled export runtime is not ready".to_owned(),
    })?;
    let (rope, tree) = read_note(detail)?;
    let budget = Budget::starting_now(ctx.req.timeout, ctx.cancel);
    let doc_dir = detail
        .source_abs
        .parent()
        .unwrap_or(&ctx.plan.workspace_root);
    let out_file = ctx.stage_root.join(&detail.output_rel);
    if let Some(parent) = out_file.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| ExportError::io("creating staged output directory", e))?;
    }

    if ctx.req.portable && supports_portable_directory(format) {
        let depth = detail.output_rel.matches('/').count();
        let (stage_base, prefix, shared_ref, raw_assets_dir) = match &ctx.req.media_layout {
            BatchMediaLayout::SharedAssetsDir { dir } => (
                ctx.stage_root.to_path_buf(),
                "../".repeat(depth),
                Some(ctx.shared_pandoc_assets),
                dir.as_str(),
            ),
            BatchMediaLayout::PerNoteAssets { dir } => (
                out_file.parent().unwrap_or(ctx.stage_root).to_path_buf(),
                String::new(),
                None,
                dir.as_str(),
            ),
        };
        let assets_dir = crate::markdown_bundle::validate_assets_dir(raw_assets_dir)?;
        let mut prepared = prepare_portable(
            &PortableInput {
                tree: &tree,
                source: &rope,
                format,
                theme: ctx.req.theme,
                document_dir: doc_dir,
                resource_root: &ctx.plan.workspace_root,
                asset_prefix: &prefix,
                assets_dir: &assets_dir,
                deny: None,
                listed: None,
                shared_assets: shared_ref,
                custom_syntax: Some(&ctx.req.custom_syntax),
                workspace_glossary: &ctx.req.workspace_glossary,
                glossary_mode: ctx.req.glossary_mode.unwrap_or_default(),
            },
            &budget,
            Some(&stage_base),
        )?;
        rewrite_pandoc_batch_links(
            prepared.document.as_value_mut(),
            &ctx.plan.workspace_root,
            &detail.source_rel,
            &detail.output_rel,
            &ctx.plan.target_map,
            ctx.folded_map,
            ctx.req.link_policy,
        );
        let timeout = budget.remaining()?;
        ctx.environment.run(
            runtime,
            &ExportRequest {
                document: &prepared.document,
                format,
                output: &out_file,
                standalone: ctx.req.standalone,
                resource_paths: std::slice::from_ref(&stage_base),
                stylesheets: &prepared.stylesheets,
                embed_resources: false,
                staging_root: None,
                metadata: &[],
                timeout,
                cancel: Some(ctx.cancel),
            },
        )?;
        let assets_used: Vec<String> = prepared
            .images
            .asset_names()
            .map(|name| {
                let rel_prefix = stage_base
                    .strip_prefix(ctx.stage_root)
                    .ok()
                    .and_then(|p| p.to_str())
                    .filter(|s| !s.is_empty())
                    .map(|s| format!("{}/", s.replace('\\', "/")))
                    .unwrap_or_default();
                let rel = if assets_dir == "." {
                    format!("{rel_prefix}{name}")
                } else {
                    format!("{rel_prefix}{assets_dir}/{name}")
                };
                ctx.shared_media.record_external_asset(&rel);
                rel
            })
            .collect();
        let bytes = std::fs::metadata(&out_file)
            .map_err(|e| ExportError::io("inspecting exported output", e))?
            .len();
        let sha =
            sha256_file(&out_file).map_err(|e| ExportError::io("hashing exported output", e))?;
        return Ok((bytes, assets_used, sha));
    }

    let embed_html = format == ExportFormat::Html && ctx.req.standalone;
    let mut prepared = prepare_export_within(
        &tree,
        &rope,
        doc_dir,
        format,
        ctx.req.theme,
        &PrepareOptions {
            custom_syntax: Some(&ctx.req.custom_syntax),
            workspace_glossary: &ctx.req.workspace_glossary,
            glossary_mode: ctx.req.glossary_mode.unwrap_or_default(),
            resource_root: Some(&ctx.plan.workspace_root),
            link_only_html: format == ExportFormat::Html && !embed_html,
        },
        &budget,
    )?;
    rewrite_pandoc_batch_links(
        prepared.document_mut().as_value_mut(),
        &ctx.plan.workspace_root,
        &detail.source_rel,
        &detail.output_rel,
        &ctx.plan.target_map,
        ctx.folded_map,
        ctx.req.link_policy,
    );
    let mut resource_paths = vec![doc_dir.to_path_buf(), ctx.plan.workspace_root.clone()];
    resource_paths.extend_from_slice(prepared.resource_paths());
    let timeout = budget.remaining()?;
    ctx.environment.run(
        runtime,
        &ExportRequest {
            document: prepared.document(),
            format,
            output: &out_file,
            standalone: ctx.req.standalone,
            resource_paths: &resource_paths,
            stylesheets: prepared.stylesheets(),
            embed_resources: embed_html,
            staging_root: (format == ExportFormat::Pdf).then(|| prepared.root()),
            metadata: &[],
            timeout,
            cancel: Some(ctx.cancel),
        },
    )?;
    let bytes = std::fs::metadata(&out_file)
        .map_err(|e| ExportError::io("inspecting exported output", e))?
        .len();
    let sha = sha256_file(&out_file).map_err(|e| ExportError::io("hashing exported output", e))?;
    Ok((bytes, Vec::new(), sha))
}

fn write_staged_output(
    stage_root: &Path,
    output_rel: &str,
    bytes: &[u8],
    assets_used: Vec<String>,
) -> Result<(u64, Vec<String>, String), ExportError> {
    let out_file = stage_root.join(output_rel);
    if let Some(parent) = out_file.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| ExportError::io("creating staged output directory", e))?;
    }
    std::fs::write(&out_file, bytes).map_err(|e| ExportError::io("writing exported file", e))?;
    let sha = sha256_hex(bytes);
    Ok((bytes.len() as u64, assets_used, sha))
}
