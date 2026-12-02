//! The chrome component layer driven through real windows: dialogs, menus,
//! toggles, selects, toasts and the theme bridge.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "clippy's allow-*-in-tests covers `#[cfg(test)]` modules, not integration test crates"
)]

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AppContext as _, Context, Entity, FocusHandle, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, Styled as _, TestAppContext,
    VisualTestContext, Window, div, px, size,
};
use gpui_kit::test::{TestQueryExt as _, TestSupportExt as _, TestWindowExt as _};
use pica_ui::Theme;
use pica_ui::components::{
    self, CANCEL_BUTTON, CONFIRM_BUTTON, Checkbox, ConfirmDialog, ContextMenuExt as _, Menu,
    PromptDialog, SegmentedControl, Select, SelectEvent, Switch, TextInput, ToastKind, UiStrings,
};

/// Everything the host view's controls reported.
#[derive(Default)]
struct Log {
    menu: Vec<&'static str>,
    switch: Vec<bool>,
    checkbox: Vec<bool>,
    segment: Vec<usize>,
    select: Vec<SharedString>,
}

struct Host {
    focus: FocusHandle,
    log: Rc<RefCell<Log>>,
    wrap: bool,
    ticked: bool,
    segment: usize,
    select: Entity<Select>,
}

impl Host {
    fn new(log: Rc<RefCell<Log>>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let select = cx.new(|cx| {
            Select::new(
                [
                    ("light".into(), "Light".into()),
                    ("dark".into(), "Dark".into()),
                ],
                Some("light"),
                window,
                cx,
            )
        });
        let sink = Rc::clone(&log);
        cx.subscribe(&select, move |_, _, event: &SelectEvent, _| {
            let SelectEvent::Changed(value) = event;
            sink.borrow_mut().select.push(value.clone());
        })
        .detach();
        Self {
            focus: cx.focus_handle(),
            log,
            wrap: false,
            ticked: false,
            segment: 0,
            select,
        }
    }
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let that = this.clone();
        let ticking = this.clone();
        let log = Rc::clone(&self.log);
        div()
            .id("host")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .w(px(200.0))
                    .h(px(40.0))
                    .child(
                        div()
                            .id("menu-target")
                            .size_full()
                            .child("right-click me")
                            .test_support(),
                    )
                    .with_context_menu(move |_, _| {
                        let (rename, delete) = (Rc::clone(&log), Rc::clone(&log));
                        Menu::new()
                            .item("Rename", move |_, _| {
                                rename.borrow_mut().menu.push("rename")
                            })
                            .separator()
                            .item("Delete", move |_, _| {
                                delete.borrow_mut().menu.push("delete")
                            })
                            .disabled_item("Unavailable")
                    }),
            )
            .child(
                Switch::new("wrap")
                    .label("Wrap lines")
                    .checked(self.wrap)
                    .on_change(move |checked, _, cx| {
                        this.update(cx, |host, cx| {
                            host.wrap = checked;
                            host.log.borrow_mut().switch.push(checked);
                            cx.notify();
                        })
                        .ok();
                    }),
            )
            .child(
                Checkbox::new("tick")
                    .label("Publish")
                    .checked(self.ticked)
                    .on_change(move |checked, _, cx| {
                        ticking
                            .update(cx, |host, cx| {
                                host.ticked = checked;
                                host.log.borrow_mut().checkbox.push(checked);
                                cx.notify();
                            })
                            .ok();
                    }),
            )
            .child(
                SegmentedControl::new("mode")
                    .option("Light")
                    .option("Dark")
                    .option("System")
                    .selected(self.segment)
                    .on_change(move |index, _, cx| {
                        that.update(cx, |host, cx| {
                            host.segment = index;
                            host.log.borrow_mut().segment.push(index);
                            cx.notify();
                        })
                        .ok();
                    }),
            )
            .child(div().w(px(200.0)).child(self.select.clone()))
    }
}

