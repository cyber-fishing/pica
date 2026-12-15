//! Enter: fence pairing, list and quote continuation, plain breaks.

mod commands_support;

use commands_support::{check, check_none, commit_and_check_undo, open};
use pica_buffer::{BufferOffset, Timestamp};
use pica_editor::ProjectionPolicy;
use pica_editor::commands::{backspace, enter, insert_text, soft_enter};
use pica_markdown::{DialectFlags, SyntaxKind, SyntaxTree};

fn table(cases: &[(&str, &str)]) {
    for (input, expected) in cases {
        check(input, expected, enter);
    }
}

#[test]
fn plain_breaks() {
    table(&[
        ("ab|cd", "ab\n|cd"),
        ("你好 🙂|\n", "你好 🙂\n|\n"),
        ("# Title|", "# Title\n|"),
        ("# Ti|tle\n", "# Ti\n|tle\n"),
        ("a\n|", "a\n\n|"),
        ("|", "\n|"),
    ]);
}

#[test]
fn selections_are_replaced_by_a_line_ending() {
    table(&[
        ("a«bc»d", "a\n|d"),
        ("a|b|c", "a\n|b\n|c"),
        ("- a«b»c", "- a\n|c"),
        ("- «a»", "- \n|"),
    ]);
}

#[test]
fn the_current_lines_ending_wins_over_the_document_style() {
    // The document is detected as LF, but the caret's line ends with CRLF.
    let mut editor = open("a|\r\nb\n", false);
    let transaction = enter(&editor.session, editor.pane_state()).unwrap();
    commit_and_check_undo(&mut editor, &transaction);
    assert_eq!(editor.session.text().to_string(), "a\r\n\r\nb\n");
    assert_eq!(
        editor.pane_state().selections().primary().head,
        BufferOffset::new(3)
    );
}

#[test]
fn fences_are_paired() {
    table(&[
        ("```|", "```\n|\n```"),
        ("```|\n", "```\n|\n```\n"),
        ("```rust|\n", "```rust\n|\n```\n"),
        ("```日本 🙂|\n", "```日本 🙂\n|\n```\n"),
        ("~~~|", "~~~\n|\n~~~"),
        ("~~~~ js x|\n", "~~~~ js x\n|\n~~~~\n"),
        ("````|", "````\n|\n````"),
        ("$$|", "$$\n|\n$$"),
        ("text\n\n```|\n", "text\n\n```\n|\n```\n"),
        ("```|\n\n", "```\n|\n```\n\n"),
        ("> ```|", "> ```\n> |\n> ```"),
        ("> ```rs|\n", "> ```rs\n> |\n> ```\n"),
        ("> > $$|\n", "> > $$\n> > |\n> > $$\n"),
        ("- ```|", "- ```\n  |\n  ```"),
        ("1. ```|\n", "1. ```\n   |\n   ```\n"),
        ("- a\n  ```|\n", "- a\n  ```\n  |\n  ```\n"),
        ("> - ```|\n", "> - ```\n>   |\n>   ```\n"),
        ("- [ ] t\n  ```|", "- [ ] t\n  ```\n  |\n  ```"),
    ]);
}

#[test]
fn a_fence_with_a_body_is_not_paired() {
    table(&[
        ("```|\ncode\n", "```\n|\ncode\n"),
        ("> ```|\n> code\n", "> ```\n> |\n> code\n"),
        ("$$|\nx\n", "$$\n|\nx\n"),
        ("- ```|\n  code\n", "- ```\n  |\n  code\n"),
    ]);
}

#[test]
fn a_fence_is_only_paired_at_the_end_of_its_opening_line() {
    table(&[
        ("`|``", "`\n|``"),
        ("```|rust\n", "```\n|rust\n"),
        ("```\nco|de", "```\nco\n|de"),
    ]);
}

