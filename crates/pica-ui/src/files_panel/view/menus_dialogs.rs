//! Context menus, create/plugin menu items, and modal dialogs for the Files panel.

#[allow(unused_imports)]
use super::super::{panel_ops::*, *};
#[allow(unused_imports)]
use super::{rows::*, toolbar_tree::*, *};
use crate::ui_kit::mount_dialog_tx as mount_dialog;

pub(in crate::files_panel) fn build_context_menu<S: 'static, E: EditHook<S>, A: ActionHook<S>>(
    panel: &FilesPanel,
    config: &FilesViewConfig,
    kit: &Kit,
    overlays: &mut Vec<El>,
    trigger: El,
    hooks: &PanelHooks<S, E, A>,
) -> El {
    let theme = config.theme;
    let menu_fill = theme.raised;
    let ctx = panel.context_menu.clone();
    let point = ctx.as_ref().map(|m| m.point);
    let directory = ctx.as_ref().and_then(|m| m.directory.clone());

    let ed_close = hooks.edit.clone();
    let mut menu = context_menu(FILES_CONTEXT_MENU_KEY, trigger, point)
        .label(tr("panels.files"))
        .min_width(220.0)
        .surface_fill(menu_fill)
        .on_close(move |s: &mut S| ed_close(s).0.context_menu = None);

    menu = append_create_items(menu, directory.clone(), hooks);

    if let Some(ctx) = ctx
        && let Some(entry) = ctx.entry
    {
        let entry_kind = ctx.entry_kind;
        let entry_str = entry.as_str().to_owned();
        if entry_kind == Some(EntryKind::Directory) {
            menu = menu.separator().item(hooks.action_item(
                tr("files.open_folder_gallery"),
                FilesAction::OpenFolderGallery(Some(entry_str.clone())),
            ));
        } else {
            menu = menu
                .separator()
                .item(hooks.action_item(
                    tr("files.open_entry"),
                    FilesAction::OpenFile(entry_str.clone()),
                ))
                .item(hooks.action_item(
                    tr("files.open_split"),
                    FilesAction::OpenSplit(entry_str.clone()),
                ))
                .item(hooks.action_item(
                    tr("files.open_new_window"),
                    FilesAction::OpenNewWindow(entry_str.clone()),
                ));
            if config.plugins.enabled(plugin_ids::MEDIA_PREVIEW)
                && entry_kind == Some(EntryKind::Other)
                && is_media_playback_extension(&entry)
            {
                menu = menu.item(hooks.action_item(
                    tr("files.play_media"),
                    FilesAction::PlayMedia(entry_str.clone()),
                ));
            }
        }

        if config.plugins.enabled(plugin_ids::SITE_PUBLISHING)
            && let Some(kind @ (EntryKind::Markdown | EntryKind::Directory)) = entry_kind
        {
            let hidden = panel.site_reason(&entry).is_some();
            let site_hooks = hooks.clone();
            let target = entry.clone();
            menu = menu.separator().item(
                MenuItem::new(tr(if hidden {
                    "site_visibility.show"
                } else {
                    "site_visibility.hide"
                }))
                .icon(if hidden {
                    &glyphs::EYE
                } else {
                    &glyphs::EYE_OFF
                })
                .on_select_tx(move |s: &mut S, tx| {
                    site_hooks.run_actions(s, tx, |p, ws| {
                        p.context_menu = None;
                        p.toggle_site_visibility(ws, &target, kind)
                    });
                }),
            );
        }

        if config.plugins.enabled(plugin_ids::DOCUMENT_EXPORT) && entry.is_markdown() {
            menu = menu.separator().item(hooks.action_item(
                tr("menu.export"),
                FilesAction::ExportFile(entry_str.clone()),
            ));
        }

        menu = append_workspace_plugin_items(
            menu,
            &config.plugins,
            directory.as_ref().map(|d| d.as_str().to_owned()),
            hooks,
        );

        if config.plugins.enabled(plugin_ids::FEISHU) && entry.is_markdown() {
            menu = menu.separator();
            for (action_id, label_key) in FEISHU_NOTE_COMMANDS {
                menu = menu.item(hooks.action_item(
                    tr(label_key),
                    FilesAction::FeishuAction(action_id, Some(entry_str.clone())),
                ));
            }
        }

        let ed_rename = hooks.edit.clone();
        let p_rename = entry.clone();
        let ed_move = hooks.edit.clone();
        let p_move = entry.clone();
        let ed_copy = hooks.edit.clone();
        let p_copy = entry_str;
        let reveal_hooks = hooks.clone();
        let p_reveal = entry.clone();
        let ed_del = hooks.edit.clone();

        let rename_label = tr("files.rename")
            .trim_end_matches(" (F2)")
            .trim_end_matches("（F2）")
            .to_owned();
        menu =
            menu.separator()
                .item(MenuItem::new(rename_label).shortcut("F2").on_select_tx(
                    move |s: &mut S, tx| {
                        let p = ed_rename(s).0;
                        p.context_menu = None;
                        p.start_rename(p_rename.clone());
                        tx.focus_when_shown(FILES_DIALOG_INPUT_KEY, false);
                    },
                ))
                .item(MenuItem::new(tr("files.move_to_folder")).on_select_tx(
                    move |s: &mut S, tx| {
                        let (p, ws) = ed_move(s);
                        p.context_menu = None;
                        p.start_move_dialog(p_move.clone(), ws);
                        tx.focus_when_shown(FILES_MOVE_FILTER_KEY, false);
                    },
                ))
                .item(MenuItem::new(tr("files.copy_relative_path")).on_select_tx(
                    move |s: &mut S, tx| {
                        ed_copy(s).0.context_menu = None;
                        tx.copy(p_copy.clone());
                    },
                ))
                .item(
                    MenuItem::new(tr("files.show_in_file_manager")).on_select_tx(
                        move |s: &mut S, tx| {
                            let notice = {
                                let (p, ws) = (reveal_hooks.edit)(s);
                                p.context_menu = None;
                                match ws
                                    .sandboxed_real_path(&p_reveal)
                                    .map_err(|e| path_error("files.reveal_failed", &p_reveal, &e))
                                    .and_then(|real| {
                                        tx.reveal_path(&real).map_err(|e| {
                                            path_error("files.reveal_failed", &p_reveal, &e)
                                        })
                                    }) {
                                    Ok(()) => None,
                                    Err(msg) => {
                                        p.error = Some(msg.clone());
                                        Some(msg)
                                    }
                                }
                            };
                            if let Some(msg) = notice {
                                (reveal_hooks.on_action)(s, FilesAction::ShowNotice(msg), tx);
                            }
                        },
                    ),
                )
                .separator()
                .item(
                    MenuItem::new(tr("files.move_to_trash"))
                        .danger(true)
                        .on_select_tx(move |s: &mut S, _tx| {
                            let p = ed_del(s).0;
                            p.context_menu = None;
                            p.start_delete(entry.clone());
                        }),
                );
    } else {
        menu = menu.separator().item(hooks.action_item(
            tr("files.open_folder_gallery"),
            FilesAction::OpenFolderGallery(directory.as_ref().map(|d| d.as_str().to_owned())),
        ));
        menu = append_workspace_plugin_items(menu, &config.plugins, None, hooks);
    }

    menu.build(kit, overlays).w_full().grow(1.0).min_h(0.0)
}

