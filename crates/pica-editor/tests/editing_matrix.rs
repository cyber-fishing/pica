//! Layer 2 — Comprehensive keyboard editing flow regression matrix for `pica-editor`:
//! nested list flows, cross-marker & tab indentation, ordered renumbering,
//! fence auto-pair & atomic backspace, smart pairing / CJK wrapping / backtick suppression,
//! 2D table navigation & `<br>` soft breaks, heading/inline/link/task/block shortcuts,
//! and Live caret projection across folded markers (#493).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod commands_support;

use commands_support::{Editor, check, check_none, commit_and_check_undo, open};
use pica_buffer::{BufferMetadata, BufferOffset, Rope, Selection, SelectionSet, Timestamp};
use pica_editor::commands::{
    InlineFormat, SmartInput, TrailingEscape, backspace, enter, indent, indent_code_block,
    insert_code_block, insert_horizontal_rule, insert_link_template, insert_math_block,
    insert_table, insert_text, leave_trailing_block, outdent, set_code_block_language,
    set_heading_level, smart_backspace, smart_insert_text, soft_enter, toggle_blockquote,
    toggle_inline, toggle_ordered_list, toggle_task, toggle_task_at_caret, toggle_task_list,
    toggle_unordered_list,
};
use pica_editor::{
    Direction, DocumentSession, ProjectionPolicy, TableMove, TableNavPolicy, TableNavigation,
    TableView, ViewportProjection, caret_step,
};
use pica_markdown::{DialectFlags, RedNode, SyntaxKind, SyntaxTree};

fn max_depth_of(node: &RedNode, kind: SyntaxKind) -> usize {
    let here = usize::from(node.kind() == kind);
    let child_max = node
        .child_nodes()
        .map(|c| max_depth_of(&c, kind))
        .max()
        .unwrap_or(0);
    here + child_max
}

fn apply_step(
    ed: &mut Editor,
    cmd: impl FnOnce(&DocumentSession, &pica_editor::PaneState) -> Option<pica_buffer::Transaction>,
) {
    let tx = cmd(&ed.session, ed.pane_state()).expect("expected editing command to produce tx");
    commit_and_check_undo(ed, &tx);
    let fresh = SyntaxTree::parse(ed.session.text(), DialectFlags::pica());
    assert_eq!(
        ed.session.syntax().green(),
        fresh.green(),
        "incremental CST must match fresh parse after edit"
    );
}

fn apply_smart_key(doc: &mut DocumentSession, pane: pica_editor::PaneId, text: &str) {
    let state = doc.pane(pane).unwrap();
    match smart_insert_text(doc, state, text) {
        Some(SmartInput::Edit(tx)) => {
            doc.commit(Some(pane), &tx, None, Timestamp::from_millis(1))
                .unwrap();
        }
        Some(SmartInput::MoveCaret(at)) => {
            doc.pane_mut(pane)
                .unwrap()
                .set_selections(SelectionSet::caret(at));
        }
        None => panic!("expected smart_insert_text({text:?}) to produce SmartInput"),
    }
    let fresh = SyntaxTree::parse(doc.text(), DialectFlags::pica());
    assert_eq!(doc.syntax().green(), fresh.green());
}

fn new_doc(src: &str, sel: Selection) -> (DocumentSession, pica_editor::PaneId) {
    let mut doc = DocumentSession::new(
        Rope::from(src),
        BufferMetadata::default(),
        DialectFlags::pica(),
    );
    let pane = doc.attach_pane();
    doc.pane_mut(pane)
        .unwrap()
        .set_selections(SelectionSet::single(sel));
    (doc, pane)
}

