//! GFM pipe tables: cells padded to the column's display width, delimiter
//! cells written out to the same width.
//!
//! A table is rewritten only when it is regular: a leading pipe on every
//! row, as many cells in every row as in the header, a valid delimiter row,
//! and nothing but spaces and tabs as padding. Anything else keeps its bytes.

use std::ops::Range;

use pica_buffer::{BufferOffset, TextSource};
use pica_markdown::{RedElement, RedNode, SyntaxKind, TokenKind};
use unicode_width::UnicodeWidthStr;

use super::sink::Sink;

/// The shortest delimiter cell: `---`, `:--`, `--:` or `:-:`.
const MIN_WIDTH: usize = 3;
/// The index of the delimiter row.
const DELIMITER: usize = 1;

/// The colons of a delimiter cell.
#[derive(Clone, Copy)]
struct Marks {
    left: bool,
    right: bool,
}

impl Marks {
    /// Reads a delimiter cell (`:?-+:?`).
    fn parse(cell: &str) -> Option<Self> {
        let left = cell.starts_with(':');
        let rest = cell.strip_prefix(':').unwrap_or(cell);
        let right = rest.ends_with(':');
        let dashes = rest.strip_suffix(':').unwrap_or(rest);
        (!dashes.is_empty() && dashes.bytes().all(|byte| byte == b'-'))
            .then_some(Self { left, right })
    }

    /// The cell written out to `width` columns.
    fn render(self, width: usize) -> String {
        let colons = usize::from(self.left) + usize::from(self.right);
        format!(
            "{}{}{}",
            if self.left { ":" } else { "" },
            "-".repeat(width.saturating_sub(colons)),
            if self.right { ":" } else { "" }
        )
    }

    /// Pads `cell` to `width` columns the way the column is aligned.
    fn pad(self, cell: &str, width: usize) -> String {
        let gap = width.saturating_sub(cell.width());
        let before = match (self.left, self.right) {
            (false, true) => gap,
            (true, true) => gap / 2,
            _ => 0,
        };
        format!("{}{cell}{}", " ".repeat(before), " ".repeat(gap - before))
    }
}

struct Row {
    /// From the first pipe to just before the line ending.
    span: Range<BufferOffset>,
    cells: Vec<String>,
    trailing_pipe: bool,
}

impl Row {
    fn render(&self, mut cell: impl FnMut(usize, &str) -> String) -> String {
        let mut line = String::from("|");
        for (column, text) in self.cells.iter().enumerate() {
            line.push(' ');
            line.push_str(&cell(column, text));
            line.push_str(" |");
        }
        if !self.trailing_pipe {
            line.pop();
        }
        line.truncate(line.trim_end().len());
        line
    }
}

pub(super) fn plan(sink: &mut Sink<'_>, table: &RedNode) {
    let Some(rows) = rows(sink, table) else {
        return;
    };
    let Some(marks) = rows.get(DELIMITER).and_then(|row| {
        row.cells
            .iter()
            .map(|cell| Marks::parse(cell))
            .collect::<Option<Vec<_>>>()
    }) else {
        return;
    };
    let widths: Vec<usize> = (0..marks.len())
        .map(|column| {
            rows.iter()
                .enumerate()
                .filter(|&(index, _)| index != DELIMITER)
                .filter_map(|(_, row)| row.cells.get(column))
                .map(|cell| cell.width())
                .fold(MIN_WIDTH, usize::max)
        })
        .collect();
    for (index, row) in rows.iter().enumerate() {
        let line = row.render(
            |column, text| match (marks.get(column), widths.get(column)) {
                (Some(marks), Some(&width)) if index == DELIMITER => marks.render(width),
                (Some(marks), Some(&width)) => marks.pad(text, width),
                _ => text.to_owned(),
            },
        );
        sink.replace(row.span.clone(), &line);
    }
}

/// Reads every row, or `None` when the table is not regular.
fn rows(sink: &Sink<'_>, table: &RedNode) -> Option<Vec<Row>> {
    let rows: Vec<Row> = table
        .child_nodes()
        .filter(|row| {
            matches!(
                row.kind(),
                SyntaxKind::TableHeaderRow
                    | SyntaxKind::TableDelimiterRow
                    | SyntaxKind::TableBodyRow
            )
        })
        .map(|row| read_row(sink, &row))
        .collect::<Option<_>>()?;
    let columns = rows.first()?.cells.len();
    (rows.len() > DELIMITER && rows.iter().all(|row| row.cells.len() == columns)).then_some(rows)
}

fn read_row(sink: &Sink<'_>, row: &RedNode) -> Option<Row> {
    let mut start = None;
    let mut end = row.range().end;
    let (mut pipes, mut cells) = (0_usize, Vec::new());
    let mut pipe_closes_cell = false;
    for element in row.children() {
        match element {
            RedElement::Token(token) => match token.kind() {
                TokenKind::Pipe => {
                    pipes += 1;
                    start.get_or_insert(token.range().start);
                    pipe_closes_cell = !cells.is_empty();
                }
                TokenKind::LineEnding => end = token.range().start,
                _ => {}
            },
            RedElement::Node(cell) if cell.kind() == SyntaxKind::TableCell => {
                start?;
                cells.push(content(&sink.text().slice(cell.range()))?);
                pipe_closes_cell = false;
            }
            RedElement::Node(_) => {}
        }
    }
    (pipes == cells.len() + usize::from(pipe_closes_cell)).then_some(Row {
        span: start?..end,
        cells,
        trailing_pipe: pipe_closes_cell,
    })
}

/// The cell text without its padding, or `None` when the text starts or ends
/// in other whitespace (a no-break space is content, not padding).
fn content(cell: &str) -> Option<String> {
    let trimmed = cell.trim_matches([' ', '\t']);
    let odd_edge = |c: Option<char>| c.is_some_and(char::is_whitespace);
    (!odd_edge(trimmed.chars().next()) && !odd_edge(trimmed.chars().next_back()))
        .then(|| trimmed.to_owned())
}
