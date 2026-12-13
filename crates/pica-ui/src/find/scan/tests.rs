#![allow(clippy::unwrap_used)]

use super::*;
use crate::state::{MAIN_WINDOW_KEY, WorkbenchRead};
use crate::test_support::{TestRuntime, TestWorkbench, cmd_key};
use pica_workbench::{
    actions::{FIND_DOCUMENT_ID, REPLACE_DOCUMENT_ID},
    keybindings::KeyChord,
};
use rune::{Key, KeyEvent};

fn runtime(text: &str) -> TestRuntime {
    TestWorkbench::new()
        .with_files(&[("note.md", text), ("other.md", "湖泊 一")])
        .auto_save(pica_settings::AutoSaveMode::Off)
        .open_markdown("note.md")
        .boot_strict((720., 600.), false)
}

fn replace_key() -> KeyEvent {
    if cfg!(target_os = "macos") {
        let mut key = cmd_key('f');
        key.mods.alt = true;
        key
    } else {
        cmd_key('h')
    }
}

#[test]
fn reading_search_reveals_short_notes_wrapped_paragraphs_and_virtual_rows() {
    use pica_editor::ProjectionPolicy;
    // Under 64 top-level blocks, one very tall paragraph, and a virtual list.
    for lead in [
        "前言\n\n".repeat(27),
        "连续的中文长段落滚动与重排测试。".repeat(180),
        "前言\n\n".repeat(1600),
    ] {
        let md = format!("{lead}找到这里\n\n尾声\n");
        let mut rt = runtime(&md);
        let doc = rt.active_doc();
        rt.with_tx(|s, _| {
            s.set_projection(ProjectionPolicy::Reading);
        });
        rt.focus_editor();
        rt.press_cmd('f');
        rt.press_key(Key::Text("找到这里".into()));
        rt.settle_frames(35);
        assert_eq!(
            rt.selection(doc),
            (lead.len(), lead.len() + "找到这里".len())
        );
        let top = rt.main_win().editor_scroll_y.get();
        assert!(
            top > 100.,
            "read-only result remained off screen, lead={} bytes, scroll={top}",
            lead.len()
        );
        assert!(!rt.has_key(crate::view::EDITOR_CARET));
        assert!(rt.element(QUERY_KEY).focused);
        let [_, y, _, h] = rt.element_rect("document-scroll");
        let (_, hit_y) = rt
            .find(crate::view::SELECTION_MARK)
            .expect("selection marker is mounted");
        assert!(hit_y >= y && hit_y <= y + h, "hit {hit_y} outside {y}+{h}");
    }
}

#[test]
fn reading_search_temporarily_opens_hidden_bodies_without_changing_fold_preferences() {
    for (header, code) in [
        ("> [!NOTE]- 资料\n> 时间戳标记\n", false),
        (
            "<details><summary>资料</summary>\n\n时间戳标记\n\n</details>\n",
            false,
        ),
        (
            "<details><summary>资料</summary>时间戳标记</details>\n",
            false,
        ),
        ("```text\n时间戳标记\n```\n", true),
    ] {
        let mut rt = TestWorkbench::new()
            .with_file("note.md", format!("{header}\n# 继续\n"))
            .enable_all_plugins()
            .open_markdown("note.md")
            .projection(pica_editor::ProjectionPolicy::Reading)
            .boot_strict((920., 720.), false);
        let id = rt.active_doc();
        if code {
            rt.with_tx(|s, _| {
                s.windows
                    .get_mut(MAIN_WINDOW_KEY)
                    .unwrap()
                    .sub
                    .ephemeral_folded_code
                    .insert((id, (0, 0)));
            });
        }
        rt.focus_editor();
        assert!(!rt.has_text("时间戳标记"), "initial {header}");
        rt.press_cmd('f');
        rt.press_key(Key::Text("时间戳标记".into()));
        rt.settle();
        assert!(
            rt.find(crate::view::SELECTION_MARK).is_some(),
            "hit still hidden in {header}"
        );
        rt.press_key(Key::Escape);
        rt.settle();
        assert!(!rt.has_text("时间戳标记"), "after {header}");
    }
}

