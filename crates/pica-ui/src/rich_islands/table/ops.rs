//! Table menu state, action catalog, structural rewrite dispatch, and cell navigation.

use std::ops::Range;

use pica_buffer::{BufferOffset, SelectionSet, TextSource, UndoPolicy};
use pica_editor::{
    ColumnAlignment, DocumentChange, DocumentSession, PaneId, PaneState, ProjectionPolicy,
    SessionError, TableError, TableMove, TableNavPolicy, TableNavigation, TableOp, TableView,
    table_rewrite,
};

use crate::i18n::tr;

use super::model::*;

/// Transient UI state for one window's interactive table actions menu and preview overlay.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TableMenuState {
    /// Whether the anchored `rune_kit::Menu` is currently open.
    pub open: bool,
    /// Source byte range of the table the menu / active cell belongs to.
    pub table_range: Option<Range<BufferOffset>>,
    /// Currently hovered or focused [`TableOp`] driving the live geometric preview.
    pub hovered_op: Option<TableOp>,
    /// Active `(row, column)` cell (`0` = header row).
    pub active_cell: Option<(usize, usize)>,
}

impl TableMenuState {
    /// Creates a closed, unfocused table menu state.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Whether the menu is currently open for `range`.
    #[must_use]
    pub(crate) fn is_open_for(&self, range: &Range<BufferOffset>) -> bool {
        self.open && self.table_range.as_ref() == Some(range)
    }

    /// Active `(row, column)` cell when anchored to `range`.
    #[must_use]
    pub(crate) fn active_cell_for(&self, range: &Range<BufferOffset>) -> Option<(usize, usize)> {
        (self.table_range.as_ref() == Some(range))
            .then_some(self.active_cell)
            .flatten()
    }

    /// Currently previewed [`TableOp`] when the menu is open for `range`.
    #[must_use]
    pub(crate) fn hovered_op_for(&self, range: &Range<BufferOffset>) -> Option<&TableOp> {
        self.is_open_for(range)
            .then_some(self.hovered_op.as_ref())
            .flatten()
    }

    /// Opens the menu anchored to `range` with `cell` as the reference cell.
    pub(crate) fn open_for(&mut self, range: Range<BufferOffset>, cell: (usize, usize)) {
        self.open = true;
        self.table_range = Some(range);
        self.active_cell = Some(cell);
        self.hovered_op = None;
    }

    /// Toggles the menu for `range` at `cell`.
    pub(crate) fn toggle_for(&mut self, range: Range<BufferOffset>, cell: (usize, usize)) {
        if self.is_open_for(&range) {
            self.close();
        } else {
            self.open_for(range, cell);
        }
    }

    /// Focuses `cell` inside `range` without opening the menu.
    #[cfg(test)]
    pub(crate) fn set_active_cell(&mut self, range: Range<BufferOffset>, cell: (usize, usize)) {
        let same_table = self.table_range.as_ref() == Some(&range);
        self.table_range = Some(range);
        self.active_cell = Some(cell);
        if !same_table {
            self.open = false;
            self.hovered_op = None;
        }
    }

    /// Updates the hovered/focused preview operation.
    #[cfg(test)]
    pub(crate) fn set_hovered(&mut self, op: Option<TableOp>) {
        self.hovered_op = op;
    }

    /// Closes the menu and clears any hovered preview operation.
    pub(crate) fn close(&mut self) {
        self.open = false;
        self.hovered_op = None;
    }

    /// Synchronizes active table/cell tracking with `pane`'s primary caret.
    pub(crate) fn sync_from_pane(&mut self, document: &DocumentSession, pane: &PaneState) {
        if pane.projection().is_read_only() || !pane.projection().is_rendered() {
            self.table_range = None;
            self.active_cell = None;
            self.close();
            return;
        }
        let primary = pane.selections().primary();
        if primary.anchor != primary.head {
            self.close();
            return;
        }
        let Some(table) = TableView::at(document.syntax(), primary.head) else {
            self.table_range = None;
            self.active_cell = None;
            self.close();
            return;
        };
        let Some(cell) = table.cell_at(primary.head) else {
            self.close();
            return;
        };
        let range = table.range();
        if self.table_range.as_ref() != Some(&range) {
            self.open = false;
            self.hovered_op = None;
        }
        self.table_range = Some(range);
        self.active_cell = Some(cell);
    }
}

/// One action entry in the 10-item table operations menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TableActionItem {
    /// Optional section header preceding this item (`Rows`, `Columns`, `Column Alignment`).
    pub section: Option<String>,
    /// Localized label (including disabled explanation when guarded).
    pub label: String,
    /// Structural operation executed when picked.
    pub op: TableOp,
    /// Whether the operation is valid for the reference cell.
    pub enabled: bool,
    /// Whether this alignment item matches the current column alignment.
    pub checked: bool,
    /// Whether this item is destructive (`Delete Row` / `Delete Column`).
    pub danger: bool,
}

