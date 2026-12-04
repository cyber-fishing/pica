//! Inline formulas as replaced boxes in a line of text.
//!
//! The shaper only knows characters, so a formula is hosted by a *placeholder*:
//! a run of `.` characters wide enough for the image, painted fully
//! transparent. `.` is a word character, so the shaper never wraps inside the
//! run. The whole replacement is an atomic text-map segment: its source end
//! maps to the placeholder end even when the placeholder is longer than the
//! `$...$` source. The caret skips the formula as one unit, and the image is
//! painted over the reserved room after the text.

use std::borrow::Cow;
use std::ops::Range;
use std::sync::Arc;

use gpui::Hsla;
use pica_buffer::{BufferOffset, Rope, TextSource};
use pica_editor::{Leaf, Run, RunStyle};

use super::source::inline_formulas;
use super::store::{MathImage, MathKey};
use super::{MathContext, Slot};
use crate::canvas::{BlockOffset, ShapedIndex};
use crate::canvas::{LeafText, MathDep};
use crate::reveal::touched;

/// The word character used to reserve an atomic box without internal wraps.
pub(crate) const PLACEHOLDER: char = '.';

/// The most placeholder characters one formula may take.
const MAX_PLACEHOLDER: usize = 512;

/// A formula that will be drawn instead of its source.
#[derive(Clone)]
pub struct Formula {
    /// The runs of the leaf the formula replaces.
    pub runs: Range<usize>,
    /// The buffer range of the whole `$...$`.
    pub buffer: Range<BufferOffset>,
    /// The typeset image.
    pub image: Arc<MathImage>,
}

/// A formula's room in the shaped text of a leaf.
pub struct Placeholder {
    /// The shaped bytes reserved for the formula.
    pub range: Range<ShapedIndex>,
    /// The typeset image.
    pub image: Arc<MathImage>,
}

impl Placeholder {
    /// The line height a line with this formula on it needs so the image fits
    /// above and below the text baseline, given the ascent and descent of the
    /// text (the shaper centres text of `ascent + descent` in the line).
    #[must_use]
    pub fn line_height_for(&self, ascent: f32, descent: f32) -> f32 {
        let (above, below) = (self.image.baseline, self.image.height - self.image.baseline);
        (2.0 * above - ascent + descent)
            .max(ascent - descent + 2.0 * below)
            .ceil()
    }
}

/// Finds the formulas of `leaf` to draw as images and records what the layout
/// assumed about every formula in `deps`. Formulas whose source is revealed,
/// still rendering, broken, linked or spread over lines stay as source.
pub fn plan(
    cx: &MathContext<'_>,
    text: &Rope,
    origin: BufferOffset,
    leaf: &Leaf,
    (font_size, color): (f32, Hsla),
    deps: &mut Vec<MathDep>,
) -> Vec<Formula> {
    let Some(store) = cx.store else {
        return Vec::new();
    };
    let mut formulas = Vec::new();
    for found in inline_formulas(text, &leaf.runs) {
        let linked = leaf
            .runs
            .get(found.runs.clone())
            .is_some_and(|runs| runs.iter().any(|run| run.link.is_some()));
        let source = text.slice(found.body.clone());
        if linked || source.trim().is_empty() {
            continue;
        }
        let key = MathKey::new(&source, found.display, font_size, color, cx.scale);
        let revealed = touched(cx.reveal, &found.range);
        let slot = store.lookup(&key);
        deps.push(MathDep {
            range: BlockOffset::relative(origin, found.range.start)
                ..BlockOffset::relative(origin, found.range.end),
            revealed,
            key,
            pending: matches!(slot, Slot::Pending),
        });
        if let (false, Slot::Ready(image)) = (revealed, slot) {
            formulas.push(Formula {
                runs: found.runs,
                buffer: found.range,
                image,
            });
        }
    }
    formulas
}

/// `runs` with every formula's runs replaced by one plain run over the
/// formula's whole range.
#[must_use]
pub fn replace_runs(runs: &[Run], formulas: &[Formula]) -> Vec<Run> {
    let mut out = Vec::with_capacity(runs.len());
    let mut at = 0;
    for formula in formulas {
        out.extend(
            runs.get(at..formula.runs.start)
                .unwrap_or_default()
                .iter()
                .cloned(),
        );
        out.push(Run {
            range: formula.buffer.clone(),
            style: RunStyle::empty(),
            class: pica_editor::TokenClass::Text,
            link: None,
        });
        at = formula.runs.end;
    }
    out.extend(runs.get(at..).unwrap_or_default().iter().cloned());
    out
}

