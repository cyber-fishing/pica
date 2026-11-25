//! A gallery of Pica's chrome components in both themes, for checking how
//! they look and behave together.
//!
//! ```text
//! cargo run -p pica-ui --example components
//! ```
//!
//! Everything here goes through `pica_ui::components`; feature code never
//! names the underlying library.

use gpui::{
    App, AppContext as _, Bounds, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    WindowBounds, WindowOptions, div, px, size,
};
use pica_ui::Theme;
use pica_ui::components::{
    self, ActivityBar, BadgeTone, Button, ConfirmDialog, ContextMenuExt as _, CountBadge,
    EmptyState, Icon, ListRow, Menu, NumberInput, PromptDialog, SectionHeader, SegmentedControl,
    Select, Switch, TextInput, ToastKind, icon_button, tooltip,
};

struct Gallery {
    dark: bool,
    wrap: bool,
    density: usize,
    panel: usize,
    row: usize,
    name: Entity<TextInput>,
    size: Entity<NumberInput>,
    select: Entity<Select>,
    status: SharedString,
}

impl Gallery {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| {
            TextInput::new(window, cx)
                .label("File name")
                .placeholder("Untitled.md", window, cx)
        });
        let size =
            cx.new(|cx| NumberInput::new(16.0, 8.0, 32.0, 1.0, window, cx).label("Font size"));
        let select = cx.new(|cx| {
            Select::new(
                [
                    ("system".into(), "System".into()),
                    ("serif".into(), "Serif".into()),
                    ("mono".into(), "Monospace".into()),
                ],
                Some("system"),
                window,
                cx,
            )
        });
        Self {
            dark: false,
            wrap: true,
            density: 1,
            panel: 0,
            row: 1,
            name,
            size,
            select,
            status: "Right-click this panel for a context menu.".into(),
        }
    }

    fn set_status(&mut self, status: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.status = status.into();
        cx.notify();
    }
}

fn section(title: &str, theme: &Theme) -> gpui::Div {
    let shell = theme.shell;
    div()
        .flex()
        .flex_col()
        .gap(px(shell.space_sm))
        .p(px(shell.space_lg))
        .rounded(px(shell.radius_lg))
        .border_1()
        .border_color(shell.border)
        .bg(shell.surface)
        .child(
            div()
                .text_size(px(shell.ui_font_size_small))
                .text_color(shell.text_muted)
                .child(title.to_owned()),
        )
}

fn row() -> gpui::Div {
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(8.0))
}

impl Render for Gallery {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(cx);
        let shell = theme.shell;
        let this = cx.entity().downgrade();

        let buttons =
            section("Buttons", &theme)
                .child(
                    row()
                        .child(Button::new("primary").label("Create").primary())
                        .child(Button::new("secondary").label("Cancel"))
                        .child(Button::new("danger").label("Delete").danger())
                        .child(Button::new("ghost").label("Ghost").ghost())
                        .child(Button::new("disabled").label("Disabled").disabled(true))
                        .child(
                            Button::new("with-icon")
                                .icon(Icon::FilePlus)
                                .label("New file"),
                        ),
                )
                .child(
                    row().children(Icon::ALL.iter().enumerate().map(|(index, icon)| {
                        icon_button(("icon", index), *icon, format!("{icon:?}"))
                    })),
                );

