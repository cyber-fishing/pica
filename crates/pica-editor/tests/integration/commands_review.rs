//! Regression tests for the review findings: verification by reparse, enter
//! before the content start, indent renumbering, backspace joins and marker
//! removal, heading demotion and paste inside containers.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::commands_support;

use crate::commands_support::{apply, chain_kinds, check, check_none, html, open, open_with};
use pica_buffer::TextSource;
use pica_editor::commands::{
    InlineFormat, backspace, enter, indent, insert_link, outdent, paste, set_heading_level,
    toggle_inline,
};
use pica_editor::{DocumentSession, PaneState};
use pica_markdown::{DialectFlags, RedNode, SyntaxKind};

type Tx = Option<pica_buffer::Transaction>;

fn level(level: u8) -> impl Fn(&DocumentSession, &PaneState) -> Tx {
    move |session, pane| set_heading_level(session, pane, level)
}

fn link(url: &'static str) -> impl Fn(&DocumentSession, &PaneState) -> Tx {
    move |session, pane| insert_link(session, pane, url)
}

fn pasting(text: &'static str) -> impl Fn(&DocumentSession, &PaneState) -> Tx {
    move |session, pane| paste(session, pane, text)
}

fn toggle(format: InlineFormat) -> impl Fn(&DocumentSession, &PaneState) -> Tx {
    move |session, pane| toggle_inline(session, pane, format)
}

// --- Fix 1: link destinations round trip ---------------------------------

/// Reads a destination the way the parser does: `<…>` unwrapped, backslash
/// escapes of ASCII punctuation and `&amp;` resolved.
fn unescape(destination: &str) -> String {
    let inner = destination
        .strip_prefix('<')
        .and_then(|rest| rest.strip_suffix('>'))
        .unwrap_or(destination);
    let mut out = String::new();
    let mut rest = inner;
    while let Some(c) = rest.chars().next() {
        let mut chars = rest.chars();
        chars.next();
        match c {
            '\\' if chars
                .clone()
                .next()
                .is_some_and(|n| n.is_ascii_punctuation()) =>
            {
                let escaped = chars.next().unwrap();
                out.push(escaped);
                rest = chars.as_str();
            }
            '&' if rest.starts_with("&amp;") => {
                out.push('&');
                rest = &rest[5..];
            }
            _ => {
                out.push(c);
                rest = chars.as_str();
            }
        }
    }
    out
}

/// The destinations of every link in the document, unescaped.
fn link_destinations(editor: &commands_support::Editor) -> Vec<String> {
    let (text, tree) = (editor.session.text(), editor.session.syntax());
    let mut pending: Vec<RedNode> = tree.root().child_nodes().collect();
    let mut found = Vec::new();
    while let Some(node) = pending.pop() {
        let node = if node.kind() == SyntaxKind::InlineContent {
            tree.inline(text, &node)
        } else {
            node
        };
        if node.kind() == SyntaxKind::Link {
            found.extend(
                node.child_nodes()
                    .filter(|child| child.kind() == SyntaxKind::Destination)
                    .map(|child| unescape(text.slice(child.range()).as_ref())),
            );
        }
        pending.extend(node.child_nodes());
    }
    found
}

const URLS: [&str; 22] = [
    "&#106;avascript:alert(1)",
    "javascript&#58;alert(1)",
    "&#x6A;avascript:1",
    "&Tab;javascript:1",
    "https://x.y/?a=1&b=2",
    "a&amp;b",
    "&lt;x&gt;",
    "a b&c.md",
    "docs\\a.md",
    "a\\",
    "a\\\\b",
    "a(b",
    "a)b",
    "a(b)c",
    "a<b>c",
    "你好&世界/文档.md",
    "#frag&x",
    "?q=1&r=2",
    "&",
    "&&amp;;",
    "https://x.y/a&copy=1",
    "mailto:a@b.c?subject=a&body=b",
];

