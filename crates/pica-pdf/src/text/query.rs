//! Questions the UI asks of a page's text: what is under a point, which word
//! or line contains a character, and which rectangles cover a range.

use std::ops::Range;

use super::geometry::{TextRect, UvRect};
use super::layout::is_cjk;
use super::{PageText, TextLine};

/// How far outside a line (in line heights) a point still counts as on it.
const SLOP: f32 = 0.25;

impl PageText {
    /// Whether `point` (page space) lies on a line of text, for the I-beam.
    #[must_use]
    pub fn contains(&self, point: (f32, f32)) -> bool {
        self.lines.iter().any(|line| {
            let uv = line.frame.to_uv(line.rect);
            let (u, v) = line.frame.point(point);
            let slop = uv.height() * SLOP;
            u >= uv.u0 && u <= uv.u1 && v >= uv.v0 - slop && v <= uv.v1 + slop
        })
    }

    /// The caret position (between characters) nearest to `point`: the line
    /// nearest vertically, then the character boundary nearest along it.
    /// `None` when the page has no text.
    #[must_use]
    pub fn caret_at(&self, point: (f32, f32)) -> Option<usize> {
        let line = self.nearest_line(point)?;
        let (u, _) = line.frame.point(point);
        let caret = self.chars[line.range.clone()]
            .iter()
            .position(|c| {
                let uv = line.frame.to_uv(c.rect);
                u < (uv.u0 + uv.u1) / 2.0
            })
            .map_or(line.range.end, |offset| line.range.start + offset);
        Some(caret)
    }

    /// The character nearest to `point`, for word and line selection.
    #[must_use]
    pub fn char_at(&self, point: (f32, f32)) -> Option<usize> {
        let line = self.nearest_line(point)?;
        let (u, _) = line.frame.point(point);
        let distance = |index: &usize| {
            let uv = line.frame.to_uv(self.chars[*index].rect);
            (uv.u0 - u).max(u - uv.u1).max(0.0)
        };
        line.range
            .clone()
            .min_by(|a, b| distance(a).total_cmp(&distance(b)))
    }

    fn nearest_line(&self, point: (f32, f32)) -> Option<&TextLine> {
        self.lines.iter().min_by(|a, b| {
            self.vertical_distance(a, point)
                .total_cmp(&self.vertical_distance(b, point))
        })
    }

    fn vertical_distance(&self, line: &TextLine, point: (f32, f32)) -> f32 {
        let uv = line.frame.to_uv(line.rect);
        let (u, v) = line.frame.point(point);
        let across = (uv.v0 - v).max(v - uv.v1).max(0.0);
        let along = (uv.u0 - u).max(u - uv.u1).max(0.0);
        // A point beside a line's end is closer to it than to a far column.
        across + along * 0.01
    }

    /// The characters of the line containing `index`.
    #[must_use]
    pub fn line_range(&self, index: usize) -> Range<usize> {
        self.lines
            .iter()
            .find(|line| line.range.contains(&index))
            .map_or(index..index, |line| line.range.clone())
    }

    /// The word around `index`: a run of letters and digits, of CJK
    /// characters, of white space, or a single other character.
    #[must_use]
    pub fn word_range(&self, index: usize) -> Range<usize> {
        let line = self.line_range(index);
        let Some(class) = self.chars.get(index).map(|c| Class::of(c.ch)) else {
            return index..index;
        };
        let same = |i: usize| Class::of(self.chars[i].ch) == class;
        if class == Class::Other {
            return index..index + 1;
        }
        let start = (line.start..index).rev().take_while(|&i| same(i)).last();
        let end = (index + 1..line.end).take_while(|&i| same(i)).last();
        start.unwrap_or(index)..end.map_or(index + 1, |end| end + 1)
    }

    /// One rectangle per line covering the characters of `range`, in page
    /// space.
    #[must_use]
    pub fn range_rects(&self, range: Range<usize>) -> Vec<TextRect> {
        self.lines
            .iter()
            .filter_map(|line| {
                let start = line.range.start.max(range.start);
                let end = line.range.end.min(range.end);
                (start < end)
                    .then(|| {
                        self.chars[start..end]
                            .iter()
                            .map(|c| line.frame.to_uv(c.rect))
                            .reduce(UvRect::union)
                    })
                    .flatten()
                    .map(|uv| line.frame.to_page(uv))
            })
            .collect()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Word,
    Cjk,
    Space,
    Other,
}

impl Class {
    fn of(ch: char) -> Self {
        if ch.is_whitespace() {
            Self::Space
        } else if is_cjk(ch) && ch.is_alphanumeric() {
            Self::Cjk
        } else if ch.is_alphanumeric() || ch == '_' {
            Self::Word
        } else {
            Self::Other
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::extract::RawGlyph;
    use super::super::geometry::Frame;
    use super::super::layout;
    use super::*;

    /// Two lines: "Hello, 世界 go" at y 0 and "second" at y 20; every glyph is
    /// 10 wide and 10 tall.
    fn page() -> PageText {
        let glyph = |ch: char, x: f32, y: f32| RawGlyph {
            text: ch.to_string(),
            rect: TextRect {
                x0: x,
                y0: y,
                x1: x + 10.0,
                y1: y + 10.0,
            },
            frame: Frame::Right,
            em: 10.0,
        };
        let mut glyphs: Vec<RawGlyph> = "Hello, 世界 go"
            .chars()
            .enumerate()
            .map(|(i, ch)| glyph(ch, i as f32 * 10.0, 0.0))
            .collect();
        glyphs.extend(
            "second"
                .chars()
                .enumerate()
                .map(|(i, ch)| glyph(ch, i as f32 * 10.0, 20.0)),
        );
        layout::build(glyphs)
    }

    #[test]
    fn carets_snap_to_the_nearest_boundary_and_the_nearest_line() {
        let page = page();
        assert_eq!(page.caret_at((4.0, 5.0)), Some(0));
        assert_eq!(page.caret_at((6.0, 5.0)), Some(1));
        assert_eq!(
            page.caret_at((9999.0, 5.0)),
            Some(page.lines()[0].range.end)
        );
        // Between the lines but nearer to the second one.
        assert_eq!(
            page.caret_at((6.0, 17.0)),
            Some(page.lines()[1].range.start + 1)
        );
        assert_eq!(PageText::default().caret_at((0.0, 0.0)), None);
    }

    #[test]
    fn the_text_cursor_shows_only_over_lines() {
        let page = page();
        assert!(page.contains((15.0, 5.0)));
        assert!(!page.contains((15.0, 15.0)));
        assert!(!page.contains((500.0, 5.0)));
    }

    #[test]
    fn words_split_on_spaces_punctuation_and_scripts() {
        let page = page();
        let text = |range: Range<usize>| page.text(range);
        assert_eq!(text(page.word_range(2)), "Hello");
        assert_eq!(text(page.word_range(5)), ",");
        assert_eq!(text(page.word_range(7)), "世界");
        assert_eq!(text(page.word_range(10)), "go");
        assert_eq!(text(page.line_range(3)), "Hello, 世界 go");
    }

    #[test]
    fn range_rects_cover_one_rectangle_per_line() {
        let page = page();
        let end = page.lines()[1].range.start + 3;
        let rects = page.range_rects(2..end);
        assert_eq!(rects.len(), 2);
        assert_eq!((rects[0].x0, rects[0].x1), (20.0, 120.0));
        assert_eq!((rects[1].x0, rects[1].x1), (0.0, 30.0));
        assert_eq!(page.text(2..end), "llo, 世界 go\nsec");
    }
}
