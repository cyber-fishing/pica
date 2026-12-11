//! Snapshot-style block structure tests for every block construct and every
//! block extension, with the extensions on (Pica dialect) and off (strict
//! CommonMark).

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{assert_lossless, commonmark_shape, pica_shape, spec_examples};
use pica_markdown::{DialectFlags, GreenChild, GreenNode, SyntaxKind, SyntaxTree};

/// `(input, shape with the Pica dialect, shape with strict CommonMark)`;
/// `None` means "same as Pica".
const CASES: &[(&str, &str, Option<&str>)] = &[
    ("", "Document", None),
    ("no newline", "(Document (Paragraph InlineContent))", None),
    ("a\r\nb\rc\n", "(Document (Paragraph InlineContent))", None),
    (
        "# h1\n###### h6\n####### no\n#5 no\n",
        "(Document (Heading HeadingMarker InlineContent) (Heading HeadingMarker InlineContent) \
         (Paragraph InlineContent))",
        None,
    ),
    (
        "Title\n=====\nSub\n---\n",
        "(Document (Heading InlineContent HeadingMarker) (Heading InlineContent HeadingMarker))",
        None,
    ),
    ("***\n", "(Document ThematicBreak)", None),
    ("_ _ _\n", "(Document ThematicBreak)", None),
    (
        "    code\n      more\n",
        "(Document IndentedCodeBlock)",
        None,
    ),
    (
        "    a\n\n\n    b\n\n",
        "(Document IndentedCodeBlock BlankLines)",
        None,
    ),
    (
        "```\ncode\n```\n",
        "(Document (FencedCodeBlock OpenFence CodeBody CloseFence))",
        None,
    ),
    (
        "~~~~ info\n~~~\n~~~~\n",
        "(Document (FencedCodeBlock OpenFence InfoString CodeBody CloseFence))",
        None,
    ),
    (
        "```\nunclosed\n",
        "(Document (FencedCodeBlock[MISSING_CLOSE] OpenFence CodeBody))",
        None,
    ),
    (
        "<div>\n*x*\n\n<!-- c -->\n",
        "(Document HtmlBlock BlankLines HtmlBlock)",
        None,
    ),
    (
        "[a]: /a\n[b]: </b> 'B'\npara\n",
        "(Document (LinkReferenceDefinition[HAS_REFERENCES] RefLabel Destination) \
         (LinkReferenceDefinition[HAS_REFERENCES] RefLabel Destination Title) \
         (Paragraph InlineContent))",
        None,
    ),
    (
        "para\n[a]: /not-def\n",
        "(Document (Paragraph InlineContent))",
        None,
    ),
    (
        "[only]: /defs\n===\n",
        "(Document (LinkReferenceDefinition[HAS_REFERENCES] RefLabel Destination) \
         (Paragraph InlineContent))",
        None,
    ),
    (
        "> a\nlazy\n> b\n",
        "(Document (BlockQuote QuoteMarker (Paragraph (InlineContent (ContainerPrefix QuoteMarker)))))",
        None,
    ),
    (
        "> a\n---\n",
        "(Document (BlockQuote QuoteMarker (Paragraph InlineContent)) ThematicBreak)",
        None,
    ),
    (
        "> a\n> > b\n> - c\n",
        "(Document (BlockQuote QuoteMarker (Paragraph InlineContent) (BlockQuote (ContainerPrefix \
         QuoteMarker) QuoteMarker (Paragraph InlineContent)) (List[TIGHT_LIST] (ListItem \
         (ContainerPrefix QuoteMarker) ListMarker (Paragraph InlineContent)))))",
        None,
    ),
    (
        "- a\n- b\n",
        "(Document (List[TIGHT_LIST] (ListItem ListMarker (Paragraph InlineContent)) (ListItem \
         ListMarker (Paragraph InlineContent))))",
        None,
    ),
    (
        "- a\n\n- b\n",
        "(Document (List (ListItem ListMarker (Paragraph InlineContent) BlankLines) (ListItem \
         ListMarker (Paragraph InlineContent))))",
        None,
    ),
    (
        "- a\n  - b\n\n    c\n- d\n",
        "(Document (List[TIGHT_LIST] (ListItem ListMarker (Paragraph InlineContent) (List \
         (ListItem ContainerPrefix ListMarker (Paragraph InlineContent) BlankLines (Paragraph \
         ContainerPrefix InlineContent)))) (ListItem ListMarker (Paragraph InlineContent))))",
        None,
    ),
    (
        "1. a\n1) b\n",
        "(Document (List[TIGHT_LIST] (ListItem ListMarker (Paragraph InlineContent))) \
         (List[TIGHT_LIST] (ListItem ListMarker (Paragraph InlineContent))))",
        None,
    ),
    (
        "- a\n\n  b\n",
        "(Document (List (ListItem ListMarker (Paragraph InlineContent) BlankLines (Paragraph \
         ContainerPrefix InlineContent))))",
        None,
    ),
    (
        "-\n  foo\n",
        "(Document (List[TIGHT_LIST] (ListItem ListMarker (Paragraph ContainerPrefix \
         InlineContent))))",
        None,
    ),
    (
        "* a\n*\n\n* c\n",
        "(Document (List (ListItem ListMarker (Paragraph InlineContent)) (ListItem ListMarker) \
         BlankLines (ListItem ListMarker (Paragraph InlineContent))))",
        None,
    ),
    (
        "- a\n- b\n\n",
        "(Document (List[TIGHT_LIST] (ListItem ListMarker (Paragraph InlineContent)) (ListItem \
         ListMarker (Paragraph InlineContent) BlankLines)))",
        None,
    ),
    (
        "> ```\n> code\nafter\n",
        "(Document (BlockQuote QuoteMarker (FencedCodeBlock[MISSING_CLOSE] OpenFence (CodeBody \
         (ContainerPrefix QuoteMarker)))) (Paragraph InlineContent))",
        None,
    ),
    (
        "- ```\n  code\n- next\n",
        "(Document (List[TIGHT_LIST] (ListItem ListMarker (FencedCodeBlock[MISSING_CLOSE] \
         OpenFence (CodeBody ContainerPrefix))) (ListItem ListMarker (Paragraph InlineContent))))",
        None,
    ),
    // --- Pica: math blocks -------------------------------------------------
    (
        "$$\nx\n$$\n",
        "(Document (MathBlock OpenMathFence MathBody CloseMathFence))",
        Some("(Document (Paragraph InlineContent))"),
    ),
    (
        "$$\nunclosed\n",
        "(Document (MathBlock[MISSING_CLOSE] OpenMathFence MathBody))",
        Some("(Document (Paragraph InlineContent))"),
    ),
    (
        "> $$\n> a\nb\n",
        "(Document (BlockQuote QuoteMarker (MathBlock[MISSING_CLOSE] OpenMathFence (MathBody \
         (ContainerPrefix QuoteMarker)))) (Paragraph InlineContent))",
        Some(
            "(Document (BlockQuote QuoteMarker (Paragraph (InlineContent (ContainerPrefix QuoteMarker)))))",
        ),
    ),
    ("$$ x $$\n", "(Document (Paragraph InlineContent))", None),
    // --- Pica: frontmatter --------------------------------------------------
    (
        "---\ntitle: x\n---\nbody\n",
        "(Document (Frontmatter OpenFence FrontmatterBody CloseFence) (Paragraph InlineContent))",
        Some(
            "(Document ThematicBreak (Heading InlineContent HeadingMarker) (Paragraph InlineContent))",
        ),
    ),
    (
        "+++\na = 1\n+++\n",
        "(Document (Frontmatter OpenFence FrontmatterBody CloseFence))",
        Some("(Document (Paragraph InlineContent))"),
    ),
    (
        "\u{feff}---\nx: 1\n---\n",
        "(Document (Frontmatter OpenFence FrontmatterBody CloseFence))",
        Some("(Document ThematicBreak (Heading InlineContent HeadingMarker))"),
    ),
    (
        "---\n",
        "(Document (Frontmatter[MISSING_CLOSE] OpenFence))",
        Some("(Document ThematicBreak)"),
    ),
    (
        "---\nkey: v\n----\n",
        "(Document (Frontmatter[MISSING_CLOSE] OpenFence FrontmatterBody) ThematicBreak)",
        Some("(Document ThematicBreak (Heading InlineContent HeadingMarker))"),
    ),
    (
        "text\n---\n",
        "(Document (Heading InlineContent HeadingMarker))",
        None,
    ),
    (
        "\n---\nx\n---\n",
        "(Document BlankLines ThematicBreak (Heading InlineContent HeadingMarker))",
        None,
    ),
    (
        " ---\nx\n",
        "(Document ThematicBreak (Paragraph InlineContent))",
        None,
    ),
    // --- GFM: tables ----------------------------------------------------------
    (
        "| a | b |\n| - | - |\n| 1 | 2 |\nnot row?\n\nafter\n",
        "(Document (Table (TableHeaderRow (TableCell InlineContent) (TableCell InlineContent)) \
         (TableDelimiterRow TableCell TableCell) (TableBodyRow (TableCell InlineContent) \
         (TableCell InlineContent)) (TableBodyRow (TableCell InlineContent))) BlankLines \
         (Paragraph InlineContent))",
        Some("(Document (Paragraph InlineContent) BlankLines (Paragraph InlineContent))"),
    ),
    (
        "p1\n| a |\n| - |\n",
        "(Document (Paragraph InlineContent) (Table (TableHeaderRow (TableCell InlineContent)) \
         (TableDelimiterRow TableCell)))",
        Some("(Document (Paragraph InlineContent))"),
    ),
    (
        "| a | b |\n| - |\n",
        "(Document (Paragraph InlineContent))",
        None,
    ),
    (
        "| a |\n| - |\n> q\n",
        "(Document (Table (TableHeaderRow (TableCell InlineContent)) (TableDelimiterRow \
         TableCell)) (BlockQuote QuoteMarker (Paragraph InlineContent)))",
        Some(
            "(Document (Paragraph InlineContent) (BlockQuote QuoteMarker (Paragraph InlineContent)))",
        ),
    ),
    ("a\n---|---\n", "(Document (Paragraph InlineContent))", None),
    (
        "a | b\n-- | --\n",
        "(Document (Table (TableHeaderRow (TableCell InlineContent) (TableCell InlineContent)) \
         (TableDelimiterRow TableCell TableCell)))",
        Some("(Document (Paragraph InlineContent))"),
    ),
    // --- Pica: footnotes ------------------------------------------------------
    (
        "[^1]: note\n    more\n\nnext\n",
        "(Document (FootnoteDefinition[HAS_REFERENCES] (FootnoteMarker FootnoteId) (Paragraph \
         (InlineContent ContainerPrefix)) BlankLines) (Paragraph InlineContent))",
        Some(
            "(Document (LinkReferenceDefinition[HAS_REFERENCES] RefLabel Destination) \
              (Paragraph InlineContent) BlankLines (Paragraph InlineContent))",
        ),
    ),
    (
        "para\n[^1]: interrupts\n",
        "(Document (Paragraph InlineContent) (FootnoteDefinition[HAS_REFERENCES] (FootnoteMarker \
         FootnoteId) (Paragraph InlineContent)))",
        Some("(Document (Paragraph InlineContent))"),
    ),
    (
        "> [^q]:\n>     quoted\n",
        "(Document (BlockQuote[HAS_REFERENCES] QuoteMarker (FootnoteDefinition[HAS_REFERENCES] \
         (FootnoteMarker FootnoteId) (Paragraph (ContainerPrefix QuoteMarker) InlineContent))))",
        Some(
            "(Document (BlockQuote[HAS_REFERENCES] QuoteMarker (LinkReferenceDefinition\
              [HAS_REFERENCES] RefLabel (ContainerPrefix QuoteMarker) Destination)))",
        ),
    ),
    // --- Pica: callouts ---------------------------------------------------------
    (
        "> [!WARNING]\n> careful\n",
        "(Document (Callout QuoteMarker CalloutHeader (Paragraph (ContainerPrefix QuoteMarker) \
         InlineContent)))",
        Some(
            "(Document (BlockQuote QuoteMarker (Paragraph (InlineContent (ContainerPrefix QuoteMarker)))))",
        ),
    ),
    (
        "> [!TIP] Title\n",
        "(Document (Callout QuoteMarker (CalloutHeader InlineContent)))",
        Some("(Document (BlockQuote QuoteMarker (Paragraph InlineContent)))"),
    ),
    (
        ">\n> [!NOTE]\n",
        "(Document (BlockQuote QuoteMarker (Paragraph (ContainerPrefix QuoteMarker) InlineContent)))",
        None,
    ),
    (
        "> [!NOTE]\n> ---\n",
        "(Document (BlockQuote QuoteMarker (Heading InlineContent (ContainerPrefix QuoteMarker) HeadingMarker)))",
        None,
    ),
    // --- GFM: task lists ----------------------------------------------------------
    (
        "- [ ] t\n- [x] u\n",
        "(Document (List[TIGHT_LIST] (ListItem ListMarker TaskCheckbox (Paragraph InlineContent)) \
         (ListItem ListMarker TaskCheckbox (Paragraph InlineContent))))",
        Some(
            "(Document (List[TIGHT_LIST] (ListItem ListMarker (Paragraph InlineContent)) \
              (ListItem ListMarker (Paragraph InlineContent))))",
        ),
    ),
    (
        "- [ ]\n- [y] u\n",
        "(Document (List[TIGHT_LIST] (ListItem ListMarker TaskCheckbox (Paragraph InlineContent)) \
         (ListItem ListMarker (Paragraph InlineContent))))",
        Some(
            "(Document (List[TIGHT_LIST] (ListItem ListMarker (Paragraph InlineContent)) \
             (ListItem ListMarker (Paragraph InlineContent))))",
        ),
    ),
    (
        "- a\n  [x] b\n",
        "(Document (List[TIGHT_LIST] (ListItem ListMarker (Paragraph (InlineContent ContainerPrefix)))))",
        None,
    ),
    (
        "\u{feff}# t\n",
        "(Document (Heading HeadingMarker InlineContent))",
        None,
    ),
];