#[test]
fn link_destinations_round_trip_byte_for_byte() {
    let mut accepted = 0;
    for url in URLS {
        for crlf in [false, true] {
            let Some(editor) = apply("«b»", crlf, link(url)) else {
                continue;
            };
            accepted += 1;
            assert_eq!(link_destinations(&editor), vec![url.to_owned()], "{url:?}");
            // The renderer must not produce a script URL from an entity.
            let rendered = html(&editor).to_ascii_lowercase();
            let href = rendered
                .split("href=\"")
                .nth(1)
                .and_then(|rest| rest.split('"').next())
                .unwrap_or_default()
                .replace("&amp;", "&");
            for scheme in ["javascript:", "data:", "vbscript:"] {
                assert!(!href.starts_with(scheme), "{url:?}: {rendered}");
            }
        }
    }
    assert!(accepted >= 2 * (URLS.len() - 2), "only {accepted} accepted");
}

#[test]
fn entity_spelled_schemes_are_written_as_literal_text() {
    check(
        "«b»",
        "[«b»](&amp;#106;avascript:alert(1))",
        link("&#106;avascript:alert(1)"),
    );
    check(
        "«b»",
        "[«b»](javascript&amp;#58;alert(1))",
        link("javascript&#58;alert(1)"),
    );
    check("«b»", "[«b»](<a&amp;b c>)", link("a&b c"));
    check(
        "«b»",
        "[«b»](https://x.y/?a=1&amp;b=2)",
        link("https://x.y/?a=1&b=2"),
    );
}

// --- Fix 2: enter before the content start -------------------------------

#[test]
fn enter_before_the_content_start_inserts_a_bare_line_ending() {
    for (input, expected) in [
        ("- x\n|- a", "- x\n\n|- a"),
        ("> a\n|> b", "> a\n\n|> b"),
        ("- a\n | b", "- a\n \n| b"),
        ("- a\n|  b", "- a\n\n|  b"),
        ("1|. a", "1\n|. a"),
        ("-| a", "-\n| a"),
        ("> -| a", "> -\n| a"),
        ("|- a", "\n|- a"),
        ("> a\n>| b", "> a\n>\n| b"),
        ("- [ ] t\n|- [ ] u", "- [ ] t\n\n|- [ ] u"),
    ] {
        check(input, expected, enter);
    }
}

#[test]
fn enter_at_or_after_the_content_start_still_continues() {
    for (input, expected) in [
        ("- a\n- |b", "- a\n- \n- |b"),
        ("- a|", "- a\n- |"),
        ("> a|", "> a\n> |"),
        ("> |a", "> \n> |a"),
    ] {
        check(input, expected, enter);
    }
}

// --- Fix 3: indent renumbers ordered items ------------------------------

/// The document's HTML with list start attributes removed.
fn list_shape(editor: &commands_support::Editor) -> String {
    html(editor)
        .replace(" start=\"2\"", "")
        .replace(" start=\"3\"", "")
}

#[test]
fn indented_ordered_items_start_a_list_at_one() {
    for (input, expected) in [
        ("1. a\n2. |b", "1. a\n   1. |b"),
        ("1) a\n2) |b", "1) a\n   1) |b"),
        ("1. a\n2. b|\n3. c", "1. a\n   1. b|\n3. c"),
        ("5. a\n6. b|", "5. a\n   1. b|"),
        ("10. a\n11. b|", "10. a\n    1. b|"),
        ("1. a\n«2. b\n3. c»", "1. a\n   «1. b\n   2. c»"),
        (
            "1. a\n«2. b\n3. c\n4. d»",
            "1. a\n   «1. b\n   2. c\n   3. d»",
        ),
        ("1. a\n2. b\n   c|", "1. a\n   1. b\n      c|"),
        // Joining a sub-list that already exists keeps the number.
        ("1. a\n   1. x\n2. b|", "1. a\n   1. x\n   2. b|"),
        // Bullets are never renumbered.
        ("- a\n- |b", "- a\n  - |b"),
    ] {
        check(input, expected, indent);
    }
}

#[test]
fn indent_aligns_with_the_content_column_of_an_offset_sibling() {
    // Found by the command property test: the previous item sits at column 2
    // and its content (a nested item) starts at column 7, so the moved item
    // needs 7 columns, not the 5 of marker plus gap.
    check("  -    - e\n- z|", "  -    - e\n       - z|", indent);
    check("- a\n - b|", "- a\n  - b|", indent);
    check("  - a\n- b|", "  - a\n    - b|", indent);
}

