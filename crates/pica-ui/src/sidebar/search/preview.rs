//! How one search hit's line is shown: trimmed, marked where text was cut,
//! with the match range the view highlights.

use std::ops::Range;

use pica_workspace::SearchHit;

/// The marker shown where a preview was cut from a longer row.
const ELLIPSIS: &str = "…";

/// A hit's display line and the byte range of the match inside it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HitPreview {
    /// The text to draw.
    pub text: String,
    /// Byte range of the match inside `text`, always on char boundaries.
    pub highlight: Range<usize>,
}

impl HitPreview {
    /// Builds the display line of `hit`: surrounding whitespace is trimmed
    /// (never into the match) and an ellipsis marks each cut end.
    #[must_use]
    pub fn of(hit: &SearchHit) -> Self {
        let matched = &hit.preview_match;
        let preview = hit.preview.as_str();
        let first = (preview.len() - preview.trim_start().len()).min(matched.start);
        let last = preview.trim_end().len().max(matched.end);
        let body = preview.get(first..last).unwrap_or_default();
        let lead = if hit.preview_start > 0 { ELLIPSIS } else { "" };
        let tail = if hit.preview_cut_end { ELLIPSIS } else { "" };
        Self {
            text: format!("{lead}{body}{tail}"),
            highlight: lead.len() + matched.start - first..lead.len() + matched.end - first,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pica_buffer::BufferOffset;
    use pica_workspace::{WorkspaceConfig, WorkspaceSession};

    fn hit(preview: &str, matched: Range<usize>, start: usize, cut_end: bool) -> SearchHit {
        let dir = tempfile::tempdir().expect("temp dir");
        let session =
            WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("workspace");
        SearchHit {
            path: session.resolve("a.md").expect("resolve"),
            range: BufferOffset::new(0)..BufferOffset::new(1),
            line: 0,
            preview: preview.to_owned(),
            preview_start: start,
            preview_cut_end: cut_end,
            preview_match: matched,
            revision: None,
        }
    }

    fn highlighted(preview: &HitPreview) -> &str {
        &preview.text[preview.highlight.clone()]
    }

    #[test]
    fn a_short_row_is_trimmed_and_the_match_follows() {
        let preview = HitPreview::of(&hit("   正文 needle 🙂  ", 10..16, 0, false));
        assert_eq!(preview.text, "正文 needle 🙂");
        assert_eq!(highlighted(&preview), "needle");
    }

    #[test]
    fn cut_ends_get_an_ellipsis_and_the_match_moves_with_it() {
        let preview = HitPreview::of(&hit("界界needle🙂", 6..12, 40, true));
        assert_eq!(preview.text, "…界界needle🙂…");
        assert_eq!(highlighted(&preview), "needle");
    }

    #[test]
    fn a_whitespace_match_is_never_trimmed_away() {
        let preview = HitPreview::of(&hit("a   b", 1..4, 0, false));
        assert_eq!(highlighted(&preview), "   ");
    }

    #[test]
    fn a_table_row_keeps_its_pipes() {
        let preview = HitPreview::of(&hit("| 名称 | needle |", 11..17, 0, false));
        assert_eq!(preview.text, "| 名称 | needle |");
        assert_eq!(highlighted(&preview), "needle");
    }
}
