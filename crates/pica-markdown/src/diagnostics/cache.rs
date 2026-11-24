//! Bounded, identity-keyed cache of per-top-level-block diagnostics.
//!
//! Cached coordinates belong to the block start captured with them. Reused
//! green nodes can move after an edit, so every hit rebases diagnostics,
//! QuickFix edits and reference facts before exposing them.

use std::collections::{HashMap, VecDeque};
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use pica_buffer::BufferOffset;

use super::Diagnostic;
use super::facts::Facts;
use crate::green::GreenNode;

const CAPACITY: usize = 65_536;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum NewlineStyle {
    None,
    Lf,
    CrLf,
    Cr,
}

impl NewlineStyle {
    pub fn of(line_ending: Option<&'static str>) -> Self {
        match line_ending {
            Some("\n") => Self::Lf,
            Some("\r\n") => Self::CrLf,
            Some("\r") => Self::Cr,
            _ => Self::None,
        }
    }
}

type Key = (usize, u64, NewlineStyle);

#[derive(Clone, Debug, Default)]
pub(super) struct BlockAnalysis {
    pub(super) diagnostics: Vec<Diagnostic>,
    pub(super) facts: Facts,
}

impl BlockAnalysis {
    fn rebase(&mut self, from: BufferOffset, to: BufferOffset) {
        let delta = to.get() as isize - from.get() as isize;
        if delta == 0 {
            return;
        }
        for diagnostic in &mut self.diagnostics {
            diagnostic.span = shift_range(&diagnostic.span, delta);
            diagnostic.owning_block = shift_range(&diagnostic.owning_block, delta);
            for action in &mut diagnostic.fixes {
                for edit in &mut action.edits {
                    edit.range = shift_range(&edit.range, delta);
                }
            }
        }
        self.facts.rebase(delta);
    }
}

#[derive(Debug)]
struct Entry {
    key_node: Arc<GreenNode>,
    base: BufferOffset,
    analysis: BlockAnalysis,
}

#[derive(Debug, Default)]
struct State {
    entries: HashMap<Key, Entry>,
    order: VecDeque<Key>,
}

/// Cache activity, useful for regression tests and benchmarks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DiagnosticCacheStats {
    /// Number of block analyses served by the cache.
    pub hits: u64,
    /// Number of block analyses that had to run.
    pub misses: u64,
    /// Number of currently retained block entries.
    pub entries: usize,
}

/// Shared with all trees derived by `SyntaxTree::reparse`.
#[derive(Debug, Default)]
pub(crate) struct DiagnosticCache {
    state: Mutex<State>,
    document: Mutex<Option<DocumentEntry>>,
    hits: AtomicU64,
    misses: AtomicU64,
}

#[derive(Debug)]
struct DocumentEntry {
    root: Arc<GreenNode>,
    diagnostics: Vec<Diagnostic>,
}

impl DiagnosticCache {
    pub(super) fn document(&self, root: &Arc<GreenNode>) -> Option<Vec<Diagnostic>> {
        let state = self.document.lock().unwrap_or_else(PoisonError::into_inner);
        state
            .as_ref()
            .filter(|entry| Arc::ptr_eq(&entry.root, root))
            .map(|entry| entry.diagnostics.clone())
    }

    pub(super) fn insert_document(&self, root: &Arc<GreenNode>, diagnostics: Vec<Diagnostic>) {
        let mut state = self.document.lock().unwrap_or_else(PoisonError::into_inner);
        *state = Some(DocumentEntry {
            root: Arc::clone(root),
            diagnostics,
        });
    }

    pub(super) fn get(
        &self,
        node: &Arc<GreenNode>,
        epoch: u64,
        newline: NewlineStyle,
        base: BufferOffset,
    ) -> Option<BlockAnalysis> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let key = (Arc::as_ptr(node) as usize, epoch, newline);
        let Some(entry) = state.entries.get_mut(&key) else {
            self.misses.fetch_add(1, Ordering::Relaxed);
            return None;
        };
        if !Arc::ptr_eq(&entry.key_node, node) {
            self.misses.fetch_add(1, Ordering::Relaxed);
            return None;
        }
        self.hits.fetch_add(1, Ordering::Relaxed);
        let mut analysis = entry.analysis.clone();
        analysis.rebase(entry.base, base);
        entry.base = base;
        entry.analysis = analysis.clone();
        Some(analysis)
    }

    pub(super) fn insert(
        &self,
        node: &Arc<GreenNode>,
        epoch: u64,
        newline: NewlineStyle,
        base: BufferOffset,
        analysis: &BlockAnalysis,
    ) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let key = (Arc::as_ptr(node) as usize, epoch, newline);
        let entry = Entry {
            key_node: Arc::clone(node),
            base,
            analysis: analysis.clone(),
        };
        if state.entries.insert(key, entry).is_none() {
            state.order.push_back(key);
        }
        while state.entries.len() > CAPACITY {
            let Some(oldest) = state.order.pop_front() else {
                break;
            };
            state.entries.remove(&oldest);
        }
    }

    pub fn stats(&self) -> DiagnosticCacheStats {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        DiagnosticCacheStats {
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            entries: state.entries.len(),
        }
    }
}

pub(super) fn shift_range(range: &Range<BufferOffset>, delta: isize) -> Range<BufferOffset> {
    shift(range.start, delta)..shift(range.end, delta)
}

fn shift(offset: BufferOffset, delta: isize) -> BufferOffset {
    if delta >= 0 {
        offset + delta.unsigned_abs()
    } else {
        BufferOffset::new(offset.get().saturating_sub(delta.unsigned_abs()))
    }
}
