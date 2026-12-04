//! Bounded, single-flight scope storage and obsolete-request cancellation.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use pica_buffer::Revision;

use super::{CodeKey, CodeSource, HighlightRequest, ScopeSpan, canonical_language};

/// How many completed code bodies one editor view retains.
const CAPACITY: usize = 128;
/// A document edit invalidated the request.
pub(crate) const CANCELLED: usize = 1;
/// The executor deadline elapsed.
pub(crate) const TIMED_OUT: usize = 2;

/// Why no Tree-sitter scopes are available for a code body.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum HighlightError {
    /// The optional backend or requested grammar is unavailable.
    #[error("no Tree-sitter grammar is available for this fence")]
    Unsupported,
    /// The request's document revision changed.
    #[error("highlighting was cancelled after an edit")]
    Cancelled,
    /// The background deadline elapsed and the parser acknowledged cancellation.
    #[error("Tree-sitter highlighting exceeded its deadline")]
    TimedOut,
    /// A grammar query or parser failed.
    #[error("Tree-sitter highlighting failed: {0}")]
    Backend(Arc<str>),
}

/// The cache state used during layout.
#[derive(Clone, Debug)]
pub(crate) enum HighlightSlot {
    Pending,
    Ready(Arc<[ScopeSpan]>),
    Failed,
}

/// Cache counters, useful for observability and asynchronous integration tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HighlightCacheStats {
    /// Jobs queued or running.
    pub pending: usize,
    /// Completed bodies with scopes (an empty scope list also counts).
    pub ready: usize,
    /// Completed bodies whose parse failed or timed out.
    pub failed: usize,
    /// Pending jobs cancelled because the document revision changed.
    pub cancelled: usize,
}

enum Entry {
    Pending {
        id: u64,
        revision: Revision,
        cancel: Arc<AtomicUsize>,
        used: u64,
    },
    Ready {
        spans: Arc<[ScopeSpan]>,
        used: u64,
    },
    Failed {
        message: Arc<str>,
        used: u64,
    },
}

impl Entry {
    fn used(&self) -> u64 {
        match self {
            Self::Pending { used, .. } | Self::Ready { used, .. } | Self::Failed { used, .. } => {
                *used
            }
        }
    }

    fn touch(&mut self, used: u64) {
        match self {
            Self::Pending { used: at, .. }
            | Self::Ready { used: at, .. }
            | Self::Failed { used: at, .. } => *at = used,
        }
    }

    fn is_pending(&self) -> bool {
        matches!(self, Self::Pending { .. })
    }
}

#[derive(Default)]
struct Inner {
    entries: HashMap<CodeKey, Entry>,
    requests: Vec<HighlightRequest>,
    clock: u64,
    next_id: u64,
    cancelled: usize,
}

impl Inner {
    fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    fn evict(&mut self) {
        loop {
            let count = self
                .entries
                .values()
                .filter(|entry| !entry.is_pending())
                .count();
            if count <= CAPACITY {
                break;
            }
            let oldest = self
                .entries
                .iter()
                .filter(|(_, entry)| !entry.is_pending())
                .min_by_key(|(_, entry)| entry.used())
                .map(|(key, _)| key.clone());
            if let Some(key) = oldest {
                self.entries.remove(&key);
            } else {
                break;
            }
        }
    }
}

/// The code-highlighting state of one editor view.
#[derive(Default)]
pub struct HighlightStore {
    inner: RefCell<Inner>,
}

impl HighlightStore {
    /// Creates an empty cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Looks up scopes, queueing one background request on a miss. `None`
    /// means that no grammar or an anti-stall guard disables highlighting.
    pub(crate) fn lookup(
        &self,
        source: &CodeSource,
        language: &str,
        revision: Revision,
    ) -> Option<(CodeKey, HighlightSlot)> {
        let language = Arc::from(canonical_language(language)?);
        let key = CodeKey::new(source, language);
        let mut inner = self.inner.borrow_mut();
        let used = inner.clock + 1;
        inner.clock = used;
        if let Some(entry) = inner.entries.get_mut(&key) {
            entry.touch(used);
            let slot = match entry {
                Entry::Pending { .. } => HighlightSlot::Pending,
                Entry::Ready { spans, .. } => HighlightSlot::Ready(Arc::clone(spans)),
                Entry::Failed { .. } => HighlightSlot::Failed,
            };
            return Some((key, slot));
        }
        inner.next_id += 1;
        let id = inner.next_id;
        let cancel = Arc::new(AtomicUsize::new(0));
        inner.entries.insert(
            key.clone(),
            Entry::Pending {
                id,
                revision,
                cancel: Arc::clone(&cancel),
                used,
            },
        );
        inner.requests.push(HighlightRequest {
            id,
            key: key.clone(),
            revision,
            source: source.clone(),
            cancel,
        });
        Some((key, HighlightSlot::Pending))
    }