#[test]
fn indent_respects_tab_stop_columns_after_marker() {
    // A tab after `-` or `1.` advances to column 4 (CommonMark §2.2), so the
    // nested item indents by 4 spaces to reach the previous item's content column.
    check("-\ta\n- b|", "-\ta\n    - b|", indent);
    check("1.\ta\n2. b|", "1.\ta\n    1. b|", indent);
}

#[test]
fn indented_ordered_items_are_nested_list_items() {
    for notation in [
        "1. a\n2. |b",
        "1. a\n«2. b\n3. c»",
        "- a\n- |b",
        "1. a\n2. b|\n   c",
    ] {
        for crlf in [false, true] {
            let editor = apply(notation, crlf, indent).unwrap();
            let head = editor.pane_state().selections().primary().start();
            let kinds = chain_kinds(&editor, head);
            let items = kinds.iter().filter(|k| **k == SyntaxKind::ListItem).count();
            assert_eq!(items, 2, "{notation:?}: {kinds:?}");
            assert!(!kinds.contains(&SyntaxKind::Paragraph) || items == 2);
        }
    }
}

#[test]
fn indent_then_outdent_ordered_items_restores_the_structure() {
    for notation in ["1. a\n2. |b", "1. a\n2. b\n3. c|", "1) a\n7) «b\n8) c»"] {
        for crlf in [false, true] {
            let mut editor = open(notation, crlf);
            let before = list_shape(&editor);
            let tx = indent(&editor.session, editor.pane_state()).unwrap();
            commands_support::commit_and_check_undo(&mut editor, &tx);
            assert_ne!(list_shape(&editor), before, "{notation:?}");
            let tx = outdent(&editor.session, editor.pane_state()).unwrap();
            commands_support::commit_and_check_undo(&mut editor, &tx);
            assert_eq!(list_shape(&editor), before, "{notation:?}");
        }
    }
}

// --- Fix 5: backspace joins and strips safely ---------------------------

#[test]
fn backspace_joins_continuation_lines_of_a_paragraph_in_a_container() {
    for (input, expected) in [
        ("> a\n> |b", "> a|b"),
        ("> a\n> b\n> |c", "> a\n> b|c"),
        ("- a\n  |b", "- a|b"),
        ("> - a\n>   |b", "> - a|b"),
        ("> > a\n> > |b", "> > a|b"),
        ("> 你好\n> |🙂", "> 你好|🙂"),
    ] {
        check(input, expected, backspace);
    }
}

#[test]
fn backspace_marker_removal_leaves_the_container() {
    for (input, expected) in [
        ("- a\n- |b", "- a\n\n|b"),
        ("* a\n* |b", "* a\n\n|b"),
        ("1. a\n2. |b", "1. a\n\n|b"),
        ("> - a\n> - |b", "> - a\n>\n> |b"),
        ("- a\n  - |b", "- a\n\n  |b"),
        ("> a\n\n> |b", "> a\n\n|b"),
        ("- a\n\n- |b", "- a\n\n|b"),
        ("- |a", "|a"),
        ("> |a", "|a"),
    ] {
        check(input, expected, backspace);
    }
}

#[test]
fn backspace_marker_removal_yields_an_independent_paragraph() {
    for notation in [
        "- a\n- |b",
        "> a\n\n> |b",
        "> - a\n> - |b",
        "- a\n  - |b",
        "- [ ] a\n- [ ] |b",
    ] {
        for crlf in [false, true] {
            let editor = apply(notation, crlf, backspace).unwrap();
            let head = editor.pane_state().selections().primary().head;
            let kinds = chain_kinds(&editor, head);
            assert_eq!(
                kinds.last(),
                Some(&SyntaxKind::InlineContent),
                "{notation:?} {kinds:?}"
            );
            assert!(
                kinds.contains(&SyntaxKind::Paragraph),
                "{notation:?} {kinds:?}"
            );
            // The text is a paragraph of its own: the block holding it
            // starts on the caret's row.
            let text = editor.session.text();
            let row = text.offset_to_point(head).row;
            let paragraph = editor
                .session
                .syntax()
                .top_level_block_at(head)
                .and_then(|top| {
                    let mut node = top;
                    loop {
                        if node.kind() == SyntaxKind::Paragraph {
                            break Some(node);
                        }
                        let next = node
                            .child_nodes()
                            .find(|c| c.range().start <= head && head <= c.range().end)?;
                        node = next;
                    }
                })
                .unwrap();
            assert_eq!(
                text.offset_to_point(paragraph.range().start).row,
                row,
                "{notation:?}"
            );
        }
    }
}

