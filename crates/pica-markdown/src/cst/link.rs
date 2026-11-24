//! Where a link, image or autolink points: the one implementation shared by
//! the HTML renderer, export and the editor presentation.

use pica_buffer::TextSource;

use super::{child_of_kind, has_token, normalize_newlines, strip_outer, text_without_prefixes};
use crate::inline::unescape;
use crate::red::RedNode;
use crate::syntax_kind::{SyntaxKind, TokenKind};
use crate::tree::SyntaxTree;

/// The resolved destination and title of a link, image or autolink.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LinkTarget {
    /// The destination with backslash escapes and character references
    /// decoded. It is neither percent-encoded nor checked against a URL
    /// policy; that is up to the consumer.
    pub destination: String,
    /// The title, decoded the same way; `None` when absent or empty.
    pub title: Option<String>,
}

/// Resolves a `Link` or `Image` node (inline, or reference in full, collapsed
/// or shortcut form) or an `Autolink` node.
///
/// A reference whose definition does not exist resolves to an empty
/// destination. Returns `None` for any other kind of node. `source` must be
/// the text `tree` was parsed from.
pub fn link_target(
    source: &(impl TextSource + ?Sized),
    tree: &SyntaxTree,
    node: &RedNode,
) -> Option<LinkTarget> {
    match node.kind() {
        SyntaxKind::Link | SyntaxKind::Image => Some(link_or_image(source, tree, node)),
        SyntaxKind::Autolink => Some(LinkTarget {
            destination: autolink_destination(source, node),
            title: None,
        }),
        _ => None,
    }
}

fn non_empty(title: String) -> Option<String> {
    (!title.is_empty()).then_some(title)
}

fn link_or_image(
    source: &(impl TextSource + ?Sized),
    tree: &SyntaxTree,
    node: &RedNode,
) -> LinkTarget {
    let raw = |kind| {
        child_of_kind(node, kind)
            .map(|child| normalize_newlines(&text_without_prefixes(source, &child)))
    };
    if has_token(node, TokenKind::OpenParen) {
        let destination = raw(SyntaxKind::Destination).unwrap_or_default();
        let destination = match destination.strip_prefix('<') {
            Some(inner) => inner.strip_suffix('>').unwrap_or(inner).to_owned(),
            None => destination,
        };
        return LinkTarget {
            destination: unescape(&destination),
            title: raw(SyntaxKind::Title)
                .and_then(|title| non_empty(unescape(strip_outer(&title)))),
        };
    }
    let label = match raw(SyntaxKind::RefLabel) {
        Some(label) if label.len() > 2 => strip_outer(&label).to_owned(),
        _ => child_of_kind(node, SyntaxKind::LinkText)
            .map(|text| {
                strip_outer(&normalize_newlines(&text_without_prefixes(source, &text))).to_owned()
            })
            .unwrap_or_default(),
    };
    match tree.references().link(&label) {
        Some(definition) => LinkTarget {
            destination: unescape(&definition.destination),
            title: definition
                .title
                .as_deref()
                .and_then(|title| non_empty(unescape(title))),
        },
        None => LinkTarget::default(),
    }
}

/// The destination of an autolink: `<...>` and extended autolinks, with
/// `mailto:` and `http://` added where the text has no scheme.
fn autolink_destination(source: &(impl TextSource + ?Sized), node: &RedNode) -> String {
    let raw = text_without_prefixes(source, node);
    match raw.strip_prefix('<') {
        Some(inner) => {
            let inner = inner.strip_suffix('>').unwrap_or(inner);
            if inner.contains(':') {
                inner.to_owned()
            } else {
                format!("mailto:{inner}")
            }
        }
        None if raw
            .get(..4)
            .is_some_and(|head| head.eq_ignore_ascii_case("www.")) =>
        {
            format!("http://{raw}")
        }
        None if raw.contains("://") => raw,
        None => format!("mailto:{raw}"),
    }
}
