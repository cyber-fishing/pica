//! Window-level tests on gpui's test platform, which shapes text with a
//! fixed-pitch stand-in: positions are plausible, not pixel-exact.

#![allow(
    clippy::expect_used,
    reason = "clippy's allow-expect-in-tests covers `#[cfg(test)]` modules, not integration test crates"
)]

use std::time::Duration;

use gpui::{
    AppContext, Context, Entity, IntoElement, Modifiers, MouseButton, ParentElement, Render,
    ScrollDelta, ScrollEvent, Styled, TestAppContext, TouchPhase, VisualTestContext, Window, point,
    px, size,
};
use pica_buffer::{BufferOffset, SelectionSet, TextEdit, Timestamp, Transaction};
use pica_editor::{ProjectionPolicy, ScrollAnchor};
use pica_ui::{DirtyFlags, EditorView, Theme, WorkspaceModel};
use pica_workspace::{DocumentId, WorkspaceConfig, WorkspaceSession};

struct Root(Entity<EditorView>);

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::div().size_full().child(self.0.clone())
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    model: Entity<WorkspaceModel>,
    doc: DocumentId,
    view: Entity<EditorView>,
}

fn sample(paragraphs: usize) -> String {
    let mut text = String::from("# Title\n\nFirst paragraph with some words in it.\n\n");
    for i in 0..paragraphs {
        text.push_str(&format!("Paragraph {i} with **bold** and `code` text.\n\n"));
    }
    text
}

fn fixture<'a>(cx: &'a mut TestAppContext, text: &str) -> (Fixture, &'a mut VisualTestContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("doc.md"), text).expect("write sample");
    let mut session =
        WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("workspace");
    let path = session.resolve("doc.md").expect("resolve");
    let doc = session.open_document(&path).expect("open");
    cx.update(|cx| Theme::light().install(cx));
    let model = cx.new(|_| WorkspaceModel::new(session));
    let mut view = None;
    let (_, visual) = cx.add_window_view(|window, cx| {
        let opened = EditorView::open(&model, doc, window, cx).expect("view");
        view = Some(opened.clone());
        Root(opened)
    });
    visual.simulate_resize(size(px(800.0), px(600.0)));
    let view = view.expect("view was created");
    (
        Fixture {
            _dir: dir,
            model,
            doc,
            view,
        },
        visual,
    )
}

#[gpui::test]
fn lays_out_only_the_visible_blocks(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, &sample(2000));
    let stats = fx.view.read_with(cx, |view, _| view.stats());
    assert!(stats.visible_blocks > 0);
    assert!(
        stats.visible_blocks < 60,
        "virtualised: {}",
        stats.visible_blocks
    );
    assert_eq!(stats.layouts as usize, stats.visible_blocks);
    assert!(!stats.reused);
}

#[gpui::test]
fn a_caret_blink_reuses_the_frame_without_shaping(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, &sample(50));
    fx.view
        .update(cx, |view, cx| view.invalidate(DirtyFlags::CARET, cx));
    let stats = fx.view.read_with(cx, |view, _| view.stats());
    assert!(stats.reused, "{stats:?}");
    assert_eq!(stats.layouts, 0);
    assert!(stats.visible_blocks > 0);
}

#[gpui::test]
fn scrolling_hits_the_cache_for_blocks_that_stay_visible(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, &sample(200));
    cx.simulate_event(ScrollEvent {
        position: point(px(100.0), px(100.0)),
        delta: ScrollDelta::Pixels(point(px(0.0), px(-60.0))),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
        ..ScrollEvent::default()
    });
    let stats = fx.view.read_with(cx, |view, _| view.stats());
    assert!(stats.cache_hits > 0, "{stats:?}");
    assert!(stats.layouts < stats.visible_blocks as u64, "{stats:?}");
    let pane = fx.view.read_with(cx, |view, _| view.pane_id());
    let scrolled = fx.model.read_with(cx, |model, _| {
        model
            .document(fx.doc)
            .and_then(|d| d.pane(pane))
            .map(|pane| pane.scroll_anchor())
    });
    assert_ne!(scrolled, Some(ScrollAnchor::top()));
}

