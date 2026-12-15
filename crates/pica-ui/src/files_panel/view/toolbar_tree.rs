//! Files panel toolbar, Workspace Actions menu, and tree viewport region.

#[allow(unused_imports)]
use super::super::{panel_ops::*, *};
#[allow(unused_imports)]
use super::{menus_dialogs::*, rows::*, *};

pub(in crate::files_panel) fn build_toolbar<S: 'static, E: EditHook<S>, A: ActionHook<S>>(
    panel: &FilesPanel,
    config: &FilesViewConfig,
    kit: &Kit,
    overlays: &mut Vec<El>,
    hooks: &PanelHooks<S, E, A>,
) -> El {
    let theme = config.theme;
    let show_gitignored = panel.show_gitignored();
    let ignore_icon = if show_gitignored {
        &glyphs::EYE_OFF
    } else {
        &glyphs::EYE
    };
    let ignore_tip = tr(if show_gitignored {
        "files.hide_gitignored"
    } else {
        "files.show_gitignored"
    });

    let root_entry = if let Some((target, valid)) = &panel.drag_destination {
        let target_str = target
            .as_ref()
            .map_or_else(|| tr("files.workspace_root"), ToString::to_string);
        let label = tr_fmt!(if *valid {
                "workbench.drop_into"
            } else {
                "workbench.invalid_drop"
            }, path => target_str.clone());
        el().key("files-drop-label")
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .child(
                text(label)
                    .font(theme.detail)
                    .color(if *valid { theme.accent } else { theme.error })
                    .truncate(),
            )
    } else {
        let act = hooks.on_action.clone();
        button_base(
            FILES_WORKSPACE_ROOT_KEY,
            panel.workspace_label.clone(),
            theme,
        )
        .help(tr("folders.browse"))
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h(24.0)
        .px(6.0)
        .gap(5.0)
        .items_center()
        .radius(5.0)
        .on_press(move |s: &mut S, tx: &mut rune::Tx| {
            act(s, FilesAction::OpenFolderBrowser(None), tx)
        })
        .child(
            icon(&glyphs::FOLDER_OPEN, 13.0)
                .color(theme.muted)
                .a11y_hidden(),
        )
        .child(
            text(&panel.workspace_label)
                .font(theme.tree_header_font())
                .color(theme.ink)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .truncate(),
        )
    };

    let ed_new = hooks.edit.clone();
    let new_note_btn = IconButton::new(&ICON_FILE_PLUS)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label(tr("files.new_file"))
        .help(tr("files.new_file"))
        .on_press(move |s: &mut S, tx: &mut rune::Tx| {
            ed_new(s)
                .0
                .start_create_in_selection(CreateKind::MarkdownFile);
            tx.focus_when_shown(FILES_DIALOG_INPUT_KEY, false);
        })
        .build(kit)
        .key(FILES_NEW_NOTE_KEY);

    let git_hooks = hooks.clone();
    let gitignore_btn = IconButton::new(ignore_icon)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label(ignore_tip.clone())
        .help(ignore_tip)
        .pressed(show_gitignored)
        .on_press(move |s: &mut S, tx: &mut rune::Tx| {
            git_hooks.run_actions(s, tx, |p, ws| {
                p.toggle_gitignore_visibility(ws).into_iter().collect()
            });
        })
        .build(kit)
        .key(FILES_GITIGNORE_TOGGLE_KEY);

    let ed_nav = hooks.edit.clone();
    let is_drill = panel.nav_mode == FilesNavMode::DrillDown;
    let nav_tip = tr(if is_drill {
        "files.nav_tree"
    } else {
        "files.nav_drill_down"
    });
    let nav_mode_btn = IconButton::new(if is_drill {
        &ICON_TREE_MODE
    } else {
        &ICON_DRILL_MODE
    })
    .variant(IconButtonVariant::GhostMuted)
    .control_size(ControlSize::Small)
    .label(nav_tip.clone())
    .help(nav_tip)
    .pressed(is_drill)
    .on_press(move |s: &mut S| {
        let (p, ws) = ed_nav(s);
        p.toggle_nav_mode(ws);
    })
    .build(kit)
    .key(FILES_NAV_MODE_TOGGLE_KEY);

    let workspace_menu = build_workspace_menu(panel, config, kit, overlays, hooks);

    row()
        .key("files-toolbar")
        .w_full()
        .h(34.0)
        .px(10.0)
        .gap(6.0)
        .items_center()
        .justify_between()
        .child(root_entry)
        .child(
            row()
                .items_center()
                .gap(2.0)
                .child(nav_mode_btn)
                .child(new_note_btn)
                .child(gitignore_btn)
                .child(workspace_menu),
        )
}

