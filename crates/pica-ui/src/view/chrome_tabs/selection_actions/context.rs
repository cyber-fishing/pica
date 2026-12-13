//! Resolve only the block containing the user’s selection. Inline syntax is
//! lazy, so use the same cached inline tree as the Markdown projection.
use std::ops::Range;

use crate::rich_islands::media::{
    ExtractedCstEmbed, extract_all_html_imgs, extract_cst_image_node,
};
use crate::style_customizer::SyntaxStyleTarget as Style;
use pica_buffer::{BufferOffset, TextSource};
use pica_editor::DocumentSession;
use pica_markdown::{RedNode, SyntaxKind as K, TokenKind, cst};

#[derive(Default)]
pub(super) struct Context {
    pub style: Option<Style>,
    pub inline: Vec<Style>,
    pub image: Option<ExtractedCstEmbed>,
    pub table: bool,
    pub literal: bool,
    pub frontmatter: bool,
    pub code: Option<RedNode>,
}

fn heading(node: &RedNode) -> Option<Style> {
    let marker = cst::child_of_kind(node, K::HeadingMarker)?;
    let token = cst::first_token(&marker)?;
    let level = match token.kind() {
        TokenKind::HashRun => token.range().end.get() - token.range().start.get(),
        TokenKind::EqualsRun => 1,
        _ => 2,
    };
    // The renderer currently exposes three independent heading style slots.
    match level {
        1 => Some(Style::H1),
        2 => Some(Style::H2),
        3 => Some(Style::H3),
        _ => None,
    }
}

pub(super) fn resolve(doc: &DocumentSession, selection: &Range<BufferOffset>) -> Context {
    let mut result = Context::default();
    let at = selection.start;
    let Some(block) = doc.syntax().top_level_block_at(at) else {
        return result;
    };
    if block.kind() == K::Frontmatter {
        // Even a selection that extends into the body still contains
        // structured metadata. Wrapping it would invalidate the fence.
        result.literal = true;
        result.frontmatter = true;
        return result;
    }
    let Some(token) = block.token_at_offset(at) else {
        return result;
    };
    for node in token.parent().ancestors() {
        if node.range().end < selection.end {
            continue;
        }
        match node.kind() {
            K::InlineContent => {
                let inline = doc.syntax().inline(doc.text(), &node);
                if let Some(t) = inline.token_at_offset(at) {
                    for child in t.parent().ancestors() {
                        if child.range().end < selection.end {
                            continue;
                        }
                        let style = match child.kind() {
                            K::Strong => Style::Strong,
                            K::Emphasis => Style::Emphasis,
                            K::Highlight => Style::Highlight,
                            K::Strikethrough => Style::Strikethrough,
                            K::Link | K::Autolink => Style::Link,
                            K::CodeSpan => Style::InlineCode,
                            K::Image => {
                                result.image =
                                    extract_cst_image_node(doc.text(), doc.syntax(), &child);
                                break;
                            }
                            K::InlineHtml => {
                                result.image = html_image(doc, &child, selection);
                                break;
                            }
                            _ => continue,
                        };
                        result.style.get_or_insert(style);
                        result.inline.push(style);
                    }
                }
            }
            K::Table => {
                result.table = true;
                // A Markdown width suffix includes a pipe, a cell delimiter.
                result.image = None;
                result.style = Some(Style::Table);
            }
            K::FencedCodeBlock | K::IndentedCodeBlock | K::MathBlock => {
                result.literal = true;
                result.style = Some(if node.kind() == K::MathBlock {
                    Style::MathBlock
                } else {
                    result.code = Some(node.clone());
                    Style::CodeBlock
                });
            }
            K::Heading if result.style.is_none() => result.style = heading(&node),
            K::HtmlBlock => result.image = html_image(doc, &node, selection),
            K::Callout | K::BlockQuote if matches!(result.style, None | Some(Style::Paragraph)) => {
                result.style = Some(if node.kind() == K::Callout {
                    Style::Callout
                } else {
                    Style::Quote
                });
            }
            K::Paragraph if result.style.is_none() => result.style = Some(Style::Paragraph),
            _ => {}
        }
    }
    result
}

fn html_image(
    doc: &DocumentSession,
    node: &RedNode,
    selection: &Range<BufferOffset>,
) -> Option<ExtractedCstEmbed> {
    let range = node.range();
    extract_all_html_imgs(&doc.text().slice(range.clone()), range.start)
        .into_iter()
        .find(|img| {
            img.node_range.contains(&selection.start) && selection.end <= img.node_range.end
        })
}
