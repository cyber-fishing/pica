//! Rendering of the Files panel: the toolbar, the virtual list, rows and menus.

use gpui::{
    App, AppContext as _, ClipboardItem, Context, Entity, InteractiveElement, IntoElement,
    ParentElement, Render, StatefulInteractiveElement as _, Styled, Window, div, px, uniform_list,
};
use pica_workspace::EntryKind;

use super::dnd::{DragPreview, DraggedEntry, accepting_drops, watching_hover};
use super::keys::{KEY_CONTEXT, handle_keys};
use super::{CreateKind, FilesEvent, FilesPanel, TreeRow};
use crate::action_registry::{self, ActionSurface, ActionTarget, EXPORT_DOCUMENT_ID};
use crate::components::{ContextMenuExt as _, Icon, ListRow, Menu, icon_button, test_target};
use crate::i18n;
use crate::shell::widgets::dirty_dot;
use crate::theme::Theme;

impl Render for FilesPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(cx);
        let shell = theme.shell;
        let count = self.tree.rows().len();
        let show_gitignored = self.tree.show_gitignored();
        let ignore_icon = if show_gitignored {
            Icon::EyeOff
        } else {
            Icon::Eye
        };
        let ignore_tooltip = i18n::tr(if show_gitignored {
            "files.hide_gitignored"
        } else {
            "files.show_gitignored"
        });
        let toolbar = div()
            .flex_none()
            .h(px(shell.tab_height))
            .px(px(shell.panel_padding))
            .flex()
            .flex_row()
            .items_center()
            .justify_end()
            .gap(px(shell.gap))
            .border_b_1()
            .border_color(shell.border)
            .child(
                icon_button("files-toggle-gitignored", ignore_icon, ignore_tooltip)
                    .selected(show_gitignored)
                    .toggled(show_gitignored)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_gitignore_visibility(cx);
                    })),
            )
            .child(
                icon_button(
                    "files-collapse-all",
                    Icon::ListCollapse,
                    i18n::tr("files.collapse_all"),
                )
                .on_click(cx.listener(|this, _, _, cx| this.collapse_all(cx))),
            )
            .child(
                icon_button("files-refresh", Icon::Refresh, i18n::tr("files.refresh"))
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            );
        let root = div().size_full().flex().flex_col();
        handle_keys(root, cx)
            .child(toolbar)
            .children(self.error.clone().map(|error| {
                div()
                    .flex_none()
                    .px(px(shell.panel_padding))
                    .py(px(shell.gap))
                    .text_color(theme.shell.danger)
                    .child(error)
            }))
            .child(
                div().flex_1().min_h_0().child(
                    accepting_drops(
                        div()
                            .key_context(KEY_CONTEXT)
                            .track_focus(&self.focus_handle)
                            .size_full(),
                        &cx.entity(),
                        None,
                        shell.row_hover,
                    )
                    .child(test_target(
                        div().id("files-tree").size_full().child(
                            uniform_list(
                                "files",
                                count,
                                cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                                    let theme = Theme::current(cx);
                                    let model = this.model.read(cx);
                                    let active_path = this
                                        .active
                                        .and_then(|doc| model.session().document_path(doc));
                                    let rows: Vec<_> = range
                                        .filter_map(|index| {
                                            let row = this.tree.rows().get(index)?.clone();
                                            let open = model
                                                .session()
                                                .find_open(&row.entry.path)
                                                .and_then(|doc| model.document(doc));
                                            let dirty =
                                                open.is_some_and(|document| document.is_dirty());
                                            let is_active = active_path == Some(&row.entry.path);
                                            let is_selected =
                                                this.selected.as_ref() == Some(&row.entry.path);
                                            Some(file_row(
                                                cx.entity(),
                                                index,
                                                row,
                                                dirty,
                                                is_active || is_selected,
                                                theme.clone(),
                                            ))
                                        })
                                        .collect();
                                    rows
                                }),
                            )
                            .track_scroll(&self.scroll_handle)
                            .size_full(),
                        ),
                    ))
                    .with_context_menu({
                        let files = cx.entity();
                        move |window, cx| {
                            files.update(cx, |this, cx| this.open_root_context_menu(cx));
                            context_menu_for(&files, window, cx)
                        }
                    }),
                ),
            )
    }
}

