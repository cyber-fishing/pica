//! Host scheduling for [`crate::workspace_search`]: field edits → snapshot
//! tasks → worker threads → UI-thread publishes.
//!
//! [`crate::workspace_search`] owns the query/outline state and the task
//! models; this module owns the effects between them and the host. It is
//! deliberately independent of `state.rs`, `view.rs` and `window.rs` so the
//! host can drive it from one place per Rune window.
//!
//! # State the host must add
//!
//! One [`SearchHost`] **per Rune window** (per `WindowState`): a query typed in
//! one window must never overwrite another's results, and one window's outline
//! follows its own active document:
//!
//! ```ignore
//! // state.rs, WindowState
//! pub(crate) search_host: crate::search_host::SearchHost,
//! // WindowState::new
//! search_host: crate::search_host::SearchHost::new(),
//! ```
//!
//! One `rune::Waker` per **application** (from `AppSpec::setup`) is optional:
//! installing it lets a finished worker wake the UI instead of waiting for the
//! next input event. Without it everything still works — results are queued
//! and committed the next time a frame runs.
//!
//! # Wire-up
//!
//! 1. Render [`crate::workspace_search::search_view`] with
//!    `schedule` = [`SearchHost::schedule_search`] and
//!    [`crate::workspace_search::outline_view_with_math`] with
//!    `refresh` = [`SearchHost::refresh_outline`].
//! 2. Add a per-frame [`SearchHost::drain`] (through `AppSpec::poll`, and
//!    `SharedWindowSpec::poll` for secondary windows) returning whether
//!    anything changed.
//! 3. Call [`SearchHost::schedule_outline`] with the window's active document
//!    from the same poll so the outline follows tab switches and edits.
//!
//! # Threads and safety
//!
//! Workers run only [`crate::workspace_search::SearchTask::run`] or
//! [`crate::workspace_search::OutlineTask::run`] over an immutable
//! [`WorkspaceSnapshot`]; they never touch live document state. Results arrive
//! through one channel per window and are published on the UI thread with the
//! workspace's live revisions, so a stale hit's byte offsets are never applied
//! to newer text. A superseded generation is discarded without rescheduling;
//! a current-generation result rejected for a moved revision is scheduled
//! again from the drain, which converges once editing pauses.

use std::sync::mpsc::{Receiver, Sender, channel};

use pica_buffer::Revision;
use pica_editor::DocumentSession;
use pica_workspace::{WorkspaceError, WorkspacePath, WorkspaceSession};
use rune::Waker;

use crate::workspace_search::{
    Outline, OutlinePhase, OutlinePublish, OutlineRun, SearchPublish, SearchRun, WorkspaceSearch,
};

/// A worker result delivered to the UI thread.
///
/// Search and outline share one channel per window; the drain consumes at
/// most one message per completed worker, so `running` stays exact.
enum Message {
    /// A finished workspace search.
    Search(SearchRun),
    /// A finished outline build.
    Outline(OutlineRun),
}

/// One window's search and outline state plus the channel their workers
/// report through.
///
/// The sender lives beside the receiver so a worker holds a `'static` clone;
/// once the host is dropped (window closed) a late send is discarded, so a
/// closed window's worker can never resurrect its task.
pub struct SearchHost {
    search: WorkspaceSearch,
    outline: Outline,
    sender: Sender<Message>,
    receiver: Receiver<Message>,
    /// The waker installed from `AppSpec::setup`, if any.
    waker: Option<Waker>,
    /// Generation of the most recently spawned search, used to distinguish a
    /// superseded result (drop silently) from a current one that the live
    /// revisions rejected (schedule again).
    latest_search: Option<u64>,
    /// Same bookkeeping for the outline build.
    latest_outline: Option<u64>,
    running: usize,
}

impl Default for SearchHost {
    fn default() -> Self {
        Self::new()
    }
}

impl SearchHost {
    /// An empty search and outline with no workers.
    #[must_use]
    pub fn new() -> Self {
        let (sender, receiver) = channel();
        Self {
            search: WorkspaceSearch::new(),
            outline: Outline::new(),
            sender,
            receiver,
            waker: None,
            latest_search: None,
            latest_outline: None,
            running: 0,
        }
    }