#[test]
fn full_list_keyboard_flow_three_levels_empty_tab_backspace_outdent_and_exit() {
    for crlf in [false, true] {
        let mut ed = open("- top|", crlf);
        let norm = |s: String| s.replace("\r\n", "\n");

        // 1. Enter continues unordered list.
        apply_step(&mut ed, enter);
        assert_eq!(norm(ed.render()), "- top\n- |");

        // 2. Empty item `Enter -> Tab` immediately nests to level 2.
        apply_step(&mut ed, indent);
        assert_eq!(norm(ed.render()), "- top\n  - |");
        assert_eq!(
            max_depth_of(&ed.session.syntax().root(), SyntaxKind::ListItem),
            2
        );

        // 3. Type level-2 text, Enter, Tab -> level 3.
        apply_step(&mut ed, |s, p| insert_text(s, p, "child"));
        apply_step(&mut ed, enter);
        apply_step(&mut ed, indent);
        assert_eq!(norm(ed.render()), "- top\n  - child\n    - |");
        assert_eq!(
            max_depth_of(&ed.session.syntax().root(), SyntaxKind::ListItem),
            3
        );

        // 4. Type 1 char (`中`), then Backspace it -> empty sub-item preserves level-3 hierarchy!
        apply_step(&mut ed, |s, p| insert_text(s, p, "中"));
        assert_eq!(norm(ed.render()), "- top\n  - child\n    - 中|");
        apply_step(&mut ed, backspace);
        assert_eq!(norm(ed.render()), "- top\n  - child\n    - |");
        assert_eq!(
            max_depth_of(&ed.session.syntax().root(), SyntaxKind::ListItem),
            3,
            "deleting last char of nested sub-item must preserve level-3 ListItem"
        );

        // 5. Shift+Tab outdents level 3 -> level 2 -> level 1, then clamps cleanly.
        apply_step(&mut ed, outdent);
        assert_eq!(norm(ed.render()), "- top\n  - child\n  - |");
        apply_step(&mut ed, outdent);
        assert_eq!(norm(ed.render()), "- top\n  - child\n- |");
        assert!(outdent(&ed.session, ed.pane_state()).is_none());

        // 6. Enter on empty level-1 item exits list cleanly with a paragraph separator (#541).
        apply_step(&mut ed, enter);
        assert_eq!(norm(ed.render()), "- top\n  - child\n\n|");
        apply_step(&mut ed, |s, p| insert_text(s, p, "正文"));
        apply_step(&mut ed, enter);
        assert_eq!(norm(ed.render()), "- top\n  - child\n\n正文\n|");
    }
}

#[test]
fn cross_marker_nesting_tab_indent_soft_enter_and_ordered_renumbering() {
    // 1. Cross-marker nesting: `-` -> `1.` -> `- [ ]` in one continuous keyboard flow!
    let mut ed = open("- root\n1. ord|", false);
    apply_step(&mut ed, indent);
    assert_eq!(ed.render(), "- root\n  1. ord|");
    assert_eq!(
        max_depth_of(&ed.session.syntax().root(), SyntaxKind::ListItem),
        2
    );

    // Add a task line right below `  1. ord` and indent it into level 3!
    apply_step(&mut ed, enter);
    assert_eq!(ed.render(), "- root\n  1. ord\n  2. |");
    apply_step(&mut ed, toggle_task_list);
    assert_eq!(ed.render(), "- root\n  1. ord\n  - [ ] |");
    apply_step(&mut ed, indent);
    assert_eq!(ed.render(), "- root\n  1. ord\n     - [ ] |");
    assert_eq!(
        max_depth_of(&ed.session.syntax().root(), SyntaxKind::ListItem),
        3,
        "`-` -> `1.` -> `- [ ]` must form a true 3-level nested list"
    );

    // 2. `\t` indentation: tab-indented nested item outdents cleanly by virtual tab-stop columns,
    //    and indenting under a tab-spaced sibling aligns to CommonMark content column.
    check("- a\n\t- b|", "- a\n- b|", outdent);
    check("- a\n  - b\n\t- c|", "- a\n  - b\n  - c|", outdent);
    check("-\ta\n- b|", "-\ta\n    - b|", indent);

    // 3. `Shift+Enter` (`soft_enter`) keeps caret inside item/quote without duplicating marker.
    check("- item|", "- item\n  |", soft_enter);
    check("1. item|", "1. item\n   |", soft_enter);
    check("- [ ] task|", "- [ ] task\n  |", soft_enter);
    check("- a\n  1. b|", "- a\n  1. b\n     |", soft_enter);
    check("> quote|", "> quote\n> |", soft_enter);
    check("> > deep|", "> > deep\n> > |", soft_enter);

    // 4. Ordered list auto-renumbering on Enter, Tab-indent (single & multi-line), and toggle.
    check("1. first|", "1. first\n2. |", enter);
    check("9) nine|", "9) nine\n10) |", enter);
    check("007. bond|", "007. bond\n008. |", enter);
    check("1. a\n2. b|", "1. a\n   1. b|", indent);
    check("1. a\n«2. b\n3. c»", "1. a\n   «1. b\n   2. c»", indent);
    check("10. a\n11. b|", "10. a\n    1. b|", indent);
    check("«甲\n乙\n丙»", "1. «甲\n2. 乙\n3. 丙»", toggle_ordered_list);
}

