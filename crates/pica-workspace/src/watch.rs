//! Bounded native file-system notifications owned by a workspace session.
//!
//! The backend callback never touches documents. It only fills a bounded
//! channel; the foreground drains, deduplicates and debounces events into the
//! set of changed workspace paths. When individual paths cannot be trusted
//! (an event storm, queue overflow, events outside the workspace) the batch
//! degrades to a single full-rescan request instead.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::WorkspaceSession;
use crate::changes::FileChanges;
use crate::path::WorkspacePath;
use crate::visibility::is_workspace_cache;

const CHANNEL_CAPACITY: usize = 1_024;
const MAX_EVENTS_PER_BATCH: usize = 1_024;
const MAX_PENDING_PATHS: usize = 256;
const DEBOUNCE: Duration = Duration::from_millis(80);

/// One coalesced file-watch result.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileWatchUpdate {
    /// What changed since the previous poll.
    pub changes: FileChanges,
    /// Why native watching stopped. Activation-time reconciliation remains the
    /// fallback. A particular failure is reported only once.
    pub degraded: Option<String>,
    /// Remaining debounce duration before pending events become ready to flush.
    pub next_poll_in: Option<Duration>,
}

/// Callback invoked from the background OS file-watcher thread when fresh events arrive.
pub type WatchWaker = Arc<dyn Fn() + Send + Sync>;

/// The native backend and its bounded foreground-side queue.
pub(crate) struct FileWatcher {
    watcher: Option<RecommendedWatcher>,
    receiver: Receiver<notify::Result<Event>>,
    overflow: Arc<AtomicBool>,
    waker: Arc<Mutex<Option<WatchWaker>>>,
    wake_armed: Arc<AtomicBool>,
    queue: EventQueue,
}

impl FileWatcher {
    pub(crate) fn start(root: &Path) -> Self {
        let (sender, receiver) = sync_channel(CHANNEL_CAPACITY);
        let overflow = Arc::new(AtomicBool::new(false));
        let waker: Arc<Mutex<Option<WatchWaker>>> = Arc::new(Mutex::new(None));
        let wake_armed = Arc::new(AtomicBool::new(false));
        let callback_overflow = Arc::clone(&overflow);
        let callback_waker = Arc::clone(&waker);
        let callback_armed = Arc::clone(&wake_armed);
        let watched_root = root.to_owned();
        let callback = move |event: notify::Result<Event>| {
            let mut event = event;
            if let Ok(event) = &mut event
                && discard_cache_paths(&watched_root, event)
            {
                return;
            }
            let queued = match sender.try_send(event) {
                Ok(()) => true,
                Err(TrySendError::Full(_)) => {
                    callback_overflow.store(true, Ordering::Release);
                    true
                }
                Err(TrySendError::Disconnected(_)) => false,
            };
            if queued && !callback_armed.swap(true, Ordering::AcqRel) {
                let wake = callback_waker
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                if let Some(wake) = wake {
                    wake();
                }
            }
        };
        let mut queue = EventQueue::new(root);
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
            waker,
            wake_armed,
            queue,
        }
    }

    pub(crate) fn disabled(root: &Path) -> Self {
        let (_sender, receiver) = sync_channel(1);
        Self {
            watcher: None,
            receiver,
            overflow: Arc::new(AtomicBool::new(false)),
            waker: Arc::new(Mutex::new(None)),
            wake_armed: Arc::new(AtomicBool::new(false)),
            queue: EventQueue::new(root),
        }
    }

    pub(crate) fn set_waker(&mut self, waker: WatchWaker) {
        *self
            .waker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(waker);
    }

    #[cfg(test)]
    fn poll(&mut self) -> FileWatchUpdate {
        self.poll_at(Instant::now())
    }

    fn poll_at(&mut self, now: Instant) -> FileWatchUpdate {
        self.wake_armed.store(false, Ordering::Release);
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
            self.queue.rescan(now);
        }
        let update = self.queue.poll(now);
        if update.degraded.is_some() {
            // Dropping this handle stops the backend and releases its thread.
            self.watcher = None;
        }
        update
    }
}

