//! Groups raw glyphs into lines in reading order and normalises their text.
//!
//! Lines follow content-stream order, which is reading order for the
//! overwhelming majority of producers; inside a line glyphs are sorted along
//! the reading direction and spaces are inserted where the gap between two
//! glyph boxes is wide enough to be a word break. CJK text gets no inserted
//! spaces. Ligature glyphs expand to their letters, which share the glyph's
//! box equally.

use super::extract::RawGlyph;
use super::geometry::{TextRect, UvRect};
use super::{PageText, TextChar, TextLine};

/// A gap wider than this fraction of the font size is a word break.
const WORD_GAP_EM: f32 = 0.15;
/// Glyphs must overlap at least this share of the smaller height to share a
/// line.
const LINE_OVERLAP: f32 = 0.5;

struct Placed {
    glyph: RawGlyph,
    uv: UvRect,
}

pub(super) fn build(glyphs: Vec<RawGlyph>) -> PageText {
    let mut chars = Vec::new();
    let mut lines = Vec::new();
    for group in group_lines(glyphs) {
        let start = chars.len();
        let frame = group[0].glyph.frame;
        emit_line(group, &mut chars);
        let Some(rect) = chars[start..]
            .iter()
            .map(|c| c.rect)
            .reduce(TextRect::union)
        else {
            continue;
        };
        lines.push(TextLine {
            range: start..chars.len(),
            rect,
            frame,
        });
    }
    PageText::new(chars, lines)
}

fn group_lines(glyphs: Vec<RawGlyph>) -> Vec<Vec<Placed>> {
    let mut groups: Vec<Vec<Placed>> = Vec::new();
    let mut right_edge = f32::MIN;
    for glyph in glyphs {
        let uv = glyph.frame.to_uv(glyph.rect);
        let placed = Placed { glyph, uv };
        let joins = groups
            .last()
            .and_then(|group| group.last())
            .is_some_and(|previous| same_line(previous, right_edge, &placed));
        if joins {
            right_edge = right_edge.max(placed.uv.u1);
            if let Some(group) = groups.last_mut() {
                group.push(placed);
            }
        } else {
            right_edge = placed.uv.u1;
            groups.push(vec![placed]);
        }
    }
    groups
}

fn same_line(previous: &Placed, right_edge: f32, next: &Placed) -> bool {
    if previous.glyph.frame != next.glyph.frame {
        return false;
    }
    let overlap = previous.uv.v1.min(next.uv.v1) - previous.uv.v0.max(next.uv.v0);
    let smaller = previous.uv.height().min(next.uv.height());
    overlap >= LINE_OVERLAP * smaller && next.uv.u0 >= right_edge - next.glyph.em
}

fn emit_line(mut group: Vec<Placed>, chars: &mut Vec<TextChar>) {
    group.sort_by(|a, b| (a.uv.u0 + a.uv.u1).total_cmp(&(b.uv.u0 + b.uv.u1)));
    let line_start = chars.len();
    let frame = group[0].glyph.frame;
    let mut last: Option<(char, f32)> = None;
    for placed in &group {
        let letters = normalise(&placed.glyph.text);
        if letters.is_empty() {
            continue;
        }
        let span = placed.uv.u1 - placed.uv.u0;
        let share = span / letters.len() as f32;
        if !span.is_finite() || !share.is_finite() {
            continue;
        }
        for (index, ch) in letters.into_iter().enumerate() {
            let u0 = placed.uv.u0 + share * index as f32;
            let u1 = placed.uv.u0 + share * (index + 1) as f32;
            if !u0.is_finite() || !u1.is_finite() {
                continue;
            }
            let uv = UvRect {
                u0,
                u1,
                ..placed.uv
            };
            if ch == ' ' {
                if last.is_some_and(|(previous, _)| previous != ' ') {
                    chars.push(TextChar {
                        ch,
                        rect: frame.to_page(uv),
                    });
                    last = Some((ch, uv.u1));
                }
                continue;
            }
            if let Some((previous, edge)) = last
                && previous != ' '
                && uv.u0 - edge > WORD_GAP_EM * placed.glyph.em
                && !is_cjk(previous)
                && !is_cjk(ch)
            {
                chars.push(TextChar {
                    ch: ' ',
                    rect: frame.to_page(UvRect {
                        u0: edge,
                        u1: uv.u0,
                        ..uv
                    }),
                });
            }
            chars.push(TextChar {
                ch,
                rect: frame.to_page(uv),
            });
            last = Some((ch, uv.u1));
        }
    }
    if chars.len() > line_start && chars.last().is_some_and(|c| c.ch == ' ') {
        chars.pop();
    }
}

