//! Pure Markdown CST extraction, fence detection, and lossless block reconstruction
//! for the Z-axis floating rich-block draft editor.

use std::collections::BTreeMap;
use std::ops::Range;

use pica_buffer::{BufferOffset, Rope, TextSource as _};
use pica_editor::PaneId;
use pica_markdown::{RedNode, SyntaxKind};
use pica_workspace::DocumentId;
use rune::TextEdit;

use crate::rich_islands::{ImageSizeSpec, is_mermaid_language, parse_alt_with_size_spec};

use super::{RichBlockDraft, RichDraftKind, RichImageDraft};

pub(crate) fn has_closing_math_fence(raw: &str) -> bool {
    let trimmed = raw.trim();
    if !trimmed.starts_with("$$") {
        return false;
    }
    let lines: Vec<&str> = trimmed.lines().collect();
    if lines.len() == 1 {
        trimmed.len() >= 4 && trimmed.ends_with("$$")
    } else {
        let (_, last) = extract_line_prefix(lines[lines.len() - 1]);
        last.trim() == "$$"
    }
}

pub(crate) fn has_closing_code_fence(raw: &str) -> bool {
    let lines: Vec<&str> = raw.trim_end_matches(['\r', '\n']).lines().collect();
    if lines.len() < 2 {
        return false;
    }
    let (_, first_rest) = extract_line_prefix(lines[0]);
    let fence_char = if first_rest.starts_with('~') {
        '~'
    } else {
        '`'
    };
    let fence_len = first_rest.chars().take_while(|&c| c == fence_char).count();
    if fence_len < 3 {
        return false;
    }
    let (_, last_rest) = extract_line_prefix(lines[lines.len() - 1]);
    let last_trimmed = last_rest.trim();
    last_trimmed.len() >= fence_len && last_trimmed.chars().all(|c| c == fence_char)
}