/// A host in a window with the component layer installed.
fn host(cx: &mut TestAppContext) -> (Entity<Host>, Rc<RefCell<Log>>, &mut VisualTestContext) {
    cx.update(|cx| {
        components::init(cx);
        Theme::light().install(cx);
        cx.set_reduce_motion(true);
    });
    let log = Rc::new(RefCell::new(Log::default()));
    let slot: Rc<RefCell<Option<Entity<Host>>>> = Rc::default();
    let (sink, out) = (Rc::clone(&log), Rc::clone(&slot));
    let (_, visual) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| Host::new(sink, window, cx));
        *out.borrow_mut() = Some(view.clone());
        components::window_root(view, window, cx)
    });
    visual.simulate_resize(size(px(900.0), px(700.0)));
    let view = slot.borrow_mut().take().expect("the host was built");
    let focus = view.read_with(visual, |host, _| host.focus.clone());
    visual.update(|window, cx| {
        window.focus(&focus, cx);
        window.render_frame(cx);
    });
    (view, log, visual)
}

fn frame(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
}

/// Lets `duration` of test time pass, drawing frames so transitions advance.
fn settle(cx: &mut VisualTestContext, duration: Duration) {
    let step = Duration::from_millis(50);
    let mut elapsed = Duration::ZERO;
    while elapsed < duration {
        cx.executor().advance_clock(step);
        frame(cx);
        elapsed += step;
    }
}

/// Long enough for any dialog or toast transition to finish.
const TRANSITION: Duration = Duration::from_millis(600);

fn has_dialog(cx: &mut VisualTestContext) -> bool {
    cx.update(components::has_dialog)
}

fn host_focused(view: &Entity<Host>, cx: &mut VisualTestContext) -> bool {
    let focus = view.read_with(cx, |host, _| host.focus.clone());
    cx.update(|window, _| focus.is_focused(window))
}

#[gpui::test]
fn the_component_theme_follows_the_installed_theme(cx: &mut TestAppContext) {
    let (_, _, cx) = host(cx);
    let light = cx.update(|_, cx| gpui_kit::component::Theme::global(cx).clone());
    assert!(!light.mode.is_dark());
    assert_eq!(light.primary, Theme::light().shell.accent);
    assert_eq!(light.danger, Theme::light().shell.danger);

    cx.update(|_, cx| Theme::dark().install(cx));
    let dark = cx.update(|_, cx| gpui_kit::component::Theme::global(cx).clone());
    assert!(dark.mode.is_dark());
    assert_eq!(dark.primary, Theme::dark().shell.accent);
    assert_eq!(dark.popover, Theme::dark().shell.surface);
    assert_ne!(light.background, dark.background);
}

#[gpui::test]
fn confirming_runs_the_action_once_and_gives_focus_back(cx: &mut TestAppContext) {
    let (view, _, cx) = host(cx);
    let confirmed = Rc::new(Cell::new(0));
    let counter = Rc::clone(&confirmed);
    cx.update(|window, cx| {
        ConfirmDialog::new("Delete note?", "笔记.md will be moved to the trash.")
            .danger()
            .open(window, cx, move |_, _| counter.set(counter.get() + 1));
    });
    frame(cx);
    assert!(has_dialog(cx));
    assert!(!host_focused(&view, cx), "the dialog traps focus");

    cx.update(|window, cx| window.click(CONFIRM_BUTTON, cx));
    frame(cx);
    assert_eq!(confirmed.get(), 1);
    assert!(!has_dialog(cx));
    settle(cx, TRANSITION);
    assert!(host_focused(&view, cx), "focus returns to the opener");
}

#[gpui::test]
fn the_extra_action_closes_the_dialog_and_runs_without_confirming(cx: &mut TestAppContext) {
    let (_, _, cx) = host(cx);
    let confirmed = Rc::new(Cell::new(0));
    let extra = Rc::new(Cell::new(0));
    let (confirm_counter, extra_counter) = (Rc::clone(&confirmed), Rc::clone(&extra));
    cx.update(|window, cx| {
        ConfirmDialog::new("Export?", "有 2 篇不会发布。")
            .extra_action("管理…", move |_, _| {
                extra_counter.set(extra_counter.get() + 1)
            })
            .open(window, cx, move |_, _| {
                confirm_counter.set(confirm_counter.get() + 1);
            });
    });
    frame(cx);
    cx.update(|window, cx| window.click(components::EXTRA_BUTTON, cx));
    frame(cx);
    assert_eq!((confirmed.get(), extra.get()), (0, 1));
    assert!(!has_dialog(cx));
}