        let dialogs = section("Dialogs and toasts", &theme).child(
            row()
                .child(Button::new("open-confirm").label("Confirm…").on_click({
                    let this = this.clone();
                    move |_, window, cx| {
                        let this = this.clone();
                        ConfirmDialog::new(
                            "Delete 笔记.md?",
                            "The file is moved to the trash. You can restore it from there.",
                        )
                        .danger()
                        .open(window, cx, move |window, cx| {
                            components::toast(window, cx, ToastKind::Success, "Moved to the trash");
                            this.update(cx, |gallery, cx| gallery.set_status("Deleted.", cx))
                                .ok();
                        });
                    }
                }))
                .child(Button::new("open-prompt").label("Rename…").on_click({
                    move |_, window, cx| {
                        PromptDialog::new("Rename")
                            .label("New name")
                            .value("笔记.md")
                            .select(0.."笔记".len())
                            .confirm_label("Rename")
                            .open(window, cx, |text, window, cx| {
                                if text.contains('/') {
                                    return Err("A name cannot contain “/”.".into());
                                }
                                components::toast(
                                    window,
                                    cx,
                                    ToastKind::Info,
                                    format!("Renamed to {text}"),
                                );
                                Ok(())
                            });
                    }
                }))
                .child(
                    Button::new("toast-warning")
                        .label("Warning toast")
                        .on_click(|_, window, cx| {
                            components::toast(
                                window,
                                cx,
                                ToastKind::Warning,
                                "Disk is almost full",
                            );
                        }),
                )
                .child(Button::new("toast-error").label("Error toast").on_click(
                    |_, window, cx| {
                        components::toast(
                            window,
                            cx,
                            ToastKind::Error,
                            "Could not save: permission denied",
                        );
                    },
                )),
        );

        let fields = section("Fields", &theme).child(
            div()
                .flex()
                .flex_col()
                .gap(px(shell.space_md))
                .w(px(320.0))
                .child(self.name.clone())
                .child(self.size.clone())
                .child(self.select.clone()),
        );

        let toggles = section("Toggles", &theme).child(
            row()
                .child(
                    Switch::new("dark")
                        .label("Dark theme")
                        .checked(self.dark)
                        .on_change({
                            let this = this.clone();
                            move |dark, _, cx| {
                                if dark { Theme::dark() } else { Theme::light() }.install(cx);
                                this.update(cx, |gallery, cx| {
                                    gallery.dark = dark;
                                    cx.notify();
                                })
                                .ok();
                            }
                        }),
                )
                .child(
                    Switch::new("wrap")
                        .label("Wrap lines")
                        .checked(self.wrap)
                        .on_change({
                            let this = this.clone();
                            move |wrap, _, cx| {
                                this.update(cx, |gallery, cx| {
                                    gallery.wrap = wrap;
                                    cx.notify();
                                })
                                .ok();
                            }
                        }),
                )
                .child(
                    SegmentedControl::new("density")
                        .option("Compact")
                        .option("Comfortable")
                        .option("Spacious")
                        .selected(self.density)
                        .on_change(move |density, _, cx| {
                            this.update(cx, |gallery, cx| {
                                gallery.density = density;
                                cx.notify();
                            })
                            .ok();
                        }),
                ),
        );

