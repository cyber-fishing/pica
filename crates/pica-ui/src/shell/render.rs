//! Painting of the workbench and the wiring of its actions.

use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels,
    Render, StatefulInteractiveElement, Styled, Window, div, px,
};

use super::feishu::{
    CreateFeishuDocument, ImportFromFeishu, LinkToFeishu, ShowFeishuDiff, SyncWithFeishu,
    UnlinkFromFeishu,
};
use super::site_publish::PublishSite;
use super::split_drop::accepting_pane_drops;
use super::{Open, WorkbenchView};
use crate::components::{
    ActivityBar, Button, EmptyState, Icon, h_resizable, resizable_panel, test_target, tooltip,
};
use crate::editor::ToggleDraft;
use crate::github::{CreateRepository, PublishDocsSite};
use crate::keymap::{
    ClosePane, CloseTab, Find, FocusNextPane, InsertPdfPageLink, NextTab, OpenFolder, OpenSettings,
    PreviousTab, Quit, RenameEntry, Save, SaveAs, SearchInWorkspace, ShowCommandPalette,
    SplitRight, ToggleNotificationCenter, ToggleProjection, ToggleSidebar, ToggleTheme,
};
use crate::settings::SettingsManager;
use crate::sidebar::SidebarPanel;
use crate::site_visibility::ToggleSiteVisibility;
use crate::theme::Theme;

