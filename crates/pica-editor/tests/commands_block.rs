//! `set_heading_level` and `toggle_task`.

mod commands_support;

use commands_support::{check, check_none, open};
use pica_buffer::BufferOffset;
use pica_editor::commands::{
    insert_code_block, insert_horizontal_rule, insert_math_block, insert_table,
    set_code_block_language, set_code_block_language_at, set_heading_level, toggle_blockquote,
    toggle_ordered_list, toggle_task, toggle_task_at_caret, toggle_task_list,
    toggle_unordered_list,
};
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

#[test]
fn toggle_task_at_caret_works_from_anywhere_on_task_items() {
    check("- [ ] buy milk|", "- [x] buy milk|", toggle_task_at_caret);
    check("- [x] 买牛奶 🙂|", "- [ ] 买牛奶 🙂|", toggle_task_at_caret);
    check("> - [ ] nested|", "> - [x] nested|", toggle_task_at_caret);
    check(
        "- [ ] «one\n- [x] two»",
        "- [x] «one\n- [x] two»",
        toggle_task_at_caret,
    );
    check(
        "- [x] «one\n- [x] two»",
        "- [ ] «one\n- [ ] two»",
        toggle_task_at_caret,
    );
    check_none("plain paragraph|", toggle_task_at_caret);
    check_none("- bullet item|", toggle_task_at_caret);
    check_none("- [ ] ⟦ime⟧|", toggle_task_at_caret);
}

#[test]
fn toggle_list_commands_convert_and_remove_cleanly() {
    // Unordered list
    check("hello|", "- hello|", toggle_unordered_list);
    check("- hello|", "hello|", toggle_unordered_list);
    check("1. hello|", "- hello|", toggle_unordered_list);
    check("- [x] hello|", "- hello|", toggle_unordered_list);
    check("> hello|", "> - hello|", toggle_unordered_list);
    check("|", "- |", toggle_unordered_list);
    check("«a\nb\n\nc»", "- «a\n- b\n\n- c»", toggle_unordered_list);
    check_none("```\ncode|\n```\n", toggle_unordered_list);
    check_none("hello ⟦ime⟧|", toggle_unordered_list);

    // Refuses real GFM pipe tables (tested directly because `|` is caret notation above).
    let mut table_doc = DocumentSession::new(
        pica_buffer::Rope::from("| a | b |\n|---|---|\n| 1 | 2 |\n"),
        pica_buffer::BufferMetadata::default(),
        pica_markdown::DialectFlags::pica(),
    );
    let table_pane = table_doc.attach_pane();
    let cell_off = BufferOffset::new(table_doc.text().to_string().find('1').unwrap());
    table_doc
        .pane_mut(table_pane)
        .unwrap()
        .set_selections(pica_buffer::SelectionSet::caret(cell_off));
    assert!(toggle_unordered_list(&table_doc, table_doc.pane(table_pane).unwrap()).is_none());
    assert!(toggle_ordered_list(&table_doc, table_doc.pane(table_pane).unwrap()).is_none());
    assert!(toggle_task_list(&table_doc, table_doc.pane(table_pane).unwrap()).is_none());

    // Ordered list
    check("hello|", "1. hello|", toggle_ordered_list);
    check("1. hello|", "hello|", toggle_ordered_list);
    check("- hello|", "1. hello|", toggle_ordered_list);
    check("- [ ] hello|", "1. hello|", toggle_ordered_list);
    check("«甲\n乙\n丙»", "1. «甲\n2. 乙\n3. 丙»", toggle_ordered_list);
    check("|", "1. |", toggle_ordered_list);

    // Task list
    check("hello|", "- [ ] hello|", toggle_task_list);
    check("- [ ] hello|", "hello|", toggle_task_list);
    check("- [x] hello|", "hello|", toggle_task_list);
    check("- hello|", "- [ ] hello|", toggle_task_list);
    check("1. hello|", "- [ ] hello|", toggle_task_list);
    check("|", "- [ ] |", toggle_task_list);
}

#[test]
fn toggle_blockquote_adds_and_removes_markers() {
    check("hello|", "> hello|", toggle_blockquote);
    check("> hello|", "hello|", toggle_blockquote);
    check("> > nested|", "> nested|", toggle_blockquote);
    check("|", "> |", toggle_blockquote);
    check("«a\n\nb»", "> «a\n>\n> b»", toggle_blockquote);
    check("> «a\n>\n> b»", "«a\n\nb»", toggle_blockquote);
    check_none("---\ntitle: x|\n---\n", toggle_blockquote);
    check_none("a ⟦b⟧|", toggle_blockquote);
}

