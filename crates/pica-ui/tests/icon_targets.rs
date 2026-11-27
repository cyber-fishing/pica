//! Icon glyph tiers, independent pointer targets and native keyboard access.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "clippy's allow-*-in-tests covers `#[cfg(test)]` modules, not integration test crates"
)]

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    AppContext as _, Context, ElementId, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, Styled as _, TestAppContext, VisualTestContext, Window, div, px, size,
};
use gpui_kit::test::{TestSupportExt as _, TestWindowExt as _};
use pica_ui::Theme;
use pica_ui::components::{self, ActivityBar, Icon, icon_button};

#[derive(Default)]
struct Log {
    activity: Vec<usize>,
    actions: usize,
}

struct Host {
    log: Rc<RefCell<Log>>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = Theme::current(cx).shell;
        let activity_log = Rc::clone(&self.log);
        let action_log = Rc::clone(&self.log);
        let disabled_log = Rc::clone(&self.log);
        let loading_log = Rc::clone(&self.log);
        let inline_log = Rc::clone(&self.log);
        div()
            .size_full()
            .flex()
            .flex_row()
            .child(
                ActivityBar::new("icon-target-activity")
                    .item(Icon::Files, "Files")
                    .item(Icon::Search, "Search")
                    .footer_item(Icon::Settings, "Settings")
                    .active(Some(0))
                    .on_select(move |index, _, _| {
                        activity_log.borrow_mut().activity.push(index);
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(shell.space_md))
                    .p(px(shell.space_lg))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(shell.gap))
                            .child(
                                icon_button("toolbar-search", Icon::Search, "Search workspace")
                                    .on_click(move |_, _, _| {
                                        action_log.borrow_mut().actions += 1;
                                    }),
                            )
                            .child(
                                icon_button("toolbar-disabled", Icon::Close, "Disabled action")
                                    .disabled(true)
                                    .on_click(move |_, _, _| {
                                        disabled_log.borrow_mut().actions += 100;
                                    }),
                            )
                            .child(
                                icon_button("toolbar-loading", Icon::Refresh, "Loading action")
                                    .loading(true)
                                    .on_click(move |_, _, _| {
                                        loading_log.borrow_mut().actions += 100;
                                    }),
                            )
                            .child(
                                icon_button("inline-action", Icon::Plus, "Inline action")
                                    .inline_icon()
                                    .on_click(move |_, _, _| {
                                        inline_log.borrow_mut().actions += 1;
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(shell.space_lg))
                            .child(
                                div()
                                    .id("inline-glyph")
                                    .flex_none()
                                    .child(Icon::FileText.element().size(shell.inline_icon_size))
                                    .test_support(),
                            )
                            .child(
                                div()
                                    .id("toolbar-glyph")
                                    .flex_none()
                                    .child(Icon::Search.element().size(shell.toolbar_icon_size))
                                    .test_support(),
                            )
                            .child(
                                div()
                                    .id("activity-glyph")
                                    .flex_none()
                                    .child(Icon::Files.element().size(shell.activity_icon_size))
                                    .test_support(),
                            ),
                    ),
            )
    }
}

fn host(cx: &mut TestAppContext) -> (Rc<RefCell<Log>>, &mut VisualTestContext) {
    cx.update(|cx| {
        components::init(cx);
        Theme::light().install(cx);
        cx.set_reduce_motion(true);
    });
    let log = Rc::new(RefCell::new(Log::default()));
    let sink = Rc::clone(&log);
    let (_, visual) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|_| Host { log: sink });
        components::window_root(view, window, cx)
    });
    visual.simulate_resize(size(px(640.0), px(400.0)));
    frame(visual);
    (log, visual)
}

fn frame(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
}

