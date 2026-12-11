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

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};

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
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    /// Cancels tracking of any in-flight task by advancing the generation fence
    /// and discarding any already-queued stale replies.
    pub(crate) fn cancel(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.running = false;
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
    pub(crate) fn start(
        &mut self,
        name: impl Into<String>,
        work: impl FnOnce() -> Out + Send + 'static,
    ) -> Result<u64, std::io::Error> {
        self.generation = self.generation.wrapping_add(1);
        let gen_id = self.generation;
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
    pub(crate) fn start_if_idle(
        &mut self,
        name: impl Into<String>,
        work: impl FnOnce() -> Out + Send + 'static,
    ) -> Result<Option<u64>, std::io::Error> {
        if self.running {
            return Ok(None);
        }
        self.start(name, work).map(Some)
    }

    /// Convenience wrapper around [`Self::start`] returning `true` when spawned.
    pub(crate) fn spawn(
        &mut self,
        name: impl Into<String>,
        work: impl FnOnce() -> Out + Send + 'static,
    ) -> bool {
        self.start(name, work).is_ok()
    }
}

/// Cloneable progress sink passed to [`ProgressTaskSlot::start`] workers.
///
/// Coalesces UI wakes via an atomic flag so high-frequency progress updates
/// never flood Rune's event loop before the UI thread drains them.
pub(crate) struct ProgressReporter<P> {
    tx: mpsc::Sender<(u64, P)>,
    generation: u64,
    waker: WakerSlot,
    wake_pending: Arc<AtomicBool>,
}

impl<P> Clone for ProgressReporter<P> {
    fn clone(&self) -> Self {
        Self {
            tx: self.tx.clone(),
            generation: self.generation,
            waker: self.waker.clone(),
            wake_pending: Arc::clone(&self.wake_pending),
        }
    }
}

impl<P> ProgressReporter<P> {
    /// Sends a progress snapshot for this task's generation, waking the UI at most
    /// once until the UI thread polls progress.
    pub(crate) fn report(&self, progress: P) {
        if self.tx.send((self.generation, progress)).is_ok()
            && !self.wake_pending.swap(true, Ordering::AcqRel)
        {
            self.waker.wake();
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
    progress_tx: mpsc::Sender<(u64, P)>,
    progress_rx: mpsc::Receiver<(u64, P)>,
    result_tx: mpsc::Sender<(u64, Out)>,
    result_rx: mpsc::Receiver<(u64, Out)>,
    waker: WakerSlot,
    wake_pending: Arc<AtomicBool>,
    generation: u64,
    running: bool,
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
        let (progress_tx, progress_rx) = mpsc::channel();
        let (result_tx, result_rx) = mpsc::channel();
        Self {
            progress_tx,
            progress_rx,
            result_tx,
            result_rx,
            waker,
            wake_pending: Arc::new(AtomicBool::new(false)),
            generation: 0,
            running: false,
            latest_progress: None,
        }
    }

    /// Installs or replaces the Rune waker notified when background progress or completion lands.
    #[allow(dead_code)]
    pub(crate) fn install_waker(&self, waker: Waker) {
        self.waker.install(waker);
    }

    /// Whether a background task for the current generation is currently running.
    #[must_use]
    pub(crate) const fn is_running(&self) -> bool {
        self.running
    }

    /// Latest live progress snapshot while a task is running.
    #[must_use]
    pub(crate) const fn latest_progress(&self) -> Option<&P> {
        self.latest_progress.as_ref()
    }

    /// Advances the generation fence, clears live progress, and discards queued stale replies.
    pub(crate) fn cancel(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.running = false;
        self.latest_progress = None;
        self.wake_pending.store(false, Ordering::Release);
        while self.progress_rx.try_recv().is_ok() {}
        while self.result_rx.try_recv().is_ok() {}
        self.generation
    }

    /// Injects a synthetic terminal result for the current generation without waking
    /// (for surfacing synchronous spawn errors on the next poll while obeying C-9).
    pub(crate) fn inject_result(&mut self, out: Out) {
        let _ = self.result_tx.send((self.generation, out));
    }

    /// Drains live progress updates on the UI thread, returning `true` when visible
    /// progress changed for the active generation.
    ///
    /// Strictly obeys Invariant C-9: never invokes the installed [`Waker`].
    pub(crate) fn poll_progress(&mut self) -> bool {
        self.wake_pending.store(false, Ordering::Release);
        let mut updated = false;
        while let Ok((gen_id, progress)) = self.progress_rx.try_recv() {
            if gen_id == self.generation && self.running {
                self.latest_progress = Some(progress);
                updated = true;
            }
        }
        updated
    }

    /// Drains terminal results on the UI thread, clearing running/progress state
    /// when the active generation lands.
    ///
    /// Strictly obeys Invariant C-9: never invokes the installed [`Waker`].
    pub(crate) fn poll_result(&mut self) -> Option<Out> {
        let mut latest = None;
        while let Ok((gen_id, out)) = self.result_rx.try_recv() {
            if gen_id == self.generation {
                self.running = false;
                self.latest_progress = None;
                latest = Some(out);
            }
        }
        latest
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
    pub(crate) fn start(
        &mut self,
        name: impl Into<String>,
        initial_progress: Option<P>,
        work: impl FnOnce(ProgressReporter<P>) -> Out + Send + 'static,
    ) -> Result<u64, std::io::Error> {
        self.generation = self.generation.wrapping_add(1);
        let gen_id = self.generation;
        self.running = true;
        self.latest_progress = initial_progress;
        self.wake_pending.store(false, Ordering::Release);

        let reporter = ProgressReporter {
            tx: self.progress_tx.clone(),
            generation: gen_id,
            waker: self.waker.clone(),
            wake_pending: Arc::clone(&self.wake_pending),
        };
        let result_tx = self.result_tx.clone();
        let waker = self.waker.clone();
        let spawned = rune::task::spawn(name, move || {
            let out = work(reporter);
            if result_tx.send((gen_id, out)).is_ok() {
                waker.wake();
            }
        });
        if let Err(err) = spawned {
            self.running = false;
            self.latest_progress = None;
            return Err(err);
        }
        Ok(gen_id)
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
}

impl<M: Send + 'static> EventChannel<M> {
    /// Spawns `work` on Rune's worker pool, sending its return value and waking the UI.
    pub(crate) fn spawn_send(
        &self,
        name: impl Into<String>,
        work: impl FnOnce() -> M + Send + 'static,
    ) -> Result<(), std::io::Error> {
        let sender = self.sender();
        rune::task::spawn(name, move || {
            let msg = work();
            let _ = sender.send(msg);
        })
    }

    /// Spawns `work` with a cloneable [`EventSender`] for multi-event background tasks.
    pub(crate) fn spawn_with_sender(
        &self,
        name: impl Into<String>,
        work: impl FnOnce(EventSender<M>) + Send + 'static,
    ) -> Result<(), std::io::Error> {
        let sender = self.sender();
        rune::task::spawn(name, move || work(sender))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Barrier;
    use std::sync::atomic::AtomicUsize;

    use super::*;
    use crate::test_support::wait_until;

    fn counting_waker() -> (Waker, Arc<AtomicUsize>) {
        let count = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&count);
        let waker: Waker = Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        (waker, count)
    }

    #[test]
    fn task_slot_generation_fences_stale_and_cancelled_results() {
        let mut slot: TaskSlot<&'static str> = TaskSlot::new();
        let (waker, wakes) = counting_waker();
        slot.install_waker(waker);

        // Start task A blocked behind a barrier, then supersede it with task B.
        let gate_a = Arc::new(Barrier::new(2));
        let gate_a_worker = Arc::clone(&gate_a);
        slot.start("test-stale-a", move || {
            gate_a_worker.wait();
            "stale-a"
        })
        .unwrap();
        assert!(slot.is_running());

        // Superseding bumps generation; task B finishes first.
        slot.start("test-fresh-b", || "fresh-b").unwrap();

        let mut received = None;
        wait_until(5, 2, "fresh task B result", || {
            if let Some(val) = slot.poll() {
                received = Some(val);
                true
            } else {
                false
            }
        });
        assert_eq!(received, Some("fresh-b"));
        assert!(!slot.is_running());
        assert!(wakes.load(Ordering::SeqCst) >= 1);

        // Unblock task A; its completion must be silently discarded by poll().
        let wakes_before_a = wakes.load(Ordering::SeqCst);
        gate_a.wait();
        wait_until(5, 2, "stale task A finishes sending", || {
            wakes.load(Ordering::SeqCst) > wakes_before_a
        });
        assert_eq!(slot.poll(), None);
        assert!(!slot.is_running());

        // Explicit cancel() also fences an in-flight task.
        let gate_c = Arc::new(Barrier::new(2));
        let gate_c_worker = Arc::clone(&gate_c);
        slot.start("test-cancel-c", move || {
            gate_c_worker.wait();
            "cancelled-c"
        })
        .unwrap();
        assert!(slot.is_running());
        slot.cancel();
        assert!(!slot.is_running());
        let wakes_before_c = wakes.load(Ordering::SeqCst);
        gate_c.wait();
        wait_until(5, 2, "cancelled task C finishes sending", || {
            wakes.load(Ordering::SeqCst) > wakes_before_c
        });
        assert_eq!(slot.poll(), None);
    }

    #[test]
    fn progress_task_slot_coalesces_bursty_wakes_and_tracks_latest_progress() {
        let mut slot: ProgressTaskSlot<u32, &'static str> = ProgressTaskSlot::new();
        let (waker, wakes) = counting_waker();
        slot.install_waker(waker);

        let burst_done = Arc::new(Barrier::new(2));
        let burst_done_worker = Arc::clone(&burst_done);
        let resume_worker = Arc::new(Barrier::new(2));
        let resume_worker_bg = Arc::clone(&resume_worker);

        slot.start("test-progress-coalesce", Some(0), move |reporter| {
            for step in 1..=50 {
                reporter.report(step);
            }
            burst_done_worker.wait();
            resume_worker_bg.wait();
            reporter.report(99);
            "done"
        })
        .unwrap();

        // Wait until all 50 progress events have been emitted before polling once.
        burst_done.wait();
        assert_eq!(
            wakes.load(Ordering::SeqCst),
            1,
            "50 bursty progress updates before UI poll must coalesce into 1 wake"
        );
        assert!(slot.poll_progress());
        assert_eq!(slot.latest_progress(), Some(&50));

        // Polling again while idle must NOT wake (C-9) and must report no change.
        let wakes_after_drain = wakes.load(Ordering::SeqCst);
        assert!(!slot.poll_progress());
        assert_eq!(wakes.load(Ordering::SeqCst), wakes_after_drain);

        // Allow worker to emit one more progress update and finish.
        resume_worker.wait();
        let mut finished = None;
        wait_until(5, 2, "progress task finish", || {
            let p = slot.poll();
            if p.finished.is_some() {
                finished = p.finished;
                true
            } else {
                false
            }
        });
        assert_eq!(finished, Some("done"));
        assert!(!slot.is_running());
        assert_eq!(slot.latest_progress(), None);
    }

    #[test]
    fn invariant_c9_poll_never_invokes_waker_synchronously() {
        let shared_waker = WakerSlot::new();
        let (waker, wakes) = counting_waker();
        shared_waker.install(waker);

        let mut task: TaskSlot<u32> = TaskSlot::with_waker(shared_waker.clone());
        let mut prog: ProgressTaskSlot<u32, u32> =
            ProgressTaskSlot::with_waker(shared_waker.clone());
        let mut events: EventChannel<u32> = EventChannel::with_waker(shared_waker);

        // Idle polls: zero wakes.
        for _ in 0..10 {
            assert_eq!(task.poll(), None);
            assert!(!prog.poll_progress());
            assert_eq!(prog.poll_result(), None);
            let combined = prog.poll();
            assert_eq!(combined.progress, None);
            assert_eq!(combined.finished, None);
            assert_eq!(events.try_recv(), None);
        }
        assert_eq!(wakes.load(Ordering::SeqCst), 0);

        // Polls while consuming injected results: still zero synchronous wakes.
        task.inject(42);
        prog.inject_result(7);
        assert_eq!(task.poll(), Some(42));
        assert_eq!(prog.poll_result(), Some(7));
        assert_eq!(
            wakes.load(Ordering::SeqCst),
            0,
            "Invariant C-9 violated: poll/inject invoked Waker synchronously"
        );
    }
}
