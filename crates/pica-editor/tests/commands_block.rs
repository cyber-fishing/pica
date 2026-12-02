//! `set_heading_level` and `toggle_task`.

mod commands_support;

use commands_support::{check, check_none, open};
use pica_buffer::BufferOffset;
use pica_editor::commands::{set_heading_level, toggle_task};
use pica_editor::{DocumentSession, PaneState};

fn level(level: u8) -> impl Fn(&DocumentSession, &PaneState) -> Option<pica_buffer::Transaction> {
    move |session, pane| set_heading_level(session, pane, level)
}

fn headings(level_: u8, cases: &[(&str, &str)]) {
    for (input, expected) in cases {
        check(input, expected, level(level_));
    }
}

#[test]
fn a_paragraph_becomes_a_heading() {
    headings(
        1,
        &[
            ("a|", "# a|"),
            ("a b|\n", "# a b|\n"),
            ("你好 🙂|", "# 你好 🙂|"),
            ("a|\nb", "# a|\nb"),
            ("«a b»", "# «a b»"),
            ("> a|", "> # a|"),
            ("- a|", "- # a|"),
            ("- [ ] a|", "- [ ] # a|"),
            ("1. a|\n", "1. # a|\n"),
            ("> [!NOTE]\n> a|", "> [!NOTE]\n> # a|"),
            ("x\n\ny|\n", "x\n\n# y|\n"),
        ],
    );
    headings(3, &[("|a", "### |a"), ("  a|", "  ### a|")]);
    headings(6, &[("a|", "###### a|")]);
}

#[test]
fn an_atx_heading_changes_level() {
    headings(
        3,
        &[
            ("# a|", "### a|"),
            ("## 你好|\n", "### 你好|\n"),
            ("###### a|", "### a|"),
            ("# a #|", "### a #|"),
            ("> # a|", "> ### a|"),
            ("#|", "###|"),
        ],
    );
    headings(
        0,
        &[
            ("# a|", "a|"),
            ("### a b|\n", "a b|\n"),
            ("# a ##|", "a|"),
            ("> # a|", "> a|"),
            ("#  你好|", "你好|"),
            ("# |a", "|a"),
            ("#|", "|"),
        ],
    );
    check_none("# a|", level(1));
    check_none("## a|", level(2));
    check_none("a|", level(0));
}

#[test]
fn a_setext_heading_becomes_atx_or_a_paragraph() {
    headings(
        2,
        &[
            ("Title|\n===\n", "## Title|\n"),
            ("Title|\n---\nrest\n", "## Title|\nrest\n"),
            ("Title|\n===", "## Title|"),
            ("> Title|\n> ===\n", "> ## Title|\n"),
            ("你好|\n===\n", "## 你好|\n"),
        ],
    );
    headings(
        0,
        &[("Title|\n===\n", "Title|\n"), ("Title|\n===", "Title|")],
    );
}

#[test]
fn other_blocks_and_selections_do_not_apply() {
    check_none("```\nx|\n```\n", level(1));
    check_none("|", level(1));
    check_none("a|", level(7));
    check_none("a|\n\nb|", level(1));
    check_none("---|\n", level(1));
    check_none("a|", |s: &DocumentSession, p: &PaneState| {
        set_heading_level(s, p, 255)
    });
    check_none("a ⟦b⟧|", level(1));
    check_none("# ⟦b⟧|", level(0));
}

fn task(input: &str, expected: &str) {
    check(input, expected, |session, pane| {
        toggle_task(session, pane, pane.selections().primary().head)
    });
}

#[test]
fn toggle_task_flips_the_checkbox() {
    task("- [| ] a", "- [|x] a");
    task("- [| ]", "- [|x]");
    task("1. [x|]\n2. Next", "1. [ |]\n2. Next");
    task("- |[ ] a", "- |[x] a");
    task("- [ |] a", "- [x|] a");
    task("- [ ]| a", "- [x]| a");
    task("- [x|] a", "- [ |] a");
    task("- [X|] a", "- [ |] a");
    task("* [ |] 你好 🙂\n", "* [x|] 你好 🙂\n");
    task("1. [ |] a\n2. b", "1. [x|] a\n2. b");
    task("- a\n- [x|] b\n", "- a\n- [ |] b\n");
    task("> - [ |] a", "> - [x|] a");
    task("- a\n  - [ |] b", "- a\n  - [x|] b");
}

#[test]
fn toggle_task_only_applies_inside_a_checkbox() {
    for notation in [
        "|- [ ] a",
        "- [ ] a|",
        "- [ ] |a",
        "- a [ |] b",
        "[ |]",
        "|",
        "- [ ]a|",
    ] {
        let editor = open(notation, false);
        let at = editor.pane_state().selections().primary().head;
        assert!(
            toggle_task(&editor.session, editor.pane_state(), at).is_none(),
            "{notation:?}"
        );
    }
    let editor = open("- [ ] a", false);
    assert!(toggle_task(&editor.session, editor.pane_state(), BufferOffset::new(99)).is_none());
}

#[test]
fn toggle_task_is_a_one_byte_edit_without_a_selection() {
    let editor = open("- [ ] a|", false);
    let transaction =
        toggle_task(&editor.session, editor.pane_state(), BufferOffset::new(3)).unwrap();
    assert!(transaction.selection.is_none());
    assert_eq!(transaction.edits.len(), 1);
    assert_eq!(transaction.edits[0].removed_len(), 1);
    assert_eq!(transaction.edits[0].inserted_len(), 1);
}
