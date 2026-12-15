use super::*;
use crate::state::{MAIN_WINDOW_KEY, WorkbenchRead};
use crate::test_support::{TestRuntime, TestWorkbench};
use pica_buffer::BufferOffset;

fn boot() -> TestRuntime {
    let mut rt = TestWorkbench::new()
        .unwatched()
        .with_file("source.md", "Source")
        .with_file("other.md", "Other")
        .with_file(
            "large.md",
            format!(
                "Known target\n\n{}",
                "A row of text to compare.\n\n".repeat(8000)
            ),
        )
        .open_markdown("source.md")
        .live()
        .boot_strict((1400., 760.), true);
    rt.main_win_mut().search_open = true;
    rt.settle();
    rt
}

fn start(rt: &mut TestRuntime, leave: bool) {
    rt.with_tx(|s, tx| {
        let path = s.workspace.resolve("large.md").unwrap();
        let hit = OpenRequest::new(path, Some(BufferOffset::new(6)..BufferOffset::new(12)));
        open(s, MAIN_WINDOW_KEY, &hit, true, tx).unwrap();
        let w = &s.windows[MAIN_WINDOW_KEY];
        assert!(
            w.sub
                .pending_open
                .as_ref()
                .is_some_and(|p| p.search_request.is_some())
        );
        assert_eq!(w.sub.dock.pane_count(), 1);
        if leave {
            s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().search_open = false;
        }
    });
}

#[test]
fn large_comparison_attaches_only_after_read_and_lands_on_the_hit() {
    let mut rt = boot();
    let source = rt.active_doc();
    start(&mut rt, false);
    assert!(rt.settle_until(4000, 4, |r| {
        r.state.windows[MAIN_WINDOW_KEY].comparison.is_some()
    }));
    assert_eq!(rt.state.selected_text().as_deref(), Some("target"));
    assert_ne!(rt.active_doc(), source);
    assert!(rt.state.projection().unwrap().is_read_only());
    assert_eq!(rt.doc_text(source), "Source");
}

#[test]
fn leaving_search_while_loading_never_opens_an_unwanted_note() {
    let mut rt = boot();
    let source = rt.active_doc();
    start(&mut rt, true);
    assert!(rt.settle_until(4000, 4, |r| {
        r.state.windows[MAIN_WINDOW_KEY].sub.pending_open.is_none()
    }));
    assert_eq!(rt.active_doc(), source);
    assert_eq!(rt.state.workspace.open_documents().count(), 1);
    assert_eq!(rt.main_win().sub.dock.pane_count(), 1);
    assert!(rt.main_win().sub.tasks.active().is_empty());
}

#[test]
fn ordinary_large_hits_and_comparison_hits_reveal_the_range_on_screen() {
    for alongside in [false, true] {
        for lead in [
            "一段很长的中文内容。".repeat(330),
            "实验记录。\n\n".repeat(5000),
            "> [!NOTE]- 海洋\n> ".to_owned(),
            "---\ntitle: ".to_owned(),
        ] {
            let tail = if lead.starts_with("---") {
                "\n---\n"
            } else {
                "\n\n"
            };
            let doc = format!("{lead}目标{tail}{}", "末尾正文\n\n".repeat(12000));
            let mut rt = TestWorkbench::new()
                .unwatched()
                .with_file("source.md", "Source")
                .with_file("large.md", &doc)
                .open_markdown("source.md")
                .live()
                .enable_all_plugins()
                .boot_strict((1390., 710.), false);
            rt.main_win_mut().search_open = true;
            rt.with_tx(|s, tx| {
                let path = s.workspace.resolve("large.md").unwrap();
                let range =
                    BufferOffset::new(lead.len())..BufferOffset::new(lead.len() + "目标".len());
                let hit = OpenRequest::new(path, Some(range));
                open(s, MAIN_WINDOW_KEY, &hit, alongside, tx).unwrap();
            });
            assert!(rt.settle_until(4000, 3, |r| {
                r.state.windows[MAIN_WINDOW_KEY].sub.pending_open.is_none()
            }));
            rt.settle_frames(40);
            assert_eq!(rt.state.selected_text().as_deref(), Some("目标"));
            assert_eq!(
                rt.main_win().sub.dock.pane_count(),
                if alongside { 2 } else { 1 }
            );
            let scroll_key = rt.main_win().active_scroll_key();
            let prefix = rt.main_win().active_pane_key_prefix();
            let [_, y, _, h] = rt.element_rect(&scroll_key);
            let sel_key = format!("{prefix}{}", crate::view::SELECTION_MARK);
            let (_, hit_y) = rt.find(&sel_key).unwrap_or_else(|| {
                panic!("missing hit: alongside={alongside} lead={}", lead.len())
            });
            assert!(
                hit_y >= y && hit_y <= y + h,
                "lead={} alongside={alongside} hit={hit_y} viewport={y}+{h}",
                lead.len()
            );
            if lead.starts_with("---") {
                let fm_key = format!("{prefix}frontmatter-card");
                assert!(!rt.has_key(&fm_key));
                rt.place_caret(lead.len() + "目标".len() + tail.len());
                rt.settle_frames(3);
                assert!(rt.has_key(&fm_key));
            }
        }
    }
}

