//! Model-based tests for [`Rope`], run with tiny chunks so that every input
//! spans many chunks and tree levels.

use std::ops::Range;

use proptest::prelude::*;
use unicode_segmentation::UnicodeSegmentation;

use super::summary::{MAX_CHUNK, MIN_CHUNK};
use super::*;
use crate::coords::{OffsetUtf16, Point};
use crate::sum_tree::check_invariants;

/// Text atoms covering ASCII, CJK, emoji (with ZWJ sequences and flags),
/// combining marks, Hangul and all three line-ending shapes.
const ATOMS: &[&str] = &[
    "a",
    "b",
    "z",
    " ",
    ".",
    "'",
    "你",
    "好",
    "한",
    "글",
    "🙂",
    "👨\u{200d}👩\u{200d}👧",
    "🇨🇳",
    "🇯🇵",
    "e\u{301}",
    "\u{301}",
    "\u{200d}",
    "\n",
    "\r\n",
    "\r",
    "x1",
    "word ",
];

fn text_strategy(max_atoms: usize) -> impl Strategy<Value = String> {
    prop::collection::vec(prop::sample::select(ATOMS), 0..max_atoms)
        .prop_map(|atoms| atoms.concat())
}

fn offset(value: usize) -> BufferOffset {
    BufferOffset::new(value)
}