/// Builds all 10 [`TableOp`] menu entries for `(row, column)` with header and
/// last-column disable guards.
#[must_use]
pub(crate) fn table_action_items(
    row: usize,
    column: usize,
    schema_columns: usize,
    alignment: ColumnAlignment,
) -> [TableActionItem; 10] {
    let valid_col = column < schema_columns;
    let align_item =
        |target: ColumnAlignment, key: &str, section: Option<String>| TableActionItem {
            section,
            label: tr(key),
            op: TableOp::SetAlignment {
                column,
                alignment: target,
            },
            enabled: valid_col,
            checked: valid_col && alignment == target,
            danger: false,
        };

    [
        TableActionItem {
            section: Some(tr("table.rows")),
            label: tr(if row == 0 {
                "table.insert_row_above_header_disabled"
            } else {
                "table.insert_row_above"
            }),
            op: TableOp::InsertRow { at: row },
            enabled: row != 0,
            checked: false,
            danger: false,
        },
        TableActionItem {
            section: None,
            label: tr("table.insert_row"),
            op: TableOp::InsertRow { at: row + 1 },
            enabled: true,
            checked: false,
            danger: false,
        },
        TableActionItem {
            section: None,
            label: tr(if row == 0 {
                "table.delete_row_header_disabled"
            } else {
                "table.delete_row"
            }),
            op: TableOp::DeleteRow { row },
            enabled: row != 0,
            checked: false,
            danger: true,
        },
        TableActionItem {
            section: Some(tr("table.columns")),
            label: tr("table.insert_column_left"),
            op: TableOp::InsertColumn { at: column },
            enabled: valid_col,
            checked: false,
            danger: false,
        },
        TableActionItem {
            section: None,
            label: tr("table.insert_column"),
            op: TableOp::InsertColumn { at: column + 1 },
            enabled: valid_col,
            checked: false,
            danger: false,
        },
        TableActionItem {
            section: None,
            label: tr(if schema_columns <= 1 {
                "table.delete_column_last_disabled"
            } else {
                "table.delete_column"
            }),
            op: TableOp::DeleteColumn { column },
            enabled: valid_col && schema_columns > 1,
            checked: false,
            danger: true,
        },
        align_item(
            ColumnAlignment::None,
            "table.align_default",
            Some(tr("table.alignment")),
        ),
        align_item(ColumnAlignment::Left, "table.align_left", None),
        align_item(ColumnAlignment::Center, "table.align_center", None),
        align_item(ColumnAlignment::Right, "table.align_right", None),
    ]
}

/// Applies `op` to the table containing `pane`'s primary caret as a single undoable
/// boundary transaction on `document`.
#[cfg(test)]
pub(crate) fn apply_table_op(
    document: &mut DocumentSession,
    pane: PaneId,
    op: &TableOp,
) -> Result<DocumentChange, TableApplyError> {
    let head = document
        .pane(pane)
        .ok_or(TableApplyError::UnknownPane(pane))?
        .selections()
        .primary()
        .head;
    apply_table_op_at(document, pane, head, op)
}

/// Applies `op` to the table containing `table_offset` and commits it through `pane`.
pub(crate) fn apply_table_op_at(
    document: &mut DocumentSession,
    pane: PaneId,
    table_offset: BufferOffset,
    op: &TableOp,
) -> Result<DocumentChange, TableApplyError> {
    if document.pane(pane).is_none() {
        return Err(TableApplyError::UnknownPane(pane));
    }
    let table = TableView::at(document.syntax(), table_offset)
        .ok_or(TableApplyError::Table(TableError::NotATable))?;
    let tx = table_rewrite(document.text(), document.syntax(), &table, op)?
        .with_undo_policy(UndoPolicy::Boundary);
    let revision = document.revision();
    let change = document.commit(
        Some(pane),
        &tx,
        Some(revision),
        crate::state::monotonic_now_timestamp(),
    )?;
    document.break_undo_step();
    Ok(change)
}

/// Moves `pane`'s caret into cell `(row, column)` of the table at `table_start`
/// via [`TableNavPolicy::enter_cell`], committing a fill transaction when targeting
/// an omitted cell in a ragged short row.
pub(crate) fn enter_table_cell(
    document: &mut DocumentSession,
    pane: PaneId,
    table_start: BufferOffset,
    row: usize,
    column: usize,
) -> Result<bool, SessionError> {
    if document.pane(pane).is_none() {
        return Err(SessionError::UnknownPane(pane));
    }
    let Some(target) =
        TableNavPolicy::enter_cell(document.text(), document.syntax(), table_start, row, column)
    else {
        return Ok(false);
    };
    apply_table_move(document, pane, target)?;
    Ok(true)
}