pub(super) fn find_atomic_node_at(
    doc: &pica_editor::DocumentSession,
    block_index: usize,
    node: &RedNode,
    offset: BufferOffset,
    math_enabled: bool,
    mermaid_enabled: bool,
    media_enabled: bool,
) -> Option<Range<BufferOffset>> {
    let range = node.range();
    if offset < range.start || offset > range.end {
        return None;
    }
    match node.kind() {
        SyntaxKind::MathBlock if math_enabled => {
            let trimmed = trimmed_block_range(doc.text(), range);
            let raw = doc.text().slice(trimmed.clone());
            if has_closing_math_fence(raw.as_ref()) {
                return Some(trimmed);
            }
        }
        SyntaxKind::FencedCodeBlock => {
            let info = fence_info_string(doc.text(), node);
            if !is_mermaid_language(&info) || mermaid_enabled {
                let trimmed = trimmed_block_range(doc.text(), range);
                let raw = doc.text().slice(trimmed.clone());
                if has_closing_code_fence(raw.as_ref()) {
                    return Some(trimmed);
                }
            }
        }
        SyntaxKind::IndentedCodeBlock => return Some(trimmed_block_range(doc.text(), range)),
        SyntaxKind::Paragraph | SyntaxKind::HtmlBlock if media_enabled => {
            let embeds = crate::rich_islands::detect_in_range(
                doc,
                pica_editor::ProjectionPolicy::LiveWysiwyg,
                block_index..block_index + 1,
            );
            if let Some(embed) = embeds
                .iter()
                .find(|e| offset >= e.node_range.start && offset <= e.node_range.end)
            {
                return Some(embed.node_range.clone());
            }
            let trimmed = trimmed_block_range(doc.text(), range);
            if embeds.len() == 1
                && is_sole_node_in_range(doc.text(), &trimmed, &embeds[0].node_range)
            {
                return Some(embeds[0].node_range.clone());
            }
        }
        _ => {}
    }
    for child in node.child_nodes() {
        if let Some(found) = find_atomic_node_at(
            doc,
            block_index,
            &child,
            offset,
            math_enabled,
            mermaid_enabled,
            media_enabled,
        ) {
            return Some(found);
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_draft_at(
    doc: &pica_editor::DocumentSession,
    doc_id: DocumentId,
    pane_id: PaneId,
    block_index: usize,
    node: &RedNode,
    target_offset: BufferOffset,
    math_enabled: bool,
    mermaid_enabled: bool,
    media_enabled: bool,
    doc_rel: &str,
    eq_numbers: &BTreeMap<usize, String>,
) -> Option<RichBlockDraft> {
    let range = node.range();
    if target_offset < range.start || target_offset > range.end {
        return None;
    }
    let rope = doc.text();
    let rev = doc.revision();
    match node.kind() {
        SyntaxKind::MathBlock if math_enabled => {
            let replace_range = trimmed_block_range(rope, range.clone());
            let raw = rope.slice(replace_range.clone()).into_owned();
            let (line_prefix, body) = split_math_block(&raw);
            let eq_label = eq_numbers
                .get(&replace_range.start.get())
                .or_else(|| eq_numbers.get(&range.start.get()))
                .cloned();
            return Some(RichBlockDraft {
                doc_id,
                pane_id,
                base_revision: rev,
                block_index,
                replace_range,
                kind: RichDraftKind::Math {
                    source: TextEdit::new(&body),
                    original: body.clone(),
                    line_prefix,
                    eq_label,
                    last_seen_source: body.clone(),
                    preview_source: body,
                    preview_dirty_since: None,
                },
            });
        }
        SyntaxKind::FencedCodeBlock => {
            let replace_range = trimmed_block_range(rope, range.clone());
            let raw = rope.slice(replace_range.clone()).into_owned();
            let (line_prefix, fence_char, fence_len, info_string, body) = split_fenced_block(&raw);
            if mermaid_enabled && is_mermaid_language(&info_string) {
                return Some(RichBlockDraft {
                    doc_id,
                    pane_id,
                    base_revision: rev,
                    block_index,
                    replace_range,
                    kind: RichDraftKind::Mermaid {
                        source: TextEdit::new(&body),
                        original: body.clone(),
                        line_prefix,
                        fence_char,
                        fence_len,
                        info_string,
                        last_seen_source: body.clone(),
                        preview_source: body,
                        preview_dirty_since: None,
                    },
                });
            }
            let lang = info_string.trim().to_owned();
            return Some(RichBlockDraft {
                doc_id,
                pane_id,
                base_revision: rev,
                block_index,
                replace_range,
                kind: RichDraftKind::Code {
                    language: TextEdit::new(&lang),
                    source: TextEdit::new(&body),
                    original_lang: lang,
                    original_body: body,
                    line_prefix,
                    fence_char,
                    fence_len,
                    is_fenced: true,
                },
            });
        }
        SyntaxKind::IndentedCodeBlock => {
            let replace_range = trimmed_block_range(rope, range.clone());
            let raw = rope.slice(replace_range.clone()).into_owned();
            let body = raw
                .lines()
                .map(|l| {
                    l.strip_prefix("    ")
                        .or_else(|| l.strip_prefix('\t'))
                        .unwrap_or(l)
                })
                .collect::<Vec<_>>()
                .join("\n");
            return Some(RichBlockDraft {
                doc_id,
                pane_id,
                base_revision: rev,
                block_index,
                replace_range,
                kind: RichDraftKind::Code {
                    language: TextEdit::default(),
                    source: TextEdit::new(&body),
                    original_lang: String::new(),
                    original_body: body,
                    line_prefix: String::new(),
                    fence_char: '`',
                    fence_len: 3,
                    is_fenced: false,
                },
            });
        }
        SyntaxKind::Paragraph | SyntaxKind::HtmlBlock if media_enabled => {
            let embeds = crate::rich_islands::detect_in_range(
                doc,
                pica_editor::ProjectionPolicy::LiveWysiwyg,
                block_index..block_index + 1,
            );
            let chosen = embeds
                .iter()
                .find(|e| target_offset >= e.node_range.start && target_offset <= e.node_range.end)
                .cloned()
                .or_else(|| {
                    (embeds.len() == 1)
                        .then(|| embeds.into_iter().next())
                        .flatten()
                });
            if let Some(embed) = chosen {
                let original_raw = rope.slice(embed.node_range.clone()).into_owned();
                let is_html = original_raw.trim_start().starts_with('<');
                let (clean_alt, _) = parse_alt_with_size_spec(&embed.alt);
                let alt_str = clean_alt.to_owned();
                let px_str = match embed.size_spec {
                    Some(ImageSizeSpec::Pixels(px)) => format!("{}", px.round() as u32),
                    _ => String::new(),
                };
                return Some(RichBlockDraft {
                    doc_id,
                    pane_id,
                    base_revision: rev,
                    block_index,
                    replace_range: embed.node_range,
                    kind: RichDraftKind::Image(Box::new(RichImageDraft {
                        alt: TextEdit::new(&alt_str),
                        destination: TextEdit::new(&embed.destination),
                        size_spec: embed.size_spec,
                        custom_px: TextEdit::new(&px_str),
                        original_alt: alt_str,
                        original_dest: embed.destination,
                        original_size: embed.size_spec,
                        original_raw,
                        doc_rel: doc_rel.to_owned(),
                        is_html,
                    })),
                });
            }
        }
        _ => {}
    }
    for child in node.child_nodes() {
        if let Some(found) = build_draft_at(
            doc,
            doc_id,
            pane_id,
            block_index,
            &child,
            target_offset,
            math_enabled,
            mermaid_enabled,
            media_enabled,
            doc_rel,
            eq_numbers,
        ) {
            return Some(found);
        }
    }
    None
}

fn is_sole_node_in_range(
    rope: &Rope,
    outer: &Range<BufferOffset>,
    inner: &Range<BufferOffset>,
) -> bool {
    if inner.start < outer.start || inner.end > outer.end {
        return false;
    }
    rope.slice(outer.start..inner.start).trim().is_empty()
        && rope.slice(inner.end..outer.end).trim().is_empty()
}

fn trimmed_block_range(rope: &Rope, range: Range<BufferOffset>) -> Range<BufferOffset> {
    let raw = rope.slice(range.clone());
    let trim_len = raw.trim_end_matches(['\r', '\n']).len();
    range.start..BufferOffset::new(range.start.get() + trim_len)
}

fn fence_info_string(rope: &Rope, node: &RedNode) -> String {
    node.child_nodes()
        .find(|c| c.kind() == SyntaxKind::InfoString)
        .map(|c| rope.slice(c.range()).trim().to_owned())
        .unwrap_or_default()
}

fn extract_line_prefix(first_line: &str) -> (&str, &str) {
    let bytes = first_line.as_bytes();
    let mut i = 0;
    while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t' || bytes[i] == b'>') {
        i += 1;
    }
    (&first_line[..i], &first_line[i..])
}

fn strip_prefix_lines(lines: &[&str], prefix: &str) -> String {
    lines
        .iter()
        .map(|line| {
            if !prefix.is_empty() {
                line.strip_prefix(prefix)
                    .or_else(|| line.strip_prefix(prefix.trim_end()))
                    .unwrap_or(line)
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn split_math_block(raw: &str) -> (String, String) {
    let lines: Vec<&str> = raw.lines().collect();
    if lines.is_empty() {
        return (String::new(), String::new());
    }
    let (prefix, rest) = extract_line_prefix(lines[0]);
    if lines.len() == 1 {
        let inner = rest
            .trim()
            .strip_prefix("$$")
            .and_then(|s| s.strip_suffix("$$"))
            .unwrap_or(rest.trim());
        return (prefix.to_owned(), inner.trim().to_owned());
    }
    let start_idx = usize::from(rest.trim_start().starts_with("$$"));
    let mut end_idx = lines.len();
    if end_idx > start_idx {
        let (_, last_rest) = extract_line_prefix(lines[end_idx - 1]);
        if last_rest.trim() == "$$" {
            end_idx -= 1;
        }
    }
    let mut body = strip_prefix_lines(&lines[start_idx..end_idx], prefix);
    if start_idx == 1 {
        let after_open = rest.trim_start().strip_prefix("$$").unwrap_or("").trim();
        if !after_open.is_empty() {
            body = if body.is_empty() {
                after_open.to_owned()
            } else {
                format!("{after_open}\n{body}")
            };
        }
    }
    (prefix.to_owned(), body)
}

fn split_fenced_block(raw: &str) -> (String, char, usize, String, String) {
    let lines: Vec<&str> = raw.lines().collect();
    if lines.is_empty() {
        return (String::new(), '`', 3, String::new(), String::new());
    }
    let (prefix, first_rest) = extract_line_prefix(lines[0]);
    let fence_char = if first_rest.starts_with('~') {
        '~'
    } else {
        '`'
    };
    let fence_len = first_rest
        .chars()
        .take_while(|&c| c == fence_char)
        .count()
        .max(3);
    let info = first_rest[fence_len..].trim().to_owned();
    let mut end_idx = lines.len();
    if end_idx > 1 {
        let (_, last_rest) = extract_line_prefix(lines[end_idx - 1]);
        let trimmed = last_rest.trim();
        if trimmed.len() >= fence_len && trimmed.chars().all(|c| c == fence_char) {
            end_idx -= 1;
        }
    }
    let body = if end_idx > 1 {
        strip_prefix_lines(&lines[1..end_idx], prefix)
    } else {
        String::new()
    };
    (prefix.to_owned(), fence_char, fence_len, info, body)
}

pub(super) fn min_fence_len(body: &str, fence_char: char) -> usize {
    let mut max_run = 0_usize;
    let mut run = 0_usize;
    for ch in body.chars() {
        if ch == fence_char {
            run += 1;
            max_run = max_run.max(run);
        } else {
            run = 0;
        }
    }
    if max_run >= 3 { max_run + 1 } else { 3 }
}

pub(super) fn format_prefixed_fenced(prefix: &str, open: &str, close: &str, body: &str) -> String {
    let mut out = String::new();
    out.push_str(prefix);
    out.push_str(open);
    out.push('\n');
    let trimmed_body = body.trim_end_matches(['\r', '\n']);
    if !trimmed_body.is_empty() {
        for line in trimmed_body.lines() {
            if line.is_empty() && !prefix.is_empty() {
                out.push_str(prefix.trim_end());
            } else {
                out.push_str(prefix);
                out.push_str(line);
            }
            out.push('\n');
        }
    }
    out.push_str(prefix);
    out.push_str(close);
    out
}

pub(crate) fn effective_image_size(
    preset: Option<ImageSizeSpec>,
    custom_px: &str,
) -> Option<ImageSizeSpec> {
    let trimmed = custom_px.trim();
    if !trimmed.is_empty()
        && let Ok(px) = trimmed.parse::<f32>()
        && px.is_finite()
        && px >= 32.0
    {
        return Some(ImageSizeSpec::Pixels(px.clamp(32.0, 2400.0)));
    }
    preset
}

pub(super) fn rewrite_html_img(raw: &str, dest: &str, alt: &str) -> String {
    let mut out = raw.to_owned();
    out = replace_or_insert_html_attr(&out, "src", dest);
    out = replace_or_insert_html_attr(&out, "alt", alt);
    out
}

fn replace_or_insert_html_attr(html: &str, attr: &str, value: &str) -> String {
    let escaped = value.replace('&', "&amp;").replace('"', "&quot;");
    let lower = html.to_ascii_lowercase();
    let needle = format!("{attr}=\"");
    if let Some(pos) = lower.find(&needle) {
        let val_start = pos + needle.len();
        if let Some(rel_end) = html[val_start..].find('"') {
            let mut out = String::with_capacity(html.len() + escaped.len());
            out.push_str(&html[..val_start]);
            out.push_str(&escaped);
            out.push_str(&html[val_start + rel_end..]);
            return out;
        }
    }
    if let Some(img_pos) = lower.find("<img") {
        let insert_at = img_pos + 4;
        let mut out = String::with_capacity(html.len() + attr.len() + escaped.len() + 4);
        out.push_str(&html[..insert_at]);
        out.push_str(&format!(" {attr}=\"{escaped}\""));
        out.push_str(&html[insert_at..]);
        return out;
    }
    html.to_owned()
}
