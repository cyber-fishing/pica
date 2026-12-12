#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;

use pica_buffer::{TextEdit as BufferEdit, Timestamp, Transaction};
use pica_workspace::{WorkspaceConfig, WorkspaceSession};
use rune::{Cx, Env, Runtime};
use tempfile::TempDir;

use super::*;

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

    fn path(&self, relative: &str) -> WorkspacePath {
        self.session.resolve(relative).unwrap()
    }

    fn open(&mut self, relative: &str) -> (WorkspacePath, DocumentId) {
        let path = self.path(relative);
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

    fn current(&self, id: DocumentId) -> Option<Revision> {
        self.session
            .document(id)
            .map(|document| document.revision())
    }

    fn open_revision(&self, path: &WorkspacePath) -> Option<Revision> {
        self.session.find_open(path).and_then(|id| self.current(id))
    }
}

fn search_with(query: &str) -> WorkspaceSearch {
    let mut search = WorkspaceSearch::new();
    search.set_query(query);
    search
}

fn publish_search(
    fixture: &Fixture,
    search: &mut WorkspaceSearch,
    task: SearchTask,
) -> SearchPublish {
    search.publish(task.run(), |id| fixture.current(id))
}

fn hit_rows(search: &WorkspaceSearch) -> Vec<(WorkspacePath, Range<BufferOffset>, Preview)> {
    search
        .rows()
        .iter()
        .filter_map(|row| match row {
            SearchRow::Hit {
                path,
                range,
                preview,
                ..
            } => Some((path.clone(), range.clone(), preview.clone())),
            SearchRow::File { .. } => None,
        })
        .collect()
}

#[test]
fn search_finds_unsaved_open_text_with_utf8_offsets_and_preview() {
    let mut fixture = Fixture::new(&[
        ("笔记/旅行 🙂.md", "# 磁盘\n\n旧内容\n"),
        ("notes/plain.md", "RUNE only on disk\n"),
    ]);
    let (path, id) = fixture.open("笔记/旅行 🙂.md");
    fixture.append(id, "新🙂RUNE\n");

    let mut search = search_with("🙂rune");
    let task = search.begin(fixture.session.snapshot()).unwrap();
    assert_eq!(task.generation(), 1);
    assert_eq!(task.query().pattern, "🙂rune");
    assert_eq!(
        publish_search(&fixture, &mut search, task),
        SearchPublish::Applied
    );
    assert_eq!(search.phase(), &SearchPhase::Ready { hits: 1, files: 1 });
    assert_eq!(
        search.open_revisions().get(&id),
        fixture.current(id).as_ref()
    );

    let found = hit_rows(&search);
    assert_eq!(found.len(), 1);
    let (hit_path, hit_range, preview) = &found[0];
    assert_eq!(hit_path, &path);
    let text = fixture.session.document(id).unwrap().text().to_string();
    assert_eq!(
        text.get(hit_range.start.get()..hit_range.end.get()),
        Some("🙂RUNE")
    );
    assert_eq!(
        preview.text.get(preview.match_range.clone()),
        Some("🙂RUNE")
    );
    assert!(preview.text.is_char_boundary(preview.match_range.start));
    assert!(preview.text.is_char_boundary(preview.match_range.end));
    assert!(!preview.cut_start);
    assert!(!preview.cut_end);
    match &search.rows()[0] {
        SearchRow::File {
            path: heading,
            count,
        } => {
            assert_eq!(heading, &path);
            assert_eq!(*count, 1);
        }
        SearchRow::Hit { .. } => panic!("a file heading must come first"),
    }
    let request = search.first_open_request().unwrap();
    assert_eq!(&request.path, &path);
    assert_eq!(request.range.as_ref(), Some(hit_range));
    assert!(search.skipped().is_empty());
    assert!(!search.truncated());
}

