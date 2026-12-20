//! Standalone `.pica-glossary.md` and `.pica-glossary/<slug>.md` parsers plus
//! single-line `*[Term]: Definition` helpers.

use std::collections::HashSet;

use pica_buffer::{BufferOffset, Rope};
use serde_json::Value;

use super::{GlossaryEntry, GlossarySource, ParsedGlossaryFile};
use crate::dialect::DialectFlags;
use crate::frontmatter::Frontmatter;
use crate::syntax_kind::SyntaxKind;
use crate::tree::SyntaxTree;

/// Parses a standalone `.pica-glossary.md` file into workspace [`GlossaryEntry`] items.
///
/// Recognises every `*[Term]: Definition` line outside fenced code blocks; headings,
/// comments, and prose notes inside `.pica-glossary.md` are ignored cleanly.
#[must_use]
pub fn parse_workspace_glossary(raw: &str) -> Vec<GlossaryEntry> {
    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    let mut active_fence: Option<(u8, usize)> = None;

    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some((fence_byte, fence_len)) = active_fence {
            let run = trimmed.bytes().take_while(|&b| b == fence_byte).count();
            if run >= fence_len && trimmed[run..].trim().is_empty() {
                active_fence = None;
            }
            continue;
        }
        if let Some(&first) = trimmed.as_bytes().first()
            && matches!(first, b'`' | b'~')
        {
            let run = trimmed.bytes().take_while(|&b| b == first).count();
            if run >= 3 && (first == b'~' || !trimmed[run..].contains('`')) {
                active_fence = Some((first, run));
                continue;
            }
        }
        if let Some((term, definition)) = parse_glossary_line(trimmed)
            && seen.insert(term.to_lowercase())
        {
            entries.push(GlossaryEntry::simple(
                term.to_owned(),
                definition.to_owned(),
                GlossarySource::Workspace,
                None,
            ));
        }
    }
    entries
}

/// Parses one standalone Markdown term note file from `.pica-glossary/<slug>.md`
/// using Pica's canonical [`Frontmatter`] CST reader.
///
/// Supports standard YAML (or TOML) frontmatter keys:
/// `term`, `aliases`, `summary` (or `definition`), `tags`, `sources`, `mastered`,
/// plus Markdown study notes in the body.
#[must_use]
pub fn parse_glossary_term_file(
    raw: &str,
    fallback_term: Option<&str>,
) -> Option<ParsedGlossaryFile> {
    let rope = Rope::from(raw);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());

    let mut fm_node = None;
    for child in tree.root().child_nodes() {
        if child.kind() == SyntaxKind::Frontmatter {
            fm_node = Some(child);
            break;
        }
        if child.kind() != SyntaxKind::BlankLines {
            break;
        }
    }

    let (meta, body_start) = match fm_node {
        Some(node) => {
            let end = node.range().end.get();
            let parsed = Frontmatter::read(&rope, &node).and_then(|fm| fm.metadata());
            (parsed, end)
        }
        None => (None, 0),
    };

    let body = raw.get(body_start..).unwrap_or_default().trim().to_owned();

    if let Some(map) = meta {
        let term = yaml_string(map.get("term")).or_else(|| {
            fallback_term
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })?;
        let summary = yaml_string(map.get("summary"))
            .or_else(|| yaml_string(map.get("definition")))
            .or_else(|| first_nonempty_line(&body))
            .unwrap_or_default();
        if term.is_empty() || summary.is_empty() {
            return None;
        }
        let aliases = yaml_string_list(map.get("aliases"));
        let tags = yaml_string_list(map.get("tags"));
        let sources = yaml_string_list(map.get("sources"));
        let mastered = map
            .get("mastered")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        return Some(ParsedGlossaryFile {
            term,
            aliases,
            summary,
            tags,
            sources,
            mastered,
            body,
        });
    }

    // Fallback when a `.pica-glossary/*.md` file has no frontmatter: accept
    // either a `*[Term]: Definition` line or filename stem + first body line.
    if let Some(first) = parse_workspace_glossary(raw).into_iter().next() {
        return Some(ParsedGlossaryFile {
            term: first.term,
            aliases: Vec::new(),
            summary: first.definition,
            tags: Vec::new(),
            sources: Vec::new(),
            mastered: false,
            body: String::new(),
        });
    }
    let term = fallback_term
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_owned();
    let summary = first_nonempty_line(&body)?;
    Some(ParsedGlossaryFile {
        term,
        aliases: Vec::new(),
        summary,
        tags: Vec::new(),
        sources: Vec::new(),
        mastered: false,
        body,
    })
}

fn yaml_string(value: Option<&Value>) -> Option<String> {
    let s = value?.as_str()?.trim();
    (!s.is_empty()).then(|| s.to_owned())
}

fn yaml_string_list(value: Option<&Value>) -> Vec<String> {
    let Some(value) = value else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    match value {
        Value::Array(items) => {
            for item in items {
                if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty())
                    && seen.insert(s.to_lowercase())
                {
                    out.push(s.to_owned());
                }
            }
        }
        Value::String(s) => {
            for part in s.split(',') {
                let part = part.trim();
                if !part.is_empty() && seen.insert(part.to_lowercase()) {
                    out.push(part.to_owned());
                }
            }
        }
        _ => {}
    }
    out
}

fn first_nonempty_line(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_owned)
}

/// Parses one trimmed `*[Term]: Definition` line without regex.
#[must_use]
pub fn parse_glossary_line(trimmed: &str) -> Option<(&str, &str)> {
    let rest = trimmed.strip_prefix("*[")?;
    let close = rest.find("]:")?;
    let term = rest[..close].trim();
    let definition = rest[close + 2..].trim();
    if term.is_empty() || definition.is_empty() {
        return None;
    }
    // Disallow nested brackets or line breaks inside term labels.
    if term.contains('[') || term.contains(']') || term.contains('\n') {
        return None;
    }
    Some((term, definition))
}

pub(super) fn parse_glossary_paragraph(
    raw: &str,
    base: BufferOffset,
) -> Option<Vec<GlossaryEntry>> {
    let mut entries = Vec::new();
    let mut offset = 0_usize;

    for segment in raw.split_inclusive('\n') {
        let line_no_nl = segment.trim_end_matches(['\r', '\n']);
        let trimmed = line_no_nl.trim();
        if trimmed.is_empty() {
            offset += segment.len();
            continue;
        }
        let (term, definition) = parse_glossary_line(trimmed)?;
        let line_start = BufferOffset::new(base.get() + offset);
        let line_end = BufferOffset::new(base.get() + offset + line_no_nl.len());
        entries.push(GlossaryEntry::simple(
            term.to_owned(),
            definition.to_owned(),
            GlossarySource::Document,
            Some(line_start..line_end),
        ));
        offset += segment.len();
    }

    (!entries.is_empty()).then_some(entries)
}