    /// Installs the Rune waker so a worker result wakes the UI immediately.
    ///
    /// The host calls this from the `AppSpec::setup` waker. Calling it again
    /// replaces the waker; workers spawned later use the new one.
    pub fn install_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    /// Whether a background workspace search scan is currently running.
    #[must_use]
    pub(crate) fn is_searching(&self) -> bool {
        self.latest_search.is_some()
    }

    /// Cancels any in-flight workspace search scan.
    pub(crate) fn cancel_search(&mut self) {
        self.latest_search = None;
        self.search.clear();
    }

    /// The search panel state the view reads.
    #[must_use]
    pub fn search(&self) -> &WorkspaceSearch {
        &self.search
    }

    /// The search panel state the view's query field edits.
    pub fn search_mut(&mut self) -> &mut WorkspaceSearch {
        &mut self.search
    }

    /// The outline panel state the view reads.
    #[must_use]
    pub fn outline(&self) -> &Outline {
        &self.outline
    }

    /// The number of worker threads that have not reported their result yet.
    ///
    /// Read by this module's tests and, once the dirty-close guard accounts
    /// for in-flight tasks, by the close request path.
    #[allow(dead_code)]
    #[must_use]
    pub fn running_workers(&self) -> usize {
        self.running
    }

    /// Begins a search for the panel's current query over a fresh snapshot.
    ///
    /// A blank query clears the panel and spawns nothing. A non-blank query
    /// cancels the previous scan and reports through this host's channel.
    /// Returns whether visible state may have changed; always `true` because
    /// `begin` clears the previous rows and bumps the phase.
    pub fn schedule_search(&mut self, workspace: &WorkspaceSession) -> bool {
        let Some(task) = self.search.begin(workspace.snapshot()) else {
            self.latest_search = None;
            return true;
        };
        let generation = task.generation();
        self.latest_search = Some(generation);
        let sender = self.sender.clone();
        let waker = self.waker.clone();
        self.running += 1;
        if rune::task::spawn("pica-workspace-search".to_owned(), move || {
            let run = task.run();
            // A failed send means the window closed; nothing wakes a dropped host.
            if sender.send(Message::Search(run)).is_ok()
                && let Some(waker) = &waker
            {
                waker();
            }
        })
        .is_err()
        {
            self.running = self.running.saturating_sub(1);
            let failed = SearchRun {
                generation,
                result: Err(WorkspaceError::Search(
                    "could not start the search worker".to_owned(),
                )),
            };
            self.publish_search(workspace, failed);
        }
        true
    }

    /// Keeps the outline aligned with the window's active document.
    ///
    /// `path` and `revision` describe the active document; `None` means no
    /// document is open and the outline is cleared instead of keeping a stale
    /// one. While a build is in flight the predicate is quiet: the snapshot
    /// was captured when the build started, and any revision that moved since
    /// is rejected at publish time and rescheduled from [`Self::drain`]. A
    /// failed build is not retried automatically; the panel's Refresh button
    /// calls [`Self::refresh_outline`] instead.
    ///
    /// Returns whether the visible outline state changed.
    pub fn schedule_outline(
        &mut self,
        workspace: &WorkspaceSession,
        path: Option<&WorkspacePath>,
        revision: Option<Revision>,
    ) -> bool {
        let Some(path) = path else {
            if self.outline.path().is_some() {
                self.clear_outline();
                return true;
            }
            return false;
        };
        if self.outline.path() == Some(path) {
            if matches!(
                self.outline.phase(),
                OutlinePhase::Loading | OutlinePhase::Failed(_)
            ) {
                return false;
            }
            if self.outline.revision() == revision
                && matches!(self.outline.phase(), OutlinePhase::Ready)
            {
                return false;
            }
        }
        self.begin_outline(workspace, path.clone());
        true
    }

    /// Rebuilds the outline unconditionally — the panel's Refresh button.
    ///
    /// With no active document the outline is cleared so the panel explains
    /// that state instead of keeping the previous document's headings.
    pub fn refresh_outline(&mut self, workspace: &WorkspaceSession, path: Option<&WorkspacePath>) {
        match path {
            Some(path) => self.begin_outline(workspace, path.clone()),
            None => self.clear_outline(),
        }
    }

