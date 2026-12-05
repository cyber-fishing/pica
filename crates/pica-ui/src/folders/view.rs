use gpui::{
    AnyElement, Context, FontStyle, FontWeight, HighlightStyle, InteractiveElement, IntoElement,
    ParentElement, Render, StatefulInteractiveElement, StrikethroughStyle, Styled, StyledText,
    Window, div, font, prelude::FluentBuilder, px, relative, uniform_list,
};
use pica_editor::{ListMarker, RunStyle};
use pica_workspace::EntryKind;

use super::data::{Preview, PreviewLine};
use super::{FolderBrowser, View};
use crate::components::{Button, ControlSize, Icon, Menu, SegmentedControl};
use crate::i18n::{self, tr};
use crate::theme::Theme;

fn action(id: impl Into<gpui::ElementId>, label: gpui::SharedString) -> Button {
    Button::new(id).label(label).small()
}

fn number(n: usize) -> gpui::SharedString {
    i18n::text(
        "folders.count",
        &[("count".into(), n.to_string())],
        "%{count} items",
    )
}
fn kind_name(kind: EntryKind) -> gpui::SharedString {
    tr(match kind {
        EntryKind::Directory => "files.folder",
        EntryKind::Markdown => "files.markdown_file",
        EntryKind::Pdf => "folders.pdf",
        EntryKind::Other => "folders.file",
    })
}
fn glyph(kind: EntryKind) -> Icon {
    match kind {
        EntryKind::Directory => Icon::Folder,
        EntryKind::Markdown => Icon::FileText,
        _ => Icon::File,
    }
}