pub(in crate::files_panel) fn append_create_items<S: 'static, E: EditHook<S>, A: ActionHook<S>>(
    mut menu: Menu,
    directory: Option<WorkspacePath>,
    hooks: &PanelHooks<S, E, A>,
) -> Menu {
    for (kind, key) in [
        (CreateKind::MarkdownFile, "files.new_file"),
        (CreateKind::Directory, "files.new_folder"),
    ] {
        let ed = hooks.edit.clone();
        let dir = directory.clone();
        menu = menu.item(MenuItem::new(tr(key)).on_select_tx(move |s: &mut S, tx| {
            let p = ed(s).0;
            p.close_menus();
            p.start_create(kind, dir.clone());
            tx.focus_when_shown(FILES_DIALOG_INPUT_KEY, false);
        }));
    }
    menu
}

pub(in crate::files_panel) fn append_workspace_plugin_items<
    S: 'static,
    E: EditHook<S>,
    A: ActionHook<S>,
>(
    mut menu: Menu,
    plugins: &PluginSettings,
    import_dir: Option<String>,
    hooks: &PanelHooks<S, E, A>,
) -> Menu {
    if plugins.enabled(plugin_ids::SITE_PUBLISHING) {
        menu = menu
            .separator()
            .item(hooks.action_item(tr("files.export_site"), FilesAction::ExportSite))
            .item(hooks.action_item(tr("github.publish_docs"), FilesAction::PublishGitHubDocs))
            .item(hooks.action_item(tr("site_publish.title"), FilesAction::PublishSite));
    }
    if plugins.enabled(plugin_ids::FEISHU) {
        menu = menu.separator().item(hooks.action_item(
            tr("feishu_sync.import_title"),
            FilesAction::FeishuAction(actions::FEISHU_IMPORT_ID, import_dir),
        ));
    }
    menu
}