#[test]
fn reading_search_scrolls_to_the_selected_table_cell() {
    use pica_editor::ProjectionPolicy;
    for (extra, width, height, projection) in [
        (0, 920., 720., ProjectionPolicy::Reading),
        (14, 920., 720., ProjectionPolicy::Reading),
        (14, 720., 600., ProjectionPolicy::LiveWysiwyg),
        (14, 720., 600., ProjectionPolicy::Reading),
    ] {
        let source = format!(
            "# 青海湖沉积物\n\n在湖边停留的时间越长，就越能听出风向和水位的变化。一组数据需要对照当时的气温，另一组需要重新核实测量精度。\n\n| 日期 |{} 样本 |\n| --- |{} --- |\n{}| 08 |{} 近岸样本 |\n\n# 结尾\n",
            " 水位 |".repeat(extra),
            " --- |".repeat(extra),
            format!("| 07 |{} 水位 |\n", " 数据 |".repeat(extra)).repeat(405),
            " 数据 |".repeat(extra)
        );
        let mut rt = TestWorkbench::new()
            .with_file("note.md", &source)
            .enable_all_plugins()
            .open_markdown("note.md")
            .projection(projection)
            .boot_strict((width, height), false);
        rt.focus_editor();
        rt.press_cmd('f');
        rt.press_key(Key::Text("近岸".into()));
        rt.settle_frames(32);
        assert_eq!(rt.main_win().find.total(), 1);
        let [x, y, width, height] = rt.element_rect("document-scroll");
        let (hit_x, hit_y) = rt
            .find(crate::view::SELECTION_MARK)
            .expect("table selection marker is mounted");
        assert!(
            (y + 24. ..=y + height - 24.).contains(&hit_y) && (x..=x + width).contains(&hit_x),
            "extra={extra} hit ({hit_x}, {hit_y}) outside [{x},{y},{width},{height}]"
        );
        if extra != 0 {
            let key = rt
                .elements()
                .into_iter()
                .filter(|e| !e.exiting)
                .filter_map(|e| e.key)
                .find(|k| k.starts_with("rich-table-r") && k.ends_with("-scroll"))
                .unwrap();
            let [sx, sy, sw, sh] = rt.element_rect(&key);
            assert!(
                (sy..=sy + sh).contains(&hit_y) && (sx..=sx + sw).contains(&hit_x),
                "hit ({hit_x},{hit_y}) outside grid [{sx},{sy},{sw},{sh}]"
            );
        }
        if projection.is_read_only() {
            assert!(!rt.has_key(crate::view::EDITOR_CARET));
        }
    }
}

#[test]
fn reading_search_shows_matched_fields_even_in_a_folded_header() {
    let text = "---\ntitle: 潮汐记录\n---\n\n# 正文\n";
    let mut rt = TestWorkbench::new()
        .with_file("note.md", text)
        .enable_all_plugins()
        .open_markdown("note.md")
        .projection(pica_editor::ProjectionPolicy::Reading)
        .boot_strict((820., 620.), false);
    rt.focus_editor();
    assert!(rt.has_key("frontmatter-card"));
    rt.press_cmd('f');
    rt.press_key(Key::Text("潮汐记录".into()));
    rt.settle();
    assert!(rt.find(crate::view::SELECTION_MARK).is_some());
    assert!(!rt.has_key("frontmatter-card"));
    rt.press_key(Key::Escape);
    rt.settle();
    assert!(rt.has_key("frontmatter-card"));
}

#[test]
fn typing_after_a_search_control_never_inserts_into_the_document() {
    let original = "abc abc\n";
    let mut rt = runtime(original);
    let id = rt.active_doc();
    rt.focus_editor();
    rt.press_cmd('f');
    rt.settle();
    rt.click_settle(REGEX_KEY);
    rt.press_key(Key::Text("a".into()));
    assert_eq!(rt.doc_text(id), original);
    assert_eq!(rt.main_win().find.query(), "a");
    rt.click_settle(REGEX_KEY);
    assert_eq!(rt.main_win().find.total(), 2);
    for key in [CASE_KEY, NEXT_KEY, PREVIOUS_KEY, WORD_KEY, WORD_KEY] {
        rt.click_settle(key);
        assert!(rt.element(QUERY_KEY).focused, "lost query focus on {key}");
    }
    rt.press_key(Key::Text("bc".into()));
    assert_eq!(rt.main_win().find.total(), 2);
    rt.click_settle(REPLACE_TOGGLE_KEY);
    for key in [CASE_KEY, NEXT_KEY, PREVIOUS_KEY] {
        rt.click_settle(key);
        assert!(
            rt.element(REPLACEMENT_KEY).focused,
            "lost replacement focus on {key}"
        );
    }
    rt.press_key(Key::Text("X".into()));
    assert_eq!(rt.doc_text(id), original);
    rt.click_settle(REPLACE_KEY);
    assert!(rt.element(REPLACEMENT_KEY).focused);
    assert!(rt.doc_text(id).contains('X'));
    rt.click_settle(REPLACE_ALL_KEY);
    assert_eq!(rt.doc_text(id), "X X\n");
    assert!(rt.element(REPLACEMENT_KEY).focused);
    rt.press_key(Key::Text("Y".into()));
    assert_eq!(rt.doc_text(id), "X X\n");
}