impl FolderBrowser {
    fn header(&self, theme: &Theme, cx: &mut Context<Self>) -> gpui::Div {
        let owner = cx.weak_entity();
        let trail = super::workspace_location(
            &self.source.root,
            self.directory.as_ref(),
            self.compact_toolbar,
            move |directory, window, cx| {
                let _ = owner.update(cx, |this, cx| {
                    this.focus(window, cx);
                    this.enter(directory, cx);
                });
            },
        );
        let location = div()
            .flex()
            .min_w_0()
            .items_center()
            .gap_1()
            .children(self.directory.is_some().then(|| {
                crate::components::icon_button("folder-parent", Icon::ArrowUp, tr("folders.up"))
                    .inline_icon()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.focus(window, cx);
                        if let Some(path) = &this.directory {
                            this.enter(path.parent(), cx);
                        }
                    }))
            }))
            .child(trail);
        let modes = self.view_control(cx);
        let owner = cx.weak_entity();
        let sort = action(
            "folder-sort",
            tr(if self.place.recent {
                "folders.by_date"
            } else {
                "folders.by_name"
            }),
        )
        .icon(Icon::ChevronDown)
        .dropdown_menu(move |_, cx| {
            let recent = owner
                .read_with(cx, |this, _| this.place.recent)
                .unwrap_or(false);
            [(false, "folders.name"), (true, "folders.modified")]
                .into_iter()
                .fold(Menu::new(), |menu, (by_date, key)| {
                    let owner = owner.clone();
                    menu.checked_item(tr(key), by_date == recent, move |_, cx| {
                        let _ = owner.update(cx, |this, cx| {
                            this.place.recent = by_date;
                            this.sort_rows();
                            this.reveal_selection();
                            cx.notify();
                        });
                    })
                })
        });
        let tools = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(modes)
            .child(sort);
        let warning = self
            .rules
            .as_ref()
            .and_then(|rules| rules.warning())
            .map(|error| {
                div()
                    .text_size(px(theme.shell.ui_font_size_small))
                    .text_color(theme.text_muted)
                    .child(i18n::text(
                        "folders.rules_warning",
                        &[("error".into(), error.to_owned())],
                        "Check .picaignore",
                    ))
            });
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .pb_3()
            .border_b_1()
            .border_color(theme.shell.border)
            .child(location)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(theme.shell.ui_font_size_small))
                            .text_color(theme.text_muted)
                            .children(
                                (self.error.is_none() && self.listing.is_none())
                                    .then(|| number(self.rows.len())),
                            ),
                    )
                    .child(tools),
            )
            .children(warning)
    }

    fn view_control(&self, cx: &Context<Self>) -> AnyElement {
        let owner = cx.weak_entity();
        let selected = self.place.view;
        if self.compact_toolbar {
            return action("folder-view-menu", tr(selected.key()))
                .icon(Icon::ChevronDown)
                .dropdown_menu(move |_, cx| {
                    let selected = owner
                        .read_with(cx, |this, _| this.place.view)
                        .unwrap_or(selected);
                    View::ALL.into_iter().fold(Menu::new(), |menu, mode| {
                        let owner = owner.clone();
                        menu.checked_item(tr(mode.key()), mode == selected, move |_, cx| {
                            let _ = owner.update(cx, |this, cx| this.change_view(mode, cx));
                        })
                    })
                })
                .into_any_element();
        }
        let control = View::ALL.into_iter().fold(
            SegmentedControl::new("folder-views").size(ControlSize::Small),
            |control, mode| control.option(tr(mode.key())),
        );
        control
            .selected(match selected {
                View::Gallery => 0,
                View::List => 1,
                View::Columns => 2,
            })
            .on_change(move |index, _, cx| {
                if let Some(&mode) = View::ALL.get(index) {
                    let _ = owner.update(cx, |this, cx| this.change_view(mode, cx));
                }
            })
            .into_any_element()
    }

    fn row(&self, index: usize, mode: View, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let item = &self.rows[index];
        let entry = &item.entry;
        let chosen = self.place.selected.as_ref() == Some(&entry.path);
        let shell = theme.shell;
        let base = div()
            .id(("folder-entry", index))
            .aria_label(entry.name.clone())
            .role(gpui::Role::Button)
            .min_w_0()
            .debug_selector(move || format!("folder-entry-{index}"))
            .cursor_pointer()
            .rounded(px(shell.radius_sm))
            .when(mode != View::Gallery, |d| {
                d.hover(|d| d.bg(shell.row_hover))
            })
            .when(mode == View::Gallery, |d| {
                let surface = if chosen {
                    shell.surface.blend(shell.row_active)
                } else {
                    shell.surface
                };
                d.h_full()
                    .min_h_0()
                    .overflow_hidden()
                    .block_mouse_except_scroll()
                    .rounded(px(shell.radius_md))
                    .border_1()
                    .border_color(if chosen {
                        shell.focus_ring
                    } else {
                        shell.border
                    })
                    .bg(surface)
                    .hover(|d| {
                        d.bg(shell.surface.blend(shell.row_hover))
                            .border_color(if chosen {
                                shell.focus_ring
                            } else {
                                shell.text_muted
                            })
                    })
            })
            .when(chosen && mode != View::Gallery, |d| d.bg(shell.row_active))
            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                if ev.is_keyboard() {
                    this.activate(index, cx)
                } else {
                    this.click(index, ev.click_count(), window, cx);
                }
            }));
        if mode == View::Gallery {
            let preview = self
                .previews
                .iter()
                .find(|(p, _)| p == &entry.path)
                .map(|(_, preview)| preview);
            let caption = (entry.kind != EntryKind::Markdown).then(|| {
                preview
                    .and_then(|p| p.count)
                    .map(number)
                    .unwrap_or_else(|| kind_name(entry.kind))
            });
            let header = div()
                .flex_none()
                .flex()
                .w_full()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_none()
                        .size(px(shell.toolbar_hit_target))
                        .rounded(px(shell.radius_sm))
                        .bg(shell.control_background)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            glyph(entry.kind)
                                .element()
                                .size(shell.toolbar_icon_size)
                                .color(if entry.kind == EntryKind::Directory {
                                    shell.accent
                                } else {
                                    theme.text_muted
                                }),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(entry.name.clone()),
                        )
                        .children(caption.map(|caption| {
                            div()
                                .truncate()
                                .text_size(px(shell.ui_font_size_small))
                                .text_color(theme.text_muted)
                                .child(caption)
                        })),
                )
                .child(
                    Icon::ChevronRight
                        .element()
                        .size(shell.inline_icon_size)
                        .color(theme.text_muted),
                );
            return crate::components::test_target(
                base.flex().flex_col().p_3().gap_2().child(header).children(
                    preview
                        .and_then(|preview| preview_content(preview, theme))
                        .map(|content| content.flex_1()),
                ),
            )
            .into_any_element();
        }
        base.flex()
            .w_full()
            .h(px(36.))
            .px_2()
            .items_center()
            .gap_2()
            .child(
                glyph(entry.kind)
                    .element()
                    .size(15.)
                    .color(theme.text_muted),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(entry.name.clone()),
            )
            .when(mode == View::List, |d| {
                d.when(self.wide, |d| {
                    d.child(
                        div()
                            .w(px(108.))
                            .truncate()
                            .text_color(theme.text_muted)
                            .child(kind_name(entry.kind)),
                    )
                })
                .child(
                    div()
                        .w(px(84.))
                        .text_size(px(12.))
                        .text_color(theme.text_muted)
                        .child(item.date.clone()),
                )
            })
            .into_any_element()
    }

    fn rows_view(&self, mode: View, cx: &mut Context<Self>) -> AnyElement {
        let across = if mode == View::Gallery {
            self.columns
        } else {
            1
        };
        let total = self.rows.len().div_ceil(across);
        uniform_list(
            "folder-entries",
            total,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                let theme = Theme::current(cx);
                if mode == View::Gallery {
                    this.request_previews(
                        range.start * across..(range.end * across).min(this.rows.len()),
                        cx,
                    );
                }
                range
                    .map(|row| {
                        if mode != View::Gallery {
                            return this.row(row, mode, &theme, cx);
                        }
                        div()
                            .w_full()
                            .h(px(152.))
                            .pb_2()
                            .grid()
                            // Keep the grid track inside the height used by the virtual list.
                            .grid_rows(1)
                            .grid_cols(u16::try_from(across).unwrap_or(1))
                            .gap_2()
                            .children(
                                (row * across..((row + 1) * across).min(this.rows.len()))
                                    .map(|index| this.row(index, mode, &theme, cx)),
                            )
                            .into_any_element()
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.place.scroll)
        .flex_1()
        .min_h_0()
        .min_w_0()
        .into_any_element()
    }

    fn columns_view(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.selected_index();
        if let Some(i) = selected {
            self.request_previews(i..i + 1, cx);
        }
        let preview = selected.map(|i| {
            let entry = &self.rows[i].entry;
            let cached = self
                .previews
                .iter()
                .find(|(p, _)| p == &entry.path)
                .map(|(_, v)| v);
            div()
                .min_w_0()
                .p_2()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(17.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(entry.name.clone()),
                        )
                        .child(
                            action(
                                "folder-open-selected",
                                tr(if entry.kind == EntryKind::Directory {
                                    "folders.enter"
                                } else {
                                    "folders.open_file"
                                }),
                            )
                            .primary()
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.focus(window, cx);
                                    this.activate(i, cx)
                                },
                            )),
                        ),
                )
                .when_some(cached, |d, p| {
                    d.when_some(p.count, |d, count| d.child(number(count)))
                        .children(preview_content(p, theme))
                })
        });
        let peers = self.wide && !self.siblings.is_empty();
        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .when(!self.wide, |d| d.flex_col())
            .when(peers, |d| {
                d.child(
                    uniform_list(
                        "folder-peers",
                        self.siblings.len(),
                        cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                            range
                                .map(|i| {
                                    let entry = &this.siblings[i];
                                    let path = entry.path.clone();
                                    action(("folder-peer", i), entry.name.clone().into())
                                        .ghost()
                                        .selected(this.directory.as_ref() == Some(&path))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.focus(window, cx);
                                            this.enter(Some(path.clone()), cx)
                                        }))
                                })
                                .collect::<Vec<_>>()
                        }),
                    )
                    .w(relative(0.24))
                    .h_full(),
                )
            })
            .child(if self.rows.is_empty() {
                self.empty_folder(theme, cx)
            } else {
                self.rows_view(View::Columns, cx)
            })
            .when_some(preview, |d, preview| {
                d.child(
                    div()
                        .when(self.wide, |d| d.w(relative(0.38)).h_full().border_l_1())
                        .when(!self.wide, |d| d.w_full().max_h(px(165.)).border_t_1())
                        .border_color(theme.shell.border)
                        .overflow_hidden()
                        .child(preview),
                )
            })
            .into_any_element()
    }
}

