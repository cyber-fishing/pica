//! Reveal sets, `RawSource`, incremental reuse and caret movement.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod display_map_common;

use std::ops::Range;

use display_map_common::{all_folds, display_text, live, offsets, parse};
use pica_buffer::{Bias, BufferOffset, InputEdit, Rope};
use pica_editor::{Direction, DisplayMap, ProjectionPolicy, caret_step};
use pica_markdown::{DialectFlags, SyntaxTree};

/// A reveal range; written as a function so a single range in an array
/// literal does not read like a repeated element.
fn span(start: usize, end: usize) -> Range<usize> {
    start..end
}

fn caret(at: usize) -> Range<usize> {
    at..at
}

fn shown_with(text: &str, reveal: &[Range<usize>]) -> String {
    let (rope, map) = live(text, reveal);
    display_text(&rope, &map)
}

#[test]
fn caret_around_bold_reveals_it_only_when_touching() {
    let text = "x **bold** y\n";
    // x=0 ' '=1 '**'=2..4 'bold'=4..8 '**'=8..10 ' '=10 y=11
    for at in [0, 1] {
        assert_eq!(shown_with(text, &[caret(at)]), "x bold y\n", "caret {at}");
    }
    for at in [2, 3, 4, 6, 8, 9, 10] {
        assert_eq!(shown_with(text, &[caret(at)]), text, "caret {at}");
    }
    for at in [11, 12, 13] {
        assert_eq!(shown_with(text, &[caret(at)]), "x bold y\n", "caret {at}");
    }
}

#[test]
fn caret_exactly_at_both_edges_of_a_bold_line() {
    let text = "**bold**";
    assert_eq!(shown_with(text, &[caret(0)]), text);
    assert_eq!(shown_with(text, &[caret(8)]), text);
    assert_eq!(shown_with(text, &[]), "bold");
}

#[test]
fn nested_emphasis_reveals_only_the_touched_levels() {
    let text = "*a **b** c*\n";
    // `*`0 a1 ' '2 `**`3..5 b5 `**`6..8 ' '8 c9 `*`10
    assert_eq!(shown_with(text, &[caret(5)]), text);
    // Inside "a": the emphasis owner is touched, the strong one is not.
    assert_eq!(shown_with(text, &[caret(1)]), "*a b c*\n");
    // At the strong start edge both are touched.
    assert_eq!(shown_with(text, &[caret(3)]), text);
    // Inside " c": only the emphasis.
    assert_eq!(shown_with(text, &[caret(9)]), "*a b c*\n");
    assert_eq!(shown_with(text, &[caret(12)]), "a b c\n");
}

#[test]
fn selections_spanning_several_nodes() {
    let text = "*a* and **b** and [c](d)\n";
    // *a*=0..3, **b**=8..13, link=18..24
    assert_eq!(shown_with(text, &[span(1, 10)]), "*a* and **b** and c\n");
    assert_eq!(
        shown_with(text, &[span(1, 2), span(20, 21)]),
        "*a* and b and [c](d)\n"
    );
    assert_eq!(shown_with(text, &[span(0, text.len())]), text);
    // Several carets at once.
    assert_eq!(
        shown_with(text, &[caret(1), caret(9)]),
        "*a* and **b** and c\n"
    );
}

#[test]
fn heading_marker_is_revealed_only_for_the_caret_heading() {
    let text = "# one\n\n## two ##\n";
    // heading one = 0..6 (owner 0..5), heading two = 7..17
    assert_eq!(shown_with(text, &[caret(3)]), "# one\n\ntwo\n");
    assert_eq!(shown_with(text, &[caret(5)]), "# one\n\ntwo\n");
    // The start of the next row belongs to the blank line, not the heading.
    assert_eq!(shown_with(text, &[caret(6)]), "one\n\ntwo\n");
    assert_eq!(shown_with(text, &[caret(7)]), "one\n\n## two ##\n");
    assert_eq!(shown_with(text, &[caret(16)]), "one\n\n## two ##\n");
    assert_eq!(shown_with(text, &[]), "one\n\ntwo\n");
}

#[test]
fn container_markers_are_never_revealed() {
    // Quote, list and task markers stay folded whatever the reveal set holds:
    // the canvas draws bars, bullets and checkboxes from structure.
    let quote = "> a\n> b\n";
    for at in 0..=quote.len() {
        assert_eq!(shown_with(quote, &[caret(at)]), "a\nb\n", "caret {at}");
    }
    assert_eq!(shown_with(quote, &[span(0, quote.len())]), "a\nb\n");

    let list = "- a\n- b\n";
    for at in 0..=list.len() {
        assert_eq!(shown_with(list, &[caret(at)]), "a\nb\n", "caret {at}");
    }

    // A caret in the checkbox reveals neither the checkbox nor the marker.
    let task = "- [ ] t\n";
    for at in 0..=task.len() {
        assert_eq!(shown_with(task, &[caret(at)]), "t\n", "caret {at}");
    }
    assert_eq!(shown_with("- [ ] ta\n", &[caret(8)]), "ta\n");

    // Heading markers keep the owner-based reveal next to container markers.
    let mixed = "> a\n\n# h\n";
    assert_eq!(shown_with(mixed, &[caret(7)]), "a\n\n# h\n");
    assert_eq!(shown_with(mixed, &[caret(1)]), "a\n\nh\n");
}

