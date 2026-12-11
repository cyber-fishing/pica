//! Asynchronous Tree-sitter fenced-code highlighting shared across Live and Source modes.
//!
//! Markdown block structure always comes from `pica-markdown`; Tree-sitter only
//! classifies the extracted code body of supported languages (`rust`, `javascript`/`jsx`,
//! `python`, `json`) into theme-independent [`crate::theme::CodeScope`] ranges.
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

use pica_buffer::{BufferOffset, Revision, Rope, TextSource};
#[cfg(test)]
use pica_editor::Run;
use pica_editor::RunStyle;
use pica_markdown::{RedNode, SyntaxKind};
use pica_workbench::render_queue::{RenderCache, Slot};
use pica_workspace::DocumentId;
use rune::{Waker, task};

use super::async_store::{DeferredQueue, WakerSlot, lock, shrink_capacity_target};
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

struct PendingJob {
    id: u64,
    waiters: Vec<(Option<DocumentId>, Revision)>,
    cancel: Arc<AtomicUsize>,
}

struct Inner {
    cache: RenderCache<CodeKey, Arc<[ScopeSpan]>>,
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

/// Async, content-hash-cached Tree-sitter highlighter shared across Live and Source views.
#[derive(Clone, Default)]
pub(crate) struct HighlightStore {
    inner: Arc<Mutex<Inner>>,
    waker: WakerSlot,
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
        self.waker.install(waker);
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
                    inner
                        .cache
                        .finish(request.key, Slot::Ready(Arc::from(spans)));
                }
                Err(error) => {
                    #[cfg(test)]
                    inner.failed_keys.insert(request.key.clone());
                    inner
                        .cache
                        .finish(request.key, Slot::Failed(Arc::from(error.to_string())));
                }
            }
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
        for job in inner.pending.values() {
            job.cancel.store(CANCELLED, Ordering::SeqCst);
        }
        inner.cancelled = inner.cancelled.saturating_add(inner.pending.len());
        inner.pending.clear();
        inner.cache.clear();
        #[cfg(test)]
        inner.failed_keys.clear();
        inner.owner_revisions.clear();
        inner.landed.clear();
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
    #[cfg(test)]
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
#[path = "highlight_tests.rs"]
mod tests;