fn preview_content(preview: &Preview, theme: &Theme) -> Option<gpui::Div> {
    let shell = theme.shell;
    let mut prose = font(theme.body_font.clone());
    prose.fallbacks = Some(theme.body_font_fallbacks.clone());
    (!preview.lines.is_empty()).then(|| {
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .border_t_1()
            .border_color(shell.border)
            .pt_1()
            .font(prose)
            .text_size(px(shell.ui_font_size_small))
            .text_color(theme.text_muted)
            .line_height(px(shell.ui_font_size_small * 1.3))
            .children(
                preview
                    .lines
                    .iter()
                    .map(|line| preview_line(line, preview.lines.len() <= 2, theme)),
            )
    })
}

fn preview_line(line: &PreviewLine, wrap: bool, theme: &Theme) -> gpui::Div {
    let marker = line.marker.map(|marker| match marker {
        ListMarker::Bullet => "•".to_owned(),
        ListMarker::Ordered { number } => format!("{number}."),
        ListMarker::Task { checked, .. } => if checked { "☑" } else { "☐" }.to_owned(),
    });
    let text = StyledText::new(line.text.clone())
        .with_highlights(line.styles.iter().map(|(range, style)| {
            (
                range.clone(),
                HighlightStyle {
                    font_weight: style.contains(RunStyle::STRONG).then_some(FontWeight::BOLD),
                    font_style: style
                        .contains(RunStyle::EMPHASIS)
                        .then_some(FontStyle::Italic),
                    color: style.contains(RunStyle::LINK).then_some(theme.link),
                    background_color: style
                        .contains(RunStyle::CODE)
                        .then_some(theme.code_background),
                    strikethrough: style.contains(RunStyle::STRIKETHROUGH).then_some(
                        StrikethroughStyle {
                            thickness: px(1.),
                            color: None,
                        },
                    ),
                    ..Default::default()
                },
            )
        }))
        .with_font_family_overrides(
            line.styles
                .iter()
                .filter(|(_, style)| style.contains(RunStyle::CODE))
                .map(|(range, _)| (range.clone(), theme.mono_font.clone())),
        );
    let rows = if wrap && !line.heading && marker.is_none() {
        2
    } else {
        1
    };
    div()
        .flex()
        .flex_none()
        .min_w_0()
        .gap_1()
        .when(line.quoted, |d| {
            d.border_l_2().border_color(theme.quote_bar).pl_1()
        })
        .children(marker.map(|marker| div().flex_none().child(marker)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .line_clamp(rows)
                .when(line.heading, |d| {
                    d.text_size(px(theme.shell.ui_font_size))
                        .text_color(theme.text)
                        .font_weight(FontWeight::SEMIBOLD)
                })
                .child(text),
        )
}

impl FolderBrowser {
    fn empty_folder(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap_3()
            .p_4()
            .child(
                div()
                    .text_color(theme.text_muted)
                    .child(tr("folders.empty")),
            )
            .child(
                Button::new("empty-folder-create")
                    .label(tr("workbench.new_note"))
                    .primary()
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.emit(super::CreateNote(this.directory.clone()))
                    })),
            )
            .into_any_element()
    }
}