#[test]
fn a_refined_query_keeps_the_first_hit_and_escape_releases_matches() {
    let mut rt = runtime("湖泊 水质 湖泊");
    let id = rt.active_doc();
    rt.press_cmd('f');
    rt.settle();
    assert!(rt.element(QUERY_KEY).focused);
    assert!(!rt.has_key(REPLACEMENT_KEY));
    rt.press_key(Key::Text("湖".into()));
    rt.press_key(Key::Text("泊".into()));
    rt.settle();
    assert_eq!(rt.selection(id), (0, 6));
    assert_eq!(rt.main_win().find.active(), Some(1));
    rt.press_key(Key::Enter);
    rt.settle();
    assert_eq!(rt.selection(id), (14, 20));
    rt.click_settle(REPLACE_TOGGLE_KEY);
    assert!(rt.element(REPLACEMENT_KEY).focused);
    rt.press_key(Key::Text("水域".into()));
    rt.press_key(Key::Enter);
    rt.settle();
    assert_eq!(rt.doc_text(id), "湖泊 水质 水域");
    assert_eq!(rt.main_win().find.total(), 1);
    assert_eq!(rt.selection(id), (0, 6));
    rt.press_key(Key::Escape);
    rt.settle();
    assert!(!rt.has_key(FIND_PANEL_KEY));
    assert!(rt.element(crate::view::EDITOR_KEY).focused);
    assert!(
        rt.state
            .document_and_pane(id)
            .unwrap()
            .1
            .find()
            .matches()
            .is_empty()
    );
    rt.press_cmd('z');
    rt.settle();
    assert_eq!(rt.doc_text(id), "湖泊 水质 湖泊");
}

#[test]
fn short_query_prefill_rebinding_and_moving_away_from_a_hit_are_safe() {
    let mut rt = runtime("cat cat\ncat");
    let id = rt.active_doc();
    rt.select_range(0..3);
    rt.press(replace_key());
    rt.settle();
    assert!(rt.element(REPLACEMENT_KEY).focused);
    assert_eq!(rt.main_win().find.query(), "cat");
    assert_eq!(rt.main_win().find.total(), 3);
    rt.press_key(Key::Text("dog".into()));
    rt.place_caret(4);
    rt.settle();
    assert_eq!(rt.main_win().find.active(), None);
    rt.click_settle(REPLACE_KEY);
    assert_eq!(rt.selection(id), (4, 7));
    assert_eq!(rt.doc_text(id), "cat cat\ncat");
    rt.click_settle(REPLACE_KEY);
    assert_eq!(rt.doc_text(id), "cat dog\ncat");
    rt.click_settle(CLOSE_KEY);
    let shortcut = if cfg!(target_os = "macos") {
        "cmd-alt-j"
    } else {
        "ctrl-alt-j"
    };
    {
        let mut host = rt.state.app.keybindings.borrow_mut();
        host.rebind(FIND_DOCUMENT_ID, KeyChord::parse(shortcut).unwrap(), false)
            .unwrap();
        host.unbind(REPLACE_DOCUMENT_ID).unwrap();
    }
    rt.press_cmd('f');
    rt.press(replace_key());
    rt.settle();
    assert!(!rt.has_key(FIND_PANEL_KEY));
    let mut other = cmd_key('j');
    other.mods.alt = true;
    rt.press(other);
    rt.settle();
    assert!(rt.element(QUERY_KEY).focused);
}

fn schedule(view: &mut WindowViewMut<'_>, q: &str) {
    view.window.find.open();
    *view.window.find.query_edit() = TextEdit::new(q);
    assert!(!view.find(FindStep::Search));
    assert!(view.window.find.scan.is_running());
}

