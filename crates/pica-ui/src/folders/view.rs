use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ObjectFit, ParentElement,
    Render, StatefulInteractiveElement, Styled, StyledImage, Window, div, img,
    prelude::FluentBuilder, px, relative, uniform_list,
};
use pica_workspace::EntryKind;

use super::data::{Item, Preview};
use super::{FolderBrowser, View};
use crate::components::{Button, ButtonKind, ControlSize, Icon};
use crate::i18n::{self, tr};
use crate::theme::Theme;

fn action(id: impl Into<gpui::ElementId>, label: gpui::SharedString) -> Button {
    Button::new(id)
        .label(label)
        .kind(ButtonKind::Ghost)
        .size(ControlSize::Small)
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
        let root = self
            .source
            .root
            .file_name()
            .unwrap_or(self.source.root.as_os_str())
            .to_string_lossy()
            .into_owned();
        let title = self
            .directory
            .as_ref()
            .map_or(root.clone(), |p| p.file_name().to_owned());
        let mut ancestors = Vec::new();
        let mut next = self.directory.as_ref().and_then(|p| p.parent());
        while let Some(dir) = next {
            next = dir.parent();
            ancestors.push(dir);
        }
        let trail =
            div()
                .flex()
                .items_center()
                .overflow_hidden()
                .when(self.directory.is_some(), |d| {
                    d.child(action("folder-root", root.into()).on_click(cx.listener(
                        |this, _, window, cx| {
                            this.focus(window, cx);
                            this.enter(None, cx)
                        },
                    )))
                    .children(ancestors.into_iter().rev().enumerate().map(|(i, dir)| {
                        let label = dir.file_name().to_owned();
                        action(("folder-ancestor", i), label.into()).on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.focus(window, cx);
                                this.enter(Some(dir.clone()), cx)
                            },
                        ))
                    }))
                    .child(
                        action("folder-parent", tr("folders.up")).on_click(cx.listener(
                            |this, _, window, cx| {
                                this.focus(window, cx);
                                if let Some(p) = &this.directory {
                                    this.enter(p.parent(), cx);
                                }
                            },
                        )),
                    )
                });
        let modes = div()
            .flex()
            .flex_wrap()
            .gap_1()
            .items_center()
            .children(View::ALL.into_iter().enumerate().map(|(i, mode)| {
                action(("folder-mode", i), tr(mode.key()))
                    .tooltip(format!("{} ({})", tr(mode.key()), i + 1))
                    .selected(self.place.view == mode)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.focus(window, cx);
                        this.change_view(mode, cx)
                    }))
            }))
            .child(
                action(
                    "folder-sort",
                    tr(if self.place.recent {
                        "folders.by_date"
                    } else {
                        "folders.by_name"
                    }),
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.focus(window, cx);
                    this.place.recent = !this.place.recent;
                    this.sort_rows();
                    this.reveal_selection();
                    cx.notify();
                })),
            );
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .pb_3()
            .border_b_1()
            .border_color(theme.shell.border)
            .child(trail)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .min_w_0()
                            .items_baseline()
                            .gap_3()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(25.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title),
                            )
                            .when(self.error.is_none() && self.listing.is_none(), |d| {
                                d.child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(theme.text_muted)
                                        .child(number(self.rows.len())),
                                )
                            }),
                    )
                    .child(modes),
            )
    }

    fn row(&self, index: usize, mode: View, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let item = &self.rows[index];
        let entry = &item.entry;
        let chosen = self.place.selected.as_ref() == Some(&entry.path);
        let shell = theme.shell;
        let base = div()
            .id(("folder-entry", index))
            .aria_label(entry.name.clone())
            .min_w_0()
            .debug_selector(move || format!("folder-entry-{index}"))
            .cursor_pointer()
            .rounded(px(shell.radius_sm))
            .hover(|d| d.bg(shell.row_hover))
            .when(mode == View::Gallery, |d| {
                d.border_1()
                    .border_color(if chosen {
                        shell.focus_ring.opacity(0.5)
                    } else {
                        gpui::transparent_black()
                    })
                    .when(chosen, |d| d.bg(shell.row_active.opacity(0.32)))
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
                .map(|(_, v)| v.as_ref());
            let caption = preview
                .and_then(|p| p.count)
                .map(number)
                .unwrap_or_else(|| kind_name(entry.kind));
            return crate::components::test_target(
                base.flex_1()
                    .flex()
                    .flex_col()
                    .p_2()
                    .gap_1()
                    .child(paper_card(item, preview, theme))
                    .child(
                        div()
                            .w_full()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(entry.name.clone()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(theme.text_muted)
                            .child(caption),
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
                            .h(px(195.))
                            .flex()
                            .gap_2()
                            .children((row * across..(row + 1) * across).map(|index| {
                                if index < this.rows.len() {
                                    this.row(index, mode, &theme, cx)
                                } else {
                                    div().flex_1().min_w_0().into_any_element()
                                }
                            }))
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
                        .when(!p.excerpt.is_empty(), |d| {
                            d.child(
                                div()
                                    .max_h(px(68.))
                                    .overflow_hidden()
                                    .child(p.excerpt.clone()),
                            )
                        })
                        .when_some(p.image.as_ref(), |d, image| {
                            d.child(
                                img(image.image.clone())
                                    .w_full()
                                    .h(px(75.))
                                    .object_fit(ObjectFit::Contain),
                            )
                        })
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
                div()
                    .flex_1()
                    .p_4()
                    .text_color(theme.text_muted)
                    .child(tr("folders.empty"))
                    .into_any_element()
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

fn paper_card(item: &Item, preview: Option<&Preview>, theme: &Theme) -> gpui::Div {
    let folder = item.entry.kind == EntryKind::Directory;
    let shell = theme.shell;
    let tint = theme.editor_background.blend(shell.success.opacity(0.20));
    let paper = shell.surface;
    let title = preview
        .map(|p| p.title.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(if folder { "" } else { &item.entry.name });
    let image = preview.and_then(|p| p.image.as_ref());
    div()
        .relative()
        .w_full()
        .h(px(125.))
        .flex_none()
        .when(folder, |d| {
            d.child(
                div()
                    .absolute()
                    .top(px(1.))
                    .left_0()
                    .w(relative(0.40))
                    .h(px(20.))
                    .rounded_t(px(5.))
                    .bg(tint),
            )
            .child(
                div()
                    .absolute()
                    .top(px(9.))
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .rounded(px(5.))
                    .bg(tint),
            )
            .when(!title.is_empty(), |d| {
                d.child(
                    div()
                        .absolute()
                        .left(px(13.))
                        .right(px(16.))
                        .top(px(12.))
                        .bottom(px(8.))
                        .rounded(px(3.))
                        .border_1()
                        .border_color(shell.border)
                        .bg(paper),
                )
            })
        })
        .when(!folder || !title.is_empty(), |d| {
            d.child(
                div()
                    .absolute()
                    .top(px(if folder { 18. } else { 5. }))
                    .bottom(px(5.))
                    .left(px(7.))
                    .right(px(7.))
                    .rounded(px(3.))
                    .border_1()
                    .border_color(shell.border)
                    .bg(paper)
                    .px_2()
                    .py_1()
                    .overflow_hidden()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title.to_owned()),
                    )
                    .when_some(image, |d, image| {
                        d.child(
                            img(image.image.clone())
                                .w_full()
                                .h(px(46.))
                                .object_fit(ObjectFit::Cover),
                        )
                    })
                    .when(image.is_none(), |d| {
                        d.child(
                            div()
                                .text_size(px(11.))
                                .text_color(theme.text_muted)
                                .child(preview.map(|p| p.excerpt.clone()).unwrap_or_default()),
                        )
                    }),
            )
        })
        .when(folder, |d| {
            d.child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .h(px(32.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(shell.border)
                    .bg(tint),
            )
        })
}

impl Render for FolderBrowser {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(cx);
        let (columns, wide) = (self.columns, self.wide);
        let owner = cx.weak_entity();
        let content = if self.rows.is_empty() && self.listing.is_none() && self.error.is_none() {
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
                if (next, width >= 660.) != (columns, wide) {
                    let owner = owner.clone();
                    window.defer(cx, move |_, cx| {
                        let _ = owner.update(cx, |this, cx| {
                            this.columns = next;
                            this.wide = width >= 660.;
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
