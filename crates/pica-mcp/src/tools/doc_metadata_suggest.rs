//! `doc_metadata_suggest`: lossless CST-based frontmatter inspection and
//! metadata suggestion (`title`, `summary`, `slug`, canonical workspace `tags`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use pica_buffer::{Rope, TextSource};
use pica_editor::frontmatter_metadata;
use pica_markdown::cst::{child_of_kind, code_span_text};
use pica_markdown::{RedElement, RedNode, SyntaxKind, SyntaxTree, outline, slugify};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::workspace_tags::{collect_workspace_tags, extract_document_tags};
use super::{Tool, ToolContext, ToolKind, object_schema, parse_args};
use crate::error::ToolError;

const DEFAULT_MAX_TAGS: usize = 6;
const MAX_SUMMARY_CHARS: usize = 160;

pub(super) struct DocMetadataSuggest;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    max_tags: Option<usize>,
}

impl Tool for DocMetadataSuggest {
    fn name(&self) -> &'static str {
        "doc_metadata_suggest"
    }

    fn description(&self) -> &'static str {
        "Inspect a Markdown document's lossless CST and existing workspace tag taxonomy to \
         suggest canonical frontmatter fields (`title`, `summary`, `slug`, `tags`) and a \
         ready-to-apply `suggested_patch` reusing existing workspace tags."
    }

    fn input_schema(&self) -> Value {
        object_schema(
            json!({
                "path": { "type": "string", "description": "Workspace-relative Markdown path." },
                "max_tags": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 32,
                    "default": DEFAULT_MAX_TAGS,
                    "description": "Maximum number of suggested tags."
                },
            }),
            &["path"],
        )
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: Args = parse_args(args)?;
        let max_tags = args.max_tags.unwrap_or(DEFAULT_MAX_TAGS).clamp(1, 32);

        let opened = ctx.gate.open(&args.path)?;
        let workspace_tags = collect_workspace_tags(ctx.gate.workspace);
        let document = ctx.gate.session(opened.id)?;
        let text = document.text();
        let syntax = document.syntax();
        let current_fm = frontmatter_metadata(syntax, text);
        let headings = outline(syntax, text);
        let doc_tags = extract_document_tags(syntax, text);

        // 1. Title: existing frontmatter title -> first heading -> humanized filename stem.
        let existing_title = current_fm
            .as_ref()
            .and_then(|fm| fm.get("title"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let heading_title = headings
            .iter()
            .find(|h| h.level == 1 && !h.title.trim().is_empty())
            .or_else(|| headings.iter().find(|h| !h.title.trim().is_empty()))
            .map(|h| h.title.trim().to_owned());
        let filename_title = humanize_filename(opened.path.as_str());
        let suggested_title = existing_title
            .clone()
            .or(heading_title)
            .unwrap_or(filename_title);

        // 2. Summary: existing frontmatter summary/description -> first CST prose paragraph.
        let existing_summary = current_fm
            .as_ref()
            .and_then(|fm| fm.get("summary").or_else(|| fm.get("description")))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let paragraph_summary = first_paragraph_summary(syntax, text);
        let suggested_summary = existing_summary.clone().or(paragraph_summary);

        // 3. Slug: existing frontmatter slug -> slugify(title) -> slugify(stem).
        let existing_slug = current_fm
            .as_ref()
            .and_then(|fm| fm.get("slug"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let computed_slug = {
            let from_title = slugify(&suggested_title);
            if from_title.is_empty() {
                let stem = Path::new(opened.path.as_str())
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("note");
                let from_stem = slugify(stem);
                if from_stem.is_empty() {
                    "note".to_owned()
                } else {
                    from_stem
                }
            } else {
                from_title
            }
        };
        let suggested_slug = existing_slug.clone().unwrap_or(computed_slug);

        // 4. Tags: preserve canonical workspace spelling and match existing workspace tags
        //    against this document's title, headings, and prose!
        let canonical_by_lower: BTreeMap<String, String> = workspace_tags
            .tags
            .iter()
            .map(|t| (t.tag.to_lowercase(), t.tag.clone()))
            .collect();
        let canonicalize = |raw: &str| -> String {
            canonical_by_lower
                .get(&raw.to_lowercase())
                .cloned()
                .unwrap_or_else(|| raw.to_owned())
        };

        let mut corpus_parts = vec![suggested_title.clone()];
        for h in &headings {
            corpus_parts.push(h.title.clone());
        }
        corpus_parts.push(extract_body_plain_text(syntax, text));
        let corpus_lower = corpus_parts.join(" ").to_lowercase();

        let mut matched_workspace_tags: Vec<String> = Vec::new();
        for stat in &workspace_tags.tags {
            let tag_lower = stat.tag.to_lowercase();
            // Match either full tag or last segment of hierarchical tag (e.g. `area/rust` -> `rust`).
            let leaf = tag_lower.rsplit('/').next().unwrap_or(tag_lower.as_str());
            if leaf.chars().count() < 2 {
                continue;
            }
            if contains_term(&corpus_lower, &tag_lower) || contains_term(&corpus_lower, leaf) {
                matched_workspace_tags.push(stat.tag.clone());
            }
        }

        let mut seen = BTreeSet::new();
        let mut suggested_tags = Vec::new();
        let mut push_unique = |raw: &str| {
            if suggested_tags.len() >= max_tags {
                return;
            }
            let canon = canonicalize(raw);
            if seen.insert(canon.to_lowercase()) {
                suggested_tags.push(canon);
            }
        };
        for t in &doc_tags.frontmatter {
            push_unique(t);
        }
        for t in &doc_tags.inline {
            push_unique(t);
        }
        for t in &matched_workspace_tags {
            push_unique(t);
        }

        // Build ready-to-apply frontmatter patch.
        let mut patch = Map::new();
        if existing_title.is_none() {
            patch.insert("title".to_owned(), json!(suggested_title));
        }
        if existing_summary.is_none()
            && let Some(ref summary) = suggested_summary
        {
            patch.insert("summary".to_owned(), json!(summary));
        }
        if existing_slug.is_none() {
            patch.insert("slug".to_owned(), json!(suggested_slug));
        }
        if !suggested_tags.is_empty() && suggested_tags != doc_tags.frontmatter {
            patch.insert("tags".to_owned(), json!(suggested_tags));
        }

        let top_workspace_tags: Vec<Value> = workspace_tags
            .tags
            .iter()
            .take(20)
            .map(|t| {
                json!({
                    "tag": t.tag,
                    "count": t.count,
                    "document_count": t.documents.len(),
                })
            })
            .collect();

        Ok(json!({
            "path": opened.path.as_str(),
            "revision": opened.revision.get(),
            "current_frontmatter": current_fm,
            "suggestions": {
                "title": suggested_title,
                "summary": suggested_summary,
                "slug": suggested_slug,
                "tags": suggested_tags,
            },
            "tag_sources": {
                "existing_frontmatter": doc_tags.frontmatter,
                "inline": doc_tags.inline,
                "matched_workspace": matched_workspace_tags,
            },
            "suggested_patch": patch,
            "workspace_tags": top_workspace_tags,
        }))
    }
}

fn humanize_filename(path: &str) -> String {
    let stem = Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Untitled");
    let words: Vec<&str> = stem
        .split(['-', '_', ' '])
        .filter(|part| !part.is_empty())
        .collect();
    if words.is_empty() {
        return "Untitled".to_owned();
    }
    words
        .into_iter()
        .map(|w| {
            let mut chars = w.chars();
            match chars.next() {
                Some(first) => {
                    let mut out: String = first.to_uppercase().collect();
                    out.push_str(chars.as_str());
                    out
                }
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn first_paragraph_summary(syntax: &SyntaxTree, text: &Rope) -> Option<String> {
    for block in syntax.root().child_nodes() {
        if block.kind() != SyntaxKind::Paragraph {
            continue;
        }
        let Some(inline) = child_of_kind(&block, SyntaxKind::InlineContent) else {
            continue;
        };
        let resolved = syntax.inline(text, &inline);
        let mut plain = String::new();
        collect_plain_text(text, &resolved, &mut plain);
        let collapsed: String = plain.split_whitespace().collect::<Vec<_>>().join(" ");
        if collapsed.is_empty() {
            continue;
        }
        return Some(truncate_summary(&collapsed, MAX_SUMMARY_CHARS));
    }
    None
}

fn extract_body_plain_text(syntax: &SyntaxTree, text: &Rope) -> String {
    let mut out = String::new();
    for block in syntax.root().child_nodes() {
        if matches!(
            block.kind(),
            SyntaxKind::Frontmatter
                | SyntaxKind::FencedCodeBlock
                | SyntaxKind::IndentedCodeBlock
                | SyntaxKind::HtmlBlock
                | SyntaxKind::LinkReferenceDefinition
                | SyntaxKind::BlankLines
        ) {
            continue;
        }
        collect_block_plain_text(syntax, text, &block, &mut out);
        out.push(' ');
    }
    out
}

fn collect_block_plain_text(syntax: &SyntaxTree, text: &Rope, node: &RedNode, out: &mut String) {
    if node.kind() == SyntaxKind::InlineContent {
        let resolved = syntax.inline(text, node);
        collect_plain_text(text, &resolved, out);
        out.push(' ');
        return;
    }
    for child in node.child_nodes() {
        collect_block_plain_text(syntax, text, &child, out);
    }
}

fn collect_plain_text(text: &Rope, node: &RedNode, out: &mut String) {
    match node.kind() {
        SyntaxKind::CodeSpan => {
            out.push_str(&code_span_text(text, node, false));
            return;
        }
        SyntaxKind::Link => {
            if let Some(label) = child_of_kind(node, SyntaxKind::LinkText) {
                let s = text.slice(label.range());
                let trimmed = s
                    .strip_prefix('[')
                    .and_then(|x| x.strip_suffix(']'))
                    .unwrap_or(s.as_ref());
                out.push_str(trimmed);
            }
            return;
        }
        SyntaxKind::Image
        | SyntaxKind::InlineHtml
        | SyntaxKind::OpenDelim
        | SyntaxKind::CloseDelim
        | SyntaxKind::OpenMathDelim
        | SyntaxKind::CloseMathDelim => return,
        SyntaxKind::SoftBreak | SyntaxKind::HardBreak => {
            out.push(' ');
            return;
        }
        _ => {}
    }
    for child in node.children() {
        match child {
            RedElement::Node(child_node) => collect_plain_text(text, &child_node, out),
            RedElement::Token(token) => {
                let slice = text.slice(token.range());
                out.push_str(slice.as_ref());
            }
        }
    }
}

fn truncate_summary(input: &str, max_chars: usize) -> String {
    if input.chars().count() <= max_chars {
        return input.to_owned();
    }
    let mut byte_end = 0_usize;
    let mut last_space = None;
    for (idx, (byte_idx, ch)) in input.char_indices().enumerate() {
        if idx >= max_chars {
            break;
        }
        if ch.is_whitespace() {
            last_space = Some(byte_idx);
        }
        byte_end = byte_idx + ch.len_utf8();
    }
    let cut = last_space
        .filter(|&pos| pos * 2 >= byte_end)
        .unwrap_or(byte_end);
    let mut trimmed = input[..cut].trim_end().to_owned();
    trimmed.push('…');
    trimmed
}

/// Checks whether `term` appears in `haystack` (on ASCII word boundaries for
/// pure-ASCII terms, or direct substring for non-ASCII / CJK terms).
fn contains_term(haystack: &str, term: &str) -> bool {
    if term.is_empty() {
        return false;
    }
    if !term.is_ascii() {
        return haystack.contains(term);
    }
    let bytes = haystack.as_bytes();
    let needle = term.as_bytes();
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(term) {
        let abs = start + pos;
        let end = abs + needle.len();
        let before_ok = abs == 0 || !bytes[abs - 1].is_ascii_alphanumeric();
        let after_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}