#[gpui::test]
fn a_review_dialog_can_be_confirmed_from_its_button(cx: &mut TestAppContext) {
    let (_, _, cx) = host(cx);
    let confirmed = Rc::new(Cell::new(0));
    let counter = Rc::clone(&confirmed);
    cx.update(|window, cx| {
        ConfirmDialog::new("Review", "Generated site")
            .review_action("Preview in browser", |_, _| {})
            .danger()
            .open(window, cx, move |_, _| counter.set(counter.get() + 1));
    });
    frame(cx);
    cx.update(|window, cx| window.click(CONFIRM_BUTTON, cx));
    frame(cx);
    assert_eq!(confirmed.get(), 1);
    assert!(!has_dialog(cx));
}

#[gpui::test]
fn danger_confirmation_focuses_cancel_and_enter_cancels(cx: &mut TestAppContext) {
    let (view, _, cx) = host(cx);
    let confirmed = Rc::new(Cell::new(0));
    let counter = Rc::clone(&confirmed);
    cx.update(|window, cx| {
        ConfirmDialog::new("Delete note?", "笔记.md will be moved to the trash.")
            .danger()
            .open(window, cx, move |_, _| counter.set(counter.get() + 1));
    });
    frame(cx);
    assert!(has_dialog(cx));
    assert_eq!(
        cx.update(|window, _| window.find(CANCEL_BUTTON).focused()),
        Some(true),
        "Cancel starts focused in a danger confirmation"
    );

    cx.update(|window, cx| window.press("enter", cx));
    frame(cx);
    assert_eq!(confirmed.get(), 0);
    assert!(!has_dialog(cx), "Enter activates Cancel");
    settle(cx, TRANSITION);
    assert!(host_focused(&view, cx), "focus returns to the opener");
}

#[gpui::test]
fn escape_and_cancel_close_without_confirming(cx: &mut TestAppContext) {
    let (view, _, cx) = host(cx);
    let confirmed = Rc::new(Cell::new(0));
    for dismiss in ["escape", "cancel"] {
        let counter = Rc::clone(&confirmed);
        cx.update(|window, cx| {
            ConfirmDialog::new("Discard changes?", "Unsaved edits are lost.").open(
                window,
                cx,
                move |_, _| counter.set(counter.get() + 1),
            );
        });
        frame(cx);
        assert!(has_dialog(cx), "{dismiss}: opened");
        if dismiss == "escape" {
            cx.update(|window, cx| window.press("escape", cx));
        } else {
            cx.update(|window, cx| window.click(CANCEL_BUTTON, cx));
        }
        frame(cx);
        assert!(!has_dialog(cx), "{dismiss}: closed");
        settle(cx, TRANSITION);
        assert!(host_focused(&view, cx), "{dismiss}: focus restored");
    }
    assert_eq!(confirmed.get(), 0);
}

#[gpui::test]
fn the_confirm_dialog_uses_the_installed_strings(cx: &mut TestAppContext) {
    let (_, _, cx) = host(cx);
    cx.update(|_, cx| {
        UiStrings {
            cancel: "取消".into(),
            delete: "删除".into(),
            ..UiStrings::english()
        }
        .install(cx);
    });
    cx.update(|window, cx| {
        ConfirmDialog::new("删除笔记？", "笔记.md")
            .danger()
            .open(window, cx, |_, _| {});
    });
    frame(cx);
    let (confirm, cancel) = cx.update(|window, _| {
        (
            window.find(CONFIRM_BUTTON).label().map(str::to_owned),
            window.find(CANCEL_BUTTON).label().map(str::to_owned),
        )
    });
    assert_eq!(confirm.as_deref(), Some("删除"));
    assert_eq!(cancel.as_deref(), Some("取消"));
}

