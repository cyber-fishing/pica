//! Headless runtime and projection tests for `crate::view`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::{blocks::*, document::*, leaves::*, *};
use crate::editor_decorations::severity_color;
#[allow(unused_imports)]
use pica_editor::TokenClass;

use std::fs;
use std::ops::Range;

use pica_buffer::{BufferMetadata, BufferOffset, Rope};
use pica_editor::{DocumentSession, ProjectionPolicy};
use pica_markdown::{
    CompiledSyntaxRules, CustomInlineRule, CustomSyntaxRuleSet, DiagnosticSeverity,
};
use pica_workspace::WorkspaceConfig;
use rune::{Key, KeyEvent, Runtime};

use crate::state::{MAIN_WINDOW_KEY, WorkbenchState};
use crate::test_support::{
    CUSTOM_SYNTAX_FOLD_TOML, FRAME_DT, TestRuntime, TestWorkbench, cmd_shift_key, has_live_key,
    live_element, shift_key,
};

fn wait_for_window(
    runtime: &mut Runtime<WorkbenchState>,
    key: &str,
    probe: impl Fn(&Runtime<WorkbenchState>, &str) -> bool,
) -> bool {
    for _ in 0..1000 {
        let done = runtime
            .with_window(key, |window| {
                window.frame(FRAME_DT);
                probe(window, key)
            })
            .unwrap_or(false);
        if done {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    false
}

#[test]
fn invalid_frontmatter_remains_visible_in_both_document_views_and_projections() {
    for blocks in [3, 160] {
        for policy in [ProjectionPolicy::Reading, ProjectionPolicy::LiveWysiwyg] {
            for header in [
                "---\r\nname: [BROKEN\r\n---\r\n",
                "+++\nname = [BROKEN\n+++\n",
                "---\n- BROKEN\n---\n",
            ] {
                let md = format!("{header}\n{}", "记录 🙂\n\n".repeat(blocks));
                let mut rt = TestWorkbench::new()
                    .with_file("note.md", &md)
                    .enable_all_plugins()
                    .open_markdown("note.md")
                    .projection(policy)
                    .boot_strict((960., 710.), false);
                rt.place_caret(md.len());
                rt.settle();
                assert!(!rt.has_key("frontmatter-card"));
                assert!(
                    rt.has_text("BROKEN"),
                    "invisible raw header in {policy:?}, blocks={blocks}"
                );
            }
        }
    }
}

#[test]
fn compact_frontmatter_respects_reading_and_live_editing_and_updates_when_toggled() {
    let md = "+++\r\ntitle = '你好 🌧'\r\ndraft = true # 保留\r\n+++\r\n\r\n# 旅途\r\n";
    let mut rt = TestWorkbench::new()
        .with_file("note.md", md)
        .enable_all_plugins()
        .open_markdown("note.md")
        .projection(ProjectionPolicy::Reading)
        .boot_strict((720., 630.), false);
    let id = rt.active_doc();
    assert!(rt.has_key("frontmatter-card"));
    assert!(!rt.has_key("frontmatter-field-0"));
    rt.click_settle("frontmatter-header");
    assert!(rt.has_key("frontmatter-field-0"));
    assert!(rt.has_text("你好 🌧"));
    assert!(!rt.has_key("frontmatter-edit-source"));
    assert!(!rt.has_key("frontmatter-toggle-draft"));
    rt.with_tx(|s, _| {
        s.set_projection(ProjectionPolicy::LiveWysiwyg);
    });
    rt.place_caret(md.len());
    rt.settle();
    if !rt.has_key("frontmatter-field-0") {
        rt.click_settle("frontmatter-header");
    }
    assert!(rt.has_key("frontmatter-edit-source"));
    rt.click_settle("frontmatter-toggle-draft");
    assert_eq!(rt.doc_text(id), md.replace("true", "false"));
    rt.click_settle("frontmatter-edit-source");
    assert!(rt.element(EDITOR_KEY).focused);
    assert!(rt.has_text("draft = false"));
    assert!(!rt.has_key("frontmatter-card"));
    assert_eq!(rt.caret_head(id), 0);
}

#[test]
fn oversized_frontmatter_folds_the_entire_source_window_and_preserves_body() {
    let md = format!(
        "---\ncaption: {}\n---\n\n# 末行\n",
        "超长文件头".repeat(5000)
    );
    let mut rt = TestWorkbench::new()
        .with_file("note.md", &md)
        .enable_all_plugins()
        .open_markdown("note.md")
        .live()
        .boot_strict((960., 680.), true);
    rt.place_caret(md.len());
    rt.settle();
    assert!(rt.has_key("frontmatter-card"));
    assert!(!rt.has_text("超长文件头"));
    assert!(rt.has_text("末行"));
    crate::layout_audit::audit_runtime(&rt).assert_clean("large metadata disclosure");
}

#[test]
fn parsed_header_survives_only_edits_after_the_opening_block() {
    let md = "---\ntitle: 笔记\ndraft: true\n---\n\n# 初稿\n\n最后一段。\n";
    let mut rt = TestWorkbench::new()
        .with_file("note.md", md)
        .enable_all_plugins()
        .open_markdown("note.md")
        .live()
        .boot_strict((980., 680.), false);
    let id = rt.active_doc();
    let model = |rt: &TestRuntime| {
        let window = rt.main_win();
        let key = (id, window.active_pane_id(id).unwrap());
        window.snapshot_cache.borrow()[&key]
            .frontmatter
            .get()
            .unwrap()
            .clone()
            .unwrap()
    };
    rt.place_caret(md.len());
    let initial = model(&rt);
    rt.focus_editor();
    rt.press_key(Key::Text("次数".into()));
    rt.settle();
    assert!(Rc::ptr_eq(&initial, &model(&rt)));
    rt.click_settle("frontmatter-header");
    rt.click_settle("frontmatter-toggle-draft");
    let changed = model(&rt);
    assert!(!Rc::ptr_eq(&initial, &changed));
    assert_eq!(changed.draft, pica_editor::FrontmatterDraft::Ready);
}

#[test]
fn details_metadata_refreshes_when_the_summary_or_a_preceding_block_changes() {
    let md = "引言\n\n<details><summary>上课记录</summary>正文</details>\n\n末尾";
    let mut rt = TestWorkbench::new()
        .with_file("note.md", md)
        .enable_all_plugins()
        .open_markdown("note.md")
        .live()
        .boot_strict((980., 680.), false);
    let id = rt.active_doc();
    rt.place_caret(md.len());
    assert_eq!(
        cached_doc_meta(&rt, id).html_details_blocks[0].summary,
        "上课记录"
    );
    let prefix = "前置章节 🌧\n\n";
    rt.with_tx(|s, _| {
        s.select_buffer_range(BufferOffset::ZERO..BufferOffset::ZERO, false);
        assert!(s.insert_text(prefix));
    });
    let details = cached_doc_meta(&rt, id).html_details_blocks;
    assert_eq!(details[0].byte_range.start, prefix.len() + "引言\n\n".len());
    assert_eq!(details[0].start_block_index, 4);
    let start = BufferOffset::new(rt.active_text().find("上课记录").unwrap());
    rt.with_tx(|s, _| {
        s.select_buffer_range(start..start + "上课记录".len(), false);
        assert!(s.insert_text("实验记录"));
    });
    rt.place_caret(rt.active_text().len());
    assert_eq!(
        cached_doc_meta(&rt, id).html_details_blocks[0].summary,
        "实验记录"
    );
    assert!(rt.has_text("实验记录"));
}

fn open_settings(rt: &mut TestRuntime) {
    rt.press(crate::test_support::cmd_key('k'));
    rt.press_key(Key::Text("settings".to_owned()));
    rt.press_key(Key::Enter);
    rt.settle();
}

fn cached_doc_meta(rt: &TestRuntime, id: DocumentId) -> crate::state::CachedDocMetadata {
    let w = rt.main_win();
    let pid = w.active_pane_id(id).expect("active pane");
    w.snapshot_cache
        .borrow()
        .get(&(id, pid))
        .expect("snapshot cache entry")
        .doc_meta
        .borrow()
        .clone()
        .expect("populated doc_meta")
}

#[allow(clippy::too_many_arguments)]
fn call_leaf_display<'a>(
    leaf: &crate::document::LeafSnapshot,
    caret: Option<BufferOffset>,
    policy: ProjectionPolicy,
    selection: &Range<BufferOffset>,
    find: &[(Range<BufferOffset>, bool)],
    agent: &[Range<BufferOffset>],
    diagnostics: &[(
        usize,
        Range<BufferOffset>,
        DiagnosticSeverity,
        &'static str,
        String,
    )],
    custom: Option<(&'a CompiledSyntaxRules, &'a [Range<usize>])>,
    preedit: Option<&'a str>,
    theme: WorkbenchTheme,
    sheet: &crate::layout_engine::DocumentStyleSheet,
) -> LeafDisplay {
    let mut search = pica_editor::FindState::new();
    let revision = pica_buffer::Revision::new(1);
    let mut ranges: Vec<_> = find.iter().map(|(r, _)| r.clone()).collect();
    ranges.sort_by_key(|r| r.start);
    search.publish(ranges, revision);
    if let Some((range, _)) = find.iter().find(|(_, a)| *a) {
        search.select_next(range.start);
    }
    leaf_display(
        leaf,
        caret,
        policy,
        selection,
        &search.highlights(revision),
        agent,
        &[],
        diagnostics,
        &[],
        None,
        Vec::new(),
        Vec::new(),
        Vec::new(),
        None,
        custom,
        None,
        preedit.map(crate::input_modality::PreeditDisplay::plain),
        theme,
        sheet,
    )
}

#[test]
fn empty_workspace_invites_writing() {
    let rt = TestWorkbench::new().boot_view((900.0, 650.0), true);
    assert!(!rt.has_key("app-header"));
    assert!(rt.has_key(crate::window::TITLEBAR_SIDEBAR_KEY));
    assert_eq!(
        rt.element("empty-title").text.as_deref(),
        Some("A clear page, when you’re ready")
    );
    assert_eq!(
        rt.element("empty-message").text.as_deref(),
        Some("Open a Markdown document from the workspace to start writing.")
    );
}

#[test]
fn semantic_tabs_switch_and_close_with_pointer_events_preserving_unicode() {
    let (temp, state, ids) = TestWorkbench::new()
        .with_files(&[
            ("第一篇.md", "# 第一篇\r\n\r\n你好，Rune！🦀🙂\r\n"),
            ("nested/second.markdown", "# Second\n\nNested 中文 🙂\n"),
        ])
        .open_markdown("第一篇.md")
        .open_markdown("nested/second.markdown")
        .into_state_and_ids();
    let [first, second] = ids[..] else {
        unreachable!()
    };
    let mut rt = TestRuntime::boot_app(Some(temp), state, (900.0, 650.0), true, false);
    assert_eq!(rt.element(&tab_key(second)).role, "tab");
    assert_eq!(
        rt.element(&close_key(second)).label.as_deref(),
        Some("Close nested/second.markdown")
    );
    assert!(rt.has_key(&block_key_for_window(rt.main_win(), second, 0)));
    assert!(rt.element(EDITOR_KEY).focusable);

    rt.click(&tab_key(first));
    assert_eq!(rt.state.active_document(), Some(first));
    assert!(rt.element(EDITOR_KEY).focused);
    assert!(rt.has_key(&block_key_for_window(rt.main_win(), first, 0)));
    let removed = block_key_for_window(rt.main_win(), second, 0);
    assert!(rt.find(&removed).is_none());
    assert!(
        rt.elements()
            .iter()
            .filter(|el| el.key.as_deref() == Some(removed.as_str()))
            .all(|el| el.exiting && el.inert)
    );
    rt.settle();
    assert!(!rt.has_key(&removed));

    rt.click(&close_key(first));
    assert_eq!(rt.state.active_document(), Some(second));
    rt.settle();
    assert!(!rt.has_key(&tab_key(first)));
    assert_eq!(rt.doc_text(second), "# Second\n\nNested 中文 🙂\n");
    rt.click(&close_key(second));
    assert_eq!(rt.state.active_document(), None);
    assert_eq!(
        rt.element("empty-title").text.as_deref(),
        Some("A clear page, when you’re ready")
    );
}

#[test]
fn command_palette_shortcut_filters_and_executes_in_the_originating_window() {
    let mut rt = TestWorkbench::new()
        .with_file("note.md", "first 中文🙂")
        .open_markdown("note.md")
        .boot((900.0, 650.0), true);
    let id = rt.active_doc();
    rt.press(cmd_shift_key('p'));
    assert!(rt.has_key(crate::commands::PALETTE_KEY));
    assert!(rt.element(crate::commands::QUERY_KEY).focused);

    rt.press_key(Key::Text("实时".to_owned()));
    rt.press_key(Key::Enter);
    rt.settle();
    assert_eq!(rt.state.projection(), Some(ProjectionPolicy::LiveWysiwyg));
    assert_eq!(rt.doc_text(id), "first 中文🙂");
}

#[test]
fn palette_quit_command_checks_shared_dirty_windows_before_quitting() {
    let mut rt = TestWorkbench::new()
        .with_file("note.md", "before")
        .auto_save(pica_settings::AutoSaveMode::Off)
        .open_markdown("note.md")
        .boot((900.0, 650.0), true);
    rt.state.insert_text("draft ");
    rt.press(crate::test_support::cmd_key('k'));
    rt.press_key(Key::Text("退出".to_owned()));
    rt.click_settle(&crate::commands::row_key(crate::commands::CommandId::Quit));
    assert!(!rt.quitted());
    assert!(rt.state.is_dirty());
    assert_eq!(
        rt.element("status-message").text.as_deref(),
        Some("Save unsaved changes in note.md before closing this window.")
    );
    assert_eq!(rt.shell_request, None);
    assert!(rt.has_key("unsaved-prompt-cancel"));
    rt.click_frame("unsaved-prompt-cancel");

    rt.state.save_active().unwrap();
    rt.press(crate::test_support::cmd_key('k'));
    rt.press_key(Key::Text("退出".to_owned()));
    rt.click_settle(&crate::commands::row_key(crate::commands::CommandId::Quit));
    assert_eq!(rt.shell_request, Some(rune::el::Shell::Quit));
}

#[test]
fn live_projection_control_uses_the_pica_projection() {
    let mut rt = TestWorkbench::new()
        .with_file("live.md", "before *强调🙂* after")
        .open_markdown("live.md")
        .boot_view((900.0, 650.0), true);
    assert_eq!(rt.state.projection(), Some(ProjectionPolicy::RawSource));
    rt.click_frame("projection-control");
    rt.click("projection-live");
    assert_eq!(rt.state.projection(), Some(ProjectionPolicy::LiveWysiwyg));
    assert_eq!(
        rt.element("projection-control").label.as_deref(),
        Some("Live preview, selected")
    );
    assert!(rt.has_key(EDITOR_CARET));
}

#[test]
fn selection_search_starts_with_literal_text_and_keeps_the_document_intact() {
    let md = "# 探索率\n\n实验 02 将 ε 从 0.2 调成 0.1。\n";
    let mut rt = TestWorkbench::new()
        .with_files(&[("记录.md", md), ("课程/第四讲.md", "# 探索\n\n0.2 与 0x2")])
        .open_markdown("记录.md")
        .boot((900.0, 650.0), true);
    let id = rt.active_doc();
    let start = md.find("0.2").unwrap();
    rt.select_range(start..start + 3);
    rt.main_win_mut().search_host.search_mut().toggle_regex();
    rt.press(crate::test_support::cmd_key('k'));
    rt.press_key(Key::Text("workspace".to_owned()));
    rt.press_key(Key::Enter);
    rt.settle();
    let search = rt.main_win().search_host.search();
    assert_eq!(search.query(), "0.2");
    assert!(!search.options().regex);
    assert!(rt.settle_until(3_000, 2, |r| {
        live_element(r, crate::workspace_search::SEARCH_STATUS_KEY)
            .text
            .as_deref()
            == Some("2 matches in 2 files")
    }));
    assert_eq!(rt.doc_text(id), md);
}

#[test]
fn selection_actions_share_shortcuts_and_respect_read_only_mode() {
    let mut rt = TestWorkbench::new()
        .with_file("note.md", "探索率与奖励")
        .open_markdown("note.md")
        .boot((1240.0, 800.0), true);
    let id = rt.active_doc();
    assert!(!rt.has_key("selection-actions"));
    rt.select_range(0.."探索率".len());
    rt.settle();
    rt.click_frame("selection-bold");
    assert_eq!(rt.doc_text(id), "**探索率**与奖励");
    rt.press_cmd('z');
    assert_eq!(rt.doc_text(id), "探索率与奖励");
    rt.click_frame("projection-control");
    rt.click_frame("projection-reading");
    rt.select_range(0.."探索率".len());
    rt.settle();
    assert!(!rt.has_key("selection-bold"));
    assert!(rt.has_key("selection-comment"));
    rt.click_frame("selection-search");
    assert_eq!(rt.main_win().search_host.search().query(), "探索率");
    rt.select_range("探索率与".len().."探索率与奖励".len());
    rt.key(crate::test_support::shortcut_shift_key('f'));
    rt.settle();
    assert_eq!(rt.main_win().search_host.search().query(), "奖励");
    assert_eq!(rt.doc_text(id), "探索率与奖励");
}

#[test]
fn single_file_statistics_never_scan_sibling_notes() {
    let mut rt = TestWorkbench::new()
        .with_files(&[("one.md", "# Only this note"), ("private.md", "# Private")])
        .open_markdown("one.md")
        .boot((1100.0, 700.0), true);
    rt.main_win_mut().sub.session_mode = crate::workbench_host::WindowSessionMode::SingleFile {
        file_rel: "one.md".into(),
    };
    rt.click_frame("status-word-count");
    rt.settle();
    assert!(rt.has_key("stats-active-doc-card"));
    assert!(rt.has_key("stats-unavailable"));
    assert!(!rt.has_key("settings-save"));
    assert!(!rt.has_key("stats-refresh-btn"));
    let scanner = &rt.main_win().sub.workspace_stats;
    assert!(!scanner.is_scanning() && scanner.latest().is_none());
}

#[test]
fn settings_search_matches_terms_across_languages_in_one_section() {
    use crate::settings_sections::SettingsSection;
    assert!(SettingsSection::Statistics.matches_query("  STORAGE  字数 "));
    assert!(SettingsSection::Editor.matches_query("只读 Markdown"));
    assert!(!SettingsSection::Statistics.matches_query("storage 语法"));
}

#[test]
fn palette_workspace_search_opens_the_panel_and_results_jump_to_the_hit() {
    let mut rt = TestWorkbench::new()
        .with_files(&[
            ("第一篇.md", "# 第一篇\r\n\r\n你好 RUNE🙂\r\n"),
            ("nested/second.md", "# Second\r\n\r\nRUNE elsewhere\r\n"),
        ])
        .open_markdown("第一篇.md")
        .boot((900.0, 650.0), true);
    let first = rt.active_doc();

    rt.press(crate::test_support::cmd_key('k'));
    rt.press_key(Key::Text("workspace".to_owned()));
    rt.press_key(Key::Enter);
    rt.settle();
    assert!(rt.main_win().search_open);
    assert!(rt.has_key(crate::workspace_search::SEARCH_KEY));
    assert!(
        rt.element(crate::workspace_search::SEARCH_FIELD_KEY)
            .focused
    );

    rt.click_settle(crate::workspace_search::SEARCH_CASE_KEY);
    assert!(
        rt.element(crate::workspace_search::SEARCH_FIELD_KEY)
            .focused
    );
    rt.key(Key::Text("RUNE".to_owned()).into());
    assert_eq!(rt.doc_text(first), "# 第一篇\r\n\r\n你好 RUNE🙂\r\n");
    assert!(
        rt.settle_until(3_000, 2, |r| {
            live_element(r, crate::workspace_search::SEARCH_STATUS_KEY)
                .text
                .as_deref()
                == Some("2 matches in 2 files")
        }),
        "search results did not publish"
    );

    let hit_key = rt
        .find_key_prefix("search-hit-")
        .expect("rendered search hit");
    rt.click_frame(&hit_key);
    let active = rt.active_doc();
    assert_ne!(active, first);
    assert_eq!(
        rt.state
            .document_path(active)
            .map(pica_workspace::WorkspacePath::as_str),
        Some("nested/second.md")
    );
    assert_eq!(rt.state.selected_text().as_deref(), Some("RUNE"));
    assert!(rt.element(EDITOR_KEY).focused);
}

#[test]
fn outline_tracks_the_active_document_and_jumps_to_heading_targets() {
    let mut rt = TestWorkbench::new()
        .with_file("outline.md", "# 标题 🙂\r\n\r\n## 计划\r\n\r\n正文\r\n")
        .open_markdown("outline.md")
        .boot((900.0, 650.0), true);
    let id = rt.active_doc();
    rt.click_settle("desk-outline");
    assert!(
        rt.settle_until(3_000, 2, |r| {
            has_live_key(r, &crate::workspace_search::outline_entry_key(0))
        }),
        "outline entries did not publish"
    );
    assert_eq!(
        rt.element(crate::workspace_search::OUTLINE_COUNT_KEY)
            .text
            .as_deref(),
        Some("2")
    );

    rt.click_frame(&crate::workspace_search::outline_entry_key(1));
    let sel = rt.primary_selection(id);
    assert!(sel.is_empty());
    assert!(
        rt.doc_text(id)
            .get(sel.head.get()..)
            .is_some_and(|rest| rest.starts_with("计划"))
    );
    assert!(rt.element(EDITOR_KEY).focused);
}

#[test]
fn escape_closes_workspace_search_and_returns_focus_to_the_editor() {
    let mut rt = TestWorkbench::new()
        .with_file("note.md", "alpha RUNE\n")
        .open_markdown("note.md")
        .boot((900.0, 650.0), true);
    rt.press(crate::test_support::cmd_key('k'));
    rt.press_key(Key::Text("workspace".to_owned()));
    rt.press_key(Key::Enter);
    rt.settle();
    assert!(
        rt.element(crate::workspace_search::SEARCH_FIELD_KEY)
            .focused
    );

    rt.press_key(Key::Escape);
    assert!(!rt.main_win().search_open);
    assert!(rt.element(EDITOR_KEY).focused);
    rt.settle();
    assert!(!rt.has_key(crate::workspace_search::SEARCH_KEY));
}

#[test]
fn workspace_search_runs_per_window_over_the_shared_workspace() {
    let mut rt = TestWorkbench::new()
        .with_files(&[
            ("第一篇.md", "# 第一篇\r\n\r\n你好 RUNE🙂\r\n"),
            ("second.md", "second\r\n"),
        ])
        .open_markdown("第一篇.md")
        .boot((900.0, 650.0), true);
    let first = rt.active_doc();
    rt.open_navigation();
    rt.click_frame(crate::window::NEW_WINDOW_KEY);
    let key = "workspace-1".to_owned();
    rt.with_window(&key, |window| {
        window.click(crate::window::COMMANDS_KEY);
        window.frame(FRAME_DT);
        window.key(Key::Text("workspace".to_owned()).into());
        window.frame(FRAME_DT);
        window.key(KeyEvent::from(Key::Enter));
        window.frame(FRAME_DT);
        assert!(window.state.view(Some(&key)).unwrap().window.search_open);
        window.key(Key::Text("RUNE".to_owned()).into());
    });
    assert!(!rt.main_win().search_open);

    assert!(
        wait_for_window(&mut rt, &key, |window, key| {
            window
                .state
                .view(Some(key))
                .unwrap()
                .window
                .search_host
                .search()
                .phase()
                == &crate::workspace_search::SearchPhase::Ready { hits: 1, files: 1 }
        }),
        "the secondary window's search did not publish"
    );
    assert_eq!(
        rt.main_win().search_host.search().phase(),
        &crate::workspace_search::SearchPhase::Idle
    );
    assert_eq!(rt.state.active_document(), Some(first));
}

#[test]
fn palette_settings_opens_the_page_and_escape_closes_it() {
    let mut rt = TestWorkbench::new()
        .with_file("note.md", "# Note\n\nbody\n")
        .open_markdown("note.md")
        .boot((900.0, 650.0), false);
    let id = rt.active_doc();
    open_settings(&mut rt);
    assert!(rt.main_win().settings_panel.is_open());
    assert!(rt.has_key(crate::settings::PANEL_KEY));
    assert!(
        rt.find(&block_key_for_window(rt.main_win(), id, 0))
            .is_none()
    );

    rt.click_settle(crate::settings::THEME_DARK_KEY);
    assert!(rt.element(crate::settings::THEME_DARK_KEY).focused);
    rt.press_key(Key::Escape);
    assert!(!rt.main_win().settings_panel.is_open());
    assert!(rt.element(EDITOR_KEY).focused);
    rt.settle();
    assert!(!rt.has_key(crate::settings::PANEL_KEY));
    assert!(rt.has_key(&block_key_for_window(rt.main_win(), id, 0)));
    assert_eq!(
        rt.element("workbench").fill,
        crate::theme::WorkbenchTheme::new(true).canvas
    );
}

#[test]
fn settings_commands_and_escape_stay_in_the_active_tab() {
    use crate::test_support::platform_primary_mods;
    let mut rt = TestWorkbench::new()
        .with_file("note.md", "# Original")
        .open_markdown("note.md")
        .boot_strict((960.0, 720.0), false);
    let id = rt.active_doc();
    let command = |c| KeyEvent {
        key: Key::Command(c),
        mods: platform_primary_mods(),
    };
    rt.press(command(','));
    rt.settle();
    assert!(rt.element("settings-search").focused);
    rt.press_key(Key::Text("mermaid".into()));
    rt.settle();
    assert!(rt.has_key("settings-plugin-card-mermaid"));
    rt.press_key(Key::Escape);
    rt.settle();
    assert!(rt.has_key("settings-nav-appearance"));
    assert!(rt.element("settings-search").focused);
    rt.click_settle("settings-nav-appearance");
    rt.click_settle(crate::settings::THEME_DARK_KEY);
    rt.press(command('s'));
    rt.settle();
    assert!(!rt.has_key("settings-save"));
    assert_eq!(
        rt.state
            .settings_session()
            .borrow()
            .settings()
            .appearance
            .theme,
        pica_settings::ThemeSetting::Dark
    );
    rt.press(command('f'));
    rt.settle();
    assert!(rt.element("settings-search").focused);
    rt.press_key(Key::Text("statistics".into()));
    rt.settle();
    assert!(rt.has_key("stats-active-doc-card"));
    rt.click_settle("settings-clear-search");
    assert!(rt.element("settings-search").focused);
    rt.click_settle("settings-nav-keybindings");
    // The catalog can extend below the fold. Locate the action just as a
    // keyboard user would, and keep it visible through unbind / reset.
    rt.press(command('f'));
    rt.press_key(Key::Text("format document".into()));
    rt.settle();
    assert!(!rt.has_key("settings-kb-row-editor.find"));
    assert!(!rt.has_key("settings-kb-reset-editor.format_document"));
    rt.click_settle("settings-kb-unbind-editor.format_document");
    assert!(rt.has_key("settings-kb-reset-editor.format_document"));
    rt.click_settle("settings-kb-reset-editor.format_document");
    assert!(rt.has_key("settings-kb-unbind-editor.format_document"));
    rt.click_settle("settings-clear-search");
    rt.with_tx(|_, tx| tx.scroll_into_view("settings-kb-rec-editor.format_document"));
    rt.settle();
    rt.click_settle("settings-kb-rec-editor.format_document");
    assert!(rt.main_win().settings_panel.is_recording_shortcut());
    rt.click_settle("settings-nav-files");
    assert!(!rt.main_win().settings_panel.is_recording_shortcut());
    assert!(!rt.has_key("settings-close"));
    rt.click_settle("close-surface-tab-page:settings");
    assert!(rt.element(EDITOR_KEY).focused);
    assert_eq!(
        rt.main_win().sub.dock.active_tab(),
        Some(&crate::dock::PaneTab::Document(id))
    );
    rt.press(command(','));
    rt.settle();
    rt.with_tx(|s, _| {
        let panel = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().settings_panel;
        panel.set_auto_save_mode(pica_settings::AutoSaveMode::AfterDelay);
        panel
            .core_form_mut()
            .auto_save_delay
            .edit_mut()
            .replace_text("1.5");
    });
    rt.press(command('w'));
    rt.settle();
    assert!(rt.element("settings-autosave-delay-ms/value/input").focused);
    rt.click_settle("settings-cancel");
    rt.press(command('w'));
    rt.settle();
    assert!(rt.element(EDITOR_KEY).focused);
    assert_eq!(rt.doc_text(id), "# Original");
}

#[test]
fn settings_preview_repaints_every_surface_and_save_persists() {
    let wb = TestWorkbench::new().with_file("note.md", "# Note\n\nbody\n");
    let settings_path = wb.root().parent().unwrap().join("settings.json");
    let mut rt = wb
        .with_settings_path(settings_path.clone())
        .open_markdown("note.md")
        .boot((900.0, 650.0), false);
    open_settings(&mut rt);
    assert_eq!(
        rt.element("workbench").fill,
        crate::theme::WorkbenchTheme::new(false).canvas
    );

    rt.click_settle(crate::settings::THEME_DARK_KEY);
    assert_eq!(
        rt.element("workbench").fill,
        crate::theme::WorkbenchTheme::new(true).canvas
    );
    assert_eq!(
        rt.element(crate::settings::PANEL_KEY).fill,
        crate::theme::WorkbenchTheme::new(true).canvas
    );
    assert!(
        !settings_path.exists(),
        "a preview never writes the settings file"
    );

    rt.click_settle(crate::settings::CANCEL_KEY);
    assert_eq!(
        rt.element("workbench").fill,
        crate::theme::WorkbenchTheme::new(false).canvas
    );

    rt.click_settle(crate::settings::THEME_DARK_KEY);
    rt.click_settle(crate::settings::SAVE_KEY);
    assert_eq!(
        rt.element("workbench").fill,
        crate::theme::WorkbenchTheme::new(true).canvas
    );
    let committed = crate::settings::session_at(&settings_path)
        .borrow()
        .settings()
        .clone();
    assert_eq!(
        committed.appearance.theme,
        pica_settings::ThemeSetting::Dark
    );
}

#[test]
fn settings_preview_is_shared_and_noted_in_the_other_window() {
    let mut rt = TestWorkbench::new()
        .with_file("note.md", "# Note\n\nbody\n")
        .open_markdown("note.md")
        .boot((900.0, 650.0), false);
    open_settings(&mut rt);
    rt.click_frame(crate::settings::THEME_DARK_KEY);

    rt.open_navigation();
    rt.click_frame(crate::window::NEW_WINDOW_KEY);
    let key = "workspace-1".to_owned();
    rt.with_window(&key, |window| {
        window.click(crate::window::COMMANDS_KEY);
        window.frame(FRAME_DT);
        window.key(Key::Text("settings".to_owned()).into());
        window.frame(FRAME_DT);
        window.key(KeyEvent::from(Key::Enter));
        window.settle_all();
        window.frame(FRAME_DT);
        assert_eq!(
            live_element(window, crate::settings::PANEL_KEY).fill,
            crate::theme::WorkbenchTheme::new(true).canvas
        );
        assert_eq!(
            live_element(window, crate::settings::PREVIEW_NOTE_KEY)
                .text
                .as_deref(),
            Some("Another window is previewing unsaved settings. Save here to replace it.")
        );
    });

    rt.main_win_mut().settings_panel.reload();
    let mut light = false;
    rt.with_window(&key, |window| {
        window.frame(FRAME_DT);
        window.settle_all();
        window.frame(FRAME_DT);
        light = live_element(window, crate::settings::PANEL_KEY).fill
            == crate::theme::WorkbenchTheme::new(false).canvas;
    });
    assert!(light, "releasing the owner's preview repaints the page");
}

#[test]
fn titlebar_clears_macos_traffic_lights_and_collapses_in_fullscreen() {
    let mut rt = TestWorkbench::new().boot_view((900.0, 650.0), true);
    let mut mac_insets = rune::ChromeInsets::default();
    mac_insets.height = crate::window::TITLEBAR_HEIGHT;
    mac_insets.leading = 78.0;
    rt.set_chrome_insets(mac_insets);
    rt.step();
    rt.settle();
    assert!(rt.element_rect(crate::window::TITLEBAR_SIDEBAR_KEY)[0] >= 78.0);

    rt.set_chrome_insets(rune::ChromeInsets::default());
    rt.step();
    rt.settle();
    assert!(rt.element_rect(crate::window::TITLEBAR_SIDEBAR_KEY)[0] < 24.0);
}

#[test]
fn titlebar_keeps_full_height_when_macos_fullscreen_top_inset_reveals() {
    let mut rt = TestWorkbench::new()
        .with_file("note.md", "# Note\n")
        .open_markdown("note.md")
        .boot_view((900.0, 650.0), true);

    let mut fs_revealed = rune::ChromeInsets::default();
    fs_revealed.height = crate::window::TITLEBAR_HEIGHT;
    fs_revealed.top = 28.0;
    rt.set_chrome_insets(fs_revealed);
    rt.step();
    rt.settle();

    let bar = rt.element_rect("workspace-titlebar");
    let expected_h = crate::window::TITLEBAR_HEIGHT + 28.0;
    assert!((bar[3] - expected_h).abs() <= 0.5);
    for key in [
        crate::window::TITLEBAR_SIDEBAR_KEY,
        crate::window::INSPECTOR_TOGGLE_KEY,
    ] {
        let r = rt.element_rect(key);
        assert!(r[1] >= 28.0 && r[3] >= 24.0 && r[1] + r[3] <= bar[1] + bar[3] + 0.5);
    }

    let mut fs_hidden = rune::ChromeInsets::default();
    fs_hidden.height = crate::window::TITLEBAR_HEIGHT;
    rt.set_chrome_insets(fs_hidden);
    rt.step();
    rt.settle();
    assert!(
        (rt.element_rect("workspace-titlebar")[3] - crate::window::TITLEBAR_HEIGHT).abs() <= 0.5
    );
}

#[test]
fn caret_blink_and_movement_never_jitter_text_layout() {
    let mut rt = TestWorkbench::new()
        .with_file(
            "jitter.md",
            "第一段包含中文和 English 混合排版内容，用于验证光标闪烁与移动不会引起文字抖动。\n\n第二段位置必须完全稳定。\n",
        )
        .open_markdown("jitter.md")
        .boot_view((900.0, 650.0), true);
    rt.step();
    rt.settle();

    let leaves: Vec<(String, [f32; 4])> = rt
        .elements()
        .into_iter()
        .filter_map(|el| {
            let key = el.key?;
            key.starts_with("leaf-").then_some((key, el.rect))
        })
        .collect();
    assert!(leaves.len() >= 2);
    let (first_leaf_key, first_rect_on) = leaves[0].clone();
    let (second_leaf_key, second_rect_on) = leaves[1].clone();
    let caret_on = rt.element(EDITOR_CARET);
    assert!(
        (caret_on.rect[2] - 2.6).abs() < 0.05,
        "expected thickened default caret width ~2.6pt, got {}",
        caret_on.rect[2]
    );
    assert!(caret_on.rect[3] >= 16.0);
    assert_ne!(caret_on.fill, Color::TRANSPARENT);

    // Blink off: leaf geometry and caret box stay identical.
    rt.main_win_mut().caret_blink_visible = false;
    rt.invalidate();
    rt.settle();
    assert_eq!(rt.element_rect(&first_leaf_key), first_rect_on);
    assert_eq!(rt.element_rect(&second_leaf_key), second_rect_on);
    let caret_off = rt.element(EDITOR_CARET);
    assert_eq!(caret_off.rect, caret_on.rect);
    if !rune::is_headless() {
        assert_eq!(caret_off.fill, Color::TRANSPARENT);
    }

    // Move caret into paragraph: leaf bounds stay bit-for-bit identical.
    rt.main_win_mut().caret_blink_visible = true;
    rt.click(EDITOR_KEY);
    for _ in 0..3 {
        rt.key(KeyEvent::from(Key::Right));
    }
    rt.step();
    assert!(rt.element_rect(EDITOR_CARET)[0] > caret_on.rect[0]);
    assert_eq!(rt.element_rect(&first_leaf_key), first_rect_on);
    assert_eq!(rt.element_rect(&second_leaf_key), second_rect_on);

    // Unfocus editor: omits caret without altering paragraph metrics.
    rt.main_win_mut().editor_focused = false;
    rt.invalidate();
    rt.settle();
    assert!(rt.find(EDITOR_CARET).is_none());
    assert_eq!(rt.element_rect(&first_leaf_key), first_rect_on);
    assert_eq!(rt.element_rect(&second_leaf_key), second_rect_on);
}

#[test]
fn open_folder_command_requests_folder_dialog_and_switches_workspace() {
    let mut rt = TestWorkbench::new().boot_view((900.0, 650.0), true);
    let temp_b = tempfile::tempdir().unwrap();
    let root_b = temp_b.path().join("other_workspace");
    fs::create_dir(&root_b).unwrap();
    fs::write(root_b.join("picked.md"), "# Picked\n").unwrap();

    rt.with_tx(|s, tx| {
        crate::workbench_host::dispatch_command_effect(
            s,
            MAIN_WINDOW_KEY,
            crate::commands::CommandEffect::OpenFolder,
            tx,
        );
    });
    assert_eq!(
        rt.file_dialog().expect("folder picker").0,
        rune::FileDialogKind::Folder
    );

    rt.resolve_file_dialog(Some(root_b.clone())).unwrap();
    rt.step();
    rt.settle();
    assert_eq!(
        rt.state.workspace.root(),
        fs::canonicalize(&root_b).unwrap().as_path()
    );
    assert!(
        rt.main_win()
            .sub
            .files_panel
            .rows()
            .iter()
            .any(|r| r.entry.path.as_str() == "picked.md")
    );
}

#[test]
fn caret_blink_uses_live_fill_without_dirtying_poll_and_keys_inline_slot() {
    let mut rt = TestWorkbench::new()
        .with_file("blink.md", "正文包含公式 $x + y$ 和中文。\n")
        .open_markdown("blink.md")
        .boot_view((900.0, 650.0), true);
    rt.poll = Some(crate::state::poll);
    rt.settle();

    assert!(rt.has_key("editor-caret-slot"));
    assert!(rt.has_key(EDITOR_CARET));

    for _ in 0..40 {
        rt.frame(0.56);
    }
    assert!(rt.main_win().caret_onscreen.get());

    rt.frame(45.0);
    assert!(rt.main_win().caret_blink_visible);
    assert_ne!(rt.main_win().caret_fill.get(), Color::TRANSPARENT);
}

#[test]
fn virtualized_large_doc_uses_scrollbar_keys_sidebar_and_keeps_wide_tables_non_overlapping() {
    let mut md = String::from(
        "# ABI Reference\n\n| A | B | C | D | E | F |\n| --- | --- | --- | --- | --- | --- |\n| `0x00007fffffffe000` | `%rdi` | `%rsi` | `%rdx` | `%rcx` | Long ABI register description |\n\n",
    );
    for i in 0..80 {
        md.push_str(&format!(
            "## Section {i}\n\nParagraph {i} with inline code `%rsp` and math $x_{i} + 1$.\n\n"
        ));
    }
    let mut rt = TestWorkbench::new()
        .with_file("large-abi.md", &md)
        .open_markdown("large-abi.md")
        .boot_view((1280.0, 800.0), false);

    rt.open_navigation();
    for key in [
        "document-scroll",
        "document-scrollbar",
        "document-title",
        "projection-control",
        "document-virtual-blocks",
        "workspace-main",
        "navigation-column",
    ] {
        assert!(rt.has_key(key), "missing `{key}`");
    }

    rt.click_frame("activity-files");
    assert!(rt.has_key("navigation-column-collapsed"));
    assert!(rt.has_key("workspace-main"));

    rt.click_frame("projection-control");
    rt.click_frame("projection-live");
    let c0_key = rt.find_key_suffix("-r1-c0").expect("row 1 col 0");
    let c1_key = rt.find_key_suffix("-r1-c1").expect("row 1 col 1");
    let c0 = rt.element_rect(&c0_key);
    let c1 = rt.element_rect(&c1_key);
    assert!(
        c0[0] + c0[2] <= c1[0] + 0.5,
        "table columns overlapped: c0={c0:?}, c1={c1:?}"
    );
}

#[test]
fn document_vertical_scrollbar_always_visible_on_overflow_hidden_on_short_and_preserves_selection()
{
    let mut long_md = String::from("# Long Document\n\n");
    for i in 0..80 {
        long_md.push_str(&format!(
            "Paragraph {i}: scrollable content line for vertical scrollbar verification.\n\n"
        ));
    }

    // 1. Long doc: visible scrollbar thumb at rest (no hover, no scroll) across Source, Live, Read-Only.
    for dark in [true, false] {
        let mut rt = TestWorkbench::new()
            .with_files(&[
                ("long.md", long_md.as_str()),
                ("short.md", "# Short\n\nOne short line.\n"),
            ])
            .open_markdown("long.md")
            .live()
            .boot_strict((1100.0, 680.0), dark);

        let doc_id = rt.active_doc();
        for proj in [
            pica_editor::ProjectionPolicy::LiveWysiwyg,
            pica_editor::ProjectionPolicy::RawSource,
            pica_editor::ProjectionPolicy::Reading,
        ] {
            rt.with_tx(|s, _| {
                s.set_projection(proj);
            });
            rt.frame(1.2);
            rt.frame(0.1);

            let vp = rt.element_rect("document-scroll");
            let els = rt.elements();
            let thumb = els
                .iter()
                .find(|e| {
                    !e.exiting
                        && e.key.as_deref() == Some("thumb")
                        && e.path.contains("document-scrollbar")
                })
                .unwrap_or_else(|| {
                    panic!("expected visible scrollbar thumb at rest for {proj:?} dark={dark}")
                });
            assert!(
                thumb.opacity > 0.5,
                "scrollbar thumb must remain visible at rest (opacity={}, proj={proj:?}, dark={dark})",
                thumb.opacity
            );
            assert!(
                thumb.rect[2] >= 4.0 && thumb.rect[3] >= 24.0,
                "scrollbar thumb geometry must be non-zero: {:?}",
                thumb.rect
            );
            assert!(
                thumb.rect[0] >= vp[0] + vp[2] - 24.0
                    && thumb.rect[0] + thumb.rect[2] <= vp[0] + vp[2] + 2.0,
                "scrollbar thumb {:?} must sit at right edge of document-scroll {:?}",
                thumb.rect,
                vp
            );
        }

        // 2. Clicking the scrollbar track scrolls the viewport without moving text selection.
        rt.with_tx(|s, _| {
            s.set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
        });
        rt.focus_editor();
        rt.place_caret(5);
        let sel_before = rt.primary_selection(doc_id);
        let scroll_before = rt.main_win().editor_scroll_y.get();
        let vp = rt.element_rect("document-scroll");
        let track_x = vp[0] + vp[2] - 5.0;
        let track_y = vp[1] + vp[3] * 0.75;
        rt.pointer_move(track_x, track_y);
        rt.pointer_down(track_x, track_y);
        rt.pointer_up(track_x, track_y);
        rt.frame(0.05);
        rt.frame(0.05);
        assert!(
            rt.main_win().editor_scroll_y.get() > scroll_before + 10.0,
            "clicking scrollbar track must scroll document down (before={scroll_before}, after={})",
            rt.main_win().editor_scroll_y.get()
        );
        assert_eq!(
            rt.primary_selection(doc_id),
            sel_before,
            "scrollbar track click must not move text selection"
        );

        // 3. Short document fitting within one screen hides the thumb.
        rt.with_tx(|s, tx| {
            crate::workbench_host::open_workspace_path(
                s,
                crate::state::MAIN_WINDOW_KEY,
                "short.md",
                false,
                tx,
            )
            .expect("open short.md");
        });
        rt.frame(0.2);
        rt.frame(0.2);
        let short_thumb_visible = rt.elements().iter().any(|e| {
            !e.exiting
                && e.key.as_deref() == Some("thumb")
                && e.path.contains("document-scrollbar")
                && e.opacity > 0.05
                && e.rect[3] > 1.0
        });
        assert!(
            !short_thumb_visible,
            "short non-overflowing document must hide the vertical scrollbar thumb"
        );
    }
}

#[test]
fn issue_540_save_keeps_sidebar_rows_document_viewport_and_autosave_toasts_stable() {
    let mut long_body = String::from("# 第二节\n\n");
    for i in 0..45 {
        long_body.push_str(&format!(
            "第 {i} 段正文内容，用于测试保存时双行文件列表与正文视口稳定性。\n\n"
        ));
    }
    let mut rt = TestWorkbench::new()
        .with_files(&[
            ("01.md", "# 第一节\n\n开篇内容。\n"),
            ("02.md", &long_body),
            ("03.md", "# 第三节\n\n结尾内容。\n"),
        ])
        .open_markdown("02.md")
        .live()
        .boot_strict((1200.0, 760.0), false);
    rt.open_navigation();
    rt.frame(0.1);

    let p2 = rt.state.workspace.resolve("02.md").unwrap();
    let p3 = rt.state.workspace.resolve("03.md").unwrap();
    let row2_key = crate::files_panel::row_key(&p2);
    let row3_key = crate::files_panel::row_key(&p3);
    assert_eq!(
        rt.main_win().sub.files_panel.cached_note_title("02.md"),
        Some("第二节")
    );

    // Scroll document to middle, record baseline sidebar row heights & Y positions.
    let doc_id = rt.active_doc();
    let rev_before = rt.state.workspace.document(doc_id).unwrap().revision();
    let r2_before = rt.element_rect(&row2_key);
    let r3_before = rt.element_rect(&row3_key);
    assert!(
        (r2_before[3] - 25.0).abs() <= 0.5,
        "expected single-line tree row for 02.md, got height {}",
        r2_before[3]
    );

    // Edit body (keep title unchanged), verify row geometry stays identical while dirty.
    rt.focus_editor();
    let edit_pos = long_body.find("第 2 段").unwrap();
    rt.place_caret(edit_pos);
    rt.press_key(rune::Key::Text("改".to_owned()));
    rt.frame(0.05);
    let r2_dirty = rt.element_rect(&row2_key);
    let r3_dirty = rt.element_rect(&row3_key);
    assert!(
        (r2_dirty[3] - r2_before[3]).abs() <= 0.5 && (r3_dirty[1] - r3_before[1]).abs() <= 0.5,
        "dirty transition shifted sidebar rows: r2={r2_before:?}->{r2_dirty:?}, r3={r3_before:?}->{r3_dirty:?}"
    );
    let rev_after_edit = rt.state.workspace.document(doc_id).unwrap().revision();
    assert_ne!(rev_after_edit, rev_before);
    let sel_after_edit = rt.primary_selection(doc_id);
    let scroll_before_save = rt.main_win().editor_scroll_y.get();

    // Push a Top-Center "Copied" toast, then trigger silent background auto-save (#542 #3 + #540).
    rt.with_tx(|s, tx| {
        let now = tx.clock();
        if let Some(w) = s.windows.get_mut(crate::state::MAIN_WINDOW_KEY) {
            w.sub.toasts.push_info("Copied".to_owned(), now, Some(tx));
        }
        let _ = s.app.save_flow.start_autosave(&mut s.workspace, doc_id);
    });
    for _ in 0..20 {
        rt.frame(0.05);
        std::thread::sleep(std::time::Duration::from_millis(5));
        if !rt.state.app.save_flow.has_in_flight() {
            break;
        }
    }
    rt.frame(0.05);

    // Auto-save must NOT clobber the "Copied" toast or flash a Saved toast.
    assert!(
        rt.main_win()
            .sub
            .toasts
            .latest()
            .is_some_and(|t| t.title == "Copied"),
        "background auto-save must not dismiss active top-center Copied toast"
    );

    // Simulate watcher Paths + Rescan events arriving after save; verify zero intermediate-frame
    // title disappearance or vertical row jump!
    for changes in [
        pica_workspace::FileChanges::Paths(std::collections::BTreeSet::from([p2.clone()])),
        pica_workspace::FileChanges::Rescan,
    ] {
        rt.with_tx(|s, _| {
            if let Some(w) = s.windows.get_mut(crate::state::MAIN_WINDOW_KEY) {
                w.sub.files_panel.refresh_changes(&changes, &s.workspace);
            }
        });
        rt.frame(0.016);
        assert_eq!(
            rt.main_win().sub.files_panel.cached_note_title("02.md"),
            Some("第二节"),
            "title must never disappear on intermediate frame after {changes:?}"
        );
        let r2_now = rt.element_rect(&row2_key);
        let r3_now = rt.element_rect(&row3_key);
        assert!(
            (r2_now[3] - r2_before[3]).abs() <= 0.5 && (r3_now[1] - r3_before[1]).abs() <= 0.5,
            "sidebar row jumped on {changes:?}: r2={r2_before:?}->{r2_now:?}, r3={r3_before:?}->{r3_now:?}"
        );
    }

    // Document revision, selection, and scroll remain untouched across save + reconcile.
    assert_eq!(
        rt.state.workspace.document(doc_id).unwrap().revision(),
        rev_after_edit
    );
    assert_eq!(rt.primary_selection(doc_id), sel_after_edit);
    assert!((rt.main_win().editor_scroll_y.get() - scroll_before_save).abs() <= 0.5);

    // Real title change updates immediately on refresh!
    rt.place_caret("# 第二节".len());
    rt.press_key(rune::Key::Text("新".to_owned()));
    rt.with_tx(|s, _| {
        if let Some(w) = s.windows.get_mut(crate::state::MAIN_WINDOW_KEY) {
            w.sub.files_panel.refresh_changes(
                &pica_workspace::FileChanges::Paths(std::collections::BTreeSet::from([p2.clone()])),
                &s.workspace,
            );
        }
    });
    rt.frame(0.05);
    assert_eq!(
        rt.main_win().sub.files_panel.cached_note_title("02.md"),
        Some("第二节新")
    );
}

#[test]
fn issue_464_doc_meta_cache_invalidates_custom_protected_and_term_refs() {
    let mut rt = TestWorkbench::new()
        .with_files(&[
            (".pica-syntax.toml", CUSTOM_SYNTAX_FOLD_TOML),
            (".pica-glossary.md", "*[Rust]: 内存安全系统编程语言 🦀\r\n*[Python]: 动态解释型语言 🐍\r\n"),
            ("meta.md", "前段段落 🙂\r\n\r\n这里引用 [[term:Rust]] 并保护 `@@代码内@@` 与 @@生效@@。\r\n\r\n:::fold 标题\r\n正文\r\n:::\r\n"),
            ("plain.md", "第一段内容\n\n第二段内容\n"),
        ])
        .unwatched()
        .enable_all_plugins()
        .open_markdown("meta.md")
        .live()
        .boot_view((1080.0, 800.0), true);
    rt.step();
    let id = rt.active_doc();

    let meta0 = cached_doc_meta(&rt, id);
    assert_eq!(meta0.custom_blocks.len(), 1);
    assert_eq!(meta0.custom_blocks[0].start_block_index, 4);
    assert_eq!(meta0.glossary.term_refs.len(), 1);
    assert_eq!(meta0.glossary.term_refs[0].term, "Rust");
    assert_eq!(meta0.protected_ranges.len(), 1);
    let initial_fold_start = meta0.custom_blocks[0].byte_range.start;
    let initial_prot_start = meta0.protected_ranges[0].start;

    // Prefix edit shifts block index, custom block byte_range, and protected_ranges.
    let prefix = "新增前段 😀\r\n\r\n";
    rt.with_tx(|s, _| {
        s.select_buffer_range(BufferOffset::ZERO..BufferOffset::ZERO, false);
        assert!(s.insert_text(prefix));
    });
    let meta1 = cached_doc_meta(&rt, id);
    assert_eq!(meta1.custom_blocks[0].start_block_index, 6);
    assert_eq!(
        meta1.custom_blocks[0].byte_range.start,
        initial_fold_start + prefix.len()
    );
    assert_eq!(
        meta1.protected_ranges[0].start,
        initial_prot_start + prefix.len()
    );
    assert!(rt.has_key("custom-syntax-card-6"));

    // Same-paragraph replacement: `[[term:Rust]]` -> `[[term:Python]]`.
    let rust_start = rt.doc_text(id).find("[[term:Rust]]").unwrap();
    rt.with_tx(|s, _| {
        s.select_buffer_range(
            BufferOffset::new(rust_start)..BufferOffset::new(rust_start + "[[term:Rust]]".len()),
            false,
        );
        assert!(s.insert_text("[[term:Python]]"));
    });
    let meta2 = cached_doc_meta(&rt, id);
    assert_eq!(meta2.glossary.term_refs.len(), 1);
    assert_eq!(meta2.glossary.term_refs[0].term, "Python");

    // Removing backticks around `@@代码内@@` clears protected_ranges immediately.
    let code_start = rt.doc_text(id).find("`@@代码内@@`").unwrap();
    rt.with_tx(|s, _| {
        s.select_buffer_range(
            BufferOffset::new(code_start)..BufferOffset::new(code_start + "`@@代码内@@`".len()),
            false,
        );
        assert!(s.insert_text("@@代码内@@"));
    });
    assert!(cached_doc_meta(&rt, id).protected_ranges.is_empty());

    // Live -> Reading -> Live preserves valid up-to-date metadata.
    rt.set_projection(ProjectionPolicy::Reading);
    assert_eq!(
        cached_doc_meta(&rt, id).glossary.term_refs[0].term,
        "Python"
    );
    rt.set_projection(ProjectionPolicy::LiveWysiwyg);
    assert_eq!(
        cached_doc_meta(&rt, id).glossary.term_refs[0].term,
        "Python"
    );

    // Safe plain-leaf typing preserves O(1) CachedDocMetadata reuse.
    let mut plain_id_opt = None;
    rt.with_tx(|s, _| {
        plain_id_opt = Some(s.open_markdown("plain.md").unwrap());
        assert!(s.set_projection(ProjectionPolicy::LiveWysiwyg));
    });
    let plain_id = plain_id_opt.unwrap();
    let plain_before = cached_doc_meta(&rt, plain_id);
    assert!(plain_before.custom_blocks.is_empty() && plain_before.protected_ranges.is_empty());
    assert!(plain_before.glossary.term_refs.is_empty() && plain_before.glossary.entries.len() == 2);

    rt.with_tx(|s, _| {
        s.select_buffer_range(BufferOffset::ZERO..BufferOffset::ZERO, false);
        assert!(s.insert_text("普通输入 "));
    });
    let plain_after = cached_doc_meta(&rt, plain_id);
    assert!(std::rc::Rc::ptr_eq(
        &plain_before.glossary,
        &plain_after.glossary
    ));
    assert_eq!(plain_after.glossary.entries.len(), 2);
}

#[test]
fn issue_465_memoized_heading_badge_and_footnote_jump_hit_live_offsets() {
    for is_virtual in [false, true] {
        let mut md = String::from(
            "前段 🙂\r\n\r\n## 目标标题\r\n\r\n引用 [^a] 与 术语。\r\n\r\n[^a]: 注释正文 😀\r\n\r\n*[术语]: 术语解释\r\n",
        );
        if is_virtual {
            for i in 0..70 {
                md.push_str(&format!("\r\n填充段落 {i}\r\n"));
            }
        }
        let mut rt = TestWorkbench::new()
            .with_file("offsets.md", &md)
            .enable_all_plugins()
            .open_markdown("offsets.md")
            .live()
            .boot_view((1120.0, 900.0), true);
        rt.step();
        let id = rt.active_doc();
        if is_virtual {
            assert!(rt.has_key("document-virtual-blocks"));
        }

        rt.place_caret(0);
        let inserted = "追加中文前缀😀 ";
        rt.with_tx(|s, _| assert!(s.insert_text(inserted)));

        let text = rt.doc_text(id);
        let expected_heading = text.find("## 目标标题").unwrap();
        let expected_fn_def = text.find("[^a]:").unwrap();
        let expected_term_def = text.find("*[术语]:").unwrap();

        rt.click_frame("heading-level-2-0");
        assert_eq!(rt.caret_head(id), expected_heading);

        rt.place_caret(0);
        rt.click_frame("footnote-ref-b4-l0-0");
        match rt
            .main_win()
            .sub
            .definition_popover
            .clone()
            .expect("footnote popover")
            .kind
        {
            crate::definitions::DefinitionPopoverKind::Footnote {
                id: fid,
                def_offset,
                ..
            } => {
                assert_eq!(fid, "a");
                assert_eq!(def_offset, Some(BufferOffset::new(expected_fn_def)));
            }
            other => panic!("expected Footnote popover, got {other:?}"),
        }

        rt.click_frame("glossary-term-b4-l0-0");
        match rt
            .main_win()
            .sub
            .definition_popover
            .clone()
            .expect("glossary popover")
            .kind
        {
            crate::definitions::DefinitionPopoverKind::GlossaryTerm {
                term, def_offset, ..
            } => {
                assert_eq!(term, "术语");
                assert_eq!(def_offset, Some(BufferOffset::new(expected_term_def)));
            }
            other => panic!("expected GlossaryTerm popover, got {other:?}"),
        }

        rt.with_tx(|s, _| {
            s.select_buffer_range(BufferOffset::ZERO..BufferOffset::new(inserted.len()), false);
            assert!(s.insert_text(""));
        });
        let expected_after_del = rt.doc_text(id).find("## 目标标题").unwrap();
        rt.click_frame("heading-level-2-0");
        assert_eq!(rt.caret_head(id), expected_after_del);
    }
}

#[test]
fn issue_466_live_to_reading_invalidates_table_memo_and_hides_ops() {
    for is_virtual in [false, true] {
        let mut md = String::from("前言段落\n\n| 列A | 列B |\n| --- | --- |\n| 值1 | 值2 |\n");
        if is_virtual {
            for i in 0..70 {
                md.push_str(&format!("\n段落 {i}\n"));
            }
        }
        let mut rt = TestWorkbench::new()
            .with_file("table_mode.md", &md)
            .enable_all_plugins()
            .open_markdown("table_mode.md")
            .live()
            .boot_view((1120.0, 860.0), true);
        rt.step();
        let id = rt.active_doc();
        if is_virtual {
            assert!(rt.has_key("document-virtual-blocks"));
        }

        rt.place_caret_at("值1");
        assert!(rt.find_key_suffix("-corner-ops").is_none());
        let more = rt
            .find_key_suffix("-actions-trigger")
            .expect("table inspector");
        rt.click_frame(&more);
        assert!(rt.main_win().sub.table_menu.open);

        let before_rev = rt.state.workspace.document(id).unwrap().revision();
        rt.set_projection(ProjectionPolicy::Reading);
        rt.settle();
        assert!(!rt.main_win().sub.table_menu.open);
        assert!(rt.find_key_suffix("-corner-ops").is_none());
        assert!(!rt.has_key("inspector-table"));

        let cbs = make_table_callbacks(
            MAIN_WINDOW_KEY,
            id,
            rt.main_win().active_pane_id(id).unwrap(),
            before_rev,
        );
        assert!(rt.find_key_suffix("-col-resize-0").is_none());
        let table_start = md.find("| 列A").unwrap();
        let table_end = md.find("值2 |").unwrap() + "值2 |".len();
        rt.with_tx(|s, tx| {
            (cbs.on_live_resize.as_ref().unwrap())(s, Some(("stale".into(), 0, 122.0)), tx);
            (cbs.on_toggle_menu)(
                s,
                BufferOffset::new(table_start)..BufferOffset::new(table_end),
                (0, 0),
                tx,
            );
            (cbs.on_apply_op)(
                s,
                BufferOffset::new(table_start)..BufferOffset::new(table_end),
                pica_editor::TableOp::InsertRow { at: 1 },
                tx,
            );
        });
        assert!(!rt.main_win().sub.table_menu.open);
        assert!(rt.main_win().sub.table_resize_preview.is_none());
        assert_eq!(
            rt.state.workspace.document(id).unwrap().revision(),
            before_rev
        );

        rt.set_projection(ProjectionPolicy::LiveWysiwyg);
        rt.settle();
        assert!(rt.has_key("inspector-table"));
        assert!(rt.find_key_suffix("-actions-trigger").is_some());
    }
}

#[test]
fn issue_467_virtualized_custom_block_fold_toggle_updates_immediately() {
    let mut md = String::from(
        "开篇段落 🙂\n\n:::fold 第一个折叠块 😀\n第一个隐藏正文内容_UNIQUE_ONE\n:::\n",
    );
    for i in 0..70 {
        md.push_str(&format!("\n普通虚拟化段落 {i}\n"));
    }
    md.push_str("\n:::fold 第二个折叠块\n第二个隐藏正文内容_UNIQUE_TWO\n:::\n");

    let mut rt = TestWorkbench::new()
        .with_files(&[
            (".pica-syntax.toml", CUSTOM_SYNTAX_FOLD_TOML),
            ("vfold.md", &md),
        ])
        .unwatched()
        .enable_all_plugins()
        .open_markdown("vfold.md")
        .live()
        .boot_view((1120.0, 860.0), true);
    rt.step();
    let id = rt.active_doc();
    assert!(rt.has_key("document-virtual-blocks"));
    assert!(rt.has_key("custom-syntax-card-2"));

    let has_chevron = |rt: &TestRuntime, glyph: &str| {
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.text.as_deref() == Some(glyph))
    };
    let click_fold_header = |rt: &mut TestRuntime| {
        let btn = rt
            .elements()
            .into_iter()
            .find(|e| {
                !e.exiting && e.role == "button" && e.label.as_deref() == Some("第一个折叠块 😀")
            })
            .expect("fold toggle button");
        let (tx, ty) = (
            btn.rect[0] + btn.rect[2] * 0.5,
            btn.rect[1] + btn.rect[3] * 0.5,
        );
        rt.pointer_down(tx, ty);
        rt.pointer_up(tx, ty);
        rt.step();
    };

    assert!(has_chevron(&rt, "▸") && !rt.has_text("第一个隐藏正文内容_UNIQUE_ONE"));

    click_fold_header(&mut rt);
    assert!(rt.main_win().sub.toggled_custom_blocks.contains(&(id, 2)));
    assert!(has_chevron(&rt, "▾") && rt.has_text("第一个隐藏正文内容_UNIQUE_ONE"));

    rt.scroll_wheel("document-scroll", 12, -300.0);
    rt.scroll_wheel("document-scroll", 14, 300.0);
    assert!(has_chevron(&rt, "▾") && rt.has_text("第一个隐藏正文内容_UNIQUE_ONE"));

    click_fold_header(&mut rt);
    assert!(has_chevron(&rt, "▸") && !rt.has_text("第一个隐藏正文内容_UNIQUE_ONE"));

    rt.with_tx(|s, _| {
        s.select_buffer_range(BufferOffset::ZERO..BufferOffset::ZERO, false);
        assert!(s.insert_text("插入前段\n\n"));
    });
    assert!(rt.has_key("custom-syntax-card-4"));

    rt.with_tx(|s, _| {
        for rule in &mut s
            .windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .workspace_custom_syntax
            .block
        {
            if rule.id == "fold-block" {
                rule.default_collapsed = Some(false);
            }
        }
    });
    assert!(has_chevron(&rt, "▾") && rt.has_text("第一个隐藏正文内容_UNIQUE_ONE"));
}

