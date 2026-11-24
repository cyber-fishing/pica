//! The mapping between a leaf's shaped text and the buffer. Pure, no gpui.
//!
//! A leaf paints the visible text of its runs: the buffer text with folded
//! delimiters removed. Shaping works on that string, so a position in it (a
//! [`ShapedIndex`]) has to be translated to and from [`BufferOffset`]s.
//! Layouts are cached by the identity of their green node and survive edits
//! that only move the block, so the mapping stores [`BlockOffset`]s, buffer
//! offsets relative to the start of the top-level block.

use std::borrow::Cow;
use std::ops::Range;

use crate::canvas::lines::{MAX_SHAPED_LINE, split_lines};
use crate::highlight::{BufferScopeSpan, CodeScope};
use pica_buffer::{Bias, BufferOffset, TextSource};
use pica_editor::{Run, RunStyle, TokenClass};

/// A UTF-8 byte index into the shaped text of one leaf.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ShapedIndex(usize);

impl ShapedIndex {
    /// The start of the shaped text.
    pub const ZERO: Self = Self(0);

    /// Wraps a byte index.
    #[must_use]
    pub const fn new(bytes: usize) -> Self {
        Self(bytes)
    }

    /// Returns the byte index.
    #[must_use]
    pub const fn get(self) -> usize {
        self.0
    }
}

/// A buffer offset relative to the start of the top-level block that owns the
/// layout; stable while the block merely moves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BlockOffset(usize);

impl BlockOffset {
    /// The start of the block.
    pub const ZERO: Self = Self(0);

    /// The offset of `offset` relative to the block starting at `origin`;
    /// zero for an offset before the block.
    #[must_use]
    pub fn relative(origin: BufferOffset, offset: BufferOffset) -> Self {
        Self(offset.bytes_since(origin))
    }

    /// The buffer offset of this position in the block starting at `origin`.
    #[must_use]
    pub fn absolute(self, origin: BufferOffset) -> BufferOffset {
        origin + self.0
    }

    /// Returns the byte distance from the block start.
    #[must_use]
    pub const fn get(self) -> usize {
        self.0
    }
}

/// One contiguous piece: shaped bytes and the buffer bytes they stand for.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Segment {
    shaped: Range<usize>,
    buffer: Range<usize>,
}

impl Segment {
    fn same_length(&self) -> bool {
        self.shaped.len() == self.buffer.len()
    }
}

/// Translates between [`ShapedIndex`] and [`BlockOffset`] for one leaf.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextMap {
    segments: Vec<Segment>,
    shaped_len: usize,
    /// Where an index maps when there is no visible text.
    fallback: usize,
}

impl TextMap {
    /// The length of the shaped text.
    #[must_use]
    pub fn len(&self) -> ShapedIndex {
        ShapedIndex(self.shaped_len)
    }

    /// Returns `true` when the leaf shows no text.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.shaped_len == 0
    }

    /// Maps a buffer position to the shaped text. A position inside a fold
    /// (hidden delimiters) maps to the seam where the fold was cut out, so
    /// the result is the same from either side of it.
    #[must_use]
    pub fn to_shaped(&self, offset: BlockOffset) -> ShapedIndex {
        let offset = offset.0;
        let at = self.segments.partition_point(|s| s.buffer.end < offset);
        let Some(segment) = self.segments.get(at) else {
            return ShapedIndex(self.shaped_len);
        };
        if offset <= segment.buffer.start {
            return ShapedIndex(segment.shaped.start);
        }
        // A replaced piece (CRLF shown as LF, or a formula shown as its
        // atomic placeholder) has no interior positions. In particular, a
        // replacement may be longer than its source: always snap its interior
        // and end to the replacement's end instead of walking into it by the
        // source byte length.
        if !segment.same_length() {
            return ShapedIndex(segment.shaped.end);
        }
        let inside = offset - segment.buffer.start;
        ShapedIndex(segment.shaped.start + inside)
    }

    /// Maps a shaped position to the buffer. At a seam where a fold was cut
    /// out the two sides differ: `Bias::Left` gives the end of the text
    /// before the fold, `Bias::Right` the start of the text after it.
    #[must_use]
    pub fn to_block(&self, index: ShapedIndex, bias: Bias) -> BlockOffset {
        let index = index.0.min(self.shaped_len);
        let at = self.segments.partition_point(|s| s.shaped.end < index);
        let Some(segment) = self.segments.get(at) else {
            return BlockOffset(self.fallback);
        };
        if index < segment.shaped.end {
            let inside = index - segment.shaped.start;
            let mapped = if segment.same_length() {
                segment.buffer.start + inside
            } else {
                segment.buffer.start
            };
            return BlockOffset(mapped);
        }
        match (bias, self.segments.get(at + 1)) {
            (Bias::Right, Some(next)) => BlockOffset(next.buffer.start),
            _ => BlockOffset(segment.buffer.end),
        }
    }

    /// The buffer extent of the visible text: from the start of the first
    /// piece to the end of the last; `None` when nothing is visible.
    #[must_use]
    pub fn visible_extent(&self) -> Option<Range<BlockOffset>> {
        let first = self.segments.first()?;
        let last = self.segments.last()?;
        Some(BlockOffset(first.buffer.start)..BlockOffset(last.buffer.end))
    }
}

