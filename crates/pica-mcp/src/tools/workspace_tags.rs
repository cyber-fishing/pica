//! `workspace_tags`: CST-based workspace tag inventory (frontmatter + inline
//! `#tag`s) with usage frequency counts so AI agents reuse canonical tags.

use std::collections::{BTreeMap, BTreeSet};

use pica_buffer::{Rope, TextSource};
use pica_editor::frontmatter_metadata;
use pica_markdown::{DialectFlags, RedElement, RedNode, SyntaxKind, SyntaxTree, TokenKind};
use pica_workspace::{WorkspacePath, WorkspaceSession};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Tool, ToolContext, ToolKind, object_schema, parse_args};
use crate::error::ToolError;

pub(super) struct WorkspaceTags;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    prefix: Option<String>,
}

/// Tags extracted from a single Markdown document via its lossless CST.
#[derive(Clone, Debug, Default)]
pub(crate) struct DocumentTags {
    /// Tags declared in leading YAML/TOML frontmatter (`tags` / `tag`).
    pub(crate) frontmatter: Vec<String>,
    /// Inline `#tag` tokens parsed from CST inline content (excluding code,
    /// math, links, headings markers, HTML, and escapes).
    pub(crate) inline: Vec<String>,
}

/// Aggregated statistics for one canonical tag across the workspace.
#[derive(Clone, Debug)]
pub(crate) struct TagStats {
    pub(crate) tag: String,
    pub(crate) count: usize,
    pub(crate) frontmatter_count: usize,
    pub(crate) inline_count: usize,
    pub(crate) documents: BTreeSet<String>,
}

/// Whole-workspace tag scan summary.
#[derive(Clone, Debug)]
pub(crate) struct WorkspaceTagReport {
    pub(crate) total_documents: usize,
    pub(crate) tags: Vec<TagStats>,
    pub(crate) skipped: Vec<String>,
}

impl Tool for WorkspaceTags {
    fn name(&self) -> &'static str {
        "workspace_tags"
    }

    fn description(&self) -> &'static str {
        "Scan every Markdown document in the workspace using Pica's lossless CST (frontmatter \
         tags plus inline #tags, never matching inside code/math/links/HTML) and return existing \
         tags ordered by frequency so AI writers reuse canonical workspace tags."
    }

    fn input_schema(&self) -> Value {
        object_schema(
            json!({
                "limit": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "Optional maximum number of tags to return."
                },
                "prefix": {
                    "type": "string",
                    "description": "Optional case-insensitive prefix filter (e.g. 'area/')."
                },
            }),
            &[],
        )
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: Args = parse_args(args)?;
        let report = collect_workspace_tags(ctx.gate.workspace);
        let prefix = args
            .prefix
            .as_deref()
            .map(|p| p.trim().trim_start_matches('#').to_lowercase())
            .filter(|p| !p.is_empty());

        let mut tags: Vec<Value> = report
            .tags
            .iter()
            .filter(|stat| {
                prefix
                    .as_deref()
                    .is_none_or(|p| stat.tag.to_lowercase().starts_with(p))
            })
            .map(|stat| {
                let docs: Vec<&str> = stat.documents.iter().map(String::as_str).collect();
                json!({
                    "tag": stat.tag,
                    "count": stat.count,
                    "document_count": stat.documents.len(),
                    "frontmatter_count": stat.frontmatter_count,
                    "inline_count": stat.inline_count,
                    "documents": docs,
                })
            })
            .collect();

        let total_unique = tags.len();
        if let Some(limit) = args.limit {
            tags.truncate(limit);
        }

        Ok(json!({
            "workspace": ctx.gate.workspace.root().display().to_string(),
            "total_documents": report.total_documents,
            "total_unique_tags": total_unique,
            "tags": tags,
            "skipped": report.skipped,
        }))
    }
}

