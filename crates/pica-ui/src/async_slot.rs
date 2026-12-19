//! Generation-fenced, wake-coalesced async task primitives for `pica-ui`.
//!
//! Centralizes the `rune::task::spawn` + `mpsc::channel` + `rune::Waker` +
//! generation-fencing plumbing shared across UI panels, hosts, and island stores.
//!
//! # Concurrency Invariant (C-9)
//!
//! **NEVER call [`rune::Waker`] synchronously inside any `poll*` or `try_recv`
//! method.** Doing so causes 0 ms self-wake busy-spin loops on occluded frames.
//! Wakers are invoked exclusively from background worker threads after sending
//! new data into a channel.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak, mpsc};

use rune::Waker;

/// Locks `mutex`, recovering inner state cleanly if a prior holder panicked.
pub(crate) fn lock_mutex<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Thread-safe, cheap-to-clone holder for an optional Rune [`Waker`].
///
/// One `WakerSlot` can be shared across multiple [`TaskSlot`],
/// [`ProgressTaskSlot`], or [`EventChannel`] fields on the same host so
/// `install_waker` only updates one shared slot.
#[derive(Clone, Default)]
pub(crate) struct WakerSlot {
    inner: Arc<Mutex<Option<Waker>>>,
}

impl WakerSlot {
    /// Creates an empty waker slot (wakes are no-ops until [`Self::install`] runs).
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Installs or replaces the Rune host waker.
    pub(crate) fn install(&self, waker: Waker) {
        *lock_mutex(&self.inner) = Some(waker);
    }

    /// Invokes the installed waker if present (dropping the lock before calling).
    ///
    /// **Invariant C-9**: callers must invoke this ONLY from background worker
    /// threads after publishing fresh results — never synchronously inside `poll`.
    pub(crate) fn wake(&self) {
        let waker = lock_mutex(&self.inner).clone();
        if let Some(wake) = waker {
            wake();
        }
    }

    /// Creates a [`Waker`] proxy that dynamically forwards to whatever waker is
    /// currently installed in this slot.
    #[must_use]
    pub(crate) fn proxy_waker(&self) -> Waker {
        let slot = self.clone();
        Arc::new(move || slot.wake())
    }
}

/// Latest-wins, generation-fenced single-flight background task slot.
///
/// Starting a new task (or calling [`Self::cancel`]) advances the monotonic
/// `generation` counter so any stale in-flight completion is silently discarded
/// on [`Self::poll`].
pub(crate) struct TaskSlot<Out> {
    tx: mpsc::Sender<(u64, Out)>,
    rx: mpsc::Receiver<(u64, Out)>,
    waker: WakerSlot,
    generation: u64,
    running: bool,
}

impl<Out> Default for TaskSlot<Out> {
    fn default() -> Self {
        Self::new()
    }
}

impl<Out> TaskSlot<Out> {
    /// Creates an idle task slot with its own standalone [`WakerSlot`].
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::with_waker(WakerSlot::new())
    }

    /// Creates an idle task slot sharing `waker` with sibling slots on the same host.
    #[must_use]
    pub(crate) fn with_waker(waker: WakerSlot) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            rx,
            waker,
            generation: 0,
            running: false,
        }
    }

    /// Installs or replaces the Rune waker notified when background work finishes.
    #[allow(dead_code)]
    pub(crate) fn install_waker(&self, waker: Waker) {
        self.waker.install(waker);
    }

    /// Whether a background task for the current generation is currently in flight.
    #[must_use]
    pub(crate) const fn is_running(&self) -> bool {
        self.running
    }

    /// Current monotonic generation token.
    #[must_use]
    pub(crate) const fn generation(&self) -> u64 {
        self.generation
    }

    /// Advances the generation token without spawning work (for example when
    /// seeding a synchronous state snapshot).
    pub(crate) fn bump_generation(&mut self) -> u64 {
        // A cancelled worker can finish long after its panel has closed.
        // Disconnect its sender so the result is dropped on that worker
        // even if the UI never polls this slot again.
        if self.running {
            (self.tx, self.rx) = mpsc::channel();
            self.running = false;
        }
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    /// Cancels tracking of any in-flight task by advancing the generation fence
    /// and discarding any already-queued stale replies.
    pub(crate) fn cancel(&mut self) -> u64 {
        self.bump_generation();
        while self.rx.try_recv().is_ok() {}
        self.generation
    }

    /// Injects a synthetic result for the current generation without invoking the waker
    /// (preserves C-9 when surfacing synchronous spawn errors on the next [`Self::poll`]).
    #[allow(dead_code)]
    pub(crate) fn inject(&mut self, out: Out) {
        let _ = self.tx.send((self.generation, out));
    }

    /// Drains the channel on the UI thread, returning the latest result matching
    /// the active generation and silently discarding stale completions.
    ///
    /// Strictly obeys Invariant C-9: never invokes the installed [`Waker`].
    pub(crate) fn poll(&mut self) -> Option<Out> {
        let mut latest = None;
        while let Ok((gen_id, out)) = self.rx.try_recv() {
            if gen_id == self.generation {
                self.running = false;
                latest = Some(out);
            }
        }
        latest
    }
}

