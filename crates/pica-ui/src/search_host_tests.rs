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
        let transaction = Transaction::new(vec![BufferEdit::replace(end..end, text.to_owned())]);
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
