//! Byte-bounded, identity-keyed cache of per-top-level-block diagnostics.
//!
//! Cached coordinates belong to the block start captured with them. Reused
//! green nodes can move after an edit, so every hit rebases diagnostics,
//! QuickFix edits and reference facts before exposing them.

use std::mem::size_of;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use pica_buffer::BufferOffset;

use super::config::LintConfig;
use super::facts::{Definition, Facts, FenceFact, FoldMarkerFact, HeadingFact};
use super::{CodeAction, Diagnostic};
use crate::green::GreenNode;
use crate::lru::ByteLru;

const BLOCK_BYTE_BUDGET: usize = 64 * 1024 * 1024;
const DOCUMENT_BYTE_BUDGET: usize = 16 * 1024 * 1024;
const ENTRY_BUDGET: usize = 65_536;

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

/// Cache activity and conservative retained weight, useful for regression
/// tests and comparison with (but not substitution for) process RSS.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DiagnosticCacheStats {
    /// Number of block analyses served by the cache.
    pub hits: u64,
    /// Number of block-cache lookups that required analysis.
    pub misses: u64,
    /// Number of currently retained block entries.
    pub entries: usize,
    /// Conservative heap-byte weight of block and document entries.
    pub bytes: usize,
}

/// Shared with all trees derived by `SyntaxTree::reparse`.
#[derive(Debug)]
pub(crate) struct DiagnosticCache {
    state: Mutex<ByteLru<Key, Entry>>,
    document: Mutex<Option<DocumentEntry>>,
    linted_document: Mutex<Option<LintedDocumentEntry>>,
    hits: AtomicU64,
    misses: AtomicU64,
}

impl Default for DiagnosticCache {
    fn default() -> Self {
        Self {
            state: Mutex::new(ByteLru::new(BLOCK_BYTE_BUDGET, ENTRY_BUDGET)),
            document: Mutex::new(None),
            linted_document: Mutex::new(None),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
        }
    }
}

#[derive(Debug)]
struct DocumentEntry {
    /// Does not keep an old CST alive merely because diagnostics are cached.
    root: Weak<GreenNode>,
    diagnostics: Arc<[Diagnostic]>,
    weight: usize,
}

#[derive(Debug)]
struct LintedDocumentEntry {
    root: Weak<GreenNode>,
    config: LintConfig,
    diagnostics: Arc<[Diagnostic]>,
    weight: usize,
}

impl DiagnosticCache {
    pub(super) fn document(&self, root: &Arc<GreenNode>) -> Option<Arc<[Diagnostic]>> {
        let mut state = self.document.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = state.as_ref()?;
        if entry
            .root
            .upgrade()
            .is_some_and(|cached| Arc::ptr_eq(&cached, root))
        {
            return Some(Arc::clone(&entry.diagnostics));
        }
        if entry.root.strong_count() == 0 {
            *state = None;
        }
        None
    }

    pub(super) fn insert_document(&self, root: &Arc<GreenNode>, diagnostics: Arc<[Diagnostic]>) {
        let weight =
            size_of::<DocumentEntry>() + diagnostics_weight(&diagnostics, diagnostics.len());
        let entry = (weight <= DOCUMENT_BYTE_BUDGET).then(|| DocumentEntry {
            root: Arc::downgrade(root),
            diagnostics,
            weight,
        });
        let mut state = self.document.lock().unwrap_or_else(PoisonError::into_inner);
        *state = entry;
    }

    pub(super) fn linted_document(
        &self,
        root: &Arc<GreenNode>,
        config: &LintConfig,
    ) -> Option<Arc<[Diagnostic]>> {
        let mut state = self
            .linted_document
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let entry = state.as_ref()?;
        if entry
            .root
            .upgrade()
            .is_some_and(|cached| Arc::ptr_eq(&cached, root))
            && entry.config == *config
        {
            return Some(Arc::clone(&entry.diagnostics));
        }
        if entry.root.strong_count() == 0 {
            *state = None;
        }
        None
    }

    pub(super) fn insert_linted_document(
        &self,
        root: &Arc<GreenNode>,
        config: &LintConfig,
        diagnostics: Arc<[Diagnostic]>,
    ) {
        let weight =
            size_of::<LintedDocumentEntry>() + diagnostics_weight(&diagnostics, diagnostics.len());
        let entry = (weight <= DOCUMENT_BYTE_BUDGET).then(|| LintedDocumentEntry {
            root: Arc::downgrade(root),
            config: config.clone(),
            diagnostics,
            weight,
        });
        let mut state = self
            .linted_document
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *state = entry;
    }

