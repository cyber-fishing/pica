//! Comprehensive Markdown syntax parsing, dialect isolation, lossless CST,
//! and incremental-vs-full equivalence test matrix (#487, #488, #489, #493).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::{BufferOffset, Rope, TextSource};
use pica_markdown::{DialectFlags, InputEdit, RedNode, SyntaxKind, SyntaxTree, debug_tree};

fn count_kind(node: &RedNode, kind: SyntaxKind) -> usize {
    let mut count = usize::from(node.kind() == kind);
    for child in node.child_nodes() {
        count += count_kind(&child, kind);
    }
    count
}

fn max_depth_of(node: &RedNode, kind: SyntaxKind) -> usize {
    let here = usize::from(node.kind() == kind);
    let child_max = node
        .child_nodes()
        .map(|c| max_depth_of(&c, kind))
        .max()
        .unwrap_or(0);
    here + child_max
}

fn assert_lossless_and_incremental(source: &str, dialect: DialectFlags) {
    let rope = Rope::from(source);
    let tree = SyntaxTree::parse(&rope, dialect);
    let reconstructed: String = tree
        .root()
        .descendant_tokens()
        .iter()
        .map(|t| rope.slice(t.range()).into_owned())
        .collect();
    assert_eq!(
        reconstructed, source,
        "CST failed lossless byte reconstruction for {source:?}"
    );

    // Verify incremental reparse matches a fresh full parse after inserting
    // and deleting near the middle of the document.
    let mid = rope.next_grapheme_boundary(BufferOffset::new(source.len() / 2));
    let mut edited = rope.clone();
    edited.replace(mid..mid, "x").expect("insert into rope");
    let inc = tree.reparse(
        &edited,
        InputEdit {
            start: mid,
            old_end: mid,
            new_end: mid + 1,
        },
    );
    let full = SyntaxTree::parse(&edited, dialect);
    assert_eq!(
        debug_tree(&inc.root(), &edited),
        debug_tree(&full.root(), &edited),
        "incremental CST diverged from full parse on {source:?}"
    );
}

#[test]
fn empty_nested_list_items_parse_in_pica_but_keep_commonmark_strict() {
    let pica = DialectFlags::pica();
    let cm = DialectFlags::commonmark();
    let gfm = DialectFlags::gfm();

    for (src, expected_items, expected_depth) in [
        ("- a\n  - ", 2, 2),
        ("- a\n  - \n", 2, 2),
        ("- a\n  - b\n    - ", 3, 3),
        ("- a\n  - b\n    - c\n      - ", 4, 4),
        ("* a\n  * ", 2, 2),
        ("+ a\n  + ", 2, 2),
        ("1. a\n   1. ", 2, 2),
        ("1) a\n   1) ", 2, 2),
        ("- a\n  1. ", 2, 2),
        ("1. a\n   - ", 2, 2),
        ("> - a\n>   - ", 2, 2),
    ] {
        let tree = SyntaxTree::parse(src, pica);
        assert_eq!(
            count_kind(&tree.root(), SyntaxKind::ListItem),
            expected_items,
            "pica ListItem count mismatch for {src:?}: {}",
            debug_tree(&tree.root(), src)
        );
        assert_eq!(
            max_depth_of(&tree.root(), SyntaxKind::ListItem),
            expected_depth,
            "pica nesting depth mismatch for {src:?}: {}",
            debug_tree(&tree.root(), src)
        );
        assert_eq!(
            count_kind(&tree.root(), SyntaxKind::Heading),
            0,
            "empty nested bullet must never hijack parent into Setext heading for {src:?}"
        );
        assert_lossless_and_incremental(src, pica);
    }

    // Strict CommonMark and GFM stay 100% unchanged: `- a\n  - ` is Setext H2,
    // and `1. a\n   1. ` stays a single item with paragraph continuation.
    let cm_bullet = SyntaxTree::parse("- a\n  - ", cm);
    assert_eq!(count_kind(&cm_bullet.root(), SyntaxKind::ListItem), 1);
    assert_eq!(count_kind(&cm_bullet.root(), SyntaxKind::Heading), 1);

    let gfm_ordered = SyntaxTree::parse("1. a\n   1. ", gfm);
    assert_eq!(count_kind(&gfm_ordered.root(), SyntaxKind::ListItem), 1);

    // Negative cases in Pica dialect: bare `-` (no trailing space), `---`, and
    // top-level paragraph followed by `- ` must NOT trigger empty nested items.
    let bare_setext = SyntaxTree::parse("- a\n  -", pica);
    assert_eq!(count_kind(&bare_setext.root(), SyntaxKind::ListItem), 1);
    assert_eq!(count_kind(&bare_setext.root(), SyntaxKind::Heading), 1);

    let dashes_setext = SyntaxTree::parse("- a\n  ---", pica);
    assert_eq!(count_kind(&dashes_setext.root(), SyntaxKind::ListItem), 1);
    assert_eq!(count_kind(&dashes_setext.root(), SyntaxKind::Heading), 1);

    let top_level_para = SyntaxTree::parse("hello\n- ", pica);
    assert_eq!(count_kind(&top_level_para.root(), SyntaxKind::ListItem), 0);
}

