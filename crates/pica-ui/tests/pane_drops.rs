//! Dropping tree files and tabs on editor panes: onto a tab strip, onto the
//! body (centre or edge) and the four-pane cap, with real pointer drags.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "clippy's allow-*-in-tests covers `#[cfg(test)]` modules, not integration test crates"
)]

use gpui::{
    AppContext as _, Bounds, Entity, ExternalPaths, FileDropEvent, Modifiers, MouseButton, Pixels,
    Point, TestAppContext, VisualTestContext, point, px, size,
};
use gpui_kit::test::TestQueryExt as _;
use pica_buffer::TextSource as _;
use pica_ui::{Theme, WorkbenchView};

struct Fixture {
    _dir: tempfile::TempDir,
    view: Entity<WorkbenchView>,
}

fn fixture(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::create_dir_all(dir.path().join("notes")).expect("dirs");
    for name in ["a.md", "b.md", "c.md", "d.md", "e.md", "报告 🙂.md"] {
        std::fs::write(dir.path().join(name), format!("# {name}\n")).expect("note");
    }
    std::fs::write(dir.path().join("notes/n.md"), "# n\n").expect("n");
    std::fs::write(dir.path().join("课件 🙂.pdf"), b"%PDF-1.4\n").expect("pdf");
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        pica_ui::SettingsManager::ensure(cx).update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("note_media", true);
            settings.plugins.set_enabled("pdf_reader", true);
            manager.save(settings, cx).expect("enable PDF reader");
        });
        pica_ui::keymap::install(cx);
    });
    let slot: std::rc::Rc<std::cell::RefCell<Option<Entity<WorkbenchView>>>> =
        std::rc::Rc::default();
    let out = std::rc::Rc::clone(&slot);
    let (_, visual) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| WorkbenchView::new(window, cx));
        *out.borrow_mut() = Some(view.clone());
        pica_ui::components::window_root(view, window, cx)
    });
    let view = slot.borrow_mut().take().expect("workbench built");
    visual.simulate_resize(size(px(1600.0), px(800.0)));
    let root = dir.path().to_path_buf();
    view.update_in(visual, |view, window, cx| {
        view.open_folder(&root, window, cx).expect("open folder");
    });
    visual.run_until_parked();
    (Fixture { _dir: dir, view }, visual)
}

fn settle(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });
}

fn open(fx: &Fixture, cx: &mut VisualTestContext, name: &str) {
    fx.view
        .update_in(cx, |view, window, cx| view.open_named(name, window, cx))
        .expect("open");
    settle(cx);
}

fn split(fx: &Fixture, cx: &mut VisualTestContext) {
    fx.view
        .update_in(cx, |view, window, cx| view.split_right(window, cx));
    settle(cx);
}

fn pane_count(fx: &Fixture, cx: &mut VisualTestContext) -> usize {
    fx.view.read_with(cx, |view, _| view.pane_count())
}

fn active_pane(fx: &Fixture, cx: &mut VisualTestContext) -> Option<usize> {
    fx.view.read_with(cx, |view, _| view.active_pane_index())
}

/// The file names of one pane's Markdown tabs, in order.
fn tabs(fx: &Fixture, cx: &mut VisualTestContext, pane: usize) -> Vec<String> {
    let model = fx
        .view
        .read_with(cx, |view, _| view.model().cloned())
        .expect("model");
    let docs = fx
        .view
        .read_with(cx, |view, _| view.pane_tabs(pane).map(<[_]>::to_vec))
        .unwrap_or_default();
    model.read_with(cx, |model, _| {
        docs.iter()
            .filter_map(|doc| model.session().document_path(*doc))
            .map(|path| path.file_name().to_owned())
            .collect()
    })
}

/// The centre of the tree row (leftmost) or of the tab (rightmost) labelled
/// `label`; the tree and a tab can carry the same name.
fn label_center(cx: &mut VisualTestContext, label: &str, tab: bool) -> Point<Pixels> {
    cx.update(|window, _| {
        let found = window.find_all_by_label(label);
        let chosen = if tab {
            found.iter().max_by_key(|element| element.bounds().origin.x)
        } else {
            found.iter().min_by_key(|element| element.bounds().origin.x)
        };
        chosen.expect("labelled element").bounds().center()
    })
}

fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    cx.debug_bounds(selector).expect("drawn")
}

/// A pane's body, in the order of the panes.
fn body(cx: &mut VisualTestContext, pane: usize) -> Bounds<Pixels> {
    bounds(
        cx,
        [
            "pane-editor-0",
            "pane-editor-1",
            "pane-editor-2",
            "pane-editor-3",
        ][pane],
    )
}

/// A point `share` of the way across a pane's body, a little below its top.
fn on_body(cx: &mut VisualTestContext, pane: usize, share: f32) -> Point<Pixels> {
    let body = body(cx, pane);
    point(
        body.origin.x + body.size.width * share,
        body.origin.y + px(60.0),
    )
}