    /// Invalidates jobs belonging to any other document revision. Finished
    /// scopes remain valid because their key includes exact content identity.
    pub(crate) fn advance_revision(&self, revision: Revision) {
        let mut inner = self.inner.borrow_mut();
        let stale: Vec<CodeKey> = inner
            .entries
            .iter()
            .filter_map(|(key, entry)| match entry {
                Entry::Pending {
                    revision: at,
                    cancel,
                    ..
                } if *at != revision => {
                    cancel.store(CANCELLED, Ordering::SeqCst);
                    Some(key.clone())
                }
                _ => None,
            })
            .collect();
        inner.cancelled += stale.len();
        for key in stale {
            inner.entries.remove(&key);
        }
        inner
            .requests
            .retain(|request| request.revision == revision);
    }

    /// Drains work queued by layout.
    pub(crate) fn take_requests(&self) -> Vec<HighlightRequest> {
        std::mem::take(&mut self.inner.borrow_mut().requests)
    }

    /// Publishes a result only if this exact job still owns the pending slot.
    /// A superseded completion is ignored rather than resurrecting stale state.
    pub(crate) fn complete(&self, request: &HighlightRequest, outcome: super::ScopeResult) -> bool {
        let mut inner = self.inner.borrow_mut();
        // A plugin restart creates a new store whose job counters start over.
        // The cancellation token identifies the exact request across stores.
        let current = inner
            .entries
            .get(&request.key)
            .is_some_and(|entry| matches!(entry, Entry::Pending { id, cancel, .. } if *id == request.id && Arc::ptr_eq(cancel, &request.cancel)));
        if !current {
            return false;
        }
        let used = inner.tick();
        let entry = match outcome {
            Ok(spans) => Entry::Ready {
                spans: Arc::from(spans),
                used,
            },
            Err(error) => Entry::Failed {
                message: Arc::from(error.to_string()),
                used,
            },
        };
        inner.entries.insert(request.key.clone(), entry);
        inner.evict();
        true
    }

    /// The cached failure for `key`, if its latest completed job failed.
    #[must_use]
    pub fn failure(&self, key: &CodeKey) -> Option<Arc<str>> {
        let inner = self.inner.borrow();
        match inner.entries.get(key)? {
            Entry::Failed { message, .. } => Some(Arc::clone(message)),
            _ => None,
        }
    }

    /// Current cache counters.
    #[must_use]
    pub fn stats(&self) -> HighlightCacheStats {
        let inner = self.inner.borrow();
        HighlightCacheStats {
            pending: inner
                .entries
                .values()
                .filter(|entry| entry.is_pending())
                .count(),
            ready: inner
                .entries
                .values()
                .filter(|entry| matches!(entry, Entry::Ready { .. }))
                .count(),
            failed: inner
                .entries
                .values()
                .filter(|entry| matches!(entry, Entry::Failed { .. }))
                .count(),
            cancelled: inner.cancelled,
        }
    }

    #[cfg(all(test, feature = "syntax-highlighting"))]
    fn is_cancelled(&self, key: &CodeKey) -> bool {
        self.inner
            .borrow()
            .entries
            .get(key)
            .is_some_and(|entry| match entry {
                Entry::Pending { cancel, .. } => cancel.load(Ordering::SeqCst) != 0,
                _ => false,
            })
    }
}