/// Sticky scope bar pinned above the scrollable Files list showing the active
/// target directory, optional Drill-Down `‹ Up` control, and a directly visible
/// `[▦ Gallery]` button (#543).
pub(in crate::files_panel) fn build_scope_bar<S: 'static, E: EditHook<S>, A: ActionHook<S>>(
    panel: &FilesPanel,
    config: &FilesViewConfig,
    hooks: &PanelHooks<S, E, A>,
) -> El {
    let theme = config.theme;
    let target_dir = panel.target_gallery_dir();
    let target_rel = target_dir.as_ref().map(|p| p.as_str().to_owned());
    let target_name = target_dir.as_ref().map_or_else(
        || panel.workspace_label.clone(),
        |p| p.file_name().to_owned(),
    );
    let target_key = target_rel.as_deref().unwrap_or("");
    let gallery_active = config.gallery_active_folder.as_deref() == Some(target_key);

    let mut left = row().grow(1.0).min_w(0.0).items_center().gap(5.0);
    if panel.nav_mode == FilesNavMode::DrillDown && panel.focused_dir.is_some() {
        let ed_up = hooks.edit.clone();
        left = left
            .child(
                button_base(FILES_DRILL_UP_KEY, tr("files.nav_up"), theme)
                    .px(5.0)
                    .h(22.0)
                    .shrink_by(0.0)
                    .items_center()
                    .radius(4.0)
                    .hover_fill(theme.active_tab)
                    .on_press(move |s: &mut S| {
                        let (p, ws) = ed_up(s);
                        p.drill_up(ws);
                    })
                    .child(
                        text(format!("‹ {}", tr("files.nav_up")))
                            .font(theme.caption_strong)
                            .color(theme.ink)
                            .shrink_by(0.0)
                            .a11y_hidden(),
                    ),
            )
            .child(
                text(&target_name)
                    .key("files-scope-dir-label")
                    .font(theme.label_sm)
                    .color(theme.ink)
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0)
                    .help(target_rel.clone().unwrap_or_else(|| target_name.clone())),
            );
    } else {
        left = left
            .child(
                icon(&glyphs::FOLDER, 12.0)
                    .color(theme.muted)
                    .shrink_by(0.0)
                    .a11y_hidden(),
            )
            .child(
                text(&target_name)
                    .key("files-scope-dir-label")
                    .font(theme.caption_strong)
                    .color(theme.ink)
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0)
                    .help(target_rel.clone().unwrap_or_else(|| target_name.clone())),
            );
    }

    let gallery_a11y = tr_fmt!("files.open_folder_gallery_target", name => target_name);
    let act_gallery = hooks.on_action.clone();
    let gallery_btn = button_base(FILES_SIDEBAR_GALLERY_KEY, gallery_a11y.clone(), theme)
        .help(gallery_a11y)
        .checked(gallery_active)
        .h(22.0)
        .px(7.0)
        .gap(4.0)
        .shrink_by(0.0)
        .items_center()
        .radius(5.0)
        .fill(if gallery_active {
            theme.accent.alpha(if theme.dark { 0.22 } else { 0.14 })
        } else if theme.dark {
            theme.raised
        } else {
            theme.paper
        })
        .border(
            1.0,
            if gallery_active {
                theme.accent.alpha(0.45)
            } else {
                theme.rule.alpha(0.65)
            },
        )
        .hover_fill(if gallery_active {
            theme.accent.alpha(if theme.dark { 0.28 } else { 0.20 })
        } else {
            theme.active_tab
        })
        .on_press(move |s: &mut S, tx: &mut rune::Tx| {
            act_gallery(s, FilesAction::OpenFolderGallery(target_rel.clone()), tx);
        })
        .child(
            icon(&ICON_GALLERY_GRID, 11.5)
                .color(if gallery_active {
                    theme.accent
                } else {
                    theme.muted
                })
                .shrink_by(0.0)
                .a11y_hidden(),
        )
        .child(
            text(tr("folders.gallery"))
                .font(theme.caption_strong)
                .color(if gallery_active {
                    theme.accent
                } else {
                    theme.ink
                })
                .shrink_by(0.0)
                .a11y_hidden(),
        );

    row()
        .key("files-scope-bar")
        .w_full()
        .min_w(0.0)
        .h(30.0)
        .px(8.0)
        .gap(6.0)
        .shrink_by(0.0)
        .items_center()
        .justify_between()
        .fill(theme.sunken.alpha(0.62))
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.45))
        .child(left)
        .child(gallery_btn)
}