#[test]
fn long_note_results_follow_the_query_and_revision_and_never_move_a_different_tab() {
    let source = "湖泊 实验记录，继续观测。\n\n".repeat(4500);
    let mut rt = runtime(&source);
    let first = rt.active_doc();
    rt.select_range(0..source.len());
    rt.press_cmd('f');
    rt.settle();
    assert_eq!(rt.main_win().find.query(), "");
    rt.state.route(MAIN_WINDOW_KEY, |view| {
        view.select_buffer_range(BufferOffset::ZERO..BufferOffset::ZERO, false);
        schedule(view, "记录");
        schedule(view, "湖泊");
        view.find(FindStep::Next);
        view.find(FindStep::Next);
    });
    assert!(
        rt.settle_until(4000, 1, |r| r.state.windows[MAIN_WINDOW_KEY].find.total()
            == 4500)
    );
    assert_eq!(rt.main_win().find.active(), Some(3));
    let row = "湖泊 实验记录，继续观测。\n\n".len();
    assert_eq!(rt.selection(first), (row * 2, row * 2 + 6));

    rt.state.route(MAIN_WINDOW_KEY, |view| {
        schedule(view, "继续");
        view.select_buffer_range(BufferOffset::new(6)..BufferOffset::new(6), false);
    });
    assert!(
        rt.settle_until(4000, 1, |r| r.state.windows[MAIN_WINDOW_KEY].find.total()
            == 4500)
    );
    assert_eq!(rt.selection(first), (6, 6));
    rt.state.route(MAIN_WINDOW_KEY, |view| {
        schedule(view, "湖泊");
        view.insert_text(" 湖泊");
    });
    assert!(
        rt.settle_until(4000, 1, |r| r.state.windows[MAIN_WINDOW_KEY].find.total()
            == 4501)
    );
    assert_eq!(rt.selection(first), (13, 13));
    rt.state.route(MAIN_WINDOW_KEY, |view| {
        schedule(view, "记录");
        schedule(view, "湖泊");
        view.open_markdown("other.md").unwrap();
    });
    rt.settle();
    let second = rt.active_doc();
    assert_ne!(second, first);
    assert_eq!(rt.main_win().find.total(), 1);
    assert_eq!(rt.main_win().find.active(), None);
    assert_eq!(rt.selection(second), (0, 0));
    assert!(
        rt.state
            .document_and_pane(first)
            .unwrap()
            .1
            .find()
            .matches()
            .is_empty()
    );
    assert!(!rt.has_key(REPLACEMENT_KEY));
}

#[test]
fn settings_search_matches_a_displayed_shortcut_and_the_saved_binding() {
    let mut rt = runtime("cat cat");
    rt.press_cmd(',');
    rt.settle();
    let (label, spec) = {
        let kb = rt.state.app.keybindings.borrow();
        (
            kb.label(REPLACE_DOCUMENT_ID).unwrap(),
            kb.chord(REPLACE_DOCUMENT_ID).unwrap().to_spec(),
        )
    };
    for query in [label, spec] {
        rt.press_cmd('f');
        rt.settle();
        assert!(rt.element("settings-search").focused);
        rt.press_key(Key::Text(query));
        rt.settle();
        assert!(rt.has_key("settings-kb-row-editor.replace"));
        assert!(!rt.has_key("settings-kb-row-editor.find"));
        assert!(!rt.has_key(FIND_PANEL_KEY));
        rt.click_settle("settings-clear-search");
    }
}

fn dense_replacement(source: &str) -> TestRuntime {
    let mut rt = runtime(source);
    rt.select_range(0..3);
    rt.press(replace_key());
    rt.settle();
    assert_eq!(rt.main_win().find.total(), 3000);
    assert!(rt.element(REPLACEMENT_KEY).focused);
    rt.press_key(Key::Text("湖".into()));
    rt.settle();
    rt
}

#[test]
fn a_dense_replace_only_commits_once_and_reports_the_result_until_the_query_changes() {
    let source = "cat 猫\r\n".repeat(3000);
    let mut rt = dense_replacement(&source);
    let id = rt.active_doc();
    rt.state
        .route(MAIN_WINDOW_KEY, |view| {
            assert!(!view.replace_match(true));
            assert!(view.window.find.scan.replacing());
            assert_eq!(
                view.window.find.status_text(),
                crate::i18n::tr("find.replacing")
            );
            assert!(!view.replace_match(true));
            assert!(!view.replace_match(false));
            assert!(!view.workspace.document(id).unwrap().is_dirty());
        })
        .unwrap();
    assert!(rt.settle_until(5000, 1, |r| {
        let panel = &r.state.windows[MAIN_WINDOW_KEY].find;
        !panel.scan.replacing() && !panel.scan.is_running() && panel.total() == 0
    }));
    assert_eq!(rt.doc_text(id), "湖 猫\r\n".repeat(3000));
    assert_eq!(
        rt.main_win().find.status_text(),
        crate::i18n::tr_fmt!("find.replaced", count => 3000)
    );
    assert!(rt.element(REPLACEMENT_KEY).focused);
    rt.press_key(Key::Text("海".into()));
    rt.settle();
    assert_eq!(
        rt.main_win().find.status_text(),
        crate::i18n::tr("find.no_results")
    );
    rt.state
        .route(MAIN_WINDOW_KEY, |view| {
            assert!(view.undo());
            assert!(!view.undo());
            assert!(!view.workspace.document(id).unwrap().is_dirty());
        })
        .unwrap();
    rt.settle();
    assert_eq!(rt.doc_text(id), source);
    assert_eq!(rt.main_win().find.total(), 3000);
}

