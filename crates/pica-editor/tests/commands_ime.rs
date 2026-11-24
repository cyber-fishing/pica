//! IME freeze and multi-cursor fallbacks of the structural commands.

mod commands_support;

use commands_support::{check, check_none, open};
use pica_buffer::{BufferOffset, Transaction};
use pica_editor::commands::{
    InlineFormat, backspace, delete_forward, enter, indent, insert_link, insert_text, outdent,
    paste, set_heading_level, toggle_inline, toggle_task,
};
use pica_editor::{DocumentSession, PaneState};

type Command = Box<dyn Fn(&DocumentSession, &PaneState) -> Option<Transaction>>;

/// Every exported command that the IME composition freezes, by name. Adding
/// a command to `pica_editor::commands` means adding it here: the test below
/// runs each entry on every composition document.
fn frozen_commands() -> Vec<(&'static str, Command)> {
    let mut commands: Vec<(&'static str, Command)> = vec![
        ("enter", Box::new(enter)),
        ("backspace", Box::new(backspace)),
        ("delete_forward", Box::new(delete_forward)),
        ("indent", Box::new(indent)),
        ("outdent", Box::new(outdent)),
        (
            "set_heading_level",
            Box::new(|s, p| set_heading_level(s, p, 2)),
        ),
        (
            "set_heading_level(0)",
            Box::new(|s, p| set_heading_level(s, p, 0)),
        ),
        (
            "insert_link",
            Box::new(|s, p| insert_link(s, p, "https://x.y")),
        ),
        ("paste url", Box::new(|s, p| paste(s, p, "https://x.y"))),
        ("paste text", Box::new(|s, p| paste(s, p, "a\nb"))),
        (
            "toggle_task",
            Box::new(|s, p| {
                // Every offset of the document, so the checkbox is hit.
                (0..=s.text().len()).find_map(|at| toggle_task(s, p, BufferOffset::new(at)))
            }),
        ),
    ];
    for format in [
        InlineFormat::Strong,
        InlineFormat::Emphasis,
        InlineFormat::Code,
        InlineFormat::Strikethrough,
    ] {
        commands.push((
            "toggle_inline",
            Box::new(move |s, p| toggle_inline(s, p, format)),
        ));
    }
    commands
}

#[test]
fn every_command_but_text_entry_returns_none_during_composition() {
    for notation in [
        "- a\n- ⟦b⟧|",
        "```|⟦x⟧",
        "> # ⟦T⟧|",
        "- [ ] ⟦t⟧|",
        "«a»⟦b⟧",
        "a ⟦你好⟧|",
        "- a\n  - ⟦b⟧|",
        "a⟦b⟧|c",
    ] {
        for (name, command) in frozen_commands() {
            check_none(notation, |s, p| command(s, p));
            let _ = name;
        }
    }
}

#[test]
fn the_commands_do_apply_without_a_composition() {
    // The same commands on the same documents with the composition removed:
    // the freeze, not the document, is what returns `None` above.
    let applicable = [
        ("- a\n- b|", "indent"),
        ("a|b", "delete_forward"),
        ("- [ ] t|", "toggle_task"),
    ];
    for (notation, wanted) in applicable {
        let editor = open(notation, false);
        let applied = frozen_commands()
            .into_iter()
            .filter(|(name, _)| *name == wanted)
            .any(|(_, command)| command(&editor.session, editor.pane_state()).is_some());
        assert!(applied, "{wanted} on {notation:?}");
    }
}

#[test]
fn text_entry_is_not_frozen() {
    check("a⟦b⟧|", "abX|", |s, p| insert_text(s, p, "X"));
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
