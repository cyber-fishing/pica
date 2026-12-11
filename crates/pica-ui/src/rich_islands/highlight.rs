//! Asynchronous Tree-sitter fenced-code highlighting shared across Live and Source modes.
//!
//! Markdown block structure always comes from `pica-markdown`; Tree-sitter only
//! classifies the extracted code body of supported languages (`rust`, `javascript`/`jsx`,
//! `python`, `json`) into theme-independent [`crate::theme::CodeScope`] ranges.
//!
//! When compiled with `--no-default-features` (`not(feature = "syntax-highlighting")`),
//! the backend compiles cleanly as a zero-overhead stub returning empty spans.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use pica_buffer::{BufferOffset, Revision, Rope, TextSource};
#[cfg(test)]
use pica_editor::Run;
use pica_editor::RunStyle;
use pica_markdown::{RedNode, SyntaxKind};
use pica_workspace::DocumentId;
use rune::{Waker, task};

use crate::theme::CodeScope;

/// Largest fenced code body submitted to Tree-sitter (256 KiB).
pub(crate) const MAX_CODE_BYTES: usize = 256 * 1024;

/// Longest single code line submitted to Tree-sitter (4 KiB).
pub(crate) const MAX_CODE_LINE_BYTES: usize = 4 * 1024;

/// Maximum completed code bodies retained in one [`HighlightStore`].
const CACHE_CAPACITY: usize = 128;

/// Cancellation bit: a newer document revision or store clear invalidated the job.
pub(super) const CANCELLED: usize = 1;

/// Why no Tree-sitter scopes are available for a fenced code body.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum HighlightError {
    /// The feature is disabled or the requested language has no bundled grammar.
    #[cfg(feature = "syntax-highlighting")]
    #[error("no Tree-sitter grammar is available for this fence")]
    Unsupported,
    /// A newer document revision or cache clear cancelled the parse.
    #[cfg(feature = "syntax-highlighting")]
    #[error("highlighting was cancelled after an edit")]
    Cancelled,
    /// Tree-sitter failed or panicked while highlighting the source.
    #[error("Tree-sitter highlighting failed: {0}")]
    Backend(Arc<str>),
}

/// One contiguous mapping between code-local UTF-8 bytes and document buffer offsets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CodeSegment {
    /// Byte range inside [`CodeSource::content`].
    pub code: Range<usize>,
    /// Corresponding byte range inside the document [`Rope`].
    pub buffer: Range<BufferOffset>,
}

/// Extracted literal code body of a fenced block without fences or quote/list prefixes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CodeSource {
    /// Exact UTF-8 code bytes passed to Tree-sitter.
    pub content: Arc<str>,
    /// Ordered segment mapping back to document buffer offsets.
    pub segments: Arc<[CodeSegment]>,
}

impl CodeSource {
    /// Extracts the code body from `runs` clipped to a CST `CodeBody` range `body`.
    ///
    /// Trailing `\r`/`\n` characters are stripped so Live and Source projections share
    /// the exact same cache key. Returns `None` for empty bodies or bodies exceeding
    /// [`MAX_CODE_BYTES`] or [`MAX_CODE_LINE_BYTES`].
    #[cfg(test)]
    #[must_use]
    pub(crate) fn from_runs(text: &Rope, body: &Range<BufferOffset>, runs: &[Run]) -> Option<Self> {
        Self::from_styled_ranges(text, body, runs.iter().map(|r| (r.range.clone(), r.style)))
    }

    /// Extracts the code body from arbitrary `(range, style)` runs clipped to a CST
    /// `CodeBody` range `body`, skipping `SYNTAX` container prefixes and fences while
    /// preserving per-segment buffer mappings.
    #[must_use]
    pub(crate) fn from_styled_ranges(
        text: &Rope,
        body: &Range<BufferOffset>,
        runs: impl IntoIterator<Item = (Range<BufferOffset>, RunStyle)>,
    ) -> Option<Self> {
        let mut content = String::new();
        let mut segments: Vec<CodeSegment> = Vec::new();
        for (run_range, style) in runs {
            if !style.contains(RunStyle::CODE) || style.contains(RunStyle::SYNTAX) {
                continue;
            }
            let buffer = run_range.start.max(body.start)..run_range.end.min(body.end);
            if buffer.start >= buffer.end {
                continue;
            }
            let start = content.len();
            content.push_str(&text.slice(buffer.clone()));
            let code = start..content.len();
            if let Some(prev) = segments.last_mut()
                && prev.code.end == code.start
                && prev.buffer.end == buffer.start
            {
                prev.code.end = code.end;
                prev.buffer.end = buffer.end;
            } else {
                segments.push(CodeSegment { code, buffer });
            }
        }
        while content.ends_with(['\n', '\r']) {
            content.pop();
            if let Some(last) = segments.last_mut() {
                last.code.end = last.code.end.saturating_sub(1);
                last.buffer.end = BufferOffset::new(last.buffer.end.get().saturating_sub(1));
                if last.code.is_empty() {
                    segments.pop();
                }
            }
        }
        if !within_limits(&content) {
            return None;
        }
        Some(Self {
            content: Arc::from(content),
            segments: Arc::from(segments),
        })
    }