#[test]
fn continuation_prefixes_are_never_revealed() {
    let text = "> a\n> b\n";
    // The second line's prefix is `> ` at 4..6; text "b" is at 6.
    assert_eq!(shown_with(text, &[span(4, 6)]), "a\nb\n");
    let list = "- a\n  b\n";
    assert_eq!(shown_with(list, &[caret(5)]), "a\nb\n");
    assert_eq!(shown_with(list, &[caret(8)]), "a\nb\n");
}

#[test]
fn code_fences_follow_their_block() {
    let text = "```rs\ncode\n```\n\ntext\n";
    assert_eq!(shown_with(text, &[caret(8)]), "```rs\ncode\n```\n\ntext\n");
    assert_eq!(shown_with(text, &[caret(0)]), "```rs\ncode\n```\n\ntext\n");
    assert_eq!(shown_with(text, &[caret(19)]), "code\n\ntext\n");
    assert_eq!(shown_with(text, &[caret(20)]), "code\n\ntext\n");
}

#[test]
fn ime_marked_range_keeps_adjacent_delimiters_visible() {
    // Composition right after the closing delimiter.
    let after = "**a**中";
    assert_eq!(shown_with(after, &[span(5, 8)]), after);
    // Composition right before the opening delimiter.
    let before = "中**a**";
    assert_eq!(shown_with(before, &[span(0, 3)]), before);
    // Composition inside.
    assert_eq!(shown_with("**中**", &[span(2, 5)]), "**中**");
    // A composition elsewhere does not.
    assert_eq!(shown_with("**a** 中", &[span(6, 9)]), "a 中");
    // Heading marker with composition at the start of the heading text.
    assert_eq!(shown_with("# 中", &[span(2, 5)]), "# 中");
}

#[test]
fn reveal_of_whole_document_shows_the_source_except_container_markers() {
    let text = "# h\n\n> *a* [l](u)\n\n```\nc\n```\n- [ ] \\* x\n";
    assert_eq!(
        shown_with(text, &[span(0, text.len())]),
        "# h\n\n*a* [l](u)\n\n```\nc\n```\n\\* x\n"
    );
    // The quote marker, the list marker and the checkbox remain.
    assert_eq!(live(text, &[span(0, text.len())]).1.fold_count(), 3);
}

#[test]
fn raw_source_is_the_identity() {
    let text = "# h\n\n**b** [l](u) `c`\n\n> q\n";
    let (rope, tree) = parse(text);
    let map = DisplayMap::build(&rope, &tree, ProjectionPolicy::RawSource, &[], None);
    assert_eq!(map.policy(), ProjectionPolicy::RawSource);
    assert_eq!(map.fold_count(), 0);
    assert_eq!(
        (map.buffer_len(), map.display_len()),
        (text.len(), text.len())
    );
    for o in 0..=text.len() {
        for bias in [Bias::Left, Bias::Right] {
            let b = BufferOffset::new(o);
            assert_eq!(map.to_display(b, bias).get(), o);
            assert_eq!(map.to_buffer(map.to_display(b, bias), bias), b);
        }
    }
    assert!(map.fold_at(BufferOffset::new(3)).is_none());
}

#[test]
fn mismatched_syntax_falls_back_to_identity() {
    let (_, tree) = parse("**a**\n");
    let rope = Rope::from("**a** and more\n");
    let map = DisplayMap::build(&rope, &tree, ProjectionPolicy::LiveWysiwyg, &[], None);
    assert_eq!(map.fold_count(), 0);
    assert_eq!(map.display_len(), rope.len());
}

fn assert_same_behaviour(a: &DisplayMap, b: &DisplayMap, len: usize) {
    assert_eq!(
        (a.buffer_len(), a.display_len(), a.fold_count()),
        (b.buffer_len(), b.display_len(), b.fold_count())
    );
    assert_eq!(all_folds(a), all_folds(b));
    for o in 0..=len {
        for bias in [Bias::Left, Bias::Right] {
            let at = BufferOffset::new(o);
            assert_eq!(
                a.to_display(at, bias),
                b.to_display(at, bias),
                "display {o}"
            );
            assert_eq!(a.fold_at(at), b.fold_at(at), "fold_at {o}");
        }
    }
    for d in 0..=a.display_len() {
        for bias in [Bias::Left, Bias::Right] {
            let at = pica_editor::DisplayOffset::new(d);
            assert_eq!(a.to_buffer(at, bias), b.to_buffer(at, bias), "buffer {d}");
        }
    }
}