impl Render for WorkbenchView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.poll_recovery_errors(cx);
        self.clear_stale_drop_hint(cx);
        self.sync_export_target(cx);
        let theme = Theme::current(cx);
        window.set_window_title(&self.title(cx));
        let body = if self.settings_standalone && self.open.is_none() {
            self.settings.clone().into_any_element()
        } else {
            match &self.open {
                Some(open) => self.workspace_view(open, &theme, cx),
                None => self.empty_state(&theme, cx),
            }
        };
        super::navigation::handle_navigation(
            div()
                .key_context("PicaWorkbench")
                .capture_key_down(|ev, window, cx| {
                    if ev.keystroke.key == "escape" && cx.stop_active_drag(window) {
                        cx.stop_propagation();
                    }
                })
                .track_focus(&self.focus_handle),
            cx,
        )
        .on_action(cx.listener(|this, _: &OpenFolder, window, cx| {
            this.choose_folder(window, cx);
        }))
        .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
            this.open_settings(window, cx);
        }))
        .on_action(cx.listener(|this, _: &CreateRepository, window, cx| {
            this.create_github_repository(window, cx);
        }))
        .on_action(cx.listener(|this, _: &PublishSite, window, cx| this.publish_site(window, cx)))
        .on_action(cx.listener(|this, _: &PublishDocsSite, window, cx| {
            this.publish_github_docs(window, cx);
        }))
        .on_action(cx.listener(|this, _: &ImportFromFeishu, window, cx| {
            this.import_from_feishu(None, window, cx);
        }))
        .on_action(cx.listener(|this, _: &SyncWithFeishu, window, cx| {
            this.sync_with_feishu(None, window, cx);
        }))
        .on_action(cx.listener(|this, _: &UnlinkFromFeishu, window, cx| {
            this.unlink_from_feishu(None, window, cx);
        }))
        .on_action(cx.listener(|this, _: &LinkToFeishu, window, cx| {
            this.link_to_feishu(None, window, cx);
        }))
        .on_action(cx.listener(|this, _: &ShowFeishuDiff, window, cx| {
            this.show_feishu_diff(None, window, cx);
        }))
        .on_action(cx.listener(|this, _: &CreateFeishuDocument, window, cx| {
            this.create_feishu_document(None, window, cx);
        }))
        .on_action(cx.listener(|this, _: &ToggleSiteVisibility, window, cx| {
            this.toggle_active_site_visibility(window, cx);
        }))
        .on_action(cx.listener(|this, _: &ToggleDraft, _, cx| {
            this.toggle_active_draft(cx);
        }))
        .on_action(cx.listener(|this, _: &ShowCommandPalette, window, cx| {
            this.show_command_palette(window, cx);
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
        .on_action(
            cx.listener(|this, _: &ToggleNotificationCenter, window, cx| {
                if let Some(open) = &this.open {
                    open.status.update(cx, |status, cx| {
                        status.toggle_notice_center(window, cx);
                    });
                }
            }),
        )
        .on_action(cx.listener(|this, _: &PreviousTab, window, cx| {
            this.previous_tab(window, cx);
        }))
        .on_action(cx.listener(|this, _: &NextTab, window, cx| this.next_tab(window, cx)))
        .on_action(cx.listener(|this, _: &Quit, window, cx| super::quit::request(this, window, cx)))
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
        .child(self.scroll_routing.capture())
        .child(body)
        .children(self.quick_open.view().cloned())
        .children(self.command_palette.view().cloned())
        .children(self.export.view().cloned())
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
        if open.active_document().is_none()
            && open.active_pdf().is_none()
            && let Some((_, resource)) = open.active_resource()
        {
            let name = resource.read(cx).path().file_name().to_owned();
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
        let recents = super::app_state::recents(cx);
        if !recents.is_empty() {
            let mut list = div()
                .id("welcome-recents")
                .overflow_y_scroll()
                .max_h(px(220.))
                .max_w_full()
                .w(px(540.))
                .px_3()
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.text_muted)
                        .child(crate::i18n::tr("workbench.recents")),
                );
            for (i, entry) in recents.into_iter().enumerate() {
                let path = entry.path.clone();
                let forget = path.clone();
                let label = super::app_state::recent_label(&path);
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(
                            Button::new(("welcome-recent", i))
                                .ghost()
                                .flex_fill()
                                .label(label.clone())
                                .tooltip(label)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_welcome_recent(&path, window, cx)
                                })),
                        )
                        .child(
                            Button::new(("welcome-locate", i))
                                .ghost()
                                .small()
                                .label(crate::i18n::tr("workbench.locate"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.relocate_recent(&entry, window, cx)
                                })),
                        )
                        .child(
                            crate::components::icon_button(
                                ("welcome-forget", i),
                                Icon::Close,
                                crate::i18n::tr("workbench.forget"),
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    super::app_state::forget_recent(&forget, cx);
                                    this.error = None;
                                    cx.notify();
                                },
                            )),
                        ),
                );
            }
            page = page.child(list);
        }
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
        let owner = cx.weak_entity();
        let mut bar = ActivityBar::new("activity-bar").active(active);
        for panel in SidebarPanel::ALL {
            let icon = match panel {
                SidebarPanel::Files => Icon::Files,
                SidebarPanel::Outline => Icon::Outline,
                SidebarPanel::Search => Icon::Search,
                SidebarPanel::Review | SidebarPanel::Problems => continue,
                SidebarPanel::Git => Icon::GitBranch,
                SidebarPanel::Publish => Icon::Export,
            };
            bar = bar.item(icon, activity_label(panel));
        }
        bar.footer_item(Icon::TextSearch, crate::i18n::tr("menu.go_to_file"))
            .footer_item(Icon::Settings, crate::i18n::tr("shell.settings_tooltip"))
            .on_select(move |index, window, cx| {
                let panels = SidebarPanel::ALL.len();
                let _ = owner.update(cx, |this, cx| match index {
                    index if index < panels => {
                        let panel = SidebarPanel::ALL[index];
                        let current = this.open.as_ref().is_some_and(|open| open.panel == panel);
                        if current && !this.layout.sidebar_collapsed {
                            this.set_sidebar_collapsed(true, window, cx);
                        } else {
                            this.show_panel(panel, window, cx);
                        }
                    }
                    index if index == panels => this.show_quick_open(window, cx),
                    index if index == panels + 1 => this.open_settings(window, cx),
                    _ => {}
                });
            })
            .footer_controls(crate::github::account_control(cx))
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
                        .flex_wrap()
                        .items_center()
                        .gap(px(shell.gap))
                        .child(div().flex_1().min_w(px(180.0)).child(crate::i18n::text(
                            "shell.disk_conflict",
                            &[("name".to_owned(), name.clone())],
                            &format!("{name} changed on disk. Your unsaved edits were kept."),
                        )))
                        .child(
                            Button::new(gpui::SharedString::from(format!("load-disk-{doc:?}")))
                                .label(crate::i18n::tr("workbench.compare"))
                                .small()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.compare_conflict(doc, window, cx);
                                })),
                        )
                        .child(
                            Button::new(gpui::SharedString::from(format!("keep-editing-{doc:?}")))
                                .label(crate::i18n::tr("shell.keep_editing"))
                                .small()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.keep_editing(doc, cx);
                                })),
                        )
                        .child(
                            Button::new(gpui::SharedString::from(format!(
                                "save-conflict-as-{doc:?}"
                            )))
                            .label(crate::i18n::tr("shell.save_as"))
                            .small()
                            .primary()
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.save_as(doc, window, cx);
                                },
                            )),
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
                .child(test_target(
                    div()
                        .id("recovery-drafts")
                        .max_h(px(shell.row_height * 8.0))
                        .overflow_y_scroll()
                        .track_scroll(&self.recovery_scroll)
                        .flex()
                        .flex_col()
                        .gap(px(shell.gap))
                        .children(
                            self.recovery_drafts
                                .iter()
                                .enumerate()
                                .map(|(index, draft)| {
                                    let path = draft.path.to_string();
                                    let metadata = crate::i18n::text(
                                        "recovery.draft_metadata",
                                        &[
                                            ("updated".to_owned(), draft.updated_at_ms.to_string()),
                                            ("base_bytes".to_owned(), draft.base.len.to_string()),
                                            (
                                                "checksum".to_owned(),
                                                format!("{:016x}", draft.base.checksum),
                                            ),
                                            ("bytes".to_owned(), draft.content.len().to_string()),
                                        ],
                                        "Captured (Unix ms) {updated} · base {base_bytes} bytes \
                                     ({checksum}) · draft {bytes} bytes",
                                    );
                                    let preview = recovery_preview(&draft.content);
                                    let preview = if preview.is_empty() {
                                        crate::i18n::tr("recovery.empty_preview")
                                    } else {
                                        preview.into()
                                    };
                                    div()
                                        .id(("recovery-entry", index))
                                        .flex()
                                        .flex_col()
                                        .gap(px(shell.space_xs))
                                        .child(
                                            div()
                                                .flex()
                                                .flex_wrap()
                                                .items_center()
                                                .gap(px(shell.gap))
                                                .child(test_target(
                                                    div()
                                                        .id(("recovery-path", index))
                                                        .flex_1()
                                                        .min_w(px(160.0))
                                                        .overflow_hidden()
                                                        .whitespace_nowrap()
                                                        .text_ellipsis()
                                                        .aria_label(path.clone())
                                                        .tooltip(tooltip(path.clone()))
                                                        .child(path),
                                                ))
                                                .child(
                                                    Button::new(("compare-recovery", index))
                                                        .small()
                                                        .label(crate::i18n::tr("workbench.compare"))
                                                        .on_click(cx.listener(
                                                            move |this, _, window, cx| {
                                                                this.compare_recovery(
                                                                    index, window, cx,
                                                                )
                                                            },
                                                        )),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(shell.ui_font_size_small))
                                                .text_color(theme.text_muted)
                                                .child(metadata),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(shell.ui_font_size_small))
                                                .text_color(theme.text_muted)
                                                .whitespace_nowrap()
                                                .overflow_hidden()
                                                .text_ellipsis()
                                                .child(preview),
                                        )
                                }),
                        ),
                ))
                .into_any_element(),
        )
    }

    fn sidebar(&self, open: &Open, theme: &Theme, _cx: &mut Context<Self>) -> AnyElement {
        let shell = theme.shell;
        let panel = match open.panel {
            SidebarPanel::Files => open.files.clone().into_any_element(),
            SidebarPanel::Outline => open.outline.clone().into_any_element(),
            SidebarPanel::Search => open.search.clone().into_any_element(),
            // Review and Problems are main-pane pages. `show_panel` never
            // selects these sidebar variants; keep a safe fallback for old
            // restored/in-memory state rather than mounting the page twice.
            SidebarPanel::Review | SidebarPanel::Problems => open.files.clone().into_any_element(),
            SidebarPanel::Git => open.git.clone().into_any_element(),
            SidebarPanel::Publish => open.publish.clone().into_any_element(),
        };
        div()
            .w_full()
            .h_full()
            .debug_selector(|| "workspace-sidebar".into())
            .flex()
            .flex_col()
            .bg(shell.sidebar_background)
            .border_r_1()
            .border_color(shell.border.opacity(0.65))
            .text_size(px(shell.ui_font_size))
            .child(div().flex_1().min_h_0().child(panel))
            .into_any_element()
    }

    fn main_column(&self, open: &Open, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let pane_reset = cx.weak_entity();
        h_resizable("editor-panes")
            .with_state(&open.pane_resize)
            .children((0..open.panes.len()).map(|pane| {
                resizable_panel()
                    .size_range(px(super::split::MIN_PANE_WIDTH)..Pixels::MAX)
                    .child(self.pane_view(open, pane, theme, cx))
            }))
            .on_double_click(move |_, _, cx| {
                let _ = pane_reset.update(cx, |this, cx| this.reset_pane_sizes(cx));
            })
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
        let tab_strip = self.tab_strip(open, pane_index, theme, cx);
        let pane = &open.panes[pane_index];
        let active = pane.all_tabs.active();
        let location = active.and_then(|tab| self.tab_path(tab, cx)).map(|path| {
            let pane_id = pane.id;
            let owner = cx.weak_entity();
            let compact = open
                .pane_resize
                .read(cx)
                .sizes()
                .get(pane_index)
                .map_or(open.panes.len() > 1, |width| *width < px(360.0));
            div()
                .id(("pane-file-location", pane_index))
                .debug_selector(move || format!("pane-file-location-{pane_index}"))
                .flex_none()
                .min_w_0()
                .px(px(shell.space_sm))
                .bg(theme.editor_background)
                .text_color(shell.text)
                .text_size(px(shell.ui_font_size_small))
                .child(crate::folders::workspace_location(
                    open.model.read(cx).session().root(),
                    Some(&path),
                    compact,
                    move |directory, window, cx| {
                        let _ = owner.update(cx, |this, cx| {
                            if let Some(open) = &mut this.open
                                && let Some(index) = open.pane_index(pane_id)
                            {
                                open.active_pane = index;
                                this.browse_folder(directory, window, cx);
                            }
                        });
                    },
                ))
        });
        let content = match active {
            Some(super::PaneTab::Document(doc)) => match pane.editors.get(&doc) {
                Some(editor) => div().size_full().child(editor.clone()).into_any_element(),
                None => empty_pane(theme),
            },
            Some(super::PaneTab::Pdf(id)) => match pane.pdfs.get(&id) {
                Some(pdf) => div().size_full().child(pdf.clone()).into_any_element(),
                None => empty_pane(theme),
            },
            Some(super::PaneTab::Resource(id)) => match pane.resources.get(&id) {
                Some(resource) => div().size_full().child(resource.clone()).into_any_element(),
                None => empty_pane(theme),
            },
            Some(super::PaneTab::Settings) => div()
                .size_full()
                .child(self.settings.clone())
                .into_any_element(),
            Some(super::PaneTab::Review) => div()
                .size_full()
                .flex()
                .flex_col()
                .child(
                    div().flex_none().px_2().child(
                        Button::new("return-to-writing")
                            .ghost()
                            .small()
                            .label(crate::i18n::tr("workbench.writing"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.return_from_review(window, cx)
                            })),
                    ),
                )
                .child(div().flex_1().min_h_0().child(open.review.clone()))
                .into_any_element(),
            Some(super::PaneTab::Problems) => div()
                .size_full()
                .child(open.problems.clone())
                .into_any_element(),
            Some(super::PaneTab::Folders) => div()
                .size_full()
                .child(open.folders.clone())
                .into_any_element(),
            None => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    crate::components::Button::new("browse-empty-pane")
                        .icon(Icon::FolderOpen)
                        .primary()
                        .label(crate::i18n::tr(if open.files.read(cx).rows().is_empty() {
                            "workbench.new_note"
                        } else {
                            "workbench.open_note"
                        }))
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this.files().is_some_and(|f| f.read(cx).rows().is_empty()) {
                                this.new_file(window, cx);
                            } else {
                                this.show_quick_open(window, cx);
                            }
                        })),
                )
                .into_any_element(),
        };
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .border_l_1()
            .border_color(if pane_index > 0 {
                shell.border
            } else {
                gpui::transparent_black()
            })
            // A press on the tab strip or the editor makes this the active
            // pane. The find bar is left out: its fields and buttons keep the
            // focus a press gives them, rather than handing it to the editor.
            // Content clicks likewise preserve the clicked control's focus;
            // tab-strip and keyboard activation still focus the primary view.
            .child(tab_strip.on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| this.focus_pane(pane_index, window, cx)),
            ))
            .children(location)
            .children(
                (open.find_visible && open.active_pane == pane_index).then(|| open.find.clone()),
            )
            .child(
                accepting_pane_drops(
                    div()
                        .group(super::split_drop::body_group(pane.id))
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .debug_selector(move || format!("pane-editor-{pane_index}")),
                    pane.id,
                    cx,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.activate_pane_from_content(pane_index, window, cx);
                    }),
                )
                .child(content)
                .children(open.drop_highlight(pane_index, &shell)),
            )
            .into_any_element()
    }
}