#[test]
fn stale_search_revision_is_rejected_and_rescheduled() {
    let mut fixture = Fixture::new(&[("note.md", "alpha 🙂\n")]);
    let (path, id) = fixture.open("note.md");
    fixture.append(id, "内存🙂RUNE\n");

    let mut search = search_with("RUNE");
    let stale_task = search.begin(fixture.session.snapshot()).unwrap();
    fixture.append(id, "追加\n");
    assert_eq!(
        search.publish(stale_task.run(), |open| fixture.current(open)),
        SearchPublish::Stale
    );
    assert!(search.rows().is_empty());
    assert_eq!(search.phase(), &SearchPhase::Searching);

    let task = search.begin(fixture.session.snapshot()).unwrap();
    assert_eq!(task.generation(), 2);
    assert_eq!(
        publish_search(&fixture, &mut search, task),
        SearchPublish::Applied
    );
    assert_eq!(search.phase(), &SearchPhase::Ready { hits: 1, files: 1 });
    let found = hit_rows(&search);
    let text = fixture.session.document(id).unwrap().text().to_string();
    assert_eq!(
        text.get(found[0].1.start.get()..found[0].1.end.get()),
        Some("RUNE")
    );
    assert_eq!(found[0].0, path);

    let stale = SearchRun {
        generation: 1,
        result: Err(WorkspaceError::Cancelled),
    };
    assert_eq!(
        search.publish(stale, |open| fixture.current(open)),
        SearchPublish::Stale
    );
}

#[test]
fn blank_queries_are_idle_and_cancelled_scans_publish_nothing() {
    let fixture = Fixture::new(&[("note.md", "RUNE\n")]);
    let mut search = WorkspaceSearch::new();
    search.set_query("   ");
    assert!(search.begin(fixture.session.snapshot()).is_none());
    assert_eq!(search.phase(), &SearchPhase::Idle);

    search.set_query("RUNE");
    let task = search.begin(fixture.session.snapshot()).unwrap();
    task.cancel();
    assert!(task.is_cancelled());
    assert_eq!(
        search.publish(task.run(), |_| None),
        SearchPublish::Cancelled
    );
    assert!(search.rows().is_empty());
    assert_eq!(search.phase(), &SearchPhase::Cancelled);

    search.clear();
    assert_eq!(search.phase(), &SearchPhase::Idle);
    assert!(search.rows().is_empty());
}

#[test]
fn outline_reads_unsaved_headings_with_cst_ranges_and_rejects_stale_runs() {
    let mut fixture = Fixture::new(&[(
        "大纲/旅行 🙂.md",
        "# 旅行 🙂\n\n## 计划\n\n### 详细\n\n正文\n",
    )]);
    let (path, id) = fixture.open("大纲/旅行 🙂.md");
    fixture.append(id, "## 新增🙂\n");

    let mut outline = Outline::new();
    let task = outline.begin(fixture.session.snapshot(), path.clone());
    assert_eq!(task.path(), &path);
    assert_eq!(
        outline.publish(task.run(), |asked| fixture.open_revision(asked)),
        OutlinePublish::Applied
    );
    assert_eq!(outline.phase(), &OutlinePhase::Ready);
    assert_eq!(outline.path(), Some(&path));
    assert_eq!(outline.revision(), fixture.current(id));

    let titles: Vec<&str> = outline
        .entries()
        .iter()
        .map(|entry| entry.title.as_str())
        .collect();
    assert_eq!(titles, ["旅行 🙂", "计划", "详细", "新增🙂"]);
    let levels: Vec<u8> = outline.entries().iter().map(|entry| entry.level).collect();
    assert_eq!(levels, [1, 2, 3, 2]);
    assert_eq!(outline.entries()[3].slug, "新增");

    let text = fixture.session.document(id).unwrap().text().to_string();
    for entry in outline.entries() {
        assert!(text.is_char_boundary(entry.target.get()));
        assert!(
            text.get(entry.target.get()..)
                .is_some_and(|rest| rest.starts_with(&entry.title)),
            "{:?} does not start at its title target",
            entry.title
        );
        let start = entry.range.start.get();
        let end = entry.range.end.get();
        assert!(start < end);
        assert!(text.is_char_boundary(start));
        assert!(text.is_char_boundary(end));
        assert_eq!(entry.caret_range(), entry.target..entry.target);
    }

    let stale_task = outline.begin(fixture.session.snapshot(), path.clone());
    fixture.append(id, "更多\n");
    assert_eq!(
        outline.publish(stale_task.run(), |asked| fixture.open_revision(asked)),
        OutlinePublish::Stale
    );
    assert_eq!(outline.phase(), &OutlinePhase::Loading);

    let task = outline.begin(fixture.session.snapshot(), path.clone());
    assert_eq!(
        outline.publish(task.run(), |asked| fixture.open_revision(asked)),
        OutlinePublish::Applied
    );
    assert_eq!(outline.entries().len(), 4);
}

