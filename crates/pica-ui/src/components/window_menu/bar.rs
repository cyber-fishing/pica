//! In-window application menus. A short pointer corridor connects a selected parent
//! to its flyout, including when the viewport moves the flyout to the left.
use crate::{components::test_target, theme::Theme};
use gpui::{
    AnyElement, Bounds, Context, FocusHandle, InteractiveElement, IntoElement, MouseButton,
    OwnedMenu, OwnedMenuItem as Item, ParentElement, Pixels, Point, Render, Role, ScrollHandle,
    StatefulInteractiveElement, Styled, Task, Window, anchored, deferred, div, point,
    prelude::FluentBuilder, px,
};
use std::{cell::RefCell, rc::Rc, time::Duration};

const WIDTH: f32 = 254.;
const H: f32 = 29.;
const GRACE: Duration = Duration::from_millis(240);

#[derive(Default)]
struct Layout {
    tops: Vec<Bounds<Pixels>>,
    rows: Vec<Bounds<Pixels>>,
}
pub(super) struct MenuBar {
    menus: Vec<OwnedMenu>,
    top: Option<usize>,
    parent: Option<usize>,
    child: Option<usize>,
    flyout: bool,
    focus: FocusHandle,
    origin: Option<FocusHandle>,
    layout: Rc<RefCell<Layout>>,
    pivot: Option<Point<Pixels>>,
    last_pointer: Option<Point<Pixels>>,
    deferred_row: Option<(usize, Task<()>)>,
    scroll: [ScrollHandle; 2],
}
fn label(item: &Item) -> Option<&str> {
    match item {
        Item::Action { name, .. } => Some(name),
        Item::Submenu(m) => Some(&m.name),
        _ => None,
    }
}
fn enabled(item: &Item) -> bool {
    match item {
        Item::Action { disabled, .. } => !*disabled,
        Item::Submenu(m) => !m.disabled,
        _ => false,
    }
}
fn inside_corridor(
    origin: Point<Pixels>,
    p: Point<Pixels>,
    edge: f32,
    top: f32,
    bottom: f32,
) -> bool {
    let (x, y) = (f32::from(origin.x), f32::from(origin.y));
    let dx = edge - x;
    if dx.abs() < 1. {
        return false;
    }
    let t = (f32::from(p.x) - x) / dx;
    (0.0..=1.0).contains(&t)
        && f32::from(p.y) >= y + t * (top - y) - 3.
        && f32::from(p.y) <= y + t * (bottom - y) + 3.
}
impl MenuBar {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            menus: cx.get_menus().unwrap_or_default(),
            top: None,
            parent: None,
            child: None,
            flyout: false,
            focus: cx.focus_handle(),
            origin: None,
            layout: Default::default(),
            pivot: None,
            last_pointer: None,
            deferred_row: None,
            scroll: Default::default(),
        }
    }
    pub(super) fn focus_menus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(i) = self.menus.iter().position(|m| !m.disabled) {
            self.open(i, window, cx);
        }
    }
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.menus = cx.get_menus().unwrap_or_default();
        self.top = None;
        self.origin = None;
        self.clear_rows();
        cx.notify();
    }
    fn clear_rows(&mut self) {
        self.parent = None;
        self.child = None;
        self.flyout = false;
        self.pivot = None;
        self.last_pointer = None;
        self.deferred_row = None;
        self.scroll = Default::default();
    }
    fn open(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        if self.menus[i].disabled {
            return;
        }
        if self.top.is_none() {
            self.origin = w.focused(cx);
        }
        self.clear_rows();
        self.top = Some(i);
        self.focus.focus(w, cx);
        cx.notify();
    }
    fn close(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.top = None;
        self.clear_rows();
        if let Some(f) = self.origin.take() {
            f.focus(w, cx);
        }
        cx.notify();
    }
    fn items(&self, child: bool) -> &[Item] {
        let Some(menu) = self.top.and_then(|i| self.menus.get(i)) else {
            return &[];
        };
        if !child {
            return &menu.items;
        }
        if let Some(Item::Submenu(m)) = self.parent.and_then(|i| menu.items.get(i)) {
            &m.items
        } else {
            &[]
        }
    }
    fn coords(&self, sub: bool, w: &Window) -> Point<Pixels> {
        let viewport = w.viewport_size();
        let layout = self.layout.borrow();
        let fallback = point(px(0.), px(32.));
        let Some(b) = self.top.and_then(|i| layout.tops.get(i)) else {
            return fallback;
        };
        let x = b.left().min((viewport.width - px(WIDTH)).max(px(0.)));
        if !sub {
            return point(x, b.bottom());
        }
        let y = self
            .parent
            .and_then(|i| layout.rows.get(i))
            .map_or(b.bottom(), Bounds::top);
        let x = if x + px(2. * WIDTH) > viewport.width {
            (x - px(WIDTH)).max(px(0.))
        } else {
            x + px(WIDTH)
        };
        let height =
            (self.items(true).len() as f32 * H + 8.).min(f32::from(viewport.height - b.bottom()));
        point(x, y.min(viewport.height - px(height)).max(b.bottom()))
    }
    fn activate(&mut self, sub: bool, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.items(sub).get(i).filter(|i| enabled(i)) else {
            return;
        };
        if let Item::Action { action, .. } = item {
            let action = action.boxed_clone();
            self.close(w, cx);
            w.dispatch_action(action, cx);
            return;
        }
        self.choose(sub, i, w, true, cx);
    }
    fn choose(
        &mut self,
        sub: bool,
        i: usize,
        w: &Window,
        open_child: bool,
        cx: &mut Context<Self>,
    ) {
        self.deferred_row = None;
        if sub {
            self.child = Some(i);
        } else {
            self.parent = Some(i);
            self.child = None;
            self.flyout = open_child && matches!(self.items(false).get(i), Some(Item::Submenu(_)));
            self.pivot = self.flyout.then(|| w.mouse_position());
        }
        cx.notify();
    }
    fn hover(&mut self, sub: bool, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        let prev = self.last_pointer.replace(w.mouse_position());
        if sub {
            self.deferred_row = None;
            if self.child != Some(i) {
                self.choose(true, i, w, false, cx);
            }
            return;
        }
        if self.parent == Some(i) {
            self.deferred_row = None;
            if self.flyout {
                self.pivot = Some(w.mouse_position());
            }
            return;
        }
        if self.flyout
            && let Some(origin) = self.pivot
        {
            let at = self.coords(true, w);
            let edge = if at.x < origin.x {
                at.x + px(WIDTH)
            } else {
                at.x
            };
            let bottom =
                (at.y + px(self.items(true).len() as f32 * H + 8.)).min(w.viewport_size().height);
            let toward =
                prev.is_none_or(|p| (edge - w.mouse_position().x).abs() <= (edge - p.x).abs());
            if toward
                && inside_corridor(
                    origin,
                    w.mouse_position(),
                    edge.into(),
                    at.y.into(),
                    bottom.into(),
                )
            {
                if !self.deferred_row.as_ref().is_some_and(|(row, _)| *row == i) {
                    self.deferred_row = Some((
                        i,
                        cx.spawn_in(w, async move |this, cx| {
                            cx.background_executor().timer(GRACE).await;
                            let _ = this
                                .update_in(cx, |this, w, cx| this.choose(false, i, w, true, cx));
                        }),
                    ));
                }
                return;
            }
        }
        self.choose(false, i, w, true, cx);
    }
    fn keys(&mut self, e: &gpui::KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let Some(top) = self.top else { return };
        let sub = self.flyout;
        self.deferred_row = None;
        let indexes: Vec<_> = self
            .items(sub)
            .iter()
            .enumerate()
            .filter(|(_, v)| enabled(v))
            .map(|(i, _)| i)
            .collect();
        let selected = if sub { self.child } else { self.parent };
        let key = e.keystroke.key.as_str();
        match key {
            "escape" | "left" if sub => {
                self.flyout = false;
                self.child = None;
                cx.notify();
            }
            "escape" | "tab" => self.close(w, cx),
            "right"
                if !sub
                    && self.parent.is_some_and(|i| {
                        matches!(self.items(false).get(i), Some(Item::Submenu(_)))
                    }) =>
            {
                self.flyout = true;
                self.child = self.items(true).iter().position(enabled);
                cx.notify();
            }
            "right" | "left" => {
                let n = self.menus.len();
                let next = (top + if key == "left" { n - 1 } else { 1 }) % n;
                self.open(next, w, cx);
            }
            "up" | "down" | "home" | "end" if !indexes.is_empty() => {
                let current = selected.and_then(|s| indexes.iter().position(|&i| i == s));
                let n = indexes.len();
                let i = indexes[match key {
                    "home" => 0,
                    "end" => n - 1,
                    "up" => current.map_or(n - 1, |x| (x + n - 1) % n),
                    _ => current.map_or(0, |x| (x + 1) % n),
                }];
                self.choose(sub, i, w, false, cx);
                self.scroll[usize::from(sub)].scroll_to_item(i);
            }
            "enter" | "space" => {
                if let Some(i) = selected {
                    self.activate(sub, i, w, cx);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
        w.prevent_default();
    }
    fn popup(&self, sub: bool, w: &Window, cx: &mut Context<Self>) -> AnyElement {
        let t = Theme::current(cx);
        let sh = t.shell;
        let at = self.coords(sub, w);
        let rows = self
            .items(sub)
            .iter()
            .enumerate()
            .map(|(i, item)| {
                let Some(text) = label(item) else {
                    return div()
                        .h(px(7.))
                        .border_b_1()
                        .border_color(sh.border)
                        .into_any_element();
                };
                let selected = Some(i) == if sub { self.child } else { self.parent };
                let is_parent = matches!(item, Item::Submenu(_));
                let hint = match item {
                    Item::Action {
                        action, checked, ..
                    } => {
                        if *checked {
                            "✓".to_string()
                        } else {
                            w.keystroke_text_for(action.as_ref(), cx)
                        }
                    }
                    Item::Submenu(_) => "›".into(),
                    _ => String::new(),
                };
                let available = enabled(item);
                let row = div()
                    .id(("menu-option", i))
                    .role(Role::MenuItem)
                    .aria_label(text.to_owned())
                    .aria_selected(selected)
                    .when(is_parent, |r| r.aria_expanded(selected && self.flyout))
                    .h(px(H))
                    .px_2()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .rounded(px(sh.radius_sm))
                    .when(selected, |r| r.bg(sh.row_active))
                    .when(!available, |r| {
                        r.text_color(t.text_muted).aria_description(crate::i18n::tr(
                            if text == crate::i18n::tr("menu.clear_recents").as_ref() {
                                "workbench.no_recent_to_clear"
                            } else {
                                "workbench.action_unavailable"
                            },
                        ))
                    })
                    .on_mouse_move(cx.listener(move |this, _, w, cx| this.hover(sub, i, w, cx)))
                    .on_click(cx.listener(move |this, _, w, cx| this.activate(sub, i, w, cx)))
                    .child(div().flex_1().min_w_0().truncate().child(text.to_owned()))
                    .child(div().text_xs().child(hint));
                test_target(row).into_any_element()
            })
            .collect::<Vec<_>>();
        let loc = self.layout.clone();
        let list = div()
            .on_children_prepainted(move |bounds, _, _| {
                if !sub {
                    loc.borrow_mut().rows = bounds.to_vec();
                }
            })
            .id(if sub { "menu-child" } else { "menu-parent" })
            .role(Role::Menu)
            .w(px(WIDTH))
            .max_h(w.viewport_size().height - at.y)
            .overflow_y_scroll()
            .track_scroll(&self.scroll[usize::from(sub)])
            .p_1()
            .border_1()
            .border_color(sh.border)
            .rounded(px(sh.radius_sm))
            .bg(sh.surface)
            .shadow_md()
            .occlude()
            .children(rows);
        deferred(anchored().position(at).child(list))
            .with_priority(usize::from(sub) + 2)
            .into_any_element()
    }
}
impl Render for MenuBar {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let loc = self.layout.clone();
        let t = Theme::current(cx);
        let tops = self
            .menus
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let active = self.top == Some(i);
                let label = m.name.clone();
                test_target(
                    div()
                        .id(("app-menu", i))
                        .role(Role::MenuItem)
                        .aria_label(label.clone())
                        .aria_expanded(active)
                        .h_full()
                        .flex()
                        .items_center()
                        .px_2()
                        .when(active, |e| e.bg(t.shell.row_active))
                        .child(label)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, w, cx| {
                                if this.top == Some(i) {
                                    this.close(w, cx);
                                } else {
                                    this.open(i, w, cx);
                                }
                                cx.stop_propagation();
                            }),
                        )
                        .on_hover(cx.listener(move |this, on: &bool, w, cx| {
                            if *on && this.top.is_some() && this.top != Some(i) {
                                this.open(i, w, cx);
                            }
                        })),
                )
            })
            .collect::<Vec<_>>();
        let mut bar = div()
            .id("application-menubar")
            .role(Role::MenuBar)
            .h_full()
            .text_color(t.shell.text)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::keys))
            .child(
                div()
                    .h_full()
                    .flex()
                    .on_children_prepainted(move |b, _, _| loc.borrow_mut().tops = b.to_vec())
                    .children(tops),
            );
        if self.top.is_some() {
            let top = self.coords(false, w).y;
            let backdrop = div()
                .id("app-menu-dismiss")
                .w(w.viewport_size().width)
                .h(w.viewport_size().height - top)
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, w, cx| {
                        this.close(w, cx);
                        cx.stop_propagation();
                    }),
                );
            bar = bar
                .child(
                    deferred(anchored().position(point(px(0.), top)).child(backdrop))
                        .with_priority(1),
                )
                .child(self.popup(false, w, cx));
            if self.flyout {
                bar = bar.child(self.popup(true, w, cx));
            }
        }
        bar
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pointer_corridor_handles_a_flyout_on_either_side_and_excludes_away_motion() {
        let start = point(px(150.), px(80.));
        for end in [250., 50.] {
            let mid = (150. + end) / 2.;
            assert!(inside_corridor(
                start,
                point(px(mid), px(96.)),
                end,
                50.,
                140.
            ));
            assert!(!inside_corridor(
                start,
                point(px(mid), px(130.)),
                end,
                50.,
                140.
            ));
            assert!(!inside_corridor(
                start,
                point(px(300. - mid), px(80.)),
                end,
                50.,
                140.
            ));
        }
    }
}