pub(in crate::files_panel) fn build_workspace_menu<S: 'static, E: EditHook<S>, A: ActionHook<S>>(
    panel: &FilesPanel,
    config: &FilesViewConfig,
    kit: &Kit,
    overlays: &mut Vec<El>,
    hooks: &PanelHooks<S, E, A>,
) -> El {
    let theme = config.theme;
    let menu_fill = theme.raised;
    let ed_trig = hooks.edit.clone();
    let trigger = IconButton::new(&ICON_ELLIPSIS)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label(tr("site_publish.workspace_actions"))
        .help(tr("site_publish.workspace_actions"))
        .expanded(panel.workspace_menu_open)
        .on_press(move |s: &mut S| {
            let p = ed_trig(s).0;
            p.context_menu = None;
            p.workspace_menu_open = !p.workspace_menu_open;
        })
        .build(kit);

    let ed_close = hooks.edit.clone();
    let mut menu = Menu::new(FILES_WORKSPACE_MENU_KEY)
        .label(tr("site_publish.workspace_actions"))
        .trigger(trigger)
        .open(panel.workspace_menu_open)
        .placement(Placement::BottomEnd)
        .min_width(210.0)
        .surface_fill(menu_fill)
        .on_close(move |s: &mut S| ed_close(s).0.workspace_menu_open = false);

    menu = append_create_items(menu, None, hooks);
    menu = append_workspace_plugin_items(menu, &config.plugins, None, hooks);

    let ed_collapse = hooks.edit.clone();
    let ed_refresh = hooks.edit.clone();
    menu = menu
        .separator()
        .item(
            MenuItem::new(tr("files.collapse_all")).on_select(move |s: &mut S| {
                let (p, ws) = ed_collapse(s);
                p.workspace_menu_open = false;
                p.collapse_all(ws);
            }),
        )
        .item(
            MenuItem::new(tr("files.refresh")).on_select(move |s: &mut S| {
                let (p, ws) = ed_refresh(s);
                p.workspace_menu_open = false;
                p.refresh(ws);
            }),
        )
        .item(hooks.action_item(
            tr("workspace_clean.menu_item"),
            FilesAction::CleanEmptyFolders,
        ));

    if let Some(selected) = panel.selected.clone() {
        let ed_move = hooks.edit.clone();
        menu = menu
            .separator()
            .item(MenuItem::new(tr("files.move_selected_to")).on_select_tx(
                move |s: &mut S, tx| {
                    let (p, ws) = ed_move(s);
                    p.workspace_menu_open = false;
                    p.start_move_dialog(selected.clone(), ws);
                    tx.focus_when_shown(FILES_MOVE_FILTER_KEY, false);
                },
            ));
    }

    menu.build(kit, overlays).w_full().grow(1.0).min_h(0.0)
}

