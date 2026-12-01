//! In-window application menus for platforms without a global menu bar.

mod bar;
use bar::MenuBar;
use gpui::AppContext as _;
use gpui::{
    AnyElement, App, Context, Entity, Global, InteractiveElement, IntoElement, KeyBinding,
    ParentElement, Render, Styled, WeakEntity, Window, div, px,
};
use gpui_kit::base::{GlobalState, Root, RootPlugin, active_focus_trap};

const KEY_CONTEXT: &str = "PicaWindowMenu";

gpui::actions!(
    pica_window_menu,
    [
        WindowMenuFocusNext,
        WindowMenuFocusPrevious,
        FocusApplicationMenu
    ]
);

/// Installs the per-window menu plugin for roots created after initialization.
pub(super) fn init(cx: &mut App) {
    Root::register_plugin::<WindowMenu>(cx, WindowMenu::new);
    cx.bind_keys([
        KeyBinding::new("f10", FocusApplicationMenu, Some(KEY_CONTEXT)),
        KeyBinding::new("tab", WindowMenuFocusNext, Some(KEY_CONTEXT)),
        KeyBinding::new("shift-tab", WindowMenuFocusPrevious, Some(KEY_CONTEXT)),
    ]);
}

/// Synchronizes rebuilt application menus into every live window. Recents and
/// locale changes therefore update the same entries as the native macOS menu.
pub(super) fn reload(cx: &mut App) {
    sync_menu_state(cx);
    if !cx.has_global::<WindowMenuRegistry>() {
        return;
    }
    let mut bars = std::mem::take(&mut cx.global_mut::<WindowMenuRegistry>().0);
    bars.retain(|bar| {
        bar.update(cx, |plugin, cx| {
            plugin.visible = has_menus(cx);
            plugin
                .menu_bar
                .update(cx, |menu_bar, cx| menu_bar.reload(cx));
            cx.notify();
        })
        .is_ok()
    });
    cx.global_mut::<WindowMenuRegistry>().0 = bars;
}

fn has_menus(cx: &App) -> bool {
    cx.get_menus().is_some_and(|menus| !menus.is_empty())
}

fn sync_menu_state(cx: &mut App) {
    if !cx.has_global::<GlobalState>() {
        return;
    }
    let menus = cx.get_menus().unwrap_or_default();
    GlobalState::global_mut(cx).set_app_menus(menus);
}

fn advance_focus(window: &mut Window, cx: &mut App, advance: fn(&mut Window, &mut App)) {
    let Some(container) = active_focus_trap(window, cx) else {
        advance(window, cx);
        return;
    };
    advance(window, cx);
    let mut visited = Vec::new();
    while !container.contains_focused(window, cx) {
        let focused = window.focused(cx);
        if visited.contains(&focused) {
            container.focus(window, cx);
            break;
        }
        visited.push(focused);
        advance(window, cx);
    }
}

#[derive(Default)]
struct WindowMenuRegistry(Vec<WeakEntity<WindowMenu>>);

impl Global for WindowMenuRegistry {}

/// A root plugin owns the menu bar but leaves all menu actions and popup focus
/// handling to the component library.
struct WindowMenu {
    menu_bar: Entity<MenuBar>,
    visible: bool,
}

impl WindowMenu {
    fn new(_: &mut Window, cx: &mut Context<Self>) -> Self {
        sync_menu_state(cx);
        let visible = has_menus(cx);
        let menu_bar = cx.new(MenuBar::new);
        if !cx.has_global::<WindowMenuRegistry>() {
            cx.set_global(WindowMenuRegistry::default());
        }
        let this = cx.weak_entity();
        cx.global_mut::<WindowMenuRegistry>().0.push(this);
        Self { menu_bar, visible }
    }
}

impl Render for WindowMenu {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // Structural presentation belongs to `decorate`, not Root's overlay.
        div()
    }
}

impl RootPlugin for WindowMenu {
    fn decorate(
        &self,
        surface: AnyElement,
        _: &Root,
        _: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        if !self.visible {
            return surface;
        }
        let shell = crate::Theme::current(cx).shell;
        let bar = self.menu_bar.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .key_context(KEY_CONTEXT)
            .on_action(move |_: &FocusApplicationMenu, window, cx| {
                if active_focus_trap(window, cx).is_none() {
                    bar.update(cx, |bar, cx| bar.focus_menus(window, cx));
                }
            })
            .on_action(|_: &WindowMenuFocusNext, window, cx| {
                advance_focus(window, cx, Window::focus_next);
            })
            .on_action(|_: &WindowMenuFocusPrevious, window, cx| {
                advance_focus(window, cx, Window::focus_prev);
            })
            .child(
                div()
                    .flex_none()
                    .h(px(shell.tab_height))
                    .px(px(shell.panel_padding))
                    .bg(shell.chrome_background)
                    .border_b_1()
                    .border_color(shell.border)
                    .child(self.menu_bar.clone()),
            )
            .child(div().flex_1().min_h_0().child(surface))
            .into_any_element()
    }
}