#[test]
fn outline_of_a_disk_only_document_has_no_revision() {
    let fixture = Fixture::new(&[("磁盘.md", "## 只有磁盘\n\n正文\n")]);
    let path = fixture.path("磁盘.md");
    let mut outline = Outline::new();
    let task = outline.begin(fixture.session.snapshot(), path.clone());
    assert_eq!(
        outline.publish(task.run(), |_| None),
        OutlinePublish::Applied
    );
    assert_eq!(outline.revision(), None);
    assert_eq!(outline.entries().len(), 1);
    assert_eq!(outline.entries()[0].title, "只有磁盘");
    assert_eq!(outline.entries()[0].level, 2);
    assert_eq!(outline.entries()[0].display_title(), "只有磁盘");

    let mut missing = Outline::new();
    let absent = fixture.path("note.md");
    let task = missing.begin(fixture.session.snapshot(), absent);
    assert_eq!(
        missing.publish(task.run(), |_| None),
        OutlinePublish::Failed
    );
    assert!(matches!(missing.phase(), OutlinePhase::Failed(_)));
}

#[test]
fn empty_headings_use_the_placeholder_and_keep_a_valid_target() {
    let mut fixture = Fixture::new(&[("empty.md", "#\n\n##  🙂  \n\n正文\n")]);
    let (path, id) = fixture.open("empty.md");
    let mut outline = Outline::new();
    let task = outline.begin(fixture.session.snapshot(), path.clone());
    assert_eq!(
        outline.publish(task.run(), |asked| fixture.open_revision(asked)),
        OutlinePublish::Applied
    );
    let entries = outline.entries();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].title, "");
    assert_eq!(entries[0].display_title(), UNTITLED_HEADING);
    assert_eq!(entries[0].slug, "section");
    let text = fixture.session.document(id).unwrap().text().to_string();
    for entry in entries {
        assert!(text.is_char_boundary(entry.target.get()));
        assert!(text.is_char_boundary(entry.range.start.get()));
        assert!(text.is_char_boundary(entry.range.end.get()));
    }
}

struct ViewApp {
    session: WorkspaceSession,
    search: WorkspaceSearch,
    outline: Outline,
    last_open: Option<OpenRequest>,
    reported: Option<String>,
}

fn view_app(state: &ViewApp, cx: &mut Cx<ViewApp>) -> El {
    row()
        .w_full()
        .h_full()
        .child(el().w(430.0).h_full().child(search_view(
            &state.search,
            cx.system_dark(),
            |state: &mut ViewApp| &mut state.search,
            |_, _| {},
            |state, request, _tx| -> Result<DocumentId, String> {
                state.last_open = Some(request);
                Err("not opened in this fixture".to_owned())
            },
            |state, message, _tx| state.reported = Some(message),
        )))
        .child(
            el().key("outline-host")
                .w(330.0)
                .h_full()
                .child(outline_view(
                    &state.outline,
                    cx.system_dark(),
                    |_: &mut ViewApp, _: &mut Tx| {},
                    |state, request, _tx| -> Result<DocumentId, String> {
                        state.last_open = Some(request);
                        Err("not opened in this fixture".to_owned())
                    },
                    |state, message, _tx| state.reported = Some(message),
                )),
        )
}

fn harness(app: ViewApp) -> Runtime<ViewApp> {
    let mut runtime = Runtime::new(app, view_app, (760.0, 620.0), Env::new(false, 1.0));
    runtime.frame(0.0);
    runtime
}

fn element(runtime: &Runtime<ViewApp>, key: &str) -> rune::ElementInfo {
    runtime
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(key) && !element.exiting)
        .unwrap_or_else(|| panic!("missing element {key:?}"))
}

