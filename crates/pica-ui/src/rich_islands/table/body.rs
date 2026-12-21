//! A long table shares its document's vertical scroll. Keep the header, edit
//! target and selection anchor mounted even when the viewport starts far away.

use std::borrow::Cow;
use std::ops::Range;
use std::rc::Rc;

use pica_buffer::BufferOffset;
use pica_editor::TableOp;
use rune::{El, GridTrack, col};

use crate::layout_engine::DocumentStyleSheet;
use crate::rich_islands::{math::MathStore, media::MediaIslandStore};
use crate::theme::WorkbenchTheme;

use super::model::*;
use super::view::{ActiveCellDisplay, TableCallbacks, insert_row_bar};
use super::view_rows::build_row;

pub(super) const EAGER_ROWS: usize = 40;

pub(super) struct TableRows<S: 'static> {
    pub model: TableModel,
    pub widths: Vec<f32>,
    pub tracks: Vec<GridTrack>,
    pub merges: Vec<pica_workspace::CellMerge>,
    pub nowrap: Vec<bool>,
    pub active: Option<(usize, usize)>,
    pub preview: Option<TableOp>,
    pub theme: WorkbenchTheme,
    pub sheet: DocumentStyleSheet,
    pub math: Option<(MathStore, f32)>,
    pub media: Option<(MediaIslandStore, String)>,
    pub glossary: Option<Rc<pica_markdown::GlossaryIndex>>,
    pub selection: Option<Range<BufferOffset>>,
    pub callbacks: TableCallbacks<S>,
}

impl<S: 'static> TableRows<S> {
    pub fn append(self, mut grid: El, edit: Option<&ActiveCellDisplay>) -> El {
        let end = self.model.rows();
        if self.model.body.len() <= EAGER_ROWS {
            for idx in 1..end {
                grid = self.append_row(grid, idx, edit);
            }
            return grid;
        }
        let selected = self.selection.as_ref().and_then(|sel| {
            if sel.start < self.model.range.start || sel.start >= self.model.range.end {
                return None;
            }
            let index = self
                .model
                .cell_ranges
                .partition_point(|cells| cells.last().is_some_and(|cell| cell.end <= sel.start));
            Some(index)
        });
        let preview = match &self.preview {
            Some(TableOp::InsertRow { at }) => Some(*at),
            _ => None,
        };
        let mut anchors = [selected, self.active.map(|c| c.0), preview];
        anchors.sort_unstable();
        let rows = Rc::new(self);
        let mut start = 1;
        for index in anchors.into_iter().flatten() {
            if index < start || index >= end {
                continue;
            }
            grid = rows.append_range(grid, start..index);
            grid = rows.append_row(grid, index, edit);
            start = index + 1;
        }
        rows.append_range(grid, start..end)
    }

    fn append_row(&self, mut grid: El, idx: usize, edit: Option<&ActiveCellDisplay>) -> El {
        if matches!(self.preview, Some(TableOp::InsertRow { at }) if at == idx) {
            grid = grid.child(insert_row_bar(self.model.element_key(), idx, self.theme));
        }
        grid.child(build_row(self, idx, edit, None, false))
    }

    fn append_range(self: &Rc<Self>, mut grid: El, range: Range<usize>) -> El {
        if range.len() <= 6 {
            for index in range {
                grid = self.append_row(grid, index, None);
            }
            return grid;
        }
        let start = range.start;
        let rows = Rc::clone(self);
        let key = self.model.element_key().to_owned();
        let estimate = (self.sheet.table_body_font.line_px()
            + self.sheet.table.padding_y.max(5.0) * 2.0)
            .max(32.0)
            + self.sheet.table.border_bottom.max(0.0);
        grid.child(
            col()
                .key(format!("{key}-body-{start}"))
                .w_full()
                .motion(rune::Spring::NONE)
                .growth(rune::GrowthSpec {
                    spring: rune::Spring::NONE,
                    ..rune::GrowthSpec::default()
                })
                .whole_rows()
                .virtual_overscan(0.45, 0.2)
                .virtual_rows_version((&key, start))
                .virtual_rows_append_only()
                .virtual_rows(
                    range.len(),
                    estimate,
                    move |_: &S, offset| Cow::Owned(format!("{key}-row-{}", start + offset)),
                    move |_: &S, offset| build_row(&rows, start + offset, None, None, false),
                ),
        )
    }
}