#[gpui::test]
fn wheel_scroll_eases_and_a_precise_gesture_takes_over_immediately(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, &sample(200));
    let pane = fx.view.read_with(cx, |view, _| view.pane_id());
    let scroll_top = |cx: &mut VisualTestContext| {
        fx.model.read_with(cx, |model, _| {
            let pane = model
                .document(fx.doc)
                .expect("document")
                .pane(pane)
                .expect("pane");
            pane.scroll_anchor().scroll_top(pane.heights()).get()
        })
    };

    cx.simulate_event(ScrollEvent {
        position: point(px(400.0), px(150.0)),
        delta: ScrollDelta::Lines(point(0.0, -4.0)),
        ..ScrollEvent::default()
    });
    assert!(scroll_top(cx).abs() < 0.01);
    cx.executor().advance_clock(Duration::from_millis(16));
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
    });
    let first_step = scroll_top(cx);
    assert!((0.0..60.0).contains(&first_step) && first_step > 0.0);

    cx.simulate_event(ScrollEvent {
        position: point(px(400.0), px(150.0)),
        delta: ScrollDelta::Pixels(point(px(0.0), px(-12.0))),
        touch_phase: TouchPhase::Started,
        ..ScrollEvent::default()
    });
    let after_precise_scroll = scroll_top(cx);
    assert!((after_precise_scroll - first_step - 12.0).abs() < 0.01);
    cx.executor().advance_clock(Duration::from_millis(120));
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
    });
    assert!((scroll_top(cx) - after_precise_scroll).abs() < 0.01);

    cx.simulate_event(ScrollEvent {
        position: point(px(400.0), px(150.0)),
        delta: ScrollDelta::Pixels(point(px(48.0), px(-8.0))),
        touch_phase: TouchPhase::Started,
        ..ScrollEvent::default()
    });
    assert!((scroll_top(cx) - after_precise_scroll).abs() < 0.01);

    cx.update(|_, cx| cx.set_reduce_motion(true));
    cx.simulate_event(ScrollEvent {
        position: point(px(400.0), px(150.0)),
        delta: ScrollDelta::Lines(point(0.0, -4.0)),
        ..ScrollEvent::default()
    });
    assert!(scroll_top(cx) - after_precise_scroll > 60.0);
}