        let lists = {
            let this = cx.entity().downgrade();
            let select_panel = this.clone();
            let rows = [
                (Icon::FolderOpen, "notes", 0, None),
                (Icon::FileText, "周记.md", 1, Some(CountBadge::new(3))),
                (Icon::FileText, "读书笔记 📚.md", 1, None),
                (
                    Icon::FileText,
                    "a very long file name that has to be truncated.md",
                    1,
                    Some(CountBadge::new(120).tone(BadgeTone::Danger)),
                ),
                (Icon::Folder, "assets", 0, None),
            ];
            section("Lists, badges and the activity bar", &theme).child(
                div()
                    .flex()
                    .flex_row()
                    .h(px(300.0))
                    .border_1()
                    .border_color(shell.border)
                    .child(
                        ActivityBar::new("activity")
                            .item(Icon::Files, "Files")
                            .item(Icon::Outline, "Outline")
                            .item(Icon::Search, "Search")
                            .item_with_badge(
                                Icon::Bot,
                                "Agent",
                                CountBadge::new(2).tone(BadgeTone::Accent),
                            )
                            .item_with_badge(
                                Icon::Warning,
                                "Problems",
                                CountBadge::new(5).tone(BadgeTone::Warning),
                            )
                            .footer_item(Icon::Settings, "Settings")
                            .active(Some(self.panel))
                            .on_select(move |index, _, cx| {
                                select_panel
                                    .update(cx, |gallery, cx| {
                                        gallery.panel = index;
                                        cx.notify();
                                    })
                                    .ok();
                            }),
                    )
                    .child(
                        div()
                            .w(px(shell.sidebar_width))
                            .flex()
                            .flex_col()
                            .bg(shell.sidebar_background)
                            .border_r_1()
                            .border_color(shell.border)
                            .child(
                                SectionHeader::new("Files")
                                    .count(CountBadge::new(rows.len()))
                                    .action(icon_button("new-file", Icon::FilePlus, "New file"))
                                    .action(icon_button(
                                        "new-folder",
                                        Icon::FolderPlus,
                                        "New folder",
                                    )),
                            )
                            .child(div().flex().flex_col().px(px(shell.space_xs)).children(
                                rows.into_iter().enumerate().map(
                                    |(index, (icon, label, depth, badge))| {
                                        let this = this.clone();
                                        let mut row = ListRow::new(("row", index), label)
                                            .icon(icon)
                                            .depth(depth)
                                            .tooltip(label)
                                            .active(self.row == index)
                                            .on_click(move |_, _, cx| {
                                                this.update(cx, |gallery, cx| {
                                                    gallery.row = index;
                                                    cx.notify();
                                                })
                                                .ok();
                                            });
                                        if let Some(badge) = badge {
                                            row = row.detail(badge);
                                        }
                                        row
                                    },
                                ),
                            )),
                    )
                    .child(
                        div().flex_1().bg(shell.sidebar_background).child(
                            EmptyState::new(Icon::TextSearch, "No results")
                                .description("Nothing in this folder matches “周记 🙂”.")
                                .action(Button::new("clear-search").label("Clear search").small()),
                        ),
                    ),
            )
        };

        let menu_target = cx.entity().downgrade();
        let status = div()
            .id("status")
            .p(px(shell.space_lg))
            .rounded(px(shell.radius_md))
            .bg(shell.notice_background)
            .text_color(shell.notice_text)
            .text_size(px(shell.ui_font_size))
            .tooltip(tooltip("Right-click for actions"))
            .child(self.status.clone())
            .with_context_menu(move |_, _| {
                let (rename, delete) = (menu_target.clone(), menu_target.clone());
                Menu::new()
                    .item_with_icon(Icon::Pencil, "Rename", move |_, cx| {
                        rename
                            .update(cx, |gallery, cx| gallery.set_status("Rename chosen.", cx))
                            .ok();
                    })
                    .item_with_icon(Icon::Copy, "Copy path", |_, _| {})
                    .separator()
                    .item_with_icon(Icon::Trash, "Delete", move |_, cx| {
                        delete
                            .update(cx, |gallery, cx| gallery.set_status("Delete chosen.", cx))
                            .ok();
                    })
                    .disabled_item("Reveal in file manager")
            });

        div()
            .id("gallery")
            .size_full()
            .overflow_y_scroll()
            .bg(shell.chrome_background)
            .text_color(shell.text)
            .font_family(theme.ui_font.clone())
            .p(px(shell.space_xl))
            .flex()
            .flex_col()
            .gap(px(shell.space_lg))
            .child(
                div()
                    .text_size(px(shell.ui_font_size_title))
                    .child("Pica components"),
            )
            .child(status)
            .child(lists)
            .child(buttons)
            .child(dialogs)
            .child(fields)
            .child(toggles)
    }
}

fn main() {
    components::application().run(|cx: &mut App| {
        components::init(cx);
        // `PICA_THEME=dark` starts in the dark theme, for screenshots.
        let dark = std::env::var("PICA_THEME").is_ok_and(|theme| theme == "dark");
        if dark { Theme::dark() } else { Theme::light() }.install(cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(1000.0), px(900.0)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..WindowOptions::default()
        };
        if let Err(error) = components::open_window(options, cx, move |window, cx| {
            cx.new(|cx| Gallery {
                dark,
                ..Gallery::new(window, cx)
            })
        }) {
            eprintln!("cannot open a window: {error}");
            cx.quit();
        }
        cx.activate(true);
    });
}