fn open_prompt(
    cx: &mut VisualTestContext,
    value: &str,
    select: Option<std::ops::Range<usize>>,
    on_submit: impl Fn(&str) -> Result<(), SharedString> + 'static,
) -> Entity<TextInput> {
    let value = value.to_owned();
    let field = cx.update(|window, cx| {
        let mut prompt = PromptDialog::new("Rename").label("Name").value(value);
        if let Some(range) = select {
            prompt = prompt.select(range);
        }
        prompt.open(window, cx, move |text, _, _| on_submit(text))
    });
    frame(cx);
    field
}

#[gpui::test]
fn a_prompt_selects_the_stem_and_submits_on_enter(cx: &mut TestAppContext) {
    let (view, _, cx) = host(cx);
    let submitted = Rc::new(RefCell::new(Vec::<String>::new()));
    let sink = Rc::clone(&submitted);
    // "笔记" is six bytes; the extension stays out of the selection.
    let field = open_prompt(cx, "笔记.md", Some(0..6), move |text| {
        sink.borrow_mut().push(text.to_owned());
        Ok(())
    });
    assert!(has_dialog(cx));
    let (selection, focused) = cx.update(|window, cx| {
        let field = field.read(cx);
        (
            field.selection(cx),
            field.focus_handle(cx).is_focused(window),
        )
    });
    assert_eq!(selection, 0..6);
    assert!(focused, "the field takes focus when the prompt opens");

    // Typing replaces the selected stem and keeps the extension.
    cx.update(|window, cx| window.input("日记🦀", cx));
    assert_eq!(
        field.read_with(cx, |field, cx| field.value(cx)),
        SharedString::from("日记🦀.md")
    );
    cx.update(|window, cx| window.press("enter", cx));
    frame(cx);
    assert_eq!(*submitted.borrow(), ["日记🦀.md"]);
    assert!(!has_dialog(cx));
    settle(cx, TRANSITION);
    assert!(host_focused(&view, cx), "focus returns to the opener");
}

#[gpui::test]
fn a_prompt_selects_everything_by_default(cx: &mut TestAppContext) {
    let (_, _, cx) = host(cx);
    let field = open_prompt(cx, "notes", None, |_| Ok(()));
    let selection = field.read_with(cx, |field, cx| field.selection(cx));
    assert_eq!(selection, 0.."notes".len());
}

#[gpui::test]
fn a_rejected_prompt_stays_open_and_shows_the_error(cx: &mut TestAppContext) {
    let (_, _, cx) = host(cx);
    let attempts = Rc::new(Cell::new(0));
    let counter = Rc::clone(&attempts);
    let field = open_prompt(cx, "a.md", None, move |text| {
        counter.set(counter.get() + 1);
        if text == "a.md" {
            Err("A file with that name already exists.".into())
        } else {
            Ok(())
        }
    });
    cx.update(|window, cx| window.click(CONFIRM_BUTTON, cx));
    frame(cx);
    assert_eq!(attempts.get(), 1);
    assert!(has_dialog(cx), "a rejected name keeps the prompt open");
    assert_eq!(
        field.read_with(cx, |field, _| field.error().cloned()),
        Some("A file with that name already exists.".into())
    );

    // Editing clears the error; a valid name closes the prompt.
    cx.update(|window, cx| window.input("b.md", cx));
    assert_eq!(field.read_with(cx, |field, _| field.error().cloned()), None);
    cx.update(|window, cx| window.press("enter", cx));
    frame(cx);
    assert_eq!(attempts.get(), 2);
    assert!(!has_dialog(cx));
}

#[gpui::test]
fn an_empty_prompt_is_required_before_the_handler_runs(cx: &mut TestAppContext) {
    let (_, _, cx) = host(cx);
    let attempts = Rc::new(Cell::new(0));
    let counter = Rc::clone(&attempts);
    let field = open_prompt(cx, "", None, move |_| {
        counter.set(counter.get() + 1);
        Ok(())
    });
    cx.update(|window, cx| window.input("   ", cx));
    cx.update(|window, cx| window.press("enter", cx));
    frame(cx);
    assert_eq!(attempts.get(), 0);
    assert!(has_dialog(cx));
    assert_eq!(
        field.read_with(cx, |field, _| field.error().cloned()),
        Some(UiStrings::english().required)
    );
}

