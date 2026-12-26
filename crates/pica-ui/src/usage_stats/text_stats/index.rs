//! Indexed word counts for the active document and its primary selection.
//! Only the worker temporarily holds a COW snapshot. Cached entries contain
//! positions and counters, never a rope, a syntax tree or selected text.

use std::collections::VecDeque;
use std::ops::Range;

use pica_buffer::{BufferOffset, InputEdit, Revision, Rope};
use pica_editor::DocumentSession;
use pica_markdown::SyntaxId;
use pica_workspace::{DocumentId, WorkspaceSession};

use super::{ActiveDocWordCount, DocumentTextStats, TextStatsScanner};
use crate::async_slot::TaskSlot;
use crate::usage_stats::AppUsageTracker;

#[cfg(test)]
mod tests;

const PIECE_BYTES: usize = 4096;
const BACKGROUND_BYTES: usize = 64 * 1024;
const MAX_DOCUMENTS: usize = 8;
const CACHE_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
struct Piece {
    end: usize,
    summary: TextStatsScanner,
}

#[derive(Clone, Copy)]
struct Snapshot {
    id: DocumentId,
    rev: Revision,
    syntax: SyntaxId,
    baseline: SyntaxId,
}

impl Snapshot {
    fn of(id: DocumentId, doc: &DocumentSession) -> Self {
        Self {
            id,
            rev: doc.revision(),
            syntax: doc.syntax().id(),
            baseline: doc.local_edit_baseline(),
        }
    }
}

struct Index {
    key: Snapshot,
    pieces: Vec<Piece>,
    total: DocumentTextStats,
}

fn offsets(range: Range<usize>) -> Range<BufferOffset> {
    BufferOffset::new(range.start)..BufferOffset::new(range.end)
}

fn scan(rope: &Rope, range: Range<usize>) -> Vec<Piece> {
    let mut start = range.start;
    let mut end = start;
    let mut summary = TextStatsScanner::default();
    let target = PIECE_BYTES.max(rope.len() / 16_384);
    let mut pieces = Vec::with_capacity(range.len().div_ceil(target));
    for chunk in rope.chunks_in_range(offsets(range)) {
        summary.feed(chunk);
        end += chunk.len();
        if end - start >= target {
            pieces.push(Piece { end, summary });
            start = end;
            summary = TextStatsScanner::default();
        }
    }
    if end > start {
        if end - start < target / 2
            && let Some(prev) = pieces.last_mut()
        {
            prev.end = end;
            prev.summary.append(summary);
        } else {
            pieces.push(Piece { end, summary });
        }
    }
    pieces
}

fn summarize(pieces: &[Piece]) -> DocumentTextStats {
    let mut all = TextStatsScanner::default();
    for piece in pieces {
        all.append(piece.summary);
    }
    all.finish().into()
}

impl Index {
    fn new(key: Snapshot, rope: &Rope) -> Self {
        let pieces = scan(rope, 0..rope.len());
        Self {
            key,
            total: summarize(&pieces),
            pieces,
        }
    }

    fn start_of(&self, i: usize) -> usize {
        i.checked_sub(1).map_or(0, |j| self.pieces[j].end)
    }

    /// Include a neighbour on each side so repeated insertions/deletions
    /// cannot leave a growing chain of tiny pieces at the caret.
    fn update(&mut self, key: Snapshot, rope: &Rope, edit: InputEdit) {
        let start = self
            .pieces
            .partition_point(|p| p.end < edit.start.get())
            .saturating_sub(1);
        let end = (self.pieces.partition_point(|p| p.end <= edit.old_end.get()) + 2)
            .min(self.pieces.len());
        let shift = |offset| offset - edit.old_end.get() + edit.new_end.get();
        let rescan = self.start_of(start)..shift(self.start_of(end));
        for piece in &mut self.pieces[end..] {
            piece.end = shift(piece.end);
        }
        self.pieces.splice(start..end, scan(rope, rescan));
        if self.pieces.capacity() > self.pieces.len().max(8) * 3 {
            self.pieces.shrink_to_fit();
        }
        self.total = summarize(&self.pieces);
        self.key = key;
    }

    fn selected_words(&self, rope: &Rope, range: Range<BufferOffset>) -> usize {
        let (start, end) = (range.start.get(), range.end.get());
        if start == 0 && end == rope.len() {
            return self.total.words;
        }
        let first = self.pieces.partition_point(|p| p.end <= start);
        let mut pos = self.start_of(first);
        let mut result = TextStatsScanner::default();
        for piece in &self.pieces[first..] {
            if pos >= end {
                break;
            }
            if start <= pos && piece.end <= end {
                result.append(piece.summary);
            } else {
                for chunk in rope.chunks_in_range(offsets(pos.max(start)..end.min(piece.end))) {
                    result.feed(chunk);
                }
            }
            pos = piece.end;
        }
        result.words()
    }

