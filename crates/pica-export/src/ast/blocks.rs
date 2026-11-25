//! Block-level conversion.

use pica_buffer::TextSource;
use pica_markdown::cst::{
    child_of_kind, code_block_text, collect_text, first_token, normalize_newlines,
    text_without_prefixes,
};
use pica_markdown::{NodeFlags, RedNode, SyntaxKind, TokenKind, sanitize_html, unescape};
use serde_json::Value;

use super::node::{self, Align};
use super::text::words;
use super::{Converter, MAX_DEPTH, MermaidPolicy, RawHtmlPolicy, meta};

impl<S: TextSource + ?Sized> Converter<'_, S> {
    /// Converts the blocks inside `parent`. `tight` is `true` for the
    /// children of an item of a tight list, whose paragraphs become `Plain`.
    pub(super) fn blocks(&mut self, parent: &RedNode, tight: bool) -> Vec<Value> {
        if self.depth >= MAX_DEPTH {
            let text = text_without_prefixes(self.source, parent);
            let inlines = words(normalize_newlines(&text).trim());
            return if inlines.is_empty() {
                Vec::new()
            } else {
                vec![node::para(inlines)]
            };
        }
        self.depth += 1;
        let mut out = Vec::new();
        for child in parent.child_nodes() {
            self.block(&child, tight, &mut out);
        }
        self.depth -= 1;
        out
    }

    fn block(&mut self, block: &RedNode, tight: bool, out: &mut Vec<Value>) {
        match block.kind() {
            SyntaxKind::Paragraph => {
                let inlines = self.block_inlines(block);
                if !inlines.is_empty() {
                    out.push(if tight {
                        node::plain(inlines)
                    } else {
                        node::para(inlines)
                    });
                }
            }
            SyntaxKind::Heading => out.push(self.heading(block)),
            SyntaxKind::ThematicBreak => out.push(node::horizontal_rule()),
            SyntaxKind::FencedCodeBlock => out.push(self.fenced_code(block)),
            SyntaxKind::IndentedCodeBlock => {
                let body = code_block_text(self.source, block);
                out.push(node::code_block(
                    node::null_attr(),
                    strip_final_newline(&body),
                ));
            }
            SyntaxKind::MathBlock => out.push(self.math_block(block)),
            SyntaxKind::HtmlBlock => self.html_block(block, out),
            SyntaxKind::BlockQuote => {
                let inner = self.blocks(block, false);
                out.push(node::block_quote(inner));
            }
            SyntaxKind::Callout => out.push(self.callout(block)),
            SyntaxKind::List => out.push(self.list(block)),
            SyntaxKind::Table => out.push(self.table(block)),
            SyntaxKind::Frontmatter => self.frontmatter(block, out),
            // Blank lines, link definitions and footnote definitions produce
            // no block of their own; roles are not blocks.
            _ => {}
        }
    }

    fn heading(&mut self, heading: &RedNode) -> Value {
        let level = child_of_kind(heading, SyntaxKind::HeadingMarker)
            .and_then(|marker| first_token(&marker))
            .map_or(1, |token| match token.kind() {
                TokenKind::HashRun => (token.range().end.get() - token.range().start.get()).min(6),
                TokenKind::EqualsRun => 1,
                _ => 2,
            });
        let top_level = heading
            .parent()
            .is_some_and(|parent| parent.kind() == SyntaxKind::Document);
        let id = if top_level {
            self.slugs
                .get(&heading.range().start.get())
                .cloned()
                .unwrap_or_default()
        } else {
            String::new()
        };
        let inlines = self.block_inlines(heading);
        node::header(level, node::attr(&id, &[], &[]), inlines)
    }

    fn fenced_code(&mut self, block: &RedNode) -> Value {
        let info = child_of_kind(block, SyntaxKind::InfoString)
            .map(|info| unescape(text_without_prefixes(self.source, &info).trim()))
            .unwrap_or_default();
        let language = info.split(char::is_whitespace).next().unwrap_or_default();
        let classes: Vec<&str> = if language.is_empty() {
            Vec::new()
        } else {
            vec![language]
        };
        let body = code_block_text(self.source, block);
        if language.eq_ignore_ascii_case("mermaid") && self.mermaid != MermaidPolicy::Code {
            let index = self.mermaid_index;
            self.mermaid_index += 1;
            let extension = if self.mermaid == MermaidPolicy::Svg {
                "svg"
            } else {
                "png"
            };
            let target = format!(".pica-generated/mermaid-{index}.{extension}");
            return node::para(vec![node::image(
                node::attr("", &["mermaid"], &[]),
                vec![node::str_("Mermaid diagram")],
                &target,
                "",
            )]);
        }
        node::code_block(node::attr("", &classes, &[]), strip_final_newline(&body))
    }

    fn math_block(&self, block: &RedNode) -> Value {
        let body = child_of_kind(block, SyntaxKind::MathBody)
            .map(|body| normalize_newlines(&text_without_prefixes(self.source, &body)))
            .unwrap_or_default();
        node::para(vec![node::math(true, body.trim_end_matches('\n'))])
    }

    fn html_block(&self, block: &RedNode, out: &mut Vec<Value>) {
        if self.policy == RawHtmlPolicy::Drop {
            return;
        }
        let text = normalize_newlines(&text_without_prefixes(self.source, block));
        let literal = text.trim_end_matches(['\n', ' ', '\t']);
        if !literal.is_empty() {
            out.push(node::raw_block("html", &sanitize_html(literal)));
        }
    }

    /// A leading metadata block becomes `meta`; one that cannot be parsed is
    /// kept as a `CodeBlock` with class `frontmatter`.
    fn frontmatter(&mut self, block: &RedNode, out: &mut Vec<Value>) {
        let closed = child_of_kind(block, SyntaxKind::CloseFence).is_some();
        let toml = child_of_kind(block, SyntaxKind::OpenFence)
            .is_some_and(|fence| text_without_prefixes(self.source, &fence).starts_with('+'));
        let body = child_of_kind(block, SyntaxKind::FrontmatterBody)
            .map(|body| text_without_prefixes(self.source, &body))
            .unwrap_or_default();
        let parsed = closed
            .then(|| {
                if toml {
                    meta::from_toml(&body)
                } else {
                    meta::from_yaml(&body)
                }
            })
            .flatten();
        match parsed {
            Some(map) => self.meta = map,
            None => {
                let text = normalize_newlines(&text_without_prefixes(self.source, block));
                out.push(node::code_block(
                    node::attr("", &["frontmatter"], &[]),
                    strip_final_newline(&text),
                ));
            }
        }
    }

    fn callout(&mut self, block: &RedNode) -> Value {
        let header = child_of_kind(block, SyntaxKind::CalloutHeader);
        let header_text = header
            .as_ref()
            .map(|header| {
                collect_text(self.source, header, |kind| {
                    kind == SyntaxKind::InlineContent
                })
            })
            .unwrap_or_default();
        let kind: String = header_text
            .trim_start_matches("[!")
            .chars()
            .take_while(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
            .collect::<String>()
            .to_lowercase();
        let title = header
            .as_ref()
            .and_then(|header| child_of_kind(header, SyntaxKind::InlineContent))
            .map(|content| self.content_inlines(&content))
            .filter(|inlines| !inlines.is_empty())
            .unwrap_or_else(|| {
                let mut chars = kind.chars();
                let capitalised: String = chars
                    .next()
                    .map(|first| first.to_uppercase().chain(chars).collect())
                    .unwrap_or_default();
                words(&capitalised)
            });
        let class = format!("callout-{kind}");
        let mut children = vec![node::div(
            node::attr("", &["callout-title"], &[]),
            vec![node::para(title)],
        )];
        children.extend(self.blocks(block, false));
        node::div(node::attr("", &["callout", &class], &[]), children)
    }

    fn list(&mut self, list: &RedNode) -> Value {
        let tight = list.flags().contains(NodeFlags::TIGHT_LIST);
        let items: Vec<RedNode> = list
            .child_nodes()
            .filter(|item| item.kind() == SyntaxKind::ListItem)
            .collect();
        let marker = items
            .first()
            .and_then(|item| child_of_kind(item, SyntaxKind::ListMarker))
            .map(|marker| text_without_prefixes(self.source, &marker))
            .unwrap_or_default();
        let converted: Vec<Vec<Value>> = items
            .iter()
            .map(|item| self.list_item(item, tight))
            .collect();
        if marker.starts_with(|c: char| c.is_ascii_digit()) {
            let digits: String = marker.chars().take_while(char::is_ascii_digit).collect();
            let start = digits.parse().unwrap_or(1);
            node::ordered_list(start, marker.ends_with(')'), converted)
        } else {
            node::bullet_list(converted)
        }
    }

    fn list_item(&mut self, item: &RedNode, tight: bool) -> Vec<Value> {
        let mut blocks = self.blocks(item, tight);
        if let Some(checkbox) = child_of_kind(item, SyntaxKind::TaskCheckbox) {
            let checked = text_without_prefixes(self.source, &checkbox).contains(['x', 'X']);
            let prefix = vec![
                node::str_(if checked { "\u{2612}" } else { "\u{2610}" }),
                node::space(),
            ];
            let merged = blocks
                .first_mut()
                .is_some_and(|first| node::prepend_inlines(first, prefix.clone()));
            if !merged {
                blocks.insert(0, node::plain(prefix));
            }
        }
        blocks
    }

    fn table(&mut self, table: &RedNode) -> Value {
        let aligns: Vec<Align> = child_of_kind(table, SyntaxKind::TableDelimiterRow)
            .map(|row| {
                row.child_nodes()
                    .filter(|cell| cell.kind() == SyntaxKind::TableCell)
                    .map(|cell| {
                        let text = text_without_prefixes(self.source, &cell);
                        let text = text.trim();
                        match (text.starts_with(':'), text.ends_with(':')) {
                            (true, true) => Align::Center,
                            (true, false) => Align::Left,
                            (false, true) => Align::Right,
                            (false, false) => Align::Default,
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        let head = child_of_kind(table, SyntaxKind::TableHeaderRow)
            .map(|row| self.table_row(&row, aligns.len()))
            .unwrap_or_default();
        let body: Vec<Vec<Vec<Value>>> = table
            .child_nodes()
            .filter(|row| row.kind() == SyntaxKind::TableBodyRow)
            .map(|row| self.table_row(&row, aligns.len()))
            .collect();
        node::table(&aligns, pad(head, aligns.len()), body)
    }

    /// The cells of a row, each a list of blocks, padded or truncated to
    /// `width`.
    fn table_row(&mut self, row: &RedNode, width: usize) -> Vec<Vec<Value>> {
        let cells: Vec<Vec<Value>> = row
            .child_nodes()
            .filter(|cell| cell.kind() == SyntaxKind::TableCell)
            .take(width)
            .map(|cell| {
                self.in_cell = true;
                let inlines = self.block_inlines(&cell);
                self.in_cell = false;
                if inlines.is_empty() {
                    Vec::new()
                } else {
                    vec![node::plain(inlines)]
                }
            })
            .collect();
        pad(cells, width)
    }
}

/// Pads a row with empty cells up to `width`.
fn pad(mut cells: Vec<Vec<Value>>, width: usize) -> Vec<Vec<Value>> {
    cells.resize_with(width, Vec::new);
    cells
}

/// Pandoc code block text carries no final line ending.
fn strip_final_newline(text: &str) -> &str {
    text.strip_suffix('\n').unwrap_or(text)
}