#[test]
fn live_projection_folds_leading_markers_so_left_arrow_never_traps_in_prefix() {
    let cases = [
        ("- item 1\n  - sub 1\n    - leaf 1\n", "sub 1", "item 1"),
        ("1. one\n   1. nested\n", "nested", "one"),
        ("- [ ] task one\n  - [x] task two\n", "task two", "task one"),
        ("> outer\n> > inner\n", "inner", "outer"),
    ];
    for (src, second_needle, first_needle) in cases {
        let rope = Rope::from(src);
        let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
        let proj = ViewportProjection::new(&rope, &tree, ProjectionPolicy::LiveWysiwyg, &[], None);

        let second_start = BufferOffset::new(src.find(second_needle).unwrap());
        let first_end = BufferOffset::new(src.find(first_needle).unwrap() + first_needle.len());
        let second_line_start = BufferOffset::new(first_end.get() + 1);

        // Entire leading marker prefix (`second_line_start..second_start`) must be
        // covered contiguously by `FoldKind::BlockMarker` folds so UI caret motion
        // (`caret_step_visible`) skips it in one press and never traps inside it.
        let mut covered = second_line_start;
        while covered < second_start {
            let fold = pica_editor::FoldSource::fold_at(&proj, covered)
                .unwrap_or_else(|| panic!("unfolded prefix byte {covered:?} in {src:?}"));
            assert_eq!(fold.kind, pica_editor::FoldKind::BlockMarker);
            assert_eq!(fold.range.start, covered);
            covered = fold.range.end;
        }
        assert_eq!(covered, second_start);

        // Stepping Left with `caret_step` skips each fold atomically (never lands
        // strictly inside a fold) and reaches `first_end`.
        let mut cursor = second_start;
        for _ in 0..8 {
            let prev = caret_step(&rope, &proj, cursor, Direction::Left);
            assert!(prev < cursor, "Left must make progress in {src:?}");
            cursor = prev;
            if cursor <= first_end {
                break;
            }
        }
        assert_eq!(
            cursor, first_end,
            "Left must reach previous line end in {src:?}"
        );

        // Stepping Right from `first_end` reaches `second_start`.
        let mut fwd = first_end;
        for _ in 0..8 {
            let next = caret_step(&rope, &proj, fwd, Direction::Right);
            assert!(next > fwd);
            fwd = next;
            if fwd >= second_start {
                break;
            }
        }
        assert_eq!(fwd, second_start);
    }
}

#[test]
fn fence_auto_pair_and_empty_pair_atomic_backspace() {
    for opener in [
        "```|",
        "```rust|\n",
        "~~~python|\n",
        "$$|",
        "> ```|\n",
        "- ```|\n",
        "> - $$|\n",
        "- a\n  ```|\n",
    ] {
        for crlf in [false, true] {
            let mut ed = open(opener, crlf);
            let before_text = ed.session.text().to_string();
            let before_sel = ed.pane_state().selections().clone();

            // Enter auto-pairs closing fence with caret on empty interior line.
            apply_step(&mut ed, enter);
            assert_ne!(ed.session.text().to_string(), before_text);
            assert!(
                !pica_markdown::debug_tree(&ed.session.syntax().root(), ed.session.text())
                    .contains("MISSING_CLOSE"),
                "paired fence must be closed for {opener:?}"
            );

            // Atomic Backspace on empty middle line removes both newline & closing fence.
            apply_step(&mut ed, smart_backspace);
            assert_eq!(ed.session.text().to_string(), before_text, "{opener:?}");
            assert_eq!(*ed.pane_state().selections(), before_sel, "{opener:?}");
        }
    }

    // Fence that already has a body is NOT auto-paired on Enter.
    check("```|\nbody\n", "```\n|\nbody\n", enter);
    check("$$|\nx^2\n", "$$\n|\nx^2\n", enter);
}

