//! The tab strip of one editor pane: its tabs, overflow menu and pane controls.

use gpui::{
    AnyElement, AppContext, Context, CursorStyle, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px,
};

use super::split::TabSlot;
use super::tab_menu::tab_context_menu;
use super::tabs::TabStrip;
use super::widgets::{dirty_dot, save_state_dot};
use super::{DocumentSaveState, Open, PaneTab, WorkbenchView};
use crate::action_registry::{self, ActionSurface, EXPORT_DOCUMENT_ID, FORMAT_DOCUMENT_ID};
use crate::components::{Button, ContextMenuExt, Icon, Menu, icon_button, test_target};
use crate::sidebar::DraggedEntry;
use crate::theme::Theme;

/// What is being dragged when a tab is picked up.
#[derive(Clone)]
pub(super) struct DraggedTab {
    pub(super) pane: usize,
    pub(super) tab: PaneTab,
    label: SharedString,
}

/// The floating label that follows the pointer while a tab is dragged.
struct TabGhost {
    label: SharedString,
}

impl Render for TabGhost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(cx);
        let shell = theme.shell;
        div()
            .px(px(shell.panel_padding))
            .h(px(shell.tab_height - shell.gap))
            .flex()
            .items_center()
            .rounded(px(theme.corner_radius))
            .border_1()
            .border_color(shell.border)
            .bg(shell.chrome_background)
            .text_color(theme.text)
            .text_size(px(shell.ui_font_size))
            .child(self.label.clone())
    }
}

/// One tab as the strip shows it.
struct TabEntry {
    tab: PaneTab,
    name: String,
    dirty: bool,
    preview: bool,
    save: Option<DocumentSaveState>,
}