impl Drop for HighlightStore {
    fn drop(&mut self) {
        let inner = self.inner.get_mut();
        for entry in inner.entries.values() {
            if let Entry::Pending { cancel, .. } = entry {
                cancel.store(CANCELLED, Ordering::SeqCst);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "syntax-highlighting")]
    use crate::highlight::CodeScope;
    use crate::highlight::CodeSegment;

    fn source(content: &str) -> CodeSource {
        CodeSource {
            content: Arc::from(content),
            segments: Arc::from([CodeSegment {
                code: 0..content.len(),
                buffer: pica_buffer::BufferOffset::ZERO
                    ..pica_buffer::BufferOffset::new(content.len()),
            }]),
        }
    }

    #[cfg(feature = "syntax-highlighting")]
    fn request(store: &HighlightStore, content: &str, revision: u64) -> HighlightRequest {
        let source = source(content);
        let (_, slot) = store
            .lookup(&source, "rust", Revision::new(revision))
            .expect("Rust is supported");
        assert!(matches!(slot, HighlightSlot::Pending));
        store.take_requests().pop().expect("queued request")
    }

    #[cfg(feature = "syntax-highlighting")]
    #[test]
    fn misses_are_single_flight_and_ready_entries_are_shared_by_revisions() {
        let store = HighlightStore::new();
        let source = source("fn main() {}");
        let (key, _) = store
            .lookup(&source, "rs", Revision::new(1))
            .expect("Rust alias");
        assert!(matches!(
            store.lookup(&source, "rust", Revision::new(1)),
            Some((_, HighlightSlot::Pending))
        ));
        let mut requests = store.take_requests();
        assert_eq!(requests.len(), 1);
        assert!(store.take_requests().is_empty());
        let request = requests.pop().expect("the queued request");
        assert_eq!(request.key, key);
        assert!(store.complete(
            &request,
            Ok(vec![ScopeSpan {
                range: 0..2,
                scope: CodeScope::Keyword,
            }])
        ));
        assert!(matches!(
            store.lookup(&source, "rust", Revision::new(99)),
            Some((_, HighlightSlot::Ready(_)))
        ));
        assert_eq!(store.stats().ready, 1);
    }

    #[cfg(feature = "syntax-highlighting")]
    #[test]
    fn an_edit_cancels_pending_work_and_stale_completion_cannot_return() {
        let store = HighlightStore::new();
        let old = request(&store, "fn old() {}", 1);
        store.advance_revision(Revision::new(2));
        assert_eq!(old.cancel.load(Ordering::SeqCst), CANCELLED);
        assert!(!store.is_cancelled(&old.key), "the stale slot was removed");
        assert!(!store.complete(&old, Ok(Vec::new())));
        assert_eq!(store.stats().pending, 0);
        assert_eq!(store.stats().cancelled, 1);
        assert!(
            store
                .lookup(&old.source, "rust", Revision::new(2))
                .is_some()
        );
        assert_eq!(store.take_requests().len(), 1);
    }

    #[cfg(feature = "syntax-highlighting")]
    #[test]
    fn a_superseded_job_cannot_overwrite_its_replacement() {
        let store = HighlightStore::new();
        let old = request(&store, "fn same() {}", 1);
        store.advance_revision(Revision::new(2));
        let new = request(&store, "fn same() {}", 2);
        assert_ne!(old.id, new.id);
        assert!(!store.complete(&old, Ok(Vec::new())));
        assert!(store.complete(&new, Err(HighlightError::TimedOut)));
        assert!(matches!(
            store.lookup(&new.source, "rust", Revision::new(2)),
            Some((_, HighlightSlot::Failed))
        ));
    }

    #[cfg(feature = "syntax-highlighting")]
    #[test]
    fn a_completion_from_before_plugin_restart_cannot_write_into_the_new_store() {
        let old = {
            let store = HighlightStore::new();
            request(&store, "fn same() {}", 1)
        };
        let restarted = HighlightStore::new();
        let fresh = request(&restarted, "fn same() {}", 1);
        assert_eq!(old.id, fresh.id);
        assert_eq!(old.key, fresh.key);
        assert!(!restarted.complete(&old, Ok(Vec::new())));
        assert!(restarted.complete(&fresh, Ok(Vec::new())));
    }

    #[cfg(not(feature = "syntax-highlighting"))]
    #[test]
    fn no_default_features_is_an_explicit_plain_text_fallback() {
        let store = HighlightStore::new();
        assert!(
            store
                .lookup(&source("fn main() {}"), "rust", Revision::new(1))
                .is_none()
        );
        assert!(store.take_requests().is_empty());
    }
}