fn assert_tiers(cx: &mut VisualTestContext) {
    cx.update(|window, _| {
        let shell = Theme::light().shell;
        for (id, target) in [
            ("inline-action", shell.inline_hit_target),
            ("toolbar-search", shell.toolbar_hit_target),
            ("toolbar-disabled", shell.toolbar_hit_target),
            ("toolbar-loading", shell.toolbar_hit_target),
        ] {
            let element = window.find(id);
            assert_eq!(element.bounds().size, size(px(target), px(target)), "{id}");
            assert!(element.visible(), "{id}");
        }
        let activity = window.find(ActivityBar::item_id(0));
        assert_eq!(
            activity.bounds().size,
            size(px(shell.activity_hit_target), px(shell.activity_hit_target))
        );
        let mut measured = Vec::new();
        for (id, glyph) in [
            ("inline-glyph", shell.inline_icon_size),
            ("toolbar-glyph", shell.toolbar_icon_size),
            ("activity-glyph", shell.activity_icon_size),
        ] {
            let bounds = window.find(id).bounds();
            // Native SVG snapshots can be inset by at most 0.5px while
            // rasterising the logical box at fractional display scales.
            assert!(
                (bounds.size.width.as_f32() - glyph).abs() <= 0.5
                    && (bounds.size.height.as_f32() - glyph).abs() <= 0.5,
                "{id}: {:?} should be approximately {glyph}px",
                bounds.size
            );
            measured.push(bounds.size.width);
        }
        assert!(measured[0] < measured[1] && measured[1] < measured[2]);

        let search = window.find("toolbar-search");
        assert_eq!(search.role(), Some(gpui::Role::Button));
        assert_eq!(search.label(), Some("Search workspace"));
        assert_eq!(search.description(), Some("Search workspace"));
        assert_eq!(window.find("toolbar-disabled").disabled(), Some(true));
        assert_eq!(
            window.find("toolbar-disabled").description(),
            Some("Disabled action")
        );
        assert_eq!(
            window.find("toolbar-loading").description(),
            Some("Loading action")
        );
        let disabled = window.find("toolbar-disabled").bounds();
        assert!(search.bounds().origin.x + search.bounds().size.width <= disabled.origin.x);
    });
}

#[gpui::test]
fn icon_tiers_survive_display_scaling_and_library_font_scaling(cx: &mut TestAppContext) {
    let (_, cx) = host(cx);
    for scale in [1.0, 2.0, 1.25] {
        cx.simulate_scale_factor_change(scale);
        frame(cx);
        assert_eq!(cx.update(|window, _| window.scale_factor()), scale);
        assert_tiers(cx);
    }
    let rem = cx.update(|window, _| window.rem_size());
    cx.update(|_, cx| {
        gpui_kit::component::Theme::global_mut(cx).font_size = rem * 1.5;
    });
    frame(cx);
    assert_tiers(cx);
}

fn tab_until(id: ElementId, cx: &mut VisualTestContext) {
    let mut reached = false;
    for _ in 0..12 {
        cx.update(|window, cx| window.press("tab", cx));
        reached = cx.update(|window, _| window.find(id.clone()).focused() == Some(true));
        if reached {
            break;
        }
    }
    assert!(reached, "keyboard focus reaches {id:?}");
}

#[gpui::test]
fn activity_and_toolbar_buttons_work_from_the_keyboard_with_a_painted_focus_ring(
    cx: &mut TestAppContext,
) {
    let (log, cx) = host(cx);
    tab_until(ActivityBar::item_id(0), cx);
    cx.update(|window, cx| window.press("enter", cx));
    assert_eq!(log.borrow().activity, [0]);
    let focus_ring = cx.update(|window, _| {
        let target = window.find(ActivityBar::item_id(0)).bounds();
        let scale = window.scale_factor();
        window.painted_quads().iter().any(|quad| {
            let bounds = quad.bounds;
            let center_matches = {
                let quad_center_x =
                    bounds.origin.x.as_f32() / scale + bounds.size.width.as_f32() / scale / 2.0;
                let quad_center_y =
                    bounds.origin.y.as_f32() / scale + bounds.size.height.as_f32() / scale / 2.0;
                let target_center = target.center();
                (quad_center_x - target_center.x.as_f32()).abs() <= 2.0
                    && (quad_center_y - target_center.y.as_f32()).abs() <= 2.0
            };
            center_matches
                && quad.border_color.a > 0.0
                && [
                    quad.border_widths.top,
                    quad.border_widths.right,
                    quad.border_widths.bottom,
                    quad.border_widths.left,
                ]
                .into_iter()
                .any(|width| width.as_f32() > 0.0)
        })
    });
    assert!(
        focus_ring,
        "the focused native button paints its focus ring"
    );

    tab_until(ElementId::from("toolbar-search"), cx);
    cx.update(|window, cx| window.press("enter", cx));
    assert_eq!(log.borrow().actions, 1);

    cx.update(|window, cx| {
        window.click_at("toolbar-search", gpui::point(px(1.0), px(1.0)), cx);
        window.click("toolbar-disabled", cx);
        window.click("toolbar-loading", cx);
    });
    assert_eq!(log.borrow().actions, 2, "the target's edge is clickable");
    assert_eq!(log.borrow().activity, [0], "inert controls do not activate");
}