impl<Out: Send + 'static> TaskSlot<Out> {
    /// Spawns `work` on Rune's worker pool under a fresh generation, superseding
    /// any prior in-flight task on this slot.
    pub(crate) fn start<'a>(
        &mut self,
        name: impl Into<std::borrow::Cow<'a, str>>,
        work: impl FnOnce() -> Out + Send + 'static,
    ) -> Result<u64, std::io::Error> {
        let gen_id = self.bump_generation();
        self.running = true;
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        let spawned = rune::task::spawn(name, move || {
            let out = work();
            if tx.send((gen_id, out)).is_ok() {
                waker.wake();
            }
        });
        if let Err(err) = spawned {
            self.running = false;
            return Err(err);
        }
        Ok(gen_id)
    }

    /// Spawns `work` only if the slot is currently idle; returns `Ok(None)` when
    /// a task is already running.
    pub(crate) fn start_if_idle<'a>(
        &mut self,
        name: impl Into<std::borrow::Cow<'a, str>>,
        work: impl FnOnce() -> Out + Send + 'static,
    ) -> Result<Option<u64>, std::io::Error> {
        if self.running {
            return Ok(None);
        }
        self.start(name, work).map(Some)
    }

    /// Convenience wrapper around [`Self::start`] returning `true` when spawned.
    pub(crate) fn spawn<'a>(
        &mut self,
        name: impl Into<std::borrow::Cow<'a, str>>,
        work: impl FnOnce() -> Out + Send + 'static,
    ) -> bool {
        self.start(name, work).is_ok()
    }
}

/// Spawns a fire-and-forget cleanup/teardown task off the UI thread; if the
/// worker pool rejects the spawn, runs the cleanup closure synchronously so
/// resources are still deterministically released without silently ignoring errors.
pub(crate) fn spawn_cleanup_or_run<'a>(
    name: impl Into<std::borrow::Cow<'a, str>>,
    cleanup: impl FnOnce() + Send + 'static,
) {
    // Wrap in `Mutex<Option<_>>` so if `rune::task::spawn` ever returns `Err`,
    // the closure is still executed once synchronously instead of being dropped silently.
    let task_cell = Arc::new(Mutex::new(Some(cleanup)));
    let worker_cell = Arc::clone(&task_cell);
    if rune::task::spawn(name, move || {
        if let Some(work) = lock_mutex(&worker_cell).take() {
            work();
        }
    })
    .is_err()
        && let Some(work) = lock_mutex(&task_cell).take()
    {
        work();
    }
}

/// Cloneable progress sink passed to [`ProgressTaskSlot::start`] workers.
///
/// A generation owns a single pending snapshot. Superseded snapshots are
/// released immediately, even if a hidden window stops polling.
pub(crate) struct ProgressReporter<P> {
    pending: Weak<Mutex<Option<P>>>,
    waker: WakerSlot,
}

impl<P> Clone for ProgressReporter<P> {
    fn clone(&self) -> Self {
        Self {
            pending: self.pending.clone(),
            waker: self.waker.clone(),
        }
    }
}

