//! A preview belongs to one active document revision and one history version.
//! Only small comparisons are prepared immediately. Large comparisons run on
//! the Rune worker pool and visible rows never own an entire document.

use super::*;
use crate::async_slot::{TaskSlot, lock_mutex};
use pica_buffer::{Revision, Rope};
use pica_workspace::DocumentId;

const SYNC_BYTES: usize = 8 * 1024;
const ROW_BYTES: usize = 1536;
const ROW_LINES: usize = 16;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct HistoryTarget {
    pub document: DocumentId,
    pub revision: Revision,
    pub snapshot: u64,
}

pub(super) struct Piece {
    pub(super) hunk: usize,
    pub(super) before: Range<usize>,
    pub(super) after: Range<usize>,
    pub(super) first: bool,
}

pub(crate) struct Prepared {
    pub(crate) target: HistoryTarget,
    pub(crate) snapshot: Arc<HistorySnapshot>,
    pub(crate) hunks: Vec<HistoryHunk>,
    pub(super) chunks: Vec<Range<usize>>,
    pub(super) pieces: Vec<Piece>,
    pub(super) live_len: usize,
    pub(super) live_hash: u64,
}

/// Prefer whole lines and keep the original byte ranges even for mixed CRLF,
/// CJK and a single long unbroken line. Empty slices denote absent diff sides.
fn chunks(mut text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut offset = 0;
    while !text.is_empty() {
        let end = text.floor_char_boundary(ROW_BYTES.min(text.len()));
        let mut splits = text[..end]
            .match_indices('\n')
            .map(|(i, _)| i + 1)
            .take(ROW_LINES);
        let mut take = splits.by_ref().nth(ROW_LINES - 1).unwrap_or_else(|| {
            if end == text.len() {
                end
            } else {
                text[..end].rfind('\n').map_or(end, |i| i + 1)
            }
        });
        if take < text.len() && !text[..take].ends_with('\n') {
            // Keep common combining runs and emoji sequences on one row.
            use unicode_segmentation::UnicodeSegmentation as _;
            if let Some((at, _)) = text[..take].grapheme_indices(true).next_back()
                && at > 0
            {
                take = at;
            }
        }
        out.push(offset..offset + take);
        offset += take;
        text = &text[take..];
    }
    out
}

impl Prepared {
    fn build(target: HistoryTarget, snapshot: Arc<HistorySnapshot>, live: &Rope) -> Self {
        let source = &snapshot.content;
        let (live_hash, hunks) = if matches_rope(source, live) {
            (fnv1a_u64(source.as_bytes()), Vec::new())
        } else {
            let current = live.to_string();
            (
                fnv1a_u64(current.as_bytes()),
                compute_history_hunks(source, &current),
            )
        };
        let mut pieces = Vec::new();
        for (index, hunk) in hunks.iter().enumerate() {
            let before = chunks(&hunk.before);
            let after = chunks(&hunk.after);
            for part in 0..before.len().max(after.len()) {
                pieces.push(Piece {
                    hunk: index,
                    before: before.get(part).cloned().unwrap_or_default(),
                    after: after.get(part).cloned().unwrap_or_default(),
                    first: part == 0,
                });
            }
        }
        let chunks = chunks(source);
        Self {
            target,
            snapshot,
            hunks,
            pieces,
            chunks,
            live_len: live.len(),
            live_hash,
        }
    }
}

pub(super) fn matches_rope(mut text: &str, live: &Rope) -> bool {
    text.len() == live.len()
        && live.chunks().all(|part| {
            let Some(rem) = text.strip_prefix(part) else {
                return false;
            };
            text = rem;
            true
        })
}

#[derive(Default)]
pub(crate) struct LocalHistoryUiState {
    pub open: bool,
    pub selected_id: Option<u64>,
    pub diff_mode: HistoryDiffMode,
    document: Option<DocumentId>,
    path: String,
    requested: Option<HistoryTarget>,
    prepared: Option<Arc<Prepared>>,
    ticket: Option<Arc<()>>,
    worker: TaskSlot<Option<Prepared>>,
}

impl LocalHistoryUiState {
    pub(crate) fn dismiss(&mut self) {
        if self.open || self.document.is_some() {
            let mode = self.diff_mode;
            *self = Self::default();
            self.diff_mode = mode;
        }
    }

    pub(crate) fn open_for(&mut self, id: DocumentId, path: String, selected_id: Option<u64>) {
        self.dismiss();
        self.open = true;
        self.document = Some(id);
        self.path = path;
        self.selected_id = selected_id;
    }

    pub(crate) fn is_for(&self, doc: DocumentId, path: &str) -> bool {
        self.open && self.document == Some(doc) && self.path == path
    }

    pub(crate) fn ready(&self, id: DocumentId, rev: Revision) -> Option<&Arc<Prepared>> {
        let result = self.prepared.as_ref()?;
        (result.target.document == id
            && result.target.revision == rev
            && self.selected_id == Some(result.target.snapshot))
        .then_some(result)
    }

    pub(super) fn busy(&self) -> bool {
        self.worker.is_running()
    }

    /// Called by the host poller. A closed dialog drops its worker channel, so
    /// even a late reply cannot keep a previous note alive in a hidden window.
    pub(crate) fn refresh(
        &mut self,
        store: &LocalHistoryStore,
        id: DocumentId,
        doc: &DocumentSession,
    ) -> bool {
        let selected = self
            .selected_id
            .or_else(|| store.snapshots(&self.path).first().map(|s| s.id));
        self.selected_id = selected;
        let requested = selected.and_then(|snapshot| {
            store.find(&self.path, snapshot).map(|_| HistoryTarget {
                document: id,
                revision: doc.revision(),
                snapshot,
            })
        });
        if requested == self.requested {
            if let Some(value) = self.worker.poll() {
                self.prepared = value.map(Arc::new);
                self.ticket = None;
                return true;
            }
            return false;
        }
        self.worker.cancel();
        self.ticket = None;
        self.requested = requested;
        self.prepared = None;
        let Some(target) = requested else {
            return true;
        };
        let Some(snap) = store.find(&self.path, target.snapshot).cloned() else {
            return true;
        };
        if doc.text().len().saturating_add(snap.content.len()) <= SYNC_BYTES {
            self.prepared = Some(Arc::new(Prepared::build(target, snap, doc.text())));
        } else {
            if let Some(wake) = lock_mutex(&store.waker).clone() {
                self.worker.install_waker(wake);
            }
            let ticket = Arc::new(());
            let weak = Arc::downgrade(&ticket);
            let live = doc.text().clone();
            let started = self.worker.start("pica-history-preview", move || {
                if weak.strong_count() == 0 {
                    return None;
                }
                let result = Prepared::build(target, snap, &live);
                (weak.strong_count() != 0).then_some(result)
            });
            if started.is_ok() {
                self.ticket = Some(ticket);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshot_fragments_are_lossless_and_bounded_for_long_lines_emoji_and_crlf() {
        for s in [
            "🌊x👩‍💻e\u{301}".repeat(2400),
            "\n".repeat(50_000),
            "第一行\r\n第二行\r\n".repeat(3000),
            "a".repeat(ROW_BYTES - 1) + "\r\n界",
        ] {
            let spans = chunks(&s);
            assert!(
                spans.iter().all(|r| r.len() <= ROW_BYTES
                    && !r.is_empty()
                    && !s[r.clone()].ends_with('\r'))
            );
            assert_eq!(spans.iter().map(|r| &s[r.clone()]).collect::<String>(), s);
        }
    }
}
