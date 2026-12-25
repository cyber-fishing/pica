//! Asynchronous `rune-highlights` fenced-code highlighting shared across Live and Source modes.
//!
//! Markdown block structure always comes from `pica-markdown`; `rune-highlights`
//! (pure Rust, `#![forbid(unsafe_code)]`, 80+ languages with Zed capture names)
//! only classifies the extracted code body into theme-independent
//! [`crate::theme::CodeScope`] ranges.
//!
//! When compiled with `--no-default-features` (`not(feature = "syntax-highlighting")`),
//! the backend compiles cleanly as a zero-overhead stub returning empty spans.

use std::collections::HashMap;
#[cfg(test)]
use std::collections::HashSet;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use pica_buffer::{BufferOffset, Revision};
use pica_workbench::render_queue::{RenderCache, Slot};
use pica_workspace::DocumentId;
use rune::{Waker, task};

use super::async_store::{DeferredQueue, WakerSlot, lock, shrink_capacity_target};
use super::budget::{BudgetAccount, CacheKind, RichIslandMemoryBudget};
use crate::theme::CodeScope;

#[path = "highlight_source.rs"]
mod source;

#[cfg(test)]
pub(crate) use self::source::code_body_range;
#[cfg(all(test, feature = "syntax-highlighting"))]
use self::source::within_limits;
pub(crate) use self::source::{CodeSegment, CodeSource, code_body_range_in};

/// Largest fenced code body submitted to the syntax highlighter (256 KiB).
pub(crate) const MAX_CODE_BYTES: usize = 256 * 1024;

/// Longest single code line submitted to the syntax highlighter (4 KiB).
pub(crate) const MAX_CODE_LINE_BYTES: usize = 4 * 1024;

/// Maximum completed code bodies retained in one [`HighlightStore`].
const CACHE_CAPACITY: usize = 128;

/// Cancellation bit: a newer document revision or store clear invalidated the job.
pub(super) const CANCELLED: usize = 1;

/// Why no syntax highlight scopes are available for a fenced code body.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum HighlightError {
    /// The feature is disabled or the requested language has no bundled grammar.
    #[cfg(feature = "syntax-highlighting")]
    #[error("no syntax highlighter grammar is available for this fence")]
    Unsupported,
    /// A newer document revision or cache clear cancelled the parse.
    #[cfg(feature = "syntax-highlighting")]
    #[error("highlighting was cancelled after an edit")]
    Cancelled,
    /// The syntax highlighter failed or panicked while highlighting the source.
    #[error("syntax highlighting failed: {0}")]
    Backend(Arc<str>),
}

/// One semantic highlight span over code-local UTF-8 byte offsets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScopeSpan {
    /// Byte range inside [`CodeSource::content`].
    pub range: Range<usize>,
    /// Semantic token scope mapped to theme colors during paint.
    pub scope: CodeScope,
}

/// One semantic highlight span mapped back into original document [`BufferOffset`]s.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BufferScopeSpan {
    /// Byte range inside the document [`Rope`].
    pub range: Range<BufferOffset>,
    /// Semantic token scope mapped to theme colors during paint.
    pub scope: CodeScope,
}

/// Revision-independent cache key for highlighted code bodies.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct CodeKey {
    /// Digest of the extracted code content.
    pub content_hash: u64,
    /// Canonical grammar ID from `rune-highlights` (e.g. `"rust"`, `"python"`, `"sql"`).
    pub language: Arc<str>,
    /// Byte length of the extracted code content.
    pub content_len: usize,
}

impl CodeKey {
    /// Computes the content-addressed cache key for `source` and canonical `language`.
    #[must_use]
    pub(crate) fn new(source: &CodeSource, language: Arc<str>) -> Self {
        let mut hasher = DefaultHasher::new();
        source.content.hash(&mut hasher);
        Self {
            content_hash: hasher.finish(),
            language,
            content_len: source.content.len(),
        }
    }
}

/// Cache slot read during view construction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HighlightSlot {
    /// Background syntax highlighting job is in flight.
    Pending,
    /// Highlighting completed with code-local semantic spans.
    Ready(Arc<[ScopeSpan]>),
    /// Grammar failed or was cancelled/unsupported.
    Failed,
}

/// Snapshot of [`HighlightStore`] cache counters.
#[cfg(all(test, feature = "syntax-highlighting"))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct HighlightCacheStats {
    /// Jobs currently in flight.
    pub pending: usize,
    /// Cached finished code bodies with scopes.
    pub ready: usize,
    /// Cached failed code bodies.
    pub failed: usize,
    /// Total pending jobs cancelled due to revision advances or clears.
    pub cancelled: usize,
}

