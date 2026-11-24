//! Grapheme and word stepping on production-sized chunks, where chunk
//! boundaries regularly fall inside clusters.

// Tests may unwrap: a panic is the failure report.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::{BufferOffset, Rope};
use unicode_segmentation::UnicodeSegmentation;

fn at(value: usize) -> BufferOffset {
    BufferOffset::new(value)
}

/// Clusters that span several code points, mixed with plain text.
const CLUSTERS: &[&str] = &[
    "👨\u{200d}👩\u{200d}👧\u{200d}👦",
    "🇨🇳",
    "🇯🇵",
    "한",
    "\u{1100}\u{1161}\u{11a8}",
    "e\u{301}\u{302}\u{303}",
    "क\u{94d}\u{937}",
    "🏳\u{fe0f}\u{200d}🌈",
    "\r\n",
    "你",
    "a",
    " ",
];

/// Builds a long text whose cluster sizes vary, so that chunk boundaries
/// land at many different positions inside clusters.
fn mixed_text(len: usize) -> String {
    let mut text = String::new();
    let mut index = 0usize;
    while text.len() < len {
        text.push_str(CLUSTERS[(index * 7 + index / 3) % CLUSTERS.len()]);
        index += 1;
    }
    text
}

fn chunk_boundaries(rope: &Rope) -> Vec<usize> {
    rope.chunks()
        .scan(0, |end, chunk| {
            *end += chunk.len();
            Some(*end)
        })
        .collect()
}

#[test]
fn grapheme_stepping_matches_full_segmentation_across_chunks() {
    let text = mixed_text(40_000);
    let rope = Rope::from(text.as_str());
    let expected: Vec<usize> = text
        .grapheme_indices(true)
        .map(|(index, _)| index)
        .collect();

    let splits_cluster = chunk_boundaries(&rope)
        .iter()
        .filter(|end| expected.binary_search(end).is_err())
        .count();
    assert!(
        splits_cluster > 10,
        "chunk boundaries should split clusters"
    );

    let mut forward = vec![0];
    let mut offset = BufferOffset::ZERO;
    while offset < rope.end() {
        offset = rope.next_grapheme_boundary(offset);
        forward.push(offset.get());
    }
    let mut expected_with_end = expected.clone();
    expected_with_end.push(text.len());
    assert_eq!(forward, expected_with_end);

    let mut backward = vec![text.len()];
    let mut offset = rope.end();
    while offset > BufferOffset::ZERO {
        offset = rope.prev_grapheme_boundary(offset);
        backward.push(offset.get());
    }
    backward.reverse();
    assert_eq!(backward, expected_with_end);

    for end in chunk_boundaries(&rope) {
        let inside = expected.binary_search(&end).is_err();
        assert_eq!(
            rope.is_grapheme_boundary(at(end)),
            !inside || end == text.len()
        );
    }
}

#[test]
fn word_stepping_never_lands_inside_a_cluster() {
    let text = mixed_text(12_000);
    let rope = Rope::from(text.as_str());
    let mut offset = BufferOffset::ZERO;
    let mut steps = 0;
    while offset < rope.end() {
        let next = rope.next_word_boundary(offset);
        assert!(next > offset);
        assert!(
            rope.is_grapheme_boundary(next),
            "word boundary {next:?} inside a cluster"
        );
        assert!(rope.prev_word_boundary(next) < next);
        offset = next;
        steps += 1;
    }
    assert!(steps > 100);
}

#[test]
fn word_stepping_handles_words_longer_than_the_window() {
    let word = "x".repeat(5000);
    let text = format!("one {word} two\r\n🇨🇳🇨🇳🇨🇳 three");
    let rope = Rope::from(text.as_str());
    assert_eq!(rope.next_word_boundary(at(4)), at(4 + word.len()));
    assert_eq!(rope.prev_word_boundary(at(4 + word.len())), at(4));
    assert_eq!(rope.next_word_boundary(at(10)), at(4 + word.len()));
    assert_eq!(rope.prev_word_boundary(at(4000)), at(4));

    let flags = text.find('🇨').unwrap();
    assert_eq!(rope.next_word_boundary(at(flags)), at(flags + 8));
    assert_eq!(rope.prev_word_boundary(at(flags + 16)), at(flags + 8));
    assert_eq!(rope.next_word_boundary(rope.end()), rope.end());
    assert_eq!(
        rope.prev_word_boundary(BufferOffset::ZERO),
        BufferOffset::ZERO
    );
}

#[test]
fn stepping_from_inside_a_character_clips_first() {
    let rope = Rope::from("a你b");
    assert_eq!(rope.next_grapheme_boundary(at(2)), at(4));
    assert_eq!(rope.prev_grapheme_boundary(at(2)), at(1));
    assert!(!rope.is_grapheme_boundary(at(2)));
    assert!(!rope.is_grapheme_boundary(at(99)));
}

/// Asserts that stepping from every character boundary of `text` agrees with
/// whole-text word segmentation.
fn assert_word_stepping_matches_whole_text(text: &str) {
    let boundaries: Vec<usize> = text.split_word_bound_indices().map(|(i, _)| i).collect();
    let rope = Rope::from(text);
    for offset in (0..=text.len()).filter(|&i| text.is_char_boundary(i)) {
        let next = boundaries
            .iter()
            .copied()
            .find(|&b| b > offset)
            .unwrap_or(text.len());
        let prev = boundaries
            .iter()
            .copied()
            .rev()
            .find(|&b| b < offset)
            .unwrap_or(0);
        assert_eq!(
            rope.next_word_boundary(at(offset)),
            at(next),
            "next from {offset}"
        );
        assert_eq!(
            rope.prev_word_boundary(at(offset)),
            at(prev),
            "prev from {offset}"
        );
    }
}

#[test]
fn word_stepping_skips_arbitrarily_long_ignorable_runs() {
    // WB4 skips Format characters without limit, so a boundary candidate can
    // depend on text hundreds of bytes away.
    let leading = format!("a{}:b", "\u{AD}".repeat(200));
    assert_eq!(
        leading.split_word_bound_indices().count(),
        1,
        "the whole string is a single word"
    );
    assert_word_stepping_matches_whole_text(&leading);

    let trailing = format!("a:{}b", "\u{AD}".repeat(100));
    assert_word_stepping_matches_whole_text(&trailing);

    let rope = Rope::from(leading.as_str());
    assert_eq!(rope.prev_word_boundary(at(402)), at(0));
    assert_eq!(rope.next_word_boundary(at(301)), at(leading.len()));
}
