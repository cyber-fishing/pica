//! Interactive CST-backed 2D GFM table island renderer, anchored actions menu,
//! live geometric operation previews, and pure `pica-editor` table mutations.
//!
//! Every cell text, alignment, and source range comes exclusively from
//! [`pica_editor::TableView`] and projected `Run`s; this module never re-parses
//! Markdown and never stores editable table text outside `DocumentSession`.

use std::ops::Range;
use std::rc::Rc;

use pica_buffer::{BufferOffset, Revision, Rope, SelectionSet, TextSource, UndoPolicy};
use pica_editor::{
    ColumnAlignment, DocumentChange, DocumentSession, Leaf, LeafKind, PaneId, PaneState,
    ProjectionPolicy, Run, RunStyle, SessionError, TableError, TableMove, TableNavPolicy,
    TableNavigation, TableOp, TableView, table_rewrite,
};
use pica_markdown::SyntaxTree;
use rune::{
    Align, Color, El, GridTrack, InlineBox, Side, Span, TextHighlight, TextStyle, Tx, col, el,
    icon, row, spacer, text,
};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Menu, Placement};

use crate::i18n::tr;
use crate::layout_engine::DocumentStyleSheet;
use crate::rich_islands::math::{MathStore, inline_math_box_sized, inline_math_spans};
use crate::theme::{WorkbenchTheme, focus_color};

/// Thickness in logical points of the geometric insertion preview bar.
const INSERT_PREVIEW_BAR_PT: f32 = 3.0;

/// Why applying a [`TableOp`] to a [`DocumentSession`] failed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum TableApplyError {
    /// The requested pane does not exist on the document session.
    #[error("unknown pane {0:?}")]
    UnknownPane(PaneId),
    /// The table rewrite was rejected by `pica-editor`.
    #[error(transparent)]
    Table(#[from] TableError),
    /// The session rejected the transaction (revision conflict or edit bounds).
    #[error(transparent)]
    Session(#[from] SessionError),
}

/// Lightweight styled span inside a projected read-only table cell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CellRunSpan {
    /// UTF-8 byte range inside the cell's projected text.
    pub range: Range<usize>,
    /// Inline Markdown presentation style (`STRONG`, `EMPHASIS`, `CODE`, `LINK`, `STRIKETHROUGH`).
    pub style: RunStyle,
}

/// Inline LaTeX math span (`$...$` / `$$...$$`) inside a projected read-only table cell,
/// extracted strictly from `pica-editor` CST runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CellMathSpan {
    /// UTF-8 byte range inside the cell's projected text.
    pub range: Range<usize>,
    /// Trimmed LaTeX body source.
    pub source: String,
}

/// Optional math rendering context passed into [`table_island_view_with_edit`].
#[derive(Clone, Copy)]
pub(crate) struct TableMathContext<'a> {
    /// Shared asynchronous RaTeX math raster store.
    pub store: &'a MathStore,
    /// Window display scale factor (`tx.scale()`).
    pub scale: f32,
}

/// Read-only 2D projection of one CST `Table` leaf at a single document revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TableModel {
    /// Session revision this model was built from.
    pub revision: Revision,
    /// Exact source byte range covering the entire table node.
    pub range: Range<BufferOffset>,
    /// Projected header cell strings, padded to [`Self::columns`].
    pub header: Vec<String>,
    /// Inline styles for each header cell, aligned with [`Self::header`].
    pub header_spans: Vec<Vec<CellRunSpan>>,
    /// Inline LaTeX math spans for each header cell, aligned with [`Self::header`].
    pub header_math: Vec<Vec<CellMathSpan>>,
    /// Projected body cell strings row-by-row, each padded to [`Self::columns`].
    pub body: Vec<Vec<String>>,
    /// Inline styles for each body cell, aligned with [`Self::body`].
    pub body_spans: Vec<Vec<Vec<CellRunSpan>>>,
    /// Inline LaTeX math spans for each body cell, aligned with [`Self::body`].
    pub body_math: Vec<Vec<Vec<CellMathSpan>>>,
    /// Column alignments parsed from the delimiter row.
    pub alignments: Vec<ColumnAlignment>,
    /// Number of displayed columns (widest row across header and body).
    pub columns: usize,
    /// Number of GFM schema columns (header cell count, used to validate [`TableOp`]s).
    pub schema_columns: usize,
    /// Exact content ranges for each `(row, column)` cell (`0` = header, `1..` = body).
    pub cell_ranges: Vec<Vec<Option<Range<BufferOffset>>>>,
}

impl TableModel {
    /// Builds a [`TableModel`] from a `Table` presentation leaf.
    #[must_use]
    pub(crate) fn from_leaf(
        rope: &Rope,
        syntax: &SyntaxTree,
        leaf: &Leaf,
        revision: Revision,
    ) -> Option<Self> {
        if !matches!(leaf.kind, LeafKind::Table) {
            return None;
        }
        let table = TableView::at(syntax, leaf.content_range.start)?;
        Some(Self::from_table(rope, &table, &leaf.runs, revision))
    }

    /// Builds a [`TableModel`] directly from a [`TableView`] and its projected `runs`.
    #[must_use]
    pub(crate) fn from_table(
        rope: &Rope,
        table: &TableView,
        runs: &[Run],
        revision: Revision,
    ) -> Self {
        let columns = table.display_column_count();
        let schema_columns = table.column_count();
        let table_math_spans = inline_math_spans(rope, runs);
        let cell_rich = |row_idx: usize, col_idx: usize| {
            table.cell_range(row_idx, col_idx).map_or_else(
                || (String::new(), Vec::new(), Vec::new()),
                |content| projected_cell_rich(rope, runs, &table_math_spans, &content),
            )
        };
        let mut header = Vec::with_capacity(columns);
        let mut header_spans = Vec::with_capacity(columns);
        let mut header_math = Vec::with_capacity(columns);
        for col in 0..columns {
            let (txt, sp, math) = cell_rich(0, col);
            header.push(txt);
            header_spans.push(sp);
            header_math.push(math);
        }
        let body_count = table.body_row_count();
        let mut body = Vec::with_capacity(body_count);
        let mut body_spans = Vec::with_capacity(body_count);
        let mut body_math = Vec::with_capacity(body_count);
        for r in 1..=body_count {
            let mut row_texts = Vec::with_capacity(columns);
            let mut row_spans = Vec::with_capacity(columns);
            let mut row_math = Vec::with_capacity(columns);
            for c in 0..columns {
                let (txt, sp, math) = cell_rich(r, c);
                row_texts.push(txt);
                row_spans.push(sp);
                row_math.push(math);
            }
            body.push(row_texts);
            body_spans.push(row_spans);
            body_math.push(row_math);
        }
        let cell_ranges: Vec<Vec<Option<Range<BufferOffset>>>> = (0..=body_count)
            .map(|r| (0..columns).map(|c| table.cell_range(r, c)).collect())
            .collect();
        Self {
            revision,
            range: table.range(),
            header,
            header_spans,
            header_math,
            body,
            body_spans,
            body_math,
            alignments: table.alignments().to_vec(),
            columns,
            schema_columns,
            cell_ranges,
        }
    }

    /// Total rendered rows including the header row.
    #[must_use]
    pub(crate) fn rows(&self) -> usize {
        1 + self.body.len()
    }