#[test]
fn block_template_insertions_produce_valid_blocks_and_guard_literal_contexts() {
    // Table insertion (tested directly since `|` is caret notation in `check`).
    for (initial, caret, rows, cols, expected, expected_caret_rel) in [
        ("", 0, 1, 2, "|  |  |\n| --- | --- |\n|  |  |", 2),
        (
            "intro",
            5,
            2,
            3,
            "intro\n\n|  |  |  |\n| --- | --- | --- |\n|  |  |  |\n|  |  |  |",
            "intro\n\n".len() + 2,
        ),
    ] {
        let mut session = DocumentSession::new(
            pica_buffer::Rope::from(initial),
            pica_buffer::BufferMetadata::default(),
            pica_markdown::DialectFlags::pica(),
        );
        let pane = session.attach_pane();
        session
            .pane_mut(pane)
            .unwrap()
            .set_selections(pica_buffer::SelectionSet::caret(BufferOffset::new(caret)));
        let tx =
            insert_table(&session, session.pane(pane).unwrap(), rows, cols).expect("insert_table");
        session
            .commit(
                Some(pane),
                &tx,
                None,
                pica_buffer::Timestamp::from_millis(1),
            )
            .unwrap();
        assert_eq!(session.text().to_string(), expected);
        assert_eq!(
            session.pane(pane).unwrap().selections().primary().head,
            BufferOffset::new(expected_caret_rel)
        );
        let view =
            pica_editor::TableView::at(session.syntax(), BufferOffset::new(expected_caret_rel))
                .expect("parsed table");
        assert_eq!(view.body_row_count(), rows);
        assert_eq!(view.column_count(), cols);
        // Inside an existing table, `insert_table` refuses.
        assert!(insert_table(&session, session.pane(pane).unwrap(), 1, 2).is_none());
    }
    check_none("```\n|\n```\n", |s, p| insert_table(s, p, 1, 2));

    // Code block insertion & wrapping
    check("|", "```rust\n|\n```", |s, p| {
        insert_code_block(s, p, "rust")
    });
    check("intro|", "intro\n\n```\n|\n```", |s, p| {
        insert_code_block(s, p, "")
    });
    check("«let x = 1;»", "```rs\nlet x = 1;|\n```", |s, p| {
        insert_code_block(s, p, "rs")
    });
    // Wrapping text containing triple backticks upgrades the fence to 4 backticks.
    check("«a ``` b»", "````md\na ``` b|\n````", |s, p| {
        insert_code_block(s, p, "md")
    });
    check_none("|", |s, p| insert_code_block(s, p, "a`b"));
    check_none("|", |s, p| insert_code_block(s, p, "a\nb"));
    check_none("```\n|\n```\n", |s, p| insert_code_block(s, p, "rs"));

    // Math block insertion & wrapping
    check("|", "$$\n|\n$$", insert_math_block);
    check("«E = mc^2»", "$$\nE = mc^2|\n$$", insert_math_block);
    check("> intro|", "> intro\n>\n> $$\n> |\n> $$", insert_math_block);
    check_none("$$\n|\n$$\n", insert_math_block);

    // Horizontal rule insertion: uses `***` at byte 0 (so Pica frontmatter
    // never claims it) and `---` everywhere else, never forming a Setext H2!
    check("|", "***\n\n|", insert_horizontal_rule);
    check("Title|", "Title\n\n---\n\n|", insert_horizontal_rule);
    check("Title\n|", "Title\n\n---\n\n|", insert_horizontal_rule);
    check("> q|", "> q\n>\n> ---\n>\n> |", insert_horizontal_rule);
    check_none("```\n|\n```\n", insert_horizontal_rule);
}

#[test]
fn set_code_block_language_updates_preserves_metadata_and_clears() {
    check("```\ncode|\n```\n", "```rust\ncode|\n```\n", |s, p| {
        set_code_block_language(s, p, "rust")
    });
    check(
        "```rs ignore\ncode|\n```\n",
        "```python ignore\ncode|\n```\n",
        |s, p| set_code_block_language(s, p, "python"),
    );
    check("```rust\ncode|\n```\n", "```\ncode|\n```\n", |s, p| {
        set_code_block_language(s, p, "")
    });
    check("~~~js\ncode|\n~~~\n", "~~~ts\ncode|\n~~~\n", |s, p| {
        set_code_block_language(s, p, "ts")
    });
    // No-op when unchanged, invalid language, or outside fenced code blocks.
    check_none("```rust\ncode|\n```\n", |s, p| {
        set_code_block_language(s, p, "rust")
    });
    check_none("```\ncode|\n```\n", |s, p| {
        set_code_block_language(s, p, "")
    });
    check_none("```\ncode|\n```\n", |s, p| {
        set_code_block_language(s, p, "a`b")
    });
    check_none("```\ncode|\n```\n", |s, p| {
        set_code_block_language(s, p, "rust python")
    });
    check_none("plain|", |s, p| set_code_block_language(s, p, "rust"));
    check_none("    indented|\n", |s, p| {
        set_code_block_language(s, p, "rust")
    });
    check_none("```\n⟦x⟧|\n```\n", |s, p| {
        set_code_block_language(s, p, "rust")
    });

    // `set_code_block_language_at` updates a block remotely without moving the caret.
    let editor = open("para|\n\n```js\nlet x = 1;\n```\n", false);
    let block_at = BufferOffset::new(editor.session.text().to_string().find("```js").unwrap());
    let tx = set_code_block_language_at(&editor.session, editor.pane_state(), block_at, "ts")
        .expect("remote lang update");
    assert!(tx.selection.is_none());
    let mut updated = editor.session.text().clone();
    updated.apply_edits(&tx.edits).unwrap();
    assert_eq!(updated.to_string(), "para\n\n```ts\nlet x = 1;\n```\n");
}