fn floor_boundary(text: &str, mut index: usize) -> usize {
    index = index.min(text.len());
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn model_point(text: &str, at: usize) -> Point {
    let before = &text.as_bytes()[..at];
    let row = before.iter().filter(|&&byte| byte == b'\n').count();
    let line_start = before
        .iter()
        .rposition(|&byte| byte == b'\n')
        .map_or(0, |index| index + 1);
    Point::new(row as u32, (at - line_start) as u32)
}

fn model_line_ranges(text: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut start = 0;
    for (index, byte) in text.bytes().enumerate() {
        if byte == b'\n' {
            let end = if index > start && text.as_bytes()[index - 1] == b'\r' {
                index - 1
            } else {
                index
            };
            ranges.push(start..end);
            start = index + 1;
        }
    }
    ranges.push(start..text.len());
    ranges
}

fn model_utf16(text: &str, at: usize) -> usize {
    text[..at].encode_utf16().count()
}

fn check_structure(rope: &Rope) {
    check_invariants(&rope.tree).unwrap();
    let chunks: Vec<&str> = rope.tree.iter().map(Chunk::as_str).collect();
    for chunk in &chunks {
        assert!(!chunk.is_empty(), "empty chunk");
        assert!(chunk.len() <= MAX_CHUNK, "oversized chunk {}", chunk.len());
        assert!(
            chunks.len() == 1 || chunk.len() >= MIN_CHUNK,
            "undersized chunk {} of {}",
            chunk.len(),
            chunks.len()
        );
    }
}

/// Compares every query of `rope` with a direct computation on `model`.
fn check(rope: &Rope, model: &str) {
    check_structure(rope);
    assert_eq!(rope.to_string(), model);
    assert!(*rope == *model);
    assert_eq!(rope.len(), model.len());
    assert_eq!(*rope.summary(), TextSummary::from_text(model));
    assert_eq!(rope.max_point(), model_point(model, model.len()));

    let lines = model_line_ranges(model);
    assert_eq!(rope.line_count(), lines.len());
    for (row, range) in lines.iter().enumerate() {
        let expected = offset(range.start)..offset(range.end);
        assert_eq!(rope.line_range(row as u32), Some(expected), "row {row}");
        assert_eq!(
            rope.point_to_offset(Point::new(row as u32, u32::MAX)),
            offset(range.end)
        );
    }
    assert_eq!(rope.line_range(lines.len() as u32), None);
    assert_eq!(
        rope.point_to_offset(Point::new(lines.len() as u32, 0)),
        rope.end()
    );

    for at in 0..=model.len() + 1 {
        let boundary = model.is_char_boundary(at) && at <= model.len();
        assert_eq!(rope.is_char_boundary(offset(at)), boundary, "boundary {at}");
        let left = floor_boundary(model, at);
        assert_eq!(rope.clip_offset(offset(at), Bias::Left), offset(left));
        let right = if boundary || at > model.len() {
            left
        } else {
            (at..=model.len())
                .find(|&i| model.is_char_boundary(i))
                .unwrap_or(model.len())
        };
        assert_eq!(
            rope.clip_offset(offset(at), Bias::Right),
            offset(right.min(model.len()))
        );
        if !boundary {
            continue;
        }

        let point = model_point(model, at);
        assert_eq!(rope.offset_to_point(offset(at)), point, "point of {at}");
        let line = &lines[point.row as usize];
        let expected = at.min(line.end);
        assert_eq!(
            rope.point_to_offset(point),
            offset(expected),
            "offset of {point:?}"
        );

        let utf16 = model_utf16(model, at);
        assert_eq!(rope.offset_to_utf16(offset(at)), OffsetUtf16::new(utf16));
        assert_eq!(rope.utf16_to_offset(OffsetUtf16::new(utf16)), offset(at));

        let chunk = rope.chunk_at(offset(at));
        assert!(model[at..].starts_with(chunk));
        assert_eq!(chunk.is_empty(), at == model.len());
    }
    let len16 = model_utf16(model, model.len());
    assert_eq!(
        rope.utf16_to_offset(OffsetUtf16::new(len16 + 3)),
        rope.end()
    );
    assert_eq!(
        rope.offset_to_point(offset(model.len() + 5)),
        rope.max_point()
    );
}

fn check_slices(rope: &Rope, model: &str, a: usize, b: usize) {
    let start = floor_boundary(model, a.min(b));
    let end = floor_boundary(model, a.max(b));
    let range = offset(start)..offset(end);
    assert_eq!(rope.slice(range.clone()), &model[start..end]);
    assert_eq!(
        rope.chunks_in_range(range.clone()).collect::<String>(),
        &model[start..end]
    );
    let sub = rope.sub_rope(range);
    check_structure(&sub);
    assert_eq!(sub.to_string(), &model[start..end]);
}

fn check_segmentation(rope: &Rope, model: &str) {
    let graphemes: Vec<usize> = model
        .grapheme_indices(true)
        .map(|(index, _)| index)
        .chain([model.len()])
        .collect();
    let words: Vec<usize> = model
        .split_word_bound_indices()
        .map(|(index, _)| index)
        .chain([model.len()])
        .collect();
    for at in (0..=model.len()).filter(|&at| model.is_char_boundary(at)) {
        let next = |set: &[usize]| set.iter().copied().find(|&b| b > at).unwrap_or(model.len());
        let prev = |set: &[usize]| set.iter().copied().rev().find(|&b| b < at).unwrap_or(0);
        assert_eq!(
            rope.is_grapheme_boundary(offset(at)),
            graphemes.contains(&at),
            "at {at}"
        );
        assert_eq!(
            rope.next_grapheme_boundary(offset(at)),
            offset(next(&graphemes))
        );
        assert_eq!(
            rope.prev_grapheme_boundary(offset(at)),
            offset(prev(&graphemes))
        );
        // UAX #29 word rules skip extenders, so a raw word boundary can fall
        // inside a grapheme cluster (e.g. regional indicators after a
        // combining mark); stepping snaps it outwards to the cluster edge.
        let ceil = |b: usize| {
            graphemes
                .iter()
                .copied()
                .find(|&g| g >= b)
                .unwrap_or(model.len())
        };
        let floor = |b: usize| {
            graphemes
                .iter()
                .copied()
                .rev()
                .find(|&g| g <= b)
                .unwrap_or(0)
        };
        assert_eq!(
            rope.next_word_boundary(offset(at)),
            offset(ceil(next(&words))),
            "word after {at} in {model:?}"
        );
        assert_eq!(
            rope.prev_word_boundary(offset(at)),
            offset(floor(prev(&words))),
            "word before {at} in {model:?}"
        );
    }
}

/// Picks a valid edit range in `model` from two arbitrary numbers.
fn edit_range(model: &str, a: usize, b: usize) -> Range<usize> {
    let a = floor_boundary(model, a % (model.len() + 1));
    let b = floor_boundary(model, b % (model.len() + 1));
    a.min(b)..a.max(b)
}

#[derive(Clone, Debug)]
enum Op {
    Replace(usize, usize, String),
    Batch(Vec<(usize, usize, String)>),
    Append(String),
    Slice(usize, usize),
}

fn op_strategy() -> impl Strategy<Value = Op> {
    prop_oneof![
        4 => (any::<usize>(), any::<usize>(), text_strategy(12))
            .prop_map(|(a, b, text)| Op::Replace(a, b, text)),
        2 => prop::collection::vec((any::<usize>(), any::<usize>(), text_strategy(6)), 1..5)
            .prop_map(Op::Batch),
        1 => text_strategy(40).prop_map(Op::Append),
        1 => (any::<usize>(), any::<usize>()).prop_map(|(a, b)| Op::Slice(a, b)),
    ]
}

/// Turns arbitrary numbers into a sorted, non-overlapping batch for `model`.
fn batch(model: &str, raw: &[(usize, usize, String)]) -> Vec<TextEdit> {
    let mut ranges: Vec<(Range<usize>, String)> = raw
        .iter()
        .map(|(a, b, text)| (edit_range(model, *a, *b), text.clone()))
        .collect();
    ranges.sort_by_key(|(range, _)| (range.start, range.end));
    let mut edits = Vec::new();
    let mut previous_end = 0;
    for (range, text) in ranges {
        if range.start >= previous_end {
            previous_end = range.end;
            edits.push(TextEdit::replace(
                offset(range.start)..offset(range.end),
                text,
            ));
        }
    }
    edits
}

fn apply_model(model: &str, edits: &[TextEdit]) -> String {
    let mut result = model.to_owned();
    for edit in edits.iter().rev() {
        result.replace_range(
            edit.range.start.get()..edit.range.end.get(),
            &edit.replacement,
        );
    }
    result
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn building_matches_the_model(text in text_strategy(120), a in any::<usize>(), b in any::<usize>()) {
        let rope = Rope::from(text.as_str());
        check(&rope, &text);
        check_slices(&rope, &text, a % (text.len() + 2), b % (text.len() + 2));
        check_segmentation(&rope, &text);
    }

    #[test]
    fn random_edits_match_the_model(
        text in text_strategy(80),
        ops in prop::collection::vec(op_strategy(), 1..12),
    ) {
        let mut rope = Rope::from(text.as_str());
        let mut model = text;
        for op in ops {
            let snapshot = rope.clone();
            let snapshot_text = model.clone();
            match op {
                Op::Replace(a, b, text) => {
                    let range = edit_range(&model, a, b);
                    rope.replace(offset(range.start)..offset(range.end), &text).unwrap();
                    model.replace_range(range, &text);
                }
                Op::Batch(raw) => {
                    let edits = batch(&model, &raw);
                    rope.apply_edits(&edits).unwrap();
                    model = apply_model(&model, &edits);
                }
                Op::Append(text) => {
                    rope.append(&Rope::from(text.as_str()));
                    model.push_str(&text);
                }
                Op::Slice(a, b) => {
                    let range = edit_range(&model, a, b);
                    rope = rope.sub_rope(offset(range.start)..offset(range.end));
                    model = model[range].to_owned();
                }
            }
            check(&rope, &model);
            // Editing a clone never changes the original.
            prop_assert_eq!(snapshot.to_string(), snapshot_text);
        }
        check_segmentation(&rope, &model);
    }
}

#[test]
fn invalid_batches_leave_the_rope_untouched() {
    let original = "你好🙂\r\nworld".repeat(5);
    let mut rope = Rope::from(original.as_str());
    let len = original.len();
    let cases = [
        vec![TextEdit::insert(offset(len + 1), "x")],
        vec![TextEdit::delete(offset(1)..offset(3))],
        vec![TextEdit::replace(offset(6)..offset(3), "x")],
        vec![
            TextEdit::insert(offset(9), "a"),
            TextEdit::insert(offset(3), "b"),
        ],
        vec![
            TextEdit::delete(offset(0)..offset(6)),
            TextEdit::delete(offset(3)..offset(9)),
        ],
        vec![
            TextEdit::insert(offset(0), "ok"),
            TextEdit::insert(offset(len + 9), "late"),
        ],
    ];
    for edits in cases {
        assert!(rope.apply_edits(&edits).is_err(), "{edits:?}");
        assert_eq!(rope.to_string(), original);
        check(&rope, &original);
    }
    assert_eq!(
        rope.replace(offset(2)..offset(3), "x"),
        Err(RangeError::NotCharBoundary { offset: offset(2) })
    );
    assert_eq!(rope.to_string(), original);
}

#[test]
fn several_insertions_at_one_offset_apply_in_batch_order() {
    let mut rope = Rope::from("ab");
    let at = offset(1);
    let edits = [
        TextEdit::insert(at, "1"),
        TextEdit::insert(at, "2"),
        TextEdit::delete(at..offset(2)),
    ];
    rope.apply_edits(&edits).unwrap();
    assert_eq!(rope.to_string(), "a12");
}

#[test]
fn lone_carriage_return_is_not_a_row_break() {
    let rope = Rope::from("a\rb\r\nc\n");
    assert_eq!(rope.line_count(), 3);
    assert_eq!(rope.line_range(0), Some(offset(0)..offset(3)));
    assert_eq!(rope.line_range(1), Some(offset(5)..offset(6)));
    assert_eq!(rope.line_range(2), Some(offset(7)..offset(7)));
    assert_eq!(rope.offset_to_point(offset(4)), Point::new(0, 4));
    assert_eq!(rope.point_to_offset(Point::new(0, 4)), offset(3));
}

/// Text that spans many tiny chunks and puts CRLF, CJK, emoji and combining
/// marks across chunk boundaries.
fn boundary_text() -> String {
    "a\r\nb你好🙂e\u{301}\r\n🇨🇳 한글 x\r"
        .repeat(6)
        .replace('x', "👨\u{200d}👩\u{200d}👧")
}

/// What a clipped, clamped slice of `text` is: the ends move left to a
/// character boundary.
fn clipped(text: &str, range: Range<usize>) -> &str {
    let boundary = |mut at: usize| {
        at = at.min(text.len());
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        at
    };
    let start = boundary(range.start);
    let end = boundary(range.end).max(start);
    &text[start..end]
}

#[test]
fn slice_equals_the_string_for_every_range_across_chunks() {
    let text = boundary_text();
    let rope = Rope::from(text.as_str());
    let reader = rope.reader();
    assert!(rope.chunks().count() > 4, "the text spans several chunks");
    for start in 0..=text.len() + 1 {
        for end in start..=(start + MAX_CHUNK * 2 + 3).min(text.len() + 2) {
            let range = offset(start)..offset(end);
            let want = clipped(&text, start..end);
            assert_eq!(rope.slice(range.clone()), want, "rope {start}..{end}");
            assert_eq!(reader.slice(range), want, "reader {start}..{end}");
        }
    }
}

#[test]
fn slice_inside_one_chunk_borrows_and_across_chunks_owns() {
    let text = boundary_text();
    let rope = Rope::from(text.as_str());
    let chunk = rope.chunks().next().unwrap().len();
    assert!(matches!(
        rope.slice(offset(0)..offset(chunk)),
        Cow::Borrowed(_)
    ));
    assert!(matches!(
        rope.slice(offset(chunk - 1)..offset(chunk + 1)),
        Cow::Owned(_)
    ));
    assert!(matches!(
        rope.reader().slice(offset(0)..offset(chunk)),
        Cow::Borrowed(_)
    ));
}

#[test]
fn reader_chunks_match_the_rope_in_any_read_order() {
    let text = boundary_text();
    let rope = Rope::from(text.as_str());
    let reader = rope.reader();
    let boundaries: Vec<usize> = (0..=text.len())
        .filter(|at| text.is_char_boundary(*at))
        .collect();
    let forward = boundaries.iter();
    let backward = boundaries.iter().rev();
    for at in forward.chain(backward) {
        assert_eq!(
            reader.chunk_at(offset(*at)),
            TextSource::chunk_at(&rope, offset(*at)),
            "chunk at {at}"
        );
    }
    assert_eq!(reader.chunk_at(offset(text.len() + 5)), "");
    assert_eq!(reader.len(), text.len());
}