#[test]
fn every_construct_has_the_expected_shape() {
    for (input, pica, commonmark) in CASES {
        assert_eq!(pica_shape(input), *pica, "Pica dialect: {input:?}");
        assert_eq!(
            commonmark_shape(input),
            commonmark.unwrap_or(pica),
            "CommonMark dialect: {input:?}"
        );
        for dialect in [DialectFlags::commonmark(), DialectFlags::pica()] {
            assert_lossless(&SyntaxTree::parse(*input, dialect), input);
        }
    }
}

#[test]
fn line_ending_style_does_not_change_structure() {
    for (input, _, _) in CASES.iter().filter(|(input, _, _)| !input.contains('\r')) {
        for ending in ["\r\n", "\r"] {
            let converted = input.replace('\n', ending);
            assert_eq!(
                pica_shape(&converted),
                pica_shape(input),
                "{input:?} with {ending:?} line endings"
            );
            assert_lossless(
                &SyntaxTree::parse(converted.as_str(), DialectFlags::pica()),
                &converted,
            );
        }
    }
}

/// Node kinds that only extensions produce.
const EXTENSION_KINDS: [SyntaxKind; 7] = [
    SyntaxKind::Table,
    SyntaxKind::MathBlock,
    SyntaxKind::Frontmatter,
    SyntaxKind::FootnoteDefinition,
    SyntaxKind::Callout,
    SyntaxKind::CalloutHeader,
    SyntaxKind::TaskCheckbox,
];

