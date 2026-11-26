//! Bounded native file-system notifications owned by a workspace session.
//!
//! The backend callback never touches documents. It only fills a bounded
//! channel; the foreground drains, deduplicates and debounces events before
//! asking the ordinary disk reconciliation and file-tree paths to run.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, TrySendError, sync_channel};
use std::time::{Duration, Instant};

use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::WorkspaceSession;

const CHANNEL_CAPACITY: usize = 1_024;
const MAX_EVENTS_PER_BATCH: usize = 1_024;
const MAX_PENDING_EVENTS: usize = 1_024;
const MAX_PENDING_PATHS: usize = 256;
const DEBOUNCE: Duration = Duration::from_millis(80);

/// One coalesced file-watch result.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileWatchUpdate {
    /// Whether disk reconciliation and the file tree should be refreshed.
    pub changed: bool,
    /// Why native watching stopped. Activation-time reconciliation remains the
    /// fallback. A particular failure is reported only once.
    pub degraded: Option<String>,
}

/// The native backend and its bounded foreground-side queue.
pub(crate) struct FileWatcher {
    watcher: Option<RecommendedWatcher>,
    receiver: Receiver<notify::Result<Event>>,
    overflow: Arc<AtomicBool>,
    queue: EventQueue,
}

impl FileWatcher {
    pub(crate) fn start(root: &Path) -> Self {
        let (sender, receiver) = sync_channel(CHANNEL_CAPACITY);
        let overflow = Arc::new(AtomicBool::new(false));
        let callback_overflow = Arc::clone(&overflow);
        let callback = move |event| match sender.try_send(event) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                callback_overflow.store(true, Ordering::Release);
            }
            Err(TrySendError::Disconnected(_)) => {}
        };
        let mut queue = EventQueue::default();
        let mut watcher = match RecommendedWatcher::new(callback, Config::default()) {
            Ok(watcher) => Some(watcher),
            Err(error) => {
                queue.fail(format!("cannot start file watching: {error}"));
                None
            }
        };
        if let Some(active) = watcher.as_mut()
            && let Err(error) = active.watch(root, RecursiveMode::Recursive)
        {
            queue.fail(format!("cannot watch the workspace: {error}"));
            watcher = None;
        }
        Self {
            watcher,
            receiver,
            overflow,
            queue,
        }
    }

    fn poll(&mut self) -> FileWatchUpdate {
        let now = Instant::now();
        let mut drained = 0;
        while drained < MAX_EVENTS_PER_BATCH {
            match self.receiver.try_recv() {
                Ok(Ok(event)) => self.queue.push(event, now),
                Ok(Err(error)) => self.queue.fail(format!("file watcher error: {error}")),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    if self.watcher.is_some() {
                        self.queue.fail("file watcher disconnected".to_owned());
                    }
                    break;
                }
            }
            drained += 1;
        }
        if drained == MAX_EVENTS_PER_BATCH || self.overflow.swap(false, Ordering::AcqRel) {
            self.queue.fail("file event limit exceeded".to_owned());
        }
        let update = self.queue.poll(now);
        if update.degraded.is_some() {
            // Dropping this handle stops the backend and releases its thread.
            self.watcher = None;
        }
        update
    }
}

impl WorkspaceSession {
    /// Drains native workspace notifications without blocking. Events are
    /// coalesced into a request to run the normal disk/file-tree refresh; no
    /// document is mutated by the watcher itself.
    ///
    /// A watcher startup failure, backend failure or event storm returns a
    /// one-time `degraded` explanation and permanently falls back to explicit
    /// or activation-time reconciliation for this session.
    #[must_use]
    pub fn poll_file_events(&mut self) -> FileWatchUpdate {
        self.watcher.poll()
    }
}

#[derive(Default)]
struct EventQueue {
    paths: BTreeSet<PathBuf>,
    pending_events: usize,
    last_event: Option<Instant>,
    degraded: bool,
    warning: Option<String>,
}