#[test]
fn the_paired_fence_parses_as_closed_inside_the_same_container() {
    for notation in ["```|", "> ```|\n", "- ```|\n", "> - $$|\n", "~~~ js|\n"] {
        for crlf in [false, true] {
            let mut editor = open(notation, crlf);
            assert!(
                pica_markdown::debug_tree(&editor.session.syntax().root(), editor.session.text())
                    .contains("MISSING_CLOSE")
            );
            let transaction = enter(&editor.session, editor.pane_state()).unwrap();
            commit_and_check_undo(&mut editor, &transaction);
            let tree =
                pica_markdown::debug_tree(&editor.session.syntax().root(), editor.session.text());
            assert!(!tree.contains("MISSING_CLOSE"), "{notation:?}: {tree}");
            assert!(tree.contains("CloseFence") || tree.contains("CloseMathFence"));
            // Container and fence stay one top-level block.
            assert_eq!(editor.session.syntax().top_level_count(), 1, "{tree}");
            // The caret is on the empty middle line.
            let caret = editor.pane_state().selections().primary().head;
            let text = editor.session.text().to_string();
            let line_start = text[..caret.get()].rfind('\n').map_or(0, |i| i + 1);
            assert!(!text[line_start..caret.get()].contains('`'));
        }
    }
}

#[test]
fn backspace_on_the_paired_middle_line_restores_the_text_before_enter() {
    for notation in [
        "```|",
        "```rust|\n",
        "~~~|\nrest\n",
        "$$|\n",
        "> ```|\n",
        "- ```|\n",
        "> - ```js|\nx\n",
        "- a\n  ```|\n",
        "> > $$|",
    ] {
        for crlf in [false, true] {
            let mut editor = open(notation, crlf);
            let before = (
                editor.session.text().to_string(),
                editor.pane_state().selections().clone(),
            );
            let transaction = enter(&editor.session, editor.pane_state()).unwrap();
            commit_and_check_undo(&mut editor, &transaction);
            assert_ne!(editor.session.text().to_string(), before.0);
            let transaction = backspace(&editor.session, editor.pane_state()).unwrap();
            commit_and_check_undo(&mut editor, &transaction);
            assert_eq!(editor.session.text().to_string(), before.0, "{notation:?}");
            assert_eq!(*editor.pane_state().selections(), before.1, "{notation:?}");
        }
    }
}

#[test]
fn lists_continue() {
    table(&[
        ("- a|", "- a\n- |"),
        ("* a|", "* a\n* |"),
        ("+ a|", "+ a\n+ |"),
        ("- ab|cd", "- ab\n- |cd"),
        ("- 你好 🙂|\n- b\n", "- 你好 🙂\n- |\n- b\n"),
        ("1. a|", "1. a\n2. |"),
        ("9) a|", "9) a\n10) |"),
        ("007. a|", "007. a\n008. |"),
        ("-   a|", "-   a\n-   |"),
        ("  - a|", "  - a\n  - |"),
        ("- a\n  b|", "- a\n  b\n- |"),
        ("- a\n  - b|", "- a\n  - b\n  - |"),
        ("1) a\n   1) b|", "1) a\n   1) b\n   2) |"),
        ("- a\n  1. b|\n", "- a\n  1. b\n  2. |\n"),
        ("> - a|", "> - a\n> - |"),
        ("> > 1. a|", "> > 1. a\n> > 2. |"),
        ("- [ ] t|", "- [ ] t\n- [ ] |"),
        ("- [x] t|", "- [x] t\n- [ ] |"),
        ("- [X] 任务 🙂|", "- [X] 任务 🙂\n- [ ] |"),
        ("- [ ] ab|cd", "- [ ] ab\n- [ ] |cd"),
        ("- # H|", "- # H\n- |"),
    ]);
}

#[test]
fn enter_in_a_later_paragraph_of_an_item_keeps_the_indentation() {
    table(&[
        ("- a\n\n  b|", "- a\n\n  b\n  |"),
        ("1. a\n\n   b|", "1. a\n\n   b\n   |"),
    ]);
}

#[test]
fn an_empty_item_ends_the_list_or_moves_out() {
    table(&[
        ("- a\n- |", "- a\n\n|"),
        ("- |", "|"),
        ("- a\n\n- |", "- a\n\n|"),
        ("1. a\n2. |", "1. a\n\n|"),
        ("- a\n  - b\n  - |", "- a\n  - b\n- |"),
        ("- a\n  - b\n- |", "- a\n  - b\n\n|"),
        ("- a\n  - b\n    - c\n    - |", "- a\n  - b\n    - c\n  - |"),
        ("1. a\n   1. b\n   1. |\n", "1. a\n   1. b\n1. |\n"),
        ("> - |", "> |"),
        ("> - a\n> - |", "> - a\n>\n> |"),
        ("> - a\n>\n> - |", "> - a\n>\n> |"),
        ("> - a\n>   - b\n>   - |", "> - a\n>   - b\n> - |"),
        ("> > - a\n> > - |", "> > - a\n> >\n> > |"),
        ("- [ ] a\n- [ ] |", "- [ ] a\n\n|"),
        ("- [x] |", "|"),
        ("- [x]|", "|"),
        ("> - [ ]|\n> - Next", "> |\n> - Next"),
        ("  - |", "|"),
        ("- a\n- |\n- b\n", "- a\n\n|\n- b\n"),
    ]);
}

