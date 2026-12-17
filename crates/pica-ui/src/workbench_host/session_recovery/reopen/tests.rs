use super::*;
use crate::state::MAIN_WINDOW_KEY;
use crate::test_support::{TestRuntime, TestWorkbench, cmd_shift_key};
use pica_editor::ProjectionPolicy;

fn notes(rows: usize) -> TestRuntime {
    TestWorkbench::new()
        .unwatched()
        .with_file("source.md", "Source row\n\n".repeat(300))
        .with_file("other.md", "Another row\n\n".repeat(rows))
        .open_markdown("source.md")
        .live()
        .boot_strict((1410., 790.), false)
}
fn visit(rt: &mut TestRuntime) {
    rt.with_tx(|s, tx| open_workspace_path(s, MAIN_WINDOW_KEY, "other.md", false, tx).unwrap());
    assert!(rt.settle_until(5000, 2, |r| {
        r.state.windows[MAIN_WINDOW_KEY].sub.pending_open.is_none()
    }));
    rt.settle();
    assert!(rt.active_text().starts_with("Another"));
}
fn remember(rt: &mut TestRuntime) {
    rt.set_projection(ProjectionPolicy::Reading);
    rt.select_range(364..371);
    assert_eq!(rt.state.selected_text().as_deref(), Some("Another"));
    rt.with_tx(|s, tx| {
        let key = s.windows[MAIN_WINDOW_KEY].active_scroll_key();
        tx.scroll_to_instant(key, 0., 1135.);
    });
    rt.settle_frames(5);
    assert!((rt.main_win().editor_scroll_y.get() - 1135.).abs() < 2.);
}
fn reopen(rt: &mut TestRuntime) {
    rt.press(cmd_shift_key('t'));
    assert!(rt.settle_until(5000, 2, |r| {
        r.state.windows[MAIN_WINDOW_KEY].sub.pending_open.is_none()
    }));
    rt.settle();
}
#[test]
fn reopen_restores_the_original_split_selection_scroll_and_read_only_mode() {
    for rows in [170, 14000] {
        let mut rt = notes(rows);
        let first = rt.main_win().sub.dock.active_pane;
        rt.press_cmd('\\');
        rt.settle();
        let right = rt.main_win().sub.dock.active_pane;
        assert_ne!(first, right);
        visit(&mut rt);
        remember(&mut rt);
        rt.press_cmd('w');
        rt.settle();
        assert_eq!(rt.state.workspace.open_documents().count(), 1);
        rt.with_tx(|s, tx| {
            dispatch_command_effect(s, MAIN_WINDOW_KEY, CommandEffect::FocusNextPane, tx)
        });
        rt.settle();
        assert_eq!(rt.main_win().sub.dock.active_pane, first);
        reopen(&mut rt);
        assert_eq!(rt.main_win().sub.dock.active_pane, right);
        assert_eq!(rt.state.selected_text().as_deref(), Some("Another"));
        assert_eq!(rt.state.projection(), Some(ProjectionPolicy::Reading));
        assert!(
            (rt.main_win().editor_scroll_y.get() - 1135.).abs() < 2.,
            "rows={rows} got={}",
            rt.main_win().editor_scroll_y.get()
        );
    }
}
#[test]
fn a_retired_pane_does_not_rewind_the_other_copy_or_erase_its_edits() {
    let mut rt = notes(600);
    visit(&mut rt);
    let other = rt.active_doc();
    rt.press_cmd('\\');
    rt.settle();
    // Close the only tab in the new pane, leaving the same document on the left.
    remember(&mut rt);
    rt.press_cmd('w');
    rt.settle();
    assert_eq!(rt.main_win().sub.dock.pane_count(), 1);
    rt.focus_editor();
    rt.place_caret(0);
    rt.press_key(rune::Key::Text("Edit ".into()));
    assert!(rt.active_text().starts_with("Edit Another"));
    reopen(&mut rt);
    assert_eq!(rt.active_doc(), other);
    assert_eq!(rt.caret_head(other), 5);
    assert!(rt.active_text().starts_with("Edit Another"));
    assert_eq!(rt.state.projection(), Some(ProjectionPolicy::LiveWysiwyg));
}
#[test]
fn replacing_a_deleted_closed_file_skips_to_the_next_live_tab() {
    let mut rt = notes(170);
    visit(&mut rt);
    rt.press_cmd('w');
    rt.settle();
    rt.press_cmd('w');
    rt.settle();
    std::fs::remove_file(rt.root().join("source.md")).unwrap();
    reopen(&mut rt);
    assert!(rt.active_text().starts_with("Another"));
}
