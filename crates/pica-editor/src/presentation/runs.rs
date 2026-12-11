//! From styled spans to runs: removing folds and merging neighbours.

use std::ops::Range;

use pica_buffer::BufferOffset;

use super::types::Run;
use super::walk::Span;

/// Turns the `spans` of a leaf into runs.
///
/// Every fold is cut out, the last visible line ending (when the visible text
/// ends with one) is dropped, and neighbouring pieces with equal style and
/// link that touch in the buffer are merged, except line endings, which stay
/// runs of their own. `folds` must be sorted and non-overlapping.
pub(super) fn into_runs(spans: &[Span], folds: &[Range<BufferOffset>]) -> Vec<Run> {
    let mut pieces: Vec<(Range<BufferOffset>, &Span)> = Vec::new();
    let mut fold = 0;
    for span in spans {
        let mut start = span.range.start;
        loop {
            while folds.get(fold).is_some_and(|f| f.end <= start) {
                fold += 1;
            }
            match folds.get(fold) {
                Some(f) if f.start < span.range.end => {
                    if f.start > start {
                        pieces.push((start..f.start, span));
                    }
                    start = f.end;
                    if start >= span.range.end {
                        break;
                    }
                }
                _ => {
                    pieces.push((start..span.range.end, span));
                    break;
                }
            }
        }
    }
    if pieces.last().is_some_and(|(_, span)| span.line_ending) {
        pieces.pop();
    }
    let mut runs: Vec<Run> = Vec::with_capacity(pieces.len());
    let mut previous: Option<&Span> = None;
    for (range, span) in pieces {
        if let (Some(run), Some(before)) = (runs.last_mut(), previous)
            && run.range.end == range.start
            && !before.line_ending
            && !span.line_ending
            && before.footnote_node_start == span.footnote_node_start
            && run.style == span.style
            && run.class == span.class
            && run.link.as_ref() == span.link.as_deref()
        {
            run.range.end = range.end;
        } else {
            runs.push(Run {
                range,
                style: span.style,
                class: span.class,
                link: span.link.as_deref().cloned(),
            });
        }
        previous = Some(span);
    }
    runs
}
