//! List markers and the tight/loose rule (CommonMark §5.2, §5.3).

use crate::green::GreenChild;
use crate::syntax_kind::SyntaxKind;

/// The longest run of digits an ordered list marker may have.
const MAX_ORDERED_DIGITS: usize = 9;

/// A recognised list marker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Marker {
    /// The marker length in bytes.
    pub len: usize,
    /// The bullet character or the ordered delimiter.
    pub marker: u8,
    /// `true` for an ordered marker.
    pub ordered: bool,
}

/// Parses a list marker at the start of `rest`.
///
/// When the marker would interrupt a paragraph, an ordered list must start
/// at 1 and the item must not be empty — unless `allow_empty_with_space` is
/// set (used under Pica's editor dialect for an explicitly indented marker
/// followed by whitespace inside an open list item, e.g. `  - ` or `   1. `).
pub(super) fn parse_marker(
    rest: &str,
    interrupts_paragraph: bool,
    allow_empty_with_space: bool,
) -> Option<Marker> {
    let bytes = rest.as_bytes();
    let marker = match bytes.first() {
        Some(&bullet @ (b'*' | b'+' | b'-')) => Marker {
            len: 1,
            marker: bullet,
            ordered: false,
        },
        Some(b'0'..=b'9') => {
            let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
            if digits > MAX_ORDERED_DIGITS {
                return None;
            }
            let delimiter = *bytes.get(digits)?;
            if delimiter != b'.' && delimiter != b')' {
                return None;
            }
            if interrupts_paragraph && rest.get(..digits) != Some("1") {
                return None;
            }
            Marker {
                len: digits + 1,
                marker: delimiter,
                ordered: true,
            }
        }
        _ => return None,
    };
    let after = rest.get(marker.len..)?;
    if !matches!(after.as_bytes().first(), None | Some(b' ' | b'\t')) {
        return None;
    }
    if interrupts_paragraph
        && after.bytes().all(|b| b == b' ' || b == b'\t')
        && !(allow_empty_with_space && !after.is_empty())
    {
        return None;
    }
    Some(marker)
}

/// Returns the node kind of a child, if it is a node.
fn node_kind(child: &GreenChild) -> Option<SyntaxKind> {
    child.as_node().map(|node| node.kind())
}

/// Returns `true` for the role nodes that precede an item's blocks.
fn is_role(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::ListMarker | SyntaxKind::TaskCheckbox | SyntaxKind::ContainerPrefix
    )
}

/// Returns `true` when a list or list item ends with a blank line,
/// descending into its last child list or item (the reference
/// implementation's `endsWithBlankLine`).
fn trailing_blank(child: &GreenChild) -> bool {
    let Some(node) = child.as_node() else {
        return false;
    };
    if !matches!(node.kind(), SyntaxKind::List | SyntaxKind::ListItem) {
        return false;
    }
    match node.children().last() {
        Some(last) if node_kind(last) == Some(SyntaxKind::BlankLines) => true,
        Some(last) => trailing_blank(last),
        None => false,
    }
}

/// Returns `true` when `children[index]` is followed by a blank line.
fn ends_with_blank(children: &[GreenChild], index: usize) -> bool {
    let followed_by_blank = children
        .get(index + 1)
        .is_some_and(|next| node_kind(next) == Some(SyntaxKind::BlankLines));
    followed_by_blank || children.get(index).is_some_and(trailing_blank)
}

/// Decides whether a list with these children is tight.
///
/// A list is loose when two of its items are separated by a blank line, or
/// when an item directly contains two blocks with a blank line between them.
pub(super) fn is_tight(children: &[GreenChild]) -> bool {
    let items: Vec<usize> = children
        .iter()
        .enumerate()
        .filter(|(_, child)| node_kind(child) == Some(SyntaxKind::ListItem))
        .map(|(index, _)| index)
        .collect();
    for (position, &index) in items.iter().enumerate() {
        let has_next_item = position + 1 < items.len();
        if has_next_item && ends_with_blank(children, index) {
            return false;
        }
        let Some(item) = children.get(index).and_then(GreenChild::as_node) else {
            continue;
        };
        let item_children = item.children();
        let blocks: Vec<usize> = item_children
            .iter()
            .enumerate()
            .filter(|(_, child)| {
                node_kind(child)
                    .is_some_and(|kind| !is_role(kind) && kind != SyntaxKind::BlankLines)
            })
            .map(|(index, _)| index)
            .collect();
        for (block_position, &block) in blocks.iter().enumerate() {
            let has_next_block = block_position + 1 < blocks.len();
            if ends_with_blank(item_children, block) && (has_next_item || has_next_block) {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markers_follow_the_spec() {
        let bullet = parse_marker("- a", false, false);
        assert_eq!(bullet.map(|m| (m.len, m.ordered)), Some((1, false)));
        assert_eq!(parse_marker("12) a", false, false).map(|m| m.len), Some(3));
        assert_eq!(parse_marker("-a", false, false), None);
        assert_eq!(parse_marker("1234567890. a", false, false), None);
        assert_eq!(parse_marker("2. a", true, false), None);
        assert_eq!(
            parse_marker("1. a", true, false).map(|m| m.marker),
            Some(b'.')
        );
        assert_eq!(parse_marker("-   ", true, false), None);
        assert!(parse_marker("- ", true, true).is_some());
        assert!(parse_marker("1. ", true, true).is_some());
        assert_eq!(parse_marker("-", true, true), None);
        assert_eq!(parse_marker("2. ", true, true), None);
        assert!(parse_marker("-", false, false).is_some());
    }
}