impl WorkbenchView {
    pub(super) fn tab_strip(
        &self,
        open: &Open,
        pane_index: usize,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let shell = theme.shell;
        let pane = &open.panes[pane_index];
        let entries = self.tab_entries(open, pane_index, cx);
        let active = pane.all_tabs.active();
        if pane.revealed_tab.replace(active) != active
            && let Some(index) = entries.iter().position(|entry| Some(entry.tab) == active)
        {
            pane.tab_scroll.scroll_to_item(index);
        }
        let tabs: Vec<AnyElement> = entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                self.tab_item(entry, index, &pane.all_tabs, pane_index, theme, cx)
            })
            .collect();
        div()
            .id(("tab-strip", pane_index))
            .debug_selector(move || format!("tab-strip-{pane_index}"))
            .flex()
            .flex_row()
            .items_center()
            .flex_none()
            .h(px(shell.tab_height))
            .bg(theme.editor_background)
            .border_b_1()
            .border_color(shell.border.opacity(0.58))
            .child(
                div()
                    .id(("tab-scroll", pane_index))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(shell.space_xs))
                    .px(px(shell.space_sm))
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_x_scroll()
                    .track_scroll(&pane.tab_scroll)
                    .children(tabs)
                    .children(self.opening_entries(open, pane.id, theme, cx))
                    .child(self.tab_end_drop(pane.all_tabs.clone(), pane_index, theme, cx)),
            )
            .child(self.pane_controls(
                &entries,
                open.panes[pane_index].all_tabs.active(),
                open.panes.len(),
                pane_index,
                cx,
            ))
    }

    fn tab_entries(&self, open: &Open, pane_index: usize, cx: &Context<Self>) -> Vec<TabEntry> {
        let model = open.model.read(cx);
        let pane = &open.panes[pane_index];
        let paths: std::collections::BTreeSet<_> = open
            .panes
            .iter()
            .flat_map(|p| p.all_tabs.tabs())
            .filter_map(|tab| self.tab_path(*tab, cx))
            .collect();
        pane.all_tabs
            .tabs()
            .iter()
            .map(|&tab| {
                let (name, dirty) = match tab {
                    PaneTab::Document(doc) => (
                        model
                            .session()
                            .document_path(doc)
                            .map(|path| path.file_name().to_owned())
                            .unwrap_or_default(),
                        model.document(doc).is_some_and(|d| d.is_dirty()),
                    ),
                    PaneTab::Pdf(id) => (
                        pane.pdfs
                            .get(&id)
                            .map(|pdf| pdf.read(cx).path().file_name().to_owned())
                            .unwrap_or_default(),
                        false,
                    ),
                    PaneTab::Resource(id) => (
                        pane.resources
                            .get(&id)
                            .map(|resource| resource.read(cx).path().file_name().to_owned())
                            .unwrap_or_default(),
                        false,
                    ),
                    PaneTab::Settings => (crate::i18n::tr("settings.title").to_string(), false),
                    PaneTab::Review => (crate::i18n::tr("panels.agent").to_string(), false),
                    PaneTab::Folders => (crate::i18n::tr("folders.title").to_string(), false),
                    PaneTab::Problems => (crate::i18n::tr("panels.problems").to_string(), false),
                };
                let name = self.tab_path(tab, cx).map_or(name, |path| {
                    let mut suffix = path.file_name();
                    while paths.iter().any(|p| {
                        p != &path
                            && (p.as_str() == suffix
                                || p.as_str()
                                    .strip_suffix(suffix)
                                    .is_some_and(|parent| parent.ends_with('/')))
                    }) {
                        let Some(parent) = path
                            .as_str()
                            .strip_suffix(suffix)
                            .and_then(|s| s.strip_suffix('/'))
                        else {
                            break;
                        };
                        let start = parent.rfind('/').map_or(0, |i| i + 1);
                        suffix = &path.as_str()[start..];
                    }
                    suffix.to_string()
                });
                let save = match tab {
                    PaneTab::Document(doc) => self.document_save_state(doc, cx),
                    _ => None,
                };
                TabEntry {
                    tab,
                    name,
                    dirty,
                    preview: pane.preview_tab == Some(tab),
                    save,
                }
            })
            .collect()
    }

    fn tab_item(
        &self,
        entry: &TabEntry,
        index: usize,
        strip: &TabStrip<PaneTab>,
        pane_index: usize,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let strip = strip.clone();
        let shell = theme.shell;
        let tab = entry.tab;
        let is_active = strip.active() == Some(tab);
        let pane_focused = self.active_pane_index() == Some(pane_index);
        let drop_group = SharedString::from(format!("tab-drop-{pane_index}-{index}"));
        let dragged = DraggedTab {
            pane: pane_index,
            tab,
            label: entry.name.clone().into(),
        };
        let owner = cx.weak_entity();
        div()
            .id((
                gpui::ElementId::from(("tab-item", pane_index)),
                index.to_string(),
            ))
            .group(drop_group.clone())
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .flex_none()
            .max_w(px(220.0))
            .h(px(shell.tab_height - shell.space_xs - 2.0))
            .pr(px(shell.space_xs))
            .gap(px(shell.space_xs))
            .rounded(px(shell.radius_md))
            .text_size(px(shell.ui_font_size))
            .map(|element| {
                if is_active {
                    element
                        .bg(if pane_focused {
                            shell.row_active
                        } else {
                            shell.row_hover
                        })
                        .text_color(shell.text)
                        .font_weight(gpui::FontWeight::MEDIUM)
                } else {
                    element
                        .text_color(shell.text_muted)
                        .hover(move |style| style.bg(shell.row_hover))
                }
            })
            .on_drag(dragged, |dragged, _, _, cx| {
                let label = dragged.label.clone();
                cx.new(|_| TabGhost { label })
            })
            .can_drop(drop_changes_strip(strip.clone(), pane_index, Some(tab)))
            .on_drop(cx.listener(move |this, dragged: &DraggedTab, window, cx| {
                this.move_tab(dragged.pane, dragged.tab, pane_index, Some(tab), window, cx);
            }))
            .on_drop(
                cx.listener(move |this, dragged: &DraggedEntry, window, cx| {
                    this.open_dropped_file(
                        &dragged.path,
                        pane_index,
                        TabSlot::Before(tab),
                        window,
                        cx,
                    );
                }),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(move |this, _, window, cx| {
                    this.close_pane_tab(pane_index, tab, window, cx);
                }),
            )
            .child(drop_marker(drop_group, theme))
            .child(self.tab_label(entry, index, pane_index, theme, cx))
            .when_some(entry.save, |this, state| {
                this.child(save_state_dot(state, pane_index, index, theme))
            })
            .when(entry.dirty && entry.save.is_none(), |this| {
                this.child(dirty_dot(theme))
            })
            .child(self.close_button(entry, index, pane_index, theme, cx))
            .with_context_menu(tab_context_menu(owner, pane_index, tab))
            .into_any_element()
    }

    fn tab_label(
        &self,
        entry: &TabEntry,
        index: usize,
        pane_index: usize,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let shell = theme.shell;
        let tab = entry.tab;
        test_target(
            div()
                .flex()
                .flex_row()
                .items_center()
                .h_full()
                .pl(px(shell.panel_padding))
                .gap(px(shell.gap))
                .min_w_0()
                .id((
                    gpui::ElementId::from(("tab", pane_index)),
                    index.to_string(),
                ))
                .cursor(CursorStyle::PointingHand)
                .aria_label(if entry.preview {
                    format!("{} · {}", entry.name, crate::i18n::tr("tabs.preview"))
                } else {
                    entry.name.clone()
                })
                .children(match tab {
                    PaneTab::Pdf(_) | PaneTab::Resource(_) => {
                        Some(Icon::File.element().size(shell.ui_font_size))
                    }
                    PaneTab::Settings => Some(Icon::Settings.element().size(shell.ui_font_size)),
                    PaneTab::Review => Some(Icon::Bot.element().size(shell.ui_font_size)),
                    PaneTab::Folders => Some(Icon::FolderOpen.element().size(shell.ui_font_size)),
                    PaneTab::Problems => Some(Icon::Error.element().size(shell.ui_font_size)),
                    PaneTab::Document(_) => None,
                })
                .child(div().min_w_0().truncate().child(entry.name.clone()))
                .when(entry.preview, |element| {
                    element.child(
                        div()
                            .flex_none()
                            .text_color(theme.text_muted)
                            .text_size(px(shell.ui_font_size_small))
                            .child(crate::i18n::tr("tabs.preview")),
                    )
                })
                .on_click(
                    cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                        let active = this.active_pane_index();
                        if let Some(active) = active {
                            this.cancel_tree_previews(active, None, cx);
                        }
                        if event.click_count() == 2 {
                            this.keep_preview(pane_index, tab, cx);
                        }
                        this.activate_pane_tab(pane_index, tab, window, cx);
                    }),
                ),
        )
    }

    fn close_button(
        &self,
        entry: &TabEntry,
        index: usize,
        pane_index: usize,
        _theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tab = entry.tab;
        icon_button(
            (
                gpui::ElementId::from(("tab-close", pane_index)),
                index.to_string(),
            ),
            Icon::Close,
            crate::i18n::tr("shell.close_tab"),
        )
        .inline_icon()
        .on_click(cx.listener(move |this, _, window, cx| {
            this.close_pane_tab(pane_index, tab, window, cx);
        }))
    }

    /// The empty strip after the last tab; dropping a tab here moves it last.
    fn tab_end_drop(
        &self,
        strip: TabStrip<PaneTab>,
        pane_index: usize,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let group = SharedString::from(format!("tab-drop-end-{pane_index}"));
        div()
            .id(("tab-end", pane_index))
            .debug_selector(move || format!("tab-end-{pane_index}"))
            .group(group.clone())
            .relative()
            .flex_1()
            .min_w(px(theme.shell.panel_padding * 2.0))
            .h_full()
            .can_drop(drop_changes_strip(strip, pane_index, None))
            .on_drop(cx.listener(move |this, dragged: &DraggedTab, window, cx| {
                this.move_tab(dragged.pane, dragged.tab, pane_index, None, window, cx);
            }))
            .on_drop(
                cx.listener(move |this, dragged: &DraggedEntry, window, cx| {
                    this.open_dropped_file(&dragged.path, pane_index, TabSlot::End, window, cx);
                }),
            )
            .child(drop_marker(group, theme))
    }

    fn pane_controls(
        &self,
        entries: &[TabEntry],
        active_tab: Option<PaneTab>,
        pane_count: usize,
        pane_index: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = Theme::current(cx);
        let shell = theme.shell;
        let overflow_entries: Vec<(PaneTab, String)> = entries
            .iter()
            .map(|entry| (entry.tab, entry.name.clone()))
            .collect();
        let search_results = self
            .open
            .as_ref()
            .is_some_and(|o| o.search.read(cx).has_selection());
        let overflow_owner = cx.weak_entity();
        let target = self.action_target_for_tab(active_tab, cx);
        let overflow_export = action_registry::registry()
            .resolve_active(EXPORT_DOCUMENT_ID, ActionSurface::Menu, &target, cx)
            .filter(|action| action.visible())
            .map(|action| (action.icon(), action.title(), action.enabled()));
        let overflow = icon_button(
            ("tab-overflow", pane_index),
            Icon::Ellipsis,
            crate::i18n::tr("shell.tab_overflow"),
        )
        .dropdown_menu(move |_, _cx| {
            let folders_owner = overflow_owner.clone();
            let mut menu = Menu::new().item_with_icon(
                Icon::FolderOpen,
                crate::i18n::tr("folders.browse"),
                move |window, cx| {
                    let _ =
                        folders_owner.update(cx, |this, cx| this.browse_folder(None, window, cx));
                },
            );
            if search_results {
                let owner = overflow_owner.clone();
                menu = menu.item_with_icon(
                    Icon::Search,
                    crate::i18n::tr("workbench.results"),
                    move |window, cx| {
                        let _ = owner.update(cx, |this, cx| {
                            this.show_panel(crate::sidebar::SidebarPanel::Search, window, cx)
                        });
                    },
                );
            }
            if pane_count > 1 {
                let owner = overflow_owner.clone();
                menu = menu.item_with_icon(
                    Icon::Columns,
                    crate::i18n::tr("workbench.one_pane"),
                    move |window, cx| {
                        let _ =
                            owner.update(cx, |this, cx| this.join_panes(pane_index, window, cx));
                    },
                );
            }
            if let Some((icon, title, enabled)) = &overflow_export {
                if *enabled {
                    let export_owner = overflow_owner.clone();
                    menu = menu.item_with_icon(*icon, title.clone(), move |window, cx| {
                        let _ = export_owner.update(cx, |this, cx| {
                            this.export_pane(pane_index, window, cx);
                        });
                    });
                } else {
                    menu = menu.disabled_item(title.clone());
                }
            }
            if !overflow_entries.is_empty() {
                menu = menu.separator();
            }
            for (tab, name) in &overflow_entries {
                let owner = overflow_owner.clone();
                let tab = *tab;
                let icon = match tab {
                    PaneTab::Document(_) => Icon::FileText,
                    PaneTab::Pdf(_) | PaneTab::Resource(_) => Icon::File,
                    PaneTab::Settings => Icon::Settings,
                    PaneTab::Review => Icon::Bot,
                    PaneTab::Folders => Icon::FolderOpen,
                    PaneTab::Problems => Icon::Error,
                };
                menu = menu.item_with_icon(icon, name.clone(), move |window, cx| {
                    let _ = owner.update(cx, |this, cx| {
                        this.activate_pane_tab(pane_index, tab, window, cx);
                    });
                });
            }
            menu
        });
        let export = active_tab.and_then(|tab| {
            let action = action_registry::registry().resolve_active(
                EXPORT_DOCUMENT_ID,
                ActionSurface::Toolbar,
                &target,
                cx,
            )?;
            action.visible().then(|| {
                icon_button(
                    ("export-document", pane_index),
                    action.icon(),
                    action.accessibility_name(),
                )
                .disabled(!action.enabled())
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.export_pane_tab(pane_index, tab, ActionSurface::Toolbar, window, cx);
                }))
            })
        });
        let format = active_tab.and_then(|tab| {
            if !crate::official_plugins::action_available(FORMAT_DOCUMENT_ID, cx) {
                return None;
            }
            let action = action_registry::registry()
                .resolve(FORMAT_DOCUMENT_ID, ActionSurface::Toolbar, &target)
                .filter(|action| action.visible() && action.enabled())?;
            Some(
                Button::new(("format-document", pane_index))
                    .label(crate::i18n::tr("shell.format_short"))
                    .tooltip(action.title())
                    .accessibility_label(action.accessibility_name())
                    .ghost()
                    .small()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.format_pane_tab(pane_index, tab, window, cx);
                    })),
            )
        });
        let feedback = crate::official_plugins::action_available(FORMAT_DOCUMENT_ID, cx)
            && active_tab.is_some_and(|tab| {
                self.format_feedback.is_some_and(|(id, target, _)| {
                    target == tab
                        && self
                            .open
                            .as_ref()
                            .is_some_and(|open| open.panes[pane_index].id == id)
                })
            });
        let mut controls = div()
            .flex()
            .flex_row()
            .items_center()
            .flex_none()
            .h_full()
            .px(px(shell.space_xs))
            .when(feedback, |controls| {
                controls.child(
                    div()
                        .id("format-feedback")
                        .px(px(shell.space_xs))
                        .text_color(theme.text_muted)
                        .text_size(px(shell.ui_font_size_small))
                        .child(crate::i18n::tr("shell.format_unchanged")),
                )
            })
            .children(format)
            .children(export)
            .child(overflow)
            .child(
                icon_button(
                    ("split", pane_index),
                    Icon::Columns,
                    crate::i18n::tr("shell.split_tooltip"),
                )
                .on_click(cx.listener(|this, _, window, cx| this.split_right(window, cx))),
            );
        if pane_count > 1 {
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
        controls
    }

    fn format_pane_tab(
        &mut self,
        pane_index: usize,
        tab: PaneTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !crate::official_plugins::action_available(FORMAT_DOCUMENT_ID, cx) {
            return;
        }
        let PaneTab::Document(doc) = tab else {
            return;
        };
        let editor = self
            .open
            .as_ref()
            .and_then(|open| open.panes.get(pane_index))
            .filter(|pane| pane.all_tabs.active() == Some(tab))
            .and_then(|pane| pane.editors.get(&doc))
            .cloned();
        if let Some(editor) = editor {
            self.activate_in_pane(pane_index, doc, window, cx);
            let changed = editor.update(cx, |editor, cx| editor.format_document_changed(cx));
            self.format_feedback = None;
            if !changed && let Some(open) = self.open.as_ref() {
                let feedback = (open.panes[pane_index].id, tab, std::time::Instant::now());
                self.format_feedback = Some(feedback);
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(2))
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        if this.format_feedback == Some(feedback) {
                            this.format_feedback = None;
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            cx.notify();
        }
    }

    /// Shows a tab's content in its pane and makes the pane active.
    pub(super) fn activate_pane_tab(
        &mut self,
        pane: usize,
        tab: PaneTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match tab {
            PaneTab::Document(doc) => self.activate_in_pane(pane, doc, window, cx),
            PaneTab::Pdf(id) => {
                let path = self.open.as_ref().and_then(|open| open.pdf_path(id, cx));
                if let Some(path) = path
                    && let Err(error) = self.open_pdf_in_pane(pane, &path, None, window, cx)
                {
                    self.report(
                        crate::i18n::text(
                            "documents.cannot_open",
                            &[
                                ("path".to_owned(), path.to_string()),
                                ("error".to_owned(), error.to_string()),
                            ],
                            &format!("Cannot open {path}: {error}"),
                        ),
                        cx,
                    );
                }
            }
            PaneTab::Resource(id) => self.activate_resource_in_pane(pane, id, window, cx),
            PaneTab::Settings => self.activate_settings_in_pane(pane, window, cx),
            tab @ (PaneTab::Review | PaneTab::Folders | PaneTab::Problems) => {
                self.activate_workspace_page_in_pane(pane, tab, window, cx)
            }
        }
    }
}