#[test]
fn reuse_after_reparse_matches_a_fresh_build() {
    let blocks: Vec<String> = (0..100)
        .map(|i| format!("## 标题 {i}\n\n段落 **粗体{i}** 与 [链接](u{i}) 😀\n\n"))
        .collect();
    let source: String = blocks.concat();
    let rope = Rope::from(source.as_str());
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let first = DisplayMap::build(
        &rope,
        &tree,
        ProjectionPolicy::LiveWysiwyg,
        &offsets(&[caret(10)]),
        None,
    );

    // Insert `*x*` into block 3's paragraph.
    let at = source.find("粗体3**").unwrap() + "粗体3".len();
    let mut edited = source.clone();
    edited.insert_str(at, "*x*");
    let edited_rope = Rope::from(edited.as_str());
    let edit = InputEdit {
        start: BufferOffset::new(at),
        old_end: BufferOffset::new(at),
        new_end: BufferOffset::new(at + 3),
    };
    let edited_tree = tree.reparse(&edited_rope, edit);

    for reveal in [vec![], vec![caret(at)], vec![caret(0), 0..edited.len()]] {
        let reveal = offsets(&reveal);
        let reused = DisplayMap::build(
            &edited_rope,
            &edited_tree,
            ProjectionPolicy::LiveWysiwyg,
            &reveal,
            Some(&first),
        );
        let fresh = DisplayMap::build(
            &edited_rope,
            &edited_tree,
            ProjectionPolicy::LiveWysiwyg,
            &reveal,
            None,
        );
        assert_same_behaviour(&reused, &fresh, edited.len());
    }
}

#[test]
fn reuse_across_a_definition_edit_matches_a_fresh_build() {
    let before = "[a] and [b]\n\n[a]: /one\n";
    let (rope, tree) = parse(before);
    let first = DisplayMap::build(&rope, &tree, ProjectionPolicy::LiveWysiwyg, &[], None);
    let after = "[a] and [b]\n\n[a]: /one\n[b]: /two\n";
    let after_rope = Rope::from(after);
    let edit = InputEdit {
        start: BufferOffset::new(before.len()),
        old_end: BufferOffset::new(before.len()),
        new_end: BufferOffset::new(after.len()),
    };
    let after_tree = tree.reparse(&after_rope, edit);
    let reused = DisplayMap::build(
        &after_rope,
        &after_tree,
        ProjectionPolicy::LiveWysiwyg,
        &[],
        Some(&first),
    );
    let fresh = DisplayMap::build(
        &after_rope,
        &after_tree,
        ProjectionPolicy::LiveWysiwyg,
        &[],
        None,
    );
    assert_same_behaviour(&reused, &fresh, after.len());
    assert_eq!(fresh.fold_count(), 4);
}

fn steps(text: &str, from: usize, direction: Direction) -> Vec<usize> {
    let (rope, map) = live(text, &[]);
    let mut out = Vec::new();
    let mut at = BufferOffset::new(from);
    loop {
        let next = caret_step(&rope, &map, at, direction);
        if next == at {
            return out;
        }
        out.push(next.get());
        at = next;
    }
}

#[test]
fn caret_steps_skip_hidden_text() {
    let text = "x **b** y\n";
    assert_eq!(
        steps(text, 0, Direction::Right),
        vec![1, 2, 4, 5, 7, 8, 9, 10]
    );
    assert_eq!(
        steps(text, 10, Direction::Left),
        vec![9, 8, 7, 5, 4, 2, 1, 0]
    );
}

#[test]
fn caret_steps_over_cjk_emoji_and_crlf() {
    let text = "你**好**\r\n😀\r\n";
    // 你 0..3, ** 3..5, 好 5..8, ** 8..10, \r\n 10..12, 😀 12..16, \r\n 16..18
    assert_eq!(
        steps(text, 0, Direction::Right),
        vec![3, 5, 8, 10, 12, 16, 18]
    );
    assert_eq!(
        steps(text, 18, Direction::Left),
        vec![16, 12, 10, 8, 5, 3, 0]
    );
}

#[test]
fn caret_step_stops_at_the_document_boundary() {
    let (rope, map) = live("**a**", &[]);
    assert_eq!(
        caret_step(&rope, &map, BufferOffset::new(5), Direction::Right),
        BufferOffset::new(5)
    );
    assert_eq!(
        caret_step(&rope, &map, BufferOffset::ZERO, Direction::Left),
        BufferOffset::ZERO
    );
    let (rope, map) = live("", &[]);
    assert_eq!(
        caret_step(&rope, &map, BufferOffset::ZERO, Direction::Right),
        BufferOffset::ZERO
    );
}

#[test]
fn caret_step_from_inside_a_fold_still_makes_progress() {
    let (rope, map) = live("a**b**c", &[]);
    // Offset 2 is strictly inside the fold 1..3.
    assert_eq!(
        caret_step(&rope, &map, BufferOffset::new(2), Direction::Right),
        BufferOffset::new(3)
    );
    assert_eq!(
        caret_step(&rope, &map, BufferOffset::new(2), Direction::Left),
        BufferOffset::new(1)
    );
}
