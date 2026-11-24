//! HTML for the GFM and Pica block extensions: tables, callouts, math
//! blocks and the footnote section.

use pica_buffer::TextSource;

use super::Renderer;
use super::escape::{escape_into, normalize_newlines};
use crate::cst::{child_of_kind, collect_text, text_without_prefixes};
use crate::red::RedNode;
use crate::syntax_kind::SyntaxKind;

/// The column alignment of a table column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Align {
    None,
    Left,
    Center,
    Right,
}

impl Align {
    fn attribute(self) -> &'static str {
        match self {
            Self::None => "",
            Self::Left => " align=\"left\"",
            Self::Center => " align=\"center\"",
            Self::Right => " align=\"right\"",
        }
    }
}

impl<S: TextSource + ?Sized> Renderer<'_, S> {
    /// Renders a table: `<table>`, `<thead>` and, when there are body rows,
    /// `<tbody>`. Rows are padded or truncated to the header's width.
    pub(super) fn table(&mut self, node: &RedNode) {
        let alignments: Vec<Align> = child_of_kind(node, SyntaxKind::TableDelimiterRow)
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
                            (false, false) => Align::None,
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.out.cr();
        self.out.tag("<table>");
        self.out.cr();
        self.out.tag("<thead>");
        self.out.cr();
        if let Some(header) = child_of_kind(node, SyntaxKind::TableHeaderRow) {
            self.table_row(&header, "th", &alignments);
        }
        self.out.tag("</thead>");
        self.out.cr();
        let mut rows = node
            .child_nodes()
            .filter(|row| row.kind() == SyntaxKind::TableBodyRow)
            .peekable();
        if rows.peek().is_some() {
            self.out.tag("<tbody>");
            self.out.cr();
            for row in rows {
                self.table_row(&row, "td", &alignments);
            }
            self.out.tag("</tbody>");
            self.out.cr();
        }
        self.out.tag("</table>");
        self.out.cr();
    }

    fn table_row(&mut self, row: &RedNode, cell_tag: &str, alignments: &[Align]) {
        let cells: Vec<RedNode> = row
            .child_nodes()
            .filter(|cell| cell.kind() == SyntaxKind::TableCell)
            .collect();
        self.out.tag("<tr>");
        self.out.cr();
        for (index, align) in alignments.iter().enumerate() {
            self.out.tag(&format!("<{cell_tag}{}>", align.attribute()));
            if let Some(cell) = cells.get(index) {
                self.in_cell = true;
                self.block_inlines(cell);
                self.in_cell = false;
            }
            self.out.tag(&format!("</{cell_tag}>"));
            self.out.cr();
        }
        self.out.tag("</tr>");
        self.out.cr();
    }

    /// Renders a callout as a block quote with a type class and a title.
    pub(super) fn callout(&mut self, node: &RedNode) {
        let header = child_of_kind(node, SyntaxKind::CalloutHeader);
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
        self.out.cr();
        self.out
            .tag(&format!("<blockquote class=\"callout callout-{kind}\">"));
        self.out.cr();
        self.out.tag("<p class=\"callout-title\">");
        match header
            .as_ref()
            .and_then(|h| child_of_kind(h, SyntaxKind::InlineContent))
        {
            Some(title) => self.inlines(&title),
            None => {
                let mut name = kind.chars();
                let capitalised: String = name
                    .next()
                    .map(|first| first.to_uppercase().chain(name).collect())
                    .unwrap_or_default();
                self.out.text(&capitalised);
            }
        }
        self.out.tag("</p>");
        self.out.cr();
        self.render_blocks(node, false);
        self.out.cr();
        self.out.tag("</blockquote>");
        self.out.cr();
    }

    /// Renders a `$$` block as `<div class="math display">` with the escaped
    /// source.
    pub(super) fn math_block(&mut self, node: &RedNode) {
        let body = child_of_kind(node, SyntaxKind::MathBody)
            .map(|body| normalize_newlines(&text_without_prefixes(self.source, &body)))
            .unwrap_or_default();
        self.out.cr();
        self.out.tag("<div class=\"math display\">");
        self.out.text(body.trim_end_matches('\n'));
        self.out.tag("</div>");
        self.out.cr();
    }

    /// The number of the footnote `label` and its definition, if defined.
    pub(super) fn footnote_number(&self, label: &str) -> Option<u32> {
        self.tree
            .references()
            .footnote(label)
            .map(|entry| entry.number)
    }

    /// Renders the footnote references of a `[^id]` node and returns `false`
    /// when the id is unknown.
    pub(super) fn footnote_reference(&mut self, node: &RedNode) -> bool {
        let label = footnote_label(self.source, node);
        let Some(number) = self.footnote_number(&label) else {
            return false;
        };
        let count = self.footnote_refs.entry(number).or_insert(0);
        *count += 1;
        let id = if *count == 1 {
            format!("fnref-{number}")
        } else {
            format!("fnref-{number}-{count}")
        };
        self.out.tag(&format!(
            "<sup class=\"footnote-ref\"><a href=\"#fn-{number}\" id=\"{id}\">{number}</a></sup>"
        ));
        true
    }

    /// Renders the collected footnote definitions as a trailing
    /// `<section class="footnotes">` with an ordered list, in the order of
    /// their numbers. Only the first definition of a label is used.
    ///
    /// Rendering a definition can reveal definitions nested inside it, so the
    /// items are rendered into separate buffers until no definition is left
    /// to render, and only then written in order.
    pub(super) fn render_footnote_section(&mut self) {
        let mut items: Vec<(u32, String)> = Vec::new();
        loop {
            let pending = std::mem::take(&mut self.footnotes);
            if pending.is_empty() {
                break;
            }
            for node in pending {
                let label = footnote_label(self.source, &node);
                let Some(number) = self.footnote_number(&label) else {
                    continue;
                };
                if items.iter().all(|(seen, _)| *seen != number) {
                    let item = self.footnote_item(number, &node);
                    items.push((number, item));
                }
            }
        }
        if items.is_empty() {
            return;
        }
        items.sort_by_key(|(number, _)| *number);
        self.out.cr();
        self.out.tag("<section class=\"footnotes\">");
        self.out.cr();
        self.out.tag("<ol>");
        self.out.cr();
        for (_, item) in &items {
            self.out.lit(item);
        }
        self.out.tag("</ol>");
        self.out.cr();
        self.out.tag("</section>");
        self.out.cr();
    }

    /// Renders one footnote definition as a list item with a back link.
    fn footnote_item(&mut self, number: u32, definition: &RedNode) -> String {
        let outer = std::mem::take(&mut self.out);
        self.out.tag(&format!("<li id=\"fn-{number}\">"));
        self.out.cr();
        self.render_blocks(definition, false);
        let mut back = String::new();
        escape_into(&mut back, &format!("#fnref-{number}"));
        let link = format!("<a href=\"{back}\" class=\"footnote-backref\">\u{21a9}</a>");
        self.out
            .insert_before_suffix("</p>\n", &format!(" {link}"), &format!("<p>{link}</p>\n"));
        self.out.tag("</li>");
        self.out.cr();
        std::mem::replace(&mut self.out, outer).finish()
    }
}

/// The label, as written, of a footnote definition or reference node.
fn footnote_label(source: &(impl TextSource + ?Sized), node: &RedNode) -> String {
    let marker = if node.kind() == SyntaxKind::FootnoteMarker {
        Some(node.clone())
    } else {
        child_of_kind(node, SyntaxKind::FootnoteMarker)
    };
    marker
        .and_then(|marker| child_of_kind(&marker, SyntaxKind::FootnoteId))
        .map(|id| text_without_prefixes(source, &id))
        .unwrap_or_default()
}