pub(in crate::files_panel) fn build_active_dialog<S: 'static, E: EditHook<S>, A: ActionHook<S>>(
    panel: &FilesPanel,
    config: &FilesViewConfig,
    kit: &Kit,
    overlays: &mut Vec<El>,
    hooks: &PanelHooks<S, E, A>,
) {
    let Some(dialog) = panel.dialog.as_ref() else {
        return;
    };
    let theme = config.theme;
    match dialog {
        FilesDialog::Create(state) => {
            let noun = state.kind.noun();
            let title = tr_fmt!("files.new_kind", kind => noun.clone());
            let target = state.directory.as_ref().map_or_else(
                || tr("files.workspace_root"),
                |path| {
                    format!(
                        "{} / {}",
                        tr("files.workspace_root"),
                        path.as_str().replace('/', " / ")
                    )
                },
            );
            let key_hooks = hooks.clone();
            let mut body = col()
                .w_full()
                .gap(8.0)
                .on_key_preview(move |s: &mut S, ev: &KeyEvent, tx| match &ev.key {
                    Key::Enter => {
                        key_hooks.run_actions(s, tx, FilesPanel::confirm_create);
                        true
                    }
                    Key::Escape => {
                        (key_hooks.edit)(s).0.close_dialog();
                        tx.focus_when_shown(crate::files_panel::FILES_TREE_SCROLL_KEY, false);
                        true
                    }
                    _ => false,
                })
                .child(
                    text(tr("files.name_label"))
                        .font(theme.detail)
                        .color(theme.muted),
                )
                .child(hooks.dialog_input(
                    panel,
                    theme,
                    FILES_DIALOG_INPUT_KEY,
                    InputMode::Text,
                    tr("files.name_placeholder"),
                    FilesPanel::validate_active_dialog,
                ));
            if let Some(err) = state.error.as_deref() {
                body = body.child(dialog_error_text(err, theme));
            }
            mount_dialog(
                "files-create-dialog",
                &title,
                Some(&target),
                440.0,
                None,
                body,
                hooks.dialog_footer(
                    kit,
                    tr("files.create"),
                    ButtonVariant::Submit,
                    state.error.is_some(),
                    FilesPanel::confirm_create,
                ),
                hooks.close_dialog_cb(),
                kit,
                overlays,
            );
        }

        FilesDialog::Rename(state) => {
            let name = state.from.file_name().to_owned();
            let title = tr_fmt!("files.rename_named", name => name.clone());
            let key_hooks = hooks.clone();
            let mut body = col()
                .w_full()
                .gap(8.0)
                .on_key_preview(move |s: &mut S, ev: &KeyEvent, tx| match &ev.key {
                    Key::Enter => {
                        key_hooks.run_actions(s, tx, FilesPanel::confirm_rename);
                        true
                    }
                    Key::Escape => {
                        (key_hooks.edit)(s).0.close_dialog();
                        tx.focus_when_shown(crate::files_panel::FILES_TREE_SCROLL_KEY, false);
                        true
                    }
                    _ => false,
                })
                .child(
                    text(tr("files.name_label"))
                        .font(theme.detail)
                        .color(theme.muted),
                )
                .child(hooks.dialog_input(
                    panel,
                    theme,
                    FILES_DIALOG_INPUT_KEY,
                    InputMode::Text,
                    tr("files.name_placeholder"),
                    FilesPanel::validate_active_dialog,
                ));
            if let Some(warn) = panel.rename_warning() {
                body = body.child(notice_banner(
                    "files-rename-warning",
                    warn,
                    Tone::Warning,
                    theme,
                ));
            }
            if let Some(err) = state.error.as_deref() {
                body = body.child(dialog_error_text(err, theme));
            }
            let desc = state.from.to_string();
            mount_dialog(
                "files-rename-dialog",
                &title,
                Some(&desc),
                440.0,
                None,
                body,
                hooks.dialog_footer(
                    kit,
                    tr("files.confirm"),
                    if state.extension_approved.is_some() {
                        ButtonVariant::Warning
                    } else {
                        ButtonVariant::Submit
                    },
                    state.error.is_some(),
                    FilesPanel::confirm_rename,
                ),
                hooks.close_dialog_cb(),
                kit,
                overlays,
            );
        }

        FilesDialog::IncompleteRename(state) => {
            let summary = skipped_summary(&state.skipped);
            let message = tr_fmt!("files.rename_incomplete_message", files => summary.clone());
            mount_dialog(
                "files-incomplete-rename-dialog",
                &tr("files.rename_incomplete_title"),
                None,
                460.0,
                None,
                text(message)
                    .font(theme.detail)
                    .color(theme.ink)
                    .wrap_anywhere(),
                hooks.dialog_footer(
                    kit,
                    tr("files.rename_incomplete_confirm"),
                    ButtonVariant::Warning,
                    false,
                    FilesPanel::confirm_incomplete_rename,
                ),
                hooks.close_dialog_cb(),
                kit,
                overlays,
            );
        }

        FilesDialog::MoveToFolder(state) => {
            let mut list = col()
                .key("files-move-folder-list")
                .w_full()
                .max_h(260.0)
                .gap(2.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                });

            for (pos, &opt_idx) in state.filtered.iter().enumerate() {
                let Some(opt) = state.options.get(opt_idx) else {
                    continue;
                };
                let is_sel = pos == state.selected;
                let disabled = opt.refusal.is_some();
                let mut item = row()
                    .key(format!("move-opt-{opt_idx}"))
                    .role("option")
                    .a11y_selected(is_sel)
                    .focusable(!disabled)
                    .disabled(disabled)
                    .preserve_focus_on_press(true)
                    .w_full()
                    .px(8.0)
                    .py(6.0)
                    .gap(6.0)
                    .items_center()
                    .justify_between()
                    .radius(5.0)
                    .fill(if is_sel {
                        theme.active_tab
                    } else {
                        Color::TRANSPARENT
                    });
                if !disabled {
                    let ed_pick = hooks.edit.clone();
                    let dbl_hooks = hooks.clone();
                    item = item
                        .cursor(Cursor::Pointer)
                        .hover_fill(theme.hover)
                        .on_press(move |s: &mut S| {
                            if let Some(FilesDialog::MoveToFolder(m)) = ed_pick(s).0.dialog.as_mut()
                            {
                                m.selected = pos;
                                m.error = None;
                            }
                        })
                        .on_double_press(move |s: &mut S, tx: &mut rune::Tx| {
                            dbl_hooks.run_actions(s, tx, |p, ws| {
                                if let Some(FilesDialog::MoveToFolder(m)) = p.dialog.as_mut() {
                                    m.selected = pos;
                                }
                                p.confirm_move_dialog(ws)
                            });
                        });
                }
                item = item.child(
                    row()
                        .gap(6.0)
                        .items_center()
                        .min_w(0.0)
                        .grow(1.0)
                        .child(icon(&glyphs::FOLDER, 13.0).color(theme.muted).a11y_hidden())
                        .child(
                            text(&opt.label)
                                .font(theme.detail)
                                .color(if disabled { theme.muted } else { theme.ink })
                                .truncate(),
                        ),
                );
                if let Some(refusal) = opt.refusal {
                    item = item.child(
                        text(move_refusal_message(refusal))
                            .font(theme.detail)
                            .color(theme.muted)
                            .truncate(),
                    );
                }
                list = list.child(item);
            }

            let key_hooks = hooks.clone();
            let mut body = col()
                .w_full()
                .gap(8.0)
                .on_key_preview(move |s: &mut S, ev: &KeyEvent, tx| match &ev.key {
                    Key::Up => {
                        (key_hooks.edit)(s).0.step_move_selection(-1);
                        true
                    }
                    Key::Down => {
                        (key_hooks.edit)(s).0.step_move_selection(1);
                        true
                    }
                    Key::Enter => {
                        key_hooks.run_actions(s, tx, FilesPanel::confirm_move_dialog);
                        true
                    }
                    Key::Escape => {
                        (key_hooks.edit)(s).0.close_dialog();
                        tx.focus_when_shown(crate::files_panel::FILES_TREE_SCROLL_KEY, false);
                        true
                    }
                    _ => false,
                })
                .child(hooks.dialog_input(
                    panel,
                    theme,
                    FILES_MOVE_FILTER_KEY,
                    InputMode::Search,
                    tr("files.choose_move_folder"),
                    |p, _| p.update_move_filter(),
                ))
                .child(rune_kit::ScrollBar::scroll_bar(list, &theme.kit()));

            if let Some(err) = state.error.as_deref() {
                body = body.child(dialog_error_text(err, theme));
            }
            let can_confirm = state
                .filtered
                .get(state.selected)
                .and_then(|&idx| state.options.get(idx))
                .is_some_and(|opt| opt.refusal.is_none());
            let desc = state.from.to_string();
            mount_dialog(
                "files-move-dialog",
                &tr("files.move_to_folder"),
                Some(&desc),
                460.0,
                None,
                body,
                hooks.dialog_footer(
                    kit,
                    tr("files.confirm"),
                    ButtonVariant::Submit,
                    !can_confirm,
                    FilesPanel::confirm_move_dialog,
                ),
                hooks.close_dialog_cb(),
                kit,
                overlays,
            );
        }

        FilesDialog::Delete(state) => {
            let name = state.path.file_name().to_owned();
            let title = tr_fmt!("files.delete_named", name => name.clone());
            let message = tr_fmt!("files.delete_confirm", path => state.path);
            mount_dialog(
                "files-delete-dialog",
                &title,
                None,
                440.0,
                None,
                text(message)
                    .font(theme.detail)
                    .color(theme.ink)
                    .w_full()
                    .min_w(0.0)
                    .wrap_anywhere(),
                hooks.dialog_footer(
                    kit,
                    tr("files.delete"),
                    ButtonVariant::Danger,
                    false,
                    FilesPanel::confirm_delete,
                ),
                hooks.close_dialog_cb(),
                kit,
                overlays,
            );
        }
    }
}
