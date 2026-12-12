//! Off-thread debounced spell & grammar worker with `(doc_id, revision)` fencing
//! and visible-block-first scheduling via [`pica_editor::SpellCheckPlan`].
//!
//! Strictly pure Rust with zero UI-framework dependencies: the background thread
//! is spawned lazily only on the first [`SpellWorker::schedule`] call, so
//! disabling spellcheck incurs zero threads and zero lexicon memory.

use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use pica_buffer::{BufferOffset, TextSource as _};
use pica_editor::{DocumentSession, SpellCheckPlan};

use crate::spell_grammar::{SpellDiagnostic, check_prose_span};

/// Default edit debounce window before running offline spell & grammar checks.
pub const DEFAULT_SPELL_DEBOUNCE: Duration = Duration::from_millis(300);

/// Pre-extracted natural-language prose spans for one top-level CST block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedBlockPayload {
    /// Zero-based top-level CST block index.
    pub block_index: usize,
    /// Document byte range and exact UTF-8 prose text for each checkable span
    /// emitted by `pica_markdown::extract_block_spell_ranges`.
    pub spans: Vec<(Range<usize>, String)>,
}

/// Revision-stamped offline spell & grammar check job sent to [`SpellWorker`].
#[derive(Clone, Debug)]
pub struct SpellCheckRequest {
    /// Stable document identifier (e.g. `DocumentId` raw u64).
    pub doc_id: u64,
    /// Document revision at snapshot time (for strict stale-result fencing).
    pub revision: u64,
    /// Visible-first prioritized CST block payloads.
    pub blocks: Vec<PlannedBlockPayload>,
    /// Snapshot of persisted user dictionary words (normalized lowercase).
    pub user_words: BTreeSet<String>,
    /// Additional session-ignored or workspace glossary words (normalized lowercase).
    pub extra_words: BTreeSet<String>,
    /// Whether deterministic English grammar rules run alongside spelling.
    pub include_grammar: bool,
    /// Debounce wait before starting this job on the worker thread.
    pub debounce: Duration,
}

/// Completed revision-fenced diagnostics produced by [`SpellWorker`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpellCheckResult {
    /// Document identifier matching [`SpellCheckRequest::doc_id`].
    pub doc_id: u64,
    /// Document revision matching [`SpellCheckRequest::revision`].
    pub revision: u64,
    /// Block indices checked in this pass (in priority order).
    pub checked_blocks: Vec<usize>,
    /// Diagnostics sorted in ascending document byte order.
    pub diagnostics: Vec<SpellDiagnostic>,
}

/// Builds a [`SpellCheckRequest`] from `#503-PR1`'s visible-first [`SpellCheckPlan`],
/// slicing ONLY CST-extracted `checkable_spans` out of `session.text()`.
#[must_use]
pub fn build_request_from_plan(
    doc_id: u64,
    session: &DocumentSession,
    plan: &SpellCheckPlan,
    user_words: BTreeSet<String>,
    extra_words: BTreeSet<String>,
    include_grammar: bool,
    debounce: Duration,
) -> SpellCheckRequest {
    let text = session.text();
    let mut blocks = Vec::with_capacity(plan.blocks.len());
    for planned in &plan.blocks {
        let mut spans = Vec::with_capacity(planned.ranges.checkable_spans.len());
        for span in &planned.ranges.checkable_spans {
            let range = BufferOffset::new(span.start)..BufferOffset::new(span.end);
            let slice = text.slice(range).to_string();
            if !slice.is_empty() {
                spans.push((span.clone(), slice));
            }
        }
        blocks.push(PlannedBlockPayload {
            block_index: planned.ranges.block_index,
            spans,
        });
    }
    SpellCheckRequest {
        doc_id,
        revision: plan.revision.get(),
        blocks,
        user_words,
        extra_words,
        include_grammar,
        debounce,
    }
}

/// Runs `request` synchronously and returns a revision-stamped [`SpellCheckResult`].
#[must_use]
pub fn check_request_sync(request: &SpellCheckRequest) -> SpellCheckResult {
    check_request_cancellable(request, None, 0).unwrap_or(SpellCheckResult {
        doc_id: request.doc_id,
        revision: request.revision,
        checked_blocks: Vec::new(),
        diagnostics: Vec::new(),
    })
}

fn check_request_cancellable(
    request: &SpellCheckRequest,
    generation: Option<&AtomicU64>,
    expected_gen: u64,
) -> Option<SpellCheckResult> {
    let mut checked_blocks = Vec::with_capacity(request.blocks.len());
    let mut diagnostics = Vec::new();
    for block in &request.blocks {
        if generation.is_some_and(|g| g.load(Ordering::Acquire) != expected_gen) {
            return None;
        }
        checked_blocks.push(block.block_index);
        for (span_range, span_text) in &block.spans {
            let block_diags = check_prose_span(
                block.block_index,
                span_range.start,
                span_text,
                request.include_grammar,
                &request.user_words,
                &request.extra_words,
            );
            diagnostics.extend(block_diags);
        }
    }
    if generation.is_some_and(|g| g.load(Ordering::Acquire) != expected_gen) {
        return None;
    }
    diagnostics.sort_by_key(|d| (d.range.start, d.range.end));
    Some(SpellCheckResult {
        doc_id: request.doc_id,
        revision: request.revision,
        checked_blocks,
        diagnostics,
    })
}