impl Render for FolderBrowser {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(cx);
        let (columns, wide, compact) = (self.columns, self.wide, self.compact_toolbar);
        let owner = cx.weak_entity();
        let content = if self.place.view != View::Columns
            && self.rows.is_empty()
            && self.listing.is_none()
            && self.error.is_none()
        {
            self.empty_folder(&theme, cx)
        } else if let Some(error) = &self.error {
            div()
                .p_3()
                .child(error.clone())
                .child(
                    action("folder-retry", tr("folders.retry"))
                        .on_click(cx.listener(|this, _, _, cx| this.invalidate(cx))),
                )
                .into_any_element()
        } else if self.place.view == View::Columns
            && (self.listing.is_none() || !self.rows.is_empty())
        {
            self.columns_view(&theme, cx)
        } else if self.rows.is_empty() {
            div()
                .p_4()
                .text_color(theme.text_muted)
                .child(tr(if self.listing.is_some() {
                    "folders.loading"
                } else {
                    "folders.empty"
                }))
                .into_any_element()
        } else {
            let rows = self.rows_view(self.place.view, cx);
            if self.place.view == View::List {
                let labels = div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .h(px(27.))
                    .text_size(px(12.))
                    .text_color(theme.text_muted)
                    .child(div().flex_1().child(tr("folders.name")))
                    .when(self.wide, |d| {
                        d.child(div().w(px(108.)).child(tr("folders.kind")))
                    })
                    .child(div().w(px(84.)).child(tr("folders.modified")));
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(labels)
                    .child(rows)
                    .into_any_element()
            } else {
                rows
            }
        };
        div()
            .on_children_prepainted(move |bounds, window, cx| {
                let Some(b) = bounds.first() else { return };
                let width = f32::from(b.size.width);
                let next = ((width / 250.) as usize).clamp(1, 5);
                let next_wide = width >= 660.;
                let next_compact = width < 280.;
                if (next, next_wide, next_compact) != (columns, wide, compact) {
                    let owner = owner.clone();
                    window.defer(cx, move |_, cx| {
                        let _ = owner.update(cx, |this, cx| {
                            this.columns = next;
                            this.wide = next_wide;
                            this.compact_toolbar = next_compact;
                            this.reveal_selection();
                            cx.notify();
                        });
                    });
                }
            })
            .id("folder-browser")
            .debug_selector(|| "folder-browser".into())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::keyboard))
            .size_full()
            .min_w_0()
            .min_h_0()
            .bg(theme.editor_background)
            .text_color(theme.text)
            .text_size(px(theme.shell.ui_font_size))
            .child(
                div()
                    .size_full()
                    .min_w_0()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .p_3()
                    .when(wide, |d| d.px_5().py_4())
                    .gap_2()
                    .child(self.header(&theme, cx))
                    .child(content),
            )
    }
}