#[test]
fn issue_468_adjacent_footnote_references_render_separate_chips() {
    let make_run = |start: usize, end: usize, text: &str| TextRun {
        range: BufferOffset::new(start)..BufferOffset::new(end),
        style: RunStyle::FOOTNOTE_REF,
        class: TokenClass::Marker,
        link: None,
        text: text.to_owned(),
    };
    let cst_ranges = vec![
        BufferOffset::new(0)..BufferOffset::new(4),
        BufferOffset::new(4)..BufferOffset::new(8),
    ];
    let grouped = group_footnote_ref_runs(
        &[
            make_run(0, 2, "[^"),
            make_run(2, 3, "a"),
            make_run(3, 4, "]"),
            make_run(4, 6, "[^"),
            make_run(6, 7, "b"),
            make_run(7, 8, "]"),
        ],
        &cst_ranges,
    );
    assert_eq!(grouped.len(), 2);
    assert_eq!(
        grouped[0],
        (
            BufferOffset::new(0)..BufferOffset::new(4),
            "[^a]".to_owned()
        )
    );
    assert_eq!(
        grouped[1],
        (
            BufferOffset::new(4)..BufferOffset::new(8),
            "[^b]".to_owned()
        )
    );

    let md = "正文[^a][^b]紧邻[^a][^a]结束\r\n\r\n[^a]: 第一个注释 😀\r\n[^b]: 第二个中文注释\r\n";
    let mut rt = TestWorkbench::new()
        .with_file("adjacent_fn.md", md)
        .enable_all_plugins()
        .open_markdown("adjacent_fn.md")
        .live()
        .boot_view((1080.0, 760.0), true);
    let id = rt.active_doc();
    rt.place_caret(md.len());

    for (idx, expected_label) in [
        (0, "Footnote [^a]"),
        (1, "Footnote [^b]"),
        (2, "Footnote [^a]"),
        (3, "Footnote [^a]"),
    ] {
        assert_eq!(
            rt.element(&format!("footnote-ref-b0-l0-{idx}"))
                .label
                .as_deref(),
            Some(expected_label)
        );
    }

    for (key, fid_exp, num_exp, needle, def_marker) in [
        ("footnote-ref-b0-l0-0", "a", 1, "第一个注释 😀", "[^a]:"),
        ("footnote-ref-b0-l0-1", "b", 2, "第二个中文注释", "[^b]:"),
    ] {
        rt.click_frame(key);
        match rt.main_win().sub.definition_popover.clone().unwrap().kind {
            crate::definitions::DefinitionPopoverKind::Footnote {
                id: fid,
                number,
                body,
                def_offset,
            } => {
                assert_eq!(fid, fid_exp);
                assert_eq!(number, Some(num_exp));
                assert!(body.contains(needle));
                assert_eq!(
                    def_offset,
                    Some(BufferOffset::new(md.find(def_marker).unwrap()))
                );
            }
            other => panic!("unexpected popover: {other:?}"),
        }
    }

    rt.set_projection(ProjectionPolicy::Reading);
    assert_eq!(
        rt.element("footnote-ref-b0-l0-0").label.as_deref(),
        Some("Footnote [^a]")
    );
    assert_eq!(
        rt.element("footnote-ref-b0-l0-1").label.as_deref(),
        Some("Footnote [^b]")
    );

    rt.set_projection(ProjectionPolicy::RawSource);
    assert_eq!(rt.doc_text(id), md);
}