#[test]
fn views_render_results_and_outline_and_report_open_requests() {
    let mut fixture = Fixture::new(&[("note.md", "# 标题 🙂\n\nalpha 🙂 alpha\n")]);
    let (path, _id) = fixture.open("note.md");
    let mut search = search_with("alpha");
    let task = search.begin(fixture.session.snapshot()).unwrap();
    assert_eq!(
        search.publish(task.run(), |open| fixture.current(open)),
        SearchPublish::Applied
    );
    let hit_range = hit_rows(&search)[0].1.clone();
    let second_range = hit_rows(&search)[1].1.clone();

    let mut outline = Outline::new();
    let outline_task = outline.begin(fixture.session.snapshot(), path.clone());
    assert_eq!(
        outline.publish(outline_task.run(), |asked| fixture.open_revision(asked)),
        OutlinePublish::Applied
    );
    assert_eq!(outline.entries().len(), 1);
    let target = outline.entries()[0].target;

    let mut runtime = harness(ViewApp {
        session: fixture.session,
        search,
        outline,
        last_open: None,
        reported: None,
    });

    assert_eq!(element(&runtime, SEARCH_KEY).role, "region");
    assert_eq!(
        element(&runtime, SEARCH_STATUS_KEY).text.as_deref(),
        Some("2 matches in 1 file")
    );
    assert_eq!(element(&runtime, &search_file_key(&path)).role, "option");
    let second = search_hit_key(&path, &second_range);
    assert!(
        !runtime
            .elements()
            .iter()
            .any(|e| e.key.as_deref() == Some(&second))
    );
    runtime.click("search-more-note.md");
    assert_eq!(element(&runtime, &second).role, "option");
    runtime.click(&second);
    assert_eq!(
        runtime.state.last_open.as_ref().unwrap().range,
        Some(second_range)
    );
    runtime.click("search-more-note.md");
    assert!(
        !runtime
            .elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some(&second))
    );
    let hit = element(&runtime, &search_hit_key(&path, &hit_range));
    assert_eq!(hit.role, "option");
    assert!(
        hit.label
            .as_deref()
            .is_some_and(|label| label.contains("alpha"))
    );

    // The fixture's open callback records the request and fails, so each
    // click proves both the request payload and the error report path.
    runtime.click(&search_hit_key(&path, &hit_range));
    let request = runtime.state.last_open.clone().unwrap();
    assert_eq!(request.path, path);
    assert_eq!(request.range.as_ref(), Some(&hit_range));
    assert_eq!(
        runtime.state.reported.as_deref(),
        Some("not opened in this fixture")
    );

    runtime.state.reported = None;
    runtime.click(&search_file_key(&path));
    assert_eq!(runtime.state.last_open.as_ref().unwrap().range, None);
    assert_eq!(
        runtime.state.reported.as_deref(),
        Some("not opened in this fixture")
    );

    runtime.state.reported = None;
    runtime.click(&outline_entry_key(0));
    let request = runtime.state.last_open.clone().unwrap();
    assert_eq!(request.path, path);
    assert_eq!(request.range, Some(target..target));
    assert_eq!(
        runtime.state.reported.as_deref(),
        Some("not opened in this fixture")
    );
    assert_eq!(element(&runtime, OUTLINE_KEY).role, "region");
    assert_eq!(
        element(&runtime, OUTLINE_COUNT_KEY).text.as_deref(),
        Some("1")
    );
}

#[test]
fn search_options_limits_grouping_and_outline_cancellation_stay_consistent() {
    let fixture = Fixture::new(&[("a.md", "RUNErune RUNE\n"), ("b.md", "rune 🙂\n")]);
    let mut search = WorkspaceSearch::new();
    search.set_limit(1);
    assert_eq!(search.limit(), 1);
    search.set_options(FindOptions {
        case_sensitive: true,
        whole_word: false,
        regex: false,
    });
    assert_eq!(
        search.options(),
        FindOptions {
            case_sensitive: true,
            whole_word: false,
            regex: false,
        }
    );
    search.set_query("RUNE");
    let task = search.begin(fixture.session.snapshot()).unwrap();
    assert_eq!(search.publish(task.run(), |_| None), SearchPublish::Applied);
    assert!(search.truncated());
    assert_eq!(search.phase(), &SearchPhase::Ready { hits: 1, files: 1 });
    assert_eq!(
        search.rows()[0].path().as_str(),
        search.rows()[1].path().as_str()
    );

    let path = fixture.path("a.md");
    let mut outline = Outline::new();
    let task = outline.begin(fixture.session.snapshot(), path.clone());
    assert_eq!(task.generation(), 1);
    task.cancel();
    assert!(task.is_cancelled());
    assert_eq!(
        outline.publish(task.run(), |_| None),
        OutlinePublish::Cancelled
    );
    assert_eq!(outline.phase(), &OutlinePhase::Cancelled);
    assert!(outline.entries().is_empty());
    outline.clear();
    assert_eq!(outline.path(), None);
    assert_eq!(outline.phase(), &OutlinePhase::Idle);
}

