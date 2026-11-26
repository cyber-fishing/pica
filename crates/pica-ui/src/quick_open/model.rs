//! The palette's pure logic: which rows to show, how the selection moves and
//! which characters of a path to highlight. Nothing here needs a window.

use std::collections::HashSet;
use std::ops::Range;
use std::path::Path;

use pica_settings::{RecentEntry, RecentKind};
use pica_workspace::{WorkspacePath, rank_paths};

/// The most rows the palette ever builds, however large the workspace.
pub(super) const ROW_LIMIT: usize = 50;

/// One listed file and the characters of its path the query matched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Row {
    pub(super) path: WorkspacePath,
    /// Character (not byte) indices into the path.
    pub(super) positions: Vec<usize>,
}

/// The rows for `query`: the best fuzzy matches, or for an empty query the
/// `recent` files that still exist followed by the rest in path order.
pub(super) fn rows_for(
    query: &str,
    paths: &[WorkspacePath],
    recent: &[WorkspacePath],
    limit: usize,
) -> Vec<Row> {
    if query.chars().any(|c| !c.is_whitespace()) {
        return rank_paths(query, paths, limit)
            .into_iter()
            .map(|ranked| Row {
                path: paths[ranked.index].clone(),
                positions: ranked.matched.positions,
            })
            .collect();
    }
    let existing: HashSet<&WorkspacePath> = paths.iter().collect();
    let mut seen: HashSet<&WorkspacePath> = HashSet::new();
    recent
        .iter()
        .filter(|path| existing.contains(path))
        .chain(paths)
        .filter(|path| seen.insert(path))
        .take(limit)
        .map(|path| Row {
            path: path.clone(),
            positions: Vec::new(),
        })
        .collect()
}

/// The selection after one step down or up, wrapping at both ends.
pub(super) fn step(selected: usize, len: usize, down: bool) -> usize {
    if len == 0 {
        0
    } else if down {
        (selected + 1) % len
    } else {
        (selected + len - 1) % len
    }
}

/// The recently opened files that lie inside `root`, newest first, as
/// workspace paths. `resolve` turns a root-relative path into a workspace
/// path (the sandbox gate); entries it refuses are dropped.
pub(crate) fn recent_files(
    recents: &[RecentEntry],
    root: &Path,
    resolve: impl Fn(&str) -> Option<WorkspacePath>,
) -> Vec<WorkspacePath> {
    recents
        .iter()
        .filter(|entry| entry.kind == RecentKind::File)
        .filter_map(|entry| {
            let relative = entry.path.strip_prefix(root).ok()?;
            let parts: Option<Vec<&str>> = relative
                .components()
                .map(|part| part.as_os_str().to_str())
                .collect();
            resolve(&parts?.join("/"))
        })
        .collect()
}

/// The UTF-8 byte ranges of `text` to highlight, given the matched character
/// `positions` of a longer path in which `text` starts at character
/// `offset`. Adjacent characters merge into one range.
pub(super) fn highlight_ranges(
    text: &str,
    offset: usize,
    positions: &[usize],
) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for (index, (byte, c)) in text.char_indices().enumerate() {
        if positions.binary_search(&(offset + index)).is_err() {
            continue;
        }
        let end = byte + c.len_utf8();
        match ranges.last_mut() {
            Some(last) if last.end == byte => last.end = end,
            _ => ranges.push(byte..end),
        }
    }
    ranges
}

#[cfg(test)]
mod tests {
    use pica_workspace::{WorkspaceConfig, WorkspaceSession};

    use super::*;

    fn session() -> (tempfile::TempDir, WorkspaceSession) {
        let dir = tempfile::tempdir().expect("temp dir");
        let session =
            WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("session");
        (dir, session)
    }

    fn paths(session: &WorkspaceSession, names: &[&str]) -> Vec<WorkspacePath> {
        names
            .iter()
            .map(|name| session.resolve(name).expect("inside the workspace"))
            .collect()
    }

    fn names(rows: &[Row]) -> Vec<&str> {
        rows.iter().map(|row| row.path.as_str()).collect()
    }

    #[test]
    fn an_empty_query_lists_recents_first_then_the_rest() {
        let (_dir, session) = session();
        let all = paths(&session, &["a.md", "b.md", "c.md", "d.md"]);
        let recent = paths(&session, &["c.md", "gone.md", "a.md"]);
        let rows = rows_for("  ", &all, &recent, 10);
        assert_eq!(names(&rows), ["c.md", "a.md", "b.md", "d.md"]);
        assert_eq!(names(&rows_for("", &all, &recent, 2)), ["c.md", "a.md"]);
    }

    #[test]
    fn a_query_lists_matches_with_their_positions() {
        let (_dir, session) = session();
        let all = paths(&session, &["读书笔记.md", "日记.md", "notes.md"]);
        let rows = rows_for("笔记", &all, &[], 10);
        assert_eq!(names(&rows), ["读书笔记.md"]);
        assert_eq!(rows[0].positions, [2, 3]);
    }

    #[test]
    fn the_selection_wraps() {
        assert_eq!(step(0, 3, true), 1);
        assert_eq!(step(2, 3, true), 0);
        assert_eq!(step(0, 3, false), 2);
        assert_eq!(step(0, 0, true), 0);
    }

    #[test]
    fn recent_files_keep_only_files_inside_the_workspace() {
        let entry = |path: &str, kind| RecentEntry {
            path: path.into(),
            kind,
        };
        let recents = vec![
            entry("/w/笔记 本/日记.md", RecentKind::File),
            entry("/w/folder", RecentKind::Folder),
            entry("/elsewhere/x.md", RecentKind::File),
            entry("/w/a.md", RecentKind::File),
        ];
        let (_dir, session) = session();
        let found = recent_files(&recents, Path::new("/w"), |relative| {
            session.resolve(relative).ok()
        });
        assert_eq!(
            found.iter().map(WorkspacePath::as_str).collect::<Vec<_>>(),
            ["笔记 本/日记.md", "a.md"]
        );
    }

    #[test]
    fn highlight_ranges_are_byte_ranges_of_the_text_slice() {
        // "读书笔记.md": the name starts at character 0 here.
        assert_eq!(
            highlight_ranges("读书笔记.md", 0, &[2, 3]),
            vec![6..12_usize]
        );
        // The same characters seen from the name of "课/读书笔记.md".
        assert_eq!(
            highlight_ranges("读书笔记.md", 2, &[4, 5, 8]),
            [6..12, 14..15]
        );
        assert_eq!(highlight_ranges("🙂a🙂", 0, &[0, 2]), [0..4, 5..9]);
        assert!(highlight_ranges("abc", 0, &[]).is_empty());
    }
}
