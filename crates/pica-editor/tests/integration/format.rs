//! Format Document: rules, safety and the session contract.

use crate::format_support::{check, check_same, session};
use pica_buffer::{BufferOffset, Selection, SelectionSet, Timestamp};
use pica_editor::format::{format_document, format_edits};

#[test]
fn trailing_whitespace_goes_but_hard_breaks_stay() {
    check("a  \nb \nc\t\n", "a  \nb\nc\n");
    check("a  \nb", "a  \nb");
    check("a\\\nb  \n", "a\\\nb\n");
    check("x \n\ny\t\n", "x\n\ny\n");
    check("你好 \n🙂  \n👨‍👩‍👧 \n", "你好\n🙂  \n👨‍👩‍👧\n");
    check("*a \nb* [l \nm](u)\n", "*a\nb* [l\nm](u)\n");
    check("text  ", "text");
}

#[test]
fn code_spans_math_html_code_and_frontmatter_keep_their_bytes() {
    check_same("```\ncode  \n\n\n  x \n```\n");
    check_same("$$\nx  \n\n\ny \n$$\n");
    check_same("<pre>\n  a  \n\n\n  b \n</pre>\n");
    check_same("<!--\n  a  \n\n\n  b \n-->\n");
    check(
        "<div>\n  a  \n\n\n  b \n</div>\n",
        "<div>\n  a  \n\n  b\n</div>\n",
    );
    check_same("---\ntitle: x  \n\n\nk: v \n---\n\ntext\n");
    check_same("    indented  \n\n\n    code \n");
    check_same("`a  \nb`\n");
    check_same("~~~ js \nlet a = 1; \n~~~\n");
    check_same("$a  b$ [l](<u  v> \"t  \")\n");
    check_same("[ref]:   /url   \"t\"\n");
    check_same("```mermaid\ngraph TD\n  A-->B  \n```\n");
}

#[test]
fn blank_runs_between_blocks_collapse_to_one() {
    check("a\n\n\n\nb\n", "a\n\nb\n");
    check("a\n  \n\t\n\nb\n", "a\n\nb\n");
    check("# T\n\n\n- x\n\n\n\n- y\n", "# T\n\n- x\n\n- y\n");
    check("> q\n>\n>\n> r\n", "> q\n>\n> r\n");
    check("- a\n\n\n  b\n", "- a\n\n  b\n");
    check("- a\n\n  \n  b\n", "- a\n\n  b\n");
    check(
        "a\n\n\n```\nx\n\n\ny\n```\n\n\nz\n",
        "a\n\n```\nx\n\n\ny\n```\n\nz\n",
    );
}

#[test]
fn leading_and_trailing_blank_lines_are_left_in_number() {
    check_same("\n\n\na\n");
    check_same("a\n\n\n\n");
    check("\n \n\na  \n \n\n", "\n\n\na\n\n\n");
}

#[test]
fn atx_headings_get_single_spacing() {
    check("#  Title\n", "# Title\n");
    check("##   你好   ##   \n", "## 你好 ##\n");
    check("# T #   \n", "# T #\n");
    check("###\n", "###\n");
    check("#   \n", "#\n");
    check_same("#Title\n");
    check_same("# T\n");
    check("> #   H\n", "> # H\n");
    check("Setext  \n===  \n", "Setext\n===\n");
}

#[test]
fn list_markers_and_checkboxes_get_single_spacing() {
    check("-   a\n", "- a\n");
    check("1.    b\n", "1. b\n");
    check("- [ ]   t\n- [x]  u\n", "- [ ] t\n- [x] u\n");
    check("*    你好\n+   🙂\n", "* 你好\n+ 🙂\n");
    check("-   a\n    - b\n", "- a\n    - b\n");
    check("- a\n  -   b\n", "- a\n  - b\n");
    check("> -   q\n", "> - q\n");
    check_same("- a\n- b\n");
    check_same("1. a\n1. b\n5. c\n");
    check_same("-\ta\n");
}