#[gpui::test]
fn a_click_places_the_caret_and_a_drag_selects(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, &sample(5));
    // The heading "Title" is the first line of the document.
    cx.simulate_mouse_down(
        point(px(400.0), px(40.0)),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.simulate_mouse_up(
        point(px(400.0), px(40.0)),
        MouseButton::Left,
        Modifiers::default(),
    );
    let caret = fx
        .view
        .read_with(cx, |view, cx| view.selections(cx).primary());
    assert!(caret.is_empty());
    assert!(
        caret.head <= BufferOffset::new("# Title".len()),
        "{caret:?}"
    );

    // Drag down the page: the selection grows past the heading.
    cx.simulate_mouse_down(
        point(px(100.0), px(40.0)),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.simulate_mouse_move(
        point(px(300.0), px(120.0)),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.simulate_mouse_up(
        point(px(300.0), px(120.0)),
        MouseButton::Left,
        Modifiers::default(),
    );
    let selection = fx
        .view
        .read_with(cx, |view, cx| view.selections(cx).primary());
    assert!(!selection.is_empty(), "{selection:?}");
}

#[gpui::test]
fn switching_the_projection_lays_blocks_out_again(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, &sample(20));
    fx.view.update(cx, |view, cx| {
        view.set_projection(ProjectionPolicy::RawSource, cx)
    });
    let stats = fx.view.read_with(cx, |view, _| view.stats());
    // Source mode is shorter, so the first estimate-based pass laid out more
    // blocks than finally stay visible.
    assert!(stats.layouts as usize >= stats.visible_blocks, "{stats:?}");
    let policy = fx.view.read_with(cx, |view, cx| view.projection(cx));
    assert_eq!(policy, ProjectionPolicy::RawSource);
}

#[gpui::test]
fn an_unchanged_projection_round_trip_reuses_the_visible_layouts(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, &sample(200));
    let lines_before = fx.view.read_with(cx, EditorView::visible_line_range);
    let live_blocks = fx.view.read_with(cx, |view, _| view.stats().visible_blocks);
    let before = fx.model.read_with(cx, |model, _| {
        model.document(fx.doc).expect("document").revision()
    });
    fx.view.update(cx, |view, cx| {
        view.set_projection(ProjectionPolicy::RawSource, cx)
    });
    cx.run_until_parked();
    let source_blocks = fx.view.read_with(cx, |view, _| view.stats().visible_blocks);
    fx.view.update(cx, |view, cx| {
        view.set_projection(ProjectionPolicy::LiveWysiwyg, cx)
    });
    cx.run_until_parked();
    let stats = fx.view.read_with(cx, |view, _| view.stats());
    // Source can fit more blocks in the viewport. The first pass may shape
    // those extra blocks before the cached Live heights settle the viewport.
    assert!(
        stats.layouts as usize <= source_blocks.saturating_sub(live_blocks),
        "Previously visible Live layouts were not retained: {stats:?}",
    );
    assert!(stats.cache_hits >= stats.visible_blocks as u64, "{stats:?}");
    assert_eq!(
        fx.view.read_with(cx, EditorView::visible_line_range),
        lines_before,
    );
    let after = fx.model.read_with(cx, |model, _| {
        model.document(fx.doc).expect("document").revision()
    });
    assert_eq!(after, before, "switching projections changed the document");
}

#[gpui::test]
fn a_cached_projection_never_restores_stale_edits_or_reveal_ranges(cx: &mut TestAppContext) {
    let source = sample(1);
    let (fx, cx) = fixture(cx, &source);
    let bold = source.find("**bold**").expect("bold sample");
    let target = BufferOffset::new(bold + 3);
    let caret_x = |view: &Entity<EditorView>, cx: &mut VisualTestContext, offset| {
        f32::from(view.read_with(cx, |view, _| {
            view.caret_bounds(offset).expect("visible caret").origin.x
        }))
    };
    let live_before = caret_x(&fx.view, cx, target);

    fx.view.update(cx, |view, cx| {
        view.set_projection(ProjectionPolicy::RawSource, cx)
    });
    cx.run_until_parked();
    let raw_before = caret_x(&fx.view, cx, target);
    let hidden_marker_width = raw_before - live_before;
    assert!(hidden_marker_width > 0.0, "Live did not fold the markers");

    // Keep the caret at zero so only the revision distinguishes the cached
    // Live map. The inserted emoji moves every later fold by four bytes.
    let insertion = source.find("First paragraph").expect("paragraph");
    fx.model.update(cx, |model, cx| {
        model.update_document(fx.doc, cx, |document| {
            document.commit(
                None,
                &Transaction::new(vec![TextEdit::replace(
                    BufferOffset::new(insertion)..BufferOffset::new(insertion),
                    "🙂",
                )]),
                None,
                Timestamp::from_millis(1),
            )
        });
    });
    cx.run_until_parked();
    let shifted = BufferOffset::new(target.get() + "🙂".len());
    let raw_after = caret_x(&fx.view, cx, shifted);
    fx.view.update(cx, |view, cx| {
        view.set_projection(ProjectionPolicy::LiveWysiwyg, cx)
    });
    cx.run_until_parked();
    let live_after = caret_x(&fx.view, cx, shifted);
    assert!(
        ((raw_after - live_after) - hidden_marker_width).abs() < 0.01,
        "stale folds survived an edit: raw={raw_after}, live={live_after}, marker={hidden_marker_width}"
    );

    // The revision now matches the cached Live map, but its old reveal range
    // does not. A caret inside the opening delimiter must make it visible.
    let revealed = BufferOffset::new(bold + "🙂".len() + 1);
    fx.view.update(cx, |view, cx| {
        view.set_projection(ProjectionPolicy::RawSource, cx);
        view.set_selections(SelectionSet::caret(revealed), cx);
    });
    cx.run_until_parked();
    let raw_revealed = caret_x(&fx.view, cx, revealed);
    fx.view.update(cx, |view, cx| {
        view.set_projection(ProjectionPolicy::LiveWysiwyg, cx)
    });
    cx.run_until_parked();
    let live_revealed = caret_x(&fx.view, cx, revealed);
    assert!(
        (raw_revealed - live_revealed).abs() < 0.01,
        "the restored map ignored the current reveal range: raw={raw_revealed}, live={live_revealed}"
    );
}