#[test]
fn smart_pairing_cjk_wrapping_atomic_backspace_and_code_backtick_suppression() {
    // 1. ASCII & full CJK pair set (including `『』`, `〈〉`, `‘’`) auto-pair, skip-over,
    //    empty-pair atomic backspace, and selection wrap.
    for (open_d, close_d) in [
        ("(", ")"),
        ("[", "]"),
        ("{", "}"),
        ("\"", "\""),
        ("`", "`"),
        ("（", "）"),
        ("「", "」"),
        ("『", "』"),
        ("《", "》"),
        ("〈", "〉"),
        ("“", "”"),
        ("‘", "’"),
        ("【", "】"),
    ] {
        // Auto-pair + skip-over
        let (mut doc, pane) = new_doc("", Selection::caret(BufferOffset::ZERO));
        apply_smart_key(&mut doc, pane, open_d);
        assert_eq!(doc.text().to_string(), format!("{open_d}{close_d}"));
        assert_eq!(
            doc.pane(pane).unwrap().selections().primary().head,
            BufferOffset::new(open_d.len())
        );
        apply_smart_key(&mut doc, pane, close_d);
        assert_eq!(doc.text().to_string(), format!("{open_d}{close_d}"));
        assert_eq!(
            doc.pane(pane).unwrap().selections().primary().head,
            BufferOffset::new(open_d.len() + close_d.len())
        );

        // Atomic empty-pair backspace
        let (mut doc, pane) = new_doc(
            &format!("{open_d}{close_d}"),
            Selection::caret(BufferOffset::new(open_d.len())),
        );
        let tx = smart_backspace(&doc, doc.pane(pane).unwrap()).expect("atomic pair bs");
        doc.commit(Some(pane), &tx, None, Timestamp::from_millis(1))
            .unwrap();
        assert_eq!(doc.text().to_string(), "", "pair ({open_d}, {close_d})");

        // Selection wrapping
        let phrase = "中英Mix🙂";
        let (mut doc, pane) = new_doc(
            phrase,
            Selection::new(BufferOffset::ZERO, BufferOffset::new(phrase.len())),
        );
        apply_smart_key(&mut doc, pane, open_d);
        assert_eq!(doc.text().to_string(), format!("{open_d}{phrase}{close_d}"));
    }

    // 2. Markdown inline delimiter selection wrapping & double-tap `**word**`.
    let (mut doc, pane) = new_doc(
        "word",
        Selection::new(BufferOffset::ZERO, BufferOffset::new(4)),
    );
    apply_smart_key(&mut doc, pane, "*");
    assert_eq!(doc.text().to_string(), "*word*");
    apply_smart_key(&mut doc, pane, "*");
    assert_eq!(doc.text().to_string(), "**word**");

    for (delim, wrapped) in [
        ("_", "_word_"),
        ("~", "~word~"),
        ("$", "$word$"),
        ("=", "=word="),
    ] {
        let (mut d, p) = new_doc(
            "word",
            Selection::new(BufferOffset::ZERO, BufferOffset::new(4)),
        );
        apply_smart_key(&mut d, p, delim);
        assert_eq!(d.text().to_string(), wrapped);
    }

    // 3. Empty Markdown formatting pairs delete atomically on Backspace.
    for (src, caret, expected) in [
        ("****", 2, ""),
        ("____", 2, ""),
        ("~~~~", 2, ""),
        ("====", 2, ""),
        ("$$$$", 2, ""),
        ("**", 1, ""),
        ("``", 1, ""),
        ("$$", 1, ""),
        ("^^", 1, ""),
        ("~~", 1, ""),
    ] {
        let (mut d, p) = new_doc(src, Selection::caret(BufferOffset::new(caret)));
        let tx = smart_backspace(&d, d.pane(p).unwrap()).unwrap();
        d.commit(Some(p), &tx, None, Timestamp::from_millis(1))
            .unwrap();
        assert_eq!(d.text().to_string(), expected, "empty pair {src:?}");
    }

    // 4. Backtick suppression inside fenced code blocks, 4-space indented code blocks,
    //    and inline code spans; plus triple-backtick fence typing without mis-pairing.
    let fenced = "```js\nconst s = \n```\n";
    let (mut d, p) = new_doc(
        fenced,
        Selection::caret(BufferOffset::new(fenced.find("= ").unwrap() + 2)),
    );
    apply_smart_key(&mut d, p, "`");
    assert_eq!(d.text().to_string(), "```js\nconst s = `\n```\n");

    let indented = "    let s = ";
    let (mut d, p) = new_doc(
        indented,
        Selection::caret(BufferOffset::new(indented.len())),
    );
    apply_smart_key(&mut d, p, "`");
    assert_eq!(d.text().to_string(), "    let s = `");

    let inline_code = "``a b``";
    let (mut d, p) = new_doc(inline_code, Selection::caret(BufferOffset::new(4)));
    apply_smart_key(&mut d, p, "`");
    assert_eq!(d.text().to_string(), "``a `b``");

    let (mut d, p) = new_doc("", Selection::caret(BufferOffset::ZERO));
    apply_smart_key(&mut d, p, "`");
    apply_smart_key(&mut d, p, "`");
    apply_smart_key(&mut d, p, "`");
    assert_eq!(d.text().to_string(), "```");

    // 5. IME composition freezes smart pairing & smart backspace.
    let (mut d, p) = new_doc("()", Selection::caret(BufferOffset::new(1)));
    d.pane_mut(p)
        .unwrap()
        .set_marked_range(Some(BufferOffset::new(1)..BufferOffset::new(1)));
    assert!(smart_backspace(&d, d.pane(p).unwrap()).is_none());
    apply_smart_key(&mut d, p, "(");
    assert_eq!(d.text().to_string(), "(()");
}