    /// Alignment of `column`, defaulting to [`ColumnAlignment::None`].
    #[must_use]
    pub(crate) fn alignment(&self, column: usize) -> ColumnAlignment {
        self.alignments.get(column).copied().unwrap_or_default()
    }

    /// Exact source range of cell `(row, column)` when present in the CST.
    #[must_use]
    pub(crate) fn cell_range(&self, row: usize, column: usize) -> Option<&Range<BufferOffset>> {
        self.cell_ranges.get(row)?.get(column)?.as_ref()
    }

    /// Stable Rune element key for this table at its revision and start offset.
    #[must_use]
    pub(crate) fn element_key(&self) -> String {
        format!(
            "rich-table-r{}-{}",
            self.revision.get(),
            self.range.start.get()
        )
    }
}

fn projected_cell_rich(
    rope: &Rope,
    runs: &[Run],
    table_math: &[crate::rich_islands::math::InlineMathSpan],
    content: &Range<BufferOffset>,
) -> (String, Vec<CellRunSpan>, Vec<CellMathSpan>) {
    let mut out = String::new();
    let mut spans = Vec::new();
    let mut math_spans: Vec<CellMathSpan> = Vec::new();
    let mut active_math_idx: Option<usize> = None;

    for run in runs {
        if run.style.contains(RunStyle::SYNTAX) {
            continue;
        }
        let start = run.range.start.max(content.start);
        let end = run.range.end.min(content.end);
        if start < end {
            let local_start = out.len();
            out.push_str(&rope.slice(start..end));
            let local_end = out.len();

            if run.style.contains(RunStyle::MATH)
                && let Some((math_idx, sp)) = table_math
                    .iter()
                    .enumerate()
                    .find(|(_, sp)| start >= sp.body.start && end <= sp.body.end)
            {
                let trimmed = rope.slice(sp.body.clone()).trim().to_owned();
                if !trimmed.is_empty() {
                    if active_math_idx == Some(math_idx)
                        && let Some(prev) = math_spans.last_mut()
                    {
                        prev.range.end = local_end;
                    } else {
                        math_spans.push(CellMathSpan {
                            range: local_start..local_end,
                            source: trimmed,
                        });
                        active_math_idx = Some(math_idx);
                    }
                    continue;
                }
            }
            active_math_idx = None;

            if local_end > local_start
                && run.style.intersects(
                    RunStyle::STRONG
                        | RunStyle::EMPHASIS
                        | RunStyle::CODE
                        | RunStyle::LINK
                        | RunStyle::STRIKETHROUGH
                        | RunStyle::HIGHLIGHT
                        | RunStyle::FOOTNOTE_REF,
                )
            {
                spans.push(CellRunSpan {
                    range: local_start..local_end,
                    style: run.style,
                });
            }
        }
    }
    (out, spans, math_spans)
}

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
    if projection.is_read_only() {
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

fn apply_table_move(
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

type TableCellClickCb<S> = Rc<dyn Fn(&mut S, Range<BufferOffset>, usize, usize, &mut Tx)>;
type TableToggleMenuCb<S> = Rc<dyn Fn(&mut S, Range<BufferOffset>, (usize, usize), &mut Tx)>;
type TableCloseMenuCb<S> = Rc<dyn Fn(&mut S, &mut Tx)>;
type TableHoverOpCb<S> = Rc<dyn Fn(&mut S, Option<TableOp>, &mut Tx)>;
type TableApplyOpCb<S> = Rc<dyn Fn(&mut S, Range<BufferOffset>, TableOp, &mut Tx)>;
type TableOpenDefinitionCb<S> = Rc<dyn Fn(&mut S, crate::definitions::DefinitionPopover, &mut Tx)>;

/// Event callbacks wired by the host view into [`table_island_view`].
pub(crate) struct TableCallbacks<S: 'static> {
    /// Fired when the user clicks a table cell `(table_range, row, column)`.
    pub on_cell_click: TableCellClickCb<S>,
    /// Fired when the user toggles the floating table actions trigger or right-clicks a cell.
    pub on_toggle_menu: TableToggleMenuCb<S>,
    /// Fired when the menu closes (Escape, outside press, or after selecting an action).
    pub on_close_menu: TableCloseMenuCb<S>,
    /// Fired when a menu item gains/loses hover or keyboard focus for live preview painting.
    pub on_hover_op: TableHoverOpCb<S>,
    /// Fired when an enabled [`TableOp`] is committed from the menu.
    pub on_apply_op: TableApplyOpCb<S>,
    /// Optional handler opening an anchored footnote/term popover from a table cell.
    pub on_open_definition: Option<TableOpenDefinitionCb<S>>,
}

/// Live projected text, inline spans, caret, IME preedit, and highlights for the
/// single table cell currently containing the editor's caret/selection.
pub(crate) struct ActiveCellDisplay {
    /// Active `(row, column)` cell (`0` = header row).
    pub cell: (usize, usize),
    /// Projected visible text (including any revealed inline delimiters and IME preedit).
    pub text: String,
    /// Styled inline spans derived from CST runs and IME preedit.
    pub spans: Vec<Span>,
    /// Strikethrough byte ranges.
    pub strikes: Vec<(usize, usize, Option<Color>)>,
    /// Caret byte offset within `text`, if inside this cell.
    pub caret_at: Option<usize>,
    /// Selection, find-match, inline-code, diagnostic, and agent highlights.
    pub highlights: Vec<(Range<usize>, Color)>,
    /// Caret mount and blink display state for this active table cell.
    pub caret: crate::view::CaretDisplay,
    /// Stable leaf-compatible element key (`leaf-{start}-{end}-{idx}`) for pointer offset hits.
    pub leaf_key: String,
}

/// Renders an interactive, accessible 2D CST-backed GFM table with:
/// - `role="table"`, `row_count`, `column_count`, `row_index`, `column_index`
/// - GFM alignments, header/zebra styling, cell click & right-click menu entry
/// - Live geometric preview highlight bars/tints for hovered/focused [`TableOp`]s
/// - Floating [`El::anchored_fit`] trigger button + [`rune_kit::Menu`] mounted in `overlay_layer`
#[must_use]
pub(crate) fn table_island_view<S: 'static>(
    model: &TableModel,
    menu_state: &TableMenuState,
    theme: WorkbenchTheme,
    callbacks: TableCallbacks<S>,
    overlay_layer: &mut Vec<El>,
) -> El {
    table_island_view_configured(model, menu_state, theme, callbacks, overlay_layer, true)
}

/// Renders an interactive 2D CST-backed GFM table, optionally omitting the
/// structural row/column operations trigger when `table_operations` is disabled.
#[must_use]
pub(crate) fn table_island_view_configured<S: 'static>(
    model: &TableModel,
    menu_state: &TableMenuState,
    theme: WorkbenchTheme,
    callbacks: TableCallbacks<S>,
    overlay_layer: &mut Vec<El>,
    show_ops_menu: bool,
) -> El {
    table_island_view_with_edit(
        model,
        menu_state,
        theme,
        callbacks,
        Some(overlay_layer),
        show_ops_menu,
        None,
        None,
        None,
        None,
    )
}

