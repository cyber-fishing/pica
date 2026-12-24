//! `doc_format`: CST-verified Level 1/2 formatting (whole document or single
//! `block_ref`) routed through the same live/headless write gate as edits.

use pica_buffer::TextSource as _;
use pica_editor::format::{
    FormatLevel, FormatOptions, format_block_edits, format_edits_with_options,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Tool, ToolContext, ToolKind, parse_args};
use crate::error::{ErrorCode, ToolError, ToolFailure};
use crate::policy;
use crate::revision::RevisionToken;
use crate::verify_support::{parse_format_level, resolve_block_ref, resolve_block_ref_tracked};

pub(super) struct DocFormat;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    #[serde(default)]
    expected_revision: Option<u64>,
    #[serde(default)]
    block_ref: Option<String>,
    #[serde(default)]
    level: Option<u8>,
    #[serde(default)]
    cjk_spacing: bool,
    #[serde(default)]
    check_only: bool,
}

impl Tool for DocFormat {
    fn name(&self) -> &'static str {
        "doc_format"
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Write
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: Args = parse_args(args)?;
        let level_num = args.level.unwrap_or(1);
        let level = parse_format_level(level_num).map_err(ToolError::InvalidParams)?;
        let mut options = match level {
            FormatLevel::Strict => FormatOptions::strict(),
            FormatLevel::Constructive => FormatOptions::constructive(),
        }
        .with_cjk_spacing(args.cjk_spacing);

        if args.check_only {
            let opened = ctx.gate.open(&args.path)?;
            options.lint = ctx.gate.workspace.lint_config().clone();
            let doc = ctx.gate.session(opened.id)?;
            let (scoped_ref, edits) = if let Some(raw_ref) = args.block_ref.as_deref() {
                let block = resolve_block_ref(doc, raw_ref)?;
                let edits = format_block_edits(doc, block.range.clone(), &options);
                (Some(block.block_ref), edits)
            } else {
                (None, format_edits_with_options(doc, &options))
            };
            let hunks: Vec<Value> = edits
                .iter()
                .map(|edit| {
                    json!({
                        "start": edit.range.start.get(),
                        "end": edit.range.end.get(),
                        "before": doc.text().slice(edit.range.clone()).into_owned(),
                        "after": edit.replacement,
                    })
                })
                .collect();
            return Ok(json!({
                "path": opened.path.as_str(),
                "revision": opened.revision.get(),
                "level": level_num,
                "block_ref": scoped_ref,
                "changed": !edits.is_empty(),
                "edit_count": hunks.len(),
                "hunks": hunks,
                "dry_run": true,
                "applied": false,
            }));
        }

        if args.expected_revision.is_none() && args.block_ref.is_none() {
            return Err(ToolError::InvalidParams(
                "expected_revision is required unless block_ref or check_only is set".to_owned(),
            ));
        }

        // First compute edits on the opened document; if nothing needs formatting,
        // succeed cleanly without creating a no-op proposal or edit transaction.
        let mut preview_hunks: Vec<Value> = Vec::new();
        let mut resolved_block_ref: Option<String> = None;
        let mut tracked_ref = None;
        let mut no_changes_rev: Option<(String, u64)> = None;

        {
            let opened = match args.expected_revision {
                Some(rev) => ctx
                    .gate
                    .open_expecting(&args.path, RevisionToken::new(rev))?,
                None => ctx.gate.open(&args.path)?,
            };
            options.lint = ctx.gate.workspace.lint_config().clone();
            let doc = ctx.gate.session(opened.id)?;
            let edits = if let Some(raw_ref) = args.block_ref.as_deref() {
                let (block, tracked) = resolve_block_ref_tracked(doc, raw_ref)?;
                resolved_block_ref = Some(block.block_ref.clone());
                tracked_ref = tracked;
                format_block_edits(doc, block.range.clone(), &options)
            } else {
                format_edits_with_options(doc, &options)
            };
            if edits.is_empty() {
                no_changes_rev = Some((opened.path.as_str().to_owned(), opened.revision.get()));
            } else {
                preview_hunks = edits
                    .iter()
                    .map(|edit| {
                        json!({
                            "start": edit.range.start.get(),
                            "end": edit.range.end.get(),
                            "before": doc.text().slice(edit.range.clone()).into_owned(),
                            "after": edit.replacement,
                        })
                    })
                    .collect();
            }
        }

        if let Some((path, rev)) = no_changes_rev {
            return Ok(json!({
                "path": path,
                "revision": rev,
                "level": level_num,
                "block_ref": resolved_block_ref,
                "changed": false,
                "edit_count": 0,
                "hunks": [],
                "applied": false,
                "dry_run": ctx.dry_run,
            }));
        }

        let mut result = policy::submit(ctx, |gate| {
            let opened = match args.expected_revision {
                Some(rev) => gate.open_expecting(&args.path, RevisionToken::new(rev))?,
                None => gate.open(&args.path)?,
            };
            options.lint = gate.workspace.lint_config().clone();
            let doc = gate.session(opened.id)?;
            let edits = if let Some(raw_ref) = args.block_ref.as_deref() {
                let block = resolve_block_ref(doc, raw_ref)?;
                format_block_edits(doc, block.range.clone(), &options)
            } else {
                format_edits_with_options(doc, &options)
            };
            if edits.is_empty() {
                return Err(ToolFailure::new(
                    ErrorCode::InvalidEdit,
                    "document is already formatted",
                ));
            }
            gate.edits_action(&opened, edits)
        })?;

        if let Some(obj) = result.as_object_mut() {
            obj.insert("level".to_owned(), json!(level_num));
            obj.insert("changed".to_owned(), json!(true));
            obj.insert("edit_count".to_owned(), json!(preview_hunks.len()));
            obj.insert("hunks".to_owned(), Value::Array(preview_hunks));
            if let Some(ref br) = resolved_block_ref {
                obj.insert("block_ref".to_owned(), json!(br));
            }
            if let Some(tracked) = tracked_ref {
                obj.insert("tracked_refs".to_owned(), json!([tracked.to_value()]));
            }
        }
        Ok(result)
    }
}