    /// Builds a [`CodeSource`] directly from contiguous code text anchored at `origin`.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn from_plain(code: &str, origin: BufferOffset) -> Option<Self> {
        let trimmed = code.trim_end_matches(['\n', '\r']);
        if !within_limits(trimmed) {
            return None;
        }
        let len = trimmed.len();
        Some(Self {
            content: Arc::from(trimmed),
            segments: Arc::from([CodeSegment {
                code: 0..len,
                buffer: origin..(origin + len),
            }]),
        })
    }

    /// Maps one code-local UTF-8 byte range to document buffer ranges, splitting cleanly
    /// across container prefixes (blockquotes, lists, callouts).
    #[must_use]
    pub(crate) fn map_scope(&self, range: &Range<usize>, scope: CodeScope) -> Vec<BufferScopeSpan> {
        let mut mapped: Vec<BufferScopeSpan> = Vec::new();
        for segment in self.segments.iter() {
            let start = range.start.max(segment.code.start);
            let end = range.end.min(segment.code.end);
            if start >= end {
                continue;
            }
            let buf_start = segment.buffer.start + (start - segment.code.start);
            let buf_end = segment.buffer.start + (end - segment.code.start);
            if let Some(prev) = mapped.last_mut()
                && prev.scope == scope
                && prev.range.end == buf_start
            {
                prev.range.end = buf_end;
            } else {
                mapped.push(BufferScopeSpan {
                    range: buf_start..buf_end,
                    scope,
                });
            }
        }
        mapped
    }
}

fn within_limits(content: &str) -> bool {
    !content.is_empty()
        && content.len() <= MAX_CODE_BYTES
        && !content
            .as_bytes()
            .split(|byte| *byte == b'\n')
            .any(|line| line.len() > MAX_CODE_LINE_BYTES)
}

/// Finds the literal `SyntaxKind::CodeBody` range beneath a top-level CST block,
/// including fenced blocks nested inside quotes, lists, or callouts.
#[cfg(test)]
#[must_use]
pub(crate) fn code_body_range(block: &RedNode) -> Option<Range<BufferOffset>> {
    let mut stack = vec![block.clone()];
    while let Some(node) = stack.pop() {
        if node.kind() == SyntaxKind::CodeBody {
            return Some(node.range());
        }
        let mut children: Vec<_> = node.child_nodes().collect();
        stack.extend(children.drain(..).rev());
    }
    None
}

/// Finds the literal `SyntaxKind::CodeBody` range beneath `block` that lies within
/// `leaf_range`, disambiguating containers (blockquotes, lists, callouts) holding
/// multiple fenced code blocks.
#[must_use]
pub(crate) fn code_body_range_in(
    block: &RedNode,
    leaf_range: &Range<BufferOffset>,
) -> Option<Range<BufferOffset>> {
    let mut stack = vec![block.clone()];
    while let Some(node) = stack.pop() {
        let range = node.range();
        if range.end <= leaf_range.start || range.start >= leaf_range.end {
            continue;
        }
        if node.kind() == SyntaxKind::CodeBody
            && range.start >= leaf_range.start
            && range.end <= leaf_range.end
        {
            return Some(range);
        }
        let mut children: Vec<_> = node.child_nodes().collect();
        stack.extend(children.drain(..).rev());
    }
    None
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
    /// Canonical grammar ID (`"rust"`, `"javascript"`, `"python"`, `"json"`).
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
    /// Background Tree-sitter job is in flight.
    Pending,
    /// Highlighting completed with code-local semantic spans.
    Ready(Arc<[ScopeSpan]>),
    /// Grammar failed or was cancelled/unsupported.
    Failed,
}

/// Snapshot of [`HighlightStore`] cache counters.
#[cfg(test)]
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

enum Entry {
    Pending {
        id: u64,
        waiters: Vec<(Option<DocumentId>, Revision)>,
        cancel: Arc<AtomicUsize>,
        used: u64,
    },
    Ready {
        spans: Arc<[ScopeSpan]>,
        used: u64,
    },
    Failed {
        #[cfg(all(test, feature = "syntax-highlighting"))]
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
    owner_revisions: HashMap<DocumentId, Revision>,
    landed: Vec<(HighlightRequest, Result<Vec<ScopeSpan>, HighlightError>)>,
    waker: Option<Waker>,
    clock: u64,
    next_id: u64,
    cancelled: usize,
}

impl Inner {
    fn tick(&mut self) -> u64 {
        self.clock = self.clock.saturating_add(1);
        self.clock
    }