/// Renders an interactive 2D GFM table that remains a crisp 2D grid even while
/// the caret or selection is actively editing one cell (`active_edit`).
#[must_use]
#[allow(clippy::too_many_arguments)]
pub(crate) fn table_island_view_with_edit<S: 'static>(
    model: &TableModel,
    menu_state: &TableMenuState,
    theme: WorkbenchTheme,
    callbacks: TableCallbacks<S>,
    overlay_layer: Option<&mut Vec<El>>,
    show_ops_menu: bool,
    active_edit: Option<&ActiveCellDisplay>,
    math_ctx: Option<TableMathContext<'_>>,
    glossary: Option<&pica_markdown::GlossaryIndex>,
    stylesheet: Option<&DocumentStyleSheet>,
) -> El {
    let fallback_sheet;
    let sheet = match stylesheet {
        Some(s) => s,
        None => {
            fallback_sheet = DocumentStyleSheet::resolve(
                theme,
                &pica_settings::TypographySettings::default(),
                &pica_settings::SyntaxStylesSettings::default(),
            );
            &fallback_sheet
        }
    };
    let columns = model.columns.max(1);
    let rows = model.rows();
    let table_key = model.element_key();
    let menu_key = format!("{table_key}-actions");
    let is_open = menu_state.is_open_for(&model.range);
    let active_cell = active_edit
        .map(|edit| edit.cell)
        .or_else(|| menu_state.active_cell_for(&model.range));
    let preview_op = menu_state.hovered_op_for(&model.range);

    let outline_color = if is_open {
        theme.accent.alpha(0.55)
    } else {
        Color::TRANSPARENT
    };
    let (tracks, total_min_w) = compute_column_tracks(model);
    let inline_corner_trigger = show_ops_menu && overlay_layer.is_none();

    let header_font = sheet.table_header_font;
    let body_font = sheet.table_body_font;

    let mut grid = col().w_full();
    if total_min_w > 680.0 {
        grid = grid.min_w(total_min_w);
    }

    if matches!(preview_op, Some(TableOp::InsertRow { at: 0 })) {
        grid = grid.child(insert_row_bar(&table_key, 0, theme));
    }

    let mut header_row = build_row(
        model,
        0,
        true,
        &model.header,
        &model.header_spans,
        &model.header_math,
        columns,
        &tracks,
        header_font,
        active_cell,
        active_edit,
        preview_op,
        inline_corner_trigger,
        theme,
        sheet,
        math_ctx,
        glossary,
        &callbacks,
    );
    if model.body.len() >= 6 {
        header_row = header_row.sticky_top(0.0).stuck_shadow(rune::Shadow {
            x: 0.0,
            y: 1.0,
            blur: 4.0,
            spread: 0.0,
            color: Color::BLACK.alpha(if theme.dark { 0.28 } else { 0.08 }),
            inset: false,
        });
    }
    grid = grid.child(header_row);

    for (idx, cells) in model.body.iter().enumerate() {
        let row_idx = idx + 1;
        if matches!(preview_op, Some(TableOp::InsertRow { at }) if *at == row_idx) {
            grid = grid.child(insert_row_bar(&table_key, row_idx, theme));
        }
        let row_spans = model.body_spans.get(idx).map_or(&[][..], Vec::as_slice);
        let row_math = model.body_math.get(idx).map_or(&[][..], Vec::as_slice);
        grid = grid.child(build_row(
            model,
            row_idx,
            false,
            cells,
            row_spans,
            row_math,
            columns,
            &tracks,
            body_font,
            active_cell,
            active_edit,
            preview_op,
            false,
            theme,
            sheet,
            math_ctx,
            glossary,
            &callbacks,
        ));
    }

    if matches!(preview_op, Some(TableOp::InsertRow { at }) if *at >= rows) {
        grid = grid.child(insert_row_bar(&table_key, rows, theme));
    }

    if inline_corner_trigger {
        let kit = theme.kit();
        let ref_cell = active_cell.unwrap_or((0, 0));
        let toggle_range = model.range.clone();
        let on_toggle = Rc::clone(&callbacks.on_toggle_menu);
        let trigger_btn = Button::new("⋯")
            .variant(ButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .expanded(is_open)
            .help(tr("table.current_scope"))
            .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                on_toggle(s, toggle_range.clone(), ref_cell, tx);
            })
            .build(&kit);
        let trigger = Menu::new(&menu_key)
            .trigger(trigger_btn)
            .open(is_open)
            .build_trigger(&kit);
        grid = grid.child(
            el().key(format!("{table_key}-corner-ops"))
                .pin(None, Some(4.0), Some(6.0), None)
                .child(trigger),
        );
    }

    let mut table = col()
        .key(table_key.clone())
        .role("table")
        .label(format!("Table: {rows} rows, {columns} columns"))
        .row_count(rows)
        .column_count(columns)
        .w_full()
        .fill(sheet.table.background.unwrap_or(theme.paper))
        .border(if is_open { 1.0 } else { 0.0 }, outline_color)
        .radius(sheet.table.radius)
        .clip_rounded(sheet.table.radius);

    table = table.child(el().w_full().min_w(0.0).scroll_x().child(grid));

    // Mount floating anchored trigger (`El::anchored_fit`) and `rune_kit::Menu` in `overlay_layer`.
    if show_ops_menu && let Some(layer) = overlay_layer {
        let ref_cell = active_cell.unwrap_or((0, 0));
        mount_table_menu(
            model, &table_key, &menu_key, ref_cell, is_open, preview_op, theme, &callbacks, layer,
        );
    }

    table
}

/// Mounts only the open `rune_kit::Menu` overlay for `model` (used by virtualized
/// documents where individual row builders do not own the top-level `overlays` vector).
#[allow(clippy::too_many_arguments)]
pub(crate) fn mount_active_table_menu_overlay<S: 'static>(
    model: &TableModel,
    menu_state: &TableMenuState,
    theme: WorkbenchTheme,
    callbacks: &TableCallbacks<S>,
    overlay_layer: &mut Vec<El>,
) {
    if !menu_state.is_open_for(&model.range) {
        return;
    }
    let table_key = model.element_key();
    let menu_key = format!("{table_key}-actions");
    let ref_cell = menu_state.active_cell_for(&model.range).unwrap_or((0, 0));
    let preview_op = menu_state.hovered_op_for(&model.range);
    let kit = theme.kit();
    let (ref_row, ref_col) = ref_cell;
    let items = table_action_items(
        ref_row,
        ref_col,
        model.schema_columns,
        model.alignment(ref_col),
    );
    let on_close = Rc::clone(&callbacks.on_close_menu);
    let mut menu = Menu::new(&menu_key)
        .label(tr("table.actions"))
        .open(true)
        .placement(Placement::BottomEnd)
        .min_width(256.0)
        .on_close_tx(move |s: &mut S, tx: &mut Tx| {
            on_close(s, tx);
        });
    for (idx, item) in items.into_iter().enumerate() {
        if let Some(ref section) = item.section {
            if idx > 0 {
                menu = menu.separator();
            }
            menu = menu.group_label(section);
        }
        let is_previewed = preview_op == Some(&item.op);
        let row_el = menu_action_row(
            &menu_key,
            idx,
            model.range.clone(),
            item,
            is_previewed,
            &kit,
            theme,
            callbacks,
        );
        menu = menu.custom(row_el);
    }
    menu.build_overlay(&kit, overlay_layer);
}

