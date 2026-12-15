//! Comprehensive Markdown editing command & Live projection regression suite
//! covering nested lists, Tab/Shift+Tab, Enter/Shift+Enter, code-block indentation,
//! leading-space folding, ordered delimiters, and nested quote/callout containers
//! (#487, #488, #489, #493).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod commands_support;

use commands_support::{check, check_none, commit_and_check_undo, open};
use pica_buffer::{Rope, TextSource};
use pica_editor::commands::{
    backspace, enter, indent, indent_code_block, insert_text, outdent, soft_enter,
};
use pica_editor::{Container, ListMarker, ProjectionPolicy, ViewportProjection, present_block};
use pica_markdown::{DialectFlags, SyntaxTree};

#[test]
fn interactive_nested_unordered_list_full_keyboard_flow() {
    // Simulates a real author writing a 3-level nested bullet list from scratch:
    // `- item 1` -> Enter -> Tab -> `sub 1` -> Enter -> Tab -> `leaf 1`
    // -> Backspace all of `leaf 1` (stays level 3!) -> Enter (outdents to level 2)
    // -> Shift+Tab (outdents to level 1) -> Enter (exits list).
    let mut ed = open("- item 1|", false);

    // Enter creates empty sibling `- |`.
    let tx = enter(&ed.session, ed.pane_state()).unwrap();
    commit_and_check_undo(&mut ed, &tx);
    assert_eq!(ed.render(), "- item 1\n- |");

    // Tab nests empty sibling immediately into level 2 (`  - |`).
    let tx = indent(&ed.session, ed.pane_state()).unwrap();
    commit_and_check_undo(&mut ed, &tx);
    assert_eq!(ed.render(), "- item 1\n  - |");

    // Type `sub 1`.
    let tx = insert_text(&ed.session, ed.pane_state(), "sub 1").unwrap();
    commit_and_check_undo(&mut ed, &tx);
    assert_eq!(ed.render(), "- item 1\n  - sub 1|");

    // Enter creates level-2 sibling `  - |`.
    let tx = enter(&ed.session, ed.pane_state()).unwrap();
    commit_and_check_undo(&mut ed, &tx);
    assert_eq!(ed.render(), "- item 1\n  - sub 1\n  - |");

    // Tab nests empty level-2 sibling into level 3 (`    - |`).
    let tx = indent(&ed.session, ed.pane_state()).unwrap();
    commit_and_check_undo(&mut ed, &tx);
    assert_eq!(ed.render(), "- item 1\n  - sub 1\n    - |");

    // Type `a`, then Backspace it: item MUST stay a level-3 ListItem (`    - |`),
    // never collapsing into `sub 1`'s paragraph!
    let tx = insert_text(&ed.session, ed.pane_state(), "a").unwrap();
    commit_and_check_undo(&mut ed, &tx);
    assert_eq!(ed.render(), "- item 1\n  - sub 1\n    - a|");

    let tx = backspace(&ed.session, ed.pane_state()).unwrap();
    commit_and_check_undo(&mut ed, &tx);
    assert_eq!(ed.render(), "- item 1\n  - sub 1\n    - |");

    // Enter on empty level-3 item outdents cleanly to level 2 (`  - |`).
    let tx = enter(&ed.session, ed.pane_state()).unwrap();
    commit_and_check_undo(&mut ed, &tx);
    assert_eq!(ed.render(), "- item 1\n  - sub 1\n  - |");

    // Shift+Tab outdents cleanly to level 1 (`- |`).
    let tx = outdent(&ed.session, ed.pane_state()).unwrap();
    commit_and_check_undo(&mut ed, &tx);
    assert_eq!(ed.render(), "- item 1\n  - sub 1\n- |");

    // Enter on empty top-level item exits list cleanly with a paragraph separator (#541).
    let tx = enter(&ed.session, ed.pane_state()).unwrap();
    commit_and_check_undo(&mut ed, &tx);
    assert_eq!(ed.render(), "- item 1\n  - sub 1\n\n|");
}

#[test]
fn interactive_nested_ordered_and_task_list_flows() {
    // Ordered list: `1. first` -> Enter -> Tab -> `1. first\n   1. |`.
    let mut ed = open("1. first|", false);
    let tx = enter(&ed.session, ed.pane_state()).unwrap();
    commit_and_check_undo(&mut ed, &tx);
    assert_eq!(ed.render(), "1. first\n2. |");
    let tx = indent(&ed.session, ed.pane_state()).unwrap();
    commit_and_check_undo(&mut ed, &tx);
    assert_eq!(ed.render(), "1. first\n   1. |");

    // Task list: `- [ ] parent` -> Enter -> Tab -> `- [ ] parent\n  - [ ] |`.
    let mut task = open("- [ ] parent|", false);
    let tx = enter(&task.session, task.pane_state()).unwrap();
    commit_and_check_undo(&mut task, &tx);
    assert_eq!(task.render(), "- [ ] parent\n- [ ] |");
    let tx = indent(&task.session, task.pane_state()).unwrap();
    commit_and_check_undo(&mut task, &tx);
    assert_eq!(task.render(), "- [ ] parent\n  - [ ] |");
}