    /// Starts one outline build for `path` on a worker thread.
    ///
    /// Open documents clone only their O(1) `Rope` and `SyntaxTree` instead of
    /// indexing the whole workspace.
    fn begin_outline(&mut self, workspace: &WorkspaceSession, path: WorkspacePath) {
        let task = if let Some(id) = workspace.find_open(&path)
            && let Some(document) = workspace.document(id)
        {
            self.outline.begin_open(
                path,
                document.text().clone(),
                document.syntax().clone(),
                document.revision(),
            )
        } else {
            self.outline.begin(workspace.snapshot(), path)
        };
        let generation = task.generation();
        let path = task.path().clone();
        self.latest_outline = Some(generation);
        let sender = self.sender.clone();
        let waker = self.waker.clone();
        self.running += 1;
        if rune::task::spawn("pica-workspace-outline".to_owned(), move || {
            let run = task.run();
            if sender.send(Message::Outline(run)).is_ok()
                && let Some(waker) = &waker
            {
                waker();
            }
        })
        .is_err()
        {
            self.running = self.running.saturating_sub(1);
            let failed = OutlineRun {
                generation,
                path,
                cancelled: false,
                document: None,
            };
            self.publish_outline(workspace, failed);
        }
    }

    /// Clears the tracked outline and its bookkeeping.
    fn clear_outline(&mut self) {
        self.outline.clear();
        self.latest_outline = None;
    }

    /// Commits every queued worker message on the UI thread.
    ///
    /// `workspace` supplies the live open-document revisions, so a result
    /// captured at an older revision is rejected and scheduled again instead
    /// of applying stale byte offsets. Returns whether anything visible
    /// changed; call this once per frame from the window's poll.
    pub fn drain(&mut self, workspace: &WorkspaceSession) -> bool {
        let mut changed = false;
        // Both `Empty` and `Disconnected` stop the loop: no more results can
        // arrive this frame, and the sender lives beside the receiver.
        while let Ok(message) = self.receiver.try_recv() {
            self.running = self.running.saturating_sub(1);
            changed = true;
            match message {
                Message::Search(run) => {
                    self.publish_search(workspace, run);
                }
                Message::Outline(run) => {
                    self.publish_outline(workspace, run);
                }
            }
        }
        changed
    }

    /// Publishes one search result and reschedules when the live revisions
    /// moved under the current generation.
    fn publish_search(&mut self, workspace: &WorkspaceSession, run: SearchRun) -> SearchPublish {
        let current = self.latest_search == Some(run.generation);
        let outcome = self.search.publish(run, |id| {
            workspace.document(id).map(DocumentSession::revision)
        });
        if outcome == SearchPublish::Stale && current {
            self.schedule_search(workspace);
        }
        outcome
    }

    /// Publishes one outline result and reschedules when the tracked document
    /// moved under the current generation.
    fn publish_outline(&mut self, workspace: &WorkspaceSession, run: OutlineRun) -> OutlinePublish {
        let current = self.latest_outline == Some(run.generation);
        let outcome = self.outline.publish(run, |path| {
            workspace
                .find_open(path)
                .and_then(|id| workspace.document(id))
                .map(DocumentSession::revision)
        });
        if outcome == OutlinePublish::Stale
            && current
            && let Some(path) = self.outline.path().cloned()
        {
            self.begin_outline(workspace, path);
        }
        outcome
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::fs;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use pica_buffer::{TextEdit as BufferEdit, Timestamp, Transaction};
    use pica_workspace::{DocumentId, WorkspaceConfig, WorkspaceSession};
    use tempfile::TempDir;

    use super::*;
    use crate::workspace_search::{OutlinePhase, SearchPhase, SearchRow};

    struct Fixture {
        _temp: TempDir,
        session: WorkspaceSession,
    }

    impl Fixture {
        fn new(files: &[(&str, &str)]) -> Self {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join("workspace");
            fs::create_dir(&root).unwrap();
            for (relative, contents) in files {
                let path = root.join(relative);
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent).unwrap();
                }
                fs::write(path, contents).unwrap();
            }
            let session = WorkspaceSession::open(&root, WorkspaceConfig::default()).unwrap();
            Self {
                _temp: temp,
                session,
            }
        }

        fn open(&mut self, relative: &str) -> (WorkspacePath, DocumentId) {
            let path = self.session.resolve(relative).unwrap();
            let id = self.session.open_document(&path).unwrap();
            (path, id)
        }