/// A style over a stretch of shaped text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StyleSpan {
    /// The shaped bytes the style covers.
    pub range: Range<ShapedIndex>,
    /// The inline styles.
    pub style: RunStyle,
    /// The Markdown token role.
    pub class: TokenClass,
    /// A Tree-sitter semantic scope inside a fenced code body.
    pub scope: Option<CodeScope>,
    /// Whether the span is part of a link, image or autolink.
    pub linked: bool,
}

/// The shaped text of a leaf with its styles and position map.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeafText {
    /// The text to shape. Line endings are `\n`.
    pub text: String,
    /// Styles in text order, tiling `text`.
    pub spans: Vec<StyleSpan>,
    /// The position map.
    pub map: TextMap,
}

impl LeafText {
    /// Builds the shaped text of `runs`, whose buffer ranges are read from
    /// `source`; offsets are made relative to `origin`, the start of the
    /// top-level block. `fallback` is where positions map in a leaf without
    /// visible text. `tail` is the buffer range of a final line ending to show
    /// as an empty last line (the end of the document); its text is `\n`.
    #[must_use]
    #[cfg(test)]
    pub fn build(
        source: &(impl TextSource + ?Sized),
        origin: BufferOffset,
        fallback: BufferOffset,
        runs: &[Run],
        tail: Option<Range<BufferOffset>>,
    ) -> Self {
        Self::build_with_scopes(source, origin, fallback, runs, &[], tail)
    }

    /// Builds shaped text with source-only semantic scopes. Scopes split style
    /// spans but never replace, insert or reorder a byte.
    #[must_use]
    pub fn build_with_scopes(
        source: &(impl TextSource + ?Sized),
        origin: BufferOffset,
        fallback: BufferOffset,
        runs: &[Run],
        scopes: &[BufferScopeSpan],
        tail: Option<Range<BufferOffset>>,
    ) -> Self {
        let mut text = String::new();
        let mut spans = Vec::with_capacity(runs.len() + 1);
        let mut segments = Vec::with_capacity(runs.len() + 1);
        let mut push = |piece: Cow<'_, str>,
                        buffer: Range<BufferOffset>,
                        style: RunStyle,
                        class: TokenClass,
                        scope: Option<CodeScope>,
                        linked: bool| {
            let piece = if piece.contains('\r') {
                Cow::Owned(piece.replace("\r\n", "\n"))
            } else {
                piece
            };
            if piece.is_empty() {
                return;
            }
            let shaped = text.len()..text.len() + piece.len();
            text.push_str(&piece);
            spans.push(StyleSpan {
                range: ShapedIndex(shaped.start)..ShapedIndex(shaped.end),
                style,
                class,
                scope,
                linked,
            });
            segments.push(Segment {
                shaped,
                buffer: BlockOffset::relative(origin, buffer.start).0
                    ..BlockOffset::relative(origin, buffer.end).0,
            });
        };
        for run in runs {
            let mut start = run.range.start;
            for scoped in scopes {
                if scoped.range.start >= run.range.end {
                    break;
                }
                if scoped.range.end <= start {
                    continue;
                }
                let scope_start = scoped.range.start.max(start);
                if start < scope_start {
                    push(
                        source.slice(start..scope_start),
                        start..scope_start,
                        run.style,
                        run.class,
                        None,
                        run.link.is_some(),
                    );
                }
                let scope_end = scoped.range.end.min(run.range.end);
                if scope_start < scope_end {
                    push(
                        source.slice(scope_start..scope_end),
                        scope_start..scope_end,
                        run.style,
                        run.class,
                        Some(scoped.scope),
                        run.link.is_some(),
                    );
                    start = scope_end;
                }
            }
            if start < run.range.end {
                push(
                    source.slice(start..run.range.end),
                    start..run.range.end,
                    run.style,
                    run.class,
                    None,
                    run.link.is_some(),
                );
            }
        }
        if let Some(tail) = tail {
            push(
                Cow::Borrowed("\n"),
                tail,
                RunStyle::empty(),
                TokenClass::Text,
                None,
                false,
            );
        }
        let shaped_len = text.len();
        Self {
            text,
            spans,
            map: TextMap {
                segments,
                shaped_len,
                fallback: BlockOffset::relative(origin, fallback).0,
            },
        }
    }

