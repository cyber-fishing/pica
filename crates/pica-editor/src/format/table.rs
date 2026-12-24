//! GFM pipe tables: cells padded to the column's display width, delimiter
//! cells written out to the same width.
//!
//! A table is rewritten only when it is regular: a leading pipe on every
//! row, as many cells in every row as in the header, a valid delimiter row,
//! and nothing but spaces and tabs as padding. Anything else keeps its bytes.

use std::ops::Range;

use pica_buffer::{BufferOffset, Rope, TextSource};
use pica_markdown::{RedElement, RedNode, SyntaxKind, TokenKind};
use unicode_width::UnicodeWidthStr;

use super::sink::Sink;

/// True monospace display width of a table cell covering CJK wide characters,
/// multi-scalar ZWJ / VS16 / keycap / flag emoji clusters, and inline math.
pub(super) fn cell_display_width(cell: &str) -> usize {
    if cell.is_ascii() {
        return cell.len();
    }
    let rope = Rope::from(cell);
    let mut width = 0usize;
    let mut cursor = BufferOffset::ZERO;
    let end = rope.end();
    while cursor < end {
        let next = rope.next_grapheme_boundary(cursor);
        if next <= cursor {
            break;
        }
        let cluster = rope.slice(cursor..next);
        width += grapheme_display_width(&cluster);
        cursor = next;
    }
    width
}

fn grapheme_display_width(cluster: &str) -> usize {
    if cluster.is_ascii() {
        return cluster.len();
    }
    let has_emoji_modifier = cluster.chars().any(|c| {
        matches!(
            c,
            '\u{200D}' // ZWJ (e.g. 👨‍👩‍👧)
                | '\u{FE0F}' // VS16 emoji presentation (e.g. ☀️, ❤️)
                | '\u{20E3}' // combining enclosing keycap (e.g. 1️⃣)
        )
    });
    if has_emoji_modifier {
        return 2;
    }
    let mut chars = cluster.chars();
    if let (Some(a), Some(b), None) = (chars.next(), chars.next(), chars.next())
        && ('\u{1F1E6}'..='\u{1F1FF}').contains(&a)
        && ('\u{1F1E6}'..='\u{1F1FF}').contains(&b)
    {
        return 2;
    }
    cluster.width()
}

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

    /// Returns the number of spaces before and after `cell` to pad it to
    /// `width` columns according to the column's alignment.
    fn padding(self, cell: &str, width: usize) -> (usize, usize) {
        let gap = width.saturating_sub(cell_display_width(cell));
        let before = match (self.left, self.right) {
            (false, true) => gap,
            (true, true) => gap / 2,
            _ => 0,
        };
        (before, gap - before)
    }
}

struct Cell {
    /// Full span of the `TableCell` node (including leading and trailing padding).
    range: Range<BufferOffset>,
    /// Span of the trimmed cell text inside `range` (empty when the cell is blank).
    content_range: Range<BufferOffset>,
    text: String,
}

struct Row {
    /// End of the row just before its line ending (or end of buffer).
    end: BufferOffset,
    pipes: Vec<Range<BufferOffset>>,
    cells: Vec<Cell>,
    trailing_pipe: bool,
}

pub(super) fn plan(sink: &mut Sink<'_>, table: &RedNode) {
    let Some(rows) = rows(sink, table) else {
        return;
    };
    let Some(marks) = rows.get(DELIMITER).and_then(|row| {
        row.cells
            .iter()
            .map(|cell| Marks::parse(&cell.text))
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
                .map(|cell| cell_display_width(&cell.text))
                .fold(MIN_WIDTH, usize::max)
        })
        .collect();
    for (index, row) in rows.iter().enumerate() {
        plan_row(sink, row, index == DELIMITER, &marks, &widths);
    }
}

fn plan_row(sink: &mut Sink<'_>, row: &Row, is_delimiter: bool, marks: &[Marks], widths: &[usize]) {
    for (column, cell) in row.cells.iter().enumerate() {
        let (Some(&mark), Some(&width)) = (marks.get(column), widths.get(column)) else {
            continue;
        };
        let next_pipe = row.pipes.get(column + 1);
        if is_delimiter {
            replace_minimal(sink, cell.range.start..cell.content_range.start, " ");
            let rendered = mark.render(width);
            replace_minimal(sink, cell.content_range.clone(), &rendered);
            plan_trailing_pad(sink, cell.content_range.end, next_pipe, row.end, " ");
            continue;
        }
        if cell.text.is_empty() {
            if next_pipe.is_none() {
                sink.delete(cell.range.start..row.end);
            } else {
                let desired = " ".repeat(width + 2);
                replace_minimal(sink, cell.range.clone(), &desired);
            }
            continue;
        }
        let (before, after) = mark.padding(&cell.text, width);
        let desired_before = " ".repeat(1 + before);
        replace_minimal(
            sink,
            cell.range.start..cell.content_range.start,
            &desired_before,
        );
        let desired_after = " ".repeat(after + 1);
        plan_trailing_pad(
            sink,
            cell.content_range.end,
            next_pipe,
            row.end,
            &desired_after,
        );
    }
    if row.trailing_pipe
        && let Some(last_pipe) = row.pipes.last()
    {
        sink.delete(last_pipe.end..row.end);
    }
}