#[test]
fn table_2d_navigation_br_soft_enter_and_escaped_pipe_safety() {
    let md = "| H1 | H2 |\n| :--- | ---: |\n| A1 | B1 |\n| A2 |\n";
    let rope = Rope::from(md);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());

    // 1. 2D navigation policy: Next, Previous (exits before table at (0, 0)), Above, Below,
    //    and ragged-row Fill on Below from (1, 1) -> (2, 1).
    let h1 = BufferOffset::new(md.find("H1").unwrap());
    let b1 = BufferOffset::new(md.find("B1").unwrap());
    assert_eq!(
        TableNavPolicy::resolve(&rope, &tree, h1, TableNavigation::Previous),
        Some(TableMove::Caret(BufferOffset::ZERO)),
        "Shift+Tab at (0, 0) exits cleanly to table start boundary"
    );
    let next = TableNavPolicy::resolve(&rope, &tree, h1, TableNavigation::Next).unwrap();
    let table = TableView::at(&tree, BufferOffset::ZERO).unwrap();
    match next {
        TableMove::Caret(at) => assert_eq!(table.cell_at(at), Some((0, 1))),
        other => panic!("expected Caret move to (0, 1), got {other:?}"),
    }
    let below_ragged = TableNavPolicy::resolve(&rope, &tree, b1, TableNavigation::Below).unwrap();
    assert!(
        matches!(below_ragged, TableMove::Fill { .. }),
        "Down into missing ragged cell must plan Fill"
    );

    // 2. `soft_enter` (`Shift+Enter`) inside a table cell inserts `<br>` without breaking row.
    let (mut doc, pane) = new_doc(
        md,
        Selection::caret(BufferOffset::new(md.find("A1").unwrap() + 2)),
    );
    let tx = soft_enter(&doc, doc.pane(pane).unwrap()).expect("soft_enter in table cell");
    doc.commit(Some(pane), &tx, None, Timestamp::from_millis(1))
        .unwrap();
    assert!(doc.text().to_string().contains("| A1<br> | B1 |"));
    let tbl_after = TableView::at(doc.syntax(), BufferOffset::ZERO).unwrap();
    assert_eq!(tbl_after.body_row_count(), 2);

    // 3. Typing `|` after `\\` inside a cell escapes to `\|` so column count never splits.
    let esc_src = "| a\\\\ | b |\n| --- | --- |\n| 1 | 2 |\n";
    let at = esc_src.find("a\\\\").unwrap() + 3;
    let (mut doc, pane) = new_doc(esc_src, Selection::caret(BufferOffset::new(at)));
    let tx = insert_text(&doc, doc.pane(pane).unwrap(), "|").unwrap();
    doc.commit(Some(pane), &tx, None, Timestamp::from_millis(1))
        .unwrap();
    assert_eq!(
        doc.text().to_string(),
        "| a\\\\\\| | b |\n| --- | --- |\n| 1 | 2 |\n"
    );
    assert_eq!(
        TableView::at(doc.syntax(), BufferOffset::ZERO)
            .unwrap()
            .column_count(),
        2
    );
}