#[test]
fn list_item_whose_code_would_shift_keeps_its_spacing() {
    check_same("-   a\n\n        code\n");
    check_same("-      code\n");
}

#[test]
fn tables_are_padded_to_the_display_width() {
    check(
        "|a|b|\n|-|:-:|\n|long cell|x|\n",
        "| a         |  b  |\n| --------- | :-: |\n| long cell |  x  |\n",
    );
    check(
        "| a | b | c |\n|:--|--:|:-:|\n| 1 | 22 | 3 |\n",
        "| a   |   b |  c  |\n| :-- | --: | :-: |\n| 1   |  22 |  3  |\n",
    );
    check(
        "| 名前 | 值 |\n|--|--|\n| 你好 | 🙂 |\n| ab | x |\n",
        "| 名前 | 值  |\n| ---- | --- |\n| 你好 | 🙂  |\n| ab   | x   |\n",
    );
    check(
        "|a|b|  \n|-|-|  \n|c|d|\t\n",
        "| a   | b   |\n| --- | --- |\n| c   | d   |\n",
    );
    check(
        "> |a|b|\n> |-|-|\n> |c|d|\n",
        "> | a   | b   |\n> | --- | --- |\n> | c   | d   |\n",
    );
    check(
        "| a | b\n|---|---\n| c | d\n",
        "| a   | b\n| --- | ---\n| c   | d\n",
    );
    check(
        "| a | `x\\|y` |\n|---|---|\n|  | z |\n",
        "| a   | `x\\|y` |\n| --- | ------ |\n|     | z      |\n",
    );
    check_same("| a   | b   |\n| --- | --- |\n| c   | d   |\n");
}

#[test]
fn irregular_tables_keep_their_bytes() {
    check_same("a | b\n--|--\nc | d\n");
    check_same("| a | b |\n|---|---|\n| c |\n");
    check_same("| a | b |\n|---|---|\n| c | d | e |\n");
    check_same("| a |\u{a0}b |\n|---|---|\n| c | d |\n");
}

#[test]
fn quoted_and_nested_structures_format_as_a_whole() {
    check(
        "> #  Q  \n>\n>\n> - [ ]   a  \n>   b \n",
        "> # Q\n>\n> - [ ] a  \n>   b\n",
    );
    check("- a  \n  - b \n\n\n  - c\n", "- a\n  - b\n\n  - c\n");
    check("[^1]: note  \n\n\n[^2]: x\n", "[^1]: note\n\n[^2]: x\n");
}

#[test]
fn an_unclosed_fence_or_math_block_is_left_alone() {
    check_same("```\ncode  \n\n\nmore \n");
    check_same("$$\nx  \n\n\n");
    check("a  \n\n\n```\nx  \n", "a\n\n```\nx  \n");
}

#[test]
fn comments_and_link_destinations_are_untouched() {
    check_same("<!--  keep  -->\n\n[a](<b  c>)\n");
    check("![i  \nj](p.png)  \n", "![i  \nj](p.png)\n");
}

#[test]
fn an_unchanged_document_yields_no_transaction() {
    let (session, pane) = session("# T\n\n- a\n- b\n");
    assert!(format_document(&session, session.pane(pane).unwrap()).is_none());
    assert!(format_edits(&session).is_empty());
}

#[test]
fn formatting_is_one_undo_step_and_restores_clean() {
    let (mut session, pane) = session("a  \n\n\n\nb \n# T  \n");
    session.mark_saved();
    assert!(!session.is_dirty());
    let original = session.text().to_string();
    let transaction = format_document(&session, session.pane(pane).unwrap()).unwrap();
    session
        .commit(Some(pane), &transaction, None, Timestamp::from_millis(1))
        .unwrap();
    assert!(session.is_dirty());
    assert_ne!(session.text().to_string(), original);
    session.undo(Some(pane)).unwrap().unwrap();
    assert_eq!(session.text().to_string(), original);
    assert!(!session.is_dirty());
    assert!(!session.can_undo());
}

