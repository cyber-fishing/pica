//! Inline formulas as replaced boxes in a line of text.
//!
//! The shaper only knows characters, so a formula is hosted by a *placeholder*:
//! a run of `.` characters wide enough for the image, painted fully
//! transparent. `.` is a word character, so the shaper never wraps inside the
//! run, and the placeholder is one piece of the text map: the caret skips the
//! whole `$...$` in the buffer as one unit. The image is painted over the
//! reserved room afterwards.

use std::borrow::Cow;
use std::ops::Range;
use std::sync::Arc;

use gpui::Hsla;
use pica_buffer::{BufferOffset, Rope, TextSource};
use pica_editor::{Leaf, Run, RunStyle};

use super::source::{inline_formulas, touched};
use super::store::{MathImage, MathKey};
use super::{MathContext, Slot};
use crate::canvas::{BlockOffset, ShapedIndex};
use crate::canvas::{LeafText, MathDep};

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
        let slot = cx.store.lookup(&key);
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
    /// Reserves room for each formula; `unit` is the advance of one
    /// placeholder character in logical pixels.
    #[must_use]
    pub fn new(inner: &'a Rope, formulas: &[Formula], unit: f32) -> Self {
        let pieces = formulas
            .iter()
            .map(|formula| {
                let count = (formula.image.width / unit.max(0.5)).ceil();
                let count = (count as usize).clamp(1, MAX_PLACEHOLDER);
                (formula.buffer.clone(), ".".repeat(count))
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