fn insert_row_bar(table_key: &str, at: usize, theme: WorkbenchTheme) -> El {
    el().key(format!("{table_key}-preview-insert-row-{at}"))
        .w_full()
        .h(INSERT_PREVIEW_BAR_PT)
        .fill(theme.accent)
        .a11y_hidden()
}

/// Estimates proportional CSS grid tracks (`minmax(min, share fr)`) from cell
/// contents so compact columns stay tight, prose columns get room, and wide
/// multi-column tables engage smooth horizontal scrolling instead of overlapping.
fn compute_column_tracks(model: &TableModel) -> (Vec<GridTrack>, f32) {
    let cols = model.columns.max(1);
    let mut max_ems = vec![4.0_f32; cols];
    let measure = |s: &str| -> f32 {
        let mut width = 0.0_f32;
        for ch in s.chars() {
            width += if (ch as u32) >= 0x1100 { 1.85 } else { 0.95 };
        }
        width
    };
    for (c, cell) in model.header.iter().enumerate() {
        if let Some(slot) = max_ems.get_mut(c) {
            *slot = slot.max(measure(cell));
        }
    }
    for row_cells in &model.body {
        for (c, cell) in row_cells.iter().enumerate() {
            if let Some(slot) = max_ems.get_mut(c) {
                *slot = slot.max(measure(cell));
            }
        }
    }
    let min_cap = if cols >= 6 { 180.0 } else { 220.0 };
    let mut tracks = Vec::with_capacity(cols);
    let mut total_min = 0.0_f32;
    for em in max_ems {
        let min_w = (em * 7.8 + 28.0).clamp(72.0, min_cap);
        let share = em.clamp(4.0, 32.0);
        total_min += min_w;
        tracks.push(GridTrack::new(min_w, share));
    }
    (tracks, total_min)
}

#[allow(clippy::too_many_arguments)]
fn build_row<S: 'static>(
    model: &TableModel,
    row_idx: usize,
    is_header: bool,
    cells: &[String],
    row_spans: &[Vec<CellRunSpan>],
    row_math: &[Vec<CellMathSpan>],
    columns: usize,
    tracks: &[GridTrack],
    font: TextStyle,
    active_cell: Option<(usize, usize)>,
    active_edit: Option<&ActiveCellDisplay>,
    preview_op: Option<&TableOp>,
    reserve_corner_trigger: bool,
    theme: WorkbenchTheme,
    sheet: &DocumentStyleSheet,
    math_ctx: Option<TableMathContext<'_>>,
    glossary: Option<&pica_markdown::GlossaryIndex>,
    callbacks: &TableCallbacks<S>,
) -> El {
    let delete_row_hit = matches!(preview_op, Some(TableOp::DeleteRow { row }) if *row == row_idx);
    let is_last_row = row_idx + 1 == model.rows();

    let row_fill = if delete_row_hit {
        theme.error.alpha(if theme.dark { 0.24 } else { 0.16 })
    } else if is_header {
        theme.ink.alpha(if theme.dark { 0.028 } else { 0.024 })
    } else {
        Color::TRANSPARENT
    };

    let bottom_rule = if is_last_row {
        0.0
    } else {
        sheet.table.border_bottom.max(0.0)
    };
    let left_accent = if delete_row_hit { 3.0 } else { 0.0 };
    let mut r = row()
        .key(format!("{}-row-{row_idx}", model.element_key()))
        .role("row")
        .row_index(row_idx + 1)
        .w_full()
        .grid_columns(tracks)
        .fill(row_fill)
        .border_sides(
            [0.0, 0.0, bottom_rule, left_accent],
            if delete_row_hit {
                theme.error
            } else if is_header {
                sheet.table.accent_color.alpha(0.85)
            } else {
                sheet.table.accent_color.alpha(0.45)
            },
        );

    for col_idx in 0..columns {
        let value = cells.get(col_idx).map_or("", String::as_str);
        let spans = row_spans.get(col_idx).map_or(&[][..], Vec::as_slice);
        let cell_math = row_math.get(col_idx).map_or(&[][..], Vec::as_slice);
        let cell_edit = active_edit.filter(|e| e.cell == (row_idx, col_idx));
        let extra_pr = reserve_corner_trigger && col_idx + 1 == columns;
        r = r.child(build_cell(
            model,
            row_idx,
            col_idx,
            is_header,
            value,
            spans,
            cell_math,
            align_of(model.alignment(col_idx)),
            font,
            active_cell == Some((row_idx, col_idx)),
            cell_edit,
            preview_op,
            extra_pr,
            theme,
            sheet,
            math_ctx,
            glossary,
            callbacks,
        ));
    }
    r
}

