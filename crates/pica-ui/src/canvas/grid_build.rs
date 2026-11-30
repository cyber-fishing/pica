//! Laying a table out as a grid: shape every cell, decide the column widths,
//! wrap the cells that do not fit and place everything.

use pica_buffer::{BufferOffset, Rope};
use pica_editor::{ColumnAlignment, Leaf, LeafKind, TableView};

use crate::canvas::build::BuildContext;
use crate::canvas::grid::{Grid, GridCell, TableDep};
use crate::canvas::layout::{LeafLayout, MathDep, Row};
use crate::canvas::shape::{RowMetrics, TextSpec, shape_rows, shape_text};
use crate::canvas::style::{LeafStyle, Mode, cell_style};
use crate::canvas::textmap::{BlockOffset, LeafText};
use crate::math::inline::{self, Placeholder};
use crate::table::{cells, reveal, widths};

/// The wrap width that never wraps, to measure the natural width of a cell.
const NO_WRAP: f32 = 1.0e6;
/// How much wider than its column a cell may be before it is wrapped.
const WRAP_TOLERANCE: f32 = 0.5;

/// The table to lay out and where it goes.
pub(super) struct GridInput<'a> {
    /// The document text.
    pub text: &'a Rope,
    /// The start of the top-level block.
    pub origin: BufferOffset,
    /// The table's leaf, whose runs hold the cell text.
    pub leaf: &'a Leaf,
    /// The table's structure.
    pub view: &'a TableView,
    /// The top of the leaf in the block.
    pub top: f32,
    /// The left edge of the leaf after the container indent.
    pub indent: f32,
}

/// A shaped cell waiting for its column width.
struct Prepared {
    range: std::ops::Range<BufferOffset>,
    style: LeafStyle,
    shaped: LeafText,
    placeholders: Vec<Placeholder>,
    rows: Vec<Row>,
    height: f32,
    natural: f32,
}

/// How a table leaf is presented in Live mode. An active selection stays in the
/// grid for cell editing; `TableDep` still tracks that transient focus so the
/// active cell can reveal its short inline delimiters without replacing the
/// whole table by a source block.
pub(super) fn layout_table(
    cx: &BuildContext<'_>,
    text: &Rope,
    (origin, leaf): (BufferOffset, &Leaf),
    top: f32,
    indent: f32,
    deps: &mut Vec<MathDep>,
) -> (Option<Grid>, Option<TableDep>) {
    if cx.mode != Mode::Live || !matches!(leaf.kind, LeafKind::Table) {
        return (None, None);
    }
    let Some(view) = TableView::at(cx.syntax, leaf.content_range.start) else {
        return (None, None);
    };
    if view.range().start != leaf.content_range.start {
        return (None, None);
    }
    let range = crate::reveal::block_range(text, &view.range());
    let revealed = reveal::is_revealed(cx.math.reveal, &range);
    let dep = TableDep {
        range: BlockOffset::relative(origin, range.start)..BlockOffset::relative(origin, range.end),
        revealed,
    };
    let input = GridInput {
        text,
        origin,
        leaf,
        view: &view,
        top,
        indent,
    };
    (layout_grid(cx, &input, deps), Some(dep))
}

/// Lays `input` out as a grid; `None` for a table without columns.
pub(super) fn layout_grid(
    cx: &BuildContext<'_>,
    input: &GridInput<'_>,
    deps: &mut Vec<MathDep>,
) -> Option<Grid> {
    let theme = cx.theme;
    let columns = input.view.display_column_count();
    if columns == 0 {
        return None;
    }
    let row_count = input.view.body_row_count() + 1;
    let line_height = theme.base_font_size * theme.line_height_ratio;
    let (pad_x, pad_y) = (theme.table_cell_padding_x, theme.table_cell_padding_y);

    // A missing cell of a short row sits where the cells before it ended.
    let mut anchor = input.view.range().start;
    let mut cells = Vec::with_capacity(row_count * columns);
    let mut missing = Vec::new();
    for row in 0..row_count {
        for column in 0..columns {
            let range = match input.view.cell_range(row, column) {
                Some(range) => {
                    anchor = anchor.max(range.end);
                    range
                }
                None => {
                    missing.push(row * columns + column);
                    anchor..anchor
                }
            };
            cells.push(prepare(cx, input, row == 0, range, deps));
        }
    }

    let naturals: Vec<f32> = (0..columns)
        .map(|column| {
            cells
                .iter()
                .skip(column)
                .step_by(columns)
                .map(|cell| cell.natural)
                .fold(0.0, f32::max)
        })
        .collect();
    let room = (cx.width - input.indent - 2.0 * pad_x * columns as f32).max(0.0);
    let inner = widths::column_widths(&naturals, room, theme.table_min_column_width);
    for (at, cell) in cells.iter_mut().enumerate() {
        let width = inner.get(at % columns).copied().unwrap_or(0.0);
        if cell.natural > width + WRAP_TOLERANCE {
            rewrap(cx, cell, width, line_height);
        }
    }

    let mut column_edges = vec![input.indent];
    for width in &inner {
        let last = column_edges.last().copied().unwrap_or(input.indent);
        column_edges.push(last + width + 2.0 * pad_x);
    }
    let mut row_edges = vec![input.top];
    for row in cells.chunks(columns) {
        let tallest = row
            .iter()
            .map(|cell| cell.height)
            .fold(line_height, f32::max);
        let last = row_edges.last().copied().unwrap_or(input.top);
        row_edges.push(last + tallest + 2.0 * pad_y);
    }

    let placed = cells
        .into_iter()
        .enumerate()
        .map(|(at, cell)| {
            let (row, column) = (at / columns, at % columns);
            let left = column_edges.get(column).copied().unwrap_or(input.indent);
            let top = row_edges.get(row).copied().unwrap_or(input.top);
            let bottom = row_edges.get(row + 1).copied().unwrap_or(top);
            let width = inner.get(column).copied().unwrap_or(0.0);
            let alignment = input.view.alignments().get(column).copied();
            let spare = (width - cell.natural.min(width)).max(0.0);
            let shift = match alignment {
                Some(ColumnAlignment::Right) => spare,
                Some(ColumnAlignment::Center) => spare / 2.0,
                _ => 0.0,
            };
            GridCell {
                row,
                column,
                text: place(
                    cx,
                    input.origin,
                    cell,
                    (left + pad_x + shift, top + pad_y),
                    (left, top, bottom - top),
                ),
                missing: missing.contains(&at),
            }
        })
        .collect();
    Some(Grid {
        cells: placed,
        column_edges,
        row_edges,
        columns,
        line_height,
    })
}