/// One row of the tree, with its right-click menu attached around it so the
/// menu never takes part in the tree's layout (#33).
fn file_row(
    files: Entity<FilesPanel>,
    index: usize,
    row: TreeRow,
    dirty: bool,
    is_active: bool,
    theme: Theme,
) -> impl IntoElement {
    let directory = row.entry.kind == EntryKind::Directory;
    let disclosure = directory.then(|| {
        let icon = if row.expanded {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        };
        icon.element()
            .size(theme.shell.inline_icon_size)
            .color(theme.text_muted)
    });
    let leading = div()
        .flex_none()
        .w(px(theme.shell.inline_icon_size))
        .children(disclosure);
    let icon = match (row.entry.kind, row.expanded) {
        (EntryKind::Directory, true) => Icon::FolderOpen,
        (EntryKind::Directory, false) => Icon::Folder,
        (EntryKind::Markdown, _) => Icon::FileText,
        (EntryKind::Pdf | EntryKind::Other, _) => Icon::File,
    };
    let muted = row.entry.kind == EntryKind::Other;
    let name = row.entry.name.clone();
    let mut item = ListRow::new(("file-row", index), row.entry.name.clone())
        .leading(leading)
        .icon(icon)
        .depth(row.depth)
        .indent_guides(true)
        .active(is_active)
        .muted(muted)
        .tooltip(row.entry.path.to_string())
        .on_click({
            let files = files.clone();
            move |_, window, cx| {
                files.update(cx, |this, cx| {
                    window.focus(&this.focus_handle, cx);
                    this.click_row(index, cx);
                });
            }
        });
    if dirty {
        item = item.detail(dirty_dot(&theme));
    }
    let drop_target = if directory {
        Some(row.entry.path.clone())
    } else {
        row.entry.path.parent()
    };
    let mut wrapper = accepting_drops(
        div().id(("file-drag", index)),
        &files,
        drop_target,
        theme.shell.row_active,
    )
    .on_drag(
        DraggedEntry {
            path: row.entry.path.clone(),
            kind: row.entry.kind,
        },
        move |_, _, _, cx| cx.new(|_| DragPreview::new(icon, name.clone())),
    )
    .child(item);
    if directory && !row.expanded {
        wrapper = watching_hover(wrapper, &files, &row.entry.path);
    }
    wrapper.with_context_menu({
        let files = files.clone();
        move |window, cx| {
            files.update(cx, |this, cx| this.open_context_menu(index, cx));
            context_menu_for(&files, window, cx)
        }
    })
}

/// The floating menu of a row or of blank space: creation in the target
/// directory, then entry operations captured for the exact row (#33/#34).
fn context_menu_for(files: &Entity<FilesPanel>, _window: &mut Window, cx: &mut App) -> Menu {
    // Capture the target in the actions, then clear the panel's transient
    // state immediately. Escape/outside dismissal therefore cannot leave a
    // stale menu target behind (#33).
    let target = files.update(cx, |this, _| this.context_menu.take());
    let mut menu = Menu::new();
    for kind in [CreateKind::MarkdownFile, CreateKind::Directory] {
        let files = files.clone();
        let directory = target.as_ref().and_then(|target| target.directory.clone());
        menu = menu.item(kind.noun(), move |window, cx| {
            files.update(cx, |this, cx| {
                this.start_create(kind, directory.clone(), window, cx)
            });
        });
    }
    let site_files = files.clone();
    let publish_files = files.clone();
    menu = menu
        .separator()
        .item(i18n::tr("files.export_site"), move |_, cx| {
            site_files.update(cx, |_, cx| cx.emit(FilesEvent::ExportSite));
        })
        .item(i18n::tr("github.publish_docs"), move |_, cx| {
            publish_files.update(cx, |_, cx| cx.emit(FilesEvent::PublishGitHubDocs));
        });
    if let Some(entry) = target.and_then(|target| target.entry) {
        if entry.is_markdown() {
            let target = files.update(cx, |this, cx| {
                let model = this.model.read(cx);
                model
                    .session()
                    .find_open(&entry)
                    .and_then(|document| {
                        model
                            .document(document)
                            .map(|session| ActionTarget::OpenMarkdown {
                                document,
                                revision: session.revision(),
                            })
                    })
                    .unwrap_or_else(|| ActionTarget::WorkspaceMarkdown(entry.clone()))
            });
            let action = action_registry::registry()
                .resolve(EXPORT_DOCUMENT_ID, ActionSurface::ContextMenu, &target)
                .filter(|action| action.visible());
            if let Some(action) = action {
                menu = menu.separator();
                if action.enabled() {
                    let export_files = files.clone();
                    let export_entry = entry.clone();
                    menu = menu.item_with_icon(action.icon(), action.title(), move |_, cx| {
                        export_files.update(cx, |_, cx| {
                            cx.emit(FilesEvent::ExportFile(export_entry.clone()))
                        });
                    });
                } else {
                    menu = menu.disabled_item(action.title());
                }
            }
        }
        let rename_files = files.clone();
        let rename_entry = entry.clone();
        let reveal_files = files.clone();
        let reveal_entry = entry.clone();
        let delete_files = files.clone();
        let delete_entry = entry.clone();
        let copy_path = entry.to_string();
        menu = menu
            .separator()
            .item(i18n::tr("files.rename"), move |window, cx| {
                rename_files.update(cx, |this, cx| {
                    this.start_rename(rename_entry.clone(), window, cx)
                });
            })
            .item(i18n::tr("files.copy_relative_path"), move |_, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copy_path.clone()));
            })
            .item(i18n::tr("files.show_in_file_manager"), move |_, cx| {
                reveal_files.update(cx, |this, cx| this.show_in_file_manager(&reveal_entry, cx));
            })
            .separator()
            .item(i18n::tr("files.move_to_trash"), move |window, cx| {
                delete_files.update(cx, |this, cx| {
                    this.start_delete(delete_entry.clone(), window, cx)
                });
            });
    }
    menu
}
