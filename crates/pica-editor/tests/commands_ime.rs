//! IME freeze and multi-cursor fallbacks of the structural commands.

mod commands_support;

use commands_support::{check, check_none, open};
use pica_buffer::BufferOffset;
use pica_editor::commands::{
    InlineFormat, backspace, delete_forward, enter, indent, insert_link, insert_text, outdent,
    paste, set_heading_level, toggle_inline, toggle_task,
};

#[test]
fn every_structural_command_returns_none_during_composition() {
    for notation in [
        "- a\n- ⟦b⟧|",
        "```|⟦x⟧",
        "> # ⟦T⟧|",
        "- [ ] ⟦t⟧|",
        "«a»⟦b⟧",
        "a ⟦你好⟧|",
        "- a\n  - ⟦b⟧|",
    ] {
        check_none(notation, enter);
        check_none(notation, backspace);
        check_none(notation, indent);
        check_none(notation, outdent);
        check_none(notation, |s, p| set_heading_level(s, p, 2));
        check_none(notation, |s, p| insert_link(s, p, "https://x.y"));
        check_none(notation, |s, p| paste(s, p, "https://x.y"));
        for format in [
            InlineFormat::Strong,
            InlineFormat::Emphasis,
            InlineFormat::Code,
            InlineFormat::Strikethrough,
        ] {
            check_none(notation, |s, p| toggle_inline(s, p, format));
        }
    }
}

#[test]
fn text_entry_and_forward_deletion_are_not_frozen() {
    check("a⟦b⟧|", "abX|", |s, p| insert_text(s, p, "X"));
    check("a⟦b⟧|c", "ab|", delete_forward);
}

#[test]
fn toggle_task_is_not_a_keyboard_command_and_ignores_composition() {
    let mut editor = open("- [ ] a⟦b⟧|", false);
    let transaction = toggle_task(&editor.session, BufferOffset::new(3)).unwrap();
    editor
        .session
        .commit(
            Some(editor.pane),
            &transaction,
            None,
            pica_buffer::Timestamp::from_millis(1),
        )
        .unwrap();
    assert!(editor.session.text().to_string().starts_with("- [x]"));
}

#[test]
fn several_selections_fall_back_to_plain_behaviour() {
    // Enter: a line ending at each caret, no list continuation.
    check("- a|\n- b|", "- a\n|\n- b\n|", enter);
    check("```|\n```|", "```\n|\n```\n|", enter);
    // Backspace: plain deletion at each caret, no marker stripping.
    check("- |a\n- |b", "-|a\n-|b", backspace);
    check("# |a\n# |b", "#|a\n#|b", backspace);
    // The structural single-selection commands decline.
    check_none("a|b|c", |s, p| set_heading_level(s, p, 1));
    check_none("a «b» «c»", |s, p| {
        toggle_inline(s, p, InlineFormat::Strong)
    });
    check_none("a «b» «c»", |s, p| insert_link(s, p, "https://x.y"));
}