impl EventQueue {
    fn push(&mut self, event: Event, now: Instant) {
        if self.degraded || matches!(event.kind, EventKind::Access(_)) {
            return;
        }
        self.last_event = Some(now);
        let had_paths = !event.paths.is_empty();
        let mut new_path = false;
        for path in event.paths {
            if !self.paths.contains(&path) && self.paths.len() == MAX_PENDING_PATHS {
                self.fail("file event path limit exceeded".to_owned());
                return;
            }
            new_path |= self.paths.insert(path);
        }
        if !had_paths || new_path {
            self.pending_events = self.pending_events.saturating_add(1);
        }
        if self.pending_events > MAX_PENDING_EVENTS {
            self.fail("file event limit exceeded".to_owned());
        }
    }

    fn fail(&mut self, reason: String) {
        self.degraded = true;
        if self.warning.is_none() {
            self.warning = Some(reason);
        }
        self.paths.clear();
        self.pending_events = 0;
        self.last_event = None;
    }

    fn poll(&mut self, now: Instant) -> FileWatchUpdate {
        if self.degraded {
            return FileWatchUpdate {
                changed: self.warning.is_some(),
                degraded: self.warning.take(),
            };
        }
        let quiet_for = self
            .last_event
            .and_then(|last| now.checked_duration_since(last));
        if self.pending_events == 0 || quiet_for.is_none_or(|quiet| quiet < DEBOUNCE) {
            return FileWatchUpdate::default();
        }
        self.paths.clear();
        self.pending_events = 0;
        self.last_event = None;
        FileWatchUpdate {
            changed: true,
            degraded: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use notify::event::{AccessKind, ModifyKind};

    use super::*;

    fn event(kind: EventKind, path: &str) -> Event {
        Event::new(kind).add_path(PathBuf::from(path))
    }

    #[test]
    fn a_native_startup_failure_releases_the_backend_and_warns_once() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let missing = directory.path().join("missing-workspace");
        let mut watcher = FileWatcher::start(&missing);
        let update = watcher.poll();
        assert!(update.changed);
        assert!(update.degraded.is_some(), "{update:?}");
        assert!(watcher.watcher.is_none());
        assert_eq!(watcher.poll(), FileWatchUpdate::default());
    }

    #[test]
    fn events_are_deduplicated_debounced_and_flushed_once() {
        let start = Instant::now();
        let mut queue = EventQueue::default();
        queue.push(
            event(EventKind::Modify(ModifyKind::Any), "笔记🙂.md"),
            start,
        );
        queue.push(
            event(EventKind::Modify(ModifyKind::Any), "笔记🙂.md"),
            start + Duration::from_millis(10),
        );
        queue.push(
            event(EventKind::Access(AccessKind::Any), "ignored.md"),
            start + Duration::from_millis(10),
        );
        assert_eq!(queue.paths.len(), 1);
        assert_eq!(queue.pending_events, 1);
        assert_eq!(
            queue.poll(start + Duration::from_millis(50)),
            FileWatchUpdate::default()
        );
        assert_eq!(
            queue.poll(start + Duration::from_millis(91)),
            FileWatchUpdate {
                changed: true,
                degraded: None,
            }
        );
        assert_eq!(
            queue.poll(start + Duration::from_secs(1)),
            FileWatchUpdate::default()
        );
    }

    #[test]
    fn a_backend_failure_requests_one_final_refresh_and_one_warning() {
        let mut queue = EventQueue::default();
        queue.fail("backend unavailable".to_owned());
        assert_eq!(
            queue.poll(Instant::now()),
            FileWatchUpdate {
                changed: true,
                degraded: Some("backend unavailable".to_owned()),
            }
        );
        assert_eq!(queue.poll(Instant::now()), FileWatchUpdate::default());
    }

    #[test]
    fn an_event_storm_is_bounded_and_permanently_degrades() {
        let start = Instant::now();
        let mut queue = EventQueue::default();
        for index in 0..=MAX_PENDING_PATHS {
            queue.push(
                event(EventKind::Modify(ModifyKind::Any), &format!("{index}.md")),
                start,
            );
        }
        assert!(queue.paths.len() <= MAX_PENDING_PATHS);
        let update = queue.poll(start);
        assert!(update.changed);
        assert_eq!(
            update.degraded.as_deref(),
            Some("file event path limit exceeded")
        );
        queue.push(event(EventKind::Modify(ModifyKind::Any), "later.md"), start);
        assert_eq!(
            queue.poll(start + Duration::from_secs(1)),
            FileWatchUpdate::default()
        );
    }
}