enum WorkerCmd {
    Schedule {
        generation: u64,
        request: SpellCheckRequest,
    },
    Cancel,
    Shutdown,
}

/// Background debounced spell & grammar worker with lazy thread startup and
/// strict `(doc_id, revision)` fencing.
pub struct SpellWorker {
    tx: Option<mpsc::Sender<WorkerCmd>>,
    rx: Option<mpsc::Receiver<(u64, SpellCheckResult)>>,
    handle: Option<JoinHandle<()>>,
    generation: Arc<AtomicU64>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Default for SpellWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl SpellWorker {
    /// Creates an idle worker without spawning any background thread yet.
    #[must_use]
    pub fn new() -> Self {
        Self {
            tx: None,
            rx: None,
            handle: None,
            generation: Arc::new(AtomicU64::new(0)),
            wake: None,
        }
    }

    /// Installs a host wakeup callback invoked strictly from the background
    /// worker thread whenever a fresh result is ready (never called
    /// synchronously inside `poll()`).
    pub fn set_wake(&mut self, wake: Option<Arc<dyn Fn() + Send + Sync>>) {
        self.wake = wake;
    }

    /// Returns `true` when the background worker thread is currently spawned.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.tx.is_some()
    }

    /// Schedules `request` on the background worker, superseding any earlier
    /// debounced or in-flight request via the monotonic generation fence.
    pub fn schedule(&mut self, request: SpellCheckRequest) {
        self.ensure_started();
        let next_gen = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        if let Some(tx) = &self.tx {
            let _ = tx.send(WorkerCmd::Schedule {
                generation: next_gen,
                request,
            });
        }
    }

    /// Cancels any debounced or in-flight job without shutting down the thread.
    pub fn cancel(&mut self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        if let Some(tx) = &self.tx {
            let _ = tx.send(WorkerCmd::Cancel);
        }
        if let Some(rx) = &self.rx {
            while rx.try_recv().is_ok() {}
        }
    }

    /// Drains all queued worker responses and returns the latest result matching
    /// `(expected_doc_id, expected_revision)` and the current generation fence.
    /// Any stale results from superseded edits or earlier documents are dropped.
    #[must_use]
    pub fn drain_for(
        &mut self,
        expected_doc_id: u64,
        expected_revision: u64,
    ) -> Option<SpellCheckResult> {
        let rx = self.rx.as_ref()?;
        let current_gen = self.generation.load(Ordering::Acquire);
        let mut latest = None;
        while let Ok((result_gen, result)) = rx.try_recv() {
            if result_gen == current_gen
                && result.doc_id == expected_doc_id
                && result.revision == expected_revision
            {
                latest = Some(result);
            }
        }
        latest
    }

    /// Stops and joins the background worker thread cleanly (called when
    /// switching to `SpellCheckLevel::Off` or on drop).
    pub fn shutdown(&mut self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(WorkerCmd::Shutdown);
        }
        self.rx = None;
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }

    fn ensure_started(&mut self) {
        if self.tx.is_some() {
            return;
        }
        let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCmd>();
        let (res_tx, res_rx) = mpsc::channel::<(u64, SpellCheckResult)>();
        let generation = Arc::clone(&self.generation);
        let wake = self.wake.clone();
        let spawned = std::thread::Builder::new()
            .name("pica-spell-worker".to_owned())
            .spawn(move || worker_loop(cmd_rx, res_tx, generation, wake));
        if let Ok(handle) = spawned {
            self.tx = Some(cmd_tx);
            self.rx = Some(res_rx);
            self.handle = Some(handle);
        }
    }
}

impl Drop for SpellWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn worker_loop(
    cmd_rx: mpsc::Receiver<WorkerCmd>,
    res_tx: mpsc::Sender<(u64, SpellCheckResult)>,
    generation: Arc<AtomicU64>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
) {
    let mut pending: Option<(u64, SpellCheckRequest, Instant)> = None;

    loop {
        let next_cmd = match &pending {
            None => match cmd_rx.recv() {
                Ok(cmd) => Some(cmd),
                Err(_) => return,
            },
            Some((_, _, deadline)) => {
                let now = Instant::now();
                if now >= *deadline {
                    None
                } else {
                    match cmd_rx.recv_timeout(deadline.saturating_duration_since(now)) {
                        Ok(cmd) => Some(cmd),
                        Err(mpsc::RecvTimeoutError::Timeout) => None,
                        Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    }
                }
            }
        };

        if let Some(cmd) = next_cmd {
            match cmd {
                WorkerCmd::Schedule {
                    generation: req_gen,
                    request,
                } => {
                    let deadline = Instant::now() + request.debounce;
                    pending = Some((req_gen, request, deadline));
                }
                WorkerCmd::Cancel => {
                    pending = None;
                }
                WorkerCmd::Shutdown => return,
            }
            continue;
        }

        if let Some((req_gen, request, _)) = pending.take()
            && generation.load(Ordering::Acquire) == req_gen
            && let Some(result) = check_request_cancellable(&request, Some(&generation), req_gen)
            && res_tx.send((req_gen, result)).is_ok()
            && let Some(ref notify) = wake
        {
            notify();
        }
    }
}
