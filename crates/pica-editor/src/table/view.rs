//! Read-only view of a `Table` node: exact byte ranges of rows, cells and pipes.

use std::ops::Range;

use std::sync::Arc;

use pica_buffer::BufferOffset;
use pica_markdown::{GreenNode, RedElement, RedNode, SyntaxKind, SyntaxTree, TokenKind};

use crate::syntax_query::node_chain_at;

/// The alignment of a table column, from its delimiter cell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ColumnAlignment {
    /// `---`
    #[default]
    None,
    /// `:---`
    Left,
    /// `:---:`
    Center,
    /// `---:`
    Right,
}

/// One `TableCell`: its whole range and the content range inside the padding.
#[derive(Clone, Debug)]
pub(super) struct Cell {
    /// The `TableCell` node range (padding spaces included).
    pub range: Range<BufferOffset>,
    /// The non-whitespace content; empty (at `range.start`) for a blank cell.
    pub content: Range<BufferOffset>,
}

impl Cell {
    pub(super) fn is_blank(&self) -> bool {
        self.content.start == self.content.end
    }
}

/// One table row (header, delimiter or body).
#[derive(Clone, Debug)]
pub(super) struct Row {
    /// The whole line: container prefix, cells and line ending.
    pub range: Range<BufferOffset>,
    /// The line ending token; empty at `range.end` when the row has none.
    pub eol: Range<BufferOffset>,
    /// Where the first pipe or cell starts, after container prefix and indent.
    pub body_start: BufferOffset,
    /// Every `Pipe` token that is a direct child of the row.
    pub pipes: Vec<Range<BufferOffset>>,
    /// The cells in order.
    pub cells: Vec<Cell>,
}

impl Row {
    /// Whether a pipe precedes the first cell.
    pub(super) fn has_leading_pipe(&self) -> bool {
        match (self.pipes.first(), self.cells.first()) {
            (Some(pipe), Some(cell)) => pipe.start < cell.range.start,
            _ => !self.pipes.is_empty(),
        }
    }

    /// Whether a pipe follows the last cell.
    pub(super) fn has_trailing_pipe(&self) -> bool {
        match (self.pipes.last(), self.cells.last()) {
            (Some(pipe), Some(cell)) => pipe.start >= cell.range.end,
            _ => false,
        }
    }

    fn parse(node: &RedNode) -> Self {
        let range = node.range();
        let mut row = Self {
            eol: range.end..range.end,
            body_start: range.end,
            pipes: Vec::new(),
            cells: Vec::new(),
            range,
        };
        let mut seen_body = false;
        for element in node.children() {
            let span = element.range();
            match &element {
                RedElement::Token(token) => match token.kind() {
                    TokenKind::Pipe => {
                        if !seen_body {
                            row.body_start = span.start;
                            seen_body = true;
                        }
                        row.pipes.push(span);
                    }
                    TokenKind::LineEnding => row.eol = span,
                    _ => {}
                },
                RedElement::Node(cell) if cell.kind() == SyntaxKind::TableCell => {
                    if !seen_body {
                        row.body_start = span.start;
                        seen_body = true;
                    }
                    row.cells.push(parse_cell(cell));
                }
                RedElement::Node(_) => {}
            }
        }
        row
    }
}

fn parse_cell(node: &RedNode) -> Cell {
    let range = node.range();
    let mut content: Option<Range<BufferOffset>> = None;
    for element in node.children() {
        let span = element.range();
        let padding = matches!(&element, RedElement::Token(t) if t.kind() == TokenKind::Whitespace);
        if span.start == span.end || padding {
            continue;
        }
        content = Some(match content {
            Some(seen) => seen.start..span.end,
            None => span,
        });
    }
    Cell {
        content: content.unwrap_or(range.start..range.start),
        range,
    }
}

/// Reads the alignment and the dash count of a delimiter cell.
fn parse_delimiter(node: &RedNode) -> (ColumnAlignment, usize) {
    let (mut first, mut last) = (None, None);
    let mut dashes = 0;
    for token in node.descendant_tokens() {
        let kind = token.kind();
        if kind == TokenKind::Whitespace {
            continue;
        }
        first.get_or_insert(kind);
        last = Some(kind);
        if kind == TokenKind::HyphenRun {
            dashes += BufferOffset::range_len(&token.range());
        }
    }
    let left = first == Some(TokenKind::Colon);
    let right = last == Some(TokenKind::Colon) && (dashes > 0);
    let alignment = match (left, right) {
        (true, true) => ColumnAlignment::Center,
        (true, false) => ColumnAlignment::Left,
        (false, true) => ColumnAlignment::Right,
        (false, false) => ColumnAlignment::None,
    };
    (alignment, dashes)
}

/// A read-only view of one `Table` node.
#[derive(Clone, Debug)]
pub struct TableView {
    range: Range<BufferOffset>,
    /// The table's green node: a rewrite is only valid against this exact
    /// node of the current tree.
    green: Arc<GreenNode>,
    /// `[0]` is the header, `[1]` the delimiter row, `[2..]` the body rows.
    rows: Vec<Row>,
    alignments: Vec<ColumnAlignment>,
    dashes: Vec<usize>,
}