/// The characters of one glyph: ligatures expanded, every kind of white space
/// as a plain space, control characters and invisible hyphens dropped.
pub(super) fn normalise(text: &str) -> Vec<char> {
    let mut out = Vec::with_capacity(text.len());
    for ch in text.chars() {
        match ligature(ch) {
            Some(expansion) => out.extend(expansion.chars()),
            None if ch.is_whitespace() => out.push(' '),
            None if ch.is_control() || matches!(ch, '\u{00AD}' | '\u{200B}' | '\u{FEFF}') => {}
            None => out.push(ch),
        }
    }
    out
}

fn ligature(ch: char) -> Option<&'static str> {
    Some(match ch {
        '\u{FB00}' => "ff",
        '\u{FB01}' => "fi",
        '\u{FB02}' => "fl",
        '\u{FB03}' => "ffi",
        '\u{FB04}' => "ffl",
        '\u{FB05}' | '\u{FB06}' => "st",
        _ => return None,
    })
}

/// Scripts written without spaces between words.
pub(super) fn is_cjk(ch: char) -> bool {
    matches!(u32::from(ch),
        0x2E80..=0x9FFF | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFFEF | 0x20000..=0x2FFFF)
}

#[cfg(test)]
mod tests {
    use super::super::geometry::Frame;
    use super::*;

    fn glyph(text: &str, x: f32, y: f32, width: f32) -> RawGlyph {
        RawGlyph {
            text: text.to_owned(),
            rect: TextRect {
                x0: x,
                y0: y,
                x1: x + width,
                y1: y + 10.0,
            },
            frame: Frame::Right,
            em: 10.0,
        }
    }

    fn lines(page: &PageText) -> Vec<String> {
        page.lines()
            .iter()
            .map(|line| {
                page.chars()[line.range.clone()]
                    .iter()
                    .map(|c| c.ch)
                    .collect()
            })
            .collect()
    }

    #[test]
    fn ligatures_expand_and_share_the_box() {
        assert_eq!(normalise("\u{FB01}x"), ['f', 'i', 'x']);
        assert_eq!(normalise("\u{FB03}"), ['f', 'f', 'i']);
        let page = build(vec![glyph("\u{FB01}", 0.0, 0.0, 10.0)]);
        assert_eq!(lines(&page), ["fi"]);
        assert_eq!(page.chars()[0].rect.x1, 5.0);
        assert_eq!(page.chars()[1].rect.x0, 5.0);
    }

    #[test]
    fn gaps_become_spaces_but_touching_glyphs_do_not() {
        let page = build(vec![
            glyph("a", 0.0, 0.0, 5.0),
            glyph("b", 5.0, 0.0, 5.0),
            glyph("c", 12.0, 0.0, 5.0),
        ]);
        assert_eq!(lines(&page), ["ab c"]);
    }

    #[test]
    fn cjk_gets_no_spaces_and_mixed_text_keeps_its_own() {
        let page = build(vec![
            glyph("你", 0.0, 0.0, 10.0),
            glyph("好", 14.0, 0.0, 10.0),
            glyph("🙂", 30.0, 0.0, 10.0),
            glyph("a", 45.0, 0.0, 5.0),
        ]);
        assert_eq!(lines(&page), ["你好🙂 a"]);
    }

    #[test]
    fn lines_follow_stream_order_and_glyphs_sort_within_a_line() {
        let page = build(vec![
            glyph("b", 5.0, 0.0, 5.0),
            glyph("a", 0.0, 0.0, 5.0),
            glyph("c", 0.0, 20.0, 5.0),
        ]);
        assert_eq!(lines(&page), ["ab", "c"]);
    }

    #[test]
    fn real_spaces_are_kept_once_and_trimmed_at_the_ends() {
        let page = build(vec![
            glyph(" ", 0.0, 0.0, 3.0),
            glyph("a", 3.0, 0.0, 5.0),
            glyph(" ", 8.0, 0.0, 3.0),
            glyph("\u{A0}", 11.0, 0.0, 3.0),
            glyph("b", 14.0, 0.0, 5.0),
            glyph(" ", 19.0, 0.0, 3.0),
        ]);
        assert_eq!(lines(&page), ["a b"]);
    }
}