/// The text of a document in which each formula's range reads as its
/// placeholder.
pub struct Substituted<'a> {
    inner: &'a Rope,
    pieces: Vec<(Range<BufferOffset>, String)>,
}

impl<'a> Substituted<'a> {
    /// Reserves room for each formula and its horizontal padding; `unit` is
    /// the advance of one placeholder character in logical pixels.
    #[must_use]
    pub fn new(inner: &'a Rope, formulas: &[Formula], unit: f32, padding_x: f32) -> Self {
        let pieces = formulas
            .iter()
            .map(|formula| {
                let width = formula.image.width + 2.0 * padding_x.max(0.0);
                let count = (width / unit.max(0.5)).ceil();
                let count = (count as usize).clamp(1, MAX_PLACEHOLDER);
                (
                    formula.buffer.clone(),
                    PLACEHOLDER.to_string().repeat(count),
                )
            })
            .collect();
        Self { inner, pieces }
    }
}

impl TextSource for Substituted<'_> {
    fn len(&self) -> usize {
        self.inner.len()
    }

    fn chunk_at(&self, offset: BufferOffset) -> &str {
        self.inner.chunk_at(offset)
    }

    fn slice(&self, range: Range<BufferOffset>) -> Cow<'_, str> {
        match self.pieces.iter().find(|(whole, _)| *whole == range) {
            Some((_, placeholder)) => Cow::Borrowed(placeholder.as_str()),
            None => self.inner.slice(range),
        }
    }
}

/// Where each formula's room is in `shaped`.
#[must_use]
pub fn placeholders(
    shaped: &LeafText,
    origin: BufferOffset,
    formulas: &[Formula],
) -> Vec<Placeholder> {
    formulas
        .iter()
        .map(|formula| Placeholder {
            range: shaped
                .map
                .to_shaped(BlockOffset::relative(origin, formula.buffer.start))
                ..shaped
                    .map
                    .to_shaped(BlockOffset::relative(origin, formula.buffer.end)),
            image: Arc::clone(&formula.image),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use gpui::RenderImage;
    use image::{Frame, RgbaImage};
    use pica_editor::{DisplayMap, ProjectionPolicy, present_block};
    use pica_markdown::{DialectFlags, SyntaxTree};

    use super::*;

    fn formula(found: &super::super::source::InlineMath) -> Formula {
        let image = Arc::new(MathImage {
            image: Arc::new(RenderImage::new(vec![Frame::new(RgbaImage::new(1, 1))])),
            width: 30.0,
            height: 16.0,
            baseline: 12.0,
            cost: 4,
        });
        Formula {
            runs: found.runs.clone(),
            buffer: found.range.clone(),
            image,
        }
    }

    #[test]
    fn cjk_adjacent_formulas_have_exactly_matching_placeholder_spans() {
        let text = Rope::from(
            "数字 3 先成为 $F.val=3$，得到$3\\times5=15$，再计算$15+4=19$，得到 $E.val=19$，最后 $L.val=19$。🙂\n",
        );
        let tree = SyntaxTree::parse(&text, DialectFlags::pica());
        let map = DisplayMap::build(&text, &tree, ProjectionPolicy::LiveWysiwyg, &[], None);
        let block = present_block(&text, &tree, &map, 0).expect("paragraph");
        let leaf = &block.leaves[0];
        let formulas: Vec<_> = inline_formulas(&text, &leaf.runs)
            .iter()
            .map(formula)
            .collect();
        assert_eq!(formulas.len(), 5);
        let runs = replace_runs(&leaf.runs, &formulas);
        let source = Substituted::new(&text, &formulas, 5.0, 3.0);
        let shaped = LeafText::build(
            &source,
            BufferOffset::ZERO,
            leaf.content_range.start,
            &runs,
            None,
        );
        let rooms = placeholders(&shaped, BufferOffset::ZERO, &formulas);
        for room in &rooms {
            let text = &shaped.text[room.range.start.get()..room.range.end.get()];
            assert_eq!(text.len(), 8, "30px image + 2 * 3px padding at 5px/unit");
            assert!(text.chars().all(|ch| ch == PLACEHOLDER), "{text:?}");
            assert!(
                shaped.spans.iter().any(|span| span.range == room.range),
                "placeholder {:?} has no exact style span in {:?}",
                room.range,
                shaped.spans
            );
        }
    }
}