/// Excludes cache writes and atomic-save `.pica-save-*.tmp` sibling files before
/// they can trigger redundant watcher refreshes (#540).
fn discard_cache_paths(root: &Path, event: &mut Event) -> bool {
    if event.paths.is_empty() {
        return false;
    }
    event
        .paths
        .retain(|path| !is_workspace_cache(root, path) && !is_atomic_save_temp(path));
    event.paths.is_empty()
}

fn is_atomic_save_temp(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with(".pica-save-") && name.ends_with(".tmp"))
}

impl WorkspaceSession {
    /// Drains native workspace notifications without blocking. Events are
    /// coalesced into the changed workspace paths (or one rescan request) for
    /// the normal per-path disk/file-tree refresh; no document is mutated by
    /// the watcher itself.
    ///
    /// A watcher startup failure or backend failure returns a one-time
    /// `degraded` explanation with a final rescan and permanently falls back to
    /// explicit or activation-time reconciliation for this session.
    #[must_use]
    pub fn poll_file_events(&mut self) -> FileWatchUpdate {
        self.poll_file_events_at(Instant::now())
    }

    /// Drains native workspace notifications using an explicit monotonic timestamp
    /// (allowing virtual-clock test runtimes to advance debounce cleanly).
    #[must_use]
    pub fn poll_file_events_at(&mut self, now: Instant) -> FileWatchUpdate {
        let update = self.watcher.poll_at(now);
        self.diagnostics_cache.invalidate_changes(&update.changes);
        update
    }

    /// Installs a coalesced wake callback invoked by the background OS file
    /// watcher thread whenever workspace filesystem events arrive.
    pub fn set_watch_waker(&mut self, waker: WatchWaker) {
        self.watcher.set_waker(waker);
    }
}

impl WorkspaceSession {
    /// Whether `changes` may have changed the file behind open document `id`:
    /// its addressed path, or the real path it resolves to, is a changed path
    /// or lies inside a changed directory.
    #[must_use]
    pub fn document_touched_by(&self, id: crate::DocumentId, changes: &FileChanges) -> bool {
        let Some(open) = self.registry.get(id) else {
            return false;
        };
        if changes.affects(&open.path) {
            return true;
        }
        let real = open
            .canonical
            .strip_prefix(&self.root)
            .ok()
            .and_then(Path::to_str)
            .map(|relative| WorkspacePath::from_normalized(relative.to_owned()));
        real.is_some_and(|real| changes.affects(&real))
    }
}

struct EventQueue {
    root: PathBuf,
    paths: BTreeSet<PathBuf>,
    rescan: bool,
    last_event: Option<Instant>,
    degraded: bool,
    warning: Option<String>,
}

impl EventQueue {
    fn new(root: &Path) -> Self {
        Self {
            root: root.to_owned(),
            paths: BTreeSet::new(),
            rescan: false,
            last_event: None,
            degraded: false,
            warning: None,
        }
    }

    fn push(&mut self, event: Event, now: Instant) {
        if self.degraded || matches!(event.kind, EventKind::Access(_)) {
            return;
        }
        self.last_event = Some(now);
        if self.rescan {
            return;
        }
        if event.paths.is_empty() {
            self.rescan(now);
            return;
        }
        for path in event.paths {
            if path == self.root {
                // Entries inside the root report their own events.
                continue;
            }
            if !path.starts_with(&self.root) {
                self.rescan(now);
                return;
            }
            if !self.paths.contains(&path) && self.paths.len() == MAX_PENDING_PATHS {
                self.rescan(now);
                return;
            }
            self.paths.insert(path);
        }
    }

    /// Replaces the pending paths with one full-rescan request.
    fn rescan(&mut self, now: Instant) {
        self.rescan = true;
        self.paths.clear();
        self.last_event = Some(now);
    }