#[test]
fn math_syntax_matrix_covers_dollar_paren_bracket_and_nested_blocks() {
    let pica = DialectFlags::pica();
    let cm = DialectFlags::commonmark();

    // Multi-line `\[ ... \]` and single-line `\[ E = mc^2 \]` parse as MathBlock.
    for src in [
        "\\[\nE = mc^2\n\\]\n",
        "\\[ E = mc^2 \\]\n",
        "> \\[\n> a^2 + b^2 = c^2\n> \\]\n",
        "- \\[\n  \\int_0^1 x\\,dx\n  \\]\n",
        "> $$\n> x^2 + y^2 = z^2\n> $$\n",
        "- $$\n  \\sum_{i=1}^n i\n  $$\n",
    ] {
        let tree = SyntaxTree::parse(src, pica);
        assert_eq!(
            count_kind(&tree.root(), SyntaxKind::MathBlock),
            1,
            "expected MathBlock for {src:?}: {}",
            debug_tree(&tree.root(), src)
        );
        assert_lossless_and_incremental(src, pica);
    }

    // Single-line `$$ E = mc^2 $$` with spaces parses as InlineMath inside Paragraph.
    for src in [
        "$$ E = mc^2 $$\n",
        "Energy $$ E = mc^2 $$ formula\n",
        "Inline \\(a + b\\) and $x + y$\n",
    ] {
        let rope = Rope::from(src);
        let tree = SyntaxTree::parse(&rope, pica);
        let para = tree.top_level_block(0).unwrap();
        let ic = para
            .child_nodes()
            .find(|c| c.kind() == SyntaxKind::InlineContent)
            .unwrap();
        let resolved = tree.inline(&rope, &ic);
        assert!(
            count_kind(&resolved, SyntaxKind::InlineMath) >= 1,
            "expected InlineMath for {src:?}: {}",
            debug_tree(&resolved, &rope)
        );
        assert_lossless_and_incremental(src, pica);
    }

    // Negative cases: currency, empty `$$   $$`, multiple escaped brackets `\[a\]\[b\]`,
    // and strict CommonMark mode stay non-math.
    for non_math in [
        "$ 5 and $ 10\n",
        "$100 and $200\n",
        "$$   $$\n",
        "\\[a\\]\\[b\\]\n",
    ] {
        let rope = Rope::from(non_math);
        let tree = SyntaxTree::parse(&rope, pica);
        assert_eq!(
            count_kind(&tree.root(), SyntaxKind::MathBlock),
            0,
            "unexpected MathBlock for {non_math:?}"
        );
        if let Some(para) = tree.top_level_block(0)
            && let Some(ic) = para
                .child_nodes()
                .find(|c| c.kind() == SyntaxKind::InlineContent)
        {
            let resolved = tree.inline(&rope, &ic);
            assert_eq!(
                count_kind(&resolved, SyntaxKind::InlineMath),
                0,
                "unexpected InlineMath for {non_math:?}"
            );
        }
        assert_lossless_and_incremental(non_math, pica);
    }

    let cm_bracket = SyntaxTree::parse("\\[\nE = mc^2\n\\]\n", cm);
    assert_eq!(count_kind(&cm_bracket.root(), SyntaxKind::MathBlock), 0);
}

#[test]
fn nested_quotes_callouts_and_full_markdown_kitchen_sink_are_lossless_and_incremental() {
    let pica = DialectFlags::pica();
    let doc = concat!(
        "---\n",
        "title: 全语法体检\n",
        "tags: [rust, markdown]\n",
        "---\n\n",
        "# 一级标题\n\n",
        "## 二级标题\n\n",
        "正文含 **中文粗体**、*斜体*、~~删除线~~、==高亮==、`行内代码`、^上标^、~下标~、[链接](https://example.com)、[^1] 与 [[term:CST|语法树]]。\n\n",
        "- 一级无序\n",
        "  - 二级无序\n",
        "    - 三级无序\n",
        "      - \n",
        "  1. 嵌套有序一\n",
        "  2. 嵌套有序二\n",
        "- [ ] 未完成任务\n",
        "- [x] 已完成任务\n\n",
        "> 外层引用\n",
        "> > 中层引用\n",
        "> > > 内层引用\n\n",
        "> [!NOTE]- 可折叠提示\n",
        "> > Callout 内部嵌套引用\n",
        ">\n",
        "> $$\n",
        "> \\alpha + \\beta = \\gamma\n",
        "> $$\n\n",
        "> > [!TIP]+ 引用内部嵌套 Callout\n",
        "> > 正文内容\n\n",
        "| 列 A | 列 B |\n",
        "| :--- | ---: |\n",
        "| $x^2$ | \\(y_1\\) |\n\n",
        "```rust\n",
        "fn main() { println!(\"你好 🦀\"); }\n",
        "```\n\n",
        "\\[\n",
        "\\int_0^\\infty e^{-x^2}\\,dx = \\frac{\\sqrt{\\pi}}{2}\n",
        "\\]\n\n",
        "$$ E = mc^2 $$\n\n",
        "> ---\n\n",
        "[^1]: 脚注定义正文\n",
    );

    assert_lossless_and_incremental(doc, pica);

    let tree = SyntaxTree::parse(doc, pica);
    assert_eq!(count_kind(&tree.root(), SyntaxKind::Frontmatter), 1);
    assert!(count_kind(&tree.root(), SyntaxKind::Heading) >= 2);
    assert!(max_depth_of(&tree.root(), SyntaxKind::ListItem) >= 4);
    assert!(max_depth_of(&tree.root(), SyntaxKind::BlockQuote) >= 3);
    assert_eq!(count_kind(&tree.root(), SyntaxKind::Callout), 2);
    assert_eq!(count_kind(&tree.root(), SyntaxKind::Table), 1);
    assert_eq!(count_kind(&tree.root(), SyntaxKind::FencedCodeBlock), 1);
    assert_eq!(count_kind(&tree.root(), SyntaxKind::MathBlock), 2);
    assert_eq!(count_kind(&tree.root(), SyntaxKind::ThematicBreak), 1);
    assert_eq!(count_kind(&tree.root(), SyntaxKind::FootnoteDefinition), 1);
}
