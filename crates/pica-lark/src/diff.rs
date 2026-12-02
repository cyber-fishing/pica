//! A bounded line diff for showing how a note and its remote differ. It
//! compares text lines only; it is not a Markdown reader.

use similar::{ChangeTag, TextDiff};

/// How one shown line relates the two texts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineChange {
    /// In both.
    Same,
    /// Only in the first (the note).
    Removed,
    /// Only in the second (the remote).
    Added,
}

/// One line of a diff, or a run of unchanged lines that is not shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffLine {
    /// A shown line, without its line ending.
    Line(LineChange, String),
    /// This many lines are left out.
    Skipped(usize),
}

/// The changed lines of `old` → `new` with `context` unchanged lines around
/// each change, at most `max_lines` shown lines; the rest is `Skipped`.
#[must_use]
pub fn line_diff(old: &str, new: &str, context: usize, max_lines: usize) -> Vec<DiffLine> {
    let diff = TextDiff::from_lines(old, new);
    let mut lines = Vec::new();
    let mut shown = 0;
    let mut hidden = 0;
    let mut cursor = 0;
    for group in diff.grouped_ops(context) {
        let Some(first) = group.first() else {
            continue;
        };
        let start = first.old_range().start;
        if start > cursor {
            lines.push(DiffLine::Skipped(start - cursor));
        }
        for operation in &group {
            for change in diff.iter_changes(operation) {
                if shown == max_lines {
                    hidden += 1;
                    continue;
                }
                let kind = match change.tag() {
                    ChangeTag::Equal => LineChange::Same,
                    ChangeTag::Delete => LineChange::Removed,
                    ChangeTag::Insert => LineChange::Added,
                };
                let text = change.value().trim_end_matches(['\r', '\n']).to_owned();
                lines.push(DiffLine::Line(kind, text));
                shown += 1;
            }
            cursor = operation.old_range().end;
        }
    }
    if hidden > 0 {
        lines.push(DiffLine::Skipped(hidden));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_are_shown_with_context_and_the_rest_is_skipped() {
        let old = "一\r\n二\n三\n四\n五 🙂\n六\n";
        let new = "一\r\n二\n三\n四\n五 远端\n六\n";
        let lines = line_diff(old, new, 1, 100);
        assert_eq!(
            lines,
            [
                DiffLine::Skipped(3),
                DiffLine::Line(LineChange::Same, "四".to_owned()),
                DiffLine::Line(LineChange::Removed, "五 🙂".to_owned()),
                DiffLine::Line(LineChange::Added, "五 远端".to_owned()),
                DiffLine::Line(LineChange::Same, "六".to_owned()),
            ]
        );
        assert!(
            line_diff(old, old, 3, 100).is_empty(),
            "no change, nothing shown"
        );
    }

    #[test]
    fn the_shown_lines_are_bounded() {
        let old: String = (0..50).map(|n| format!("a{n}\n")).collect();
        let new: String = (0..50).map(|n| format!("b{n}\n")).collect();
        let lines = line_diff(&old, &new, 0, 10);
        assert_eq!(lines.len(), 11);
        assert_eq!(lines.last(), Some(&DiffLine::Skipped(90)));
    }
}