#[test]
fn empty_states_explain_what_to_do_and_enter_opens_the_first_hit() {
    let fixture = Fixture::new(&[("note.md", "alpha\n")]);
    let path = fixture.path("note.md");
    let mut runtime = harness(ViewApp {
        session: fixture.session,
        search: WorkspaceSearch::new(),
        outline: Outline::new(),
        last_open: None,
        reported: None,
    });
    assert_eq!(element(&runtime, SEARCH_IDLE_KEY).role, "status");
    assert_eq!(element(&runtime, OUTLINE_NO_DOCUMENT_KEY).role, "status");

    let mut search = search_with("alpha");
    let task = search.begin(runtime.state.session.snapshot()).unwrap();
    assert_eq!(search.publish(task.run(), |_| None), SearchPublish::Applied);
    let first = search.first_open_request().unwrap();
    runtime.update(|state, _| state.search = search);
    runtime.frame(1.0 / 60.0);
    assert_eq!(
        element(&runtime, SEARCH_STATUS_KEY).text.as_deref(),
        Some("1 match in 1 file")
    );
    assert_eq!(first.path, path);
}

#[test]
fn outline_view_with_math_renders_inline_formulas_in_headings() {
    let md = "# 微分方程 $y'' + y = 0$\n\n## 傅里叶变换 $\\hat{f}(\\xi)$\n\n### 均值定理 $f'(c)$\n";
    let mut fixture = Fixture::new(&[("math.md", md)]);
    let (path, doc_id) = fixture.open("math.md");
    let mut outline = Outline::new();
    let task = outline.begin(fixture.session.snapshot(), path.clone());
    assert_eq!(
        outline.publish(task.run(), |asked| fixture.open_revision(asked)),
        OutlinePublish::Applied
    );
    let session = fixture.session;

    let math = crate::rich_islands::MathStore::new();
    let theme = crate::theme::WorkbenchTheme::new(true);
    for (level, src) in [(1_u8, "y'' + y = 0"), (2, r"\hat{f}(\xi)"), (3, "f'(c)")] {
        let (sz, col) = crate::rich_islands::outline_heading_style(level, theme);
        let _ = crate::rich_islands::inline_math_box_sized(&math, src, sz, col, 2.0);
    }
    let start = std::time::Instant::now();
    while !math.is_settled() {
        math.poll();
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    math.poll();

    struct App {
        session: WorkspaceSession,
        doc_id: DocumentId,
        outline: Outline,
        math: crate::rich_islands::MathStore,
    }
    fn view(s: &App, _cx: &mut Cx<App>) -> El {
        let doc = s.session.document(s.doc_id).unwrap();
        let id = s.doc_id;
        outline_view_with_math(
            &s.outline,
            true,
            Some(OutlineMathContext {
                rope: doc.text(),
                tree: doc.syntax(),
                math: &s.math,
                scale: 2.0,
            }),
            |_: &mut App, _| {},
            move |_: &mut App, _, _| Ok::<DocumentId, String>(id),
            |_: &mut App, _, _| {},
        )
    }
    let mut rt = Runtime::new(
        App {
            session,
            doc_id,
            outline,
            math,
        },
        view,
        (320.0, 500.0),
        Env::new(true, 2.0),
    );
    rt.frame(0.0);
    let imgs: Vec<String> = rt
        .elements()
        .into_iter()
        .filter(|e| e.role == "img")
        .filter_map(|e| e.label)
        .collect();
    for expected in ["y'' + y = 0", r"\hat{f}(\xi)", "f'(c)"] {
        assert!(
            imgs.iter().any(|l| l == expected),
            "outline heading formula `{expected}` must render as inline img widget; got {imgs:?}"
        );
    }
}

#[test]
fn keyboard_traverses_only_revealed_hits_and_resets_with_the_query() {
    let fixture = Fixture::new(&[("a.md", "alpha alpha"), ("b.md", "alpha")]);
    let mut search = search_with("alpha");
    let task = search.begin(fixture.session.snapshot()).unwrap();
    publish_search(&fixture, &mut search, task);
    let hits = hit_rows(&search);
    assert_eq!(hits.len(), 3);
    search.step_hit(true).unwrap();
    assert_eq!(
        search.selected_request().unwrap().range,
        Some(hits[0].1.clone())
    );
    search.step_hit(true).unwrap();
    assert_eq!(search.selected_request().unwrap().path, hits[2].0);
    search.toggle_group(&hits[0].0);
    search.step_hit(true).unwrap();
    search.step_hit(true).unwrap();
    assert_eq!(
        search.selected_request().unwrap().range,
        Some(hits[1].1.clone())
    );
    search.clear();
    assert!(search.selected_request().is_none());
}
