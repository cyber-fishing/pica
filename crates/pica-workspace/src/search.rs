//! Cross-file search (docs §2.2).
//!
//! Matching is delegated to [`FindState`], so the product has a single matcher.
//! Open documents are searched from memory, so unsaved edits are found and stale
//! disk content is not.

use std::collections::HashSet;
use std::ops::Range;
use std::path::PathBuf;

use pica_buffer::{BufferMetadata, BufferOffset, Revision, Rope, TextSource};
use pica_editor::{FindOptions, FindState};

use crate::error::WorkspaceError;
use crate::path::WorkspacePath;
use crate::session::WorkspaceSession;

/// Longest preview, in characters.
const PREVIEW_CHARS: usize = 200;
/// How many characters of context a truncated preview keeps before the match.
const PREVIEW_LEAD: usize = 40;

/// A cross-file search request.
#[derive(Clone, Debug)]
pub struct SearchQuery {
    /// The text or regular expression to find.
    pub pattern: String,
    /// How to match.
    pub options: FindOptions,
    /// Maximum number of hits to return.
    pub limit: usize,
}

/// One match.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    /// The file containing the match.
    pub path: WorkspacePath,
    /// Byte range of the match in the file's text.
    pub range: Range<BufferOffset>,
    /// Zero-based row of the match start.
    pub line: u32,
    /// The matching row without its line terminator, at most 200 characters,
    /// cut around the match when the row is longer.
    pub preview: String,
}

/// The outcome of a cross-file search.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchResults {
    /// Hits in path order, then document order.
    pub hits: Vec<SearchHit>,
    /// Whether more matches exist beyond `limit`.
    pub truncated: bool,
    /// Files that could not be read or are not valid UTF-8.
    pub skipped: Vec<WorkspacePath>,
}

impl WorkspaceSession {
    /// Searches every Markdown file in the workspace.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::Search`] for an invalid pattern.
    pub fn search(&self, query: &SearchQuery) -> Result<SearchResults, WorkspaceError> {
        let mut finder = FindState::new();
        finder
            .set_query(&query.pattern, query.options)
            .map_err(|error| WorkspaceError::Search(error.to_string()))?;

        let mut results = SearchResults::default();
        let mut seen: HashSet<PathBuf> = HashSet::new();
        for path in self.markdown_files()? {
            let Ok(real) = self.checked_real(&path) else {
                results.skipped.push(path);
                continue;
            };
            // The same file reached through a symlink or hard link is searched
            // once; the first path in order wins.
            if !seen.insert(real.clone()) {
                continue;
            }
            let loaded;
            let (text, revision): (&Rope, Revision) = match self.find_open(&path) {
                Some(id) => match self.document(id) {
                    Some(document) => (document.text(), document.revision()),
                    None => continue,
                },
                None => match std::fs::read(&real)
                    .ok()
                    .and_then(|bytes| BufferMetadata::decode(&bytes).ok())
                {
                    Some((rope, _)) => {
                        loaded = rope;
                        (&loaded, Revision::default())
                    }
                    None => {
                        results.skipped.push(path);
                        continue;
                    }
                },
            };
            finder.search(text, revision);
            for range in finder.matches() {
                if results.hits.len() >= query.limit {
                    results.truncated = true;
                    return Ok(results);
                }
                results.hits.push(make_hit(&path, text, range));
            }
        }
        Ok(results)
    }
}

/// Builds the hit for one match.
fn make_hit(path: &WorkspacePath, text: &Rope, range: &Range<BufferOffset>) -> SearchHit {
    let line = text.offset_to_point(range.start).row;
    let preview = text.line_range(line).map_or_else(String::new, |row| {
        let column = range.start.bytes_since(row.start);
        preview(&text.slice(row), column)
    });
    SearchHit {
        path: path.clone(),
        range: range.clone(),
        line,
        preview,
    }
}

/// Cuts `line` to at most [`PREVIEW_CHARS`] characters around the byte
/// `column` where the match starts.
fn preview(line: &str, column: usize) -> String {
    let total = line.chars().count();
    if total <= PREVIEW_CHARS {
        return line.to_owned();
    }
    let match_char = line
        .get(..column)
        .map_or(0, |before| before.chars().count());
    let start = match_char
        .saturating_sub(PREVIEW_LEAD)
        .min(total.saturating_sub(PREVIEW_CHARS));
    line.chars().skip(start).take(PREVIEW_CHARS).collect()
}