impl TableView {
    /// Reads `table`, which must be a `SyntaxKind::Table` node; `None` for any
    /// other node.
    #[must_use]
    pub fn new(table: &RedNode) -> Option<Self> {
        if table.kind() != SyntaxKind::Table {
            return None;
        }
        let mut rows = Vec::new();
        let mut delimiter = None;
        for child in table.child_nodes() {
            match child.kind() {
                SyntaxKind::TableHeaderRow | SyntaxKind::TableBodyRow => {
                    rows.push(Row::parse(&child));
                }
                SyntaxKind::TableDelimiterRow => {
                    delimiter = Some(child.clone());
                    rows.push(Row::parse(&child));
                }
                _ => {}
            }
        }
        let (alignments, dashes) = delimiter?
            .child_nodes()
            .filter(|cell| cell.kind() == SyntaxKind::TableCell)
            .map(|cell| parse_delimiter(&cell))
            .unzip();
        (rows.len() >= 2).then_some(Self {
            range: table.range(),
            green: Arc::clone(table.green()),
            rows,
            alignments,
            dashes,
        })
    }

    /// Returns the table containing `offset`, if any.
    #[must_use]
    pub fn at(syntax: &SyntaxTree, offset: BufferOffset) -> Option<Self> {
        let table = node_chain_at(syntax, offset)
            .into_iter()
            .find(|node| node.kind() == SyntaxKind::Table)?;
        Self::new(&table)
    }

    /// Returns `true` when `syntax` holds this very table node at this range:
    /// the view was read from the current tree, not an older revision.
    pub(super) fn is_current(&self, syntax: &SyntaxTree) -> bool {
        Self::at(syntax, self.range.start).is_some_and(|current| {
            current.range == self.range && Arc::ptr_eq(&current.green, &self.green)
        })
    }

    /// The byte range of the whole table.
    #[must_use]
    pub fn range(&self) -> Range<BufferOffset> {
        self.range.clone()
    }

    /// The number of columns the table has: the header's cell count (GFM
    /// §4.10). This is the contract every [`crate::TableOp`] works against, so
    /// a column added or addressed here always exists in the header and the
    /// delimiter row.
    #[must_use]
    pub fn column_count(&self) -> usize {
        self.rows.first().map_or(0, |row| row.cells.len())
    }

    /// The number of columns to show and navigate: the widest row. A ragged
    /// body row can hold more cells than the header; a renderer following the
    /// spec drops them, but the editor keeps them reachable instead of hiding
    /// text that is still in the CST. Never smaller than [`Self::column_count`],
    /// and never used to address a [`crate::TableOp`].
    #[must_use]
    pub fn display_column_count(&self) -> usize {
        self.rows
            .iter()
            .map(|row| row.cells.len())
            .max()
            .unwrap_or(0)
    }

    /// The number of body rows (rows after the delimiter row).
    #[must_use]
    pub fn body_row_count(&self) -> usize {
        self.rows.len().saturating_sub(2)
    }

    /// The column alignments, read from the delimiter row.
    #[must_use]
    pub fn alignments(&self) -> &[ColumnAlignment] {
        &self.alignments
    }

    /// The full source range of a cell, including its padding. Unlike
    /// [`Self::cell_range`], this is suitable for deciding whether an insertion
    /// point is inside a cell rather than on a row prefix or delimiter.
    #[must_use]
    pub fn cell_source_range(&self, row: usize, column: usize) -> Option<Range<BufferOffset>> {
        let row = self.rows.get(internal_row(row)?)?;
        row.cells.get(column).map(|cell| cell.range.clone())
    }

    /// The content range of a cell, without the padding spaces around it.
    /// Row `0` is the header and body rows start at `1`. `None` when the row
    /// has no such cell (a ragged row). The range of an empty cell is empty
    /// and sits at the start of the cell.
    #[must_use]
    pub fn cell_range(&self, row: usize, column: usize) -> Option<Range<BufferOffset>> {
        let row = self.rows.get(internal_row(row)?)?;
        row.cells.get(column).map(|cell| cell.content.clone())
    }

    /// The cell containing `offset`, as `(row, column)`. Offsets on the
    /// container prefix, a pipe or the line ending map to the nearest cell of
    /// that row; the delimiter row has no cell address.
    #[must_use]
    pub fn cell_at(&self, offset: BufferOffset) -> Option<(usize, usize)> {
        if offset < self.range.start || offset > self.range.end {
            return None;
        }
        let last = self.rows.len().checked_sub(1)?;
        let index = self
            .rows
            .iter()
            .position(|row| offset < row.range.end)
            .unwrap_or(last);
        let row = self.rows.get(index)?;
        let column = row
            .cells
            .iter()
            .position(|cell| offset <= cell.range.end)
            .or(row.cells.len().checked_sub(1))?;
        let numbered = match index {
            0 => 0,
            1 => return None,
            n => n - 1,
        };
        Some((numbered, column))
    }

    pub(super) fn row(&self, internal: usize) -> Option<&Row> {
        self.rows.get(internal)
    }

    pub(super) fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub(super) fn dash_count(&self, column: usize) -> usize {
        self.dashes.get(column).copied().unwrap_or(0)
    }
}

/// Maps a numbered row (`0` header, `1..` body) to its index in `rows`.
pub(super) fn internal_row(row: usize) -> Option<usize> {
    match row {
        0 => Some(0),
        n => n.checked_add(1),
    }
}