fn contains_kind(node: &GreenNode, kinds: &[SyntaxKind]) -> bool {
    kinds.contains(&node.kind())
        || node
            .children()
            .iter()
            .filter_map(GreenChild::as_node)
            .any(|child| contains_kind(child, kinds))
}

#[test]
fn strict_commonmark_never_produces_extension_nodes() {
    let mut inputs: Vec<String> = CASES
        .iter()
        .map(|(input, _, _)| (*input).to_owned())
        .collect();
    inputs.extend(spec_examples().into_iter().map(|example| example.markdown));
    for input in &inputs {
        let tree = SyntaxTree::parse(input.as_str(), DialectFlags::commonmark());
        assert!(!contains_kind(tree.green(), &EXTENSION_KINDS), "{input:?}");
        let gfm = SyntaxTree::parse(input.as_str(), DialectFlags::gfm());
        let pica_only = &EXTENSION_KINDS[1..6];
        assert!(!contains_kind(gfm.green(), pica_only), "GFM: {input:?}");
    }
}

#[test]
fn each_extension_switch_is_independent() {
    let samples = [
        ("| a |\n| - |\n", SyntaxKind::Table, "tables"),
        ("$$\nx\n$$\n", SyntaxKind::MathBlock, "math"),
        ("---\na: 1\n---\n", SyntaxKind::Frontmatter, "frontmatter"),
        ("[^a]: b\n", SyntaxKind::FootnoteDefinition, "footnotes"),
        ("> [!NOTE]\n", SyntaxKind::Callout, "callouts"),
        ("- [x] a\n", SyntaxKind::TaskCheckbox, "task_lists"),
    ];
    for (input, kind, switch) in samples {
        let mut only = DialectFlags::commonmark();
        match switch {
            "tables" => only.tables = true,
            "math" => only.math = true,
            "frontmatter" => only.frontmatter = true,
            "footnotes" => only.footnotes = true,
            "callouts" => only.callouts = true,
            _ => only.task_lists = true,
        }
        let mut all_but = DialectFlags::pica();
        match switch {
            "tables" => all_but.tables = false,
            "math" => all_but.math = false,
            "frontmatter" => all_but.frontmatter = false,
            "footnotes" => all_but.footnotes = false,
            "callouts" => all_but.callouts = false,
            _ => all_but.task_lists = false,
        }
        let on = SyntaxTree::parse(input, only);
        let off = SyntaxTree::parse(input, all_but);
        assert!(contains_kind(on.green(), &[kind]), "{switch} on: {input:?}");
        assert!(
            !contains_kind(off.green(), &[kind]),
            "{switch} off: {input:?}"
        );
        assert_eq!(
            off.green(),
            SyntaxTree::parse(input, DialectFlags::commonmark()).green(),
            "{switch} off must parse as CommonMark"
        );
    }
}

