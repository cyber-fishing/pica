//! `cst::link_target` resolves links, images and autolinks the way the HTML
//! renderer does, without percent-encoding.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_markdown::cst::{LinkTarget, child_of_kind, link_target};
use pica_markdown::{DialectFlags, SyntaxKind, SyntaxTree};

/// The targets of the links, images and autolinks of the first paragraph.
fn targets(markdown: &str) -> Vec<LinkTarget> {
    let tree = SyntaxTree::parse(markdown, DialectFlags::pica());
    let paragraph = tree
        .root()
        .child_nodes()
        .find(|node| node.kind() == SyntaxKind::Paragraph)
        .unwrap();
    let content = child_of_kind(&paragraph, SyntaxKind::InlineContent).unwrap();
    tree.inline(markdown, &content)
        .child_nodes()
        .filter_map(|node| link_target(markdown, &tree, &node))
        .collect()
}

fn target(destination: &str, title: Option<&str>) -> LinkTarget {
    LinkTarget {
        destination: destination.to_owned(),
        title: title.map(str::to_owned),
    }
}

#[test]
fn inline_destinations_decode_escapes_and_references_but_not_percent() {
    assert_eq!(
        targets("[t](/u?a=1&amp;b=2 \"x &quot;y\\\"\")\n"),
        [target("/u?a=1&b=2", Some("x \"y\""))]
    );
    assert_eq!(
        targets("[j](&#106;avascript:x)\n"),
        [target("javascript:x", None)]
    );
    assert_eq!(
        targets("[p](</a b/中文.png>)\n"),
        [target("/a b/中文.png", None)]
    );
    assert_eq!(targets("[p](/a%20b\\_c)\n"), [target("/a%20b_c", None)]);
    assert_eq!(targets("![i](a.png \"\")\n"), [target("a.png", None)]);
}

#[test]
fn reference_links_resolve_through_their_definitions() {
    let md = "[full][R] [collapsed][] [short] ![img][R] [missing][nope]\n\n\
              [R]: /r?x=1&amp;y=2 \"T&amp;U\"\n[collapsed]: /c\n[short]: /s\n";
    let got = targets(md);
    assert_eq!(got.len(), 4, "{got:?}");
    assert_eq!(got[0], target("/r?x=1&y=2", Some("T&U")));
    assert_eq!(got[1], target("/c", None));
    assert_eq!(got[2], target("/s", None));
    assert_eq!(got[3], got[0]);
}

#[test]
fn autolinks_get_a_scheme_when_the_text_has_none() {
    assert_eq!(
        targets("<https://x.org/a> <me@x.org> www.x.org\n"),
        [
            target("https://x.org/a", None),
            target("mailto:me@x.org", None),
            target("http://www.x.org", None),
        ]
    );
}

#[test]
fn other_nodes_have_no_target() {
    let markdown = "*x*\n";
    let tree = SyntaxTree::parse(markdown, DialectFlags::pica());
    assert!(link_target(markdown, &tree, &tree.root()).is_none());
}
