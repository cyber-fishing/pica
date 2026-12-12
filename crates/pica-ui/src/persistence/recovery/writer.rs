//! A serial writer with at most one queued revision per open note.
//! Release the background thread whenever the queue runs dry.
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use super::*;
use crate::async_slot::EventChannel;
use pica_workspace::RecoveryError;

pub(super) enum Job {
    Save(RecoverySnapshot),
    Discard(PathBuf, WorkspacePath),
}

impl Job {
    fn identity(&self) -> (&Path, &WorkspacePath) {
        match self {
            Self::Save(revision) => revision.identity(),
            Self::Discard(root, path) => (root, path),
        }
    }

    fn run(self, store: &RecoveryStore) -> Result<(), RecoveryError> {
        match self {
            Self::Save(revision) => store.save_snapshot(&revision).map(|_| ()),
            Self::Discard(root, path) => store.discard(&root, &path),
        }
    }
}

#[derive(Default)]
struct Queue {
    pending: VecDeque<(RecoveryStore, u32, Job)>,
    running: bool,
}

impl Queue {
    fn supersede(&mut self, slot: u32, next: &Job) {
        self.pending
            .retain(|(_, id, job)| *id != slot || job.identity() != next.identity());
    }
}

#[derive(Default)]
pub(super) struct Writer {
    queue: Arc<Mutex<Queue>>,
    disk: Arc<Mutex<()>>,
    errors: EventChannel<String>,
}

impl Writer {
    pub fn install_waker(&mut self, waker: Waker) {
        self.errors.install_waker(waker);
    }

    pub fn take_error(&mut self) -> Option<String> {
        self.errors.try_recv()
    }

    pub fn submit(&self, store: RecoveryStore, slot: u32, job: Job) {
        let mut queue = self
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        queue.supersede(slot, &job);
        queue.pending.push_back((store, slot, job));
        if queue.running {
            return;
        }
        queue.running = true;
        let (work, disk, errors) = (
            Arc::clone(&self.queue),
            Arc::clone(&self.disk),
            self.errors.sender(),
        );
        let result = rune::task::spawn("pica-recovery-io", move || {
            loop {
                let _disk = disk
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let item = {
                    let mut queue = work
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let Some(item) = queue.pending.pop_front() else {
                        queue.running = false;
                        return;
                    };
                    item
                };
                let (store, _, job) = item;
                if let Err(err) = job.run(&store) {
                    let _ = errors.send(err.to_string());
                }
            }
        });
        if let Err(error) = result {
            queue.running = false;
            let _ = self.errors.sender().send(error.to_string());
        }
    }

    /// Serialize conflict backups with the normal queue so a prior queued
    /// edit cannot land after a backup even when the worker was already busy.
    pub(super) fn backup(
        &self,
        store: RecoveryStore,
        slot: u32,
        snapshot: RecoverySnapshot,
    ) -> impl FnOnce() -> Result<RecoveryEntry, String> + Send + 'static {
        let disk = Arc::clone(&self.disk);
        let queue = Arc::clone(&self.queue);
        move || {
            let _disk = disk
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            queue
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .pending
                .retain(|(_, id, job)| *id != slot || job.identity() != snapshot.identity());
            store
                .save_indexed_snapshot(&snapshot)
                .map_err(|err| err.to_string())
        }
    }

    /// A synchronous write or discard shares the same ordering as the worker.
    /// Drop older queued edits so none can overwrite that backup afterward.
    pub fn write_now(
        &self,
        store: &RecoveryStore,
        slot: u32,
        job: Job,
    ) -> Result<(), RecoveryError> {
        let _disk = self
            .disk
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .supersede(slot, &job);
        job.run(store)
    }
}