#[test]
fn task_markers_can_end_the_first_line_of_an_item() {
    for source in [
        "- [ ]",
        "- [x] \n",
        "1. [X]\r\n",
        "> - [ ]\n> - Next\n",
        "- [ ]\n  Next\n",
    ] {
        let tree = SyntaxTree::parse(source, DialectFlags::pica());
        assert!(
            contains_kind(tree.green(), &[SyntaxKind::TaskCheckbox]),
            "{source:?}"
        );
        assert_lossless(&tree, source);
        let commonmark = SyntaxTree::parse(source, DialectFlags::commonmark());
        assert!(
            !contains_kind(commonmark.green(), &[SyntaxKind::TaskCheckbox]),
            "{source:?}"
        );
    }

    for source in ["- [x]word", "- [y]", "[x]", "- A [x]"] {
        let tree = SyntaxTree::parse(source, DialectFlags::pica());
        assert!(
            !contains_kind(tree.green(), &[SyntaxKind::TaskCheckbox]),
            "{source:?}"
        );
    }
}

#[test]
fn gfm_table_escaped_pipe_counts_consecutive_backslashes() {
    use pica_buffer::{BufferOffset, TextEdit};
    use pica_markdown::{HtmlOptions, InputEdit, render_html};

    let source = concat!(
        "| Col1 | Col2 |\n",
        "| --- | --- |\n",
        "| a \\| b | c |\n",
        "| path\\\\| next |\n",
        "| a\\\\\\| b | d |\n",
        "| 路径\\\\| 备注 |\n",
    );
    let tree = SyntaxTree::parse(source, DialectFlags::pica());
    assert_lossless(&tree, source);

    let table = tree
        .root()
        .child_nodes()
        .find(|n| n.kind() == SyntaxKind::Table)
        .expect("table");
    let body_rows: Vec<_> = table
        .child_nodes()
        .filter(|n| n.kind() == SyntaxKind::TableBodyRow)
        .collect();
    assert_eq!(body_rows.len(), 4);
    for (idx, row) in body_rows.iter().enumerate() {
        let cells: Vec<_> = row
            .child_nodes()
            .filter(|n| n.kind() == SyntaxKind::TableCell)
            .collect();
        assert_eq!(cells.len(), 2, "row {idx} must have 2 cells");
    }

    let html = render_html(&tree, source, HtmlOptions::default());
    assert!(html.contains("<td>a | b</td>\n<td>c</td>"), "{html}");
    assert!(html.contains("<td>path\\</td>\n<td>next</td>"), "{html}");
    assert!(html.contains("<td>a\\| b</td>\n<td>d</td>"), "{html}");
    assert!(html.contains("<td>路径\\</td>\n<td>备注</td>"), "{html}");

    // Incremental reparse equivalence when turning `\|` into `\\|` and `\\\|`.
    let slash_pos = source.find("\\| b").expect("escaped pipe");
    let mut edited = source.to_owned();
    edited.insert(slash_pos, '\\');
    let edit = TextEdit::insert(BufferOffset::new(slash_pos), "\\");
    let input = InputEdit::covering(std::slice::from_ref(&edit)).unwrap();
    let inc = tree.reparse(edited.as_str(), input);
    let full = SyntaxTree::parse(edited.as_str(), DialectFlags::pica());
    assert_eq!(inc.green(), full.green());
    assert_lossless(&inc, &edited);
}

