//! Pointer-level tests for the component facade's resizable groups.

#![allow(
    clippy::expect_used,
    reason = "clippy's allow-*-in-tests does not cover integration test crates"
)]

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AppContext as _, Context, Entity, InputEvent as _, InteractiveElement as _, IntoElement,
    Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, ParentElement as _, Render, Styled as _,
    TestAppContext, VisualTestContext, Window, div, point, px, size,
};
use pica_ui::Theme;
use pica_ui::components::{ResizableState, h_resizable, resizable_panel};

struct Harness {
    state: Entity<ResizableState>,
    resizes: Rc<Cell<usize>>,
    double_clicks: Rc<Cell<usize>>,
}

impl Render for Harness {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let reset = self.state.clone();
        let double_clicks = self.double_clicks.clone();
        div().w(px(1000.0)).h(px(100.0)).child(
            h_resizable("facade-resizable")
                .with_state(&self.state)
                .on_resize({
                    let resizes = self.resizes.clone();
                    move |_, _, _| resizes.set(resizes.get() + 1)
                })
                .on_double_click(move |panel, window, cx| {
                    assert_eq!(panel, 0);
                    double_clicks.set(double_clicks.get() + 1);
                    reset.update(cx, |state, cx| {
                        state.resize_panel(0, px(260.0), window, cx);
                    });
                })
                .child(
                    resizable_panel()
                        .size(px(260.0))
                        .size_range(px(180.0)..px(600.0))
                        .fixed()
                        .flex_none()
                        .child(div().size_full().debug_selector(|| "left-panel".into())),
                )
                .child(
                    resizable_panel()
                        .size_range(px(240.0)..gpui::Pixels::MAX)
                        .child(div().size_full().debug_selector(|| "right-panel".into())),
                ),
        )
    }
}

type HarnessParts<'a> = (
    &'a mut VisualTestContext,
    Entity<ResizableState>,
    Rc<Cell<usize>>,
    Rc<Cell<usize>>,
);

fn harness(cx: &mut TestAppContext) -> HarnessParts<'_> {
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
    });
    let state = cx.update(|cx| cx.new(|_| ResizableState::default()));
    let resizes = Rc::new(Cell::new(0));
    let double_clicks = Rc::new(Cell::new(0));
    let (_, cx) = cx.add_window_view({
        let state = state.clone();
        let resizes = resizes.clone();
        let double_clicks = double_clicks.clone();
        move |_, _| Harness {
            state,
            resizes,
            double_clicks,
        }
    });
    cx.simulate_resize(size(px(1000.0), px(100.0)));
    settle(cx);
    (cx, state, resizes, double_clicks)
}

fn settle(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });
}

fn drag(cx: &mut VisualTestContext, from: gpui::Point<gpui::Pixels>, to_x: gpui::Pixels) {
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    let engaged_x = if to_x >= from.x {
        from.x + px(10.0)
    } else {
        from.x - px(10.0)
    };
    for x in [engaged_x, to_x] {
        cx.simulate_mouse_move(
            point(x, from.y),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
    }
    cx.simulate_mouse_up(point(to_x, from.y), MouseButton::Left, Modifiers::default());
    settle(cx);
}

fn click(cx: &mut VisualTestContext, position: gpui::Point<gpui::Pixels>, click_count: usize) {
    cx.update(|window, cx| {
        window.dispatch_event(
            MouseDownEvent {
                position,
                button: MouseButton::Left,
                click_count,
                ..Default::default()
            }
            .to_platform_input(),
            cx,
        );
        window.dispatch_event(
            MouseUpEvent {
                position,
                button: MouseButton::Left,
                click_count,
                ..Default::default()
            }
            .to_platform_input(),
            cx,
        );
    });
    settle(cx);
}

#[gpui::test]
fn pointer_drags_emit_once_and_clamp_both_panel_ranges(cx: &mut TestAppContext) {
    let (cx, state, resizes, _) = harness(cx);
    let boundary = cx.debug_bounds("right-panel").expect("right panel").left();
    drag(cx, point(boundary, px(50.0)), px(340.0));
    assert_eq!(state.read_with(cx, |state, _| state.sizes()[0]), px(340.0));
    assert_eq!(resizes.get(), 1);

    let boundary = cx.debug_bounds("right-panel").expect("right panel").left();
    drag(cx, point(boundary, px(50.0)), px(0.0));
    assert_eq!(state.read_with(cx, |state, _| state.sizes()[0]), px(180.0));
    assert_eq!(resizes.get(), 2);

    let boundary = cx.debug_bounds("right-panel").expect("right panel").left();
    drag(cx, point(boundary, px(50.0)), px(999.0));
    assert_eq!(state.read_with(cx, |state, _| state.sizes()[0]), px(600.0));
    assert_eq!(resizes.get(), 3);
    assert_eq!(state.read_with(cx, |state, _| state.sizes()[1]), px(400.0));
}

#[gpui::test]
fn only_a_handle_double_click_resets_the_panel(cx: &mut TestAppContext) {
    let (cx, state, _, double_clicks) = harness(cx);
    cx.update(|window, cx| {
        state.update(cx, |state, cx| {
            state.resize_panel(0, px(340.0), window, cx);
        });
    });
    settle(cx);

    for count in [1, 2] {
        click(cx, point(px(100.0), px(50.0)), count);
    }
    assert_eq!(double_clicks.get(), 0);
    assert_eq!(state.read_with(cx, |state, _| state.sizes()[0]), px(340.0));

    let seam = cx.debug_bounds("right-panel").expect("right panel").left();
    for count in [1, 2] {
        click(cx, point(seam, px(50.0)), count);
    }
    assert_eq!(double_clicks.get(), 1);
    assert_eq!(state.read_with(cx, |state, _| state.sizes()[0]), px(260.0));
}