#[test]
fn issue_469_quoted_and_listed_fenced_code_production_extraction_strips_prefixes() {
    let cases = [
        (
            "quote-crlf-cjk-emoji",
            "> ```rust\r\n> fn 名() { let s = \"😀\"; }\r\n> ```\r\n",
            "fn 名() { let s = \"😀\"; }",
            "名",
        ),
        (
            "list-multiline-indent",
            "- ```rust\n  fn 主函数() {\n      let msg = \"你好 😀\";\n  }\n  ```\n",
            "fn 主函数() {\n    let msg = \"你好 😀\";\n}",
            "主函数",
        ),
        (
            "top-level-crlf",
            "```rust\r\nfn top() { let x = \"中文\"; }\r\n```\r\n",
            "fn top() { let x = \"中文\"; }",
            "top",
        ),
    ];

    for (label, md, expected_body, probe_ident) in cases {
        let (_temp, state, ids) = TestWorkbench::new()
            .with_file("code.md", md)
            .open_markdown("code.md")
            .into_state_and_ids();
        let doc = state.workspace.document(ids[0]).unwrap();
        let extract = |policy| {
            let vp = ViewportProjection::new(doc.text(), doc.syntax(), policy, &[], None);
            let block = block_snapshot_projected(doc, &vp, 0).expect("block 0");
            let leaf = block
                .leaves
                .iter()
                .find(|l| matches!(l.kind, LeafKind::CodeBlock { language: Some(_) }))
                .expect("code leaf");
            assert_eq!(
                code_actions::copy_body(doc, doc.revision(), 0, &leaf.content_range).as_deref(),
                Some(expected_body),
                "{label}",
            );
            (
                extract_fenced_code_source(doc, 0, leaf).expect("CodeSource"),
                extract_code_body_text(doc, 0, leaf),
            )
        };
        let (live_src, live_text) = extract(ProjectionPolicy::LiveWysiwyg);
        let (raw_src, raw_text) = extract(ProjectionPolicy::RawSource);
        assert_eq!(live_src.content.as_ref(), expected_body, "{label}");
        assert_eq!(live_src.content, raw_src.content, "{label}");
        assert_eq!(live_text, expected_body);
        assert_eq!(raw_text, expected_body);
        assert!(!live_src.content.contains("```") && !live_src.content.contains("> "));

        let pos = live_src.content.find(probe_ident).unwrap();
        let mapped = live_src.map_scope(
            &(pos..pos + probe_ident.len()),
            crate::theme::CodeScope::Function,
        );
        assert_eq!(mapped.len(), 1);
        let expected_buf_start = md.find(probe_ident).unwrap();
        assert_eq!(mapped[0].range.start.get(), expected_buf_start);
        assert_eq!(
            mapped[0].range.end.get(),
            expected_buf_start + probe_ident.len()
        );
    }

    let multi_md = "> ```rust\n> fn first() {}\n> ```\n>\n> ```rust\n> fn second() {}\n> ```\n>\n> ```rust\n> ```\n";
    let huge_line = format!(
        "> ```rust\n> let x = \"{}\";\n> ```\n",
        "a".repeat(crate::rich_islands::highlight::MAX_CODE_LINE_BYTES + 16)
    );
    let (_temp, state, ids) = TestWorkbench::new()
        .with_files(&[("multi.md", multi_md), ("huge.md", &huge_line)])
        .open_markdown("multi.md")
        .open_markdown("huge.md")
        .into_state_and_ids();
    let doc = state.workspace.document(ids[0]).unwrap();
    let vp = ViewportProjection::new(
        doc.text(),
        doc.syntax(),
        ProjectionPolicy::LiveWysiwyg,
        &[],
        None,
    );
    let block = block_snapshot_projected(doc, &vp, 0).expect("quote block");
    let code_leaves: Vec<_> = block
        .leaves
        .iter()
        .filter(|l| matches!(l.kind, LeafKind::CodeBlock { language: Some(_) }))
        .collect();
    assert_eq!(code_leaves.len(), 3);
    assert_eq!(
        extract_fenced_code_source(doc, 0, code_leaves[0])
            .unwrap()
            .content
            .as_ref(),
        "fn first() {}"
    );
    assert_eq!(
        extract_fenced_code_source(doc, 0, code_leaves[1])
            .unwrap()
            .content
            .as_ref(),
        "fn second() {}"
    );
    assert!(extract_fenced_code_source(doc, 0, code_leaves[2]).is_none());

    let huge_doc = state.workspace.document(ids[1]).unwrap();
    let huge_vp = ViewportProjection::new(
        huge_doc.text(),
        huge_doc.syntax(),
        ProjectionPolicy::LiveWysiwyg,
        &[],
        None,
    );
    let huge_block = block_snapshot_projected(huge_doc, &huge_vp, 0).expect("huge quote");
    let huge_leaf = huge_block
        .leaves
        .iter()
        .find(|l| matches!(l.kind, LeafKind::CodeBlock { language: Some(_) }))
        .expect("huge code leaf");
    assert!(extract_fenced_code_source(huge_doc, 0, huge_leaf).is_none());
}

