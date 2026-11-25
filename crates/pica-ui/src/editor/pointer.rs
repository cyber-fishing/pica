//! What is under the mouse: the block, a task checkbox, a link.

use gpui::{App, Pixels, Point};
use pica_buffer::BufferOffset;
use pica_editor::{Container, ListMarker, present_block};

use super::EditorView;
use crate::canvas::{PlacedBlock, pick_span};
use crate::theme::Theme;

/// What the pointer is over.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct InlineHit {
    /// The checkbox of a task item, as its opening bracket's offset.
    pub checkbox: Option<BufferOffset>,
    /// The destination of the link under the pointer.
    pub link: Option<String>,
}

impl EditorView {
    /// The visible block under `position` with the position inside it:
    /// `(block, x, y)` relative to the block's text column origin.
    pub(crate) fn block_at(&self, position: Point<Pixels>) -> Option<(&PlacedBlock, f32, f32)> {
        let frame = self.prepared.as_ref()?;
        let x = f32::from(position.x - frame.bounds.origin.x) - frame.content_left;
        let y = f32::from(position.y - frame.bounds.origin.y) - frame.padding_top;
        let spans = frame
            .blocks
            .iter()
            .map(|block| (block.top, block.layout.height));
        let block = frame.blocks.get(pick_span(spans, y)?)?;
        Some((block, x, y - block.top))
    }

    /// The missing cell of a short table row under `position`, as the
    /// table's offset and the cell's `(row, column)`.
    pub(crate) fn missing_cell_at(
        &self,
        position: Point<Pixels>,
    ) -> Option<(BufferOffset, usize, usize)> {
        let (block, x, y) = self.block_at(position)?;
        let leaf = block.layout.leaf_at_y(y)?;
        let cell = leaf.grid.as_ref()?.cell_at(x, y)?;
        cell.missing.then(|| {
            (
                cell.text.range.start.absolute(block.origin),
                cell.row,
                cell.column,
            )
        })
    }

    /// Looks for a checkbox or link at `position`.
    pub(crate) fn inline_hit(&self, position: Point<Pixels>, cx: &App) -> InlineHit {
        let mut hit = InlineHit::default();
        let (Some((block, x, y)), Some(offset), Some(map)) = (
            self.block_at(position),
            self.offset_at_point(position, cx),
            self.map.as_ref(),
        ) else {
            return hit;
        };
        let Some(document) = self.model.read(cx).document(self.doc) else {
            return hit;
        };
        let Some(presentation) =
            present_block(document.text(), document.syntax(), map, block.index)
        else {
            return hit;
        };
        let unit = Theme::current(cx).container_indent;
        for (leaf, laid) in presentation.leaves.iter().zip(&block.layout.leaves) {
            let first_row = laid.rows.first().map_or(0.0, |row| row.line_height);
            let on_first_line = y >= laid.text_top && y < laid.text_top + first_row;
            for (level, container) in leaf.containers.iter().enumerate() {
                let Container::ListItem {
                    marker: ListMarker::Task { at, .. },
                    first: true,
                } = container
                else {
                    continue;
                };
                let gutter = (level as f32 * unit)..((level as f32 + 1.0) * unit);
                if on_first_line && gutter.contains(&x) {
                    hit.checkbox = Some(*at);
                }
            }
            for run in &leaf.runs {
                if let Some(link) = &run.link
                    && run.range.start <= offset
                    && offset < run.range.end
                {
                    hit.link = Some(link.destination.clone());
                }
            }
        }
        hit
    }
}