/// Resolves one cell navigation key (`Tab`, `Shift+Tab`, `Up`, `Down`) at `pane`'s
/// caret via [`TableNavPolicy::resolve`].
///
/// Vertical (`Up` / `Down`) 2D table navigation is restricted strictly to editable
/// [`ProjectionPolicy::LiveWysiwyg`] panes so Raw Source keeps plain visual-line
/// motion without mutating ragged tables, and read-only panes never mutate.
pub(crate) fn navigate_table(
    document: &mut DocumentSession,
    pane: PaneId,
    direction: TableNavigation,
) -> Result<bool, SessionError> {
    let Some(pane_state) = document.pane(pane) else {
        return Err(SessionError::UnknownPane(pane));
    };
    let projection = pane_state.projection();
    if projection.is_read_only() || pane_state.marked_range().is_some() {
        return Ok(false);
    }
    if matches!(direction, TableNavigation::Above | TableNavigation::Below)
        && projection != ProjectionPolicy::LiveWysiwyg
    {
        return Ok(false);
    }
    let primary = pane_state.selections().primary();
    if pane_state.selections().selections().len() != 1 || primary.anchor != primary.head {
        return Ok(false);
    }
    let Some(target) =
        TableNavPolicy::resolve(document.text(), document.syntax(), primary.head, direction)
    else {
        return Ok(false);
    };
    if matches!(target, TableMove::Caret(dest) if dest == primary.head) {
        return Ok(false);
    }
    apply_table_move(document, pane, target)?;
    Ok(true)
}

/// Tactile `Tab` / `Shift+Tab` inside a Live 2D table: pressing `Tab` in the
/// bottom-right cell appends a fresh blank row and lands the caret in its first
/// cell; every other cell delegates to [`navigate_table`].
pub(crate) fn table_tab_or_append_row(
    document: &mut DocumentSession,
    pane: PaneId,
    shift: bool,
) -> Result<bool, SessionError> {
    if !shift
        && let Some(pane_state) = document.pane(pane)
        && pane_state.selections().selections().len() == 1
        && pane_state.selections().primary().is_empty()
    {
        let head = pane_state.selections().primary().head;
        if let Some(table) = TableView::at(document.syntax(), head)
            && let Some((row, col)) = table.cell_at(head)
        {
            let total_rows = table.body_row_count() + 1;
            let cols = table.display_column_count();
            if cols > 0 && row + 1 == total_rows && col + 1 == cols {
                let table_start = table.range().start;
                if apply_table_op_at(
                    document,
                    pane,
                    table_start,
                    &TableOp::InsertRow { at: total_rows },
                )
                .is_ok()
                {
                    let _ = enter_table_cell(document, pane, table_start, total_rows, 0);
                    return Ok(true);
                }
            }
        }
    }
    let dir = if shift {
        TableNavigation::Previous
    } else {
        TableNavigation::Next
    };
    navigate_table(document, pane, dir)
}

/// Tactile `Enter` inside a Live 2D table cell: moves to the cell directly below,
/// appends a new blank row when pressing `Enter` on a non-empty last row, or exits
/// cleanly after the table when the last body row is already blank.
pub(crate) fn table_enter_row(
    document: &mut DocumentSession,
    pane: PaneId,
) -> Result<bool, SessionError> {
    let Some(pane_state) = document.pane(pane) else {
        return Err(SessionError::UnknownPane(pane));
    };
    let primary = pane_state.selections().primary();
    if pane_state.selections().selections().len() != 1 || !primary.is_empty() {
        return Ok(false);
    }
    let head = primary.head;
    let Some(table) = TableView::at(document.syntax(), head) else {
        return Ok(false);
    };
    let Some((row, col)) = table.cell_at(head) else {
        return Ok(false);
    };
    let total_rows = table.body_row_count() + 1;
    let table_start = table.range().start;
    if row + 1 < total_rows {
        return enter_table_cell(document, pane, table_start, row + 1, col);
    }
    let cols = table.display_column_count();
    let last_row_empty = row > 0
        && (0..cols).all(|c| {
            table
                .cell_range(row, c)
                .is_none_or(|r| document.text().slice(r).trim().is_empty())
        });
    if last_row_empty {
        let after_table = table.range().end;
        if let Some(state) = document.pane_mut(pane) {
            state.set_selections(SelectionSet::caret(after_table));
        }
        return Ok(true);
    }
    if apply_table_op_at(
        document,
        pane,
        table_start,
        &TableOp::InsertRow { at: total_rows },
    )
    .is_ok()
    {
        let _ = enter_table_cell(document, pane, table_start, total_rows, 0);
        return Ok(true);
    }
    Ok(false)
}

pub(super) fn apply_table_move(
    document: &mut DocumentSession,
    pane: PaneId,
    target: TableMove,
) -> Result<(), SessionError> {
    match target {
        TableMove::Caret(offset) => {
            if let Some(state) = document.pane_mut(pane) {
                state.set_selections(SelectionSet::caret(offset));
            }
            document.break_undo_step();
        }
        TableMove::Fill(tx) => {
            let tx = tx.with_undo_policy(UndoPolicy::Boundary);
            let revision = document.revision();
            let _ = document.commit(
                Some(pane),
                &tx,
                Some(revision),
                crate::state::monotonic_now_timestamp(),
            )?;
            document.break_undo_step();
        }
    }
    Ok(())
}