#[test]
fn custom_inline_leaf_display_maps_find_selection_agent_and_diagnostics_accurately() {
    let make_rules = |icon: Option<&str>| {
        CompiledSyntaxRules::compile(&CustomSyntaxRuleSet {
            inline: vec![CustomInlineRule {
                id: "at_tag".to_owned(),
                name: "At Tag".to_owned(),
                enabled: true,
                start: Some("@@".to_owned()),
                end: Some("@@".to_owned()),
                icon_prefix: icon.map(str::to_owned),
                ..CustomInlineRule::default()
            }],
            block: Vec::new(),
        })
    };
    let theme = WorkbenchTheme::new(false);
    let sheet = crate::layout_engine::DocumentStyleSheet::resolve(
        theme,
        &pica_settings::TypographySettings::default(),
        &pica_settings::SyntaxStylesSettings::default(),
    );

    for (icon, expected_text) in [(None, "x tail"), (Some("★ "), "★ x tail")] {
        let source = "@@x@@ tail";
        let mut doc = DocumentSession::new(
            Rope::from(source),
            BufferMetadata::default(),
            WorkspaceConfig::default().dialect,
        );
        let pane = doc.attach_pane();
        let snap =
            crate::document::snapshot(&doc, doc.pane(pane).unwrap(), ProjectionPolicy::LiveWysiwyg);
        let leaf = &snap.blocks[0].leaves[0];
        let compiled = make_rules(icon);
        let protected = pica_markdown::collect_protected_ranges(doc.syntax(), doc.text());

        let tail_start = source.find("tail").unwrap();
        let tail_range = BufferOffset::new(tail_start)..BufferOffset::new(tail_start + 4);
        let x_start = source.find('x').unwrap();
        let x_range = BufferOffset::new(x_start)..BufferOffset::new(x_start + 1);
        let full_hit_range = BufferOffset::new(0)..BufferOffset::new("@@x@@".len());

        let display = call_leaf_display(
            leaf,
            Some(BufferOffset::new(tail_start)),
            ProjectionPolicy::LiveWysiwyg,
            &tail_range,
            &[(tail_range.clone(), true), (x_range.clone(), false)],
            std::slice::from_ref(&tail_range),
            &[(
                0,
                full_hit_range,
                DiagnosticSeverity::Warning,
                "W1",
                "warn".to_owned(),
            )],
            Some((&compiled, &protected)),
            None,
            theme,
            &sheet,
        );
        assert_eq!(display.text, expected_text);
        let expected_tail_ren = expected_text.find("tail").unwrap();
        let expected_tail_range = expected_tail_ren..(expected_tail_ren + 4);
        let expected_x_ren = expected_text.find('x').unwrap();
        let expected_x_range = expected_x_ren..(expected_x_ren + 1);

        assert_eq!(display.caret_at, Some(expected_tail_ren));
        assert!(
            display
                .highlights
                .iter()
                .any(|(r, c)| *r == expected_tail_range && *c == theme.selection)
        );
        assert!(
            display
                .highlights
                .iter()
                .any(|(r, c)| *r == expected_tail_range && *c == theme.find_active)
        );
        assert!(
            display
                .highlights
                .iter()
                .any(|(r, c)| *r == expected_x_range && *c == theme.find_match)
        );
        assert!(
            display
                .highlights
                .iter()
                .any(|(r, c)| *r == expected_tail_range && *c == theme.agent_highlight)
        );
        assert!(
            display
                .highlights
                .iter()
                .any(|(r, _)| *r == (0..(expected_x_ren + 1)))
        );

        let reading = call_leaf_display(
            leaf,
            Some(BufferOffset::new(tail_start)),
            ProjectionPolicy::Reading,
            &tail_range,
            &[(tail_range.clone(), true)],
            &[],
            &[],
            Some((&compiled, &protected)),
            None,
            theme,
            &sheet,
        );
        assert_eq!(reading.caret_at, None);
        assert!(
            reading
                .highlights
                .iter()
                .any(|(r, c)| *r == expected_tail_range && *c == theme.find_active)
        );
    }

    let multi = "@@中文🙂@@ @@tag2@@\r\n尾部tail";
    let mut doc = DocumentSession::new(
        Rope::from(multi),
        BufferMetadata::default(),
        WorkspaceConfig::default().dialect,
    );
    let pane = doc.attach_pane();
    let snap =
        crate::document::snapshot(&doc, doc.pane(pane).unwrap(), ProjectionPolicy::LiveWysiwyg);
    let compiled = make_rules(Some("★ "));
    let protected = pica_markdown::collect_protected_ranges(doc.syntax(), doc.text());
    let tail_src_start = multi.find("尾部tail").unwrap();
    let tail_src =
        BufferOffset::new(tail_src_start)..BufferOffset::new(tail_src_start + "尾部tail".len());
    let display = call_leaf_display(
        &snap.blocks[0].leaves[0],
        Some(tail_src.start),
        ProjectionPolicy::LiveWysiwyg,
        &tail_src,
        &[(tail_src.clone(), true)],
        &[],
        &[],
        Some((&compiled, &protected)),
        None,
        theme,
        &sheet,
    );
    assert_eq!(display.text, "★ 中文🙂 ★ tag2\r\n尾部tail");
    let ren_tail_start = display.text.find("尾部tail").unwrap();
    assert_eq!(display.caret_at, Some(ren_tail_start));
    assert!(display.highlights.iter().any(|(r, c)| *r
        == (ren_tail_start..ren_tail_start + "尾部tail".len())
        && *c == theme.find_active));
}