    fn fail(&mut self, reason: String) {
        self.degraded = true;
        if self.warning.is_none() {
            self.warning = Some(reason);
        }
        self.paths.clear();
        self.rescan = false;
        self.last_event = None;
    }

    fn poll(&mut self, now: Instant) -> FileWatchUpdate {
        if self.degraded {
            return match self.warning.take() {
                Some(reason) => FileWatchUpdate {
                    changes: FileChanges::Rescan,
                    degraded: Some(reason),
                    next_poll_in: None,
                },
                None => FileWatchUpdate::default(),
            };
        }
        if self.paths.is_empty() && !self.rescan {
            return FileWatchUpdate::default();
        }
        let quiet_for = self
            .last_event
            .and_then(|last| now.checked_duration_since(last));
        if quiet_for.is_none_or(|quiet| quiet < DEBOUNCE) {
            let remaining = DEBOUNCE
                .saturating_sub(quiet_for.unwrap_or_default())
                .max(Duration::from_millis(1));
            return FileWatchUpdate {
                changes: FileChanges::None,
                degraded: None,
                next_poll_in: Some(remaining),
            };
        }
        self.last_event = None;
        let changes = if std::mem::take(&mut self.rescan) {
            FileChanges::Rescan
        } else {
            let paths = std::mem::take(&mut self.paths);
            match self.workspace_paths(&paths) {
                Some(changed) => FileChanges::Paths(changed),
                None => FileChanges::Rescan,
            }
        };
        FileWatchUpdate {
            changes,
            degraded: None,
            next_poll_in: None,
        }
    }

    /// Maps absolute event paths to workspace paths; `None` when one cannot be
    /// expressed (not UTF-8), so the caller must rescan.
    fn workspace_paths(&self, paths: &BTreeSet<PathBuf>) -> Option<BTreeSet<WorkspacePath>> {
        paths
            .iter()
            .map(|path| {
                let relative = path.strip_prefix(&self.root).ok()?;
                let parts: Option<Vec<&str>> = relative
                    .components()
                    .map(|part| part.as_os_str().to_str())
                    .collect();
                Some(WorkspacePath::from_normalized(parts?.join("/")))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use notify::event::{AccessKind, ModifyKind};

    use super::*;
    use crate::WorkspaceConfig;

    const ROOT: &str = "/ws";

    fn event(kind: EventKind, path: &str) -> Event {
        Event::new(kind).add_path(PathBuf::from(path))
    }

    fn modified(path: &str) -> Event {
        event(EventKind::Modify(ModifyKind::Any), path)
    }

    fn changed(paths: &[&str]) -> FileChanges {
        FileChanges::Paths(
            paths
                .iter()
                .map(|path| WorkspacePath::from_normalized((*path).to_owned()))
                .collect(),
        )
    }

    #[test]
    fn cache_paths_do_not_generate_changes_or_hide_a_move_out_of_the_cache() {
        let root = Path::new(ROOT);
        let mut cache_write = modified("/ws/.pica-cache/site-html/page.html");
        assert!(discard_cache_paths(root, &mut cache_write));
        let mut rename =
            modified("/ws/.pica-cache/site-html/page.html").add_path(root.join("note.md"));
        assert!(!discard_cache_paths(root, &mut rename));
        assert_eq!(rename.paths, vec![root.join("note.md")]);
        assert!(!discard_cache_paths(
            root,
            &mut Event::new(EventKind::Other)
        ));
    }

    #[test]
    fn a_native_startup_failure_releases_the_backend_and_warns_once() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let missing = directory.path().join("missing-workspace");
        let mut watcher = FileWatcher::start(&missing);
        let update = watcher.poll();
        assert_eq!(update.changes, FileChanges::Rescan);
        assert!(update.degraded.is_some(), "{update:?}");
        assert!(watcher.watcher.is_none());
        assert_eq!(watcher.poll(), FileWatchUpdate::default());
    }

    #[test]
    fn dropping_the_session_releases_the_watcher_backend() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let session = WorkspaceSession::open(directory.path(), WorkspaceConfig::default())
            .expect("workspace");
        assert!(session.watcher.watcher.is_some(), "native watching started");
        // The backend callback owns the other handle to this flag.
        let callback_state = Arc::downgrade(&session.watcher.overflow);
        assert_eq!(callback_state.strong_count(), 2);
        drop(session);
        let deadline = Instant::now() + Duration::from_secs(5);
        while callback_state.strong_count() != 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            callback_state.strong_count(),
            0,
            "the backend callback (and its thread) outlived the session"
        );
    }