    /// Splits the text into the lines to shape: at every `\n`, and further
    /// where a line exceeds [`MAX_SHAPED_LINE`].
    #[must_use]
    pub fn lines(&self) -> Vec<Range<ShapedIndex>> {
        split_lines(&self.text, MAX_SHAPED_LINE)
    }

    /// The styles over `line`, as `(length, span)` pieces covering it exactly.
    pub fn spans_in(
        &self,
        line: &Range<ShapedIndex>,
    ) -> impl Iterator<Item = (usize, &StyleSpan)> + '_ {
        let line = line.clone();
        let first = self
            .spans
            .partition_point(|span| span.range.end <= line.start);
        self.spans
            .get(first..)
            .unwrap_or_default()
            .iter()
            .take_while(move |span| span.range.start < line.end)
            .map(move |span| {
                let start = span.range.start.max(line.start);
                let end = span.range.end.min(line.end);
                (end.0 - start.0, span)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pica_buffer::Rope;
    use pica_editor::{LinkTarget, Run};

    fn run(range: Range<usize>) -> Run {
        Run {
            range: BufferOffset::new(range.start)..BufferOffset::new(range.end),
            style: RunStyle::empty(),
            class: pica_editor::TokenClass::Text,
            link: None,
        }
    }

    fn build(source: &str, runs: &[Run]) -> LeafText {
        let rope = Rope::from(source);
        LeafText::build(&rope, BufferOffset::ZERO, BufferOffset::ZERO, runs, None)
    }

    fn shaped(map: &TextMap, offset: usize) -> usize {
        map.to_shaped(BlockOffset(offset)).get()
    }

    fn block(map: &TextMap, index: usize, bias: Bias) -> usize {
        map.to_block(ShapedIndex(index), bias).get()
    }

    #[test]
    fn plain_text_maps_one_to_one() {
        let leaf = build("hello", &[run(0..5)]);
        assert_eq!(leaf.text, "hello");
        for i in 0..=5 {
            assert_eq!(shaped(&leaf.map, i), i);
            assert_eq!(block(&leaf.map, i, Bias::Left), i);
            assert_eq!(block(&leaf.map, i, Bias::Right), i);
        }
    }

    #[test]
    fn folded_delimiters_at_both_ends_collapse_to_seams() {
        // `**bold**` with both delimiter pairs folded: one run 2..6.
        let leaf = build("**bold**", &[run(2..6)]);
        assert_eq!(leaf.text, "bold");
        assert_eq!(shaped(&leaf.map, 0), 0);
        assert_eq!(shaped(&leaf.map, 1), 0);
        assert_eq!(shaped(&leaf.map, 2), 0);
        assert_eq!(shaped(&leaf.map, 6), 4);
        assert_eq!(shaped(&leaf.map, 7), 4);
        assert_eq!(shaped(&leaf.map, 8), 4);
        // Either side of a seam at the ends: the visible text's own extent.
        assert_eq!(block(&leaf.map, 0, Bias::Left), 2);
        assert_eq!(block(&leaf.map, 4, Bias::Right), 6);
        assert_eq!(
            leaf.map.visible_extent(),
            Some(BlockOffset(2)..BlockOffset(6))
        );
    }

    #[test]
    fn a_fold_in_the_middle_has_two_buffer_sides() {
        // `a**b**c` with the delimiters folded: runs `a` 0..1, `b` 3..4, `c` 6..7.
        let leaf = build("a**b**c", &[run(0..1), run(3..4), run(6..7)]);
        assert_eq!(leaf.text, "abc");
        assert_eq!(block(&leaf.map, 1, Bias::Left), 1);
        assert_eq!(block(&leaf.map, 1, Bias::Right), 3);
        assert_eq!(block(&leaf.map, 2, Bias::Left), 4);
        assert_eq!(block(&leaf.map, 2, Bias::Right), 6);
        for inside in 1..=3 {
            assert_eq!(shaped(&leaf.map, inside), 1);
        }
    }

    #[test]
    fn cjk_and_emoji_keep_byte_positions() {
        // "你好👨‍👩‍👧x": bytes 3 + 3 + 18 + 1.
        let source = "你好👨\u{200d}👩\u{200d}👧x";
        let runs = [run(0..source.len())];
        let leaf = build(source, &runs);
        assert_eq!(leaf.text, source);
        let family_end = source.len() - 1;
        assert_eq!(shaped(&leaf.map, family_end), family_end);
        assert_eq!(block(&leaf.map, 6, Bias::Left), 6);
    }

    #[test]
    fn combining_marks_are_not_split_by_the_mapping() {
        let source = "e\u{301}x";
        let leaf = build(source, &[run(0..source.len())]);
        assert_eq!(leaf.text, source);
        assert_eq!(shaped(&leaf.map, 3), 3);
    }

    #[test]
    fn crlf_is_shown_as_one_newline_and_snaps() {
        // `a\r\nb` where the line ending is a run of its own.
        let leaf = build("a\r\nb", &[run(0..1), run(1..3), run(3..4)]);
        assert_eq!(leaf.text, "a\nb");
        assert_eq!(shaped(&leaf.map, 1), 1);
        assert_eq!(
            shaped(&leaf.map, 2),
            2,
            "between CR and LF snaps to the far end"
        );
        assert_eq!(shaped(&leaf.map, 3), 2);
        assert_eq!(shaped(&leaf.map, 4), 3);
        assert_eq!(block(&leaf.map, 2, Bias::Left), 3);
        assert_eq!(block(&leaf.map, 2, Bias::Right), 3);
        assert_eq!(block(&leaf.map, 1, Bias::Right), 1);
    }

    #[test]
    fn a_leaf_without_text_maps_everything_to_its_fallback() {
        let rope = Rope::from("\n");
        let leaf = LeafText::build(&rope, BufferOffset::ZERO, BufferOffset::new(0), &[], None);
        assert!(leaf.map.is_empty());
        assert_eq!(shaped(&leaf.map, 5), 0);
        assert_eq!(block(&leaf.map, 0, Bias::Left), 0);
        assert_eq!(leaf.map.visible_extent(), None);
    }

    #[test]
    fn offsets_are_relative_to_the_block_origin() {
        let rope = Rope::from("xxxx# hi\n");
        let origin = BufferOffset::new(4);
        let leaf = LeafText::build(&rope, origin, origin, &[run(6..8)], None);
        assert_eq!(leaf.text, "hi");
        assert_eq!(
            leaf.map
                .to_block(ShapedIndex(1), Bias::Left)
                .absolute(origin)
                .get(),
            7
        );
        let relative = BlockOffset::relative(origin, BufferOffset::new(7));
        assert_eq!(leaf.map.to_shaped(relative).get(), 1);
        assert_eq!(
            BlockOffset::relative(origin, BufferOffset::new(1)),
            BlockOffset::ZERO
        );
    }

    #[test]
    fn a_tail_line_ending_adds_an_empty_last_line() {
        let rope = Rope::from("ab\n");
        let origin = BufferOffset::ZERO;
        let tail = Some(BufferOffset::new(2)..BufferOffset::new(3));
        let leaf = LeafText::build(&rope, origin, origin, &[run(0..2)], tail);
        assert_eq!(leaf.text, "ab\n");
        assert_eq!(leaf.lines().len(), 2);
        assert_eq!(
            shaped(&leaf.map, 3),
            3,
            "the document end is on the last line"
        );
    }

    #[test]
    fn spans_in_a_line_cover_it_exactly() {
        let rope = Rope::from("ab\ncd");
        let runs = [
            Run {
                style: RunStyle::STRONG,
                ..run(0..2)
            },
            run(2..3),
            Run {
                style: RunStyle::LINK,
                link: Some(LinkTarget {
                    destination: String::new(),
                    node: BufferOffset::ZERO..BufferOffset::new(5),
                }),
                ..run(3..5)
            },
        ];
        let leaf = LeafText::build(&rope, BufferOffset::ZERO, BufferOffset::ZERO, &runs, None);
        let lines = leaf.lines();
        assert_eq!(
            lines,
            vec![
                ShapedIndex(0)..ShapedIndex(2),
                ShapedIndex(3)..ShapedIndex(5)
            ]
        );
        let first: Vec<_> = leaf
            .spans_in(&lines[0])
            .map(|(len, s)| (len, s.style))
            .collect();
        assert_eq!(first, vec![(2, RunStyle::STRONG)]);
        let second: Vec<_> = leaf
            .spans_in(&lines[1])
            .map(|(len, s)| (len, s.linked))
            .collect();
        assert_eq!(second, vec![(2, true)]);
        assert_eq!(leaf.spans_in(&(ShapedIndex(2)..ShapedIndex(2))).count(), 0);
    }

    #[test]
    fn scopes_split_styles_without_changing_utf8_crlf_coordinates() {
        let source = "fn 名() {\r\n    let s = \"😀\";\r\n}";
        let rope = Rope::from(source);
        let first_ending = source.find("\r\n").unwrap();
        let second_line = first_ending + 2;
        let second_ending = second_line + source[second_line..].find("\r\n").unwrap();
        let ranges = [
            0..first_ending,
            first_ending..second_line,
            second_line..second_ending,
            second_ending..second_ending + 2,
            second_ending + 2..source.len(),
        ];
        let runs: Vec<_> = ranges
            .into_iter()
            .map(|range| {
                let mut run = run(range.start..range.end);
                run.style = RunStyle::CODE;
                run.class = TokenClass::Code;
                run
            })
            .collect();
        let string_start = source.find("\"😀\"").unwrap();
        let string_end = string_start + "\"😀\"".len();
        let scopes = [
            BufferScopeSpan {
                range: BufferOffset::ZERO..BufferOffset::new(2),
                scope: CodeScope::Keyword,
            },
            BufferScopeSpan {
                range: BufferOffset::new(3)..BufferOffset::new(6),
                scope: CodeScope::Function,
            },
            BufferScopeSpan {
                range: BufferOffset::new(string_start)..BufferOffset::new(string_end),
                scope: CodeScope::String,
            },
        ];
        let baseline = LeafText::build(&rope, BufferOffset::ZERO, BufferOffset::ZERO, &runs, None);
        let highlighted = LeafText::build_with_scopes(
            &rope,
            BufferOffset::ZERO,
            BufferOffset::ZERO,
            &runs,
            &scopes,
            None,
        );
        assert_eq!(highlighted.text, baseline.text);
        for offset in 0..=source.len() {
            let buffer = BlockOffset(offset);
            assert_eq!(
                highlighted.map.to_shaped(buffer),
                baseline.map.to_shaped(buffer),
                "to_shaped({offset})"
            );
            let index = baseline.map.to_shaped(buffer);
            for bias in [Bias::Left, Bias::Right] {
                assert_eq!(
                    highlighted.map.to_block(index, bias),
                    baseline.map.to_block(index, bias),
                    "to_block({offset}, {bias:?})"
                );
            }
        }
        assert!(highlighted.spans.iter().any(|span| {
            span.scope == Some(CodeScope::Function)
                && span.range == (ShapedIndex(3)..ShapedIndex(6))
        }));
        assert!(
            highlighted
                .spans
                .iter()
                .any(|span| span.scope == Some(CodeScope::String))
        );
    }
}