#[test]
fn ime_preedit_shifts_find_agent_and_diagnostic_highlights_preserving_selection_suppression() {
    let theme = WorkbenchTheme::new(false);
    let sheet = crate::layout_engine::DocumentStyleSheet::resolve(
        theme,
        &pica_settings::TypographySettings::default(),
        &pica_settings::SyntaxStylesSettings::default(),
    );

    let mut doc = DocumentSession::new(
        Rope::from("abcd"),
        BufferMetadata::default(),
        WorkspaceConfig::default().dialect,
    );
    let pane = doc.attach_pane();
    let snap =
        crate::document::snapshot(&doc, doc.pane(pane).unwrap(), ProjectionPolicy::LiveWysiwyg);
    let cd_range = BufferOffset::new(2)..BufferOffset::new(4);
    let ab_range = BufferOffset::new(0)..BufferOffset::new(2);
    let diag_range = BufferOffset::new(1)..BufferOffset::new(4);

    let with_preedit = call_leaf_display(
        &snap.blocks[0].leaves[0],
        Some(BufferOffset::ZERO),
        ProjectionPolicy::LiveWysiwyg,
        &(BufferOffset::ZERO..BufferOffset::ZERO),
        &[(cd_range.clone(), true), (ab_range.clone(), false)],
        std::slice::from_ref(&cd_range),
        &[(
            0,
            diag_range.clone(),
            DiagnosticSeverity::Error,
            "E1",
            "err".to_owned(),
        )],
        None,
        Some("x"),
        theme,
        &sheet,
    );
    assert_eq!(with_preedit.text, "xabcd");
    assert!(
        with_preedit
            .highlights
            .iter()
            .any(|(r, c)| *r == (3..5) && *c == theme.find_active)
    );
    assert!(
        with_preedit
            .highlights
            .iter()
            .any(|(r, c)| *r == (1..3) && *c == theme.find_match)
    );
    assert!(
        with_preedit
            .highlights
            .iter()
            .any(|(r, c)| *r == (3..5) && *c == theme.agent_highlight)
    );
    let sev_bg = severity_color(DiagnosticSeverity::Error, theme).alpha(0.10);
    let sev_ul = severity_color(DiagnosticSeverity::Error, theme);
    assert!(
        with_preedit
            .highlights
            .iter()
            .any(|(r, c)| *r == (2..5) && *c == sev_bg)
    );
    assert!(
        with_preedit
            .spans
            .iter()
            .any(|sp| sp.start == 2 && sp.end == 5 && sp.underline == Some(sev_ul))
    );

    // Non-empty selection is visually replaced in-place by active preedit while
    // suppressing the selection highlight rectangle.
    let replacing_selection = call_leaf_display(
        &snap.blocks[0].leaves[0],
        Some(BufferOffset::ZERO),
        ProjectionPolicy::LiveWysiwyg,
        &(BufferOffset::new(0)..BufferOffset::new(4)),
        &[(cd_range.clone(), true), (ab_range, false)],
        std::slice::from_ref(&cd_range),
        &[(
            0,
            diag_range,
            DiagnosticSeverity::Error,
            "E1",
            "err".to_owned(),
        )],
        None,
        Some("x"),
        theme,
        &sheet,
    );
    assert_eq!(replacing_selection.text, "x");
    assert!(
        !replacing_selection
            .highlights
            .iter()
            .any(|(_, c)| *c == theme.selection)
    );

    let crlf_src = "ab\r\ncd ef";
    let mut doc2 = DocumentSession::new(
        Rope::from(crlf_src),
        BufferMetadata::default(),
        WorkspaceConfig::default().dialect,
    );
    let pane2 = doc2.attach_pane();
    let snap2 = crate::document::snapshot(
        &doc2,
        doc2.pane(pane2).unwrap(),
        ProjectionPolicy::LiveWysiwyg,
    );
    let leaf2 = &snap2.blocks[0].leaves[0];
    let preedit_str = "中文🙂";
    let pre_len = preedit_str.len();
    let straddle_r = BufferOffset::new(4)..BufferOffset::new(6);

    let mid = call_leaf_display(
        leaf2,
        Some(BufferOffset::new(5)),
        ProjectionPolicy::LiveWysiwyg,
        &(BufferOffset::ZERO..BufferOffset::ZERO),
        &[
            (BufferOffset::new(0)..BufferOffset::new(2), false),
            (straddle_r.clone(), true),
            (BufferOffset::new(7)..BufferOffset::new(9), false),
        ],
        &[],
        &[(
            0,
            straddle_r,
            DiagnosticSeverity::Warning,
            "W2",
            "w".to_owned(),
        )],
        None,
        Some(preedit_str),
        theme,
        &sheet,
    );
    assert_eq!(mid.text, format!("ab\r\nc{preedit_str}d ef"));
    assert!(
        mid.highlights
            .iter()
            .any(|(r, c)| *r == (0..2) && *c == theme.find_match)
    );
    assert!(
        mid.highlights
            .iter()
            .any(|(r, c)| *r == (4..5) && *c == theme.find_active)
    );
    assert!(
        mid.highlights
            .iter()
            .any(|(r, c)| *r == ((5 + pre_len)..(6 + pre_len)) && *c == theme.find_active)
    );
    assert!(
        mid.highlights
            .iter()
            .any(|(r, c)| *r == ((7 + pre_len)..(9 + pre_len)) && *c == theme.find_match)
    );

    let cancelled = call_leaf_display(
        leaf2,
        Some(BufferOffset::new(5)),
        ProjectionPolicy::LiveWysiwyg,
        &(BufferOffset::new(4)..BufferOffset::new(6)),
        &[(BufferOffset::new(7)..BufferOffset::new(9), true)],
        &[],
        &[],
        None,
        None,
        theme,
        &sheet,
    );
    assert_eq!(cancelled.text, crlf_src);
    assert!(
        cancelled
            .highlights
            .iter()
            .any(|(r, c)| *r == (4..6) && *c == theme.selection)
    );
    assert!(
        cancelled
            .highlights
            .iter()
            .any(|(r, c)| *r == (7..9) && *c == theme.find_active)
    );
}