#[test]
fn every_pane_keeps_its_place() {
    let (mut session, first) = session("a  \n\n\n\nb\n");
    let second = session.attach_pane();
    let text = session.text().to_string();
    let at_b = BufferOffset::new(text.find('b').unwrap());
    let at_blank = BufferOffset::new(text.find("\n\n\n\n").unwrap() + 2);
    session
        .pane_mut(first)
        .unwrap()
        .set_selections(SelectionSet::caret(at_b));
    session
        .pane_mut(second)
        .unwrap()
        .set_selections(SelectionSet::single(Selection::new(at_blank, at_b)));
    let transaction = format_document(&session, session.pane(first).unwrap()).unwrap();
    session
        .commit(Some(first), &transaction, None, Timestamp::from_millis(1))
        .unwrap();
    assert_eq!(session.text().to_string(), "a\n\nb\n");
    let b = BufferOffset::new(session.text().to_string().find('b').unwrap());
    assert_eq!(session.pane(first).unwrap().selections().primary().head, b);
    let moved = session.pane(second).unwrap().selections().primary();
    assert_eq!(moved.head, b);
    assert!(moved.anchor <= moved.head);
}

#[test]
fn composition_blocks_formatting() {
    let (mut session, pane) = session("a  \n\n\nb\n");
    session
        .pane_mut(pane)
        .unwrap()
        .set_marked_range(Some(BufferOffset::new(0)..BufferOffset::new(1)));
    assert!(format_document(&session, session.pane(pane).unwrap()).is_none());
}

#[test]
fn table_formatting_emits_fine_grained_edits_and_preserves_carets_and_selections() {
    // Minimal table: caret immediately after `a` in `|a|b|` stays right after `a`
    // in `| a   | b   |` instead of jumping to the end of the row.
    let source = "|a|b|\n|-|-|\n";
    let (mut s, first) = session(source);
    let second = s.attach_pane();

    let after_a = BufferOffset::new(2); // `|a▎|b|`
    s.pane_mut(first)
        .unwrap()
        .set_selections(SelectionSet::caret(after_a));
    // Reversed selection covering `b` (`anchor = 4, head = 3`) in secondary pane.
    s.pane_mut(second)
        .unwrap()
        .set_selections(SelectionSet::single(Selection::new(
            BufferOffset::new(4),
            BufferOffset::new(3),
        )));

    let edits = format_edits(&s);
    assert!(
        edits
            .iter()
            .all(|e| !(e.range.start < BufferOffset::new(2) && e.range.end > BufferOffset::new(1))),
        "cell `a` span (1..2) must remain untouched; got {edits:?}"
    );
    assert!(
        edits
            .iter()
            .all(|e| !(e.range.start < BufferOffset::new(4) && e.range.end > BufferOffset::new(3))),
        "cell `b` span (3..4) must remain untouched; got {edits:?}"
    );

    let tx = format_document(&s, s.pane(first).unwrap()).unwrap();
    s.commit(Some(first), &tx, None, Timestamp::from_millis(1))
        .unwrap();
    let formatted = s.text().to_string();
    assert_eq!(formatted, "| a   | b   |\n| --- | --- |\n");

    let expected_after_a = BufferOffset::new(formatted.find('a').unwrap() + 1);
    assert_eq!(
        s.pane(first).unwrap().selections().primary(),
        Selection::caret(expected_after_a)
    );
    let b_pos = formatted.find('b').unwrap();
    let second_sel = s.pane(second).unwrap().selections().primary();
    assert!(
        second_sel.is_reversed(),
        "reversed selection direction must survive"
    );
    assert_eq!(
        second_sel.range(),
        BufferOffset::new(b_pos)..BufferOffset::new(b_pos + 1)
    );

    // Idempotent second pass produces no edits.
    assert!(format_document(&s, s.pane(first).unwrap()).is_none());

    // Single-step undo restores original table and caret.
    s.undo(Some(first)).unwrap().unwrap();
    assert_eq!(s.text().to_string(), source);
    assert_eq!(
        s.pane(first).unwrap().selections().primary(),
        Selection::caret(after_a)
    );
    assert_eq!(
        s.pane(second).unwrap().selections().primary(),
        Selection::new(BufferOffset::new(4), BufferOffset::new(3))
    );
}