    #[test]
    fn events_become_deduplicated_debounced_workspace_paths_flushed_once() {
        let start = Instant::now();
        let mut queue = EventQueue::new(Path::new(ROOT));
        queue.push(modified("/ws/笔记 🙂/新.md"), start);
        queue.push(
            modified("/ws/笔记 🙂/新.md"),
            start + Duration::from_millis(10),
        );
        queue.push(
            event(EventKind::Access(AccessKind::Any), "/ws/ignored.md"),
            start + Duration::from_millis(10),
        );
        queue.push(modified(ROOT), start + Duration::from_millis(10));
        assert_eq!(queue.paths.len(), 1);
        assert_eq!(
            queue.poll(start + Duration::from_millis(50)),
            FileWatchUpdate {
                changes: FileChanges::None,
                degraded: None,
                next_poll_in: Some(Duration::from_millis(40)),
            }
        );
        assert_eq!(
            queue.poll(start + Duration::from_millis(91)),
            FileWatchUpdate {
                changes: changed(&["笔记 🙂/新.md"]),
                degraded: None,
                next_poll_in: None,
            }
        );
        assert_eq!(
            queue.poll(start + Duration::from_secs(1)),
            FileWatchUpdate::default()
        );
    }

    #[test]
    fn a_backend_failure_requests_one_final_rescan_and_one_warning() {
        let mut queue = EventQueue::new(Path::new(ROOT));
        queue.fail("backend unavailable".to_owned());
        assert_eq!(
            queue.poll(Instant::now()),
            FileWatchUpdate {
                changes: FileChanges::Rescan,
                degraded: Some("backend unavailable".to_owned()),
                next_poll_in: None,
            }
        );
        assert_eq!(queue.poll(Instant::now()), FileWatchUpdate::default());
    }

    #[test]
    fn an_event_storm_is_bounded_and_falls_back_to_one_rescan_without_degrading() {
        let start = Instant::now();
        let mut queue = EventQueue::new(Path::new(ROOT));
        for index in 0..=MAX_PENDING_PATHS {
            queue.push(modified(&format!("/ws/{index}.md")), start);
        }
        assert!(queue.paths.is_empty());
        let update = queue.poll(start + Duration::from_millis(100));
        assert_eq!(update.changes, FileChanges::Rescan);
        assert_eq!(update.degraded, None);
        // Watching continues afterwards.
        queue.push(modified("/ws/later.md"), start + Duration::from_secs(1));
        assert_eq!(
            queue.poll(start + Duration::from_secs(2)).changes,
            changed(&["later.md"])
        );
    }

    #[test]
    fn events_without_a_usable_path_request_a_rescan() {
        let start = Instant::now();
        let mut pathless = EventQueue::new(Path::new(ROOT));
        pathless.push(Event::new(EventKind::Other), start);
        assert_eq!(
            pathless.poll(start + Duration::from_millis(100)).changes,
            FileChanges::Rescan
        );
        let mut outside = EventQueue::new(Path::new(ROOT));
        outside.push(modified("/elsewhere/a.md"), start);
        assert_eq!(
            outside.poll(start + Duration::from_millis(100)).changes,
            FileChanges::Rescan
        );
    }
}