#[test]
fn issue_487_nested_list_keyboard_flow_tab_focus_retention_and_left_right_motion() {
    let mut rt = TestWorkbench::new()
        .with_file("list.md", "- item 1")
        .open_markdown("list.md")
        .live()
        .boot_view((900.0, 650.0), true);
    let doc_id = rt.active_doc();
    rt.place_caret(8);
    rt.focus_editor();

    let has_exact_text =
        |rt: &TestRuntime, s: &str| rt.elements().iter().any(|e| e.text.as_deref() == Some(s));

    rt.press_key(Key::Enter);
    assert_eq!(rt.doc_text(doc_id), "- item 1\n- ");
    assert!(rt.main_win().editor_focused);

    rt.press_key(Key::Tab);
    assert_eq!(rt.doc_text(doc_id), "- item 1\n  - ");
    assert!(rt.main_win().editor_focused);
    assert!(has_exact_text(&rt, "•") && has_exact_text(&rt, "◦"));

    rt.press_key(Key::Text("sub 1".to_owned()));
    rt.press_key(Key::Enter);
    rt.press_key(Key::Tab);
    assert_eq!(rt.doc_text(doc_id), "- item 1\n  - sub 1\n    - ");
    assert!(rt.main_win().editor_focused);
    assert!(has_exact_text(&rt, "▪"));

    rt.press_key(Key::Text("x".to_owned()));
    rt.press_key(Key::Backspace);
    assert_eq!(rt.doc_text(doc_id), "- item 1\n  - sub 1\n    - ");

    rt.press_key(Key::Backspace);
    rt.place_caret(18);
    rt.press(shift_key(Key::Enter));
    assert!(rt.doc_text(doc_id).starts_with("- item 1\n  - sub 1\n    "));

    rt.place_caret(2);
    rt.focus_editor();
    rt.press_key(Key::Tab);
    assert!(rt.main_win().editor_focused);
    rt.press(shift_key(Key::Tab));
    assert!(rt.main_win().editor_focused);

    rt.press_key(Key::Left);
    assert_eq!(rt.caret_head(doc_id), 2);

    rt.place_caret(8);
    rt.press_key(Key::Right);
    assert_eq!(rt.caret_head(doc_id), 13);
    rt.press_key(Key::Left);
    assert_eq!(rt.caret_head(doc_id), 8);
}

#[test]
fn issue_487_code_block_tab_and_ime_tab_preserve_editor_focus() {
    // 1. LiveWysiwyg: closed code blocks are locked atomic objects — Tab / Shift+Tab
    //    keep editor focus without mutating code, while Enter enters the floating editor.
    let mut live_rt = TestWorkbench::new()
        .with_file("code.md", "```rust\nlet x = 1;\n```\n")
        .open_markdown("code.md")
        .live()
        .boot_ime_app((900.0, 650.0), true);
    let live_doc = live_rt.active_doc();
    live_rt.place_caret(8);
    live_rt.focus_editor();
    live_rt.press_key(Key::Tab);
    assert_eq!(live_rt.doc_text(live_doc), "```rust\nlet x = 1;\n```\n");
    assert!(live_rt.main_win().editor_focused);
    live_rt.press(shift_key(Key::Tab));
    assert_eq!(live_rt.doc_text(live_doc), "```rust\nlet x = 1;\n```\n");
    assert!(live_rt.main_win().editor_focused);

    // 2. RawSource: direct Tab / Shift+Tab indentation and IME Tab preserve editor focus.
    let mut rt = TestWorkbench::new()
        .with_file("code.md", "```rust\nlet x = 1;\n```\n")
        .open_markdown("code.md")
        .live()
        .boot_ime_app((900.0, 650.0), true);
    rt.set_projection(pica_editor::ProjectionPolicy::RawSource);
    let doc_id = rt.active_doc();
    rt.place_caret(8);
    rt.focus_editor();

    rt.press_key(Key::Tab);
    assert_eq!(rt.doc_text(doc_id), "```rust\n  let x = 1;\n```\n");
    assert!(rt.main_win().editor_focused);

    for _ in 0..2 {
        rt.press(shift_key(Key::Tab));
        assert!(rt.main_win().editor_focused);
    }
    assert_eq!(rt.doc_text(doc_id), "```rust\nlet x = 1;\n```\n");

    rt.ime(rune::Ime::Enabled);
    rt.ime_frame(rune::Ime::Preedit(
        "中文".to_owned(),
        Some((6, 6)),
        Vec::new(),
    ));
    rt.press_key(Key::Tab);
    assert_eq!(rt.state.composition_text(), Some("中文"));
    assert!(rt.main_win().editor_focused);
}

