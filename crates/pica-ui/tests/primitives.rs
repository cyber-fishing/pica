//! The shared chrome primitives driven through a real window: the activity
//! bar reports which item was clicked, list rows report clicks and carry
//! their label as the accessible name, and empty states render their text.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "clippy's allow-*-in-tests covers `#[cfg(test)]` modules, not integration test crates"
)]

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    AppContext as _, Context, IntoElement, ParentElement as _, Render, Styled as _, TestAppContext,
    VisualTestContext, Window, div, px, size,
};
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use pica_ui::Theme;
use pica_ui::components::{
    self, ActivityBar, BadgeTone, CountBadge, EmptyState, Icon, ListRow, SectionHeader,
};

#[derive(Default)]
struct Log {
    selected: Vec<usize>,
    rows: Vec<usize>,
}

struct Host {
    log: Rc<RefCell<Log>>,
    active: usize,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let log = Rc::clone(&self.log);
        div()
            .size_full()
            .flex()
            .flex_row()
            .child(
                ActivityBar::new("bar")
                    .item(Icon::Files, "Files")
                    .item_with_badge(
                        Icon::Warning,
                        "Problems",
                        CountBadge::new(3).tone(BadgeTone::Warning),
                    )
                    .footer_item(Icon::Settings, "Settings")
                    .active(Some(self.active))
                    .on_select(move |index, _, cx| {
                        this.update(cx, |host, cx| {
                            host.active = index;
                            host.log.borrow_mut().selected.push(index);
                            cx.notify();
                        })
                        .ok();
                    }),
            )
            .child(
                div()
                    .w(px(240.0))
                    .flex()
                    .flex_col()
                    .child(SectionHeader::new("Files").count(CountBadge::new(2)))
                    .children(["周记 🙂.md", "notes"].into_iter().enumerate().map(
                        |(index, label)| {
                            let log = Rc::clone(&log);
                            ListRow::new(("row", index), label)
                                .icon(Icon::FileText)
                                .depth(index)
                                .on_click(move |_, _, _| log.borrow_mut().rows.push(index))
                        },
                    )),
            )
            .child({
                let log = Rc::clone(&log);
                ListRow::new(("row", 2_usize), "Formatted heading")
                    .rich_content(
                        div()
                            .flex()
                            .child("Formatted ")
                            .child(div().italic().child("heading")),
                    )
                    .on_click(move |_, _, _| log.borrow_mut().rows.push(2))
            })
            .child(
                div().flex_1().child(
                    EmptyState::new(Icon::Inbox, "Nothing to review")
                        .description("Agent changes appear here."),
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
        let view = cx.new(|_| Host {
            log: sink,
            active: 0,
        });
        components::window_root(view, window, cx)
    });
    visual.simulate_resize(size(px(800.0), px(500.0)));
    frame(visual);
    (log, visual)
}

fn frame(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
}

#[gpui::test]
fn the_activity_bar_reports_top_and_footer_items(cx: &mut TestAppContext) {
    let (log, cx) = host(cx);
    cx.update(|window, cx| window.click(ActivityBar::item_id(1), cx));
    frame(cx);
    // Footer items are numbered after the top items.
    cx.update(|window, cx| window.click(ActivityBar::item_id(2), cx));
    frame(cx);
    assert_eq!(log.borrow().selected, [1, 2]);
    let problems = cx.update(|window, _| window.find_by_label("Problems").bounds());
    assert!(problems.size.width > px(0.0));
}

#[gpui::test]
fn list_rows_including_rich_content_report_clicks_and_keep_accessible_names(
    cx: &mut TestAppContext,
) {
    let (log, cx) = host(cx);
    let row = cx.update(|window, _| window.find_by_label("周记 🙂.md").bounds().center());
    cx.simulate_click(row, gpui::Modifiers::default());
    frame(cx);
    cx.update(|window, cx| window.click(("row", 1_usize), cx));
    frame(cx);
    let rich = cx.update(|window, _| window.find_by_label("Formatted heading").bounds().center());
    cx.simulate_click(rich, gpui::Modifiers::default());
    frame(cx);
    assert_eq!(log.borrow().rows, [0, 1, 2]);
}
