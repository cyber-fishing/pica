//! Turning the recorded leaves into [`Leaf`]s with runs.

use std::ops::Range;

use pica_buffer::BufferOffset;
use pica_markdown::RedElement;

use super::{Body, Flattener, Pending};
use crate::FoldSource;
use crate::presentation::runs::into_runs;
use crate::presentation::types::Leaf;
use crate::presentation::walk::{Span, Walk};

impl<F: FoldSource> Flattener<'_, F> {
    /// Computes the runs of every recorded leaf; the first leaf starts at the
    /// block start, each other leaf where the previous one ended, and the last
    /// one ends at the block end.
    pub(super) fn finish(mut self, block: &Range<BufferOffset>) -> Vec<Leaf> {
        let mut tail = Some(self.marker_spans(self.cursor..block.end));
        let count = self.pending.len();
        let last = count.checked_sub(1);
        let pending = std::mem::take(&mut self.pending);
        let mut leaves = Vec::with_capacity(count);
        let mut start = block.start;
        for (index, pending) in pending.into_iter().enumerate() {
            let end = if Some(index) == last {
                block.end.max(pending.content_range.end)
            } else {
                pending.content_range.end
            };
            let range = start..end;
            let closing = if Some(index) == last {
                tail.take().unwrap_or_default()
            } else {
                Vec::new()
            };
            let folds: Vec<_> = self.map.folds_in(&range).map(|fold| fold.range).collect();
            let content_range = pending.content_range.clone();
            let kind = pending.kind.clone();
            let containers = pending.containers.clone();
            let runs = into_runs(&self.spans_of(pending, closing), &folds);
            leaves.push(Leaf {
                range,
                content_range,
                kind,
                containers,
                runs,
            });
            start = end;
        }
        leaves
    }

    /// Every span of a leaf, in order: its leading markers, its own content
    /// and, for the last leaf of the block, the markers after it.
    fn spans_of(&self, pending: Pending, closing: Vec<Span>) -> Vec<Span> {
        let mut spans = self.marker_spans(pending.lead);
        match pending.body {
            Body::Spans(own) => spans.extend(own),
            Body::Node {
                node,
                base,
                resolve_inline,
            } => {
                let walk = Walk {
                    text: self.text,
                    syntax: self.syntax,
                    base,
                    resolve_inline,
                };
                spans.extend(walk.spans(vec![RedElement::Node(node)]));
            }
        }
        spans.extend(closing);
        spans
    }
}