#[test]
fn issue_488_nested_quotes_callouts_collapsible_toggle_and_container_hr() {
    let md = concat!(
        "> [!NOTE]- 折叠标题\n> 隐藏正文内容\n\n",
        "> 外层引用\n> > 内层嵌套引用\n\n",
        "> [!TIP]\n> > 卡片内引用\n\n",
        "> ---\n",
    );
    let mut rt = TestWorkbench::new()
        .with_file("quotes.md", md)
        .open_markdown("quotes.md")
        .live()
        .boot_view((900.0, 650.0), true);
    rt.place_caret(md.len());

    assert!(rt.has_key("callout-fold-b0"));
    assert!(!rt.has_text("隐藏正文内容"));

    rt.click_frame("callout-fold-b0");
    assert!(rt.has_text("隐藏正文内容"));

    let outer_q = rt
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref().is_some_and(|t| t.contains("外层引用")))
        .expect("outer quote");
    let inner_q = rt
        .elements()
        .into_iter()
        .find(|e| {
            e.text
                .as_deref()
                .is_some_and(|t| t.contains("内层嵌套引用"))
        })
        .expect("inner quote");
    assert!(inner_q.rect[0] > outer_q.rect[0] + 10.0);
}

#[test]
fn issue_489_math_nested_prefix_stripping_paren_inline_bracket_block_and_multi_tag() {
    use crate::rich_islands::{block_math_body_text, inline_math_spans, strip_latex_tag};

    let src = "行内 \\(a + b\\) 与单行 $$ E = mc^2 $$\n";
    let rope = Rope::from(src);
    let tree = pica_markdown::SyntaxTree::parse(&rope, pica_markdown::DialectFlags::pica());
    let map = pica_editor::ViewportProjection::new(
        &rope,
        &tree,
        ProjectionPolicy::LiveWysiwyg,
        &[],
        None,
    );
    let block = pica_editor::present_block(&rope, &tree, &map, 0).unwrap();
    let spans = inline_math_spans(&rope, &block.leaves[0].runs);
    assert_eq!(spans.len(), 2);
    assert!(!spans[0].display && spans[1].display);

    for nested_math in [
        "> $$\n> x^2 + y^2\n> = z^2\n> $$\n",
        "> \\[\n> x^2 + y^2\n> = z^2\n> \\]\n",
    ] {
        let r = Rope::from(nested_math);
        let t = pica_markdown::SyntaxTree::parse(&r, pica_markdown::DialectFlags::pica());
        let m =
            pica_editor::ViewportProjection::new(&r, &t, ProjectionPolicy::LiveWysiwyg, &[], None);
        let b = pica_editor::present_block(&r, &t, &m, 0).unwrap();
        let body = block_math_body_text(&r, &b.leaves[0].runs).expect("math body");
        assert!(!body.contains('>') && body.contains("x^2 + y^2") && body.contains("= z^2"));
    }

    let aligned = "a = b \\tag{1} \\\\\nc = d \\tag*{2a}";
    assert_eq!(extract_latex_tag(aligned).as_deref(), Some("(1), 2a"));
    let stripped = strip_latex_tag(aligned);
    assert!(
        !stripped.contains("\\tag") && stripped.contains("a = b") && stripped.contains("c = d")
    );
    let nested_tag = "x = y \\tag{\\text{Eq. 1}} \\\\\nz = w \\tag{a_{1}}";
    assert_eq!(
        extract_latex_tag(nested_tag).as_deref(),
        Some("(\\text{Eq. 1}), (a_{1})")
    );
    let stripped_nested = strip_latex_tag(nested_tag);
    assert!(
        !stripped_nested.contains("\\tag")
            && !stripped_nested.contains('}')
            && stripped_nested.contains("x = y")
            && stripped_nested.contains("z = w"),
        "nested-brace tag stripping must not leave stray braces: {stripped_nested}"
    );

    let no_dollar = "段落含 \\(\\alpha + \\beta\\)\n\n\\[\nE = mc^2\n\\]\n";
    let r = Rope::from(no_dollar);
    let t = pica_markdown::SyntaxTree::parse(&r, pica_markdown::DialectFlags::pica());
    let theme = WorkbenchTheme::new(false);
    let sheet = DocumentStyleSheet::resolve(
        theme,
        &pica_settings::TypographySettings::default(),
        &pica_settings::SyntaxStylesSettings::default(),
    );
    let keys =
        crate::rich_islands::extract_math_keys_with_sheet(&r, &t, 0..10, theme, &sheet, 1.0, 16);
    assert_eq!(keys.len(), 2);
}

#[test]
fn issue_487_ordered_paren_delimiter_and_completed_task_rendering() {
    let mut rt = TestWorkbench::new()
        .with_file(
            "tasks.md",
            "1) 第一条\n2) 第二条\n\n- [x] 已完成事项\n- [ ] 待办事项\n",
        )
        .open_markdown("tasks.md")
        .live()
        .boot_view((900.0, 650.0), true);
    let doc_id = rt.active_doc();
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(texts.iter().any(|t| t == "1)") && texts.iter().any(|t| t == "2)"));

    let cb_key = rt
        .elements()
        .into_iter()
        .find(|e| e.role == "checkbox" && e.label.as_deref() == Some("Completed task"))
        .and_then(|e| e.key)
        .expect("checked task checkbox");
    rt.click_frame(&cb_key);
    assert!(rt.doc_text(doc_id).contains("- [ ] 已完成事项"));
    assert!(rt.main_win().editor_focused);
}

#[test]
fn issue_496_inline_math_uses_native_inline_image_with_bleed_and_click_reveal() {
    let src = "普通文本段落\n\n前面有文字 $x^2 + 1$ 后面有文字\n";
    let (temp, state, ids) = TestWorkbench::new()
        .with_file("math.md", src)
        .open_markdown("math.md")
        .live()
        .into_state_and_ids();
    let doc_id = ids[0];
    let (sheet, scale) = {
        let view = state.view(Some(MAIN_WINDOW_KEY)).unwrap();
        (
            crate::settings_host::applied_stylesheet(&view, false),
            view.window.display_scale.max(1.0),
        )
    };
    assert!(
        inline_math_image_sized_mode(
            &state.app.islands.math,
            "x^2 + 1",
            false,
            sheet.inline_math_size(&LeafKind::Paragraph),
            sheet.block_for_leaf(&LeafKind::Paragraph).color,
            scale,
            true,
        )
        .is_some()
    );

    let mut rt = TestRuntime::boot_app(Some(temp), state, (900.0, 650.0), true, false);
    assert!(!rt.has_key_prefix("inline-math-"));
    let k0 = crate::document::stable_leaf_key(
        rt.main_win()
            .virtual_height_table
            .borrow()
            .stable_id(doc_id, 0),
        0,
    );
    let k2 = crate::document::stable_leaf_key(
        rt.main_win()
            .virtual_height_table
            .borrow()
            .stable_id(doc_id, 2),
        0,
    );
    let plain_leaf = rt.element_rect(&k0);
    let math_leaf = rt.element_rect(&k2);
    assert!((math_leaf[3] - plain_leaf[3]).abs() <= 4.0);

    let (mx, my) = (
        math_leaf[0] + math_leaf[2] * 0.14,
        math_leaf[1] + math_leaf[3] * 0.5,
    );
    rt.pointer_down(mx, my);
    rt.pointer_up(mx, my);
    rt.settle_frames(8);
    assert!(rt.caret_head(doc_id) >= src.find("前面有文字").unwrap());
}

#[test]
fn issue_490_table_active_cell_math_popover_and_cmd_a_selection_preserve_2d_grid() {
    let md = concat!(
        "Intro\n\n",
        "| Col A | Col B |\n",
        "| --- | --- |\n",
        "| Line 1<br>Line 2 | Formula $a^2 + b^2$ |\n",
        "| ![](empty.png) | [[term:Alpha]] |\n\n",
        "*[Alpha]: First letter.\n",
    );
    let (temp, state, ids) = TestWorkbench::new()
        .enable_all_plugins()
        .with_binary_files(&[("empty.png", crate::test_support::MINIMAL_PNG_BYTES)])
        .with_file("tbl.md", md)
        .open_markdown("tbl.md")
        .live()
        .into_state_and_ids();
    let doc_id = ids[0];
    let mut rt = TestRuntime::boot_app(Some(temp), state, (960.0, 680.0), true, false);
    rt.settle_until(2_000, 6, |r| {
        matches!(
            r.state.app.islands.media.snapshot("tbl.md", "empty.png"),
            Some(crate::rich_islands::MediaSlot::ImageReady { .. })
        )
    });
    assert!(
        matches!(
            rt.state.app.islands.media.snapshot("tbl.md", "empty.png"),
            Some(crate::rich_islands::MediaSlot::ImageReady { .. })
        ),
        "media store must detect and decode inline images inside 2D table cells"
    );
    let img_el = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k.ends_with("-img-0")))
        .expect("empty-alt table image must render non-blank thumbnail");
    assert!(img_el.rect[2] >= 16.0 && img_el.rect[3] >= 16.0);

    // 1. Place caret strictly inside `$a^2 + b^2$` inside the 2D table cell ->
    //    2D table stays rendered AND live floating math preview mounts non-collapsed!
    let formula_off = md.find("a^2").unwrap() + 1;
    rt.place_caret(formula_off);
    rt.settle_frames(6);
    assert!(
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.role == "table"),
        "2D table must stay rendered while editing cell math"
    );
    let preview = rt
        .elements()
        .into_iter()
        .find(|e| {
            !e.exiting
                && e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("math-live-preview-"))
        })
        .unwrap_or_else(|| {
            let keys: Vec<_> = rt
                .elements()
                .into_iter()
                .filter_map(|e| (!e.exiting).then_some(e.key).flatten())
                .collect();
            panic!(
                "live math preview popover must mount for active table cell formula; keys={keys:?}"
            );
        });
    assert!(
        preview.rect[2] >= 20.0 && preview.rect[3] >= 16.0,
        "table cell math preview must not collapse: {:?}",
        preview.rect
    );

    // 2. Click `[[term:Alpha]]` chip inside inactive table cell -> opens definition popover.
    let term_key = rt
        .find_key_prefix("glossary-term-")
        .expect("glossary term chip in table");
    rt.click_frame(&term_key);
    assert!(rt.main_win().sub.definition_popover.is_some());

    // 3. `Cmd/Ctrl+A` selects entire document: 2D table stays rendered AND marks cells selected!
    rt.with_tx(|s, _| {
        s.select_all();
    });
    let els = rt.elements();
    assert!(
        els.iter().any(|e| !e.exiting && e.role == "table"),
        "Cmd/Ctrl+A must keep 2D table rendered"
    );
    let selected_cells = els
        .iter()
        .filter(|e| !e.exiting && (e.role == "cell" || e.role == "columnheader") && e.item_selected)
        .count();
    assert_eq!(selected_cells, 6);
    assert_eq!(rt.doc_text(doc_id), md);
}

#[test]
fn issue_491_sup_sub_entities_safe_html_folds_and_custom_block_markdown() {
    // 1. Baseline offset helpers raise superscripts (+) and lower subscripts (-).
    let sup_off = baseline_offset_for_style(RunStyle::SUPERSCRIPT, 15.0, 24.0).unwrap();
    let sub_off = baseline_offset_for_style(RunStyle::SUBSCRIPT, 15.0, 24.0).unwrap();
    assert!(sup_off > 0.0, "superscript must raise baseline: {sup_off}");
    assert!(sub_off < 0.0, "subscript must lower baseline: {sub_off}");

    let md = concat!(
        "Setext Title\n",
        "===\n\n",
        "[ref]: https://example.com\n\n",
        "<!-- hidden html comment -->\n\n",
        "Entities &amp; &mdash; &copy; &#35; &#x1F600; and code `&amp;` plus x^2^ H~2~O.\n\n",
        "Safe <kbd>Ctrl</kbd>+<kbd>K</kbd> <u>under</u> <mark>hi</mark> <sup>2</sup> <sub>i</sub> line1<br>line2.\n\n",
        "<details>\n<summary>Single Details</summary>\n**Bold** inside single details.\n</details>\n\n",
        "<details>\n<summary>Multi Details</summary>\n\nParagraph inside multi details.\n\n</details>\n\n",
        "    let indented_code = 42;\n\n",
        "Footnote ref[^1].\n\n",
        "[^1]: Footnote body text.\n\n",
        ":::card Card Title\n",
        "**Bold** and *italic* and `code` &mdash; item\n\n",
        "- List bullet inside card\n",
        ":::\n",
    );
    let (temp, mut state, ids) = TestWorkbench::new()
        .with_file("syntax.md", md)
        .open_markdown("syntax.md")
        .live()
        .into_state_and_ids();
    let doc_id = ids[0];
    state
        .windows
        .get_mut(MAIN_WINDOW_KEY)
        .unwrap()
        .sub
        .workspace_custom_syntax
        .block
        .push(pica_markdown::CustomBlockRule::preset_card());
    let mut rt = TestRuntime::boot_app(Some(temp), state, (980.0, 1200.0), true, false);

    // Place caret at the very start of the Setext title so later blocks are unrevealed.
    rt.place_caret(0);
    let els = rt.elements();

    // 2. LinkRefDef and HTML comment blocks collapse cleanly to 0px height (no ghost gap!).
    let ref_block = rt.element_rect(&block_key_for_window(rt.main_win(), doc_id, 2));
    let comment_block = rt.element_rect(&block_key_for_window(rt.main_win(), doc_id, 4));
    assert_eq!(ref_block[3], 0.0, "hidden LinkRefDef must have 0 height");
    assert_eq!(
        comment_block[3], 0.0,
        "hidden HTML comment must have 0 height"
    );

    // 3. HTML entities decode in Live unrevealed text while inline code stays literal `&amp;`.
    let entity_el = els
        .iter()
        .find(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains("Entities")))
        .expect("entities leaf");
    let entity_text = entity_el.text.as_deref().unwrap();
    assert!(entity_text.contains("Entities & — © # 😀"));
    assert!(entity_text.contains("code &amp;"));
    assert!(!entity_text.contains("&mdash;"));

    // Stepping strictly inside `&mdash;` reveals raw entity without mutating Rope.
    let mdash_pos = md.find("&mdash;").unwrap() + 2;
    rt.place_caret(mdash_pos);
    let revealed_entity = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains("Entities")))
        .and_then(|e| e.text)
        .unwrap();
    assert!(revealed_entity.contains("&mdash;"));
    assert_eq!(rt.doc_text(doc_id), md);

    // Move caret back to start so safe HTML & footnote def are unrevealed.
    rt.place_caret(0);
    let els = rt.elements();

    // 4. Safe inline HTML renders without raw `<kbd>`/`<u>`/`<mark>`/`<sup>`/`<sub>`/`<br>` tags!
    let safe_el = els
        .iter()
        .find(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains("Safe ")))
        .expect("safe inline html leaf");
    let safe_txt = safe_el.text.as_deref().unwrap();
    assert!(safe_txt.contains("Ctrl+K under hi 2 i line1\nline2."));
    assert!(!safe_txt.contains("<kbd>"));
    assert!(!safe_txt.contains("<br>"));

    // 5. Single-block and multi-block `<details>` toggle cleanly on click.
    let details_toggles = rt.keys_with_prefix("html-details-toggle-");
    assert_eq!(
        details_toggles.len(),
        2,
        "both single and multi <details> must mount"
    );
    assert!(
        !els.iter().any(|e| !e.exiting
            && e.text
                .as_deref()
                .is_some_and(|t| t.contains("inside single details"))),
        "closed <details> must hide body initially"
    );
    assert!(
        !els.iter().any(|e| !e.exiting
            && e.text
                .as_deref()
                .is_some_and(|t| t.contains("Paragraph inside multi details"))),
        "closed multi-block <details> must hide interior paragraphs"
    );
    rt.click_frame(&details_toggles[0]);
    rt.click_frame(&details_toggles[1]);
    let expanded_els = rt.elements();
    assert!(
        expanded_els.iter().any(|e| !e.exiting
            && e.text
                .as_deref()
                .is_some_and(|t| t.contains("Bold inside single details.") && !t.contains("**"))),
        "expanded single <details> must render Markdown body without raw **"
    );
    assert!(
        expanded_els.iter().any(|e| !e.exiting
            && e.text
                .as_deref()
                .is_some_and(|t| t.contains("Paragraph inside multi details."))),
        "expanded multi-block <details> must reveal interior paragraph"
    );

    // 6. 4-space indented code block hides 4 leading spaces in rendered text.
    let code_el = expanded_els
        .iter()
        .find(|e| {
            !e.exiting
                && e.text
                    .as_deref()
                    .is_some_and(|t| t.contains("let indented_code"))
        })
        .expect("indented code leaf");
    assert_eq!(code_el.text.as_deref(), Some("let indented_code = 42;"));

    // 7. Footnote definition renders quiet badge when folded, hides badge when revealed.
    assert!(rt.has_key_prefix("footnote-def-badge-"));
    let fn_def_off = md.find("Footnote body").unwrap();
    rt.place_caret(fn_def_off);
    assert!(!rt.has_key_prefix("footnote-def-badge-"));

    // 8. Custom syntax `:::card` body renders standard Markdown (bold/italic/code/list/entity)!
    rt.place_caret(0);
    let card_els = rt.elements();
    assert!(
        card_els.iter().any(|e| !e.exiting
            && e.text.as_deref().is_some_and(
                |t| t.contains("Bold and italic and code — item") && !t.contains("**")
            )),
        "custom block card body must render standard Markdown without raw ** or &mdash;"
    );
    assert!(
        card_els.iter().any(|e| !e.exiting
            && e.text
                .as_deref()
                .is_some_and(|t| t.contains("List bullet inside card"))),
        "custom block card must render standard Markdown list items"
    );
}