#[test]
fn cancelled_replacement_never_writes_after_focus_mode_query_or_document_changes() {
    for interrupt in [
        "tab",
        "read",
        "caret",
        "query",
        "replacement",
        "toggle",
        "close",
        "input",
        "next",
        "collapse",
    ] {
        let source = "cat ".repeat(3000);
        let mut rt = dense_replacement(&source);
        let id = rt.active_doc();
        rt.state
            .route(MAIN_WINDOW_KEY, |view| {
                assert!(!view.replace_match(true));
                assert!(view.window.find.scan.replacing());
                match interrupt {
                    "tab" => {
                        view.open_markdown("other.md").unwrap();
                    }
                    "read" => {
                        view.set_projection(pica_editor::ProjectionPolicy::Reading);
                    }
                    "caret" => {
                        view.select_buffer_range(BufferOffset::new(4)..BufferOffset::new(4), false);
                    }
                    "query" => {
                        *view.window.find.query_edit() = TextEdit::new("cat ");
                    }
                    "replacement" => {
                        *view.window.find.replacement_edit() = TextEdit::new("another");
                    }
                    "toggle" => {
                        view.window.find.toggle_case_sensitive();
                    }
                    "close" => {
                        view.close_find();
                    }
                    "input" => {
                        view.insert_text("abc");
                    }
                    "next" => {
                        view.find(FindStep::Next);
                    }
                    "collapse" => {
                        view.window.find.expanded = false;
                    }
                    _ => unreachable!(),
                }
                view.poll_find();
                assert!(!view.window.find.scan.replacing(), "{interrupt}");
            })
            .unwrap();
        rt.settle_frames(8);
        if interrupt == "input" {
            assert_eq!(rt.doc_text(id), source.replacen("cat", "abc", 1));
        } else {
            assert_eq!(rt.doc_text(id), source, "{interrupt}");
        }
        if interrupt == "tab" {
            assert_eq!(rt.doc_text(rt.active_doc()), "湖泊 一");
        }
    }
}

#[test]
fn identical_replacements_advance_one_or_report_no_changes_without_dirtying_the_note() {
    for repeats in [2, 3000] {
        let source = "cat 猫\r\n".repeat(repeats);
        let mut rt = runtime(&source);
        let id = rt.active_doc();
        rt.select_range(0..3);
        rt.press(replace_key());
        rt.settle();
        rt.press_key(Key::Text("cat".into()));
        rt.settle();
        let rev = rt.state.workspace.document(id).unwrap().revision();
        rt.state
            .route(MAIN_WINDOW_KEY, |view| view.replace_match(false))
            .unwrap();
        rt.settle();
        assert_eq!(rt.main_win().find.active(), Some(2));
        rt.state
            .route(MAIN_WINDOW_KEY, |view| view.replace_match(true))
            .unwrap();
        assert!(rt.settle_until(5000, 1, |r| {
            !r.state.windows[MAIN_WINDOW_KEY].find.scan.replacing()
        }));
        assert_eq!(
            rt.main_win().find.status_text(),
            crate::i18n::tr("find.unchanged")
        );
        assert_eq!(rt.main_win().find.active(), Some(2));
        assert!(rt.element(REPLACEMENT_KEY).focused);
        rt.press_key(Key::Text("s".into()));
        rt.settle();
        assert_ne!(
            rt.main_win().find.status_text(),
            crate::i18n::tr("find.unchanged")
        );
        let doc = rt.state.workspace.document(id).unwrap();
        assert_eq!(doc.revision(), rev);
        assert!(!doc.is_dirty());
        assert_eq!(doc.text().to_string(), source);
        assert_eq!(
            rt.state.route(MAIN_WINDOW_KEY, |view| view.undo()),
            Some(false)
        );
    }
}
