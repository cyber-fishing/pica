//! `indent` and `outdent` on list items.

mod commands_support;

use commands_support::{check, check_none, commit_and_check_undo, open};
use pica_editor::commands::{indent, outdent};

fn ind(cases: &[(&str, &str)]) {
    for (input, expected) in cases {
        check(input, expected, indent);
    }
}

fn outd(cases: &[(&str, &str)]) {
    for (input, expected) in cases {
        check(input, expected, outdent);
    }
}

#[test]
fn indent_nests_an_item_under_its_previous_sibling() {
    ind(&[
        ("- a\n- b|", "- a\n  - b|"),
        ("- a\n- |b", "- a\n  - |b"),
        ("- a\n|- b", "- a\n  |- b"),
        ("* a\n* b|\n", "* a\n  * b|\n"),
        ("1. a\n2. b|", "1. a\n   1. b|"),
        ("1) a\n2) b|", "1) a\n   1) b|"),
        ("10. a\n11. b|", "10. a\n    1. b|"),
        ("-   a\n- b|", "-   a\n    - b|"),
        ("- a\n  - b\n  - c|", "- a\n  - b\n    - c|"),
        ("- [ ] a\n- [x] b|", "- [ ] a\n  - [x] b|"),
        ("- 你好\n- 🙂|", "- 你好\n  - 🙂|"),
        ("> - a\n> - b|", "> - a\n>   - b|"),
        ("> > - a\n> > - b|\n", "> > - a\n> >   - b|\n"),
        ("  - a\n  - b|", "  - a\n    - b|"),
    ]);
}

#[test]
fn indent_moves_every_line_of_the_item() {
    ind(&[
        ("- a\n- b\n  c|", "- a\n  - b\n    c|"),
        (
            "- a\n- b|\n  - c\n    d\n",
            "- a\n  - b|\n    - c\n      d\n",
        ),
        ("- a\n- b\nlazy|", "- a\n  - b\n  lazy|"),
        ("- a\n\n- b|\n\n  more\n", "- a\n\n  - b|\n\n    more\n"),
        (
            "- a\n- b\n  ```\n  x\n  ```|\n",
            "- a\n  - b\n    ```\n    x\n    ```|\n",
        ),
        ("> - a\n> - b\n>   c|", "> - a\n>   - b\n>     c|"),
    ]);
}

#[test]
fn indent_applies_to_every_touched_item() {
    ind(&[
        ("- a\n«- b\n- c»", "- a\n  «- b\n  - c»"),
        ("- a\n- «b\n  - c»", "- a\n  - «b\n    - c»"),
        ("- a\n- b|\n- c|", "- a\n  - b|\n  - c|"),
        ("«- a\n- b»", "«- a\n  - b»"),
    ]);
}

#[test]
fn indent_needs_a_previous_sibling_in_a_list() {
    check_none("- a|\n- b", indent);
    check_none("- a\n  - b|", indent);
    check_none("para|", indent);
    check_none("# H|", indent);
    check_none("> q|", indent);
    check_none("- a\n\npara\n\n+ b|", indent);
}

#[test]
fn indent_supports_empty_items_cross_markers_tabs_and_bare_markers() {
    ind(&[
        // Empty items created by Enter -> Tab nest cleanly (#487).
        ("- a\n- |", "- a\n  - |"),
        ("- a\n  - b\n  - |", "- a\n  - b\n    - |"),
        ("* a\n* |", "* a\n  * |"),
        ("+ a\n+ |", "+ a\n  + |"),
        ("1. a\n2. |", "1. a\n   1. |"),
        ("1) a\n2) |", "1) a\n   1) |"),
        // Cross-marker nesting under adjacent preceding list.
        ("- a\n+ b|", "- a\n  + b|"),
        ("- a\n* b|", "- a\n  * b|"),
        ("- a\n1. b|", "- a\n  1. b|"),
        ("1. a\n- b|", "1. a\n   - b|"),
        // Bare empty previous marker (`-` without space) still uses CommonMark padding 2.
        ("-\n- b|", "-\n  - b|"),
    ]);
    // Tab-indented nested item outdents cleanly by virtual tab-stop columns.
    outd(&[("- a\n\t- b|", "- a\n- b|"), ("- a\n  - |", "- a\n- |")]);
}

#[test]
fn outdent_makes_an_item_a_sibling_of_its_parent() {
    outd(&[
        ("- a\n  - b|", "- a\n- b|"),
        ("- a\n  - b\n    c|", "- a\n- b\n  c|"),
        ("1. a\n   1. b|", "1. a\n1. b|"),
        ("10. a\n    1. b|", "10. a\n1. b|"),
        ("- a\n  - b\n    - c|", "- a\n  - b\n  - c|"),
        ("> - a\n>   - b|", "> - a\n> - b|"),
        ("- a\n  - b|\n    - c\n", "- a\n- b|\n  - c\n"),
        ("- a\n    - b|", "- a\n- b|"),
        ("- a\n  - 你好\n    🙂|", "- a\n- 你好\n  🙂|"),
        ("- a\n  - b|\n  - c|", "- a\n- b|\n- c|"),
        ("- a\n  - «b\n  - c»", "- a\n- «b\n- c»"),
    ]);
}

#[test]
fn outdent_leaves_top_level_items_and_non_lists() {
    check_none("- a|", outdent);
    check_none("- a\n- b|", outdent);
    check_none("> - a|", outdent);
    check_none("para|", outdent);
}

#[test]
fn indent_then_outdent_restores_text_and_selection() {
    for notation in [
        "- a\n- b|",
        "- a\n- b\n  c|",
        // A nested ordered list can only interrupt a paragraph when it starts at 1.
        "1. a\n1. «b\n   c»\n1. d",
        "> - a\n> - b\n>   c|",
        "- a\n\n- b|\n\n  more\n",
        "- a\n- b\n  ```\n  x\n  ```|\n",
        "- 你好 🙂\n- 🙂|\n",
        "- [ ] a\n- [x] b|",
        "- a\n- b\nlazy|",
    ] {
        for crlf in [false, true] {
            let mut editor = open(notation, crlf);
            let before = (editor.session.text().to_string(), editor.render());
            let transaction = indent(&editor.session, editor.pane_state())
                .unwrap_or_else(|| panic!("indent {notation:?}"));
            commit_and_check_undo(&mut editor, &transaction);
            assert_ne!(editor.session.text().to_string(), before.0);
            let transaction = outdent(&editor.session, editor.pane_state())
                .unwrap_or_else(|| panic!("outdent {notation:?}"));
            commit_and_check_undo(&mut editor, &transaction);
            assert_eq!(editor.session.text().to_string(), before.0, "{notation:?}");
            assert_eq!(editor.render(), before.1, "{notation:?}");
        }
    }
}

#[test]
fn the_ime_composition_owns_the_key() {
    check_none("- a\n- ⟦b⟧|", indent);
    check_none("- a\n  - ⟦b⟧|", outdent);
}