#[test]
fn formatting_heading_link_task_block_code_indent_and_trailing_escape_commands() {
    // Headings 1..=6, demote to 0, Setext conversion.
    check("title|", "# title|", |s, p| set_heading_level(s, p, 1));
    check("# title|", "### title|", |s, p| set_heading_level(s, p, 3));
    check("### title|", "title|", |s, p| set_heading_level(s, p, 0));
    check("Setext|\n===\n", "## Setext|\n", |s, p| {
        set_heading_level(s, p, 2)
    });

    // Inline formats: Bold, Italic, Code, Strikethrough, Highlight.
    check("a «b» c", "a **«b»** c", |s, p| {
        toggle_inline(s, p, InlineFormat::Strong)
    });
    check("a «b» c", "a *«b»* c", |s, p| {
        toggle_inline(s, p, InlineFormat::Emphasis)
    });
    check("a «b» c", "a `«b»` c", |s, p| {
        toggle_inline(s, p, InlineFormat::Code)
    });
    check("a «b» c", "a ~~«b»~~ c", |s, p| {
        toggle_inline(s, p, InlineFormat::Strikethrough)
    });
    check("a «b» c", "a ==«b»== c", |s, p| {
        toggle_inline(s, p, InlineFormat::Highlight)
    });
    check("a ==«b»== c", "a «b» c", |s, p| {
        toggle_inline(s, p, InlineFormat::Highlight)
    });

    // Safe link insertion: wraps inline selection, rejects code/math/link/cross-heading-marker.
    check("see «中文»", "see [中文](|)", insert_link_template);
    check("## «标题»", "## [标题](|)", insert_link_template);
    check_none("«## 标题»", insert_link_template);
    check_none("`code|`", insert_link_template);
    check_none("$x| + y$", insert_link_template);
    check_none("[ex|isting](https://example.com)", insert_link_template);
    check_none("```rs\nlet a| = 1;\n```\n", insert_link_template);

    // Task toggle (click-offset & caret-line) + block toggles.
    check("- [| ] todo", "- [|x] todo", |s, p| {
        toggle_task(s, p, p.selections().primary().head)
    });
    check("- [ ] todo|", "- [x] todo|", toggle_task_at_caret);
    check("- [x] done|", "- [ ] done|", toggle_task_at_caret);
    check("line|", "- line|", toggle_unordered_list);
    check("line|", "- [ ] line|", toggle_task_list);
    check("line|", "> line|", toggle_blockquote);

    // Block insertions: table, code block, math block, horizontal rule, language rewrite.
    let (mut doc, pane) = new_doc("intro", Selection::caret(BufferOffset::new(5)));
    let tx = insert_table(&doc, doc.pane(pane).unwrap(), 2, 3).expect("insert_table");
    doc.commit(Some(pane), &tx, None, Timestamp::from_millis(1))
        .unwrap();
    let table_view = TableView::at(
        doc.syntax(),
        doc.pane(pane).unwrap().selections().primary().head,
    )
    .expect("inserted table parses cleanly");
    assert_eq!(table_view.body_row_count(), 2);
    assert_eq!(table_view.column_count(), 3);

    check("|", "```rust\n|\n```", |s, p| {
        insert_code_block(s, p, "rust")
    });
    check("|", "$$\n|\n$$", insert_math_block);
    check("para|", "para\n\n---\n\n|", insert_horizontal_rule);
    check("```\nx|\n```\n", "```rust\nx|\n```\n", |s, p| {
        set_code_block_language(s, p, "rust")
    });

    // Code block Tab/Shift+Tab indent & outdent (including inside blockquote).
    check(
        "```rs\n|let a = 1;\n```\n",
        "```rs\n  |let a = 1;\n```\n",
        |s, p| indent_code_block(s, p, false),
    );
    check(
        "> ```rs\n>   |let a = 1;\n> ```\n",
        "> ```rs\n> |let a = 1;\n> ```\n",
        |s, p| indent_code_block(s, p, true),
    );

    // Trailing block escape in Live mode.
    let fenced = "```rust\nlet x = 1;\n```";
    let (mut doc, pane) = new_doc(fenced, Selection::caret(BufferOffset::new(fenced.len())));
    doc.pane_mut(pane)
        .unwrap()
        .set_projection(ProjectionPolicy::LiveWysiwyg);
    let tx = leave_trailing_block(&doc, doc.pane(pane).unwrap(), TrailingEscape::Down)
        .expect("escape trailing code block");
    doc.commit(Some(pane), &tx, None, Timestamp::from_millis(1))
        .unwrap();
    assert_eq!(doc.text().to_string(), format!("{fenced}\n\n"));
}