/// Shapes the cell at `range` on one line per paragraph line, unwrapped.
fn prepare(
    cx: &BuildContext<'_>,
    input: &GridInput<'_>,
    header: bool,
    range: std::ops::Range<BufferOffset>,
    deps: &mut Vec<MathDep>,
) -> Prepared {
    let theme = cx.theme;
    let style = cell_style(header);
    let font_size = theme.base_font_size;
    let runs = cells::cell_runs(&input.leaf.runs, &range);
    let cell_leaf = Leaf {
        range: range.clone(),
        content_range: range.clone(),
        kind: LeafKind::Paragraph,
        containers: Vec::new(),
        runs,
    };
    let formulas = inline::plan(
        &cx.math,
        input.text,
        input.origin,
        &cell_leaf,
        (font_size, theme.text),
        deps,
    );
    let shaped = shape_text(
        cx,
        input.text,
        TextSpec {
            origin: input.origin,
            fallback: range.start,
            runs: &cell_leaf.runs,
            formulas: &formulas,
            scopes: &[],
            tail: None,
            strip_syntax: true,
        },
        (&style, font_size),
    );
    let placeholders = inline::placeholders(&shaped, input.origin, &formulas);
    let metrics = RowMetrics {
        font_size,
        line_height: font_size * theme.line_height_ratio,
        width: NO_WRAP,
        blank_row: None,
    };
    let (rows, height) = shape_rows(cx, &shaped, &style, &metrics, &placeholders);
    let natural = rows
        .iter()
        .map(|row| f32::from(row.line.unwrapped_layout.width))
        .fold(0.0, f32::max);
    Prepared {
        range,
        style,
        shaped,
        placeholders,
        rows,
        height,
        natural,
    }
}

/// Shapes `cell` again wrapped to `width`.
fn rewrap(cx: &BuildContext<'_>, cell: &mut Prepared, width: f32, line_height: f32) {
    let metrics = RowMetrics {
        font_size: cx.theme.base_font_size,
        line_height,
        width: width.max(1.0),
        blank_row: None,
    };
    let (rows, height) = shape_rows(cx, &cell.shaped, &cell.style, &metrics, &cell.placeholders);
    cell.rows = rows;
    cell.height = height;
}

/// The finished layout of a cell: its text at `(text_left, text_top)` and its
/// box at `(box_left, top, height)`, all block-local.
fn place(
    cx: &BuildContext<'_>,
    origin: BufferOffset,
    cell: Prepared,
    (text_left, text_top): (f32, f32),
    (box_left, top, height): (f32, f32, f32),
) -> LeafLayout {
    let mut layout = LeafLayout {
        range: BlockOffset::relative(origin, cell.range.start)
            ..BlockOffset::relative(origin, cell.range.end),
        top,
        height,
        box_left,
        text_left,
        text_top,
        surface: None,
        rule: false,
        decorations: Vec::new(),
        rows: cell.rows,
        map: cell.shaped.map,
        math: Vec::new(),
        media: Vec::new(),
        players: Vec::new(),
        mermaid: Vec::new(),
        grid: None,
        table: None,
        frontmatter: None,
        newline_width: cx.theme.base_font_size * 0.4,
        // A cell has no line break after it to select.
        at_document_end: true,
    };
    layout.math = layout.place_inline(&cell.placeholders);
    layout
}