#[test]
fn table_formatting_handles_deleted_whitespace_unicode_emoji_and_crlf() {
    let source = "|  中文     |  🙂   |\r\n|---|---|\r\n|👨‍👩‍👧|x|\r\n";
    let (mut s, first) = session(source);
    let second = s.attach_pane();

    // Caret strictly inside deleted trailing spaces after `中文` (before `|`).
    let first_pipe_2 = source.find("|  🙂").unwrap();
    let in_deleted_ws = BufferOffset::new(first_pipe_2 - 1);
    s.pane_mut(first)
        .unwrap()
        .set_selections(SelectionSet::caret(in_deleted_ws));

    // Forward selection covering ZWJ family emoji in row 2 in secondary pane.
    let fam_start = source.find("👨‍👩‍👧").unwrap();
    let fam_end = fam_start + "👨‍👩‍👧".len();
    s.pane_mut(second)
        .unwrap()
        .set_selections(SelectionSet::single(Selection::new(
            BufferOffset::new(fam_start),
            BufferOffset::new(fam_end),
        )));

    let tx = format_document(&s, s.pane(first).unwrap()).unwrap();
    s.commit(Some(first), &tx, None, Timestamp::from_millis(1))
        .unwrap();
    let formatted = s.text().to_string();
    assert!(
        formatted.contains("\r\n"),
        "CRLF line endings must be preserved"
    );
    assert!(!formatted.replace("\r\n", "").contains('\n'));

    // Caret in deleted trailing spaces lands at the preserved pipe boundary,
    // NOT at the end of the row.
    let row0_end = formatted.find("\r\n").unwrap();
    let next_pipe = formatted[1..row0_end].find('|').unwrap() + 1;
    let first_caret = s.pane(first).unwrap().selections().primary().head;
    assert_eq!(first_caret, BufferOffset::new(next_pipe));
    assert!(first_caret.get() < row0_end);

    // Secondary pane's ZWJ emoji selection keeps exact text & forward direction.
    let sec_sel = s.pane(second).unwrap().selections().primary();
    assert!(!sec_sel.is_reversed());
    let new_fam_start = formatted.find("👨‍👩‍👧").unwrap();
    assert_eq!(
        sec_sel.range(),
        BufferOffset::new(new_fam_start)..BufferOffset::new(new_fam_start + "👨‍👩‍👧".len())
    );

    // Idempotent and single-step undo.
    assert!(format_document(&s, s.pane(first).unwrap()).is_none());
    s.undo(Some(first)).unwrap().unwrap();
    assert_eq!(s.text().to_string(), source);
    assert!(!s.can_undo());
}

#[test]
fn quoted_indented_fenced_code_preserves_rendered_body_issue_619() {
    use pica_buffer::{BufferMetadata, Rope};
    use pica_editor::format::{FormatLevel, FormatOptions, format_edits_with_options};
    use pica_markdown::cst::code_block_text;
    use pica_markdown::{DialectFlags, SyntaxKind, SyntaxTree};

    let src = ">  ```sh\n>  ls\n>    -la\n>  ```\n";
    let first_code = |s: &str| -> String {
        let rope = Rope::from(s);
        let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
        let mut stack = vec![tree.root()];
        while let Some(node) = stack.pop() {
            if node.kind() == SyntaxKind::FencedCodeBlock {
                return code_block_text(&rope, &node);
            }
            stack.extend(node.child_nodes());
        }
        panic!("no fenced code block in {s:?}");
    };
    let expected_code = first_code(src);
    assert_eq!(expected_code, "ls\n  -la\n");

    for level in [FormatLevel::Strict, FormatLevel::Constructive] {
        let (mut s, _) = session(src);
        let _ = BufferMetadata::default();
        let opts = FormatOptions {
            level,
            ..FormatOptions::default()
        };
        let edits = format_edits_with_options(&s, &opts);
        if !edits.is_empty() {
            let tx = pica_buffer::Transaction::new(edits);
            s.commit(None, &tx, None, Timestamp::from_millis(1))
                .expect("commit");
        }
        let formatted = s.text().to_string();
        assert_eq!(first_code(&formatted), expected_code, "level={level:?}");
        let second = format_edits_with_options(&s, &opts);
        assert!(
            second.is_empty(),
            "not idempotent at {level:?}: {formatted:?}"
        );
    }
}

