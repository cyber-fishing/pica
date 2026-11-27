//! Finding standalone images in the shared CST and resolving their local
//! destinations without touching the file system on the layout thread.

use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};

use pica_buffer::{BufferOffset, Rope};
use pica_editor::{Leaf, LeafKind};
use pica_markdown::cst::link_target;
use pica_markdown::{RedElement, RedNode, SyntaxKind, SyntaxTree, TokenKind};

use super::store::{MediaKey, Slot};
use super::{MediaBlock, MediaContext};
use crate::canvas::{BlockOffset, MediaDep};
use crate::math::source::touched;

/// Presents a paragraph that consists of one image, possibly surrounded by
/// whitespace. Other inline content, unsupported destinations and failed
/// decodes keep the ordinary Markdown projection with its alt text.
pub(crate) fn present(
    cx: &MediaContext<'_>,
    text: &Rope,
    syntax: &SyntaxTree,
    origin: BufferOffset,
    leaf: &Leaf,
    deps: &mut Vec<MediaDep>,
) -> Option<MediaBlock> {
    let node = standalone_image(text, syntax, leaf)?;
    let target = link_target(text, syntax, &node)?;
    let path = local_path(cx.root, cx.document, &target.destination)?;
    let key = MediaKey::new(cx.root, path);
    let range = node.range();
    let revealed = touched(cx.reveal, &range);
    let slot = cx.store.lookup(&key);
    if matches!(slot, Slot::Failed(_))
        && let Some(kind) = cx.store.playable(&key)
    {
        let view = cx.players.lookup(&key, kind);
        deps.push(MediaDep {
            range: BlockOffset::relative(origin, range.start)
                ..BlockOffset::relative(origin, range.end),
            revealed,
            key: key.clone(),
            pending: view.pending(),
        });
        return (!revealed).then_some(MediaBlock::Player { key, view });
    }
    deps.push(MediaDep {
        range: BlockOffset::relative(origin, range.start)..BlockOffset::relative(origin, range.end),
        revealed,
        key,
        pending: matches!(slot, Slot::Pending),
    });
    match (revealed, slot) {
        (false, Slot::Ready(image)) => Some(MediaBlock::Rendered(image)),
        (false, Slot::Pending) => Some(MediaBlock::Placeholder),
        _ => None,
    }
}

/// The key of every local `![]()` destination in the document, so players of
/// embeds that were deleted can be released. Structure comes from the CST;
/// nothing is scanned as text.
pub(crate) fn embedded_keys(
    root: &Path,
    document: &str,
    text: &Rope,
    syntax: &SyntaxTree,
) -> HashSet<MediaKey> {
    let mut keys = HashSet::new();
    let mut stack = vec![syntax.root()];
    while let Some(node) = stack.pop() {
        if node.kind() == SyntaxKind::InlineContent {
            let resolved = syntax.inline(text, &node);
            let mut inline = vec![resolved];
            while let Some(inner) = inline.pop() {
                if inner.kind() == SyntaxKind::Image
                    && let Some(target) = link_target(text, syntax, &inner)
                    && let Some(path) = local_path(root, document, &target.destination)
                {
                    keys.insert(MediaKey::new(root, path));
                }
                inline.extend(inner.child_nodes());
            }
        } else {
            stack.extend(node.child_nodes());
        }
    }
    keys
}

/// Finds the only meaningful inline child when it is an image. The inline
/// structure comes from `pica-markdown`; this module never scans Markdown.
fn standalone_image(text: &Rope, syntax: &SyntaxTree, leaf: &Leaf) -> Option<RedNode> {
    let top = syntax.top_level_block_at(leaf.range.start)?;
    if !matches!(leaf.kind, LeafKind::Paragraph) {
        return None;
    }
    let paragraph = find_paragraph(&top, &leaf.content_range)?;
    let content = paragraph
        .child_nodes()
        .find(|node| node.kind() == SyntaxKind::InlineContent)?;
    let resolved = syntax.inline(text, &content);
    let mut image = None;
    for child in resolved.children() {
        match child {
            RedElement::Node(node) if node.kind() == SyntaxKind::Image && image.is_none() => {
                image = Some(node);
            }
            RedElement::Token(token) if token.kind() == TokenKind::Whitespace => {}
            _ => return None,
        }
    }
    image
}