fn short_peer(rt: &mut TestRuntime, file: &str) {
    rt.with_tx(|s, tx| {
        let path = s.workspace.resolve(file).unwrap();
        open(s, MAIN_WINDOW_KEY, &OpenRequest::new(path, None), true, tx).unwrap();
    });
    rt.settle_frames(5);
}

#[test]
fn ending_comparison_keeps_edited_and_pinned_tabs_without_a_close_prompt() {
    for edit in [true, false] {
        let mut rt = boot();
        let source = rt.active_doc();
        rt.place_caret(4);
        short_peer(&mut rt, "other.md");
        let second = rt.active_doc();
        assert_ne!(second, source);
        if edit {
            let pfx = rt.main_win().active_pane_key_prefix();
            rt.click_frame(&format!("{pfx}projection-control"));
            rt.click_settle(&format!("{pfx}projection-live"));
            rt.press_key(rune::Key::Text("Edited ".into()));
            assert_eq!(rt.active_text(), "Edited Other");
        } else {
            assert!(
                rt.main_win_mut()
                    .sub
                    .dock
                    .active_mut()
                    .unwrap()
                    .keep_preview(&PaneTab::Document(second))
            );
        }
        let pid = rt.main_win().active_pane_id(second).unwrap();
        start_next(&mut rt);
        rt.click_settle("knowledge-end");
        assert_eq!(rt.main_win().sub.dock.pane_count(), 1);
        assert_eq!(rt.active_doc(), source);
        assert_eq!(rt.caret_head(source), 4);
        assert_eq!(rt.state.workspace.open_documents().count(), 2);
        let dock = &rt.main_win().sub.dock;
        assert!(dock.closed.is_empty());
        assert_eq!(dock.active().unwrap().editor_panes.get(&second), Some(&pid));
        assert!(dock.active().unwrap().contains(&PaneTab::Document(second)));
        if edit {
            assert_eq!(rt.doc_text(second), "Edited Other");
        }
    }
}

fn start_next(rt: &mut TestRuntime) {
    short_peer(rt, "large.md");
    assert!(rt.settle_until(4000, 4, |r| {
        r.state.windows[MAIN_WINDOW_KEY].sub.pending_open.is_none()
    }));
    assert!(rt.active_text().starts_with("Known target"));
}

#[test]
fn comparison_leaves_a_scrolled_source_in_place() {
    for lines in [65, 4200] {
        let mut rt = TestWorkbench::new()
            .unwatched()
            .with_file("source.md", "Short row\n\n".repeat(lines))
            .with_file("other.md", "Peer")
            .open_markdown("source.md")
            .live()
            .boot_strict((1400., 760.), false);
        rt.main_win_mut().search_open = true;
        rt.settle();
        rt.with_tx(|_, tx| tx.scroll_to_instant("document-scroll", 0., 1120.));
        rt.settle_frames(6);
        let y = rt.main_win().editor_scroll_y.get();
        assert!(y > 900., "initial {y}");
        let slot = rt.main_win().sub.dock.active_pane;
        short_peer(&mut rt, "other.md");
        let inactive = rt.main_win().sub.dock.panes[&slot].scroll_y.get();
        let peer = rt.main_win().editor_scroll_y.get();
        rt.click_settle("knowledge-end");
        let back = rt.main_win().editor_scroll_y.get();
        assert!(
            peer.abs() < 1. && (inactive - y).abs() < 1. && (back - y).abs() < 1.,
            "rows={lines} source={y} inactive={inactive} peer={peer} back={back}"
        );
        assert!(rt.main_win().sub.dock.closed.is_empty());
    }
}

fn cycle(rt: &mut TestRuntime) {
    rt.with_tx(|s, tx| {
        crate::workbench_host::dispatch_command_effect(
            s,
            MAIN_WINDOW_KEY,
            crate::commands::CommandEffect::FocusNextPane,
            tx,
        );
    });
    rt.settle_frames(4);
}