#[allow(clippy::too_many_arguments)]
fn build_cell<S: 'static>(
    model: &TableModel,
    row_idx: usize,
    col_idx: usize,
    is_header: bool,
    value: &str,
    cell_spans: &[CellRunSpan],
    cell_math: &[CellMathSpan],
    align: Align,
    font: TextStyle,
    is_active: bool,
    cell_edit: Option<&ActiveCellDisplay>,
    preview_op: Option<&TableOp>,
    reserve_right_pad: bool,
    theme: WorkbenchTheme,
    sheet: &DocumentStyleSheet,
    math_ctx: Option<TableMathContext<'_>>,
    glossary: Option<&pica_markdown::GlossaryIndex>,
    callbacks: &TableCallbacks<S>,
) -> El {
    let label = if value.is_empty() {
        format!("Empty cell, row {}, column {}", row_idx + 1, col_idx + 1)
    } else {
        value.to_owned()
    };

    let col_tint = match preview_op {
        Some(TableOp::DeleteColumn { column }) if *column == col_idx => {
            Some(theme.error.alpha(if theme.dark { 0.26 } else { 0.18 }))
        }
        Some(TableOp::SetAlignment { column, .. }) if *column == col_idx => {
            Some(theme.accent.alpha(if theme.dark { 0.20 } else { 0.14 }))
        }
        _ => None,
    };

    let insert_left = matches!(preview_op, Some(TableOp::InsertColumn { at }) if *at == col_idx);
    let insert_right = matches!(
        preview_op,
        Some(TableOp::InsertColumn { at }) if *at == model.columns && col_idx + 1 == model.columns
    );

    let range_click = model.range.clone();
    let on_click = Rc::clone(&callbacks.on_cell_click);
    let range_ctx = model.range.clone();
    let on_ctx = Rc::clone(&callbacks.on_toggle_menu);

    let cell_px = sheet.table.padding_x.max(8.0);
    let cell_py = sheet.table.padding_y.max(5.0);
    let mut cell = col()
        .key(format!("{}-r{row_idx}-c{col_idx}", model.element_key()))
        .role(if is_header { "columnheader" } else { "cell" })
        .column_index(col_idx + 1)
        .label(label)
        .min_w(0.0)
        .min_h((font.line_px() + cell_py * 2.0).max(32.0))
        .pl(cell_px)
        .pr(if reserve_right_pad {
            cell_px.max(34.0)
        } else {
            cell_px
        })
        .py(cell_py)
        .clip_soft(0.0)
        .hover(theme.hover)
        .on_press_tx(move |s: &mut S, tx: &mut Tx| {
            on_click(s, range_click.clone(), row_idx, col_idx, tx);
        })
        .on_secondary_press(move |s: &mut S, _pos, tx: &mut Tx| {
            on_ctx(s, range_ctx.clone(), (row_idx, col_idx), tx);
        });

    if let Some(tint) = col_tint {
        cell = cell.fill(tint);
    }

    if insert_left {
        cell = cell.border_sides([0.0, 0.0, 0.0, INSERT_PREVIEW_BAR_PT], theme.accent);
    } else if insert_right {
        cell = cell.border_sides([0.0, INSERT_PREVIEW_BAR_PT, 0.0, 0.0], theme.accent);
    } else if is_active {
        cell = cell.outline(1.5, -1.5, focus_color(theme));
    }

    if let Some(edit) = cell_edit {
        let cjk_styles = crate::theme::cjk_punctuation_span_styles(&edit.text, &edit.spans, None);
        let mut t = text(edit.text.clone())
            .key(edit.leaf_key.clone())
            .font(font)
            .color(theme.ink)
            .align(align)
            .w_full()
            .wrap_anywhere()
            .spans(edit.spans.clone())
            .strikes(edit.strikes.iter().copied());
        if !cjk_styles.is_empty() {
            t = t.span_styles(cjk_styles);
        }
        if let Some(at) = edit.caret_at
            && let crate::view::CaretDisplay::Visible {
                blink_on,
                live_fill,
                onscreen,
                ..
            } = &edit.caret
        {
            let (slot, bar) = crate::view::caret_slot(
                theme,
                font,
                *blink_on,
                live_fill,
                std::rc::Rc::clone(onscreen),
            );
            t = t.inline(at, slot, bar);
        }
        for (range, color) in &edit.highlights {
            t = t.text_highlight(TextHighlight::new(range.clone(), *color));
        }
        cell = cell.child(t);
    } else if !value.is_empty() {
        // Resolve ready inline math widgets AND clickable footnote chips (`[^id]`)
        // for this cell in ascending byte order.
        let mut ready_widgets: Vec<(Range<usize>, f32, f32, f32, El)> = Vec::new();
        if let Some(mc) = math_ctx
            && !cell_math.is_empty()
        {
            for (idx, m) in cell_math.iter().enumerate() {
                if let Some((w, h, baseline, el)) = inline_math_box_sized(
                    mc.store,
                    &m.source,
                    font.size,
                    sheet.table.color,
                    mc.scale,
                ) {
                    let math_key =
                        format!("{}-r{row_idx}-c{col_idx}-math-{idx}", model.element_key());
                    ready_widgets.push((
                        m.range.clone(),
                        w + 4.0,
                        h,
                        baseline,
                        row().key(math_key).px(2.0).items_center().child(el),
                    ));
                }
            }
        }
        if let Some(open_def) = &callbacks.on_open_definition {
            let mut fn_groups: Vec<Range<usize>> = Vec::new();
            for cs in cell_spans {
                if !cs.style.contains(RunStyle::FOOTNOTE_REF) || cs.range.end > value.len() {
                    continue;
                }
                if ready_widgets
                    .iter()
                    .any(|(r, ..)| r.start < cs.range.end && r.end > cs.range.start)
                {
                    continue;
                }
                let raw_piece = &value[cs.range.clone()];
                let should_merge = fn_groups.last().is_some_and(|last_r| {
                    if last_r.end != cs.range.start {
                        return false;
                    }
                    let last_trimmed = value[last_r.clone()].trim();
                    let last_closed = last_trimmed.starts_with("[^") && last_trimmed.ends_with(']');
                    !last_closed && !raw_piece.starts_with("[^")
                });
                if should_merge && let Some(last_r) = fn_groups.last_mut() {
                    last_r.end = cs.range.end;
                } else {
                    fn_groups.push(cs.range.clone());
                }
            }
            for (fn_idx, fn_range) in fn_groups.into_iter().enumerate() {
                let raw = &value[fn_range.clone()];
                let id = raw
                    .trim()
                    .strip_prefix("[^")
                    .and_then(|s| s.strip_suffix(']'))
                    .unwrap_or(raw.trim())
                    .to_owned();
                if id.is_empty() {
                    continue;
                }
                let def = glossary.and_then(|g| g.footnote(&id));
                let number = def.and_then(|d| d.number);
                let body = def.map(|d| d.body_markdown.clone()).unwrap_or_default();
                let def_offset = def.map(|d| d.range.start);
                let anchor_key = format!(
                    "footnote-ref-{}-r{row_idx}-c{col_idx}-{fn_idx}",
                    model.element_key()
                );
                let cb = Rc::clone(open_def);
                let (w, h, baseline, pill) = crate::definitions::footnote_chip_widget(
                    anchor_key,
                    id,
                    number,
                    body,
                    def_offset,
                    font.size,
                    theme,
                    move |s, pop, tx| cb(s, pop, tx),
                );
                ready_widgets.push((fn_range, w, h, baseline, pill));
            }
        }
        ready_widgets.sort_by_key(|(r, ..)| r.start);

        let (display_text, inline_boxes, remapped_spans): (
            String,
            Vec<(usize, InlineBox, El)>,
            Vec<CellRunSpan>,
        ) = if ready_widgets.is_empty() {
            (value.to_owned(), Vec::new(), cell_spans.to_vec())
        } else {
            let mut out = String::with_capacity(value.len());
            let mut boxes = Vec::with_capacity(ready_widgets.len());
            let mut removed: Vec<(usize, usize)> = Vec::with_capacity(ready_widgets.len());
            let mut cursor = 0_usize;
            for (range, w, h, baseline, widget_el) in ready_widgets {
                if range.start < cursor || range.end > value.len() {
                    continue;
                }
                out.push_str(&value[cursor..range.start]);
                let at = out.len();
                boxes.push((at, InlineBox::new(w, h).baseline(baseline), widget_el));
                removed.push((range.start, range.end - range.start));
                cursor = range.end;
            }
            out.push_str(&value[cursor..]);
            let remap = |pos: usize| -> usize {
                let mut shift = 0_usize;
                for &(rstart, rlen) in &removed {
                    if pos >= rstart + rlen {
                        shift += rlen;
                    } else if pos > rstart {
                        shift += pos - rstart;
                    }
                }
                pos.saturating_sub(shift).min(out.len())
            };
            let shifted: Vec<CellRunSpan> = cell_spans
                .iter()
                .filter_map(|cs| {
                    let s = remap(cs.range.start);
                    let e = remap(cs.range.end);
                    (s < e).then_some(CellRunSpan {
                        range: s..e,
                        style: cs.style,
                    })
                })
                .collect();
            (out, boxes, shifted)
        };

        let mut spans = Vec::with_capacity(remapped_spans.len());
        let mut strikes = Vec::new();
        for cs in &remapped_spans {
            let mut sp = Span::new(cs.range.start, cs.range.end);
            if cs.style.contains(RunStyle::STRONG) {
                let st = sheet.strong;
                sp = sp.weight(st.weight.unwrap_or(680.0));
                if let Some(c) = st.color {
                    sp = sp.color(c);
                }
                if (st.font_scale - 1.0).abs() > 0.005 {
                    sp = sp.size(st.resolved_size(font.size));
                }
                if st.italic {
                    sp = sp.italic();
                }
                if let Some(bg) = st.background {
                    sp = sp.bg(bg, st.safe_radius(font.line_px()));
                }
            }
            if cs.style.contains(RunStyle::EMPHASIS) {
                let em = sheet.emphasis;
                if em.italic {
                    sp = sp.italic();
                }
                if let Some(c) = em.color {
                    sp = sp.color(c);
                }
                if let Some(bg) = em.background {
                    sp = sp.bg(bg, em.safe_radius(font.line_px()));
                }
            }
            if cs.style.contains(RunStyle::CODE) {
                let ic = sheet.inline_code;
                sp = sp.mono().size(ic.resolved_size(font.size));
                if let Some(c) = ic.color {
                    sp = sp.color(c);
                }
                if let Some(bg) = ic.background {
                    sp = sp.bg(bg, ic.safe_radius(font.line_px()));
                }
            }
            if cs.style.contains(RunStyle::LINK) {
                let lk = sheet.link;
                let lk_color = lk.color.unwrap_or(theme.accent);
                sp = sp.color(lk_color);
                if lk.underline {
                    sp = sp.underline(lk_color);
                }
            }
            if cs.style.contains(RunStyle::STRIKETHROUGH) {
                let sk = sheet.strikethrough;
                let sk_color = sk.color.unwrap_or(theme.muted);
                sp = sp.color(sk_color);
                strikes.push((cs.range.start, cs.range.end, Some(sk_color)));
            }
            if cs.style.contains(RunStyle::HIGHLIGHT) {
                let hl = sheet.highlight;
                if let Some(c) = hl.color {
                    sp = sp.color(c);
                }
                if let Some(w) = hl.weight {
                    sp = sp.weight(w);
                }
                if let Some(bg) = hl.background {
                    sp = sp.bg(bg, hl.safe_radius(font.line_px()));
                }
            }
            spans.push(sp);
        }
        let cjk_styles = crate::theme::cjk_punctuation_span_styles(&display_text, &spans, None);
        let mut t = text(display_text)
            .font(font)
            .color(sheet.table.color)
            .align(align)
            .w_full()
            .wrap_anywhere();
        if inline_boxes.is_empty() {
            t = t.a11y_hidden();
        }
        if !spans.is_empty() {
            t = t.spans(spans);
        }
        if !cjk_styles.is_empty() {
            t = t.span_styles(cjk_styles);
        }
        if !strikes.is_empty() {
            t = t.strikes(strikes);
        }
        for (at, slot, widget) in inline_boxes {
            t = t.inline(at, slot, widget);
        }
        cell = cell.child(t);
    }
    cell
}