/// Scans all visible Markdown files in `workspace` (open in-memory buffers first,
/// then disk files) using `pica-markdown`'s CST — zero regex parsing.
pub(crate) fn collect_workspace_tags(workspace: &WorkspaceSession) -> WorkspaceTagReport {
    let index = workspace.workspace_index();
    let root = workspace.root();
    let mut open_by_path: BTreeMap<WorkspacePath, (Rope, SyntaxTree)> = BTreeMap::new();
    for (id, path) in workspace.open_documents() {
        if let Some(doc) = workspace.document(id) {
            open_by_path.insert(path.clone(), (doc.text().clone(), doc.syntax().clone()));
        }
    }

    // Group case-insensitively while preserving the most-frequent canonical spelling.
    let mut by_key: BTreeMap<String, TagAccumulator> = BTreeMap::new();
    let mut total_documents = 0_usize;

    for indexed in index.documents() {
        let path = indexed.path();
        let (rope, syntax) = if let Some((r, s)) = open_by_path.get(path) {
            (r.clone(), s.clone())
        } else {
            let full = root.join(path.as_str());
            let Ok(raw) = std::fs::read_to_string(full) else {
                continue;
            };
            let r = Rope::from(raw.as_str());
            let s = SyntaxTree::parse(&r, DialectFlags::pica());
            (r, s)
        };
        total_documents += 1;
        let doc_tags = extract_document_tags(&syntax, &rope);
        record_doc_tags(&mut by_key, path.as_str(), &doc_tags);
    }

    let mut tags: Vec<TagStats> = by_key.into_values().map(TagAccumulator::finish).collect();
    tags.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| b.documents.len().cmp(&a.documents.len()))
            .then_with(|| a.tag.cmp(&b.tag))
    });

    WorkspaceTagReport {
        total_documents,
        tags,
        skipped: index
            .skipped
            .iter()
            .map(|p| p.as_str().to_owned())
            .collect(),
    }
}

/// Extracts frontmatter tags and CST inline `#tags` from one parsed document.
pub(crate) fn extract_document_tags(syntax: &SyntaxTree, text: &Rope) -> DocumentTags {
    let mut out = DocumentTags::default();

    // 1. Frontmatter `tags` / `tag` fields via lossless CST frontmatter parser.
    if let Some(map) = frontmatter_metadata(syntax, text) {
        for key in ["tags", "tag"] {
            if let Some(val) = map.get(key) {
                extract_frontmatter_tag_value(val, &mut out.frontmatter);
            }
        }
    }

    // 2. Inline `#tag` tokens via CST traversal (never matches inside fences,
    //    indented code, math, HTML, links, images, escapes, or heading markers).
    for block in syntax.root().child_nodes() {
        collect_inline_tags_in_node(text, syntax, &block, &mut out.inline);
    }

    out
}

fn extract_frontmatter_tag_value(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(raw) => {
            for part in raw.split([',', ';']) {
                if let Some(tag) = normalize_tag(part) {
                    out.push(tag);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                if let Some(raw) = item.as_str()
                    && let Some(tag) = normalize_tag(raw)
                {
                    out.push(tag);
                }
            }
        }
        _ => {}
    }
}

fn normalize_tag(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_start_matches('#').trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return None;
    }
    if trimmed.chars().any(char::is_whitespace) {
        // Frontmatter strings like "ai writing" are valid tags if declared explicitly;
        // collapse internal runs of whitespace to single spaces.
        let collapsed: String = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
        return (!collapsed.is_empty()).then_some(collapsed);
    }
    Some(trimmed.to_owned())
}

fn collect_inline_tags_in_node(
    text: &Rope,
    syntax: &SyntaxTree,
    node: &RedNode,
    out: &mut Vec<String>,
) {
    match node.kind() {
        SyntaxKind::Frontmatter
        | SyntaxKind::FencedCodeBlock
        | SyntaxKind::IndentedCodeBlock
        | SyntaxKind::MathBlock
        | SyntaxKind::HtmlBlock
        | SyntaxKind::LinkReferenceDefinition
        | SyntaxKind::CodeSpan
        | SyntaxKind::InlineMath
        | SyntaxKind::Link
        | SyntaxKind::Image
        | SyntaxKind::Autolink
        | SyntaxKind::InlineHtml
        | SyntaxKind::Escape
        | SyntaxKind::FootnoteRef
        | SyntaxKind::HeadingMarker => return,
        SyntaxKind::InlineContent => {
            let resolved = syntax.inline(text, node);
            collect_inline_tags_in_resolved(text, &resolved, out);
            return;
        }
        _ => {}
    }
    for child in node.child_nodes() {
        collect_inline_tags_in_node(text, syntax, &child, out);
    }
}