/// Normalizes a fenced code block language tag into a supported canonical grammar ID.
///
/// Returns `None` for unsupported languages or when the `syntax-highlighting` feature
/// is disabled.
#[must_use]
pub(crate) fn canonical_language(language: &str) -> Option<&'static str> {
    backend::canonical_language(language)
}

/// Synchronously highlights `code` in `language`, enforcing [`MAX_CODE_BYTES`] and
/// [`MAX_CODE_LINE_BYTES`].
///
/// Under `--no-default-features`, returns `Ok(Vec::new())` cleanly.
#[cfg(test)]
pub(crate) fn highlight_sync(language: &str, code: &str) -> Result<Vec<ScopeSpan>, HighlightError> {
    backend::highlight_sync(language, code)
}

#[derive(Clone)]
struct HighlightRequest {
    id: u64,
    key: CodeKey,
    source: CodeSource,
    cancel: Arc<AtomicUsize>,
}

struct PendingJob {
    id: u64,
    waiters: Vec<(Option<DocumentId>, Revision)>,
    cancel: Arc<AtomicUsize>,
}

struct Inner {
    cache: RenderCache<CodeKey, Arc<[ScopeSpan]>>,
    /// Indexed by `(owner, stable_block_id, language)` rather than volatile
    /// `block_index` so inserting/deleting blocks above never applies a
    /// neighbor block's highlight colors (#599 G5).
    last_ready: HashMap<(DocumentId, u64, Arc<str>), Arc<[ScopeSpan]>>,
    pending: HashMap<CodeKey, PendingJob>,
    #[cfg(test)]
    failed_keys: HashSet<CodeKey>,
    owner_revisions: HashMap<DocumentId, Revision>,
    landed: DeferredQueue<(HighlightRequest, Result<Vec<ScopeSpan>, HighlightError>)>,
    next_id: u64,
    cancelled: usize,
}

impl Default for Inner {
    fn default() -> Self {
        Self {
            cache: RenderCache::new(CACHE_CAPACITY),
            last_ready: HashMap::new(),
            pending: HashMap::new(),
            #[cfg(test)]
            failed_keys: HashSet::new(),
            owner_revisions: HashMap::new(),
            landed: DeferredQueue::new(),
            next_id: 0,
            cancelled: 0,
        }
    }
}

impl Inner {
    fn cancel_matching_waiters(
        &mut self,
        mut remove_waiter: impl FnMut(Option<DocumentId>, Revision) -> bool,
    ) {
        let mut stale = Vec::new();
        for (key, job) in &mut self.pending {
            let before = job.waiters.len();
            job.waiters.retain(|&(owner, at)| !remove_waiter(owner, at));
            if before > 0 && job.waiters.is_empty() {
                job.cancel.store(CANCELLED, Ordering::SeqCst);
                stale.push(key.clone());
            }
        }
        self.cancelled = self.cancelled.saturating_add(stale.len());
        for key in &stale {
            self.pending.remove(key);
            self.cache.forget_pending(key);
        }
        if !stale.is_empty() {
            self.landed
                .retain(|(req, _)| req.cancel.load(Ordering::Acquire) != CANCELLED);
        }
    }

    fn advance_owner_revision(&mut self, owner: DocumentId, revision: Revision) {
        if self.owner_revisions.get(&owner) == Some(&revision) {
            return;
        }
        self.owner_revisions.insert(owner, revision);
        self.cancel_matching_waiters(|o, at| o == Some(owner) && at != revision);
    }
}

/// Async, content-hash-cached syntax highlighter shared across Live and Source views.
#[derive(Clone, Default)]
pub(crate) struct HighlightStore {
    inner: Arc<Mutex<Inner>>,
    waker: WakerSlot,
    ready_epoch: Arc<AtomicU64>,
    budget: Option<Arc<BudgetAccount>>,
}