    fn weight(&self) -> usize {
        self.pieces.capacity() * size_of::<Piece>()
    }
}

#[derive(Default)]
pub(crate) struct DocWordStatsCache {
    entries: VecDeque<Index>,
    worker: TaskSlot<Index>,
    pending: Option<DocumentId>,
}

impl DocWordStatsCache {
    pub(crate) fn install_waker(&self, waker: rune::Waker) {
        self.worker.install_waker(waker);
    }

    pub(crate) fn remove_doc(&mut self, id: DocumentId) {
        self.entries.retain(|e| e.key.id != id);
        if self.pending == Some(id) {
            self.worker.cancel();
            self.pending = None;
        }
    }

    fn remember(&mut self, index: Index) {
        self.entries.retain(|e| e.key.id != index.key.id);
        self.entries.push_front(index);
        while self.entries.len() > MAX_DOCUMENTS
            || (self.entries.len() > 1
                && self.entries.iter().map(Index::weight).sum::<usize>() > CACHE_BYTES)
        {
            self.entries.pop_back();
        }
    }

    /// A finished snapshot can be used as a baseline for edits made during
    /// the scan. A later revision is never displayed until brought up to date.
    pub(crate) fn poll(
        &mut self,
        ws: &WorkspaceSession,
        active: Option<DocumentId>,
        tracker: &mut AppUsageTracker,
    ) -> bool {
        let mut changed = false;
        if let Some(index) = self.worker.poll() {
            self.pending = None;
            let key = index.key;
            if let Some(doc) = ws.document(key.id)
                && doc.local_edit_baseline() == key.baseline
                && key.rev <= doc.revision()
            {
                tracker.observe(ws, key.id, key.baseline, key.rev, index.total);
                changed = active == Some(key.id);
                self.remember(index);
            }
        }
        let Some((id, doc)) = active.and_then(|id| ws.document(id).map(|d| (id, d))) else {
            return changed;
        };
        let key = Snapshot::of(id, doc);
        let pos = self.entries.iter().position(|e| e.key.id == id);
        let mut incremental = None;
        if let Some(i) = pos {
            let previous = self.entries[i].key;
            if previous.syntax == key.syntax {
                if i > 0
                    && let Some(index) = self.entries.remove(i)
                {
                    self.entries.push_front(index);
                }
                return changed;
            }
            incremental = doc.syntax().changed_bytes_since(previous.syntax);
        }
        let bytes =
            incremental.map_or_else(|| doc.text().len(), |e| e.new_end.bytes_since(e.start));
        if bytes > BACKGROUND_BYTES {
            if self.worker.is_running() {
                return changed;
            }
            let text = doc.text().clone();
            if self
                .worker
                .start("pica-word-count", move || Index::new(key, &text))
                .is_ok()
            {
                self.pending = Some(id);
                return changed;
            }
        }
        if self.pending == Some(id) {
            // An undo or deletion made a previously large scan unnecessary.
            self.worker.cancel();
            self.pending = None;
        }
        let index = if let Some(edit) = incremental
            && let Some(mut index) = pos.and_then(|i| self.entries.remove(i))
        {
            index.update(key, doc.text(), edit);
            index
        } else {
            Index::new(key, doc.text())
        };
        tracker.observe(ws, id, key.baseline, key.rev, index.total);
        self.remember(index);
        true
    }

    fn current(&self, id: DocumentId, doc: &DocumentSession) -> Option<&Index> {
        self.entries
            .iter()
            .find(|e| e.key.id == id && e.key.syntax == doc.syntax().id())
    }

    pub(crate) fn peek(&self, id: DocumentId, doc: &DocumentSession) -> Option<DocumentTextStats> {
        self.current(id, doc).map(|e| e.total)
    }

    pub(crate) fn status(
        &self,
        id: DocumentId,
        doc: &DocumentSession,
        range: Range<BufferOffset>,
    ) -> Option<ActiveDocWordCount> {
        let entry = self.current(id, doc)?;
        Some(ActiveDocWordCount {
            total: entry.total,
            selected_words: (!range.is_empty()).then(|| entry.selected_words(doc.text(), range)),
        })
    }
}
