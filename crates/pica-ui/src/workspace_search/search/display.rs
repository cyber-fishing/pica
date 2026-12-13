//! Flatten visible hits only on publication or disclosure changes. The same
//! sequence supplies the keyboard order and the virtual list.
use super::{Arc, SearchRow, WorkspacePath};
use std::collections::BTreeSet;

#[derive(Default)]
pub(in crate::workspace_search) struct DisplayRows {
    pub rows: Arc<Vec<SearchRow>>,
    pub items: Vec<Item>,
    /// (index in search rows, index in visible list) for each navigable hit.
    pub hits: Vec<(usize, usize)>,
    pub count: usize,
    pub version: u64,
}

#[derive(Clone, Copy)]
pub(in crate::workspace_search) struct Item {
    pub source: usize,
    pub ordinal: usize,
    pub file: usize,
    pub last: bool,
    pub disclosure: Option<bool>,
}

impl Item {
    pub fn key(self) -> String {
        if self.disclosure.is_some() {
            format!("search-group-toggle-{}", self.file)
        } else {
            format!("search-result-{}", self.source)
        }
    }

    pub const fn estimate(self) -> f32 {
        let row = if self.disclosure.is_some() {
            26.
        } else if self.source == self.file {
            33.
        } else {
            44.
        };
        if self.last { row + 9. } else { row }
    }
}

impl DisplayRows {
    pub fn new(
        rows: Arc<Vec<SearchRow>>,
        expanded: &BTreeSet<WorkspacePath>,
        version: u64,
    ) -> Self {
        let mut items = Vec::with_capacity(rows.len());
        let mut hits = Vec::new();
        let mut file = 0;
        let mut ordinal = 0;
        while let Some(SearchRow::File { path, count }) = rows.get(file) {
            let open = expanded.contains(path);
            let shown = if open { *count } else { 1 };
            for n in 0..=shown {
                let source = file + n;
                if n > 0 {
                    hits.push((source, items.len()));
                }
                items.push(Item {
                    source,
                    ordinal,
                    file,
                    last: n == shown && *count == 1,
                    disclosure: None,
                });
                ordinal += 1;
            }
            if *count > 1 {
                items.push(Item {
                    source: file,
                    ordinal,
                    file,
                    last: true,
                    disclosure: Some(open),
                });
            }
            file += count + 1;
        }
        Self {
            rows,
            items,
            hits,
            count: ordinal,
            version,
        }
    }
}