    pub(super) fn use_block_entries(&self, block_count: usize) -> bool {
        if block_count <= ENTRY_BUDGET {
            return true;
        }
        // A full walk would evict the previous walk's tail before reaching it.
        // Preserve the independent whole-document result for this revision.
        let old = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            (state.len() > 0).then(|| {
                std::mem::replace(&mut *state, ByteLru::new(BLOCK_BYTE_BUDGET, ENTRY_BUDGET))
            })
        };
        drop(old);
        false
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
        let Some(entry) = state.get_mut(key) else {
            self.misses.fetch_add(1, Ordering::Relaxed);
            return None;
        };
        if !Arc::ptr_eq(&entry.key_node, node) {
            self.misses.fetch_add(1, Ordering::Relaxed);
            return None;
        }
        self.hits.fetch_add(1, Ordering::Relaxed);
        let previous = entry.base;
        entry.analysis.rebase(previous, base);
        entry.base = base;
        // The cache owns the rebased value; the caller receives the only clone.
        Some(entry.analysis.clone())
    }

    pub(super) fn insert(
        &self,
        node: &Arc<GreenNode>,
        epoch: u64,
        newline: NewlineStyle,
        base: BufferOffset,
        analysis: &BlockAnalysis,
    ) {
        let payload = node.retained_bytes(&mut Default::default()) + analysis_weight(analysis);
        let weight = ByteLru::<Key, Entry>::weight_with_payload(payload);
        let entry = Entry {
            key_node: Arc::clone(node),
            base,
            analysis: analysis.clone(),
        };
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert((Arc::as_ptr(node) as usize, epoch, newline), entry, weight);
    }

    pub fn stats(&self) -> DiagnosticCacheStats {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let document = self.document.lock().unwrap_or_else(PoisonError::into_inner);
        let linted = self
            .linted_document
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        DiagnosticCacheStats {
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            entries: state.len(),
            bytes: state.bytes()
                + document.as_ref().map_or(0, |document| document.weight)
                + linted.as_ref().map_or(0, |document| document.weight),
        }
    }
}

fn analysis_weight(analysis: &BlockAnalysis) -> usize {
    diagnostics_weight(&analysis.diagnostics, analysis.diagnostics.capacity())
        + (analysis.facts.links.capacity() + analysis.facts.footnotes.capacity())
            * size_of::<Definition>()
        + analysis
            .facts
            .links
            .iter()
            .chain(&analysis.facts.footnotes)
            .map(|definition| definition.key.capacity() + definition.label.capacity())
            .sum::<usize>()
        + analysis.facts.referenced_footnotes.capacity() * size_of::<String>()
        + analysis
            .facts
            .referenced_footnotes
            .iter()
            .map(|label| label.capacity())
            .sum::<usize>()
        + analysis.facts.fences.capacity() * size_of::<FenceFact>()
        + analysis
            .facts
            .fences
            .iter()
            .map(|f| f.continuation_prefix.capacity())
            .sum::<usize>()
        + analysis.facts.fold_markers.capacity() * size_of::<FoldMarkerFact>()
        + analysis.facts.headings.capacity() * size_of::<HeadingFact>()
        + analysis
            .facts
            .headings
            .iter()
            .map(|h| h.slug.capacity())
            .sum::<usize>()
}

fn diagnostics_weight(diagnostics: &[Diagnostic], capacity: usize) -> usize {
    capacity * size_of::<Diagnostic>()
        + diagnostics
            .iter()
            .map(|diagnostic| {
                diagnostic.args.capacity() * size_of::<(String, String)>()
                    + diagnostic
                        .args
                        .iter()
                        .map(|(key, value)| key.capacity() + value.capacity())
                        .sum::<usize>()
                    + diagnostic.rule_id.as_ref().map_or(0, String::capacity)
                    + diagnostic.fallback_message.capacity()
                    + diagnostic.fixes.capacity() * size_of::<CodeAction>()
                    + diagnostic
                        .fixes
                        .iter()
                        .map(|fix| {
                            fix.fallback_title.capacity()
                                + fix.edits.capacity() * size_of::<pica_buffer::TextEdit>()
                                + fix
                                    .edits
                                    .iter()
                                    .map(|edit| edit.replacement.capacity())
                                    .sum::<usize>()
                        })
                        .sum::<usize>()
            })
            .sum::<usize>()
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