/// A compact, UTF-8-safe recovery excerpt: at most two logical lines and 120
/// Unicode scalar values, never a byte slice through CJK or emoji.
fn recovery_preview(content: &str) -> String {
    const MAX_LINES: usize = 2;
    const MAX_CHARS: usize = 120;

    let mut lines = content.lines();
    let mut preview = lines
        .by_ref()
        .take(MAX_LINES)
        .collect::<Vec<_>>()
        .join(" ↵ ");
    if lines.next().is_some() {
        preview.push_str(" ↵ …");
    }
    let mut chars = preview.chars();
    let mut truncated: String = chars.by_ref().take(MAX_CHARS).collect();
    if chars.next().is_some() {
        truncated.pop();
        truncated.push('…');
    }
    truncated
}

fn activity_label(panel: SidebarPanel) -> gpui::SharedString {
    crate::i18n::tr(match panel {
        SidebarPanel::Files => "activity.files",
        SidebarPanel::Outline => "activity.outline",
        SidebarPanel::Search => "activity.search",
        SidebarPanel::Review | SidebarPanel::Problems => return panel.label(),
        SidebarPanel::Git => "git.activity",
        SidebarPanel::Publish => "publish_center.activity",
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

#[cfg(test)]
mod recovery_preview_tests {
    #[test]
    fn excerpts_stop_at_crlf_lines_and_unicode_boundaries() {
        assert_eq!(
            super::recovery_preview("第一行🙂\r\n第二行🚀\r\n第三行"),
            "第一行🙂 ↵ 第二行🚀 ↵ …"
        );
        let preview = super::recovery_preview(&"界🙂".repeat(100));
        assert_eq!(preview.chars().count(), 120);
        assert!(preview.ends_with('…'));
        assert!(preview.is_char_boundary(preview.len()));
    }
}
