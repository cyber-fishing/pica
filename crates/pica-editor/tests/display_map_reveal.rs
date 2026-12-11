//! Reveal sets, `RawSource`, incremental reuse and caret movement.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod display_map_common;

use std::ops::Range;

use display_map_common::{all_folds, assert_same_behaviour, display_text, live, offsets, parse};
use pica_buffer::{BufferOffset, InputEdit, Rope};
use pica_editor::{Direction, FoldSource, ProjectionPolicy, ViewportProjection, caret_step};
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
fn caret_around_bold_reveals_it_only_when_strictly_inside() {
    let text = "x **bold** y\n";
    // x=0 ' '=1 '**'=2..4 'bold'=4..8 '**'=8..10 ' '=10 y=11
    // Resting right outside `|**bold**` (2) or `**bold**| ` (10) stays folded
    // to prevent horizontal reveal jitter while typing plain text.
    for at in [0, 1, 2, 10, 11, 12, 13] {
        assert_eq!(shown_with(text, &[caret(at)]), "x bold y\n", "caret {at}");
    }
    for at in [3, 4, 6, 8, 9] {
        assert_eq!(shown_with(text, &[caret(at)]), text, "caret {at}");
    }
}

#[test]
fn caret_at_outer_edges_of_bold_line_stays_folded_while_interior_reveals() {
    let text = "**bold**";
    assert_eq!(shown_with(text, &[caret(0)]), "bold");
    assert_eq!(shown_with(text, &[caret(8)]), "bold");
    for at in 1..8 {
        assert_eq!(shown_with(text, &[caret(at)]), text, "caret {at}");
    }
    assert_eq!(shown_with(text, &[]), "bold");
}