#[test]
fn quotes_and_callouts_continue() {
    table(&[
        ("> a|", "> a\n> |"),
        ("> ab|cd", "> ab\n> |cd"),
        ("> 你好 🙂|", "> 你好 🙂\n> |"),
        ("> > a|", "> > a\n> > |"),
        (">a|", ">a\n>|"),
        ("> # T|", "> # T\n> |"),
        ("> [!NOTE] Title|", "> [!NOTE] Title\n> |"),
        ("> [!NOTE]\n> body|", "> [!NOTE]\n> body\n> |"),
        ("> a\nlazy|", "> a\nlazy\n> |"),
        ("> ```\n> x|\n> ```\n", "> ```\n> x\n> |\n> ```\n"),
    ]);
}

#[test]
fn an_empty_quoted_line_leaves_the_quote() {
    table(&[
        ("> a\n> |", "> a\n|"),
        ("> a\n>|", "> a\n|"),
        ("> > a\n> > |", "> > a\n> |"),
        ("> [!NOTE]\n> |", "> [!NOTE]\n|"),
        ("> a\n> |\n> b\n", "> a\n|\n> b\n"),
    ]);
}

#[test]
fn the_ime_composition_owns_the_key() {
    check_none("- ⟦a⟧|", enter);
    check_none("```|⟦x⟧", enter);
    check_none("- 甲\n- ⟦正文⟧|", enter);
}

#[test]
fn exiting_list_starts_independent_paragraph_for_subsequent_typing_and_enter() {
    for crlf in [false, true] {
        for projection in [ProjectionPolicy::LiveWysiwyg, ProjectionPolicy::RawSource] {
            let mut ed = open("- 甲|", crlf);
            ed.session
                .pane_mut(ed.pane)
                .unwrap()
                .set_projection(projection);

            let tx1 = enter(&ed.session, ed.pane_state()).unwrap();
            commit_and_check_undo(&mut ed, &tx1);
            let tx2 = enter(&ed.session, ed.pane_state()).unwrap();
            commit_and_check_undo(&mut ed, &tx2);
            let tx3 = insert_text(&ed.session, ed.pane_state(), "正文").unwrap();
            commit_and_check_undo(&mut ed, &tx3);

            let eol = if crlf { "\r\n" } else { "\n" };
            let after_text = format!("- 甲{eol}{eol}正文");
            assert_eq!(ed.session.text().to_string(), after_text);

            // Incremental CST and fresh full reparse both place `正文` in a
            // top-level Paragraph outside the List (#541).
            let full = SyntaxTree::parse(&after_text, DialectFlags::pica());
            assert_eq!(ed.session.syntax().root().green(), full.root().green());
            let top_kinds: Vec<SyntaxKind> = (0..ed.session.syntax().top_level_count())
                .filter_map(|i| ed.session.syntax().top_level_kind(i))
                .collect();
            assert_eq!(
                top_kinds,
                vec![SyntaxKind::List, SyntaxKind::Paragraph],
                "expected independent paragraph outside list (crlf={crlf}, projection={projection:?})"
            );

            // Next Return stays in normal text without re-creating a list bullet.
            let tx4 = enter(&ed.session, ed.pane_state()).unwrap();
            commit_and_check_undo(&mut ed, &tx4);
            assert_eq!(
                ed.session.text().to_string(),
                format!("- 甲{eol}{eol}正文{eol}")
            );
            assert_eq!(
                ed.pane_state().selections().primary().head,
                ed.session.text().end()
            );

            // Undo/redo across all four steps cleanly restores every state.
            for _ in 0..4 {
                ed.session.undo(Some(ed.pane)).unwrap();
            }
            assert_eq!(ed.session.text().to_string(), "- 甲");
            for _ in 0..4 {
                ed.session.redo(Some(ed.pane)).unwrap();
            }
            assert_eq!(
                ed.session.text().to_string(),
                format!("- 甲{eol}{eol}正文{eol}")
            );
        }
    }
}