#[allow(clippy::too_many_arguments)]
fn mount_table_menu<S: 'static>(
    model: &TableModel,
    table_key: &str,
    menu_key: &str,
    ref_cell: (usize, usize),
    is_open: bool,
    preview_op: Option<&TableOp>,
    theme: WorkbenchTheme,
    callbacks: &TableCallbacks<S>,
    overlay_layer: &mut Vec<El>,
) {
    let kit = theme.kit();
    let toggle_range = model.range.clone();
    let on_toggle = Rc::clone(&callbacks.on_toggle_menu);
    let trigger_btn = Button::new("⋯")
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .expanded(is_open)
        .help(tr("table.current_scope"))
        .on_press_tx(move |s: &mut S, tx: &mut Tx| {
            on_toggle(s, toggle_range.clone(), ref_cell, tx);
        })
        .build(&kit);

    let trigger_anchor = Menu::new(menu_key)
        .trigger(trigger_btn)
        .open(is_open)
        .build_trigger(&kit)
        .anchored_fit(table_key, Side::Top, Align::End, 4.0);
    overlay_layer.push(trigger_anchor);

    if !is_open {
        return;
    }

    let (ref_row, ref_col) = ref_cell;
    let items = table_action_items(
        ref_row,
        ref_col,
        model.schema_columns,
        model.alignment(ref_col),
    );

    let on_close = Rc::clone(&callbacks.on_close_menu);
    let mut menu = Menu::new(menu_key)
        .label(tr("table.actions"))
        .open(true)
        .placement(Placement::BottomEnd)
        .min_width(256.0)
        .on_close_tx(move |s: &mut S, tx: &mut Tx| {
            on_close(s, tx);
        });

    for (idx, item) in items.into_iter().enumerate() {
        if let Some(ref section) = item.section {
            if idx > 0 {
                menu = menu.separator();
            }
            menu = menu.group_label(section);
        }
        let is_previewed = preview_op == Some(&item.op);
        let row_el = menu_action_row(
            menu_key,
            idx,
            model.range.clone(),
            item,
            is_previewed,
            &kit,
            theme,
            callbacks,
        );
        menu = menu.custom(row_el);
    }

    menu.build_overlay(&kit, overlay_layer);
}

#[allow(clippy::too_many_arguments)]
fn menu_action_row<S: 'static>(
    menu_key: &str,
    idx: usize,
    table_range: Range<BufferOffset>,
    item: TableActionItem,
    is_previewed: bool,
    kit: &Kit,
    theme: WorkbenchTheme,
    callbacks: &TableCallbacks<S>,
) -> El {
    let role = if matches!(item.op, TableOp::SetAlignment { .. }) {
        "menuitemradio"
    } else {
        "menuitem"
    };
    let ink = if !item.enabled {
        theme.muted
    } else if item.danger {
        theme.error
    } else {
        theme.ink
    };

    let mut row_el = row()
        .key(format!("{menu_key}-op-{idx}"))
        .role(role)
        .label(item.label.clone())
        .min_h(28.0)
        .px(10.0)
        .py(4.0)
        .gap(8.0)
        .items_center()
        .radius(4.0)
        .disabled(!item.enabled)
        .focusable(item.enabled);

    if matches!(item.op, TableOp::SetAlignment { .. }) {
        row_el = row_el.checked(item.checked);
    }

    if is_previewed && item.enabled {
        row_el = row_el.fill(theme.hover);
    } else if item.enabled {
        row_el = row_el.hover(theme.hover).focus_ring(1.5, 1.0, theme.accent);
    }

    if item.enabled {
        let focus_op = item.op.clone();
        let on_focus = Rc::clone(&callbacks.on_hover_op);
        let apply_op = item.op.clone();
        let on_apply = Rc::clone(&callbacks.on_apply_op);
        let on_close = Rc::clone(&callbacks.on_close_menu);

        // Paint hover purely via Rune `.hover(...)` without committing `view()` on every
        // menu item crossed by the pointer; keyboard focus keeps structural previews active.
        row_el = row_el
            .on_focus_change(move |s: &mut S, focused: bool, tx: &mut Tx| {
                on_focus(s, focused.then(|| focus_op.clone()), tx);
            })
            .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                on_apply(s, table_range.clone(), apply_op.clone(), tx);
                on_close(s, tx);
            });
    } else {
        row_el = row_el.opacity(0.55);
    }

    row_el = row_el.child(
        text(item.label)
            .font(theme.ui)
            .color(ink)
            .shrink()
            .a11y_hidden(),
    );

    if item.checked {
        row_el = row_el.child(spacer()).child(
            icon(kit.glyph.check_small, 14.0)
                .color(theme.accent)
                .a11y_hidden(),
        );
    }

    row_el
}