#[test]
fn unclosed_leading_frontmatter_does_not_swallow_markdown_body() {
    use pica_buffer::{BufferOffset, TextEdit};
    use pica_markdown::InputEdit;

    // Typing `---\n` directly above existing heading and paragraph preserves both.
    let above_heading = "---\n# Heading\n\nParagraph text.\n";
    let tree = SyntaxTree::parse(above_heading, DialectFlags::pica());
    assert_lossless(&tree, above_heading);
    assert_eq!(
        pica_shape(above_heading),
        "(Document (Frontmatter[MISSING_CLOSE] OpenFence) (Heading HeadingMarker InlineContent) BlankLines (Paragraph InlineContent))"
    );

    // Blank line after `---` followed by body is emitted as BlankLines, not swallowed.
    let with_blank = "---\n\n# 标题 🙂\n\n正文。\n";
    assert_eq!(
        pica_shape(with_blank),
        "(Document (Frontmatter[MISSING_CLOSE] OpenFence) BlankLines (Heading HeadingMarker InlineContent) BlankLines (Paragraph InlineContent))"
    );

    // YAML header lines stay inside the unclosed frontmatter, stopping at body blocks.
    let yaml_then_body = "---\ntitle: Demo\ntags:\n  - rust\n\n# Body\n\nHello.\n";
    assert_eq!(
        pica_shape(yaml_then_body),
        "(Document (Frontmatter[MISSING_CLOSE] OpenFence FrontmatterBody) BlankLines (Heading HeadingMarker InlineContent) BlankLines (Paragraph InlineContent))"
    );

    // Closing the frontmatter later reparses incrementally identically to a full parse.
    let insert_at = yaml_then_body.find("\n\n# Body").unwrap();
    let mut closed = yaml_then_body.to_owned();
    closed.insert_str(insert_at, "\n---");
    let edit = TextEdit::insert(BufferOffset::new(insert_at), "\n---");
    let input = InputEdit::covering(std::slice::from_ref(&edit)).unwrap();
    let base = SyntaxTree::parse(yaml_then_body, DialectFlags::pica());
    let inc = base.reparse(closed.as_str(), input);
    let full = SyntaxTree::parse(closed.as_str(), DialectFlags::pica());
    assert_eq!(inc.green(), full.green());
    assert_eq!(
        pica_shape(&closed),
        "(Document (Frontmatter OpenFence FrontmatterBody CloseFence) BlankLines (Heading HeadingMarker InlineContent) BlankLines (Paragraph InlineContent))"
    );
}