impl HighlightStore {
    /// Creates an empty highlight store without a shared process memory budget.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Creates an empty highlight store registered against `budget`.
    #[must_use]
    pub(crate) fn with_budget(budget: &RichIslandMemoryBudget) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner::default())),
            waker: WakerSlot::new(),
            ready_epoch: Arc::new(AtomicU64::new(0)),
            budget: Some(Arc::new(budget.register(CacheKind::Highlight))),
        }
    }

    /// Returns total bytes accounted across cached syntax highlight entries.
    #[must_use]
    pub(crate) fn resident_bytes(&self) -> usize {
        lock(&self.inner).cache.total_cost()
    }

    /// Evicts oldest cached highlight entries until resident bytes are at or below `max_bytes`.
    pub(crate) fn trim_to_bytes(&self, max_bytes: usize) -> usize {
        let (evicted, remaining) = {
            let mut inner = lock(&self.inner);
            let evicted = inner.cache.trim_to_cost(max_bytes);
            if evicted > 0 {
                self.ready_epoch.fetch_add(1, Ordering::AcqRel);
            }
            (evicted, inner.cache.total_cost())
        };
        if let Some(ref acct) = self.budget {
            acct.set_bytes(remaining);
        }
        evicted
    }

    /// Monotonic counter incremented whenever any highlight batch lands or clears.
    #[must_use]
    pub(crate) fn ready_epoch(&self) -> u64 {
        self.ready_epoch.load(Ordering::Acquire)
    }

    /// Installs or replaces the Rune waker notified when a background parse lands.
    pub(crate) fn install_waker(&self, waker: Waker) {
        self.waker.install(waker);
    }

    /// Looks up cached scopes for `(source, language)`, spawning one background
    /// highlight job on a cache miss.
    ///
    /// Returns `None` when `language` is unsupported or when `syntax-highlighting`
    /// is disabled at compile time.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn lookup(
        &self,
        source: &CodeSource,
        language: &str,
        revision: Revision,
    ) -> Option<(CodeKey, HighlightSlot)> {
        self.lookup_inner(None, source, language, revision)
    }

    /// Document-scoped variant of [`Self::lookup`] used by production editor views.
    #[cfg(all(test, feature = "syntax-highlighting"))]
    #[must_use]
    pub(crate) fn lookup_for_owner(
        &self,
        owner: DocumentId,
        source: &CodeSource,
        language: &str,
        revision: Revision,
    ) -> Option<(CodeKey, HighlightSlot)> {
        self.lookup_inner(Some(owner), source, language, revision)
    }

    /// Block-scoped stale-while-revalidate lookup keyed by monotonic `stable_id`:
    /// preserves the block's last ready highlight spans while re-highlighting on
    /// active typing, without leaking colors onto shifted neighbors (#599 G5).
    #[must_use]
    pub(crate) fn lookup_for_owner_in_block(
        &self,
        owner: DocumentId,
        stable_id: u64,
        source: &CodeSource,
        language: &str,
        revision: Revision,
    ) -> Option<(CodeKey, HighlightSlot)> {
        let (key, slot) = self.lookup_inner(Some(owner), source, language, revision)?;
        let slot_key = (owner, stable_id, Arc::clone(&key.language));
        let mut inner = lock(&self.inner);
        match &slot {
            HighlightSlot::Ready(spans) => {
                if inner.last_ready.len() >= CACHE_CAPACITY
                    && !inner.last_ready.contains_key(&slot_key)
                {
                    inner.last_ready.clear();
                }
                inner.last_ready.insert(slot_key, Arc::clone(spans));
                Some((key, slot))
            }
            HighlightSlot::Pending => {
                let fallback = inner.last_ready.get(&slot_key).map(|prev| {
                    let max_len = source.content.len();
                    let clamped: Vec<ScopeSpan> = prev
                        .iter()
                        .filter_map(|sp| {
                            let s = source
                                .content
                                .floor_char_boundary(sp.range.start.min(max_len));
                            let e = source
                                .content
                                .floor_char_boundary(sp.range.end.min(max_len));
                            (s < e).then_some(ScopeSpan {
                                range: s..e,
                                scope: sp.scope,
                            })
                        })
                        .collect();
                    Arc::from(clamped)
                });
                Some((
                    key,
                    fallback.map_or(HighlightSlot::Pending, HighlightSlot::Ready),
                ))
            }
            HighlightSlot::Failed => Some((key, slot)),
        }
    }

    fn lookup_inner(
        &self,
        owner: Option<DocumentId>,
        source: &CodeSource,
        language: &str,
        revision: Revision,
    ) -> Option<(CodeKey, HighlightSlot)> {
        let canonical = canonical_language(language)?;
        let key = CodeKey::new(source, Arc::from(canonical));
        let request = {
            let mut inner = lock(&self.inner);
            if let Some(doc_id) = owner {
                inner.advance_owner_revision(doc_id, revision);
            }
            if let Some(slot) = inner.cache.get(&key) {
                let out = match slot {
                    Slot::Pending => {
                        if let Some(job) = inner.pending.get_mut(&key) {
                            if let Some((_, existing_rev)) =
                                job.waiters.iter_mut().find(|(o, _)| *o == owner)
                            {
                                *existing_rev = revision;
                            } else {
                                job.waiters.push((owner, revision));
                            }
                        }
                        HighlightSlot::Pending
                    }
                    Slot::Ready(spans) => HighlightSlot::Ready(spans),
                    Slot::Failed(_) => HighlightSlot::Failed,
                };
                return Some((key, out));
            }
            inner.next_id = inner.next_id.saturating_add(1);
            let id = inner.next_id;
            let cancel = Arc::new(AtomicUsize::new(0));
            inner.cache.begin(&key);
            inner.pending.insert(
                key.clone(),
                PendingJob {
                    id,
                    waiters: vec![(owner, revision)],
                    cancel: Arc::clone(&cancel),
                },
            );
            HighlightRequest {
                id,
                key: key.clone(),
                source: source.clone(),
                cancel,
            }
        };
        self.spawn_request(request);
        Some((key, HighlightSlot::Pending))
    }

    /// Returns document-buffer semantic spans for `source` if already cached, or an empty
    /// vector while pending, failed, unsupported, or compiled without `syntax-highlighting`.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn spans_for_source(
        &self,
        source: &CodeSource,
        language: &str,
        revision: Revision,
    ) -> Vec<BufferScopeSpan> {
        let Some((_, HighlightSlot::Ready(spans))) = self.lookup(source, language, revision) else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(spans.len());
        for span in spans.iter() {
            out.extend(source.map_scope(&span.range, span.scope));
        }
        out
    }

    /// Cancels unowned pending jobs started for older revisions while preserving
    /// content-addressed ready entries and jobs owned by open documents.
    #[cfg(all(test, feature = "syntax-highlighting"))]
    pub(crate) fn advance_revision(&self, revision: Revision) {
        let mut inner = lock(&self.inner);
        inner.cancel_matching_waiters(|owner, at| owner.is_none() && at != revision);
    }

    /// Cancels obsolete pending jobs for `owner` whose revision differs from `revision`,
    /// preserving content-addressed `Ready` entries and leaving sibling documents untouched.
    pub(crate) fn advance_owner_revision(&self, owner: DocumentId, revision: Revision) {
        lock(&self.inner).advance_owner_revision(owner, revision);
    }

    pub(crate) fn cancel_owner(&self, owner: DocumentId) {
        let mut inner = lock(&self.inner);
        inner.owner_revisions.remove(&owner);
        inner.last_ready.retain(|(doc, _, _), _| *doc != owner);
        inner.cancel_matching_waiters(|o, _| o == Some(owner));
    }

    /// Commits landed background results into the cache. Returns `true` when any slot changed.
    #[cfg(test)]
    pub(crate) fn poll(&self) -> bool {
        self.poll_deferred(true)
    }

    /// Like [`Self::poll`], holding landed highlights without committing while
    /// `allow_commit` is `false` (during an active scroll).
    pub(crate) fn poll_deferred(&self, allow_commit: bool) -> bool {
        if !allow_commit {
            return false;
        }
        let mut inner = lock(&self.inner);
        let landed = inner.landed.drain_if_allowed(true);
        let mut changed = false;
        for (request, outcome) in landed {
            let current = inner.pending.get(&request.key).is_some_and(|job| {
                job.id == request.id && Arc::ptr_eq(&job.cancel, &request.cancel)
            });
            if !current {
                continue;
            }
            inner.pending.remove(&request.key);
            match outcome {
                Ok(spans) => {
                    let cost = spans
                        .len()
                        .saturating_mul(std::mem::size_of::<ScopeSpan>())
                        .saturating_add(request.key.language.len());
                    inner
                        .cache
                        .finish_with_cost(request.key, Slot::Ready(Arc::from(spans)), cost);
                }
                Err(error) => {
                    #[cfg(test)]
                    inner.failed_keys.insert(request.key.clone());
                    let msg: Arc<str> = Arc::from(error.to_string());
                    let cost = msg.len().saturating_add(request.key.language.len());
                    inner
                        .cache
                        .finish_with_cost(request.key, Slot::Failed(msg), cost);
                }
            }
            changed = true;
        }
        let total_cost = changed.then(|| inner.cache.total_cost());
        drop(inner);
        if let Some(bytes) = total_cost
            && let Some(ref acct) = self.budget
        {
            acct.set_bytes(bytes);
        }
        if changed {
            self.ready_epoch.fetch_add(1, Ordering::AcqRel);
        }
        changed
    }

    /// Returns `true` when completed background highlights are queued waiting to commit.
    #[must_use]
    pub(crate) fn has_deferred_ready(&self) -> bool {
        !lock(&self.inner).landed.is_empty()
    }

    /// Cancels every pending job and drops all cached scopes.
    pub(crate) fn clear(&self) {
        let mut inner = lock(&self.inner);
        for job in inner.pending.values() {
            job.cancel.store(CANCELLED, Ordering::SeqCst);
        }
        inner.cancelled = inner.cancelled.saturating_add(inner.pending.len());
        inner.pending.clear();
        inner.cache.clear();
        inner.last_ready.clear();
        #[cfg(test)]
        inner.failed_keys.clear();
        inner.owner_revisions.clear();
        inner.landed.clear();
        drop(inner);
        if let Some(ref acct) = self.budget {
            acct.set_bytes(0);
        }
        self.ready_epoch.fetch_add(1, Ordering::AcqRel);
    }

    /// Releases excess map and landed-queue capacity during Rune window rest
    /// without dropping cached highlight spans.
    pub(crate) fn trim_idle_capacity(&self) {
        let mut inner = lock(&self.inner);
        if let Some(target) =
            shrink_capacity_target(inner.pending.len(), inner.pending.capacity(), 16)
        {
            inner.pending.shrink_to(target);
        }
        inner.landed.trim_idle_capacity(16);
    }

    /// Returns the cached failure reason for `key`, if any.
    #[cfg(all(test, feature = "syntax-highlighting"))]
    #[must_use]
    pub(crate) fn failure(&self, key: &CodeKey) -> Option<Arc<str>> {
        let mut inner = lock(&self.inner);
        match inner.cache.get(key)? {
            Slot::Failed(message) => Some(message),
            Slot::Pending | Slot::Ready(_) => None,
        }
    }

    /// Returns cache statistics.
    #[cfg(all(test, feature = "syntax-highlighting"))]
    #[must_use]
    pub(crate) fn stats(&self) -> HighlightCacheStats {
        let mut inner = lock(&self.inner);
        let pending = inner.pending.len();
        let failed_keys: Vec<CodeKey> = inner.failed_keys.iter().cloned().collect();
        let mut failed = 0_usize;
        for key in &failed_keys {
            if matches!(inner.cache.get(key), Some(Slot::Failed(_))) {
                failed += 1;
            } else {
                inner.failed_keys.remove(key);
            }
        }
        let ready = inner
            .cache
            .len()
            .saturating_sub(pending)
            .saturating_sub(failed);
        HighlightCacheStats {
            pending,
            ready,
            failed,
            cancelled: inner.cancelled,
        }
    }

    /// Returns `true` when no background highlighting job is pending or unpolled.
    #[must_use]
    pub(crate) fn is_settled(&self) -> bool {
        let inner = lock(&self.inner);
        inner.landed.is_empty() && inner.pending.is_empty()
    }

    fn spawn_request(&self, request: HighlightRequest) {
        let store = self.clone();
        let fallback = request.clone();
        let work = move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                backend::render(&request)
            }))
            .unwrap_or_else(|_| Err(HighlightError::Backend(Arc::from("highlighter panicked"))));
            store.land(request, outcome);
        };
        if task::spawn("pica-highlight", work).is_err() {
            self.land(
                fallback,
                Err(HighlightError::Backend(Arc::from(
                    "could not spawn highlight worker",
                ))),
            );
        }
    }

    fn land(&self, request: HighlightRequest, outcome: Result<Vec<ScopeSpan>, HighlightError>) {
        if request.cancel.load(Ordering::Acquire) == CANCELLED {
            return;
        }
        let should_wake = {
            let mut inner = lock(&self.inner);
            let still_current = inner.pending.get(&request.key).is_some_and(|job| {
                job.id == request.id && Arc::ptr_eq(&job.cancel, &request.cancel)
            });
            if !still_current {
                return;
            }
            inner.landed.push((request, outcome))
        };
        if should_wake {
            self.waker.wake();
        }
    }
}

#[path = "highlight_backend.rs"]
mod backend;

#[cfg(test)]
#[path = "highlight_tests.rs"]
mod tests;
