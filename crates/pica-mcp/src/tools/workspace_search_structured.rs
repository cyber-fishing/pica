//! `workspace_search_structured`: CST-enriched cross-file Markdown search
//! returning heading breadcrumbs, section slugs, block kinds, and associated
//! section images for every match.

use std::collections::HashMap;
use std::path::Path;

use pica_buffer::{BufferOffset, Rope};
use pica_editor::FindOptions;
use pica_markdown::{DialectFlags, OutlineItem, SyntaxTree, outline};
use pica_workspace::{SearchQuery, WorkspacePath};
use serde::Deserialize;
use serde_json::{Value, json};

use super::doc_read_multimodal::{block_kind_label, extract_images_in_range, heading_chain_at};
use super::{Tool, ToolContext, ToolKind, object_schema, parse_args};
use crate::error::ToolError;
use crate::sections::{Section, range_json, sections};

const DEFAULT_LIMIT: u64 = 30;
const MAX_LIMIT: u64 = 200;

pub(super) struct WorkspaceSearchStructured;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    query: String,
    #[serde(default)]
    regex: bool,
    #[serde(default)]
    case_sensitive: bool,
    #[serde(default)]
    whole_word: bool,
    limit: Option<u64>,
}

struct ParsedDoc {
    rope: Rope,
    syntax: SyntaxTree,
    headings: Vec<OutlineItem>,
    secs: Vec<Section>,
}

impl Tool for WorkspaceSearchStructured {
    fn name(&self) -> &'static str {
        "workspace_search_structured"
    }

    fn description(&self) -> &'static str {
        "Search every Markdown file in the workspace (including unsaved in-memory buffers) \
         and enrich each match with its enclosing heading breadcrumbs (`heading_path`), \
         `section_slug`, CST `block_kind`, and `section_images` located in that section."
    }

    fn input_schema(&self) -> Value {
        object_schema(
            json!({
                "query": { "type": "string", "description": "Text or regular expression to find." },
                "regex": { "type": "boolean", "default": false },
                "case_sensitive": { "type": "boolean", "default": false },
                "whole_word": { "type": "boolean", "default": false },
                "limit": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": MAX_LIMIT,
                    "default": DEFAULT_LIMIT,
                },
            }),
            &["query"],
        )
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: Args = parse_args(args)?;
        let limit = args.limit.unwrap_or(DEFAULT_LIMIT);
        if !(1..=MAX_LIMIT).contains(&limit) {
            return Err(ToolError::InvalidParams(format!(
                "limit must be between 1 and {MAX_LIMIT}"
            )));
        }
        let query = SearchQuery {
            pattern: args.query,
            options: FindOptions {
                case_sensitive: args.case_sensitive,
                whole_word: args.whole_word,
                regex: args.regex,
            },
            limit: usize::try_from(limit).unwrap_or(usize::MAX),
        };

        let snapshot = ctx.gate.workspace.snapshot();
        let workspace_root = ctx.gate.workspace.root().to_path_buf();
        let results = snapshot.search(&query)?;

        let mut parsed_cache: HashMap<String, Option<ParsedDoc>> = HashMap::new();
        let mut section_img_cache: HashMap<(String, usize, usize), Vec<Value>> = HashMap::new();

        let mut enriched_hits = Vec::with_capacity(results.hits.len());
        for hit in &results.hits {
            let key = hit.path.as_str().to_owned();
            let parsed = parsed_cache
                .entry(key.clone())
                .or_insert_with(|| load_parsed_doc(ctx, &workspace_root, &hit.path));

            let (heading_path, section_slug, block_kind, section_images) =
                if let Some(doc) = parsed.as_ref() {
                    let chain = heading_chain_at(&doc.headings, &doc.secs, hit.range.start);
                    let hp: Vec<String> = chain.iter().map(|h| h.title.clone()).collect();
                    let slug = chain.last().map(|h| h.slug.clone());
                    let sec_range = doc
                        .headings
                        .iter()
                        .zip(&doc.secs)
                        .filter(|(h, s)| {
                            h.range.start <= hit.range.start && hit.range.start < s.range.end
                        })
                        .map(|(_, s)| s.range.clone())
                        .next_back()
                        .unwrap_or_else(|| BufferOffset::ZERO..doc.rope.end());
                    let bkind = doc
                        .syntax
                        .top_level_index_at(hit.range.start)
                        .and_then(|idx| doc.syntax.top_level_block(idx))
                        .map_or("block", |b| block_kind_label(b.kind()));
                    let img_key = (key.clone(), sec_range.start.get(), sec_range.end.get());
                    let imgs = section_img_cache
                        .entry(img_key)
                        .or_insert_with(|| {
                            extract_images_in_range(
                                &workspace_root,
                                &hit.path,
                                &doc.rope,
                                &doc.syntax,
                                sec_range,
                            )
                        })
                        .clone();
                    (hp, slug, bkind, imgs)
                } else {
                    (Vec::new(), None, "block", Vec::new())
                };

            enriched_hits.push(json!({
                "path": hit.path.as_str(),
                "line": u64::from(hit.line) + 1,
                "range": range_json(&hit.range),
                "preview": hit.preview,
                "heading_path": heading_path,
                "section_slug": section_slug,
                "block_kind": block_kind,
                "section_images": section_images,
            }));
        }

        let skipped: Vec<&str> = results.skipped.iter().map(|p| p.as_str()).collect();
        Ok(json!({
            "hits": enriched_hits,
            "truncated": results.truncated,
            "skipped": skipped,
        }))
    }
}

fn load_parsed_doc(
    ctx: &ToolContext<'_>,
    workspace_root: &Path,
    path: &WorkspacePath,
) -> Option<ParsedDoc> {
    if let Some(id) = ctx
        .gate
        .workspace
        .open_documents()
        .find_map(|(id, p)| (p == path).then_some(id))
        && let Some(session) = ctx.gate.workspace.document(id)
    {
        let rope = session.text().clone();
        let syntax = session.syntax().clone();
        let headings = outline(&syntax, &rope);
        let secs = sections(&headings, rope.end());
        return Some(ParsedDoc {
            rope,
            syntax,
            headings,
            secs,
        });
    }
    let full = workspace_root.join(path.as_str());
    let raw = std::fs::read_to_string(full).ok()?;
    let rope = Rope::from(raw.as_str());
    let syntax = SyntaxTree::parse(&rope, DialectFlags::pica());
    let headings = outline(&syntax, &rope);
    let secs = sections(&headings, rope.end());
    Some(ParsedDoc {
        rope,
        syntax,
        headings,
        secs,
    })
}
