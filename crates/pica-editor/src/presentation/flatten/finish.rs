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
    /// Computes the runs of the leaves `select` picks; the first leaf starts
    /// at the block start, each other leaf where the previous one ended, and
    /// the last one ends at the block end.
    pub(super) fn finish(
        mut self,
        block: &Range<BufferOffset>,
        select: &mut dyn FnMut(&[Leaf]) -> Vec<Range<usize>>,
    ) -> Vec<Leaf> {
        let tail = self.marker_spans(self.cursor..block.end);
        let count = self.pending.len();
        let mut leaves = Vec::with_capacity(count);
        let mut start = block.start;
        for (index, pending) in self.pending.iter().enumerate() {
            let end = if index + 1 == count {
                block.end.max(pending.content_range.end)
            } else {
                pending.content_range.end
            };
            leaves.push(Leaf {
                range: start..end,
                content_range: pending.content_range.clone(),
                kind: pending.kind.clone(),
                containers: pending.containers.clone(),
                runs: Vec::new(),
            });
            start = end;
        }
        let mut wanted = vec![false; count];
        for range in select(&leaves) {
            for flag in wanted.iter_mut().take(range.end).skip(range.start) {
                *flag = true;
            }
        }
        let mut tail = Some(tail);
        let last = count.checked_sub(1);
        let pending = std::mem::take(&mut self.pending);
        for (index, (leaf, pending)) in leaves.iter_mut().zip(pending).enumerate() {
            if !wanted.get(index).copied().unwrap_or(false) {
                continue;
            }
            let closing = if Some(index) == last {
                tail.take().unwrap_or_default()
            } else {
                Vec::new()
            };
            let folds: Vec<_> = self
                .map
                .folds_in(&leaf.range)
                .map(|fold| fold.range)
                .collect();
            leaf.runs = into_runs(&self.spans_of(pending, closing), &folds);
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
