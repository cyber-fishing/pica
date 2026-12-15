//! Tests for `==highlight==` syntax in Pica dialect vs CommonMark/GFM.

use pica_buffer::Rope;
use pica_markdown::{DialectFlags, HtmlOptions, SyntaxKind, SyntaxTree, render_html};

fn parse_with(src: &str, dialect: DialectFlags) -> (Rope, SyntaxTree) {
    let rope = Rope::from(src);
    let tree = SyntaxTree::parse(&rope, dialect);
    (rope, tree)
}

fn has_kind(rope: &Rope, tree: &SyntaxTree, kind: SyntaxKind) -> bool {
    fn walk(
        rope: &Rope,
        tree: &SyntaxTree,
        node: pica_markdown::RedNode,
        kind: SyntaxKind,
    ) -> bool {
        if node.kind() == kind {
            return true;
        }
        let resolved = if node.kind() == SyntaxKind::InlineContent {
            tree.inline(rope, &node)
        } else {
            node
        };
        resolved
            .child_nodes()
            .any(|child| walk(rope, tree, child, kind))
    }
    walk(rope, tree, tree.root(), kind)
}

#[test]
fn pica_dialect_parses_ascii_and_cjk_highlight_and_renders_mark() {
    let src = "Hello ==important== and 中文==核心高亮==继续。\n";
    let (rope, tree) = parse_with(src, DialectFlags::pica());
    assert!(has_kind(&rope, &tree, SyntaxKind::Highlight));
    let html = render_html(&tree, &rope, HtmlOptions::default());
    assert!(
        html.contains("<mark>important</mark>") && html.contains("<mark>核心高亮</mark>"),
        "expected <mark> elements in HTML, got: {html}"
    );
}

#[test]
fn non_highlight_equals_stay_plain_text_and_commonmark_opts_out() {
    for plain in ["a = b\n", "x == y\n", "a === b\n", "===not===\n"] {
        let (rope, tree) = parse_with(plain, DialectFlags::pica());
        assert!(
            !has_kind(&rope, &tree, SyntaxKind::Highlight),
            "should not parse highlight in {plain:?}"
        );
    }

    let (cm_rope, cm) = parse_with("==mark==\n", DialectFlags::commonmark());
    assert!(!has_kind(&cm_rope, &cm, SyntaxKind::Highlight));
    let (gfm_rope, gfm) = parse_with("==mark==\n", DialectFlags::gfm());
    assert!(!has_kind(&gfm_rope, &gfm, SyntaxKind::Highlight));
}