impl<P> ProgressReporter<P> {
    /// Only the first snapshot between polls needs a wake.
    pub(crate) fn report(&self, progress: P) {
        if let Some(pending) = self.pending.upgrade() {
            let previous = lock_mutex(&pending).replace(progress);
            if previous.is_none() {
                self.waker.wake();
            }
        }
    }
}

/// Outcome returned by [`ProgressTaskSlot::poll`].
#[derive(Debug)]
pub(crate) struct ProgressPoll<P, Out> {
    /// Latest progress update received this poll (when the task is still running).
    pub progress: Option<P>,
    /// Terminal completion value if the current-generation task finished this poll.
    pub finished: Option<Out>,
}

/// Generation-fenced single-flight background task slot with coalesced progress streaming.
pub(crate) struct ProgressTaskSlot<P, Out> {
    task: TaskSlot<Out>,
    pending: Option<Arc<Mutex<Option<P>>>>,
    latest_progress: Option<P>,
}

impl<P, Out> Default for ProgressTaskSlot<P, Out> {
    fn default() -> Self {
        Self::new()
    }
}

impl<P, Out> ProgressTaskSlot<P, Out> {
    /// Creates an idle progress task slot with its own standalone [`WakerSlot`].
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::with_waker(WakerSlot::new())
    }

    /// Creates an idle progress task slot sharing `waker` with sibling slots.
    #[must_use]
    pub(crate) fn with_waker(waker: WakerSlot) -> Self {
        Self {
            task: TaskSlot::with_waker(waker),
            pending: None,
            latest_progress: None,
        }
    }

    /// Installs or replaces the Rune waker notified when background progress or completion lands.
    #[allow(dead_code)]
    pub(crate) fn install_waker(&self, waker: Waker) {
        self.task.install_waker(waker);
    }

    /// Whether a background task for the current generation is currently running.
    #[must_use]
    pub(crate) const fn is_running(&self) -> bool {
        self.task.is_running()
    }

    /// Latest live progress snapshot while a task is running.
    #[must_use]
    pub(crate) const fn latest_progress(&self) -> Option<&P> {
        self.latest_progress.as_ref()
    }

    /// Advances the generation fence, clears live progress, and discards queued stale replies.
    pub(crate) fn cancel(&mut self) -> u64 {
        self.pending = None;
        self.latest_progress = None;
        self.task.cancel()
    }

    /// Injects a synthetic terminal result for the current generation without waking
    /// (for surfacing synchronous spawn errors on the next poll while obeying C-9).
    pub(crate) fn inject_result(&mut self, out: Out) {
        self.task.inject(out);
    }

    /// Drains live progress updates on the UI thread, returning `true` when visible
    /// progress changed for the active generation.
    ///
    /// Strictly obeys Invariant C-9: never invokes the installed [`Waker`].
    pub(crate) fn poll_progress(&mut self) -> bool {
        let Some(progress) = self.pending.as_ref().and_then(|p| lock_mutex(p).take()) else {
            return false;
        };
        self.latest_progress = Some(progress);
        true
    }

    /// Drains terminal results on the UI thread, clearing running/progress state
    /// when the active generation lands.
    ///
    /// Strictly obeys Invariant C-9: never invokes the installed [`Waker`].
    pub(crate) fn poll_result(&mut self) -> Option<Out> {
        let result = self.task.poll()?;
        self.latest_progress = None;
        self.pending = None;
        Some(result)
    }

    /// Drains both progress updates and terminal completion in one pass.
    ///
    /// Strictly obeys Invariant C-9: never invokes the installed [`Waker`].
    pub(crate) fn poll(&mut self) -> ProgressPoll<P, Out>
    where
        P: Clone,
    {
        let progress_changed = self.poll_progress();
        let finished = self.poll_result();
        let progress = if progress_changed && finished.is_none() {
            self.latest_progress.clone()
        } else {
            None
        };
        ProgressPoll { progress, finished }
    }
}

