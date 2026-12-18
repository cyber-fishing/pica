use super::move_tab;
use crate::dock::PaneTab;
use crate::state::MAIN_WINDOW_KEY;
use crate::test_support::{TestRuntime, TestWorkbench};
use crate::workbench_host::{activate_pane_tab, open_tab_context_menu, open_workspace_path};

fn notes() -> TestRuntime {
    TestWorkbench::new()
        .unwatched()
        .with_file("a.md", "Shared reading\n\n".repeat(100))
        .with_file("b.md", "Independent reading\n\n".repeat(100))
        .open_markdown("a.md")
        .live()
        .boot_strict((1350., 760.), true)
}

fn scroll(rt: &mut TestRuntime, y: f32) {
    rt.with_tx(|s, tx| {
        let key = s.windows[MAIN_WINDOW_KEY].active_scroll_key();
        tx.scroll_to_instant(key, 0., y);
    });
    rt.settle_frames(4);
    assert!((rt.main_win().editor_scroll_y.get() - y).abs() < 2.);
}

#[test]
fn split_menu_and_shortcut_copy_the_view_and_keep_carets_independent() {
    for menu in [true, false] {
        let mut rt = notes();
        let id = rt.active_doc();
        let left = rt.main_win().sub.dock.active_pane;
        rt.place_caret(320);
        scroll(&mut rt, 1150.);
        if menu {
            rt.with_tx(|s, _| {
                open_tab_context_menu(s, MAIN_WINDOW_KEY, left, PaneTab::Document(id), [80., 80.])
            });
            rt.settle();
            rt.click_settle("tab-ctx-split-right");
        } else {
            rt.press_cmd('\\');
        }
        rt.settle();
        let right = rt.main_win().sub.dock.active_pane;
        assert_ne!(left, right);
        for slot in [left, right] {
            let p = &rt.main_win().sub.dock.panes[&slot];
            assert_eq!(p.active_tab(), Some(&PaneTab::Document(id)));
            assert!(
                (p.scroll_y.get() - 1150.).abs() < 2.,
                "menu={menu} slot={slot:?} y={}",
                p.scroll_y.get()
            );
        }
        assert_eq!(rt.caret_head(id), 320);
        rt.place_caret(420);
        rt.with_tx(|s, tx| move_tab(s, MAIN_WINDOW_KEY, right, PaneTab::Document(id), left, tx));
        rt.settle();
        assert_eq!(rt.caret_head(id), 320);
        assert_eq!(
            rt.state.workspace.document(id).unwrap().pane_ids().count(),
            2
        );
        assert_eq!(rt.main_win().sub.dock.panes[&right].tab_count(), 1);
    }
}

#[test]
fn moving_a_tab_preserves_the_viewport_of_each_document() {
    let mut rt = notes();
    let a = rt.active_doc();
    let left = rt.main_win().sub.dock.active_pane;
    scroll(&mut rt, 1220.);
    rt.press_cmd('\\');
    rt.settle();
    let right = rt.main_win().sub.dock.active_pane;
    scroll(&mut rt, 1110.);
    rt.with_tx(|s, tx| open_workspace_path(s, MAIN_WINDOW_KEY, "b.md", false, tx).unwrap());
    rt.settle();
    let b = rt.active_doc();
    scroll(&mut rt, 1650.);
    rt.with_tx(|s, tx| move_tab(s, MAIN_WINDOW_KEY, right, PaneTab::Document(b), left, tx));
    rt.settle_frames(4);
    assert_eq!(rt.active_doc(), b);
    assert_eq!(rt.main_win().sub.dock.active_pane, left);
    assert!((rt.main_win().editor_scroll_y.get() - 1650.).abs() < 2.);
    assert!((rt.main_win().sub.dock.panes[&right].scroll_y.get() - 1110.).abs() < 2.);
    rt.with_tx(|s, tx| activate_pane_tab(s, MAIN_WINDOW_KEY, left, &PaneTab::Document(a), tx));
    rt.settle_frames(4);
    assert!((rt.main_win().editor_scroll_y.get() - 1220.).abs() < 2.);
}

#[test]
fn command_availability_tracks_open_panes_and_recently_closed_tabs() {
    use crate::commands::{CommandId, availability};
    let mut rt = notes();
    assert!(availability(&rt.state, CommandId::FocusNextPane).is_err());
    assert!(availability(&rt.state, CommandId::ReopenClosedTab).is_err());
    for _ in 1..crate::dock::MAX_PANES {
        assert!(availability(&rt.state, CommandId::SplitRight).is_ok());
        rt.press_cmd('\\');
        rt.settle_frames(4);
        assert!(availability(&rt.state, CommandId::FocusNextPane).is_ok());
    }
    assert!(availability(&rt.state, CommandId::SplitRight).is_err());
    rt.press_cmd('w');
    rt.settle();
    assert!(availability(&rt.state, CommandId::ReopenClosedTab).is_ok());
    assert!(availability(&rt.state, CommandId::SplitRight).is_ok());
}