#[test]
fn soft_enter_trailing_space_and_multi_paragraph_list_exit() {
    // Shift+Enter (`soft_enter`) stays inside the same list item or quote.
    check("- item|", "- item\n  |", soft_enter);
    check("1. item|", "1. item\n   |", soft_enter);
    check("- a\n  - sub|", "- a\n  - sub\n    |", soft_enter);
    check("> quote|", "> quote\n> |", soft_enter);

    // Trailing space after empty list marker still exits on Enter.
    check("- a\n- | ", "- a\n\n|", enter);
    check("- a\n  - | ", "- a\n- | ", enter);

    // Empty continuation line in a multi-paragraph list item exits cleanly.
    check("- a\n\n  b\n  |", "- a\n\n  b\n\n|", enter);
}

#[test]
fn code_block_tab_and_shift_tab_indent_and_outdent_lines() {
    // Single caret inside fenced code block inserts 2 spaces.
    check(
        "```rust\n|let x = 1;\n```\n",
        "```rust\n  |let x = 1;\n```\n",
        |s, p| indent_code_block(s, p, false),
    );
    // Shift+Tab outdents up to 2 spaces.
    check(
        "```rust\n  |let x = 1;\n```\n",
        "```rust\n|let x = 1;\n```\n",
        |s, p| indent_code_block(s, p, true),
    );
    // Multi-line selection indents and outdents every covered code line.
    check(
        "```rust\n«let a = 1;\nlet b = 2;»\n```\n",
        "```rust\n  «let a = 1;\n  let b = 2;»\n```\n",
        |s, p| indent_code_block(s, p, false),
    );
    check(
        "```rust\n  «let a = 1;\n  let b = 2;»\n```\n",
        "```rust\n«let a = 1;\nlet b = 2;»\n```\n",
        |s, p| indent_code_block(s, p, true),
    );
    // Code block inside a blockquote preserves outer `> ` prefix.
    check(
        "> ```rust\n>   |let x = 1;\n> ```\n",
        "> ```rust\n> |let x = 1;\n> ```\n",
        |s, p| indent_code_block(s, p, true),
    );
    // Fence lines themselves and non-code paragraphs return None.
    check_none("```rust|\nlet x = 1;\n```\n", |s, p| {
        indent_code_block(s, p, false)
    });
    check_none("plain paragraph|", |s, p| indent_code_block(s, p, false));
}

#[test]
fn live_projection_folds_leading_spaces_preserves_delimiters_and_nested_containers() {
    let shown = |src: &str| -> String {
        let rope = Rope::from(src);
        let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
        let map = ViewportProjection::new(&rope, &tree, ProjectionPolicy::LiveWysiwyg, &[], None);
        let mut out = String::new();
        for idx in 0..tree.top_level_count() {
            let block = present_block(&rope, &tree, &map, idx).unwrap();
            for leaf in &block.leaves {
                for run in &leaf.runs {
                    out.push_str(rope.slice(run.range.clone()).as_ref());
                }
            }
        }
        out
    };

    // Extra 1-3 spaces before list/quote/heading markers never leak into Live text.
    assert_eq!(shown("  - top\n"), "top");
    assert_eq!(shown("- a\n    - four spaces\n"), "afour spaces");
    assert_eq!(shown("  > quoted\n"), "quoted");
    assert_eq!(shown("  # Heading\n"), "Heading");

    // Ordered delimiter `)` is preserved separately from `.`.
    let src = "1) first\n2) second\n";
    let rope = Rope::from(src);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let map = ViewportProjection::new(&rope, &tree, ProjectionPolicy::LiveWysiwyg, &[], None);
    let block = present_block(&rope, &tree, &map, 0).unwrap();
    assert!(matches!(
        block.leaves[0].containers.first(),
        Some(Container::ListItem {
            marker: ListMarker::Ordered {
                number: 1,
                delimiter: ')'
            },
            first: true
        })
    ));

    // Collapsible callout fold modifiers (`-` = Some(true), `+` = Some(false), none = None)
    // and nested quote/callout container stacks stay intact.
    for (src, expected_fold) in [
        ("> [!NOTE]\n> body\n", None),
        ("> [!NOTE]-\n> body\n", Some(true)),
        ("> [!NOTE]+\n> body\n", Some(false)),
    ] {
        let rope = Rope::from(src);
        let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
        let map = ViewportProjection::new(&rope, &tree, ProjectionPolicy::LiveWysiwyg, &[], None);
        let block = present_block(&rope, &tree, &map, 0).unwrap();
        assert!(
            matches!(
                block.leaves[0].containers.first(),
                Some(Container::Callout { fold, .. }) if *fold == expected_fold
            ),
            "unexpected callout fold for {src:?}: {:?}",
            block.leaves[0].containers
        );
    }

    let nested = "> [!NOTE]\n> > inner quote\n";
    let rope = Rope::from(nested);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let map = ViewportProjection::new(&rope, &tree, ProjectionPolicy::LiveWysiwyg, &[], None);
    let block = present_block(&rope, &tree, &map, 0).unwrap();
    assert_eq!(block.leaves[1].containers.len(), 2);
    assert!(matches!(
        block.leaves[1].containers[0],
        Container::Callout { .. }
    ));
    assert!(matches!(block.leaves[1].containers[1], Container::Quote));
}
