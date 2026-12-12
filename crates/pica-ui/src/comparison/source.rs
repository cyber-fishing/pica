//! Read both sides once per comparison. The base returned alongside the
//! bytes is the version the user actually saw, even if disk changes again.

use pica_buffer::Rope;
use pica_workspace::{
    FileLister, RecoveryBase, RecoveryEntry, RecoveryStore, ScanCancel, WorkspacePath,
};

use super::PAGE_CHAR_LIMIT;

pub(crate) enum Snapshot {
    Editor(Rope),
    Recovery {
        store: RecoveryStore,
        draft: RecoveryEntry,
        dirty: Option<Rope>,
    },
}

pub(super) struct Loaded {
    pub base: Option<RecoveryBase>,
    pub left: String,
    pub right: String,
    pub blocked: Option<&'static str>,
    pub pages: Option<Pages>,
}

impl Loaded {
    pub fn read(
        lister: FileLister,
        path: &WorkspacePath,
        snapshot: Snapshot,
        cancel: &ScanCancel,
    ) -> Option<Self> {
        if let Snapshot::Recovery {
            store,
            draft,
            dirty: Some(current),
        } = snapshot
        {
            return Some(Self::new(
                current.to_string(),
                store.load_entry(&draft).ok()?.content,
                None,
                Some("comparison.unsaved"),
            ));
        }
        let (bytes, base) = lister.comparison_bytes_cancellable(path, cancel).ok()?;
        if cancel.is_cancelled() {
            return None;
        }
        let mut disk = String::from_utf8(bytes).ok()?;
        if disk.starts_with('\u{feff}') {
            disk.remove(0);
        }
        let (mine, blocked) = match snapshot {
            Snapshot::Editor(text) => (text.to_string(), None),
            Snapshot::Recovery { store, draft, .. } => {
                let draft = store.load_entry(&draft).ok()?;
                let changed = base.len != draft.base.len || base.checksum != draft.base.checksum;
                (
                    draft.content,
                    changed.then_some("comparison.draft_diverged"),
                )
            }
        };
        Some(Self::new(disk, mine, Some(base), blocked))
    }

    pub fn new(
        left: String,
        right: String,
        base: Option<RecoveryBase>,
        blocked: Option<&'static str>,
    ) -> Self {
        let giant = |text: &str| text.lines().any(|line| line.len() > 32_768);
        let pages = (giant(&left) || giant(&right)).then(|| Pages {
            left: page_starts(&left, PAGE_CHAR_LIMIT),
            right: page_starts(&right, PAGE_CHAR_LIMIT),
        });
        Self {
            left,
            right,
            base,
            blocked,
            pages,
        }
    }

    pub fn page(&self, index: usize) -> (&str, &str) {
        fn slice<'a>(text: &'a str, starts: &[usize], index: usize) -> &'a str {
            starts.get(index).map_or("", |&start| {
                &text[start..starts.get(index + 1).copied().unwrap_or(text.len())]
            })
        }
        self.pages
            .as_ref()
            .map_or((&self.left, &self.right), |pages| {
                (
                    slice(&self.left, &pages.left, index),
                    slice(&self.right, &pages.right, index),
                )
            })
    }

    pub fn page_count(&self) -> usize {
        self.pages
            .as_ref()
            .map_or(1, |pages| pages.left.len().max(pages.right.len()))
    }
}

pub(super) struct Pages {
    left: Vec<usize>,
    right: Vec<usize>,
}

/// Prefer line breaks, but count any characters after the last break
/// toward the following page. Retain offsets only, including for long lines.
pub(super) fn page_starts(text: &str, limit: usize) -> Vec<usize> {
    let mut starts = vec![0];
    let mut page_start = 0;
    let mut newline = None;
    for (n, (byte, ch)) in text.char_indices().enumerate() {
        let end = byte + ch.len_utf8();
        if ch == '\n' {
            newline = Some((end, n + 1));
        }
        if n + 1 - page_start == limit.max(1) && end < text.len() {
            let (cut, next) = newline.take().unwrap_or((end, n + 1));
            starts.push(cut);
            page_start = next;
        }
    }
    starts
}