/// The insertion line shown at the left edge of a drop target while a tab is
/// dragged over it.
fn drop_marker(group: SharedString, theme: &Theme) -> impl IntoElement + use<> {
    div()
        .absolute()
        .left(px(0.0))
        .top(px(0.0))
        .bottom(px(0.0))
        .w(px(2.0))
        .bg(theme.shell.accent)
        .invisible()
        .can_drop(|value, _, _| {
            value
                .downcast_ref::<DraggedEntry>()
                .is_none_or(DraggedEntry::opens_in_tab)
        })
        .group_drag_over::<DraggedTab>(group.clone(), |style| style.visible())
        .group_drag_over::<DraggedEntry>(group, |style| style.visible())
}

/// A drop predicate that accepts a dragged tab only when dropping it before
/// `before` (or last) in `pane_index` changes something: another pane always
/// does, the same pane only when the order would change. A tree row is
/// accepted when it opens in a tab; folders and other files are not.
fn drop_changes_strip(
    strip: TabStrip<PaneTab>,
    pane_index: usize,
    before: Option<PaneTab>,
) -> impl Fn(&dyn std::any::Any, &mut Window, &mut gpui::App) -> bool + 'static {
    move |value, _, _| {
        if let Some(entry) = value.downcast_ref::<DraggedEntry>() {
            return entry.opens_in_tab();
        }
        value.downcast_ref::<DraggedTab>().is_some_and(|dragged| {
            dragged.pane != pane_index || strip.would_move(dragged.tab, before)
        })
    }
}