/// A real pointer drag from `start` to `end`.
fn drag(cx: &mut VisualTestContext, start: Point<Pixels>, end: Point<Pixels>) {
    settle(cx);
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    for position in [point(start.x + px(14.0), start.y + px(4.0)), end] {
        cx.simulate_mouse_move(position, Some(MouseButton::Left), Modifiers::default());
    }
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    settle(cx);
}

fn drag_row_to(cx: &mut VisualTestContext, label: &str, end: Point<Pixels>) {
    settle(cx);
    let start = label_center(cx, label, false);
    drag(cx, start, end);
}

#[gpui::test]
fn a_tree_file_dropped_on_another_panes_tab_end_opens_there(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    split(&fx, cx);
    assert_eq!(active_pane(&fx, cx), Some(1));

    let end = bounds(cx, "tab-end-0").center();
    drag_row_to(cx, "b.md", end);

    assert_eq!(tabs(&fx, cx, 0), ["a.md", "b.md"]);
    assert_eq!(tabs(&fx, cx, 1), ["a.md"]);
    assert_eq!(active_pane(&fx, cx), Some(0));
}

#[gpui::test]
fn a_tree_file_dropped_on_a_tab_goes_before_it(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    open(&fx, cx, "b.md");
    split(&fx, cx);
    open(&fx, cx, "c.md");
    assert_eq!(tabs(&fx, cx, 1), ["b.md", "c.md"]);

    let target = label_center(cx, "b.md", true);
    drag_row_to(cx, "d.md", target);

    assert_eq!(tabs(&fx, cx, 1), ["d.md", "b.md", "c.md"]);
    assert_eq!(tabs(&fx, cx, 0), ["a.md", "b.md"]);
}

#[gpui::test]
fn a_file_already_open_in_the_pane_is_moved_not_duplicated(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    open(&fx, cx, "b.md");
    open(&fx, cx, "c.md");
    assert_eq!(tabs(&fx, cx, 0), ["a.md", "b.md", "c.md"]);

    let end = bounds(cx, "tab-end-0").center();
    drag_row_to(cx, "a.md", end);

    assert_eq!(tabs(&fx, cx, 0), ["b.md", "c.md", "a.md"]);
}

#[gpui::test]
fn a_tree_file_dropped_on_the_right_edge_opens_a_new_pane(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    let edge = on_body(cx, 0, 0.9);
    drag_row_to(cx, "b.md", edge);

    assert_eq!(pane_count(&fx, cx), 2);
    assert_eq!(tabs(&fx, cx, 0), ["a.md"]);
    assert_eq!(tabs(&fx, cx, 1), ["b.md"]);
    assert_eq!(active_pane(&fx, cx), Some(1));
}

#[gpui::test]
fn a_tree_file_dropped_on_the_left_edge_opens_a_pane_before_it(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    let edge = on_body(cx, 0, 0.05);
    drag_row_to(cx, "报告 🙂.md", edge);

    assert_eq!(pane_count(&fx, cx), 2);
    assert_eq!(tabs(&fx, cx, 0), ["报告 🙂.md"]);
    assert_eq!(tabs(&fx, cx, 1), ["a.md"]);
    assert_eq!(active_pane(&fx, cx), Some(0));
}

#[gpui::test]
fn a_tree_file_dropped_on_the_centre_opens_in_that_pane(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    split(&fx, cx);
    let centre = on_body(cx, 0, 0.5);
    drag_row_to(cx, "b.md", centre);

    assert_eq!(pane_count(&fx, cx), 2);
    assert_eq!(tabs(&fx, cx, 0), ["a.md", "b.md"]);
    assert_eq!(tabs(&fx, cx, 1), ["a.md"]);
    assert_eq!(active_pane(&fx, cx), Some(0));
}

#[gpui::test]
fn a_pdf_dropped_on_an_edge_opens_a_pdf_pane(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    let edge = on_body(cx, 0, 0.95);
    drag_row_to(cx, "课件 🙂.pdf", edge);

    assert_eq!(pane_count(&fx, cx), 2);
    let path = fx
        .view
        .read_with(cx, |view, _| view.model().cloned())
        .expect("model")
        .read_with(cx, |model, _| model.session().resolve("课件 🙂.pdf"))
        .expect("path");
    assert!(
        fx.view
            .read_with(cx, |view, _| view.pdf_in_pane(1, &path).is_some())
    );
    assert!(tabs(&fx, cx, 1).is_empty());
}

#[gpui::test]
fn a_folder_is_not_droppable_on_a_pane(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    for share in [0.9, 0.5] {
        let target = on_body(cx, 0, share);
        drag_row_to(cx, "notes", target);
    }
    assert_eq!(pane_count(&fx, cx), 1);
    assert_eq!(tabs(&fx, cx, 0), ["a.md"]);
}