#[test]
fn comparison_and_split_keep_their_viewports_on_focus_changes() {
    let _locale = crate::i18n::lock_global_locale_for_test();
    for compare in [true, false] {
        let mut rt = TestWorkbench::new()
            .unwatched()
            .with_file("source.md", "Source\n\n".repeat(4200))
            .with_file("peer.md", "Peer\n\n".repeat(3200))
            .open_markdown("source.md")
            .live()
            .boot_strict((1400., 760.), false);
        rt.main_win_mut().search_open = true;
        rt.settle();
        rt.with_tx(|_, tx| tx.scroll_to_instant("document-scroll", 0., 1270.));
        rt.settle_frames(3);
        let left = rt.main_win().editor_scroll_y.get();
        let source = rt.main_win().sub.dock.active_pane;
        if compare {
            short_peer(&mut rt, "peer.md");
        } else {
            rt.press_cmd('\\');
            rt.settle_frames(5);
        }
        let peer = rt.main_win().sub.dock.active_pane;
        assert_ne!(source, peer);
        rt.with_tx(|s, tx| {
            let key = s.windows[MAIN_WINDOW_KEY].active_scroll_key();
            tx.scroll_to_instant(key, 0., 3640.);
        });
        rt.settle_frames(4);
        let right = rt.main_win().editor_scroll_y.get();
        let check = |rt: &TestRuntime, active| {
            let w = rt.main_win();
            let l = w.sub.dock.panes[&source].scroll_y.get();
            let r = w.sub.dock.panes[&peer].scroll_y.get();
            assert_eq!(w.sub.dock.active_pane, active);
            assert!(
                (l - left).abs() < 3. && (r - right).abs() < 3.,
                "compare={compare} active={active:?} left={l}/{left} right={r}/{right}"
            );
            assert!((w.editor_scroll_y.get() - if active == source { l } else { r }).abs() < 1.);
        };
        check(&rt, peer);
        cycle(&mut rt);
        check(&rt, source);
        cycle(&mut rt);
        check(&rt, peer);
        let key = format!("{}-document-scroll", source.key());
        rt.click_settle(&key);
        check(&rt, source);
    }
}

#[test]
fn closing_comparison_keeps_a_comment_draft_and_returns_to_the_right_split() {
    let mut rt = boot();
    rt.press_cmd('\\');
    rt.settle_frames(5);
    let original = rt.main_win().sub.dock.active_pane;
    rt.place_caret(3);
    short_peer(&mut rt, "other.md");
    let id = rt.active_doc();
    rt.select_range(0..5);
    rt.press(crate::test_support::cmd_shift_key('m'));
    rt.settle();
    rt.press_key(rune::Key::Text("待确认".into()));
    rt.click_settle("pane-3-close-pane");
    assert_eq!(rt.main_win().sub.dock.pane_count(), 2);
    assert_eq!(rt.main_win().sub.dock.active_pane, original);
    assert_eq!(rt.caret_head(rt.active_doc()), 3);
    rt.with_tx(|s, tx| activate_pane_tab(s, MAIN_WINDOW_KEY, original, &PaneTab::Document(id), tx));
    rt.settle();
    let panel = &rt.main_win().sub.comments_panel;
    assert_eq!(panel.composer_body.text, "待确认");
    assert_eq!(panel.composer_anchor.as_ref().unwrap().doc_id, id);
    assert_eq!(rt.active_text(), "Other");
}

#[test]
fn escape_closes_find_before_comparison_and_close_tab_keeps_the_source() {
    for escape in [true, false] {
        let mut rt = boot();
        let source = rt.active_doc();
        rt.place_caret(4);
        short_peer(&mut rt, "other.md");
        rt.focus_editor();
        if escape {
            rt.press_cmd('f');
            rt.settle();
            assert!(rt.main_win().find.is_open());
            rt.press_key(rune::Key::Escape);
            rt.settle();
            assert!(!rt.main_win().find.is_open());
            assert!(rt.main_win().comparison_pair().is_some());
            rt.press_key(rune::Key::Escape);
        } else {
            rt.press_cmd('w');
        }
        rt.settle();
        assert!(rt.main_win().comparison_pair().is_none());
        assert_eq!(rt.main_win().sub.dock.pane_count(), 1);
        assert!(rt.main_win().sub.dock.closed.is_empty());
        assert_eq!(rt.active_doc(), source);
        assert_eq!(rt.caret_head(source), 4);
    }
}
