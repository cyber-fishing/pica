//! `insert_text`, `delete_forward` and `backspace`.

mod commands_support;

use commands_support::{check, check_none, commit_and_check_undo, open};
use pica_buffer::{Timestamp, UndoPolicy};
use pica_editor::commands::{backspace, delete_forward, insert_text};

fn bs(cases: &[(&str, &str)]) {
    for (input, expected) in cases {
        check(input, expected, backspace);
    }
}

#[test]
fn insert_text_replaces_every_selection() {
    let insert = |text: &'static str| move |s: &_, p: &_| insert_text(s, p, text);
    check("a|c", "ab|c", insert("b"));
    check("a«bc»d", "aX|d", insert("X"));
    check("a|b|c", "aX|bX|c", insert("X"));
    check("a«b»c«d»", "aX|cX|", insert("X"));
    check("你|好", "你🙂|好", insert("🙂"));
    check("|", "你好 🙂|", insert("你好 🙂"));
    check_none("a|b", insert(""));
    check("a«b»c", "a|c", insert(""));
}

#[test]
fn insert_text_has_no_markdown_behaviour_not_even_during_composition() {
    let insert = |s: &_, p: &_| insert_text(s, p, "`");
    check("⟦a⟧|", "a`|", insert);
    check("|", "`|", insert);
}

#[test]
fn delete_forward_removes_the_next_cluster() {
    let del = |input: &str, expected: &str| check(input, expected, delete_forward);
    del("a|bc", "a|c");
    del("a|🙂b", "a|b");
    del("a|e\u{301}b", "a|b");
    del("a|👨‍👩‍👧b", "a|b");
    del("a|\nb", "a|b");
    del("你|好", "你|");
    del("a«bc»d", "a|d");
    del("|ab|cd", "|b|d");
    check_none("ab|", delete_forward);
    check_none("|", delete_forward);
}

#[test]
fn backspace_removes_the_previous_cluster() {
    bs(&[
        ("ab|c", "a|c"),
        ("a🙂|b", "a|b"),
        ("ae\u{301}|b", "a|b"),
        ("a👨‍👩‍👧|b", "a|b"),
        ("a\n|b", "a|b"),
        ("你好|", "你|"),
        ("a«bc»d", "a|d"),
        ("ab|c|d", "a|d"),
        ("- a\n  |b", "- a|b"),
        ("# T|", "# |"),
        ("#| T", "| T"),
        ("> a|", "> |"),
        ("-| a", "| a"),
    ]);
    check_none("|ab", backspace);
    check_none("|", backspace);
}

#[test]
fn backspace_strips_a_heading_marker() {
    bs(&[
        ("# |T", "|T"),
        ("## |T\n", "|T\n"),
        ("#  |T", "|T"),
        ("#|", "|"),
        ("# |", "|"),
        ("> # |T", "> |T"),
        ("- # |T", "- |T"),
        ("# |你好 🙂", "|你好 🙂"),
    ]);
}

#[test]
fn backspace_strips_a_list_marker_and_checkbox() {
    bs(&[
        ("- |a", "|a"),
        ("* |a", "|a"),
        ("  - |a", "  |a"),
        ("1. |a", "|a"),
        ("10) |a", "|a"),
        ("- [ ] |a", "|a"),
        ("- [x] |a", "|a"),
        ("- |[ ] a", "|a"),
        ("- a\n- |b", "- a\n\n|b"),
        ("- a\n  - b\n  - |c", "- a\n  - b\n\n  |c"),
        ("> - |a", "> |a"),
        ("- |", "|"),
        ("- |你好 🙂", "|你好 🙂"),
    ]);
}

#[test]
fn backspace_strips_the_innermost_quote_marker() {
    bs(&[
        ("> |a", "|a"),
        (">|a", "|a"),
        ("> > |a", "> |a"),
        ("> a\n> |b", "> a|b"),
        ("> |", "|"),
        ("> [!NOTE]\n> |b", "> [!NOTE]\n\n|b"),
        ("> 你好\n> |🙂", "> 你好|🙂"),
    ]);
}

#[test]
fn backspace_cleans_up_an_empty_paired_fence() {
    bs(&[
        ("```\n|\n```\n", "```|\n"),
        ("```rust\n|\n```", "```rust|"),
        ("$$\n|\n$$", "$$|"),
        ("> ```\n> |\n> ```", "> ```|"),
        ("> > $$\n> > |\n> > $$\n", "> > $$|\n"),
        ("- ```\n  |\n  ```\n", "- ```|\n"),
        // The closer is not the last line: removing it would turn the text
        // after it into code, so this is a plain deletion.
        ("~~~\n|\n~~~\nrest\n", "~~~|\n~~~\nrest\n"),
        ("```\n|\n```\nafter text", "```|\n```\nafter text"),
        ("> ```\n> |\n> ```\n\nrest", "> ```|\n\nrest"),
        // Not an untouched pair: plain deletion.
        ("```\n\n|\n```\n", "```\n|\n```\n"),
        ("```\n |\n```\n", "```\n|\n```\n"),
        ("```\nx|\n```\n", "```\n|\n```\n"),
    ]);
}

#[test]
fn backspace_is_inert_during_composition() {
    check_none("⟦a⟧|", backspace);
    check_none("# ⟦a⟧|", backspace);
}

#[test]
fn typing_and_single_deletions_coalesce_everything_else_starts_a_step() {
    let editor = open("a|b«c»d", false);
    let policy = |t: Option<pica_buffer::Transaction>| t.unwrap().undo_policy;
    let one = open("a|b", false);
    assert_eq!(
        policy(insert_text(&one.session, one.pane_state(), "x")),
        UndoPolicy::Coalesce
    );
    assert_eq!(
        policy(insert_text(&one.session, one.pane_state(), "xy")),
        UndoPolicy::Boundary
    );
    assert_eq!(
        policy(insert_text(&one.session, one.pane_state(), "e\u{301}")),
        UndoPolicy::Coalesce
    );
    assert_eq!(
        policy(backspace(&one.session, one.pane_state())),
        UndoPolicy::Coalesce
    );
    assert_eq!(
        policy(delete_forward(&one.session, one.pane_state())),
        UndoPolicy::Coalesce
    );
    assert_eq!(
        policy(insert_text(&editor.session, editor.pane_state(), "x")),
        UndoPolicy::Boundary
    );
    assert_eq!(
        policy(backspace(&editor.session, editor.pane_state())),
        UndoPolicy::Boundary
    );
    let marker = open("- |a", false);
    assert_eq!(
        policy(backspace(&marker.session, marker.pane_state())),
        UndoPolicy::Boundary
    );
}

#[test]
fn typed_words_undo_in_one_step() {
    let mut editor = open("|", false);
    for (millis, key) in [(0, "a"), (10, "b"), (20, "c")] {
        let transaction = insert_text(&editor.session, editor.pane_state(), key).unwrap();
        editor
            .session
            .commit(
                Some(editor.pane),
                &transaction,
                None,
                Timestamp::from_millis(millis),
            )
            .unwrap();
    }
    assert_eq!(editor.session.text().to_string(), "abc");
    editor.session.undo(Some(editor.pane)).unwrap().unwrap();
    assert_eq!(editor.session.text().to_string(), "");
}

#[test]
fn every_transaction_commits_and_undoes() {
    let mut editor = open("# |T\n", true);
    let transaction = backspace(&editor.session, editor.pane_state()).unwrap();
    commit_and_check_undo(&mut editor, &transaction);
}