#[gpui::test]
fn a_tab_dropped_on_the_left_edge_moves_into_a_new_left_pane(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    open(&fx, cx, "b.md");
    let edge = on_body(cx, 0, 0.05);
    let start = label_center(cx, "b.md", true);
    drag(cx, start, edge);

    assert_eq!(pane_count(&fx, cx), 2);
    assert_eq!(tabs(&fx, cx, 0), ["b.md"]);
    assert_eq!(tabs(&fx, cx, 1), ["a.md"]);
    assert_eq!(active_pane(&fx, cx), Some(0));
}

#[gpui::test]
fn a_tab_dropped_on_another_panes_centre_moves_there_and_closes_the_empty_pane(
    cx: &mut TestAppContext,
) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    split(&fx, cx);
    open(&fx, cx, "b.md");
    assert_eq!(tabs(&fx, cx, 1), ["a.md", "b.md"]);
    // Empty the right pane by moving its tabs to the left one by one.
    for name in ["b.md", "a.md"] {
        let centre = on_body(cx, 0, 0.5);
        let start = label_center(cx, name, true);
        drag(cx, start, centre);
    }
    assert_eq!(pane_count(&fx, cx), 1);
    assert_eq!(tabs(&fx, cx, 0), ["b.md", "a.md"]);
}

#[gpui::test]
fn the_only_tab_dropped_on_its_own_pane_changes_nothing(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    for share in [0.9, 0.05, 0.5] {
        let target = on_body(cx, 0, share);
        let start = label_center(cx, "a.md", true);
        drag(cx, start, target);
    }
    assert_eq!(pane_count(&fx, cx), 1);
    assert_eq!(tabs(&fx, cx, 0), ["a.md"]);
}

#[gpui::test]
fn a_pdf_tab_keeps_its_view_when_dropped_on_an_edge(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    open(&fx, cx, "课件 🙂.pdf");
    let path = fx
        .view
        .read_with(cx, |view, _| view.model().cloned())
        .expect("model")
        .read_with(cx, |model, _| model.session().resolve("课件 🙂.pdf"))
        .expect("path");
    let pdf = fx
        .view
        .read_with(cx, |view, _| view.pdf_in_pane(0, &path).cloned())
        .expect("pdf view");

    let edge = on_body(cx, 0, 0.95);
    let start = label_center(cx, "课件 🙂.pdf", true);
    drag(cx, start, edge);

    assert_eq!(pane_count(&fx, cx), 2);
    let moved = fx
        .view
        .read_with(cx, |view, _| view.pdf_in_pane(1, &path).cloned())
        .expect("pdf in the new pane");
    assert_eq!(moved, pdf);
    assert!(
        fx.view
            .read_with(cx, |view, _| view.pdf_in_pane(0, &path).is_none())
    );
    assert_eq!(tabs(&fx, cx, 0), ["a.md"]);
}

#[gpui::test]
fn the_pane_cap_is_four_and_edges_fall_back_to_the_pane(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    for _ in 0..3 {
        split(&fx, cx);
    }
    assert_eq!(pane_count(&fx, cx), 4);
    assert_eq!(active_pane(&fx, cx), Some(3));

    // At the cap the split command only cycles focus.
    split(&fx, cx);
    assert_eq!(pane_count(&fx, cx), 4);
    assert_eq!(active_pane(&fx, cx), Some(0));

    let edge = on_body(cx, 3, 0.95);
    drag_row_to(cx, "b.md", edge);
    assert_eq!(pane_count(&fx, cx), 4);
    assert_eq!(tabs(&fx, cx, 3), ["a.md", "b.md"]);
}

#[gpui::test]
fn splitting_opens_panes_to_the_right_of_the_active_one(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    split(&fx, cx);
    open(&fx, cx, "b.md");
    fx.view
        .update_in(cx, |view, window, cx| view.focus_pane(0, window, cx));
    split(&fx, cx);

    assert_eq!(pane_count(&fx, cx), 3);
    assert_eq!(active_pane(&fx, cx), Some(1));
    assert_eq!(tabs(&fx, cx, 1), ["a.md"]);
    assert_eq!(tabs(&fx, cx, 2), ["a.md", "b.md"]);
}

/// Holds a drag from the `label` row at `end` and returns the highlight.
fn highlight_while_dragging(
    cx: &mut VisualTestContext,
    label: &str,
    end: Point<Pixels>,
) -> Option<Bounds<Pixels>> {
    settle(cx);
    let start = label_center(cx, label, false);
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    for position in [point(start.x + px(14.0), start.y + px(4.0)), end] {
        cx.simulate_mouse_move(position, Some(MouseButton::Left), Modifiers::default());
    }
    settle(cx);
    let highlight = cx.debug_bounds("pane-drop-highlight");
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    settle(cx);
    highlight
}

