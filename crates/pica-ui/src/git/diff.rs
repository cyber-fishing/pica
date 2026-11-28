//! A loaded diff, ready to paint line by line.

use gpui::SharedString;
use pica_git::{DiffLine, DiffText};

use super::view_model::FileRow;

/// The diff of the selected file, one entry per line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffView {
    /// The file the diff belongs to.
    pub row: FileRow,
    /// Each line with how to colour it.
    pub lines: Vec<(DiffLine, SharedString)>,
    /// Whether the diff was cut at the size limit.
    pub truncated: bool,
}

impl DiffView {
    pub(crate) fn new(row: FileRow, diff: DiffText) -> Self {
        Self {
            row,
            lines: diff
                .text
                .lines()
                .map(|line| (DiffLine::of(line), SharedString::from(line.to_owned())))
                .collect(),
            truncated: diff.truncated,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::git::Section;

    #[test]
    fn lines_keep_their_kind_and_unicode() {
        let row = FileRow {
            path: PathBuf::from("笔记 🙂.md"),
            section: Section::Changes,
            badge: "M",
            untracked: false,
            deleted: false,
            conflict: None,
            original: None,
        };
        let view = DiffView::new(
            row,
            DiffText {
                text: "@@ -1 +1 @@\n-旧\n+新 🙂\n 不变\n".to_owned(),
                truncated: false,
            },
        );
        let kinds: Vec<_> = view.lines.iter().map(|(kind, _)| *kind).collect();
        assert_eq!(
            kinds,
            [
                DiffLine::Hunk,
                DiffLine::Removed,
                DiffLine::Added,
                DiffLine::Context
            ]
        );
        assert_eq!(view.lines[2].1, "+新 🙂");
    }
}