#[test]
fn nested_emphasis_reveals_only_the_entered_levels() {
    let text = "*a **b** c*\n";
    // `*`0 a1 ' '2 `**`3..5 b5 `**`6..8 ' '8 c9 `*`10
    assert_eq!(shown_with(text, &[caret(5)]), text);
    // Inside "a": the emphasis owner is entered, the strong one is not.
    assert_eq!(shown_with(text, &[caret(1)]), "*a b c*\n");
    // At the outer edge of `**b**` (3 or 8): only outer emphasis reveals, not `**`.
    assert_eq!(shown_with(text, &[caret(3)]), "*a b c*\n");
    assert_eq!(shown_with(text, &[caret(8)]), "*a b c*\n");
    // Inside `**b**`'s delimiter or content (4, 5, 6, 7): both reveal.
    assert_eq!(shown_with(text, &[caret(4)]), text);
    assert_eq!(shown_with(text, &[caret(6)]), text);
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
fn thematic_break_is_revealed_only_while_the_caret_touches_it() {
    let text = "前🙂\n\n---\r\n\r\n后\n";
    let start = text.find("---").unwrap();
    let end = start + 3;
    let folded = text.replace("---", "");
    assert_eq!(shown_with(text, &[]), folded);
    for at in [start - 1, end + 2, text.len()] {
        assert_eq!(shown_with(text, &[caret(at)]), folded, "caret {at}");
    }
    for at in start..=end {
        assert_eq!(shown_with(text, &[caret(at)]), text, "caret {at}");
    }
    assert_eq!(shown_with(text, &[span(start, end)]), text);
    assert_eq!(shown_with(text, &[span(0, text.len())]), text);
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
fn ime_marked_range_reveals_only_overlapping_delimiters() {
    // Composition immediately outside `**a**` stays folded (no jitter when
    // typing CJK prose right after or before bold text).
    let after = "**a**中";
    assert_eq!(shown_with(after, &[span(5, 8)]), "a中");
    let before = "中**a**";
    assert_eq!(shown_with(before, &[span(0, 3)]), "中a");
    // Composition inside reveals delimiters.
    assert_eq!(shown_with("**中**", &[span(2, 5)]), "**中**");
    // A composition elsewhere does not.
    assert_eq!(shown_with("**a** 中", &[span(6, 9)]), "a 中");
    // Heading marker with composition at the start of the heading text.
    assert_eq!(shown_with("# 中", &[span(2, 5)]), "# 中");
}

#[test]
fn setext_definitions_comments_indented_code_and_footnotes_reveal_on_entry_and_stay_folded_in_reading()
 {
    // Setext heading expands when caret enters and folds in Reading mode.
    let setext = "Title\n===\n\nbody\n";
    assert_eq!(shown_with(setext, &[]), "Title\n\nbody\n");
    assert_eq!(shown_with(setext, &[caret(2)]), setext);
    assert_eq!(shown_with(setext, &[caret(12)]), "Title\n\nbody\n");

    // Link reference definition reveals when caret enters.
    let def = "[a]: https://example.com\n\nbody\n";
    assert_eq!(shown_with(def, &[]), "\n\nbody\n");
    assert_eq!(shown_with(def, &[caret(0)]), def);
    assert_eq!(shown_with(def, &[caret(27)]), "\n\nbody\n");

    // HTML comment block & inline comment reveal on cursor entry.
    let comment = "<!-- secret -->\n\nHi <!-- note --> ok\n";
    assert_eq!(shown_with(comment, &[]), "\n\nHi  ok\n");
    assert_eq!(
        shown_with(comment, &[caret(0)]),
        "<!-- secret -->\n\nHi  ok\n"
    );
    let inline_mid = comment.find("note").unwrap();
    assert_eq!(
        shown_with(comment, &[caret(inline_mid)]),
        "\n\nHi <!-- note --> ok\n"
    );

    // 4-space indented code reveals indentation on cursor entry.
    let indented = "    let x = 1;\n\nbody\n";
    assert_eq!(shown_with(indented, &[]), "let x = 1;\n\nbody\n");
    assert_eq!(shown_with(indented, &[caret(6)]), indented);

    // Footnote definition marker reveals when caret is on the first paragraph,
    // stays folded on continuation paragraphs and outside.
    let footnote = "[^1]: first\n\n    second\n";
    assert_eq!(shown_with(footnote, &[]), "first\n\nsecond\n");
    assert_eq!(shown_with(footnote, &[caret(7)]), "[^1]: first\n\nsecond\n");
    let second_at = footnote.find("second").unwrap();
    assert_eq!(
        shown_with(footnote, &[caret(second_at)]),
        "first\n\nsecond\n"
    );

    // Reading mode never reveals even when reveal ranges are passed.
    let combined = "Title\n===\n\n<!-- c -->\n\n[a]: /u\n\n    code\n\n[^1]: fn\n";
    let (rope, tree) = parse(combined);
    let reading = ViewportProjection::new(
        &rope,
        &tree,
        ProjectionPolicy::Reading,
        &offsets(&[span(0, combined.len())]),
        None,
    );
    assert_eq!(
        display_text(&rope, &reading),
        "Title\n\n\n\n\n\ncode\n\nfn\n"
    );
}

#[test]
fn moving_caret_across_blank_lines_changes_no_folds_or_presentation() {
    let text = "first\n\nsecond\n";
    let (rope, tree) = parse(text);
    // Blank line sits at offset 6 (`first\n` = 0..6, `\n` = 6..7, `second\n` = 7..14).
    let outside = ViewportProjection::new(
        &rope,
        &tree,
        ProjectionPolicy::LiveWysiwyg,
        &offsets(&[caret(2)]),
        None,
    );
    let on_blank = ViewportProjection::new(
        &rope,
        &tree,
        ProjectionPolicy::LiveWysiwyg,
        &offsets(&[caret(6)]),
        None,
    );
    assert_same_behaviour(&outside, &on_blank, rope.len());
    for block in 0..tree.top_level_count() {
        assert_eq!(
            pica_editor::present_block(&rope, &tree, &outside, block),
            pica_editor::present_block(&rope, &tree, &on_blank, block),
            "block {block} must not bounce when caret crosses blank line"
        );
    }
}

#[test]
fn reveal_of_whole_document_shows_the_source_except_container_markers() {
    let text = "# h\n\n> *a* [l](u)\n\n```\nc\n```\n- [ ] \\* x\n";
    assert_eq!(
        shown_with(text, &[span(0, text.len())]),
        "# h\n\n*a* [l](u)\n\n```\nc\n```\n\\* x\n"
    );
    // The quote marker, the list marker and the checkbox remain.
    let (rope, map) = live(text, &[span(0, text.len())]);
    assert_eq!(all_folds(rope.len(), &map).len(), 3);
}

#[test]
fn raw_source_is_the_identity() {
    let text = "# h\n\n**b** [l](u) `c`\n\n> q\n";
    let (rope, tree) = parse(text);
    let map = ViewportProjection::new(&rope, &tree, ProjectionPolicy::RawSource, &[], None);
    assert_eq!(map.policy(), ProjectionPolicy::RawSource);
    assert!(all_folds(rope.len(), &map).is_empty());
    for o in 0..=text.len() {
        assert!(map.fold_at(BufferOffset::new(o)).is_none());
    }
}

#[test]
fn mismatched_syntax_falls_back_to_identity() {
    let (_, tree) = parse("**a**\n");
    let rope = Rope::from("**a** and more\n");
    let map = ViewportProjection::new(&rope, &tree, ProjectionPolicy::LiveWysiwyg, &[], None);
    assert!(all_folds(rope.len(), &map).is_empty());
}

#[test]
fn reuse_after_reparse_matches_a_fresh_build() {
    let blocks: Vec<String> = (0..100)
        .map(|i| format!("## 标题 {i}\n\n段落 **粗体{i}** 与 [链接](u{i}) 😀\n\n"))
        .collect();
    let source: String = blocks.concat();
    let rope = Rope::from(source.as_str());
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let first = ViewportProjection::new(
        &rope,
        &tree,
        ProjectionPolicy::LiveWysiwyg,
        &offsets(&[caret(10)]),
        None,
    );
    drop(all_folds(rope.len(), &first));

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
        let reused = ViewportProjection::new(
            &edited_rope,
            &edited_tree,
            ProjectionPolicy::LiveWysiwyg,
            &reveal,
            Some(&first),
        );
        let fresh = ViewportProjection::new(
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
    let first = ViewportProjection::new(&rope, &tree, ProjectionPolicy::LiveWysiwyg, &[], None);
    drop(all_folds(rope.len(), &first));
    let after = "[a] and [b]\n\n[a]: /one\n[b]: /two\n";
    let after_rope = Rope::from(after);
    let edit = InputEdit {
        start: BufferOffset::new(before.len()),
        old_end: BufferOffset::new(before.len()),
        new_end: BufferOffset::new(after.len()),
    };
    let after_tree = tree.reparse(&after_rope, edit);
    let reused = ViewportProjection::new(
        &after_rope,
        &after_tree,
        ProjectionPolicy::LiveWysiwyg,
        &[],
        Some(&first),
    );
    let fresh = ViewportProjection::new(
        &after_rope,
        &after_tree,
        ProjectionPolicy::LiveWysiwyg,
        &[],
        None,
    );
    assert_same_behaviour(&reused, &fresh, after.len());
    // 2 folds each for `[a]` and `[b]` inline refs + 1 fold each for `[a]: /one` and `[b]: /two`.
    assert_eq!(all_folds(after_rope.len(), &fresh).len(), 6);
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
