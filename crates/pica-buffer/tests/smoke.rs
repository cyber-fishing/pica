//! A large-document smoke test: a ~10 MB rope under thousands of random
//! edits stays equal to a `String` model. No timing assertions.

// Tests may unwrap: a panic is the failure report.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::{BufferOffset, OffsetUtf16, Point, Rope, TextEdit, TextSource, TextSummary};

/// A small deterministic xorshift generator, so the test needs no extra
/// dependency and always replays the same edits.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound.max(1) as u64) as usize
    }
}

const PIECES: &[&str] = &[
    "lorem ",
    "ipsum\n",
    "你好世界",
    "🙂",
    "e\u{301}",
    "\r\n",
    "\r",
    "# heading\n",
];

fn floor_boundary(text: &str, mut index: usize) -> usize {
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

#[test]
fn ten_megabytes_with_thousands_of_edits() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut model = String::with_capacity(11 << 20);
    while model.len() < 10 << 20 {
        model.push_str(PIECES[rng.below(PIECES.len())]);
    }
    let mut rope = Rope::from(model.as_str());
    let original = rope.clone();
    let original_len = model.len();

    for _ in 0..3000 {
        let start = floor_boundary(&model, rng.below(model.len() + 1));
        let end = floor_boundary(&model, (start + rng.below(64)).min(model.len()));
        let insert: String = (0..rng.below(4))
            .map(|_| PIECES[rng.below(PIECES.len())])
            .collect();
        rope.replace(BufferOffset::new(start)..BufferOffset::new(end), &insert)
            .unwrap();
        model.replace_range(start..end, &insert);
    }

    // Batched edits, applied atomically.
    let mut edits = Vec::new();
    let mut cursor = 0;
    while edits.len() < 500 {
        let start = floor_boundary(&model, (cursor + rng.below(16_000)).min(model.len()));
        let end = floor_boundary(&model, (start + rng.below(32)).min(model.len()));
        edits.push(TextEdit::replace(
            BufferOffset::new(start)..BufferOffset::new(end),
            "∑",
        ));
        cursor = end;
    }
    rope.apply_edits(&edits).unwrap();
    for edit in edits.iter().rev() {
        model.replace_range(
            edit.range.start.get()..edit.range.end.get(),
            &edit.replacement,
        );
    }

    assert_eq!(rope.len(), model.len());
    assert!(rope == *model.as_str());
    assert_eq!(*rope.summary(), TextSummary::from_text(&model));
    assert!(
        rope.chunks()
            .all(|chunk| !chunk.is_empty() && chunk.len() <= 1024)
    );
    assert_eq!(
        original.len(),
        original_len,
        "the original clone was modified"
    );

    for _ in 0..200 {
        let offset = floor_boundary(&model, rng.below(model.len() + 1));
        let before = &model[..offset];
        let row = before.matches('\n').count();
        let column = offset - before.rfind('\n').map_or(0, |index| index + 1);
        let point = Point::new(row as u32, column as u32);
        assert_eq!(rope.offset_to_point(BufferOffset::new(offset)), point);
        let utf16 = OffsetUtf16::new(before.encode_utf16().count());
        assert_eq!(rope.offset_to_utf16(BufferOffset::new(offset)), utf16);
        assert_eq!(rope.utf16_to_offset(utf16), BufferOffset::new(offset));
        let end = floor_boundary(&model, (offset + 3000).min(model.len()));
        assert_eq!(
            rope.slice(BufferOffset::new(offset)..BufferOffset::new(end)),
            &model[offset..end]
        );
    }
}