#[test]
fn issue_492_outer_edge_reveal_non_jitter_and_code_block_language_picker() {
    let md = "Hello **bold** world\n\n```\nfn main() {}\n```\n";
    let (temp, state, ids) = TestWorkbench::new()
        .with_file("edit.md", md)
        .open_markdown("edit.md")
        .live()
        .into_state_and_ids();
    let doc_id = ids[0];
    let mut rt = TestRuntime::boot_app(Some(temp), state, (920.0, 640.0), true, false);

    // 1. Caret at outer right edge `Hello **bold**| world` keeps `**` folded (zero jitter!).
    let right_edge = md.find("** world").unwrap() + 2;
    rt.place_caret(right_edge);
    let k0 = crate::document::stable_leaf_key(
        rt.main_win()
            .virtual_height_table
            .borrow()
            .stable_id(doc_id, 0),
        0,
    );
    assert_eq!(rt.element(&k0).text.as_deref(), Some("Hello bold world"));
    // Caret strictly inside `Hello **bo|ld** world` reveals raw `**bold**`.
    let inside = md.find("bold").unwrap() + 2;
    rt.place_caret(inside);
    assert_eq!(
        rt.element(&k0).text.as_deref(),
        Some("Hello **bold** world")
    );

    // 2. Click fenced code block language badge -> opens picker -> selecting `rust` rewrites fence!
    rt.place_caret_at("fn main");
    let lang_btn = rt
        .find_key_prefix("code-lang-btn-")
        .expect("clickable language badge on fenced code block");
    rt.click_frame(&lang_btn);
    assert!(rt.has_key("code-lang-popover"));
    rt.click_frame("code-lang-opt-rust");
    assert!(!rt.has_key("code-lang-popover"));
    assert!(
        rt.doc_text(doc_id).contains("```rust\nfn main() {}\n```"),
        "language picker must rewrite fenced code block info string: {:?}",
        rt.doc_text(doc_id)
    );
}

#[test]
fn issue_441_titlebar_launcher_button_exposes_clear_bilingual_semantics_and_opens_launcher() {
    for (locale, expected_label, expected_help) in [
        ("en", "Open Launcher", "Open Launcher / Switch Workspace"),
        ("zh-CN", "打开启动台", "打开启动台 / 切换工作区"),
    ] {
        let _guard = crate::i18n::with_test_locale(locale);
        let mut rt = TestWorkbench::new()
            .with_file("note.md", "# Note\n")
            .open_markdown("note.md")
            .boot((920.0, 640.0), false);

        // 1. Workspace mode: folder icon button has explicit Launcher / Switch Workspace semantics.
        rt.open_navigation();
        let btn = rt.element(crate::window::TITLEBAR_OPEN_LAUNCHER_KEY);
        assert_eq!(btn.role, "button");
        assert!(btn.focusable);
        assert_eq!(btn.label.as_deref(), Some(expected_label));
        assert_eq!(btn.help.as_deref(), Some(expected_help));

        // 2. Quick Note (`hide_ws_chrome`) mode: text button preserves key, label, and hover help.
        rt.with_tx(|s, tx| crate::workbench_host::start_quick_note(s, MAIN_WINDOW_KEY, tx));
        rt.frame(FRAME_DT);
        let qn_btn = rt.element(crate::window::TITLEBAR_OPEN_LAUNCHER_KEY);
        assert_eq!(qn_btn.role, "button");
        assert_eq!(qn_btn.label.as_deref(), Some(expected_label));
        assert_eq!(qn_btn.help.as_deref(), Some(expected_help));

        // 3. Clicking the button returns directly to the Workspace Launcher.
        rt.click_frame(crate::window::TITLEBAR_OPEN_LAUNCHER_KEY);
        assert!(
            !rt.state.has_workspace,
            "clicking titlebar-open-launcher must return to Workspace Launcher ({locale})"
        );
    }
}

#[test]
fn issue_525_opening_long_file_from_short_file_stays_at_top() {
    for is_virtual in [false, true] {
        for policy in [
            ProjectionPolicy::LiveWysiwyg,
            ProjectionPolicy::Reading,
            ProjectionPolicy::RawSource,
        ] {
            let short_a = "---\ntitle: Short A\n---\n\n# Short Doc A\n\nBrief body.\n";
            let mut long_b = String::from("---\ntitle: Long B\n---\n\n# Top Heading Doc B\n\n");
            let para_count = if is_virtual { 90 } else { 28 };
            for i in 0..para_count {
                long_b.push_str(&format!(
                    "Paragraph {i}: long body line ensuring document height far exceeds viewport.\n\n"
                ));
            }
            long_b.push_str("## Final Footer B\n");

            let mut rt = TestWorkbench::new()
                .with_file("short_a.md", short_a)
                .with_file("long_b.md", &long_b)
                .open_markdown("short_a.md")
                .projection(policy)
                .boot_view((960.0, 560.0), false);
            rt.settle();

            if !policy.is_read_only() {
                assert!(
                    rt.has_key(TRAILING_CARET_KEY),
                    "short doc with trailing newline should mount {TRAILING_CARET_KEY}"
                );
            }
            assert!(
                rt.main_win().editor_scroll_y.get().abs() <= 0.5,
                "initial short doc should start at scroll_y=0"
            );

            // Open long Doc B while trailing caret & frontmatter of Doc A were visible at top.
            rt.with_tx(|s, tx| {
                crate::workbench_host::open_workspace_path(
                    s,
                    MAIN_WINDOW_KEY,
                    "long_b.md",
                    false,
                    tx,
                )
                .unwrap();
            });
            rt.settle();

            if is_virtual {
                assert!(
                    rt.has_key("document-virtual-blocks"),
                    "expected virtualized path for {para_count}-block document"
                );
            }
            let scroll_y = rt.main_win().editor_scroll_y.get();
            assert!(
                scroll_y.abs() <= 0.5,
                "opening long_b.md (virtual={is_virtual}, policy={policy:?}) must stay at top (scroll_y=0), got {scroll_y}"
            );
            let vp = rt.element_rect("document-scroll");
            let top_el = rt
                .elements()
                .into_iter()
                .find(|e| {
                    !e.exiting
                        && e.text
                            .as_deref()
                            .is_some_and(|t| t.contains("Top Heading Doc B"))
                })
                .expect("top heading of newly opened long_b.md must be mounted and visible");
            assert!(
                top_el.rect[1] >= vp[1] - 2.0 && top_el.rect[1] < vp[1] + vp[3],
                "top heading must be inside viewport {vp:?}, got rect {:?}",
                top_el.rect
            );
        }
    }
}

#[test]
fn issue_525_opening_new_file_from_scrolled_doc_resets_scroll_and_restores_outgoing() {
    let mut doc_a = String::from("# Document A Top\n\n");
    for i in 0..90 {
        doc_a.push_str(&format!(
            "Doc A paragraph {i}: enough lines to scroll deeply down the document.\n\n"
        ));
    }
    let mut doc_b = String::from("# Document B Top\n\n");
    for i in 0..30 {
        doc_b.push_str(&format!(
            "Doc B paragraph {i}: fresh file that must always open at scroll_y = 0.\n\n"
        ));
    }

    let mut txt_c = String::from("Plain text line 0\n");
    for i in 1..40 {
        txt_c.push_str(&format!("Plain text line {i}\n"));
    }

    let mut rt = TestWorkbench::new()
        .with_file("doc_a.md", &doc_a)
        .with_file("doc_b.md", &doc_b)
        .with_file("notes.txt", &txt_c)
        .open_markdown("doc_a.md")
        .live()
        .boot_view((960.0, 560.0), false);
    rt.settle();

    let doc_a_id = rt.active_doc();
    let slot = rt.main_win().sub.dock.active_pane;

    // Scroll Doc A deeply down (> 800 px).
    rt.with_tx(|_, tx| {
        tx.scroll_to_instant("document-scroll", 0.0, 1200.0);
    });
    rt.settle();
    let scrolled_a = rt.main_win().editor_scroll_y.get();
    assert!(
        scrolled_a > 800.0,
        "expected Doc A to scroll past 800px, got {scrolled_a}"
    );

    // Open brand-new Doc B via open_workspace_path -> must open strictly at scroll_y = 0.0.
    rt.with_tx(|s, tx| {
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "doc_b.md", false, tx)
            .unwrap();
    });
    rt.settle();

    let scroll_b = rt.main_win().editor_scroll_y.get();
    assert!(
        scroll_b.abs() <= 0.5,
        "brand-new Doc B must open at scroll_y=0.0, got {scroll_b}"
    );
    let vp = rt.element_rect("document-scroll");
    let b_top = rt
        .elements()
        .into_iter()
        .find(|e| {
            !e.exiting
                && e.text
                    .as_deref()
                    .is_some_and(|t| t.contains("Document B Top"))
        })
        .expect("Document B Top heading must be visible at top of viewport");
    assert!(
        b_top.rect[1] >= vp[1] - 2.0 && b_top.rect[1] < vp[1] + vp[3],
        "Doc B top heading must sit inside viewport {vp:?}, got {:?}",
        b_top.rect
    );

    // Switching back to Doc A restores Doc A's saved scroll position (> 800 px).
    rt.with_tx(|s, tx| {
        crate::workbench_host::activate_pane_tab(
            s,
            MAIN_WINDOW_KEY,
            slot,
            &crate::dock::PaneTab::Document(doc_a_id),
            tx,
        );
    });
    rt.settle();

    let restored_a = rt.main_win().editor_scroll_y.get();
    assert!(
        restored_a > 800.0,
        "switching back to Doc A must restore saved scroll position (> 800px), got {restored_a}"
    );

    // Opening a brand-new plain-text source file from scrolled Doc A also resets to scroll_y = 0.0.
    rt.with_tx(|s, tx| {
        let txt_path = s.workspace.resolve("notes.txt").unwrap();
        crate::workbench_host::open_source_text_path(s, MAIN_WINDOW_KEY, &txt_path, false, tx)
            .unwrap();
    });
    rt.settle();
    let scroll_txt = rt.main_win().editor_scroll_y.get();
    assert!(
        scroll_txt.abs() <= 0.5,
        "newly opened plain-text source file must open at scroll_y=0.0, got {scroll_txt}"
    );
}

#[test]
fn issue_525_following_link_with_heading_fragment_scrolls_to_target_heading() {
    for (is_virtual, reading) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut target = String::from("# Target Overview\n\n");
        let filler = if is_virtual { 75 } else { 24 };
        for i in 0..filler {
            target.push_str(&format!(
                "Filler section {i} pushing the target heading well below the first viewport.\n\n"
            ));
        }
        target.push_str("## Deep Target Section\n\nDestination body copy.\n");

        let mut rt = TestWorkbench::new()
            .with_file(
                "index.md",
                "# Index\n\n[Jump](target.md#deep-target-section)\n",
            )
            .with_file("target.md", &target)
            .open_markdown("index.md")
            .projection(if reading {
                ProjectionPolicy::Reading
            } else {
                ProjectionPolicy::LiveWysiwyg
            })
            .boot_view((960.0, 520.0), false);
        rt.settle();

        rt.with_tx(|s, tx| {
            crate::workbench_host::follow_document_link(
                s,
                MAIN_WINDOW_KEY,
                "target.md#deep-target-section",
                tx,
            );
        });
        rt.settle();

        let id = rt.active_doc();
        let expected_offset = target.find("## Deep Target Section").unwrap();
        assert_eq!(
            rt.caret_head(id),
            expected_offset,
            "follow_document_link must move caret to target heading (virtual={is_virtual})"
        );
        let scroll_y = rt.main_win().editor_scroll_y.get();
        assert!(
            scroll_y > 300.0,
            "follow_document_link with #heading must scroll down to target heading (virtual={is_virtual}), got {scroll_y}"
        );
        let vp = rt.element_rect("document-scroll");
        let heading_el = rt
            .elements()
            .into_iter()
            .find(|e| {
                !e.exiting
                    && e.text
                        .as_deref()
                        .is_some_and(|t| t.contains("Deep Target Section"))
            })
            .expect("target heading element must be mounted and visible");
        assert!(
            heading_el.rect[1] >= vp[1] - 4.0 && heading_el.rect[1] < vp[1] + vp[3],
            "target heading must lie within viewport {vp:?}, got {:?}",
            heading_el.rect
        );
    }
}
