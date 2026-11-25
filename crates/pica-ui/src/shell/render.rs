//! Painting of the workbench and the wiring of its actions.

use gpui::{
    AnyElement, Context, CursorStyle, InteractiveElement, IntoElement, MouseButton, ParentElement,
    Pixels, Render, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};

use super::widgets::dirty_dot;
use super::{Open, WorkbenchView};
use crate::components::{
    ActivityBar, BadgeTone, Button, CountBadge, EmptyState, Icon, Menu, h_resizable, icon_button,
    resizable_panel, test_target,
};
use crate::keymap::{
    ClosePane, CloseTab, Find, FocusNextPane, InsertPdfPageLink, NextTab, OpenFolder, OpenSettings,
    PreviousTab, Quit, RenameEntry, Save, SaveAs, SearchInWorkspace, SplitRight, ToggleProjection,
    ToggleSidebar, ToggleTheme,
};
use crate::settings::SettingsManager;
use crate::sidebar::SidebarPanel;
use crate::theme::Theme;

impl Render for WorkbenchView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.poll_recovery_errors(cx);
        let theme = Theme::current(cx);
        window.set_window_title(&self.title(cx));
        let body = if self.settings_open && self.open.is_none() {
            self.settings.clone().into_any_element()
        } else {
            match &self.open {
                Some(open) => self.workspace_view(open, &theme, cx),
                None => self.empty_state(&theme, cx),
            }
        };
        div()
            .key_context("PicaWorkbench")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &OpenFolder, window, cx| {
                this.choose_folder(window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
                this.open_settings(window, cx);
            }))
            .on_action(cx.listener(|this, _: &Save, window, cx| this.save_active(window, cx)))
            .on_action(cx.listener(|this, _: &SaveAs, window, cx| {
                if let Some(doc) = this.active_document() {
                    this.save_as(doc, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                this.close_active_tab(window, cx);
            }))
            .on_action(cx.listener(|this, _: &SplitRight, window, cx| {
                this.split_right(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ClosePane, window, cx| {
                this.close_active_pane(window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusNextPane, window, cx| {
                this.focus_next_pane(window, cx);
            }))
            .on_action(cx.listener(|this, _: &RenameEntry, window, cx| {
                if let Some(files) = this.open.as_ref().map(|open| open.files.clone()) {
                    files.update(cx, |files, cx| files.rename_selected(window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &Find, window, cx| this.show_find(window, cx)))
            .on_action(cx.listener(|this, _: &SearchInWorkspace, window, cx| {
                this.show_panel(SidebarPanel::Search, window, cx);
            }))
            .on_action(cx.listener(|this, _: &InsertPdfPageLink, _, cx| {
                this.insert_pdf_page_link(cx);
            }))
            .on_action(cx.listener(|_, _: &ToggleTheme, _, cx| {
                SettingsManager::toggle_theme(cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleProjection, _, cx| {
                this.toggle_projection(cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleSidebar, window, cx| {
                this.toggle_sidebar(window, cx);
            }))
            .on_action(cx.listener(|this, _: &PreviousTab, window, cx| {
                this.previous_tab(window, cx);
            }))
            .on_action(cx.listener(|this, _: &NextTab, window, cx| this.next_tab(window, cx)))
            .on_action(cx.listener(|this, _: &Quit, window, cx| this.quit(window, cx)))
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.editor_background)
            .text_color(theme.text)
            .font(gpui::Font {
                fallbacks: Some(theme.ui_font_fallbacks.clone()),
                ..gpui::font(theme.ui_font.clone())
            })
            // Pinned, not inherited from `rem`: the component layer's root
            // rescales `rem` to size its own controls.
            .text_size(px(theme.shell.ui_font_size_inherited))
            .child(body)
    }
}

impl WorkbenchView {
    /// The window title: the active file, a dirty marker and the folder.
    fn title(&self, cx: &gpui::App) -> String {
        let Some(open) = &self.open else {
            return crate::i18n::tr("window.title").to_string();
        };
        let model = open.model.read(cx);
        let folder = model
            .session()
            .root()
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        if open.active_document().is_none()
            && let Some((_, pdf)) = open.active_pdf()
        {
            let name = pdf.read(cx).path().file_name().to_owned();
            return crate::i18n::text(
                "window.title_file",
                &[
                    ("dirty".to_owned(), String::new()),
                    ("name".to_owned(), name),
                    ("folder".to_owned(), folder),
                ],
                "Pica",
            )
            .to_string();
        }
        match open.active_document() {
            Some(doc) => {
                let name = model
                    .session()
                    .document_path(doc)
                    .map(|path| path.file_name().to_owned())
                    .unwrap_or_default();
                let dirty = model.document(doc).is_some_and(|d| d.is_dirty());
                crate::i18n::text(
                    "window.title_file",
                    &[
                        (
                            "dirty".to_owned(),
                            if dirty {
                                crate::i18n::tr("window.dirty_marker").to_string()
                            } else {
                                String::new()
                            },
                        ),
                        ("name".to_owned(), name),
                        ("folder".to_owned(), folder),
                    ],
                    "Pica",
                )
                .to_string()
            }
            None => crate::i18n::text(
                "window.title_folder",
                &[("folder".to_owned(), folder)],
                "Pica",
            )
            .to_string(),
        }
    }

    fn empty_state(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let shell = theme.shell;
        let state = EmptyState::new(Icon::FolderOpen, crate::i18n::tr("window.title"))
            .description(crate::i18n::tr("files.open_folder"))
            .action(
                Button::new("open-folder")
                    .label(crate::i18n::tr("files.open_folder_action"))
                    .primary()
                    .on_click(cx.listener(|this, _, window, cx| this.choose_folder(window, cx))),
            );
        let mut page = div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(shell.space_md))
            .child(state);
        if let Some(error) = &self.error {
            page = page.child(
                div()
                    .px(px(shell.panel_padding))
                    .py(px(shell.space_xs))
                    .rounded(px(theme.corner_radius))
                    .bg(shell.notice_background)
                    .text_size(px(shell.ui_font_size))
                    .child(error.clone()),
            );
        }
        page.into_any_element()
    }

    fn workspace_view(&self, open: &Open, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.weak_entity();
        let sidebar_resized = this.clone();
        let sidebar_reset = this.clone();
        let layout = h_resizable("workspace-resizable")
            .with_state(&self.sidebar_resize)
            .child(
                resizable_panel()
                    .size(px(self.layout.sidebar_width))
                    .size_range(
                        px(pica_settings::SIDEBAR_WIDTH_MIN)..px(pica_settings::SIDEBAR_WIDTH_MAX),
                    )
                    .fixed()
                    .flex_none()
                    .visible(!self.layout.sidebar_collapsed)
                    .child(self.sidebar(open, theme, cx)),
            )
            .child(
                resizable_panel()
                    .size_range(px(240.0)..Pixels::MAX)
                    .child(self.main_column(open, theme, cx)),
            )
            .on_resize(move |state, _, cx| {
                let _ = sidebar_resized.update(cx, |this, cx| {
                    this.sidebar_resize_finished(state, cx);
                });
            })
            .on_double_click(move |panel, window, cx| {
                if panel == 0 {
                    let _ = sidebar_reset.update(cx, |this, cx| {
                        this.reset_sidebar_width(window, cx);
                    });
                }
            });
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(self.recovery_view(theme, cx))
            .children(self.conflict_view(theme, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .child(self.activity_bar(open, cx))
                    .child(div().flex_1().min_w_0().h_full().child(layout)),
            )
            .child(open.status.clone())
            .into_any_element()
    }

    fn activity_bar(&self, open: &Open, cx: &mut Context<Self>) -> ActivityBar {
        let active = SidebarPanel::ALL
            .iter()
            .position(|panel| *panel == open.panel)
            .filter(|_| !self.layout.sidebar_collapsed);
        let review_count = open.model.read(cx).server().proposals().count();
        let problem_count = open.problems.read(cx).rows().len();
        let owner = cx.weak_entity();
        let mut bar = ActivityBar::new("activity-bar").active(active);
        for panel in SidebarPanel::ALL {
            let icon = match panel {
                SidebarPanel::Files => Icon::Files,
                SidebarPanel::Outline => Icon::Outline,
                SidebarPanel::Search => Icon::Search,
                SidebarPanel::Review => Icon::Bot,
                SidebarPanel::Problems => Icon::Error,
            };
            let label = activity_label(panel);
            bar = match panel {
                SidebarPanel::Review => bar.item_with_badge(
                    icon,
                    label,
                    CountBadge::new(review_count).tone(BadgeTone::Accent),
                ),
                SidebarPanel::Problems => {
                    bar.item_with_badge(icon, label, CountBadge::new(problem_count))
                }
                _ => bar.item(icon, label),
            };
        }
        let toggle_label = if self.layout.sidebar_collapsed {
            crate::i18n::tr("shell.expand_sidebar")
        } else {
            crate::i18n::tr("shell.collapse_sidebar")
        };
        bar.footer_item(Icon::Sidebar, toggle_label)
            .footer_item(Icon::Settings, crate::i18n::tr("shell.settings_tooltip"))
            .on_select(move |index, window, cx| {
                let _ = owner.update(cx, |this, cx| match index {
                    0..=4 => {
                        let panel = SidebarPanel::ALL[index];
                        let current = this.open.as_ref().is_some_and(|open| open.panel == panel);
                        if current && !this.layout.sidebar_collapsed {
                            this.set_sidebar_collapsed(true, window, cx);
                        } else {
                            this.show_panel(panel, window, cx);
                        }
                    }
                    5 => this.toggle_sidebar(window, cx),
                    6 => this.open_settings(window, cx),
                    _ => {}
                });
            })
    }

    fn conflict_view(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let mut conflicts: Vec<_> = self
            .disk_conflicts
            .iter()
            .filter(|(_, conflict)| !conflict.acknowledged)
            .map(|(doc, conflict)| (*doc, conflict.name.clone()))
            .collect();
        conflicts.sort_by(|left, right| left.1.cmp(&right.1));
        if conflicts.is_empty() {
            return None;
        }
        let shell = theme.shell;
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(shell.gap))
                .p(px(shell.panel_padding))
                .border_b_1()
                .border_color(shell.border)
                .bg(shell.notice_background)
                .text_size(px(shell.ui_font_size))
                .children(conflicts.into_iter().map(|(doc, name)| {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(shell.gap))
                        .child(div().flex_1().child(crate::i18n::text(
                            "shell.disk_conflict",
                            &[("name".to_owned(), name.clone())],
                            &format!("{name} changed on disk. Your unsaved edits were kept."),
                        )))
                        .child(
                            div()
                                .id(gpui::SharedString::from(format!("load-disk-{doc:?}")))
                                .px(px(shell.panel_padding))
                                .rounded(px(theme.corner_radius))
                                .cursor(CursorStyle::PointingHand)
                                .bg(shell.row_active)
                                .child(crate::i18n::tr("shell.load_disk"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if let Err(error) = this.load_disk_version(doc, window, cx) {
                                        this.report(
                                            crate::i18n::text(
                                                "shell.load_disk_failed",
                                                &[("error".to_owned(), error.to_string())],
                                                &format!("Cannot load disk version: {error}"),
                                            ),
                                            cx,
                                        );
                                    }
                                })),
                        )
                        .child(
                            div()
                                .id(gpui::SharedString::from(format!("keep-editing-{doc:?}")))
                                .px(px(shell.panel_padding))
                                .cursor(CursorStyle::PointingHand)
                                .child(crate::i18n::tr("shell.keep_editing"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.keep_editing(doc, cx);
                                })),
                        )
                        .child(
                            div()
                                .id(gpui::SharedString::from(format!(
                                    "save-conflict-as-{doc:?}"
                                )))
                                .px(px(shell.panel_padding))
                                .cursor(CursorStyle::PointingHand)
                                .child(crate::i18n::tr("shell.save_as"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.save_as(doc, window, cx);
                                })),
                        )
                }))
                .into_any_element(),
        )
    }

    fn recovery_view(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.recovery_drafts.is_empty() {
            return None;
        }
        let shell = theme.shell;
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(shell.gap))
                .p(px(shell.panel_padding))
                .border_b_1()
                .border_color(shell.border)
                .bg(shell.notice_background)
                .text_size(px(shell.ui_font_size))
                .child(crate::i18n::tr("shell.recovery_notice"))
                .children(
                    self.recovery_drafts
                        .iter()
                        .take(8)
                        .enumerate()
                        .map(|(index, draft)| {
                            div()
                                .flex()
                                .items_center()
                                .gap(px(shell.gap))
                                .child(div().flex_1().child(draft.path.to_string()))
                                .child(
                                    div()
                                        .id(("restore-recovery", index))
                                        .px(px(shell.panel_padding))
                                        .rounded(px(theme.corner_radius))
                                        .cursor(CursorStyle::PointingHand)
                                        .bg(shell.row_active)
                                        .child(crate::i18n::tr("shell.restore"))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            if let Err(error) =
                                                this.restore_recovery(index, window, cx)
                                            {
                                                this.report(
                                                    crate::i18n::text(
                                                        "recovery.cannot_restore",
                                                        &[("error".to_owned(), error.to_string())],
                                                        &format!("Cannot restore draft: {error}"),
                                                    ),
                                                    cx,
                                                );
                                            }
                                        })),
                                )
                                .child(
                                    div()
                                        .id(("discard-recovery", index))
                                        .px(px(shell.panel_padding))
                                        .cursor(CursorStyle::PointingHand)
                                        .child(crate::i18n::tr("shell.discard"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Err(error) = this.discard_recovery(index, cx) {
                                                this.report(
                                                    crate::i18n::text(
                                                        "recovery.cannot_discard",
                                                        &[("error".to_owned(), error.to_string())],
                                                        &format!("Cannot discard draft: {error}"),
                                                    ),
                                                    cx,
                                                );
                                            }
                                        })),
                                )
                        }),
                )
                .into_any_element(),
        )
    }

    fn sidebar(&self, open: &Open, theme: &Theme, _cx: &mut Context<Self>) -> AnyElement {
        let shell = theme.shell;
        let panel = match open.panel {
            SidebarPanel::Files => open.files.clone().into_any_element(),
            SidebarPanel::Outline => open.outline.clone().into_any_element(),
            SidebarPanel::Search => open.search.clone().into_any_element(),
            SidebarPanel::Review => open.review.clone().into_any_element(),
            SidebarPanel::Problems => open.problems.clone().into_any_element(),
        };
        div()
            .w_full()
            .h_full()
            .debug_selector(|| "workspace-sidebar".into())
            .flex()
            .flex_col()
            .bg(shell.sidebar_background)
            .border_r_1()
            .border_color(shell.border)
            .text_size(px(shell.ui_font_size))
            .child(div().flex_1().min_h_0().child(panel))
            .into_any_element()
    }

    fn main_column(&self, open: &Open, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let pane_reset = cx.weak_entity();
        let editor_group = h_resizable("editor-panes")
            .with_state(&open.pane_resize)
            .children((0..open.panes.len()).map(|pane| {
                resizable_panel()
                    .size_range(px(240.0)..Pixels::MAX)
                    .child(self.pane_view(open, pane, theme, cx))
            }))
            .on_double_click(move |_, _, cx| {
                let _ = pane_reset.update(cx, |this, cx| this.reset_pane_sizes(cx));
            });
        h_resizable("editor-and-settings")
            .child(
                resizable_panel()
                    .size_range(px(240.0)..Pixels::MAX)
                    .child(editor_group),
            )
            .child(
                resizable_panel()
                    .size(px(theme.shell.sidebar_width * 2.0))
                    .size_range(px(240.0)..Pixels::MAX)
                    .fixed()
                    .flex_none()
                    .visible(self.settings_open)
                    .child(
                        div()
                            .size_full()
                            .border_l_1()
                            .border_color(theme.shell.border)
                            .child(self.settings.clone()),
                    ),
            )
            .into_any_element()
    }

    fn pane_view(
        &self,
        open: &Open,
        pane_index: usize,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let shell = theme.shell;
        let model = open.model.read(cx);
        let pane = &open.panes[pane_index];
        let active = pane.all_tabs.active();
        let tab_entries: Vec<(super::PaneTab, String, bool)> = pane
            .all_tabs
            .tabs()
            .iter()
            .map(|&tab| {
                let (name, dirty) = match tab {
                    super::PaneTab::Document(doc) => (
                        model
                            .session()
                            .document_path(doc)
                            .map(|path| path.file_name().to_owned())
                            .unwrap_or_default(),
                        model.document(doc).is_some_and(|d| d.is_dirty()),
                    ),
                    super::PaneTab::Pdf(id) => (
                        pane.pdfs
                            .get(&id)
                            .map(|pdf| pdf.read(cx).path().file_name().to_owned())
                            .unwrap_or_default(),
                        false,
                    ),
                };
                (tab, name, dirty)
            })
            .collect();
        let tabs = tab_entries
            .iter()
            .enumerate()
            .map(|(index, &(tab, ref name, dirty))| {
                let group = gpui::SharedString::from(format!("tab-hover-{pane_index}-{index}"));
                let close_group = group.clone();
                let dot_group = group.clone();
                let close = test_target(
                    div()
                        .id((
                            gpui::ElementId::from(("tab-close", pane_index)),
                            index.to_string(),
                        ))
                        .group(group)
                        .relative()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(shell.row_height - shell.gap))
                        .rounded(px(theme.corner_radius))
                        .cursor(CursorStyle::PointingHand)
                        .aria_label(crate::i18n::tr("shell.close_tab"))
                        .hover(|style| style.bg(shell.row_hover))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(dirty, |this| this.invisible())
                                .group_hover(close_group, |this| this.visible())
                                .child(Icon::Close.element().size(shell.icon_size - 2.0)),
                        )
                        .when(dirty, |this| {
                            this.child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .group_hover(dot_group, |this| this.invisible())
                                    .child(dirty_dot(theme)),
                            )
                        })
                        .on_click(cx.listener(move |this, _, window, cx| match tab {
                            super::PaneTab::Document(doc) => {
                                this.close_tab_in_pane(pane_index, doc, window, cx);
                            }
                            super::PaneTab::Pdf(id) => {
                                this.close_pdf_in_pane(pane_index, id, window, cx);
                            }
                        })),
                );
                div()
                    .relative()
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_none()
                    .max_w(px(220.0))
                    .h_full()
                    .pl(px(shell.panel_padding))
                    .pr(px(shell.space_xs))
                    .gap(px(shell.space_xs))
                    .border_r_1()
                    .border_color(shell.border)
                    .text_size(px(shell.ui_font_size))
                    .map(|tab_element| {
                        if active == Some(tab) {
                            tab_element
                                .bg(theme.editor_background)
                                .text_color(theme.text)
                        } else {
                            tab_element.text_color(theme.text_muted)
                        }
                    })
                    .child(test_target(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(shell.gap))
                            .min_w_0()
                            .id((
                                gpui::ElementId::from(("tab", pane_index)),
                                index.to_string(),
                            ))
                            .cursor(CursorStyle::PointingHand)
                            .aria_label(name.clone())
                            .children(
                                matches!(tab, super::PaneTab::Pdf(_))
                                    .then(|| Icon::File.element().size(shell.ui_font_size)),
                            )
                            .child(div().min_w_0().truncate().child(name.clone()))
                            .on_click(cx.listener(move |this, _, window, cx| match tab {
                                super::PaneTab::Document(doc) => {
                                    this.activate_in_pane(pane_index, doc, window, cx);
                                }
                                super::PaneTab::Pdf(id) => {
                                    let path =
                                        this.open.as_ref().and_then(|open| open.pdf_path(id, cx));
                                    if let Some(path) = path {
                                        let _ = this
                                            .open_pdf_in_pane(pane_index, &path, None, window, cx);
                                    }
                                }
                            })),
                    ))
                    .child(close)
                    .when(active == Some(tab), |this| {
                        this.child(
                            div()
                                .absolute()
                                .left(px(0.0))
                                .right(px(0.0))
                                .bottom(px(0.0))
                                .h(px(2.0))
                                .bg(shell.accent),
                        )
                    })
            });
        let overflow_entries: Vec<(super::PaneTab, String)> = tab_entries
            .iter()
            .map(|(tab, name, _)| (*tab, name.clone()))
            .collect();
        let overflow_owner = cx.weak_entity();
        let overflow = icon_button(
            ("tab-overflow", pane_index),
            Icon::Ellipsis,
            crate::i18n::tr("shell.tab_overflow"),
        )
        .dropdown_menu(move |_, _cx| {
            let mut menu = Menu::new();
            for (tab, name) in &overflow_entries {
                let owner = overflow_owner.clone();
                let tab = *tab;
                let icon = match tab {
                    super::PaneTab::Document(_) => Icon::FileText,
                    super::PaneTab::Pdf(_) => Icon::File,
                };
                menu = menu.item_with_icon(icon, name.clone(), move |window, cx| {
                    let _ = owner.update(cx, |this, cx| match tab {
                        super::PaneTab::Document(doc) => {
                            this.activate_in_pane(pane_index, doc, window, cx);
                        }
                        super::PaneTab::Pdf(id) => {
                            let path = this.open.as_ref().and_then(|open| open.pdf_path(id, cx));
                            if let Some(path) = path {
                                let _ = this.open_pdf_in_pane(pane_index, &path, None, window, cx);
                            }
                        }
                    });
                });
            }
            menu
        });
        let mut controls = div()
            .flex()
            .flex_row()
            .items_center()
            .flex_none()
            .h_full()
            .px(px(shell.space_xs))
            .child(overflow)
            .child(
                icon_button(
                    ("split", pane_index),
                    Icon::Columns,
                    crate::i18n::tr("shell.split_tooltip"),
                )
                .on_click(cx.listener(|this, _, window, cx| this.split_right(window, cx))),
            );
        if open.panes.len() > 1 {
            controls = controls.child(
                icon_button(
                    ("pane-close", pane_index),
                    Icon::Close,
                    crate::i18n::tr("shell.close_pane"),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.close_pane(pane_index, window, cx);
                })),
            );
        }
        let tab_strip = div()
            .id(("tab-strip", pane_index))
            .flex()
            .flex_row()
            .flex_none()
            .h(px(shell.tab_height))
            .bg(shell.chrome_background)
            .border_b_1()
            .border_color(shell.border)
            .children(tabs)
            .child(div().flex_1().min_w_0().h_full())
            .child(controls);
        let content = match active {
            Some(super::PaneTab::Document(doc)) => match pane.editors.get(&doc) {
                Some(editor) => div().size_full().child(editor.clone()).into_any_element(),
                None => empty_pane(theme),
            },
            Some(super::PaneTab::Pdf(id)) => match pane.pdfs.get(&id) {
                Some(pdf) => div().size_full().child(pdf.clone()).into_any_element(),
                None => empty_pane(theme),
            },
            None => empty_pane(theme),
        };
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .border_l_1()
            .border_color(if open.active_pane == pane_index {
                theme.text_muted
            } else {
                shell.border
            })
            // A press on the tab strip or the editor makes this the active
            // pane. The find bar is left out: its fields and buttons keep the
            // focus a press gives them, rather than handing it to the editor.
            .child(tab_strip.on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| this.focus_pane(pane_index, window, cx)),
            ))
            .children(
                (open.find_visible && open.active_pane == pane_index).then(|| open.find.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .debug_selector(move || format!("pane-editor-{pane_index}"))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.focus_pane(pane_index, window, cx);
                        }),
                    )
                    .child(content),
            )
            .into_any_element()
    }
}

fn activity_label(panel: SidebarPanel) -> gpui::SharedString {
    crate::i18n::tr(match panel {
        SidebarPanel::Files => "activity.files",
        SidebarPanel::Outline => "activity.outline",
        SidebarPanel::Search => "activity.search",
        SidebarPanel::Review => "activity.agent",
        SidebarPanel::Problems => "activity.problems",
    })
}

fn empty_pane(theme: &Theme) -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_color(theme.text_muted)
        .text_size(px(theme.shell.ui_font_size))
        .child(crate::i18n::tr("files.open_file"))
        .into_any_element()
}
