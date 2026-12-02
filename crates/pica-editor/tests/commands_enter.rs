//! Enter: fence pairing, list and quote continuation, plain breaks.

mod commands_support;

use commands_support::{check, check_none, commit_and_check_undo, open};
use pica_buffer::BufferOffset;
use pica_editor::commands::{backspace, enter};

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
        ("- a\n- |", "- a\n|"),
        ("- |", "|"),
        ("1. a\n2. |", "1. a\n|"),
        ("- a\n  - b\n  - |", "- a\n  - b\n- |"),
        ("- a\n  - b\n    - c\n    - |", "- a\n  - b\n    - c\n  - |"),
        ("1. a\n   1. b\n   1. |\n", "1. a\n   1. b\n1. |\n"),
        ("> - |", "> |"),
        ("> - a\n>   - b\n>   - |", "> - a\n>   - b\n> - |"),
        ("- [ ] a\n- [ ] |", "- [ ] a\n|"),
        ("- [x] |", "|"),
        ("- [x]|", "|"),
        ("> - [ ]|\n> - Next", "> |\n> - Next"),
        ("  - |", "|"),
        ("- a\n- |\n- b\n", "- a\n|\n- b\n"),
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
}