// --- Fix 6: toggle_inline verifies the result ----------------------------

#[test]
fn toggle_inline_refuses_wraps_that_do_not_parse_as_the_node() {
    use InlineFormat::{Emphasis, Strong};
    for (notation, formats) in [
        ("«foo\\»", vec![Strong, Emphasis]),
        ("x«\"foo\"»y", vec![Strong, Emphasis]),
        ("*a*«b»", vec![Emphasis]),
        ("**a**«b»", vec![Strong]),
        ("**a«b** c»d", vec![Strong, Emphasis]),
    ] {
        for format in formats {
            check_none(notation, toggle(format));
        }
    }

    let mut strict = DialectFlags::pica();
    strict.cjk_friendly_emphasis = false;
    for crlf in [false, true] {
        for format in [Strong, Emphasis] {
            let editor = open_with("中文«，好»文", crlf, strict);
            assert!(
                toggle_inline(&editor.session, editor.pane_state(), format).is_none(),
                "strict CJK-adjacent wrap must stay literal (crlf: {crlf})"
            );
        }
    }
}

#[test]
fn toggle_inline_combines_bold_and_italic_in_either_order() {
    use InlineFormat::{Emphasis, Strong};
    check("**«both»**", "***«both»***", toggle(Emphasis));
    check("*«both»*", "***«both»***", toggle(Strong));
    check("***«both»***", "**«both»**", toggle(Emphasis));
    check("***«both»***", "*«both»*", toggle(Strong));
    check(
        "到**«海边。潮水退去，»**礁石",
        "到***«海边。潮水退去，»***礁石",
        toggle(Emphasis),
    );
}

#[test]
fn toggle_inline_still_wraps_what_verifies() {
    check("a «b» c", "a **«b»** c", toggle(InlineFormat::Strong));
    check("a «b» c", "a *«b»* c", toggle(InlineFormat::Emphasis));
    check("a «b» c", "a `«b»` c", toggle(InlineFormat::Code));
    check(
        "a «b» c",
        "a ~~«b»~~ c",
        toggle(InlineFormat::Strikethrough),
    );
    check("中文«，好»文", "中文`«，好»`文", toggle(InlineFormat::Code));
    check(
        "中文«，好»文",
        "中文**«，好»**文",
        toggle(InlineFormat::Strong),
    );
    check(
        "中文«，好»文",
        "中文*«，好»*文",
        toggle(InlineFormat::Emphasis),
    );
    check("«foo\\»", "`«foo\\»`", toggle(InlineFormat::Code));
    check("x«\"foo\"»y", "x`«\"foo\"»`y", toggle(InlineFormat::Code));
    check("«你好»", "**«你好»**", toggle(InlineFormat::Strong));
    check("*a* «b»", "*a* **«b»**", toggle(InlineFormat::Strong));
}

// --- Fix 7: insert_link verifies the link ---------------------------------

#[test]
fn insert_link_requires_a_link_with_exactly_the_selected_text() {
    check_none("«foo\\»", link("u"));
    check_none("«a]b»", link("u"));
    check_none("«[a»", link("u"));
    // A bracket inside a code span does not count.
    check("«x `]` y»", "[«x `]` y»](u)", link("u"));
    check("«x `[` y»", "[«x `[` y»](u)", link("u"));
    check("«a\\\\»", "[«a\\\\»](u)", link("u"));
}

// --- Fix 8: removing `#` must not expose other syntax ---------------------

