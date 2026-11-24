//! `toggle_inline`.

mod commands_support;

use commands_support::{check, check_none, commit_and_check_undo, open};
use pica_editor::commands::{InlineFormat, toggle_inline};

fn toggle(
    format: InlineFormat,
) -> impl Fn(&pica_editor::DocumentSession, &pica_editor::PaneState) -> Option<pica_buffer::Transaction>
{
    move |session, pane| toggle_inline(session, pane, format)
}

fn cases(format: InlineFormat, table: &[(&str, &str)]) {
    for (input, expected) in table {
        check(input, expected, toggle(format));
    }
}

#[test]
fn strong_wraps_and_unwraps() {
    cases(
        InlineFormat::Strong,
        &[
            ("a «b» c", "a **«b»** c"),
            ("a |b", "a **|**b"),
            ("**«b»**", "«b»"),
            ("«**b**»", "«b»"),
            ("**a |b**", "a |b"),
            ("**|a**", "|a"),
            ("a**|**b", "a|b"),
            ("# «T»", "# **«T»**"),
            ("> «a»", "> **«a»**"),
            ("- «a»", "- **«a»**"),
            ("- [ ] «a»", "- [ ] **«a»**"),
            ("你«好 🙂»", "你**«好 🙂»**"),
            ("«a\nb»", "**«a\nb»**"),
            ("a« b »c", "a **«b»** c"),
            ("**a *«b»* c**", "a *«b»* c"),
            ("*a «b»*", "*a **«b»***"),
        ],
    );
}

#[test]
fn emphasis_strike_and_code_wrap_and_unwrap() {
    cases(
        InlineFormat::Emphasis,
        &[
            ("a «b»", "a *«b»*"),
            ("a|", "a*|*"),
            ("*«b»*", "«b»"),
            ("_a «b»_", "a «b»"),
            ("**a «b» c**", "**a *«b»* c**"),
            ("a*|*b", "a|b"),
        ],
    );
    cases(
        InlineFormat::Strikethrough,
        &[
            ("«a»", "~~«a»~~"),
            ("~~«a»~~", "«a»"),
            ("a |", "a ~~|~~"),
            ("a ~~|~~", "a |"),
        ],
    );
    cases(
        InlineFormat::Code,
        &[
            ("«x»", "`«x»`"),
            ("`«x»`", "«x»"),
            ("a|b", "a`|`b"),
            ("a`|`b", "a|b"),
            ("«a`b»", "``«a`b»``"),
            ("«`a»", "`` «`a» ``"),
            ("«a`»", "`` «a`» ``"),
            ("«``»", "``` «``» ```"),
            ("`` «`a» ``", "«`a»"),
            ("«a»", "`«a»`"),
            ("x« a »y", "x` « a » `y"),
            ("`| a `", "|a"),
            ("«你 🙂»", "`«你 🙂»`"),
        ],
    );
}

#[test]
fn the_delimiter_character_follows_the_nearest_node_of_the_kind() {
    cases(
        InlineFormat::Strong,
        &[
            ("__a__ «b»", "__a__ __«b»__"),
            ("«b» __a__", "__«b»__ __a__"),
            ("**a** __b__ «c»", "**a** __b__ __«c»__"),
        ],
    );
    cases(
        InlineFormat::Emphasis,
        &[
            ("_a_ «b»", "_a_ _«b»_"),
            // `_` does not delimit inside a word, so the default is used.
            ("_a_ x«y»z", "_a_ x*«y»*z"),
        ],
    );
}

#[test]
fn toggling_does_not_apply_across_inline_contents_or_inside_literals() {
    for format in [
        InlineFormat::Strong,
        InlineFormat::Emphasis,
        InlineFormat::Code,
        InlineFormat::Strikethrough,
    ] {
        check_none("«a\n\nb»", toggle(format));
        check_none("a|b|c", toggle(format));
        check_none("a«b»c«d»", toggle(format));
        check_none("« »", toggle(format));
    }
    check_none("`a «b» c`", toggle(InlineFormat::Strong));
    check_none("`a |b c`", toggle(InlineFormat::Emphasis));
    check_none("|", toggle(InlineFormat::Strong));
    check_none("$a «b» c$", toggle(InlineFormat::Strong));
    check_none("<https://x.y/«z»>", toggle(InlineFormat::Strong));
    check_none("```\n«x»\n```\n", toggle(InlineFormat::Strong));
}

#[test]
fn a_whole_literal_node_can_be_wrapped() {
    check("«`a`»", "**«`a`»**", toggle(InlineFormat::Strong));
}

#[test]
fn toggling_twice_restores_text_and_selection() {
    for format in [
        InlineFormat::Strong,
        InlineFormat::Emphasis,
        InlineFormat::Code,
        InlineFormat::Strikethrough,
    ] {
        for notation in [
            "a «b» c",
            "你«好 🙂»",
            "«a\nb»",
            "# «T»",
            "> - «a»",
            "a|b",
            "«x»",
            "«a`b»",
            "«`a»",
            "_x_ «y»",
        ] {
            for crlf in [false, true] {
                let mut editor = open(notation, crlf);
                let before = (editor.session.text().to_string(), editor.render());
                for _ in 0..2 {
                    let transaction = toggle_inline(&editor.session, editor.pane_state(), format)
                        .unwrap_or_else(|| panic!("{format:?} {notation:?}"));
                    commit_and_check_undo(&mut editor, &transaction);
                }
                assert_eq!(
                    editor.session.text().to_string(),
                    before.0,
                    "{format:?} {notation:?}"
                );
                assert_eq!(editor.render(), before.1, "{format:?} {notation:?}");
            }
        }
    }
}

#[test]
fn a_reversed_selection_keeps_its_direction() {
    let mut editor = open("a b c", false);
    let state = editor.session.pane_mut(editor.pane).unwrap();
    state.set_selections(pica_buffer::SelectionSet::single(
        pica_buffer::Selection::new(
            pica_buffer::BufferOffset::new(3),
            pica_buffer::BufferOffset::new(2),
        ),
    ));
    let transaction =
        toggle_inline(&editor.session, editor.pane_state(), InlineFormat::Strong).unwrap();
    commit_and_check_undo(&mut editor, &transaction);
    let selection = editor.pane_state().selections().primary();
    assert!(selection.is_reversed());
    assert_eq!(editor.session.text().to_string(), "a **b** c");
    assert_eq!((selection.start().get(), selection.end().get()), (4, 5));
}

#[test]
fn the_ime_composition_owns_the_key() {
    check_none("a ⟦b⟧|", toggle(InlineFormat::Strong));
    check_none("«a»⟦b⟧", toggle(InlineFormat::Code));
}
