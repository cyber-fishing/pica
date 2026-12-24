//! `doc_diagnostics`: the diagnostics of a document with their quick fixes,
//! `block_ref` anchors, `can_auto_fix` flags, and structured `suggested_edit`s.

use pica_markdown::BlockIndex;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Tool, ToolContext, ToolKind, parse_args};
use crate::error::ToolError;
use crate::verify_support::{
    enrich_diagnostic_json, matches_filters, parse_severity, resolve_block_ref,
};

pub(super) struct DocDiagnostics;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    #[serde(default)]
    block_ref: Option<String>,
    #[serde(default)]
    rules: Option<Vec<String>>,
    #[serde(default)]
    severity: Option<String>,
}

impl Tool for DocDiagnostics {
    fn name(&self) -> &'static str {
        "doc_diagnostics"
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: Args = parse_args(args)?;
        let min_severity = args
            .severity
            .as_deref()
            .map(parse_severity)
            .transpose()
            .map_err(ToolError::InvalidParams)?;
        let rules = args.rules.unwrap_or_default();

        let opened = ctx.gate.open(&args.path)?;
        let set = ctx.gate.diagnostics(opened.id)?;
        let document = ctx.gate.session(opened.id)?;
        let (block_span, resolved_ref) = if let Some(ref raw_ref) = args.block_ref {
            let block = resolve_block_ref(document, raw_ref)?;
            (Some(block.range), Some(block.block_ref))
        } else {
            (None, None)
        };
        let blocks = BlockIndex::build(document.syntax(), document.text());
        let mut items = Vec::with_capacity(set.len());
        for diagnostic in &set {
            if !matches_filters(diagnostic, block_span.as_ref(), &rules, min_severity) {
                continue;
            }
            items.push(enrich_diagnostic_json(
                Some(opened.path.as_str()),
                document.text(),
                &blocks,
                diagnostic,
            ));
        }
        let mut payload = json!({
            "path": opened.path.as_str(),
            "revision": opened.revision.get(),
            "diagnostics": items,
        });
        if let Some(br) = resolved_ref
            && let Some(obj) = payload.as_object_mut()
        {
            obj.insert("block_ref".to_owned(), json!(br));
        }
        Ok(payload)
    }
}
