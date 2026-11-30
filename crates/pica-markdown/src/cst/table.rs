//! Reads column metadata from a parsed GFM table delimiter row.

use pica_buffer::BufferOffset;

use crate::{RedNode, SyntaxKind, TokenKind};

/// The alignment of a GFM table column, from its delimiter cell.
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

/// Reads the alignment and number of hyphens for each cell of a
/// `TableDelimiterRow`, in column order.
pub fn table_delimiters(row: &RedNode) -> impl Iterator<Item = (ColumnAlignment, usize)> + '_ {
    row.child_nodes()
        .filter(|cell| cell.kind() == SyntaxKind::TableCell)
        .map(|cell| delimiter(&cell))
}

fn delimiter(cell: &RedNode) -> (ColumnAlignment, usize) {
    let (mut first, mut last) = (None, None);
    let mut dashes = 0;
    for token in cell.descendant_tokens() {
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
    let right = last == Some(TokenKind::Colon) && dashes > 0;
    let alignment = match (left, right) {
        (true, true) => ColumnAlignment::Center,
        (true, false) => ColumnAlignment::Left,
        (false, true) => ColumnAlignment::Right,
        (false, false) => ColumnAlignment::None,
    };
    (alignment, dashes)
}
