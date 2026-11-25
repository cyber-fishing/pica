//! Handing each table cell the runs inside its range.
//!
//! The runs of a table leaf tile the whole table, pipes, padding and line
//! endings included, and one run may span several cells (a pipe and the
//! padding on both sides of it are one plain run). A cell's text is therefore
//! the part of each run that lies inside the cell's content range.

use std::ops::Range;

use pica_buffer::BufferOffset;
use pica_editor::{Run, RunStyle};

/// The part of `runs` (sorted, not overlapping) that lies inside `range`,
/// each run cut to it. An empty `range` has no runs.
#[must_use]
pub fn cell_runs(runs: &[Run], range: &Range<BufferOffset>) -> Vec<Run> {
    if range.start >= range.end {
        return Vec::new();
    }
    let first = runs.partition_point(|run| run.range.end <= range.start);
    runs.get(first..)
        .unwrap_or_default()
        .iter()
        .take_while(|run| run.range.start < range.end)
        .map(|run| Run {
            range: run.range.start.max(range.start)..run.range.end.min(range.end),
            ..run.clone()
        })
        .collect()
}

/// `runs` without the syntax of inline markup (emphasis and code delimiters,
/// the backslash of an escape, link destinations): a rendered cell shows only
/// what the markup means.
#[must_use]
pub fn hide_syntax(runs: Vec<Run>) -> Vec<Run> {
    runs.into_iter()
        .filter(|run| !run.style.contains(RunStyle::SYNTAX))
        .collect()
}

#[cfg(test)]
mod tests {
    use pica_buffer::{Rope, TextSource};
    use pica_editor::{DisplayMap, ProjectionPolicy, TableView, present_block};
    use pica_markdown::{DialectFlags, SyntaxTree};

    use super::*;

    /// The shown text of every cell of the first table in `source`, row by
    /// row (the header first), and the table's column count.
    fn cells(source: &str) -> Vec<Vec<String>> {
        let rope = Rope::from(source);
        let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
        let map = DisplayMap::build(&rope, &tree, ProjectionPolicy::LiveWysiwyg, &[], None);
        let table = (0..tree.top_level_count())
            .find_map(|index| {
                let block = present_block(&rope, &tree, &map, index)?;
                block
                    .leaves
                    .into_iter()
                    .find(|leaf| matches!(leaf.kind, pica_editor::LeafKind::Table))
            })
            .expect("a table leaf");
        let view = TableView::at(&tree, table.content_range.start).expect("table view");
        (0..=view.body_row_count())
            .map(|row| {
                (0..view.display_column_count())
                    .map(|column| {
                        let Some(range) = view.cell_range(row, column) else {
                            return String::new();
                        };
                        hide_syntax(cell_runs(&table.runs, &range))
                            .iter()
                            .map(|run| rope.slice(run.range.clone()).into_owned())
                            .collect()
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn plain_cells_get_their_own_text() {
        let rows = cells("| a | b |\n|---|---|\n| c | d |\n");
        assert_eq!(rows, [["a", "b"], ["c", "d"]]);
    }

    #[test]
    fn an_escaped_pipe_stays_in_its_cell_and_loses_the_backslash() {
        let rows = cells("| a\\|b | c |\n|---|---|\n| d | e |\n");
        assert_eq!(rows[0], ["a|b", "c"]);
    }

    #[test]
    fn a_code_span_with_an_escaped_pipe_is_one_code_run() {
        let source = "| `x\\|y` | z |\n|---|---|\n| 1 | 2 |\n";
        let rope = Rope::from(source);
        let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
        let map = DisplayMap::build(&rope, &tree, ProjectionPolicy::LiveWysiwyg, &[], None);
        let block = present_block(&rope, &tree, &map, 0).expect("block");
        let leaf = &block.leaves[0];
        let view = TableView::at(&tree, leaf.content_range.start).expect("table");
        let range = view.cell_range(0, 0).expect("cell");
        let runs = hide_syntax(cell_runs(&leaf.runs, &range));
        assert!(runs.iter().any(|run| run.style.contains(RunStyle::CODE)));
        let shown: String = runs
            .iter()
            .map(|run| rope.slice(run.range.clone()).into_owned())
            .collect();
        assert!(shown.contains('y') && !shown.contains('`'), "{shown:?}");
        assert_eq!(cells(source)[0][1], "z");
    }

    #[test]
    fn inline_styles_survive_and_delimiters_go() {
        let source = "| **b** | *i* |\n|---|---|\n| ~~s~~ | [l](u) |\n";
        let rope = Rope::from(source);
        let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
        let map = DisplayMap::build(&rope, &tree, ProjectionPolicy::LiveWysiwyg, &[], None);
        let block = present_block(&rope, &tree, &map, 0).expect("block");
        let leaf = &block.leaves[0];
        let view = TableView::at(&tree, leaf.content_range.start).expect("table");
        let style_of = |row, column| {
            let range = view.cell_range(row, column).expect("cell");
            hide_syntax(cell_runs(&leaf.runs, &range))
                .first()
                .map(|run| run.style)
        };
        assert_eq!(style_of(0, 0), Some(RunStyle::STRONG));
        assert_eq!(style_of(0, 1), Some(RunStyle::EMPHASIS));
        assert_eq!(style_of(1, 0), Some(RunStyle::STRIKETHROUGH));
        assert_eq!(style_of(1, 1), Some(RunStyle::LINK));
        assert_eq!(cells(source), [["b", "i"], ["s", "l"]]);
    }

    #[test]
    fn cjk_and_emoji_cells_are_cut_on_character_boundaries() {
        let rows = cells("| 你好 | 😀👨\u{200d}👩\u{200d}👧 |\n|---|---|\n| é | x |\n");
        assert_eq!(rows[0], ["你好", "😀👨\u{200d}👩\u{200d}👧"]);
        assert_eq!(rows[1], ["é", "x"]);
    }

    #[test]
    fn crlf_rows_do_not_leak_line_endings_into_cells() {
        let rows = cells("| a | b |\r\n|---|---|\r\n| c | d |\r\n| e | f |\r\n");
        assert_eq!(rows, [["a", "b"], ["c", "d"], ["e", "f"]]);
    }

    #[test]
    fn rows_without_outer_pipes_are_read_like_the_others() {
        let rows = cells("a | b\n--|--\nc | d\n");
        assert_eq!(rows, [["a", "b"], ["c", "d"]]);
    }

    #[test]
    fn short_rows_have_empty_cells_and_long_rows_are_not_cut() {
        let rows = cells("| a | b | c |\n|---|---|---|\n| 1 |\n| 1 | 2 | 3 | 4 |\n");
        assert_eq!(rows[1], ["1", "", "", ""]);
        assert_eq!(rows[2], ["1", "2", "3", "4"]);
    }

    #[test]
    fn an_empty_range_and_runs_outside_it_give_nothing() {
        let run = |start, end| Run {
            range: BufferOffset::new(start)..BufferOffset::new(end),
            style: RunStyle::empty(),
            class: pica_editor::TokenClass::Text,
            link: None,
        };
        let runs = [run(0, 4), run(4, 9)];
        let at = |start, end| BufferOffset::new(start)..BufferOffset::new(end);
        assert!(cell_runs(&runs, &at(3, 3)).is_empty());
        assert!(cell_runs(&runs, &at(9, 12)).is_empty());
        let cut = cell_runs(&runs, &at(2, 6));
        assert_eq!(cut.len(), 2);
        assert_eq!(cut[0].range, at(2, 4));
        assert_eq!(cut[1].range, at(4, 6));
    }
}