    fn cancel_matching_waiters(
        &mut self,
        mut remove_waiter: impl FnMut(Option<DocumentId>, Revision) -> bool,
    ) {
        let mut stale = Vec::new();
        for (key, entry) in &mut self.entries {
            if let Entry::Pending {
                waiters, cancel, ..
            } = entry
            {
                let before = waiters.len();
                waiters.retain(|&(owner, at)| !remove_waiter(owner, at));
                if before > 0 && waiters.is_empty() {
                    cancel.store(CANCELLED, Ordering::SeqCst);
                    stale.push(key.clone());
                }
            }
        }
        self.cancelled = self.cancelled.saturating_add(stale.len());
        for key in &stale {
            self.entries.remove(key);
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

    fn evict(&mut self) {
        loop {
            let finished = self
                .entries
                .values()
                .filter(|entry| !entry.is_pending())
                .count();
            if finished <= CACHE_CAPACITY {
                break;
            }
            let oldest = self
                .entries
                .iter()
                .filter(|(_, entry)| !entry.is_pending())
                .min_by_key(|(_, entry)| entry.used())
                .map(|(key, _)| key.clone());
            match oldest {
                Some(key) => {
                    self.entries.remove(&key);
                }
                None => break,
            }
        }
    }
}

/// Async, content-hash-cached Tree-sitter highlighter shared across Live and Source views.
#[derive(Clone, Default)]
pub(crate) struct HighlightStore {
    inner: Arc<Mutex<Inner>>,
    ready_epoch: Arc<AtomicU64>,
}

impl HighlightStore {
    /// Creates an empty highlight store.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Monotonic counter incremented whenever any highlight batch lands or clears.
    #[must_use]
    pub(crate) fn ready_epoch(&self) -> u64 {
        self.ready_epoch.load(Ordering::Acquire)
    }

    /// Installs or replaces the Rune waker notified when a background parse lands.
    pub(crate) fn install_waker(&self, waker: Waker) {
        lock(&self.inner).waker = Some(waker);
    }

    /// Looks up cached scopes for `(source, language)`, spawning one background
    /// Tree-sitter job on a cache miss.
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
    ///
    /// Tracks `owner` alongside `revision` on pending jobs so editing or closing
    /// one document cancels only obsolete pending parses for that document without
    /// cancelling sibling open documents, while content-addressed `Ready` entries
    /// remain reusable across documents and revisions.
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
            let used = inner.tick();
            if let Some(entry) = inner.entries.get_mut(&key) {
                entry.touch(used);
                let slot = match entry {
                    Entry::Pending { waiters, .. } => {
                        if let Some((_, existing_rev)) =
                            waiters.iter_mut().find(|(o, _)| *o == owner)
                        {
                            *existing_rev = revision;
                        } else {
                            waiters.push((owner, revision));
                        }
                        HighlightSlot::Pending
                    }
                    Entry::Ready { spans, .. } => HighlightSlot::Ready(Arc::clone(spans)),
                    Entry::Failed { .. } => HighlightSlot::Failed,
                };
                return Some((key, slot));
            }
            inner.next_id = inner.next_id.saturating_add(1);
            let id = inner.next_id;
            let cancel = Arc::new(AtomicUsize::new(0));
            inner.entries.insert(
                key.clone(),
                Entry::Pending {
                    id,
                    waiters: vec![(owner, revision)],
                    cancel: Arc::clone(&cancel),
                    used,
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

    /// Releases revision tracking and cancels pending jobs waited on exclusively by `owner`
    /// when a document closes, preserving reusable content-addressed `Ready` entries.
    pub(crate) fn cancel_owner(&self, owner: DocumentId) {
        let mut inner = lock(&self.inner);
        inner.owner_revisions.remove(&owner);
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
        let landed = std::mem::take(&mut inner.landed);
        let mut changed = false;
        for (request, outcome) in landed {
            let current = inner.entries.get(&request.key).is_some_and(|entry| {
                matches!(
                    entry,
                    Entry::Pending { id, cancel, .. }
                        if *id == request.id && Arc::ptr_eq(cancel, &request.cancel)
                )
            });
            if !current {
                continue;
            }
            let used = inner.tick();
            let entry = match outcome {
                Ok(spans) => Entry::Ready {
                    spans: Arc::from(spans),
                    used,
                },
                Err(error) => {
                    #[cfg(not(all(test, feature = "syntax-highlighting")))]
                    let _ = error;
                    Entry::Failed {
                        #[cfg(all(test, feature = "syntax-highlighting"))]
                        message: Arc::from(error.to_string()),
                        used,
                    }
                }
            };
            inner.entries.insert(request.key, entry);
            inner.evict();
            changed = true;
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
        let mut cancelled = 0_usize;
        for entry in inner.entries.values() {
            if let Entry::Pending { cancel, .. } = entry {
                cancel.store(CANCELLED, Ordering::SeqCst);
                cancelled += 1;
            }
        }
        inner.cancelled = inner.cancelled.saturating_add(cancelled);
        inner.entries.clear();
        inner.owner_revisions.clear();
        inner.landed.clear();
        self.ready_epoch.fetch_add(1, Ordering::AcqRel);
    }

    /// Releases excess map and landed-queue capacity during Rune window rest
    /// without dropping cached highlight spans.
    pub(crate) fn trim_idle_capacity(&self) {
        let mut inner = lock(&self.inner);
        let entry_cap = (inner.entries.len().saturating_mul(2)).max(32);
        if inner.entries.capacity() > entry_cap {
            inner.entries.shrink_to(entry_cap);
        }
        let landed_cap = (inner.landed.len().saturating_mul(2)).max(16);
        if inner.landed.capacity() > landed_cap {
            inner.landed.shrink_to(landed_cap);
        }
    }

    /// Returns the cached failure reason for `key`, if any.
    #[cfg(all(test, feature = "syntax-highlighting"))]
    #[must_use]
    pub(crate) fn failure(&self, key: &CodeKey) -> Option<Arc<str>> {
        let inner = lock(&self.inner);
        match inner.entries.get(key)? {
            Entry::Failed { message, .. } => Some(Arc::clone(message)),
            _ => None,
        }
    }

    /// Returns cache statistics.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn stats(&self) -> HighlightCacheStats {
        let inner = lock(&self.inner);
        HighlightCacheStats {
            pending: inner.entries.values().filter(|e| e.is_pending()).count(),
            ready: inner
                .entries
                .values()
                .filter(|e| matches!(e, Entry::Ready { .. }))
                .count(),
            failed: inner
                .entries
                .values()
                .filter(|e| matches!(e, Entry::Failed { .. }))
                .count(),
            cancelled: inner.cancelled,
        }
    }

    /// Returns `true` when no background highlighting job is pending or unpolled.
    #[must_use]
    pub(crate) fn is_settled(&self) -> bool {
        let inner = lock(&self.inner);
        inner.landed.is_empty() && !inner.entries.values().any(Entry::is_pending)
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
        let waker = {
            let mut inner = lock(&self.inner);
            let still_current = inner.entries.get(&request.key).is_some_and(|entry| {
                matches!(
                    entry,
                    Entry::Pending { id, cancel, .. }
                        if *id == request.id && Arc::ptr_eq(cancel, &request.cancel)
                )
            });
            if !still_current {
                return;
            }
            inner.landed.push((request, outcome));
            inner.waker.clone()
        };
        if let Some(wake) = waker {
            wake();
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(feature = "syntax-highlighting")]
mod backend {
    use std::cell::RefCell;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, OnceLock};

    use tree_sitter_highlight::{HighlightConfiguration, HighlightEvent, Highlighter};

    #[cfg(test)]
    use super::within_limits;
    use super::{CANCELLED, HighlightError, HighlightRequest, ScopeSpan};
    use crate::theme::CodeScope;

    thread_local! {
        static HIGHLIGHTER: RefCell<Highlighter> = RefCell::new(Highlighter::new());
    }

    const HIGHLIGHT_NAMES: &[&str] = &[
        "attribute",
        "boolean",
        "character",
        "comment",
        "comment.documentation",
        "constant",
        "constant.builtin",
        "constructor",
        "embedded",
        "escape",
        "field",
        "float",
        "function",
        "function.builtin",
        "function.macro",
        "function.method",
        "keyword",
        "label",
        "method",
        "module",
        "number",
        "operator",
        "property",
        "property.builtin",
        "punctuation",
        "punctuation.bracket",
        "punctuation.delimiter",
        "punctuation.special",
        "string",
        "string.escape",
        "string.regexp",
        "string.special",
        "string.special.symbol",
        "tag",
        "type",
        "type.builtin",
        "type.parameter",
        "variable",
        "variable.builtin",
        "variable.member",
        "variable.parameter",
    ];

    struct LanguageConfig {
        id: &'static str,
        config: HighlightConfiguration,
    }

    static CONFIGURATIONS: OnceLock<Result<Vec<LanguageConfig>, String>> = OnceLock::new();

    pub(super) fn canonical_language(language: &str) -> Option<&'static str> {
        let lower = language.trim().to_ascii_lowercase();
        match lower.as_str() {
            "rust" | "rs" => Some("rust"),
            "javascript" | "js" | "jsx" | "mjs" | "cjs" | "node" => Some("javascript"),
            "python" | "py" | "python3" => Some("python"),
            "json" | "jsonc" => Some("json"),
            other => super::super::lex_highlight::canonical_lex_language(other),
        }
    }

    fn scope_from_capture(name: &str) -> Option<CodeScope> {
        let root = name.split('.').next().unwrap_or(name);
        match root {
            "keyword" => Some(CodeScope::Keyword),
            "string" => Some(CodeScope::String),
            "number" | "boolean" | "float" => Some(CodeScope::Number),
            "comment" => Some(CodeScope::Comment),
            "function" | "method" => Some(CodeScope::Function),
            "type" | "module" | "constructor" => Some(CodeScope::Type),
            "variable" | "label" => Some(CodeScope::Variable),
            "property" | "field" => Some(CodeScope::Property),
            "operator" => Some(CodeScope::Operator),
            "punctuation" => Some(CodeScope::Punctuation),
            "constant" => Some(CodeScope::Constant),
            "tag" => Some(CodeScope::Tag),
            "attribute" => Some(CodeScope::Attribute),
            "escape" | "character" => Some(CodeScope::Escape),
            "embedded" => Some(CodeScope::Embedded),
            _ => None,
        }
    }

    fn build_config(id: &'static str) -> Result<HighlightConfiguration, String> {
        let mut config = match id {
            "rust" => HighlightConfiguration::new(
                tree_sitter_rust::LANGUAGE.into(),
                "rust",
                tree_sitter_rust::HIGHLIGHTS_QUERY,
                tree_sitter_rust::INJECTIONS_QUERY,
                "",
            ),
            "javascript" => HighlightConfiguration::new(
                tree_sitter_javascript::LANGUAGE.into(),
                "javascript",
                &format!(
                    "{}\n{}",
                    tree_sitter_javascript::HIGHLIGHT_QUERY,
                    tree_sitter_javascript::JSX_HIGHLIGHT_QUERY
                ),
                tree_sitter_javascript::INJECTIONS_QUERY,
                tree_sitter_javascript::LOCALS_QUERY,
            ),
            "python" => HighlightConfiguration::new(
                tree_sitter_python::LANGUAGE.into(),
                "python",
                tree_sitter_python::HIGHLIGHTS_QUERY,
                "",
                "",
            ),
            "json" => HighlightConfiguration::new(
                tree_sitter_json::LANGUAGE.into(),
                "json",
                tree_sitter_json::HIGHLIGHTS_QUERY,
                "",
                "",
            ),
            _ => return Err(format!("unknown canonical language {id}")),
        }
        .map_err(|error| error.to_string())?;
        config.configure(HIGHLIGHT_NAMES);
        Ok(config)
    }

    fn configurations() -> Result<&'static [LanguageConfig], Arc<str>> {
        CONFIGURATIONS
            .get_or_init(|| {
                ["rust", "javascript", "python", "json"]
                    .into_iter()
                    .map(|id| {
                        Ok(LanguageConfig {
                            id,
                            config: build_config(id)?,
                        })
                    })
                    .collect()
            })
            .as_ref()
            .map(Vec::as_slice)
            .map_err(|error| Arc::from(error.as_str()))
    }

    pub(super) fn render(request: &HighlightRequest) -> Result<Vec<ScopeSpan>, HighlightError> {
        run_highlight(
            request.key.language.as_ref(),
            request.source.content.as_ref(),
            &request.cancel,
        )
    }

    #[cfg(test)]
    pub(super) fn highlight_sync(
        language: &str,
        code: &str,
    ) -> Result<Vec<ScopeSpan>, HighlightError> {
        let Some(canonical) = canonical_language(language) else {
            return Err(HighlightError::Unsupported);
        };
        let trimmed = code.trim_end_matches(['\n', '\r']);
        if !within_limits(trimmed) {
            return Ok(Vec::new());
        }
        let cancel = AtomicUsize::new(0);
        run_highlight(canonical, trimmed, &cancel)
    }

    fn run_highlight(
        canonical: &str,
        source_text: &str,
        cancel: &AtomicUsize,
    ) -> Result<Vec<ScopeSpan>, HighlightError> {
        if cancel.load(Ordering::SeqCst) & CANCELLED != 0 {
            return Err(HighlightError::Cancelled);
        }
        let configs = configurations().map_err(HighlightError::Backend)?;
        let Some(config) = configs.iter().find(|cfg| cfg.id == canonical) else {
            return super::super::lex_highlight::highlight_lex(canonical, source_text, cancel);
        };
        let bytes = source_text.as_bytes();
        HIGHLIGHTER.with(|cell| {
            let mut highlighter = cell.borrow_mut();
            highlighter.parser.reset();
            let events = highlighter
                .highlight(&config.config, bytes, Some(cancel), |_| None)
                .map_err(|error| HighlightError::Backend(Arc::from(error.to_string())))?;
            let mut active = Vec::new();
            let mut spans: Vec<ScopeSpan> = Vec::new();
            for event in events {
                let event = event.map_err(|error| {
                    if cancel.load(Ordering::SeqCst) != 0 {
                        HighlightError::Cancelled
                    } else {
                        HighlightError::Backend(Arc::from(error.to_string()))
                    }
                })?;
                match event {
                    HighlightEvent::HighlightStart(hl) => active.push(hl),
                    HighlightEvent::HighlightEnd => {
                        active.pop();
                    }
                    HighlightEvent::Source { start, end } => {
                        if start >= end || end > bytes.len() {
                            continue;
                        }
                        let Some(scope) = active
                            .last()
                            .and_then(|hl| HIGHLIGHT_NAMES.get(hl.0))
                            .and_then(|name| scope_from_capture(name))
                        else {
                            continue;
                        };
                        if let Some(prev) = spans.last_mut()
                            && prev.scope == scope
                            && prev.range.end == start
                        {
                            prev.range.end = end;
                        } else {
                            spans.push(ScopeSpan {
                                range: start..end,
                                scope,
                            });
                        }
                    }
                }
            }
            highlighter.parser.reset();
            Ok(spans)
        })
    }
}

#[cfg(not(feature = "syntax-highlighting"))]
mod backend {
    use super::{HighlightError, HighlightRequest, ScopeSpan};

    pub(super) fn canonical_language(_language: &str) -> Option<&'static str> {
        None
    }

    pub(super) fn render(request: &HighlightRequest) -> Result<Vec<ScopeSpan>, HighlightError> {
        let _ = &request.source;
        Ok(Vec::new())
    }

    #[cfg(test)]
    pub(super) fn highlight_sync(
        _language: &str,
        _code: &str,
    ) -> Result<Vec<ScopeSpan>, HighlightError> {
        Ok(Vec::new())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use pica_editor::{ProjectionPolicy, ViewportProjection, present_block};
    use pica_markdown::{DialectFlags, SyntaxTree};

    use super::*;

    fn extract_code(markdown: &str, policy: ProjectionPolicy) -> Option<CodeSource> {
        let text = Rope::from(markdown);
        let tree = SyntaxTree::parse(&text, DialectFlags::pica());
        let node = tree.top_level_block(0)?;
        let body = code_body_range(&node)?;
        let map = ViewportProjection::new(&text, &tree, policy, &[], None);
        let block = present_block(&text, &tree, &map, 0)?;
        CodeSource::from_runs(&text, &body, &block.leaves.first()?.runs)
    }

    #[test]
    fn live_and_source_projections_share_identical_extracted_code_and_map_cjk_crlf() {
        let md = "> ```rust\r\n> fn 名() { let s = \"😀\"; }\r\n> ```\r\n";
        let live = extract_code(md, ProjectionPolicy::LiveWysiwyg).expect("live code");
        let source = extract_code(md, ProjectionPolicy::RawSource).expect("raw code");
        assert_eq!(live.content, source.content);
        assert_eq!(live.content.as_ref(), "fn 名() { let s = \"😀\"; }");

        let pos = live.content.find("名").expect("CJK ident");
        let mapped = live.map_scope(&(pos..pos + "名".len()), CodeScope::Function);
        assert_eq!(mapped.len(), 1);
        let expected_start = md.find("名").unwrap();
        assert_eq!(mapped[0].range.start.get(), expected_start);
        assert_eq!(mapped[0].range.end.get(), expected_start + "名".len());
    }

    #[test]
    fn oversized_bodies_and_long_lines_are_rejected_cleanly() {
        let long_line = "x".repeat(MAX_CODE_LINE_BYTES + 1);
        assert!(CodeSource::from_plain(&long_line, BufferOffset::ZERO).is_none());
        let huge = "a\n".repeat(MAX_CODE_BYTES / 2 + 1);
        assert!(CodeSource::from_plain(&huge, BufferOffset::ZERO).is_none());
    }

    #[test]
    fn code_body_range_in_disambiguates_multiple_fences_in_one_container() {
        let md = "> ```rust\r\n> fn alpha() {}\r\n> ```\r\n>\r\n> ```python\r\n> def beta(): pass\r\n> ```\r\n";
        let text = Rope::from(md);
        let tree = SyntaxTree::parse(&text, DialectFlags::pica());
        let node = tree.top_level_block(0).expect("blockquote");
        let map = ViewportProjection::new(&text, &tree, ProjectionPolicy::LiveWysiwyg, &[], None);
        let block = present_block(&text, &tree, &map, 0).expect("presented block");
        let code_leaves: Vec<_> = block
            .leaves
            .iter()
            .filter(|l| {
                matches!(
                    l.kind,
                    pica_editor::LeafKind::CodeBlock { language: Some(_) }
                )
            })
            .collect();
        assert_eq!(code_leaves.len(), 2);

        let b0 = code_body_range_in(&node, &code_leaves[0].content_range).expect("body 0");
        let b1 = code_body_range_in(&node, &code_leaves[1].content_range).expect("body 1");
        let s0 = CodeSource::from_runs(&text, &b0, &code_leaves[0].runs).expect("src 0");
        let s1 = CodeSource::from_runs(&text, &b1, &code_leaves[1].runs).expect("src 1");
        assert_eq!(s0.content.as_ref(), "fn alpha() {}");
        assert_eq!(s1.content.as_ref(), "def beta(): pass");
    }

    #[cfg(feature = "syntax-highlighting")]
    mod enabled_tests {
        use std::thread;
        use std::time::{Duration, Instant};

        use super::*;

        fn settle(store: &HighlightStore) {
            let start = Instant::now();
            while !store.is_settled() {
                store.poll();
                assert!(
                    start.elapsed() < Duration::from_secs(10),
                    "highlight store did not settle"
                );
                thread::sleep(Duration::from_millis(2));
            }
            store.poll();
        }

        #[test]
        fn all_four_bundled_grammars_emit_valid_utf8_scopes() {
            for (lang, code, expected) in [
                (
                    "rs",
                    "// 注释 😀\r\nfn main() { let x = 42; }\r\n",
                    CodeScope::Comment,
                ),
                (
                    "jsx",
                    "const App = () => <div className=\"hi\">你好</div>;",
                    CodeScope::Keyword,
                ),
                (
                    "py",
                    "# 注释\ndef greet(name):\n    return f\"{name}\"\n",
                    CodeScope::Keyword,
                ),
                (
                    "json",
                    "{\"键\": \"值😀\", \"count\": 7}",
                    CodeScope::Number,
                ),
            ] {
                let spans = highlight_sync(lang, code).expect("grammar highlights");
                assert!(!spans.is_empty(), "{lang} emitted no spans");
                assert!(
                    spans.iter().any(|s| s.scope == expected),
                    "{lang}: {spans:?}"
                );
                for span in &spans {
                    assert!(span.range.start < span.range.end);
                    assert!(span.range.end <= code.len());
                    assert!(code.is_char_boundary(span.range.start));
                    assert!(code.is_char_boundary(span.range.end));
                }
            }
            assert_eq!(canonical_language("unknown-lang"), None);
        }

        #[test]
        fn pure_rust_lexical_highlighter_covers_fifty_plus_languages_with_valid_utf8_spans() {
            let samples = [
                (
                    "ts",
                    "interface User { id: number; name: string; } // 中文\nconst u: User = { id: 1, name: \"😀\" };",
                    CodeScope::Keyword,
                ),
                (
                    "go",
                    "package main\nfunc add(a int, b int) int { return a + b }",
                    CodeScope::Keyword,
                ),
                (
                    "cpp",
                    "#include <vector>\n// 注释\nint main() { return 0; }",
                    CodeScope::Attribute,
                ),
                (
                    "sql",
                    "-- query\nSELECT id, name FROM users WHERE active = TRUE;",
                    CodeScope::Keyword,
                ),
                (
                    "bash",
                    "#!/usr/bin/env bash\nexport PATH=\"$HOME/bin\"\necho \"hi\"",
                    CodeScope::Variable,
                ),
                (
                    "yaml",
                    "name: pica # comment\nversion: 2\nenabled: true",
                    CodeScope::Property,
                ),
                (
                    "toml",
                    "[package]\nname = \"pica\"\nversion = 1",
                    CodeScope::Tag,
                ),
                (
                    "html",
                    "<!-- hi --><div class=\"card\">你好</div>",
                    CodeScope::Tag,
                ),
                (
                    "css",
                    "@media screen { .btn { color: #ff00aa; width: 12px; } }",
                    CodeScope::Property,
                ),
                (
                    "diff",
                    "--- a/file.rs\n+++ b/file.rs\n@@ -1,2 +1,2 @@\n-old\n+new",
                    CodeScope::Attribute,
                ),
                (
                    "dockerfile",
                    "FROM rust:1.92\nWORKDIR /app\nRUN cargo build",
                    CodeScope::Keyword,
                ),
                (
                    "makefile",
                    "# build\nall:\n\t$(CC) main.c",
                    CodeScope::Function,
                ),
                ("latex", "% eq\n\\frac{1}{2} + $x$", CodeScope::Keyword),
                (
                    "wgsl",
                    "@vertex fn vs_main() -> vec4f { return vec4f(0.0); }",
                    CodeScope::Attribute,
                ),
                (
                    "kotlin",
                    "data class Note(val title: String)",
                    CodeScope::Keyword,
                ),
                (
                    "swift",
                    "struct Doc { let id: Int = 1 }",
                    CodeScope::Keyword,
                ),
                (
                    "zig",
                    "pub fn main() void { const x: u32 = 42; }",
                    CodeScope::Keyword,
                ),
                (
                    "haskell",
                    "-- fib\nfib :: Int -> Int\nfib n = n",
                    CodeScope::Comment,
                ),
                (
                    "lua",
                    "-- greet\nlocal function hi() return \"ok\" end",
                    CodeScope::Keyword,
                ),
                (
                    "ruby",
                    "def greet(name)\n  \"hi #{name}\"\nend",
                    CodeScope::Keyword,
                ),
                (
                    "php",
                    "<?php $x = 1; function run() { return true; }",
                    CodeScope::Variable,
                ),
                (
                    "hcl",
                    "resource \"aws_s3_bucket\" \"b\" { acl = \"private\" }",
                    CodeScope::Keyword,
                ),
                (
                    "graphql",
                    "type Query { note(id: ID!): String }",
                    CodeScope::Keyword,
                ),
                (
                    "protobuf",
                    "syntax = \"proto3\"; message Note { string id = 1; }",
                    CodeScope::Keyword,
                ),
                (
                    "solidity",
                    "contract Vault { uint256 public balance; }",
                    CodeScope::Keyword,
                ),
                (
                    "elixir",
                    "defmodule App do\n  def run, do: :ok\nend",
                    CodeScope::Keyword,
                ),
                (
                    "clojure",
                    "; sum\n(defn add [a b] (+ a b))",
                    CodeScope::Comment,
                ),
                (
                    "markdown",
                    "# Title\n> quote\nuse `code` here",
                    CodeScope::Keyword,
                ),
            ];
            for (lang, code, expected) in samples {
                let spans = highlight_sync(lang, code).expect("lex language highlights");
                assert!(!spans.is_empty(), "{lang} emitted no spans");
                assert!(
                    spans.iter().any(|s| s.scope == expected),
                    "{lang} missing expected {expected:?}: {spans:?}"
                );
                for span in &spans {
                    assert!(span.range.start < span.range.end);
                    assert!(span.range.end <= code.len());
                    assert!(code.is_char_boundary(span.range.start));
                    assert!(code.is_char_boundary(span.range.end));
                }
            }
            // Verify >= 55 distinct canonical languages are recognized.
            let probes = [
                "rust",
                "js",
                "py",
                "json",
                "ts",
                "tsx",
                "c",
                "cpp",
                "cs",
                "objc",
                "go",
                "java",
                "kt",
                "swift",
                "zig",
                "odin",
                "v",
                "d",
                "nim",
                "dart",
                "scala",
                "groovy",
                "rb",
                "php",
                "lua",
                "pl",
                "r",
                "jl",
                "ex",
                "erl",
                "hs",
                "ml",
                "fs",
                "clj",
                "lisp",
                "gleam",
                "f90",
                "bash",
                "fish",
                "ps1",
                "bat",
                "sql",
                "html",
                "xml",
                "css",
                "scss",
                "yaml",
                "toml",
                "ini",
                "dockerfile",
                "makefile",
                "cmake",
                "nix",
                "hcl",
                "graphql",
                "proto",
                "prisma",
                "cue",
                "starlark",
                "md",
                "tex",
                "diff",
                "wgsl",
                "glsl",
                "hlsl",
                "sol",
                "asm",
                "wat",
            ];
            let unique: std::collections::HashSet<&'static str> = probes
                .iter()
                .filter_map(|p| canonical_language(p))
                .collect();
            assert!(
                unique.len() >= 55,
                "expected at least 55 canonical languages, got {}",
                unique.len()
            );
        }

        #[test]
        fn async_store_caches_across_revisions_and_wakes_host() {
            let store = HighlightStore::new();
            let wakes = Arc::new(AtomicUsize::new(0));
            store.install_waker({
                let wakes = Arc::clone(&wakes);
                Arc::new(move || {
                    wakes.fetch_add(1, Ordering::SeqCst);
                })
            });

            let source =
                CodeSource::from_plain("fn hello() -> u32 { 7 }", BufferOffset::new(10)).unwrap();
            let (key, slot) = store
                .lookup(&source, "rs", Revision::new(1))
                .expect("Rust supported");
            assert_eq!(slot, HighlightSlot::Pending);

            settle(&store);
            assert!(wakes.load(Ordering::SeqCst) >= 1);
            assert_eq!(store.stats().ready, 1);

            let spans = store.spans_for_source(&source, "rust", Revision::new(99));
            assert!(!spans.is_empty());
            assert!(spans.iter().all(|s| s.range.start.get() >= 10));
            assert!(store.failure(&key).is_none());

            store.clear();
            assert_eq!(store.stats().ready, 0);
        }

        #[test]
        fn advance_revision_cancels_stale_pending_jobs() {
            let store = HighlightStore::new();
            let source = CodeSource::from_plain("fn old() {}", BufferOffset::ZERO).unwrap();
            let _ = store.lookup(&source, "rust", Revision::new(1));
            store.advance_revision(Revision::new(2));
            assert_eq!(store.stats().cancelled, 1);
            assert_eq!(store.stats().pending, 0);
            settle(&store);
            assert_eq!(
                store.stats().ready,
                0,
                "cancelled job must not populate cache when it lands"
            );
        }

        #[test]
        fn owner_scoped_revision_cancellation_preserves_siblings_reuses_ready_and_limits_wakes() {
            let store = HighlightStore::new();
            let wakes = Arc::new(AtomicUsize::new(0));
            store.install_waker({
                let wakes = Arc::clone(&wakes);
                Arc::new(move || {
                    wakes.fetch_add(1, Ordering::SeqCst);
                })
            });

            let dir = tempfile::TempDir::new().unwrap();
            std::fs::write(dir.path().join("a.md"), "# A\n").unwrap();
            std::fs::write(dir.path().join("b.md"), "# B\n").unwrap();
            let mut ws = pica_workspace::WorkspaceSession::open(
                dir.path(),
                pica_workspace::WorkspaceConfig::default(),
            )
            .unwrap();
            let doc_a = ws.open_document(&ws.resolve("a.md").unwrap()).unwrap();
            let doc_b = ws.open_document(&ws.resolve("b.md").unwrap()).unwrap();

            // Pre-populate a content-addressed Ready entry that must survive revision advances.
            let reusable =
                CodeSource::from_plain("fn shared_ready() -> usize { 42 }", BufferOffset::ZERO)
                    .unwrap();
            let _ = store.lookup_for_owner(doc_a, &reusable, "rust", Revision::new(1));
            settle(&store);
            assert_eq!(store.stats().ready, 1);
            wakes.store(0, Ordering::SeqCst);

            // Simulate a slow in-flight pending job for doc_a (exclusive), doc_b (exclusive),
            // and a shared pending job waited on by BOTH doc_a and doc_b.
            let large_body = format!(
                "// 中文注释 😀\r\n{}",
                "fn compute(x: usize) -> usize { x + 1 }\r\n".repeat(400)
            );
            let src_a = CodeSource::from_plain(&large_body, BufferOffset::ZERO).unwrap();
            let src_b = CodeSource::from_plain(
                "fn sibling_doc() -> &'static str { \"你好😀\" }\r\n",
                BufferOffset::ZERO,
            )
            .unwrap();
            let src_shared =
                CodeSource::from_plain("fn shared_pending() { let x = 9; }", BufferOffset::ZERO)
                    .unwrap();

            let _ = store.lookup_for_owner(doc_a, &src_a, "rust", Revision::new(2));
            let _ = store.lookup_for_owner(doc_b, &src_b, "rust", Revision::new(1));
            let _ = store.lookup_for_owner(doc_a, &src_shared, "rust", Revision::new(2));
            let _ = store.lookup_for_owner(doc_b, &src_shared, "rust", Revision::new(1));

            // Advance ONLY doc_a to revision 3: doc_a's exclusive pending job cancels,
            // while doc_b's job and the shared pending job stay alive, and Ready cache stays intact.
            store.advance_owner_revision(doc_a, Revision::new(3));
            assert_eq!(store.stats().cancelled, 1);
            assert_eq!(store.stats().ready, 1);

            settle(&store);
            // doc_b's exclusive job + shared job landed; cancelled src_a must NOT be cached.
            let (_, slot_b) = store
                .lookup_for_owner(doc_b, &src_b, "rust", Revision::new(1))
                .expect("rust supported");
            assert!(matches!(slot_b, HighlightSlot::Ready(_)));
            let (_, slot_shared) = store
                .lookup_for_owner(doc_b, &src_shared, "rust", Revision::new(1))
                .expect("rust supported");
            assert!(matches!(slot_shared, HighlightSlot::Ready(_)));
            let (_, slot_reusable) = store
                .lookup_for_owner(doc_a, &reusable, "rust", Revision::new(99))
                .expect("rust supported");
            assert!(matches!(slot_reusable, HighlightSlot::Ready(_)));

            // Rapid typing in doc_a: each new revision cancels the previous revision's pending job.
            let wakes_before_typing = wakes.load(Ordering::SeqCst);
            let mut last_src = None;
            for step in 4_u64..18 {
                let code = format!(
                    "// 键入 {step} 😀\r\nfn step_{step}(v: u64) -> u64 {{ v + {step} }}\r\n"
                );
                let src = CodeSource::from_plain(&code, BufferOffset::new(12)).unwrap();
                store.advance_owner_revision(doc_a, Revision::new(step));
                let _ = store.lookup_for_owner(doc_a, &src, "rust", Revision::new(step));
                assert!(
                    store.stats().pending <= 1,
                    "rapid typing must never accumulate unbounded pending jobs"
                );
                last_src = Some(src);
            }
            let cancelled_after_typing = store.stats().cancelled;
            assert!(cancelled_after_typing >= 2);
            settle(&store);
            let final_src = last_src.expect("final source");
            let (_, final_slot) = store
                .lookup_for_owner(doc_a, &final_src, "rust", Revision::new(17))
                .expect("rust supported");
            assert!(matches!(final_slot, HighlightSlot::Ready(_)));

            // Verify poll_deferred never synchronously calls waker.
            let wakes_before_poll = wakes.load(Ordering::SeqCst);
            assert!(!store.poll_deferred(true));
            assert_eq!(wakes.load(Ordering::SeqCst), wakes_before_poll);
            assert!(wakes_before_poll >= wakes_before_typing);

            // Closing doc_a cancels any exclusive pending job for doc_a while keeping Ready entries.
            let closing_src =
                CodeSource::from_plain("fn closing_only() -> i32 { 12345 }", BufferOffset::ZERO)
                    .unwrap();
            let _ = store.lookup_for_owner(doc_a, &closing_src, "rust", Revision::new(18));
            let ready_before_close = store.stats().ready;
            store.cancel_owner(doc_a);
            assert_eq!(store.stats().pending, 0);
            assert_eq!(store.stats().ready, ready_before_close);
            settle(&store);
            assert_eq!(store.stats().ready, ready_before_close);
        }
    }

    #[cfg(not(feature = "syntax-highlighting"))]
    #[test]
    fn disabled_feature_returns_empty_spans_cleanly() {
        assert_eq!(canonical_language("rust"), None);
        assert_eq!(highlight_sync("rust", "fn main() {}").unwrap(), Vec::new());
        let store = HighlightStore::new();
        let source = CodeSource::from_plain("fn main() {}", BufferOffset::ZERO).unwrap();
        assert!(store.lookup(&source, "rust", Revision::new(1)).is_none());
        assert!(
            store
                .spans_for_source(&source, "rust", Revision::new(1))
                .is_empty()
        );
        assert!(!store.poll());
        assert!(store.is_settled());
    }
}