#[test]
fn demoting_a_heading_keeps_its_text_a_paragraph() {
    for (input, expected) in [
        ("# |a", "|a"),
        ("# - item|", "\\- item|"),
        ("# 1. x|", "\\1. x|"),
        ("# > q|", "\\> q|"),
        ("# ---|", "\\---|"),
        ("# ===|", "===|"),
        ("# ```|", "\\```|"),
        ("# a #|", "a|"),
        ("# + x|", "\\+ x|"),
    ] {
        check(input, expected, level(0));
    }
}

#[test]
fn demoting_a_heading_next_to_paragraphs_separates_them() {
    for (input, expected) in [
        ("para\n# ===|", "para\n\n===|"),
        ("para\n# x|", "para\n\nx|"),
        ("# x|\npara", "x|\n\npara"),
        ("para\n# x|\nmore", "para\n\nx|\n\nmore"),
        ("a|\n===\nb", "a|\n\nb"),
        ("a\n===|\nb", "a\n|\nb"),
        ("a|\n===\n\nb", "a|\n\nb"),
        ("> para\n> # x|", "> para\n>\n> x|"),
    ] {
        check(input, expected, level(0));
    }
}

#[test]
fn backspace_on_a_heading_marker_demotes_safely() {
    for (input, expected) in [
        ("# |1. x", "|\\1. x"),
        ("# |- x", "|\\- x"),
        ("# |a", "|a"),
        ("para\n# |x", "para\n\n|x"),
    ] {
        check(input, expected, backspace);
    }
}

#[test]
fn demoted_headings_are_one_paragraph_with_the_former_text() {
    for notation in [
        "# - item|",
        "# 1. x|",
        "para\n# ===|",
        "a|\n===\nb",
        "# x|\npara",
    ] {
        let editor = apply(notation, false, level(0)).unwrap();
        let head = editor.pane_state().selections().primary().head;
        let kinds = chain_kinds(&editor, head);
        assert!(
            kinds.contains(&SyntaxKind::Paragraph),
            "{notation:?}: {kinds:?}"
        );
        assert!(
            !kinds.contains(&SyntaxKind::Heading),
            "{notation:?}: {kinds:?}"
        );
        let rendered = html(&editor);
        assert!(!rendered.contains("<h"), "{notation:?}: {rendered}");
        assert!(
            !rendered.contains("<ul>") && !rendered.contains("<ol"),
            "{notation:?}: {rendered}"
        );
        assert!(
            !rendered.contains("<blockquote"),
            "{notation:?}: {rendered}"
        );
    }
}

// --- Fix 9: paste keeps the container prefix ------------------------------

#[test]
fn pasted_lines_inside_containers_keep_the_prefix() {
    for (input, expected) in [
        ("> a|", "> aX\n> Y|"),
        ("> ```\n> |\n> ```", "> ```\n> X\n> Y|\n> ```"),
        ("- ```\n  |\n  ```", "- ```\n  X\n  Y|\n  ```"),
        ("- a|", "- aX\n  Y|"),
        ("> - a|", "> - aX\n>   Y|"),
        ("> > a|", "> > aX\n> > Y|"),
    ] {
        check(input, expected, pasting("X\nY"));
    }
    check("> a|", "> aX\n>\n> Y|", pasting("X\n\nY"));
    check("a|", "aX\nY|", pasting("X\nY"));
}

#[test]
fn a_quoted_code_block_stays_one_block_after_a_paste() {
    for notation in [
        "> ```\n> |\n> ```\n",
        "> > ```\n> > x|\n> > ```\n",
        "- ```\n  |\n  ```\n",
    ] {
        for crlf in [false, true] {
            let editor = apply(notation, crlf, pasting("a\nb\nc")).unwrap();
            let head = editor.pane_state().selections().primary().head;
            let kinds = chain_kinds(&editor, head);
            assert!(
                kinds.contains(&SyntaxKind::FencedCodeBlock),
                "{notation:?} {kinds:?}"
            );
            assert_eq!(editor.session.syntax().top_level_count(), 1, "{notation:?}");
        }
    }
}