fn collect_inline_tags_in_resolved(text: &Rope, node: &RedNode, out: &mut Vec<String>) {
    match node.kind() {
        SyntaxKind::CodeSpan
        | SyntaxKind::InlineMath
        | SyntaxKind::Link
        | SyntaxKind::Image
        | SyntaxKind::Autolink
        | SyntaxKind::InlineHtml
        | SyntaxKind::Escape
        | SyntaxKind::FootnoteRef => return,
        _ => {}
    }

    let children: Vec<RedElement> = node.children().collect();
    let mut i = 0;
    while i < children.len() {
        match &children[i] {
            RedElement::Node(child_node) => {
                collect_inline_tags_in_resolved(text, child_node, out);
                i += 1;
            }
            RedElement::Token(token) if token.kind() == TokenKind::HashRun => {
                let hash_slice = text.slice(token.range());
                if hash_slice.as_ref() == "#" && precedes_tag_boundary(text, &children, i) {
                    let mut tag = String::new();
                    let mut expected_start = token.range().end;
                    let mut j = i + 1;
                    while j < children.len() {
                        let RedElement::Token(next_tok) = &children[j] else {
                            break;
                        };
                        if next_tok.range().start != expected_start {
                            break;
                        }
                        if !is_tag_token_kind(next_tok.kind()) {
                            break;
                        }
                        let piece = text.slice(next_tok.range());
                        let mut valid_len = 0_usize;
                        let mut stopped_early = false;
                        for ch in piece.chars() {
                            if is_inline_tag_char(ch) {
                                valid_len += ch.len_utf8();
                            } else {
                                stopped_early = true;
                                break;
                            }
                        }
                        if valid_len == 0 {
                            break;
                        }
                        tag.push_str(&piece[..valid_len]);
                        expected_start = next_tok.range().end;
                        j += 1;
                        if stopped_early {
                            break;
                        }
                    }
                    let cleaned = tag.trim_end_matches(['/', '-', '_']);
                    if is_valid_inline_tag(cleaned) {
                        out.push(cleaned.to_owned());
                    }
                    i = j;
                } else {
                    i += 1;
                }
            }
            RedElement::Token(_) => {
                i += 1;
            }
        }
    }
}

fn precedes_tag_boundary(text: &Rope, siblings: &[RedElement], index: usize) -> bool {
    if index == 0 {
        return true;
    }
    match &siblings[index - 1] {
        RedElement::Node(prev) => matches!(
            prev.kind(),
            SyntaxKind::SoftBreak | SyntaxKind::HardBreak | SyntaxKind::OpenDelim
        ),
        RedElement::Token(prev) => match prev.kind() {
            TokenKind::Whitespace
            | TokenKind::LineEnding
            | TokenKind::OpenParen
            | TokenKind::OpenBracket
            | TokenKind::Pipe => true,
            TokenKind::OtherPunct => {
                let s = text.slice(prev.range());
                s.chars()
                    .next_back()
                    .is_none_or(|c| !c.is_alphanumeric() && c != '_' && c != '/')
            }
            _ => false,
        },
    }
}

fn is_tag_token_kind(kind: TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Text | TokenKind::HyphenRun | TokenKind::UnderscoreRun | TokenKind::OtherPunct
    )
}

fn is_inline_tag_char(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '-' | '_' | '/')
}

fn is_valid_inline_tag(tag: &str) -> bool {
    if tag.is_empty() || tag.len() > 128 || tag.starts_with('/') {
        return false;
    }
    // Require at least one alphabetic / CJK letter so pure numbers like `#123`
    // (issue references) are not classified as tags.
    tag.chars().any(char::is_alphabetic)
}

struct TagAccumulator {
    spellings: BTreeMap<String, usize>,
    count: usize,
    frontmatter_count: usize,
    inline_count: usize,
    documents: BTreeSet<String>,
}

impl TagAccumulator {
    fn finish(self) -> TagStats {
        let canonical = self
            .spellings
            .into_iter()
            .max_by(|(a_name, a_cnt), (b_name, b_cnt)| {
                a_cnt.cmp(b_cnt).then_with(|| b_name.cmp(a_name))
            })
            .map(|(name, _)| name)
            .unwrap_or_default();
        TagStats {
            tag: canonical,
            count: self.count,
            frontmatter_count: self.frontmatter_count,
            inline_count: self.inline_count,
            documents: self.documents,
        }
    }
}

fn record_doc_tags(
    map: &mut BTreeMap<String, TagAccumulator>,
    path: &str,
    doc_tags: &DocumentTags,
) {
    for tag in &doc_tags.frontmatter {
        let key = tag.to_lowercase();
        let entry = map.entry(key).or_insert_with(|| TagAccumulator {
            spellings: BTreeMap::new(),
            count: 0,
            frontmatter_count: 0,
            inline_count: 0,
            documents: BTreeSet::new(),
        });
        *entry.spellings.entry(tag.clone()).or_insert(0) += 1;
        entry.count += 1;
        entry.frontmatter_count += 1;
        entry.documents.insert(path.to_owned());
    }
    for tag in &doc_tags.inline {
        let key = tag.to_lowercase();
        let entry = map.entry(key).or_insert_with(|| TagAccumulator {
            spellings: BTreeMap::new(),
            count: 0,
            frontmatter_count: 0,
            inline_count: 0,
            documents: BTreeSet::new(),
        });
        *entry.spellings.entry(tag.clone()).or_insert(0) += 1;
        entry.count += 1;
        entry.inline_count += 1;
        entry.documents.insert(path.to_owned());
    }
}
