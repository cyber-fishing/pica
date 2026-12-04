//! Rendering of the Files panel: the toolbar, the virtual list, rows and menus.

use std::path::Path;

use gpui::{
    App, AppContext as _, ClipboardItem, Context, Entity, InteractiveElement, IntoElement,
    ParentElement, Render, StatefulInteractiveElement as _, Styled, Window, div, px, uniform_list,
};
use pica_workspace::{EntryKind, WorkspacePath};

use super::dnd::{DragPreview, DraggedEntry, accepting_drops, watching_hover};
use super::keys::{KEY_CONTEXT, handle_keys};
use super::{CreateKind, FeishuCommand, FilesEvent, FilesPanel, TreeRow};
use crate::action_registry::{
    self, ActionSurface, ActionTarget, EXPORT_DOCUMENT_ID, SITE_PUBLISH_ID,
};
use crate::components::{
    Button, ContextMenuExt as _, Icon, ListRow, Menu, icon_button, test_target,
};
use crate::folders::workspace_name;
use crate::i18n;
use crate::shell::widgets::dirty_dot;
use crate::site_visibility::Reason;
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
        let files = cx.entity();
        let drop_label = self
            .drag_destination
            .as_ref()
            .filter(|_| cx.has_active_drag())
            .map(|(target, valid)| {
                i18n::text(
                    if *valid {
                        "workbench.drop_into"
                    } else {
                        "workbench.invalid_drop"
                    },
                    &[("path".into(), target.to_string())],
                    "%{path}",
                )
                .to_string()
            });
        let workspace = workspace_name(self.model.read(cx).session().root());
        let workspace_entry = if let Some(label) = drop_label {
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(label)
                .into_any_element()
        } else {
            Button::new("browse-workspace-root")
                .small()
                .ghost()
                .icon(Icon::FolderOpen)
                .label(workspace.clone())
                .flex_fill()
                .tooltip(i18n::tr("folders.browse"))
                .accessibility_label(workspace)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(FilesEvent::BrowseFolder(None))))
                .into_any_element()
        };
        let toolbar = div()
            .flex_none()
            .h(px(shell.tab_height))
            .px(px(shell.panel_padding))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(shell.gap))
            .border_b_1()
            .border_color(shell.border.opacity(0.58))
            .child(workspace_entry)
            .child(
                icon_button("files-new-note", Icon::FilePlus, i18n::tr("files.new_file")).on_click(
                    cx.listener(|this, _, window, cx| {
                        let directory = this.selected.as_ref().and_then(|path| {
                            if this.selected_kind == Some(EntryKind::Directory) {
                                Some(path.clone())
                            } else {
                                path.parent()
                            }
                        });
                        this.start_create(CreateKind::MarkdownFile, directory, window, cx);
                    }),
                ),
            )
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
                    "files-workspace-menu",
                    Icon::Ellipsis,
                    i18n::tr("site_publish.workspace_actions"),
                )
                .dropdown_menu(move |window, cx| workspace_menu_for(&files, window, cx)),
            );
        let root = div().size_full().flex().flex_col();
        handle_keys(root, cx)
            .child(toolbar)
            .children(self.site_config_error().map(|error| {
                div()
                    .debug_selector(|| "files-site-config-error".to_owned())
                    .flex_none()
                    .px(px(shell.panel_padding))
                    .py(px(shell.gap))
                    .text_color(theme.shell.danger)
                    .child(error)
            }))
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
                                cx.processor(|this, range: std::ops::Range<usize>, window, cx| {
                                    let theme = Theme::current(cx);
                                    let start = range.start;
                                    let shown: Vec<TreeRow> = range
                                        .filter_map(|index| this.tree.rows().get(index).cloned())
                                        .collect();
                                    let reasons: Vec<Option<Reason>> = shown
                                        .iter()
                                        .map(|row| {
                                            this.site_reason(&row.entry.path, row.entry.kind, cx)
                                        })
                                        .collect();
                                    let model = this.model.read(cx);
                                    let active_path = this.active.as_ref();
                                    let focused = this.focus_handle.is_focused(window);
                                    let rows: Vec<_> = shown
                                        .into_iter()
                                        .zip(reasons)
                                        .enumerate()
                                        .map(|(offset, (row, hidden))| {
                                            let open = model
                                                .session()
                                                .find_open(&row.entry.path)
                                                .and_then(|doc| model.document(doc));
                                            let dirty =
                                                open.is_some_and(|document| document.is_dirty());
                                            let is_active = active_path == Some(&row.entry.path);
                                            let is_selected =
                                                this.selected.as_ref() == Some(&row.entry.path);
                                            file_row(
                                                cx.entity(),
                                                start + offset,
                                                row,
                                                RowState {
                                                    dirty,
                                                    hidden,
                                                    active: is_active
                                                        || (active_path.is_none() && is_selected),
                                                    focused: focused && is_selected,
                                                },
                                                theme.clone(),
                                            )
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

/// What a row shows besides its entry.
struct RowState {
    /// The document has unsaved edits.
    dirty: bool,
    /// Why the website leaves the entry out, if it does (#231).
    hidden: Option<Reason>,
    active: bool,
    focused: bool,
}

/// One row of the tree, with its right-click menu attached around it so the
/// menu never takes part in the tree's layout (#33).
fn file_row(
    files: Entity<FilesPanel>,
    index: usize,
    row: TreeRow,
    state: RowState,
    theme: Theme,
) -> impl IntoElement {
    let RowState {
        dirty,
        hidden,
        active,
        focused,
    } = state;
    let directory = row.entry.kind == EntryKind::Directory;
    let disclosure = directory.then(|| {
        let icon = if row.expanded {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        };
        let files = files.clone();
        let label = i18n::text(
            if row.expanded {
                "folders.collapse_tree"
            } else {
                "folders.expand_tree"
            },
            &[("name".into(), row.entry.name.clone())],
            "%{name}",
        );
        test_target(
            div()
                .id(("tree-disclosure", index))
                .aria_label(label)
                .h_full()
                .w(px(theme.shell.inline_hit_target))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    files.update(cx, |this, cx| {
                        window.focus(&this.focus_handle, cx);
                        this.activate_tree_row(index, cx);
                    });
                })
                .child(
                    icon.element()
                        .size(theme.shell.inline_icon_size)
                        .color(theme.text_muted),
                ),
        )
    });
    let leading = div()
        .flex_none()
        .w(px(theme.shell.inline_hit_target))
        .h_full()
        .children(disclosure);
    let icon = match (row.entry.kind, row.expanded) {
        (EntryKind::Directory, true) => Icon::FolderOpen,
        (EntryKind::Directory, false) => Icon::Folder,
        (EntryKind::Markdown, _) => Icon::FileText,
        (EntryKind::Pdf | EntryKind::Other, _) => Icon::File,
    };
    let muted = row.entry.kind == EntryKind::Other || hidden.is_some();
    let name = row.entry.name.clone();
    let mut item = ListRow::new(("file-row", index), row.entry.name.clone())
        .file_tree_row()
        .leading(leading)
        .icon(icon)
        .depth(row.depth)
        .active(active)
        .focus_indicator(focused)
        .muted(muted)
        .tooltip(match &hidden {
            Some(reason) => format!("{}\n{}", row.entry.path, reason.tooltip()),
            None => row.entry.path.to_string(),
        })
        .on_click({
            let files = files.clone();
            move |event, window, cx| {
                files.update(cx, |this, cx| {
                    window.focus(&this.focus_handle, cx);
                    if event.is_keyboard() {
                        this.activate_tree_row(index, cx);
                    } else {
                        this.pointer_click(index, event.click_count(), cx);
                    }
                });
            }
        });
    if dirty || hidden.is_some() {
        item = item.detail(row_marks(dirty, hidden.is_some(), &theme));
    }
    let drop_target = if directory {
        Some(row.entry.path.clone())
    } else {
        row.entry.path.parent()
    };
    let mut wrapper = accepting_drops(
        div().id(("file-drag", index)).mx(px(theme.shell.space_xs)),
        &files,
        drop_target,
        theme.shell.drop_target,
    )
    .on_drag(
        DraggedEntry {
            path: row.entry.path.clone(),
            kind: row.entry.kind,
        },
        move |_, _, _, cx| cx.new(|_| DragPreview::new(icon, name.clone())),
    )
    .child(item);
    if directory {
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

/// The marks at the end of a row: the unsaved dot and the "not published"
/// eye.
fn row_marks(dirty: bool, hidden: bool, theme: &Theme) -> impl IntoElement {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(theme.shell.gap))
        .children(dirty.then(|| dirty_dot(theme).into_any_element()))
        .children(hidden.then(|| {
            Icon::EyeOff
                .element()
                .size(theme.shell.inline_icon_size)
                .color(theme.text_muted)
                .into_any_element()
        }))
}

fn workspace_menu_for(files: &Entity<FilesPanel>, window: &mut Window, cx: &mut App) -> Menu {
    let collapse = files.clone();
    let refresh = files.clone();
    let mut menu = context_menu_for(files, window, cx)
        .separator()
        .item(i18n::tr("files.collapse_all"), move |_, cx| {
            collapse.update(cx, |panel, cx| panel.collapse_all(cx))
        })
        .item(i18n::tr("files.refresh"), move |_, cx| {
            refresh.update(cx, |panel, cx| panel.refresh(cx))
        });
    if let Some(selected) = files.read(cx).selected.clone() {
        menu = menu.separator();
        menu = move_menu_item(menu, files, selected, "files.move_selected_to");
    }
    menu
}

fn move_menu_item(
    menu: Menu,
    files: &Entity<FilesPanel>,
    entry: WorkspacePath,
    title: &'static str,
) -> Menu {
    let files = files.clone();
    menu.item(i18n::tr(title), move |window, cx| {
        files.update(cx, |this, cx| {
            this.pick_move_destination(entry.clone(), window, cx)
        });
    })
}

/// The floating menu of a row or of blank space: creation in the target
/// directory, then entry operations captured for the exact row (#33/#34).
/// The Feishu commands a Markdown note's context menu offers, with labels.
const FEISHU_NOTE_COMMANDS: [(FeishuCommand, &str); 5] = [
    (FeishuCommand::Sync, "feishu_sync.sync_title"),
    (FeishuCommand::Diff, "feishu_sync.diff_title"),
    (FeishuCommand::Link, "feishu_sync.link_title"),
    (FeishuCommand::Create, "feishu_sync.create_title"),
    (FeishuCommand::Unlink, "feishu_sync.unlink_title"),
];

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
    let site_enabled = crate::shell::site_publish::PLUGIN.enabled(cx);
    if site_enabled {
        let site_files = files.clone();
        let publish_files = files.clone();
        let git_site_files = files.clone();
        menu = menu
            .separator()
            .item(i18n::tr("files.export_site"), move |_, cx| {
                site_files.update(cx, |_, cx| cx.emit(FilesEvent::ExportSite));
            })
            .item(i18n::tr("github.publish_docs"), move |_, cx| {
                publish_files.update(cx, |_, cx| cx.emit(FilesEvent::PublishGitHubDocs));
            });
        if let Some(action) = action_registry::registry().descriptor(SITE_PUBLISH_ID) {
            menu = menu.item(action.title(), move |_, cx| {
                git_site_files.update(cx, |_, cx| cx.emit(FilesEvent::PublishSite));
            });
        }
    }
    let feishu_enabled = crate::shell::feishu::PLUGIN.enabled(cx);
    if feishu_enabled {
        let feishu_files = files.clone();
        let directory = target.as_ref().and_then(|target| target.directory.clone());
        menu = menu
            .separator()
            .item(i18n::tr("feishu_sync.import_title"), move |_, cx| {
                feishu_files.update(cx, |_, cx| {
                    cx.emit(FilesEvent::Feishu(FeishuCommand::Import, directory.clone()));
                });
            });
    }
    if let Some(target) = target
        && let Some(entry) = target.entry
    {
        if target.directory.as_ref() != Some(&entry) {
            let open_files = files.clone();
            let open_entry = entry.clone();
            menu = menu
                .separator()
                .item(i18n::tr("files.open_entry"), move |_, cx| {
                    open_files.update(cx, |_, cx| {
                        cx.emit(FilesEvent::OpenFile(open_entry.clone()))
                    });
                })
                .item(i18n::tr("files.open_split"), {
                    let files = files.clone();
                    let entry = entry.clone();
                    move |_, cx| {
                        files.update(cx, |_, cx| {
                            cx.emit(FilesEvent::OpenFileInSplit(entry.clone()))
                        })
                    }
                })
                .item(i18n::tr("files.open_new_window"), {
                    let files = files.clone();
                    let entry = entry.clone();
                    move |_, cx| {
                        files.update(cx, |_, cx| {
                            cx.emit(FilesEvent::OpenFileInNewWindow(entry.clone()));
                        })
                    }
                });
        }
        if crate::resource::PLUGIN.enabled(cx)
            && media_playback_extension(&entry)
            && files.read(cx).selected_kind == Some(EntryKind::Other)
        {
            let play_files = files.clone();
            let play_entry = entry.clone();
            menu = menu.item(i18n::tr("files.play_media"), move |_, cx| {
                play_files.update(cx, |_, cx| {
                    cx.emit(FilesEvent::PlayMedia(play_entry.clone()))
                });
            });
        }
        if site_enabled {
            menu = site_visibility_item(menu, files, &entry, cx);
        }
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
                .resolve_active(EXPORT_DOCUMENT_ID, ActionSurface::ContextMenu, &target, cx)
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
        if feishu_enabled && entry.is_markdown() {
            menu = menu.separator();
            for (command, key) in FEISHU_NOTE_COMMANDS {
                let feishu_files = files.clone();
                let path = entry.clone();
                menu = menu.item(i18n::tr(key), move |_, cx| {
                    feishu_files.update(cx, |_, cx| {
                        cx.emit(FilesEvent::Feishu(command, Some(path.clone())));
                    });
                });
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
            });
        menu = move_menu_item(menu, files, entry, "files.move_to_folder");
        menu = menu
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

fn media_playback_extension(path: &WorkspacePath) -> bool {
    Path::new(path.file_name())
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "wav"
                    | "mp3"
                    | "aac"
                    | "flac"
                    | "aiff"
                    | "aif"
                    | "caf"
                    | "ogg"
                    | "opus"
                    | "oga"
                    | "mp4"
                    | "m4a"
                    | "m4v"
                    | "mov"
                    | "webm"
                    | "mkv"
                    | "ogv"
            )
        })
}

/// "Hide on Website" or "Show on Website" for a Markdown file or a folder,
/// whichever its state calls for.
fn site_visibility_item(
    menu: Menu,
    files: &Entity<FilesPanel>,
    entry: &WorkspacePath,
    cx: &mut App,
) -> Menu {
    let kind = files.update(cx, |this, _| {
        this.tree
            .rows()
            .iter()
            .find(|row| &row.entry.path == entry)
            .map(|row| row.entry.kind)
    });
    let Some(kind @ (EntryKind::Markdown | EntryKind::Directory)) = kind else {
        return menu;
    };
    let hidden = files.update(cx, |this, cx| this.site_reason(entry, kind, cx).is_some());
    let label = i18n::tr(if hidden {
        "site_visibility.show"
    } else {
        "site_visibility.hide"
    });
    let (files, entry) = (files.clone(), entry.clone());
    menu.separator().item_with_icon(
        if hidden { Icon::Eye } else { Icon::EyeOff },
        label,
        move |window, cx| {
            files.update(cx, |this, cx| {
                this.toggle_site_visibility(&entry, kind, window, cx)
            });
        },
    )
}