/// Emits the trailing padding edit after `content_end`. When the cell has no
/// existing trailing padding before `next_pipe` (`|a|`), the pipe token itself
/// is replaced with `"{desired}|"` so a caret positioned right after `a`
/// stays right after `a` (`offset == start`) instead of being pushed past the
/// inserted padding by `Bias::Right`.
fn plan_trailing_pad(
    sink: &mut Sink<'_>,
    content_end: BufferOffset,
    next_pipe: Option<&Range<BufferOffset>>,
    row_end: BufferOffset,
    desired: &str,
) {
    let Some(pipe) = next_pipe else {
        sink.delete(content_end..row_end);
        return;
    };
    if content_end == pipe.start {
        if !desired.is_empty() {
            let mut replacement = String::with_capacity(desired.len() + 1);
            replacement.push_str(desired);
            replacement.push('|');
            sink.replace(pipe.clone(), &replacement);
        }
    } else {
        replace_minimal(sink, content_end..pipe.start, desired);
    }
}

/// Replaces `range` with `desired`, stripping any shared byte prefix and
/// suffix (on UTF-8 character boundaries) so untouched whitespace or delimiter
/// characters keep their original offsets.
fn replace_minimal(sink: &mut Sink<'_>, range: Range<BufferOffset>, desired: &str) {
    let existing = sink.text().slice(range.clone());
    if existing == desired {
        return;
    }
    let existing_bytes = existing.as_bytes();
    let desired_bytes = desired.as_bytes();
    let mut prefix = existing_bytes
        .iter()
        .zip(desired_bytes)
        .take_while(|(a, b)| a == b)
        .count();
    while prefix > 0 && (!existing.is_char_boundary(prefix) || !desired.is_char_boundary(prefix)) {
        prefix -= 1;
    }
    let max_suffix = (existing.len() - prefix).min(desired.len() - prefix);
    let mut suffix = existing_bytes[existing.len() - max_suffix..]
        .iter()
        .rev()
        .zip(desired_bytes[desired.len() - max_suffix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    while suffix > 0
        && (!existing.is_char_boundary(existing.len() - suffix)
            || !desired.is_char_boundary(desired.len() - suffix))
    {
        suffix -= 1;
    }
    let edit_start = range.start + prefix;
    let edit_end = BufferOffset::new(range.end.get() - suffix);
    let replacement = &desired[prefix..desired.len() - suffix];
    sink.replace(edit_start..edit_end, replacement);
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
    let mut end = row.range().end;
    let mut pipes = Vec::new();
    let mut cells = Vec::new();
    let mut pipe_closes_cell = false;
    for element in row.children() {
        match element {
            RedElement::Token(token) => match token.kind() {
                TokenKind::Pipe => {
                    pipes.push(token.range());
                    pipe_closes_cell = !cells.is_empty();
                }
                TokenKind::LineEnding => end = token.range().start,
                _ => {}
            },
            RedElement::Node(cell) if cell.kind() == SyntaxKind::TableCell => {
                if pipes.is_empty() {
                    return None;
                }
                let range = cell.range();
                let raw = sink.text().slice(range.clone());
                let (content_range, text) = content(&raw, range.start)?;
                cells.push(Cell {
                    range,
                    content_range,
                    text,
                });
                pipe_closes_cell = false;
            }
            RedElement::Node(_) => {}
        }
    }
    let valid_layout = pipes.len() == cells.len() + usize::from(pipe_closes_cell)
        && cells.iter().enumerate().all(|(index, cell)| {
            pipes
                .get(index)
                .is_some_and(|left| left.end == cell.range.start)
                && pipes
                    .get(index + 1)
                    .is_none_or(|right| cell.range.end == right.start)
                && cell.range.end <= end
        });
    valid_layout.then_some(Row {
        end,
        pipes,
        cells,
        trailing_pipe: pipe_closes_cell,
    })
}

/// The cell text without its padding plus its source span, or `None` when the
/// text starts or ends in other whitespace (a no-break space is content, not
/// padding).
fn content(cell: &str, start: BufferOffset) -> Option<(Range<BufferOffset>, String)> {
    let after_lead = cell.trim_start_matches([' ', '\t']);
    let lead = cell.len() - after_lead.len();
    let trimmed = after_lead.trim_end_matches([' ', '\t']);
    let odd_edge = |c: Option<char>| c.is_some_and(char::is_whitespace);
    if odd_edge(trimmed.chars().next()) || odd_edge(trimmed.chars().next_back()) {
        return None;
    }
    let content_start = start + lead;
    let content_end = content_start + trimmed.len();
    Some((content_start..content_end, trimmed.to_owned()))
}