/// The paragraph a leaf shows: its range is exactly the leaf's content range
/// (container markers such as `- ` and `> ` are outside both).
fn find_paragraph(node: &RedNode, range: &Range<BufferOffset>) -> Option<RedNode> {
    if node.kind() == SyntaxKind::Paragraph && node.range() == *range {
        return Some(node.clone());
    }
    node.child_nodes()
        .find_map(|child| find_paragraph(&child, range))
}

/// Resolves a URL-style relative destination against the document's directory.
/// This is lexical only: the background loader performs the use-time canonical
/// sandbox check before opening the file.
fn local_path(root: &Path, document: &str, destination: &str) -> Option<PathBuf> {
    if destination.is_empty()
        || destination.starts_with('/')
        || destination.starts_with("//")
        || destination.contains('\\')
        || destination.contains('\0')
    {
        return None;
    }
    // A scheme, query and fragment are URL concerns, not local file names.
    // Percent-encoded path bytes are decoded below.
    let path = destination.split(['#', '?']).next().unwrap_or(destination);
    if path.is_empty() || has_scheme(path) {
        return None;
    }
    let decoded = percent_decode(path)?;
    // Decode before checking separators too: an encoded absolute path or
    // Windows separator must not change meaning after the initial checks.
    if decoded.starts_with('/') || decoded.contains('\\') {
        return None;
    }
    let mut parts: Vec<&str> = document
        .rsplit_once('/')
        .map_or(Vec::new(), |(parent, _)| parent.split('/').collect());
    for part in decoded.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            name => parts.push(name),
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(
        parts
            .iter()
            .fold(root.to_path_buf(), |path, part| path.join(part)),
    )
}

/// Distinguishes a URI scheme from an ordinary colon in a file name.
fn has_scheme(path: &str) -> bool {
    let Some((scheme, _)) = path.split_once(':') else {
        return false;
    };
    !scheme.is_empty()
        && scheme.chars().enumerate().all(|(at, ch)| {
            ch.is_ascii_alphabetic()
                || (at > 0 && (ch.is_ascii_digit() || matches!(ch, '+' | '-' | '.')))
        })
}

fn percent_decode(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let high = hex(*bytes.get(at + 1)?)?;
            let low = hex(*bytes.get(at + 2)?)?;
            decoded.push(high * 16 + low);
            at += 3;
        } else {
            decoded.push(bytes[at]);
            at += 1;
        }
    }
    if decoded.contains(&0) {
        return None;
    }
    String::from_utf8(decoded).ok()
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pica_editor::{DisplayMap, ProjectionPolicy, present_block};
    use pica_markdown::DialectFlags;

    #[test]
    fn local_destinations_are_relative_to_the_document() {
        let root = Path::new("/workspace");
        assert_eq!(
            local_path(root, "notes/today/doc.md", "../图片/封面%20图.png"),
            Some(root.join("notes/图片/封面 图.png"))
        );
        assert_eq!(
            local_path(root, "doc.md", "images/a.png#preview"),
            Some(root.join("images/a.png"))
        );
        assert_eq!(local_path(root, "notes/doc.md", "../../outside.png"), None);
        assert_eq!(local_path(root, "doc.md", "/tmp/outside.png"), None);
        assert_eq!(local_path(root, "doc.md", "%2Ftmp/outside.png"), None);
        assert_eq!(local_path(root, "doc.md", "%5Ctmp%5Coutside.png"), None);
        assert_eq!(
            local_path(root, "doc.md", "https://example.com/a.png"),
            None
        );
        assert_eq!(local_path(root, "doc.md", "data:image/png;base64,AA"), None);
        assert_eq!(local_path(root, "doc.md", "bad%ZZ"), None);
    }

    #[test]
    fn only_an_image_only_paragraph_is_replaced() {
        let rope = Rope::from("![alt](image.png)\n\ntext ![alt](image.png)\n\n![](empty.png)\n");
        let syntax = SyntaxTree::parse(&rope, DialectFlags::pica());
        let map = DisplayMap::build(&rope, &syntax, ProjectionPolicy::LiveWysiwyg, &[], None);
        let matches: Vec<_> = (0..syntax.top_level_count())
            .filter(|index| {
                let block = present_block(&rope, &syntax, &map, *index).expect("block");
                standalone_image(&rope, &syntax, &block.leaves[0]).is_some()
            })
            .collect();
        assert_eq!(matches, [0, 4]);
    }
}
