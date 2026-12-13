//! Coalesce replaceable UI preferences and session snapshots between disk writes.
//! Document contents and user actions that need a separate receipt never go here.
use std::sync::{Arc, Mutex};

use crate::async_slot::{WakerSlot, lock_mutex};

#[derive(Default)]
struct Queue<T> {
    next: Option<T>,
    scheduled: bool,
    failed: bool,
    notify: bool,
}

struct Shared<T> {
    queue: Mutex<Queue<T>>,
    // Never held by the caller submitting an update. Flush can take over a
    // scheduled job even if every Rune worker happens to be busy.
    writing: Mutex<()>,
    write: fn(T) -> bool,
    waker: WakerSlot,
}

impl<T> Shared<T> {
    fn drain(&self, background: bool) {
        let _writing = lock_mutex(&self.writing);
        loop {
            let next = {
                let mut queue = lock_mutex(&self.queue);
                let Some(next) = queue.next.take() else {
                    queue.scheduled = false;
                    return;
                };
                next
            };
            let failed = !(self.write)(next);
            let wake = {
                let mut queue = lock_mutex(&self.queue);
                let wake = failed && !queue.failed;
                queue.notify = failed && (wake || queue.notify);
                queue.failed = failed;
                wake
            };
            if wake && background {
                self.waker.wake();
            }
        }
    }
}

/// At most one write in progress and one replaceable batch waiting for it.
/// The Rune task retires on idle, so visiting workspaces never pins pool workers.
pub(crate) struct PendingWrites<T> {
    name: &'static str,
    shared: Arc<Shared<T>>,
}

impl<T> std::fmt::Debug for PendingWrites<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("PendingWrites").field(&self.name).finish()
    }
}

impl<T: Default + Send + 'static> PendingWrites<T> {
    pub(crate) fn new(name: &'static str, write: fn(T) -> bool) -> Self {
        Self {
            name,
            shared: Arc::new(Shared {
                queue: Mutex::default(),
                writing: Mutex::new(()),
                write,
                waker: WakerSlot::new(),
            }),
        }
    }

    pub(crate) fn install_waker(&self, waker: rune::Waker) {
        self.shared.waker.install(waker);
    }

    pub(crate) fn submit(&self, update: impl FnOnce(&mut T)) {
        {
            let mut queue = lock_mutex(&self.shared.queue);
            update(queue.next.get_or_insert_default());
            if queue.scheduled {
                return;
            }
            queue.scheduled = true;
        }
        let shared = self.shared.clone();
        if rune::task::spawn(self.name, move || shared.drain(true)).is_err() {
            self.flush();
        }
    }

    /// Once per failure streak. A later successful write rearms the warning.
    pub(crate) fn take_warning(&self) -> bool {
        std::mem::take(&mut lock_mutex(&self.shared.queue).notify)
    }

    /// Order an explicit save, reload or shutdown after all older background changes.
    pub(crate) fn flush(&self) {
        self.shared.drain(false);
    }
}

impl<T> Drop for PendingWrites<T> {
    fn drop(&mut self) {
        self.shared.drain(false);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[derive(Default)]
    struct Batch {
        value: usize,
        writes: Option<mpsc::Sender<usize>>,
        gate: Option<mpsc::Receiver<()>>,
    }

    #[test]
    fn a_blocked_disk_keeps_only_the_latest_change_and_flush_orders_the_last_write() {
        let (writes, seen) = mpsc::channel();
        let (unlock, gate) = mpsc::channel();
        let buffer = PendingWrites::new("test-pending-io", |batch: Batch| {
            batch.writes.unwrap().send(batch.value).unwrap();
            if let Some(gate) = batch.gate {
                gate.recv_timeout(Duration::from_secs(5)).unwrap();
            }
            true
        });
        buffer.submit(|job| {
            job.writes = Some(writes.clone());
            job.gate = Some(gate);
        });
        assert_eq!(seen.recv_timeout(Duration::from_secs(5)).unwrap(), 0);
        for i in 1..=1_000 {
            buffer.submit(|job| {
                job.writes = Some(writes.clone());
                job.value = i;
            });
        }
        unlock.send(()).unwrap();
        buffer.flush();
        assert_eq!(seen.try_recv().unwrap(), 1_000);
        assert!(seen.try_recv().is_err());
        assert!(!buffer.take_warning());
    }

    #[test]
    fn a_failure_notifies_once_until_the_next_success() {
        let buffer = PendingWrites::new("test-warning", |ok: bool| ok);
        for (ok, warn) in [(false, true), (false, false), (true, false), (false, true)] {
            buffer.submit(|job| *job = ok);
            buffer.flush();
            assert_eq!(buffer.take_warning(), warn);
            assert!(!buffer.take_warning());
        }
    }
}