#[gpui::test]
fn a_context_menu_opens_on_right_click_and_runs_the_item(cx: &mut TestAppContext) {
    let (_, log, cx) = host(cx);
    cx.update(|window, cx| window.right_click("menu-target", cx));
    frame(cx);
    let labels: Vec<String> = cx.update(|window, _| {
        window
            .find_all_by_role(gpui::Role::MenuItem)
            .iter()
            .filter_map(|item| item.label().map(str::to_owned))
            .collect()
    });
    assert_eq!(labels, ["Rename", "Delete", "Unavailable"]);

    let delete = cx.update(|window, _| window.find_by_label("Delete").bounds().center());
    cx.simulate_click(delete, gpui::Modifiers::default());
    frame(cx);
    assert_eq!(log.borrow().menu, ["delete"]);

    // A disabled item does nothing.
    cx.update(|window, cx| window.right_click("menu-target", cx));
    frame(cx);
    let unavailable = cx.update(|window, _| window.find_by_label("Unavailable").bounds().center());
    cx.simulate_click(unavailable, gpui::Modifiers::default());
    frame(cx);
    assert_eq!(log.borrow().menu, ["delete"]);
}

#[gpui::test]
fn switches_and_segments_report_the_requested_value(cx: &mut TestAppContext) {
    let (view, log, cx) = host(cx);
    cx.update(|window, cx| window.click("wrap", cx));
    frame(cx);
    assert_eq!(log.borrow().switch, [true]);
    assert!(view.read_with(cx, |host, _| host.wrap));
    // Controlled: a second click asks for the opposite of what is drawn.
    cx.update(|window, cx| window.click("wrap", cx));
    frame(cx);
    assert_eq!(log.borrow().switch, [true, false]);

    cx.update(|window, cx| window.click(SegmentedControl::option_id(2), cx));
    frame(cx);
    assert_eq!(log.borrow().segment, [2]);
    assert_eq!(view.read_with(cx, |host, _| host.segment), 2);
}

#[gpui::test]
fn a_checkbox_reports_the_value_it_asks_for(cx: &mut TestAppContext) {
    let (view, log, cx) = host(cx);
    cx.update(|window, cx| window.click("tick", cx));
    frame(cx);
    cx.update(|window, cx| window.click("tick", cx));
    frame(cx);
    assert_eq!(log.borrow().checkbox, [true, false]);
    assert!(!view.read_with(cx, |host, _| host.ticked));
}

#[gpui::test]
fn a_select_reports_the_chosen_value(cx: &mut TestAppContext) {
    let (view, log, cx) = host(cx);
    let select = view.read_with(cx, |host, _| host.select.clone());
    assert_eq!(
        select.read_with(cx, |select, cx| select.selected(cx)),
        Some("light".into())
    );
    cx.update(|window, cx| {
        select.update(cx, |select, cx| select.set_selected("dark", window, cx));
    });
    assert_eq!(
        select.read_with(cx, |select, cx| select.selected(cx)),
        Some("dark".into())
    );
    assert!(log.borrow().select.is_empty(), "set_selected is silent");

    // Open the list from its trigger, move up from Dark to Light, choose.
    cx.update(|window, cx| window.click("input", cx));
    frame(cx);
    cx.update(|window, cx| window.press("up", cx));
    cx.update(|window, cx| window.press("enter", cx));
    frame(cx);
    assert_eq!(log.borrow().select, [SharedString::from("light")]);
    assert_eq!(
        select.read_with(cx, |select, cx| select.selected(cx)),
        Some("light".into())
    );
}

#[gpui::test]
fn toasts_show_and_errors_stay_until_dismissed(cx: &mut TestAppContext) {
    let (_, _, cx) = host(cx);
    cx.update(|window, cx| {
        components::toast(window, cx, ToastKind::Success, "Saved");
        components::toast(window, cx, ToastKind::Error, "Could not save 笔记.md");
    });
    frame(cx);
    assert_eq!(cx.update(components::toast_count), 2);

    // The success toast times out; the error waits for the user.
    settle(cx, Duration::from_secs(7));
    assert_eq!(cx.update(components::toast_count), 1);

    cx.update(components::clear_toasts);
    settle(cx, TRANSITION);
    assert_eq!(cx.update(components::toast_count), 0);
}