impl<P: Send + 'static, Out: Send + 'static> ProgressTaskSlot<P, Out> {
    /// Spawns `work` on Rune's worker pool with an optional `initial_progress`
    /// snapshot and a coalesced [`ProgressReporter`].
    pub(crate) fn start<'a>(
        &mut self,
        name: impl Into<std::borrow::Cow<'a, str>>,
        initial_progress: Option<P>,
        work: impl FnOnce(ProgressReporter<P>) -> Out + Send + 'static,
    ) -> Result<u64, std::io::Error> {
        let pending = Arc::new(Mutex::new(None));
        let reporter = ProgressReporter {
            pending: Arc::downgrade(&pending),
            waker: self.task.waker.clone(),
        };
        self.latest_progress = None;
        self.pending = None;
        let generation = self.task.start(name, move || work(reporter))?;
        self.pending = Some(pending);
        self.latest_progress = initial_progress;
        Ok(generation)
    }
}

/// Cloneable sender half of an [`EventChannel`] that wakes the UI thread after sending.
pub(crate) struct EventSender<M> {
    tx: mpsc::Sender<M>,
    waker: WakerSlot,
}

impl<M> Clone for EventSender<M> {
    fn clone(&self) -> Self {
        Self {
            tx: self.tx.clone(),
            waker: self.waker.clone(),
        }
    }
}

impl<M> EventSender<M> {
    /// Sends `message` and wakes the UI thread if the receiver is still alive.
    ///
    /// **Invariant C-9**: call only from background worker threads.
    pub(crate) fn send(&self, message: M) -> bool {
        if self.tx.send(message).is_ok() {
            self.waker.wake();
            true
        } else {
            false
        }
    }
}

/// Multi-flight background event mailbox pairing an `mpsc` channel with a [`WakerSlot`].
///
/// Suitable for hosts running multiple concurrent or heterogeneous workers
/// (such as parallel document saves, PDF page rasters, or multi-step OAuth flows).
pub(crate) struct EventChannel<M> {
    tx: mpsc::Sender<M>,
    rx: mpsc::Receiver<M>,
    waker: WakerSlot,
}

impl<M> Default for EventChannel<M> {
    fn default() -> Self {
        Self::new()
    }
}

impl<M> EventChannel<M> {
    /// Creates an empty channel with its own standalone [`WakerSlot`].
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::with_waker(WakerSlot::new())
    }

    /// Creates an empty channel sharing `waker` with sibling primitives.
    #[must_use]
    pub(crate) fn with_waker(waker: WakerSlot) -> Self {
        let (tx, rx) = mpsc::channel();
        Self { tx, rx, waker }
    }

    /// Installs or replaces the Rune host waker.
    pub(crate) fn install_waker(&self, waker: Waker) {
        self.waker.install(waker);
    }

    /// Returns a cloneable [`EventSender`] that wakes the UI on send.
    #[must_use]
    pub(crate) fn sender(&self) -> EventSender<M> {
        EventSender {
            tx: self.tx.clone(),
            waker: self.waker.clone(),
        }
    }

    /// Attempts to receive the next queued message without blocking or waking.
    ///
    /// Strictly obeys Invariant C-9: never invokes the installed [`Waker`].
    pub(crate) fn try_recv(&mut self) -> Option<M> {
        self.rx.try_recv().ok()
    }

    /// Blocks up to `timeout` for the next message (used by shutdown/prompt save barriers).
    pub(crate) fn recv_timeout(&mut self, timeout: std::time::Duration) -> Option<M> {
        self.rx.recv_timeout(timeout).ok()
    }
}

impl<M: Send + 'static> EventChannel<M> {
    /// Spawns `work` on Rune's worker pool, sending its return value and waking the UI.
    pub(crate) fn spawn_send<'a>(
        &self,
        name: impl Into<std::borrow::Cow<'a, str>>,
        work: impl FnOnce() -> M + Send + 'static,
    ) -> Result<(), std::io::Error> {
        let sender = self.sender();
        rune::task::spawn(name, move || {
            let msg = work();
            let _ = sender.send(msg);
        })
    }

    /// Spawns `work` with a cloneable [`EventSender`] for multi-event background tasks.
    pub(crate) fn spawn_with_sender<'a>(
        &self,
        name: impl Into<std::borrow::Cow<'a, str>>,
        work: impl FnOnce(EventSender<M>) + Send + 'static,
    ) -> Result<(), std::io::Error> {
        let sender = self.sender();
        rune::task::spawn(name, move || work(sender))
    }
}

#[cfg(test)]
mod tests;
