//! `workspace_search_structured`: CST-enriched cross-file Markdown search
//! returning heading breadcrumbs, section slugs, block kinds, and associated
//! section images for every match.

use std::collections::HashMap;
use std::path::Path;

use pica_buffer::{BufferOffset, Rope};
use pica_editor::{FindOptions, FindState};
use pica_markdown::{OutlineItem, SyntaxTree, outline};
use pica_workspace::{SearchHit, SearchQuery, WorkspacePath};
use serde::Deserialize;
use serde_json::{Value, json};

use super::doc_read_multimodal::{block_kind_label, extract_images_in_range, heading_chain_at};
use super::{Tool, ToolContext, ToolKind, parse_args};
use crate::error::{ErrorCode, ToolError, ToolFailure};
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

/// Pre-parsed Markdown document snapshot used for CST-enriched structured search.
pub struct ParsedSearchDoc {
    /// Immutable document text.
    pub rope: Rope,
    /// Lossless CST matching `rope`.
    pub syntax: SyntaxTree,
    /// Document outline headings.
    pub headings: Vec<OutlineItem>,
    /// Heading section byte extents aligned with `headings`.
    pub sections: Vec<Section>,
}

impl ParsedSearchDoc {
    /// Derives outline and section ranges from an already-parsed `(rope, syntax)` pair.
    #[must_use]
    pub fn from_parts(rope: Rope, syntax: SyntaxTree) -> Self {
        let headings = outline(&syntax, &rope);
        let secs = sections(&headings, rope.end());
        Self {
            rope,
            syntax,
            headings,
            sections: secs,
        }
    }
}

/// Runs `workspace_search_structured` directly over pre-parsed in-memory
/// documents (used by the warm background daemon) using the exact same
/// argument validation, preview slicing, and CST/image enrichment as the
/// snapshot-backed MCP tool.
///
/// # Errors
///
/// Returns [`ToolFailure`] with [`ErrorCode::InvalidArgument`] when `args` or
/// the regex/query pattern is invalid.
pub fn search_structured_in_memory<'a>(
    workspace_root: &Path,
    docs: impl IntoIterator<Item = (&'a WorkspacePath, &'a ParsedSearchDoc)>,
    skipped: &[WorkspacePath],
    args: &Value,
) -> Result<Value, ToolFailure> {
    let args: Args = serde_json::from_value(args.clone())
        .map_err(|err| ToolFailure::new(ErrorCode::InvalidArgument, err.to_string()))?;
    let limit = args.limit.unwrap_or(DEFAULT_LIMIT);
    if !(1..=MAX_LIMIT).contains(&limit) {
        return Err(ToolFailure::new(
            ErrorCode::InvalidArgument,
            format!("limit must be between 1 and {MAX_LIMIT}"),
        ));
    }
    let limit_usize = usize::try_from(limit).unwrap_or(usize::MAX);

    let mut finder = FindState::new();
    finder
        .set_query(
            &args.query,
            FindOptions {
                case_sensitive: args.case_sensitive,
                whole_word: args.whole_word,
                regex: args.regex,
            },
        )
        .map_err(|err| ToolFailure::new(ErrorCode::InvalidArgument, err.to_string()))?;
    let job = finder.job();

    let mut hits = Vec::new();
    let mut truncated = false;
    'docs: for (path, doc) in docs {
        let mut section_img_cache = HashMap::new();
        let mut stop = false;
        job.visit_line_matches(
            doc.rope.chunks(),
            || false,
            |matched| {
                if hits.len() >= limit_usize {
                    truncated = true;
                    stop = true;
                    return false;
                }
                let hit = SearchHit::from_match(path, None, matched);
                hits.push(enrich_structured_hit(
                    workspace_root,
                    Some(doc),
                    &hit,
                    &mut section_img_cache,
                ));
                true
            },
        );
        if stop {
            break 'docs;
        }
    }

    let skipped: Vec<&str> = skipped.iter().map(WorkspacePath::as_str).collect();
    Ok(json!({
        "hits": hits,
        "truncated": truncated,
        "skipped": skipped,
    }))
}

impl Tool for WorkspaceSearchStructured {
    fn name(&self) -> &'static str {
        "workspace_search_structured"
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

        // Hits are in document order. Keep one enriched document at a time
        // even if the query matches hundreds of large notes.
        let mut enriched_hits = Vec::with_capacity(results.hits.len());
        for group in results.hits.chunk_by(|a, b| a.path == b.path) {
            let parsed = snapshot
                .parsed_document(&group[0].path)
                .map(|(text, syntax)| ParsedSearchDoc::from_parts(text, syntax));
            let mut section_img_cache = HashMap::new();
            for hit in group {
                enriched_hits.push(enrich_structured_hit(
                    &workspace_root,
                    parsed.as_ref(),
                    hit,
                    &mut section_img_cache,
                ));
            }
        }

        let skipped: Vec<&str> = results.skipped.iter().map(|p| p.as_str()).collect();
        Ok(json!({
            "hits": enriched_hits,
            "truncated": results.truncated,
            "skipped": skipped,
        }))
    }
}

fn enrich_structured_hit(
    workspace_root: &Path,
    parsed: Option<&ParsedSearchDoc>,
    hit: &SearchHit,
    section_img_cache: &mut HashMap<(usize, usize), Vec<Value>>,
) -> Value {
    let path = &hit.path;
    let range = &hit.range;
    let (heading_path, section_slug, block_kind, section_images) = if let Some(doc) = parsed {
        let chain = heading_chain_at(&doc.headings, &doc.sections, range.start);
        let hp: Vec<String> = chain.iter().map(|h| h.title.clone()).collect();
        let slug = chain.last().map(|h| h.slug.clone());
        let sec_range = doc
            .headings
            .iter()
            .zip(&doc.sections)
            .filter(|(h, s)| h.range.start <= range.start && range.start < s.range.end)
            .map(|(_, s)| s.range.clone())
            .next_back()
            .unwrap_or_else(|| BufferOffset::ZERO..doc.rope.end());
        let bkind = doc
            .syntax
            .top_level_index_at(range.start)
            .and_then(|idx| doc.syntax.top_level_block(idx))
            .map_or("block", |b| block_kind_label(b.kind()));
        let img_key = (sec_range.start.get(), sec_range.end.get());
        let imgs = section_img_cache
            .entry(img_key)
            .or_insert_with(|| {
                extract_images_in_range(workspace_root, path, &doc.rope, &doc.syntax, sec_range)
            })
            .clone();
        (hp, slug, bkind, imgs)
    } else {
        (Vec::new(), None, "block", Vec::new())
    };

    json!({
        "path": path.as_str(),
        "line": u64::from(hit.line) + 1,
        "range": range_json(range),
        "preview": hit.preview,
        "heading_path": heading_path,
        "section_slug": section_slug,
        "block_kind": block_kind,
        "section_images": section_images,
    })
}