fn align_of(alignment: ColumnAlignment) -> Align {
    match alignment {
        ColumnAlignment::None | ColumnAlignment::Left => Align::Start,
        ColumnAlignment::Center => Align::Center,
        ColumnAlignment::Right => Align::End,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use pica_buffer::BufferMetadata;
    use pica_editor::{ProjectionPolicy, ViewportProjection, present_block};
    use pica_markdown::DialectFlags;
    use rune::{Cx, Env, Runtime};

    use super::*;

    fn session(source: &str) -> (DocumentSession, PaneId) {
        let mut doc = DocumentSession::new(
            Rope::from(source),
            BufferMetadata::default(),
            DialectFlags::pica(),
        );
        let pane = doc.attach_pane();
        (doc, pane)
    }

    fn first_table_model(doc: &DocumentSession) -> TableModel {
        let map = ViewportProjection::new(
            doc.text(),
            doc.syntax(),
            ProjectionPolicy::LiveWysiwyg,
            &[],
            None,
        );
        let block = present_block(doc.text(), doc.syntax(), &map, 0).expect("table block");
        TableModel::from_leaf(doc.text(), doc.syntax(), &block.leaves[0], doc.revision())
            .expect("table model")
    }

    #[test]
    fn table_action_guards_protect_header_row_and_last_column() {
        let header_single = table_action_items(0, 0, 1, ColumnAlignment::None);
        assert_eq!(header_single.len(), 10);
        // Insert Row Above & Delete Row disabled on header row.
        assert!(!header_single[0].enabled);
        assert!(header_single[1].enabled);
        assert!(!header_single[2].enabled);
        // Delete Column disabled when only 1 column remains.
        assert!(header_single[3].enabled);
        assert!(header_single[4].enabled);
        assert!(!header_single[5].enabled);
        assert!(header_single[6].checked);

        let body_multi = table_action_items(1, 1, 3, ColumnAlignment::Right);
        assert!(body_multi[0].enabled);
        assert!(body_multi[1].enabled);
        assert!(body_multi[2].enabled);
        assert!(body_multi[5].enabled);
        assert!(body_multi[9].checked);
        assert!(!body_multi[6].checked);

        // Ragged extra column past header column_count disables column/alignment ops.
        let ragged = table_action_items(1, 2, 2, ColumnAlignment::None);
        assert!(!ragged[3].enabled);
        assert!(!ragged[4].enabled);
        assert!(!ragged[5].enabled);
        assert!(!ragged[6].enabled);
    }

    #[test]
    fn apply_table_op_and_navigation_mutate_session_with_cjk_and_undo() {
        let source = "| 名称 | 价格 |\n| :--- | ---: |\n| 苹果 | 3 |\n";
        let (mut doc, pane) = session(source);
        let start = BufferOffset::new(source.find("苹果").unwrap());
        doc.pane_mut(pane)
            .unwrap()
            .set_selections(SelectionSet::caret(start));

        // Insert row below body row 1.
        apply_table_op(&mut doc, pane, &TableOp::InsertRow { at: 2 }).expect("insert row");
        assert_eq!(
            TableView::at(doc.syntax(), BufferOffset::ZERO)
                .unwrap()
                .body_row_count(),
            2
        );

        // Set alignment on column 0 to Center.
        apply_table_op_at(
            &mut doc,
            pane,
            BufferOffset::ZERO,
            &TableOp::SetAlignment {
                column: 0,
                alignment: ColumnAlignment::Center,
            },
        )
        .expect("set alignment");
        assert_eq!(
            TableView::at(doc.syntax(), BufferOffset::ZERO)
                .unwrap()
                .alignments()[0],
            ColumnAlignment::Center
        );

        // Guarded header delete fails cleanly without corrupting buffer.
        let err = apply_table_op_at(
            &mut doc,
            pane,
            BufferOffset::ZERO,
            &TableOp::DeleteRow { row: 0 },
        )
        .unwrap_err();
        assert_eq!(err, TableApplyError::Table(TableError::HeaderRow));

        // Cell navigation via TableNavPolicy enters cell (0, 1).
        assert!(enter_table_cell(&mut doc, pane, BufferOffset::ZERO, 0, 1).unwrap());
        let caret = doc.pane(pane).unwrap().selections().primary().head;
        let table = TableView::at(doc.syntax(), BufferOffset::ZERO).unwrap();
        assert_eq!(table.cell_at(caret), Some((0, 1)));
        assert!(navigate_table(&mut doc, pane, TableNavigation::Next).unwrap());
    }

    #[test]
    fn table_island_view_renders_accessible_grid_anchored_menu_and_preview_bars() {
        let source = "| 名称 | 价格 |\n| :---: | ---: |\n| 苹果 | 3 |\n| 香蕉 | 5 |\n";
        let (doc, _pane) = session(source);
        let model = first_table_model(&doc);
        let mut menu_state = TableMenuState::new();
        menu_state.open_for(model.range.clone(), (1, 0));
        menu_state.set_hovered(Some(TableOp::InsertRow { at: 1 }));

        struct App {
            model: TableModel,
            menu: TableMenuState,
            applied: Vec<TableOp>,
        }

        fn view(s: &App, _cx: &mut Cx<App>) -> El {
            let mut overlay = Vec::new();
            let callbacks = TableCallbacks::<App> {
                on_cell_click: Rc::new(|app, range, r, c, _| {
                    app.menu.set_active_cell(range, (r, c));
                }),
                on_toggle_menu: Rc::new(|app, range, cell, _| {
                    app.menu.toggle_for(range, cell);
                }),
                on_close_menu: Rc::new(|app, _| {
                    app.menu.close();
                }),
                on_hover_op: Rc::new(|app, op, _| {
                    app.menu.set_hovered(op);
                }),
                on_apply_op: Rc::new(|app, _range, op, _| {
                    app.applied.push(op);
                }),
                on_open_definition: None,
            };
            let table = table_island_view(
                &s.model,
                &s.menu,
                WorkbenchTheme::new(false),
                callbacks,
                &mut overlay,
            );
            col().w_full().h_full().child(table).children(overlay)
        }

        let mut rt = Runtime::new(
            App {
                model,
                menu: menu_state,
                applied: Vec::new(),
            },
            view,
            (900.0, 640.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let elements = rt.elements();

        assert!(
            elements.iter().any(
                |e| e.role == "table" && e.label.as_deref() == Some("Table: 3 rows, 2 columns")
            )
        );
        assert_eq!(elements.iter().filter(|e| e.role == "row").count(), 3);
        assert_eq!(
            elements.iter().filter(|e| e.role == "columnheader").count(),
            2
        );
        assert_eq!(elements.iter().filter(|e| e.role == "cell").count(), 4);
        assert!(elements.iter().any(|e| e.role == "menu"));
        let menu_items = elements
            .iter()
            .filter(|e| e.role == "menuitem" || e.role == "menuitemradio")
            .count();
        assert_eq!(menu_items, 10, "all 10 TableOp menu items must be exposed");
    }

    #[test]
    fn table_cells_render_inline_math_in_headers_and_body_cells() {
        let md =
            "| 函数 $f(x)$ | 导数 $f'(x)$ |\n| --- | --- |\n| **幂函数** $x^2$ 与 `pow` | $2x$ |\n";
        let (doc, _) = session(md);
        let model = first_table_model(&doc);
        assert_eq!(model.header_math[0].len(), 1);
        assert_eq!(model.header_math[0][0].source, "f(x)");
        assert_eq!(model.header_math[1][0].source, "f'(x)");
        assert_eq!(model.body_math[0][0][0].source, "x^2");
        assert_eq!(model.body_math[0][1][0].source, "2x");

        use crate::rich_islands::math::{TABLE_BODY_FONT_SIZE, TABLE_HEADER_FONT_SIZE};
        let math = MathStore::new();
        let theme = WorkbenchTheme::new(true);
        // Prime & settle all 4 table formulas.
        for (src, sz) in [
            ("f(x)", TABLE_HEADER_FONT_SIZE),
            ("f'(x)", TABLE_HEADER_FONT_SIZE),
            ("x^2", TABLE_BODY_FONT_SIZE),
            ("2x", TABLE_BODY_FONT_SIZE),
        ] {
            let _ = inline_math_box_sized(&math, src, sz, theme.ink, 2.0);
        }
        let start = std::time::Instant::now();
        while !math.is_settled() {
            math.poll();
            assert!(start.elapsed() < std::time::Duration::from_secs(5));
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        math.poll();

        struct App {
            model: TableModel,
            menu: TableMenuState,
            math: MathStore,
        }
        fn view(s: &App, _cx: &mut Cx<App>) -> El {
            let callbacks = TableCallbacks::<App> {
                on_cell_click: Rc::new(|_, _, _, _, _| {}),
                on_toggle_menu: Rc::new(|_, _, _, _| {}),
                on_close_menu: Rc::new(|_, _| {}),
                on_hover_op: Rc::new(|_, _, _| {}),
                on_apply_op: Rc::new(|_, _, _, _| {}),
                on_open_definition: None,
            };
            table_island_view_with_edit(
                &s.model,
                &s.menu,
                WorkbenchTheme::new(true),
                callbacks,
                None,
                false,
                None,
                Some(TableMathContext {
                    store: &s.math,
                    scale: 2.0,
                }),
                None,
                None,
            )
        }
        let mut rt = Runtime::new(
            App {
                model,
                menu: TableMenuState::new(),
                math,
            },
            view,
            (800.0, 400.0),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        let imgs: Vec<String> = rt
            .elements()
            .into_iter()
            .filter(|e| e.role == "img")
            .filter_map(|e| e.label)
            .collect();
        for expected in ["f(x)", "f'(x)", "x^2", "2x"] {
            assert!(
                imgs.iter().any(|l| l == expected),
                "table cell formula `{expected}` must render as inline img widget; got {imgs:?}"
            );
        }
    }

    #[test]
    fn table_tab_appends_row_and_enter_navigates_appends_or_exits() {
        let md = "| A | B |\n| --- | --- |\n| 1 | 2 |\n";
        let mut doc = DocumentSession::new(
            Rope::from(md),
            BufferMetadata::default(),
            DialectFlags::pica(),
        );
        let pane = doc.attach_pane();
        let table_start = BufferOffset::ZERO;

        // Place caret in bottom-right cell (row 1, col 1) -> Tab appends row 2 & enters (2, 0).
        assert!(enter_table_cell(&mut doc, pane, table_start, 1, 1).unwrap());
        assert!(table_tab_or_append_row(&mut doc, pane, false).unwrap());
        let table = TableView::at(doc.syntax(), table_start).expect("table");
        assert_eq!(table.body_row_count(), 2);
        let head = doc.pane(pane).unwrap().selections().primary().head;
        assert_eq!(table.cell_at(head), Some((2, 0)));

        // Row 2 is blank -> Enter exits cleanly past the table!
        assert!(table_enter_row(&mut doc, pane).unwrap());
        let after_exit = doc.pane(pane).unwrap().selections().primary().head;
        assert_eq!(after_exit, table.range().end);

        // From header (0, 1) -> Enter moves down to (1, 1).
        assert!(enter_table_cell(&mut doc, pane, table_start, 0, 1).unwrap());
        assert!(table_enter_row(&mut doc, pane).unwrap());
        let table2 = TableView::at(doc.syntax(), table_start).expect("table");
        let head2 = doc.pane(pane).unwrap().selections().primary().head;
        assert_eq!(table2.cell_at(head2), Some((1, 1)));
    }

    #[test]
    fn navigate_table_vertical_blocked_in_raw_source_and_reading_while_live_fill_and_undo_work() {
        let ragged = "| A | B | C |\n| --- | --- | --- |\n| 1 |\n";
        let mut doc = DocumentSession::new(
            Rope::from(ragged),
            BufferMetadata::default(),
            DialectFlags::pica(),
        );
        let pane = doc.attach_pane();
        let col_c = BufferOffset::new(ragged.find('C').unwrap());

        // RawSource: vertical table navigation is rejected defensively without
        // mutating text, revision, undo history, or caret offset.
        doc.pane_mut(pane)
            .unwrap()
            .set_projection(ProjectionPolicy::RawSource);
        doc.pane_mut(pane)
            .unwrap()
            .set_selections(SelectionSet::caret(col_c));
        let rev_before = doc.revision();
        assert!(!navigate_table(&mut doc, pane, TableNavigation::Below).unwrap());
        assert_eq!(doc.text().to_string(), ragged);
        assert_eq!(doc.revision(), rev_before);
        assert!(!doc.can_undo());
        assert_eq!(doc.pane(pane).unwrap().selections().primary().head, col_c);

        // Also rejected for Above in RawSource.
        let body_one = BufferOffset::new(ragged.find('1').unwrap());
        doc.pane_mut(pane)
            .unwrap()
            .set_selections(SelectionSet::caret(body_one));
        assert!(!navigate_table(&mut doc, pane, TableNavigation::Above).unwrap());
        assert_eq!(doc.text().to_string(), ragged);
        assert_eq!(doc.revision(), rev_before);
        assert!(!doc.can_undo());
        assert_eq!(
            doc.pane(pane).unwrap().selections().primary().head,
            body_one
        );

        // Reading: every table navigation direction is blocked.
        doc.pane_mut(pane)
            .unwrap()
            .set_projection(ProjectionPolicy::Reading);
        doc.pane_mut(pane)
            .unwrap()
            .set_selections(SelectionSet::caret(col_c));
        for dir in [
            TableNavigation::Below,
            TableNavigation::Above,
            TableNavigation::Next,
            TableNavigation::Previous,
        ] {
            assert!(!navigate_table(&mut doc, pane, dir).unwrap());
        }
        assert_eq!(doc.text().to_string(), ragged);
        assert_eq!(doc.revision(), rev_before);
        assert!(!doc.can_undo());

        // LiveWysiwyg: Down from header column 2 fills missing cells in the
        // ragged body row, and a single undo restores the exact original text.
        doc.pane_mut(pane)
            .unwrap()
            .set_projection(ProjectionPolicy::LiveWysiwyg);
        doc.pane_mut(pane)
            .unwrap()
            .set_selections(SelectionSet::caret(col_c));
        assert!(navigate_table(&mut doc, pane, TableNavigation::Below).unwrap());
        assert_ne!(doc.text().to_string(), ragged);
        assert_ne!(doc.revision(), rev_before);
        assert!(doc.can_undo());
        let table = TableView::at(doc.syntax(), BufferOffset::ZERO).expect("table");
        let landed = doc.pane(pane).unwrap().selections().primary().head;
        assert_eq!(table.cell_at(landed), Some((1, 2)));

        doc.undo(Some(pane)).unwrap().unwrap();
        assert_eq!(doc.text().to_string(), ragged);
        assert_eq!(doc.revision(), rev_before);
    }
}