pub(in crate::files_panel) fn build_tree_region<S: 'static, E: EditHook<S>, A: ActionHook<S>>(
    panel: &FilesPanel,
    config: &FilesViewConfig,
    kit: &Kit,
    overlays: &mut Vec<El>,
    read_panel: impl for<'a> Fn(&'a S) -> Option<&'a FilesPanel> + Clone + 'static,
    hooks: &PanelHooks<S, E, A>,
) -> El {
    let theme = config.theme;
    let row_count = panel.tree.rows().len();
    let selected_row_key = panel
        .selected
        .as_ref()
        .filter(|p| panel.tree.row_index(p).is_some())
        .map(row_key);

    let list_el = if panel.nav_mode == FilesNavMode::DrillDown {
        build_drill_down_list(panel, config, hooks)
    } else if row_count == 0 {
        col()
            .key("files-empty")
            .w_full()
            .min_w(0.0)
            .px(12.0)
            .py(18.0)
            .child(
                text(tr("files.open_file"))
                    .font(theme.detail)
                    .color(theme.muted)
                    .w_full()
                    .min_w(0.0)
                    .wrap_anywhere(),
            )
    } else {
        let read_key = read_panel.clone();
        let cfg = config.clone();
        let row_hooks = hooks.clone();
        col()
            .key(FILES_TREE_LIST_KEY)
            .w_full()
            .px(4.0)
            .py(4.0)
            .growth(GrowthSpec::default())
            .virtual_rows(
                row_count,
                ROW_HEIGHT,
                move |state: &S, index: usize| {
                    read_key(state)
                        .and_then(|p| p.tree.rows().get(index))
                        .map_or(Cow::Borrowed(""), |r| Cow::Borrowed(r.row_key.as_str()))
                },
                move |state: &S, index: usize| {
                    let Some(p) = read_panel(state) else {
                        return el().h(ROW_HEIGHT);
                    };
                    let Some(r) = p.tree.rows().get(index) else {
                        return el().h(ROW_HEIGHT);
                    };
                    build_tree_row(p, r, &cfg, &row_hooks)
                },
            )
            .virtual_rows_version(panel.tree.version())
            .reveal_selected(true)
            .virtual_selected_row(selected_row_key.as_deref())
    };

    let quick_access = build_quick_access_section(panel, config, hooks);

    let root_drop_state = panel
        .drag_destination
        .as_ref()
        .filter(|(target, _)| target.is_none())
        .map(|(_, valid)| *valid);

    let key_hooks = hooks.clone();
    let gesture = config.open_gesture;
    let ed_sec = hooks.edit.clone();
    let ed_hover = hooks.edit.clone();
    let drop_hooks = hooks.clone();
    let ed_ext_hover = hooks.edit.clone();
    let ext_drop_hooks = hooks.clone();

    let viewport = col()
        .key(FILES_TREE_SCROLL_KEY)
        .role("tree")
        .label(tr("panels.files"))
        .focusable(true)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .fill(match root_drop_state {
            Some(true) => theme.accent.alpha(0.08),
            Some(false) => theme.error.alpha(0.08),
            None => Color::TRANSPARENT,
        })
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_edge_fade(12.0)
        .on_key(move |state: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            let (consumed, actions, scroll_key, focus_key) = {
                let (p, ws) = (key_hooks.edit)(state);
                let (c, acts, sk) = p.handle_key(ev, gesture, ws);
                let fk = match p.dialog.as_ref() {
                    Some(FilesDialog::Create(_) | FilesDialog::Rename(_)) => {
                        Some(FILES_DIALOG_INPUT_KEY)
                    }
                    Some(FilesDialog::MoveToFolder(_)) => Some(FILES_MOVE_FILTER_KEY),
                    _ => None,
                };
                (c, acts, sk, fk)
            };
            if let Some(rk) = scroll_key {
                tx.scroll_into_view_in(FILES_TREE_SCROLL_KEY, rk);
            }
            if let Some(fk) = focus_key {
                tx.focus_when_shown(fk, false);
            }
            for action in actions {
                (key_hooks.on_action)(state, action, tx);
            }
            consumed
        })
        .on_secondary_press(move |s: &mut S, point, _tx| {
            ed_sec(s).0.open_root_context_menu(point);
        })
        .accepts_payload(|_s: &S, payload: &DragPayload| {
            payload.downcast_ref::<DraggedEntry>().is_some()
        })
        .on_payload_hover(move |s: &mut S, hover: &PayloadHover, tx| {
            let p = ed_hover(s).0;
            if hover.left() {
                if p.drag_destination
                    .as_ref()
                    .is_some_and(|(t, _)| t.is_none())
                {
                    p.drag_destination = None;
                }
                p.hover_expand = None;
                tx.cancel_wake(HOVER_EXPAND_WAKE_KEY);
            } else {
                let valid = hover
                    .downcast_ref::<DraggedEntry>()
                    .is_some_and(|e| move_plan(&e.path, None).is_ok());
                p.drag_destination = Some((None, valid));
            }
        })
        .on_payload_drop(move |s: &mut S, payload: &DragPayload, _pt, tx| {
            if let Some(dragged) = payload.downcast_ref::<DraggedEntry>().cloned() {
                drop_hooks.run_actions(s, tx, |p, ws| {
                    let target = if p.nav_mode == FilesNavMode::DrillDown {
                        p.focused_dir.clone()
                    } else {
                        None
                    };
                    p.move_entry(ws, &dragged.path, target.as_ref())
                });
            }
        })
        .on_drop_hover(move |s: &mut S, over: bool, _tx| {
            let p = ed_ext_hover(s).0;
            if over {
                let target = if p.nav_mode == FilesNavMode::DrillDown {
                    p.focused_dir.clone()
                } else {
                    None
                };
                p.drag_destination = Some((target, true));
            } else {
                p.drag_destination = None;
            }
        })
        .on_drop_files(move |s: &mut S, files: &[PathBuf], tx| {
            ext_drop_hooks.run_actions(s, tx, |p, ws| {
                let target = if p.nav_mode == FilesNavMode::DrillDown {
                    p.focused_dir.clone()
                } else {
                    None
                };
                p.import_external(ws, files, target.as_ref())
            });
        })
        .child(quick_access)
        .child(list_el)
        .scroll_bar(kit)
        .w_full()
        .grow(1.0)
        .min_h(0.0);

    build_context_menu(panel, config, kit, overlays, viewport, hooks)
}