        fn append(&mut self, id: DocumentId, text: &str) {
            let document = self.session.document_mut(id).unwrap();
            let end = document.text().end();
            let transaction =
                Transaction::new(vec![BufferEdit::replace(end..end, text.to_owned())]);
            document
                .commit(None, &transaction, None, Timestamp::from_millis(1))
                .unwrap();
        }

        fn revision(&self, id: DocumentId) -> Option<Revision> {
            self.session.document(id).map(DocumentSession::revision)
        }
    }

    /// Polls `probe` between drains until it holds or the deadline passes.
    fn drain_until(
        host: &mut SearchHost,
        workspace: &WorkspaceSession,
        probe: impl Fn(&SearchHost) -> bool,
    ) {
        for _ in 0..1000 {
            host.drain(workspace);
            if probe(host) {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("worker result did not arrive in time");
    }

    fn search_ready(host: &SearchHost) -> bool {
        matches!(host.search().phase(), SearchPhase::Ready { .. })
    }

    fn outline_ready(host: &SearchHost) -> bool {
        matches!(host.outline().phase(), OutlinePhase::Ready)
    }

    #[test]
    fn scheduled_search_reports_threaded_results_and_wakes_the_host() {
        let mut fixture = Fixture::new(&[
            ("笔记/旅行 🙂.md", "# 磁盘\n\n旧内容\n"),
            ("plain.md", "RUNE only on disk\n"),
        ]);
        let (_path, id) = fixture.open("笔记/旅行 🙂.md");
        fixture.append(id, "新🙂RUNE\n");
        let calls = Arc::new(AtomicUsize::new(0));
        let mut host = SearchHost::new();
        host.install_waker({
            let calls = Arc::clone(&calls);
            Arc::new(move || {
                calls.fetch_add(1, Ordering::SeqCst);
            })
        });
        host.search_mut().set_query("🙂rune");
        assert!(host.schedule_search(&fixture.session));
        assert_eq!(host.search().phase(), &SearchPhase::Searching);
        assert_eq!(host.running_workers(), 1);

        drain_until(&mut host, &fixture.session, search_ready);
        assert_eq!(host.running_workers(), 0);
        assert!(calls.load(Ordering::SeqCst) >= 1);
        assert_eq!(
            host.search().phase(),
            &SearchPhase::Ready { hits: 1, files: 1 }
        );
        let hit = host
            .search()
            .rows()
            .iter()
            .find_map(|row| match row {
                SearchRow::Hit { range, .. } => Some(range.clone()),
                SearchRow::File { .. } => None,
            })
            .expect("the threaded result holds one hit");
        let text = fixture.session.document(id).unwrap().text().to_string();
        assert_eq!(
            text.get(hit.start.get()..hit.end.get()),
            Some("🙂RUNE"),
            "the threaded result searches the unsaved UTF-8 revision"
        );
        assert_eq!(
            host.search().open_revisions().get(&id),
            fixture.revision(id).as_ref()
        );
    }

    #[test]
    fn stale_search_results_reschedule_until_the_revision_settles() {
        let mut fixture = Fixture::new(&[("note.md", "alpha 🙂\n")]);
        let (_path, id) = fixture.open("note.md");
        fixture.append(id, "内存🙂RUNE\n");
        let mut host = SearchHost::new();
        host.search_mut().set_query("RUNE");
        assert!(host.schedule_search(&fixture.session));
        let first_generation = host.latest_search.unwrap();
        // The snapshot above predates this edit, so the first worker's result
        // must be rejected and the same query scheduled again.
        fixture.append(id, "追加\n");

        drain_until(&mut host, &fixture.session, search_ready);
        assert_eq!(
            host.search().phase(),
            &SearchPhase::Ready { hits: 1, files: 1 }
        );
        assert!(
            host.latest_search != Some(first_generation),
            "a moved revision reschedules the search"
        );
        let hit = host
            .search()
            .rows()
            .iter()
            .find_map(|row| match row {
                SearchRow::Hit { range, .. } => Some(range.clone()),
                SearchRow::File { .. } => None,
            })
            .expect("the rescheduled result holds one hit");
        let text = fixture.session.document(id).unwrap().text().to_string();
        assert_eq!(text.get(hit.start.get()..hit.end.get()), Some("RUNE"));
    }

    #[test]
    fn blank_queries_spawn_no_worker_and_clear_the_panel() {
        let fixture = Fixture::new(&[("note.md", "RUNE\n")]);
        let mut host = SearchHost::new();
        host.search_mut().set_query("   ");
        assert!(host.schedule_search(&fixture.session));
        assert_eq!(host.search().phase(), &SearchPhase::Idle);
        assert_eq!(host.latest_search, None);
        assert_eq!(host.running_workers(), 0);
    }

    #[test]
    fn scheduled_outline_tracks_the_active_document_and_its_revision() {
        let mut fixture = Fixture::new(&[("大纲/旅行 🙂.md", "# 旅行 🙂\n\n## 计划\n\n正文\n")]);
        let (path, id) = fixture.open("大纲/旅行 🙂.md");
        let mut host = SearchHost::new();
        let revision = fixture.revision(id);
        assert!(host.schedule_outline(&fixture.session, Some(&path), revision));
        assert_eq!(host.outline().phase(), &OutlinePhase::Loading);
        // A second predicate while the worker runs reports no change.
        assert!(!host.schedule_outline(&fixture.session, Some(&path), revision));
        assert_eq!(host.running_workers(), 1);

        drain_until(&mut host, &fixture.session, outline_ready);
        assert_eq!(host.running_workers(), 0);
        assert_eq!(host.outline().revision(), revision);
        let titles: Vec<&str> = host
            .outline()
            .entries()
            .iter()
            .map(|entry| entry.title.as_str())
            .collect();
        assert_eq!(titles, ["旅行 🙂", "计划"]);

        // An edit moves the revision; the predicate schedules a rebuild and
        // the worker result lands on the new revision.
        fixture.append(id, "## 新增🙂\n");
        let moved = fixture.revision(id);
        assert!(host.schedule_outline(&fixture.session, Some(&path), moved));
        drain_until(&mut host, &fixture.session, outline_ready);
        let titles: Vec<&str> = host
            .outline()
            .entries()
            .iter()
            .map(|entry| entry.title.as_str())
            .collect();
        assert_eq!(titles, ["旅行 🙂", "计划", "新增🙂"]);
        assert_eq!(host.outline().revision(), moved);
        // Settled again: the predicate reports no change.
        assert!(!host.schedule_outline(&fixture.session, Some(&path), moved));

        // Closing the last tab clears the outline instead of keeping it.
        assert!(host.schedule_outline(&fixture.session, None, None));
        assert_eq!(host.outline().path(), None);
        assert_eq!(host.outline().phase(), &OutlinePhase::Idle);
        assert!(!host.schedule_outline(&fixture.session, None, None));
    }

    #[test]
    fn stale_outline_builds_reschedule_and_refresh_forces_a_rebuild() {
        let mut fixture = Fixture::new(&[("note.md", "# 标题 🙂\n\n## 计划\n")]);
        let (path, id) = fixture.open("note.md");
        let mut host = SearchHost::new();
        let revision = fixture.revision(id);
        assert!(host.schedule_outline(&fixture.session, Some(&path), revision));
        drain_until(&mut host, &fixture.session, outline_ready);
        assert_eq!(host.outline().entries().len(), 2);

        // A build captured before an edit is rejected and scheduled again.
        let stale_task = host.outline.begin(fixture.session.snapshot(), path.clone());
        let stale_generation = stale_task.generation();
        host.latest_outline = Some(stale_generation);
        fixture.append(id, "## 更多 🙂\n");
        assert_eq!(
            host.publish_outline(&fixture.session, stale_task.run()),
            OutlinePublish::Stale
        );
        assert!(host.latest_outline != Some(stale_generation));
        assert_eq!(host.running_workers(), 1);
        drain_until(&mut host, &fixture.session, outline_ready);
        let titles: Vec<&str> = host
            .outline()
            .entries()
            .iter()
            .map(|entry| entry.title.as_str())
            .collect();
        assert_eq!(titles, ["标题 🙂", "计划", "更多 🙂"]);

        // Refresh rebuilds even when the predicate would see a fresh outline.
        let settled = fixture.revision(id);
        assert!(!host.schedule_outline(&fixture.session, Some(&path), settled));
        host.refresh_outline(&fixture.session, Some(&path));
        assert_eq!(host.outline().phase(), &OutlinePhase::Loading);
        drain_until(&mut host, &fixture.session, outline_ready);
        assert_eq!(host.outline().entries().len(), 3);
    }
}