#[gpui::test]
fn the_highlight_shows_exactly_the_area_the_drop_will_occupy(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    let pane = body(cx, 0);

    let edge = on_body(cx, 0, 0.9);
    let right = highlight_while_dragging(cx, "b.md", edge).expect("edge highlight");
    assert_eq!(pane_count(&fx, cx), 2);
    assert!((right.size.width - pane.size.width * 0.5).abs() < px(2.0));
    assert!(right.origin.x > pane.origin.x + pane.size.width * 0.4);
    assert!(
        cx.debug_bounds("pane-drop-highlight").is_none(),
        "the highlight goes away with the drag"
    );

    let wide = body(cx, 1);
    let centre = on_body(cx, 1, 0.5);
    let whole = highlight_while_dragging(cx, "c.md", centre).expect("centre highlight");
    assert!((whole.size.width - wide.size.width).abs() < px(2.0));

    let over = on_body(cx, 1, 0.5);
    let folder = highlight_while_dragging(cx, "notes", over);
    assert!(folder.is_none(), "folders get no highlight");
}

#[gpui::test]
fn finder_files_dropped_on_a_pane_body_still_reach_the_editor(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    let body = body(cx, 0);
    let position = point(
        body.origin.x + body.size.width * 0.9,
        body.origin.y + px(60.0),
    );
    let outside = fx._dir.path().join("e.md");
    cx.simulate_event(FileDropEvent::Entered {
        position,
        paths: ExternalPaths([outside].into_iter().collect()),
    });
    settle(cx);
    assert!(
        cx.debug_bounds("pane-drop-highlight").is_none(),
        "a Finder drag gets no pane highlight"
    );
    cx.simulate_event(FileDropEvent::Submit { position });
    settle(cx);

    assert_eq!(pane_count(&fx, cx), 1);
    let doc = fx
        .view
        .read_with(cx, |view, _| view.active_document())
        .expect("document");
    let text = fx
        .view
        .read_with(cx, |view, _| view.model().cloned())
        .expect("model")
        .read_with(cx, |model, _| {
            let document = model.document(doc).expect("document");
            document
                .text()
                .slice(pica_buffer::BufferOffset::ZERO..document.text().end())
                .into_owned()
        });
    assert!(text.contains("[e.md](e.md)"), "{text}");
}

#[gpui::test]
fn a_hint_left_by_an_aborted_drag_is_not_shown_to_a_later_finder_drag(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    let edge = on_body(cx, 0, 0.9);
    let start = label_center(cx, "b.md", false);
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    for position in [point(start.x + px(14.0), start.y + px(4.0)), edge] {
        cx.simulate_mouse_move(position, Some(MouseButton::Left), Modifiers::default());
    }
    settle(cx);
    assert!(cx.debug_bounds("pane-drop-highlight").is_some());
    // Released over the sidebar: no drop on the pane, no further move over it.
    cx.simulate_mouse_up(start, MouseButton::Left, Modifiers::default());
    settle(cx);

    let position = point(edge.x, edge.y);
    cx.simulate_event(FileDropEvent::Entered {
        position,
        paths: ExternalPaths([fx._dir.path().join("e.md")].into_iter().collect()),
    });
    settle(cx);
    assert!(cx.debug_bounds("pane-drop-highlight").is_none());
}

#[gpui::test]
fn closing_the_last_tab_of_one_of_several_panes_closes_the_pane(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    split(&fx, cx);
    fx.view
        .update_in(cx, |view, window, cx| view.close_active_tab(window, cx));
    settle(cx);
    assert_eq!(pane_count(&fx, cx), 1);

    // The only pane may stay empty.
    fx.view
        .update_in(cx, |view, window, cx| view.close_active_tab(window, cx));
    settle(cx);
    assert_eq!(pane_count(&fx, cx), 1);
    assert!(tabs(&fx, cx, 0).is_empty());
}

#[gpui::test]
fn the_tab_close_button_closes_an_emptied_pane(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    split(&fx, cx);
    open(&fx, cx, "b.md");
    split(&fx, cx);
    assert_eq!(pane_count(&fx, cx), 3);
    // Pane 2 holds a.md and b.md: close both with the close button.
    for _ in 0..2 {
        let close = cx.update(|window, _| {
            window
                .elements()
                .into_iter()
                .filter(|element| {
                    element
                        .label()
                        .is_some_and(|label| label.starts_with("Close Tab"))
                })
                .max_by_key(|element| element.bounds().origin.x)
                .expect("close button")
                .bounds()
                .center()
        });
        cx.simulate_click(close, Modifiers::default());
        settle(cx);
    }
    assert_eq!(pane_count(&fx, cx), 2);
}