#[test]
fn level_2_renumbering_shifts_child_indents_and_keeps_empty_subitems_issue_620() {
    use pica_buffer::Rope;
    use pica_editor::format::{FormatLevel, FormatOptions, format_edits_with_options};
    use pica_markdown::{DialectFlags, SyntaxKind, SyntaxTree};

    let mut src = String::new();
    for i in 1..=11 {
        src.push_str(&format!(
            "1. step {i}\n\n   details {i}\n\n   ```sh\n   echo {i}\n   ```\n\n   - sub {i}\n\n"
        ));
    }
    let count_items_and_top = |text: &str| -> (usize, usize, usize) {
        let rope = Rope::from(text);
        let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
        let mut items = 0usize;
        let mut headings = 0usize;
        let mut stack = vec![tree.root()];
        while let Some(node) = stack.pop() {
            if node.kind() == SyntaxKind::ListItem {
                items += 1;
            }
            if node.kind() == SyntaxKind::Heading {
                headings += 1;
            }
            stack.extend(node.child_nodes());
        }
        let top_blocks = tree
            .root()
            .child_nodes()
            .filter(|n| n.kind() != SyntaxKind::BlankLines)
            .count();
        (top_blocks, items, headings)
    };

    let before = count_items_and_top(&src);
    assert_eq!(before.0, 1, "expected 1 top-level list");

    let opts = FormatOptions {
        level: FormatLevel::Constructive,
        renumber_ordered_lists: true,
        ..FormatOptions::default()
    };
    let (mut s, _) = session(&src);
    let edits = format_edits_with_options(&s, &opts);
    assert!(!edits.is_empty(), "expected renumbering edits");
    s.commit(
        None,
        &pica_buffer::Transaction::new(edits),
        None,
        Timestamp::from_millis(1),
    )
    .expect("commit");
    let formatted = s.text().to_string();
    assert!(
        formatted.contains("10. step 10\n\n    details 10\n"),
        "{formatted}"
    );
    assert!(
        formatted.contains("11. step 11\n\n    details 11\n"),
        "{formatted}"
    );
    assert_eq!(count_items_and_top(&formatted), before, "{formatted}");
    let again = format_edits_with_options(&s, &opts);
    assert!(again.is_empty(), "not idempotent: {formatted}");

    // Empty nested sub-item must keep its trailing space and never turn `a` into a heading.
    for empty_case in ["1. a\n   - \n", "1. a\n   - ", "- a\n  - \n"] {
        for level in [FormatLevel::Strict, FormatLevel::Constructive] {
            let (mut doc, _) = session(empty_case);
            let o = FormatOptions {
                level,
                ..FormatOptions::default()
            };
            let es = format_edits_with_options(&doc, &o);
            if !es.is_empty() {
                doc.commit(
                    None,
                    &pica_buffer::Transaction::new(es),
                    None,
                    Timestamp::from_millis(1),
                )
                .expect("commit");
            }
            let out = doc.text().to_string();
            let (_top, items, headings) = count_items_and_top(&out);
            assert_eq!(
                headings, 0,
                "hijacked heading for {empty_case:?} -> {out:?}"
            );
            assert_eq!(items, 2, "lost list item for {empty_case:?} -> {out:?}");
        }
    }
}