#[gpui::test]
fn a_new_theme_invalidates_every_layout(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, &sample(20));
    fx.view.update(cx, |view, cx| {
        Theme::dark().install(cx);
        view.invalidate(DirtyFlags::THEME, cx);
    });
    let stats = fx.view.read_with(cx, |view, _| view.stats());
    assert_eq!(stats.layouts as usize, stats.visible_blocks, "{stats:?}");
}

#[gpui::test]
fn an_edit_relays_out_only_the_changed_block(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, &sample(30));
    cx.run_until_parked();
    let before = fx.view.read_with(cx, |view, _| view.layout_cache_stats());
    let at = BufferOffset::new("# Title\n\nFirst".len());
    fx.model.update(cx, |model, cx| {
        model.update_document(fx.doc, cx, |document| {
            let transaction = Transaction::new(vec![TextEdit::replace(at..at, "ly")]);
            document.commit(None, &transaction, None, Timestamp::from_millis(1))
        });
    });
    cx.run_until_parked();
    let after = fx.view.read_with(cx, |view, _| view.layout_cache_stats());
    assert!(
        (1..=3).contains(&(after.misses - before.misses)),
        "an edit re-shapes only the blocks it replaced: {before:?} -> {after:?}"
    );
}

#[gpui::test]
fn the_first_visible_block_stays_put_while_estimates_become_measurements(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, &sample(400));
    let pane = fx.view.read_with(cx, |view, _| view.pane_id());
    fx.model.update(cx, |model, _| {
        model.update_pane(fx.doc, pane, |state| {
            let offset = state.heights().offset_of_block(150);
            state.set_scroll_anchor(ScrollAnchor {
                offset,
                viewport_offset_y: pica_editor::Pixels::new(-12.0),
            });
        });
    });
    fx.view
        .update(cx, |view, cx| view.invalidate(DirtyFlags::SCROLL, cx));
    fx.model.read_with(cx, |model, _| {
        let state = model
            .document(fx.doc)
            .and_then(|d| d.pane(pane))
            .expect("pane");
        let block = state
            .heights()
            .block_at_offset(state.scroll_anchor().offset);
        assert_eq!(block, Some(150));
        assert_eq!(state.scroll_anchor().viewport_offset_y.get(), -12.0);
    });
}

#[gpui::test]
fn the_pane_is_detached_when_the_view_is_released(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, "text\n");
    let pane = fx.view.read_with(cx, |view, _| view.pane_id());
    let (model, doc) = (fx.model.clone(), fx.doc);
    drop(fx.view);
    cx.update(|_, _| {});
    cx.run_until_parked();
    // The window still holds the root; closing it releases the view.
    cx.update(|window, _| window.remove_window());
    cx.run_until_parked();
    let attached = model.read_with(cx, |model, _| {
        model
            .document(doc)
            .is_some_and(|document| document.pane(pane).is_some())
    });
    assert!(!attached);
}