#[test]
fn nested_three_level_blockquote_midlist_and_shift_enter_list_exit() {
    // 3-level nested list steps out level-by-level, then exits into top-level paragraph.
    let mut nested = open("- a\n  - b\n    - c|", false);
    let tx = enter(&nested.session, nested.pane_state()).unwrap();
    commit_and_check_undo(&mut nested, &tx);
    assert_eq!(nested.render(), "- a\n  - b\n    - c\n    - |");

    let tx = enter(&nested.session, nested.pane_state()).unwrap();
    commit_and_check_undo(&mut nested, &tx);
    assert_eq!(nested.render(), "- a\n  - b\n    - c\n  - |");

    let tx = enter(&nested.session, nested.pane_state()).unwrap();
    commit_and_check_undo(&mut nested, &tx);
    assert_eq!(nested.render(), "- a\n  - b\n    - c\n- |");

    let tx = enter(&nested.session, nested.pane_state()).unwrap();
    commit_and_check_undo(&mut nested, &tx);
    assert_eq!(nested.render(), "- a\n  - b\n    - c\n\n|");

    let tx = insert_text(&nested.session, nested.pane_state(), "独立段落").unwrap();
    commit_and_check_undo(&mut nested, &tx);
    let tx = enter(&nested.session, nested.pane_state()).unwrap();
    commit_and_check_undo(&mut nested, &tx);
    assert_eq!(nested.render(), "- a\n  - b\n    - c\n\n独立段落\n|");

    // Blockquote list exit keeps the quote level and places typed text outside the list.
    let mut quoted = open("> - 甲|", false);
    for _ in 0..2 {
        let tx = enter(&quoted.session, quoted.pane_state()).unwrap();
        commit_and_check_undo(&mut quoted, &tx);
    }
    assert_eq!(quoted.render(), "> - 甲\n>\n> |");
    let tx = insert_text(&quoted.session, quoted.pane_state(), "引用正文").unwrap();
    commit_and_check_undo(&mut quoted, &tx);
    let tx = enter(&quoted.session, quoted.pane_state()).unwrap();
    commit_and_check_undo(&mut quoted, &tx);
    assert_eq!(quoted.render(), "> - 甲\n>\n> 引用正文\n> |");
    let quote_children: Vec<SyntaxKind> = quoted
        .session
        .syntax()
        .root()
        .child_nodes()
        .find(|n| n.kind() == SyntaxKind::BlockQuote)
        .unwrap()
        .child_nodes()
        .map(|n| n.kind())
        .filter(|k| !matches!(k, SyntaxKind::BlankLines | SyntaxKind::QuoteMarker))
        .collect();
    assert_eq!(
        quote_children,
        vec![SyntaxKind::List, SyntaxKind::Paragraph]
    );

    // Mid-list exit preserves following items and their nested hierarchy.
    let mut mid = open("- 一\n- |\n- 二\n  - 二之一\n", false);
    let tx = enter(&mid.session, mid.pane_state()).unwrap();
    commit_and_check_undo(&mut mid, &tx);
    let tx = insert_text(&mid.session, mid.pane_state(), "插段").unwrap();
    commit_and_check_undo(&mut mid, &tx);
    let tx = enter(&mid.session, mid.pane_state()).unwrap();
    commit_and_check_undo(&mut mid, &tx);
    assert_eq!(mid.render(), "- 一\n\n插段\n|\n- 二\n  - 二之一\n");
    let mid_kinds: Vec<SyntaxKind> = (0..mid.session.syntax().top_level_count())
        .filter_map(|i| mid.session.syntax().top_level_kind(i))
        .filter(|k| *k != SyntaxKind::BlankLines)
        .collect();
    assert_eq!(
        mid_kinds,
        vec![SyntaxKind::List, SyntaxKind::Paragraph, SyntaxKind::List]
    );

    // Shift+Return keeps continuation inside the current list item.
    let mut soft = open("- 甲|", false);
    let tx = soft_enter(&soft.session, soft.pane_state()).unwrap();
    soft.session
        .commit(Some(soft.pane), &tx, None, Timestamp::from_millis(1))
        .unwrap();
    assert_eq!(soft.render(), "- 甲\n  |");
}
