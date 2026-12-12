//! Quick-access section, drill-down list/rows, and recursive tree row builders.

#[allow(unused_imports)]
use super::super::{panel_ops::*, *};
#[allow(unused_imports)]
use super::{menus_dialogs::*, toolbar_tree::*, *};

pub(in crate::files_panel) fn build_quick_access_section<
    S: 'static,
    E: EditHook<S>,
    A: ActionHook<S>,
>(
    panel: &FilesPanel,
    config: &FilesViewConfig,
    hooks: &PanelHooks<S, E, A>,
) -> El {
    let theme = config.theme;
    // Keep a strict single source of truth: Recently Edited lives on the Empty
    // Workspace Stage and Quick Open, while the Files sidebar shows a dedicated
    // ★ Starred strip once the user pins favorite notes.
    if config.pinned_notes.is_empty() {
        return el().key("files-quick-access-empty");
    }

    let ed_toggle = hooks.edit.clone();
    let header_title = tr("files.starred_section");

    let mut section = col()
        .key("files-quick-access")
        .w_full()
        .min_w(0.0)
        .px(6.0)
        .pt(4.0)
        .pb(6.0)
        .gap(2.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.45))
        .child(
            button_base("files-quick-access-toggle", header_title.clone(), theme)
                .w_full()
                .h(22.0)
                .px(6.0)
                .gap(5.0)
                .items_center()
                .radius(4.0)
                .on_press(move |s: &mut S| {
                    ed_toggle(s).0.toggle_quick_access();
                })
                .child(
                    text(if panel.quick_access_collapsed {
                        "▸"
                    } else {
                        "▾"
                    })
                    .font(theme.micro)
                    .color(theme.muted)
                    .a11y_hidden(),
                )
                .child(
                    text(header_title)
                        .font(theme.caption_strong)
                        .color(theme.muted)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0)
                        .a11y_hidden(),
                ),
        );

    if panel.quick_access_collapsed {
        return section;
    }

    for (idx, rel) in config.pinned_notes.iter().enumerate() {
        let title = panel
            .cached_note_title(rel)
            .map(str::to_owned)
            .or_else(|| {
                config
                    .recent_notes
                    .iter()
                    .find(|(p, _)| p == rel)
                    .map(|(_, t)| t.clone())
            })
            .unwrap_or_else(|| {
                Path::new(rel)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(rel)
                    .to_owned()
            });
        let is_active = panel.active.as_ref().is_some_and(|a| a.as_str() == rel);
        let open_rel = rel.clone();
        let act_open = hooks.on_action.clone();
        section = section.child(
            button_base(format!("files-starred-{idx}"), title.clone(), theme)
                .help(rel.clone())
                .w_full()
                .min_w(0.0)
                .h(25.0)
                .px(6.0)
                .gap(5.0)
                .items_center()
                .radius(5.0)
                .fill(if is_active {
                    theme.active_tab
                } else {
                    Color::TRANSPARENT
                })
                .on_press(move |s: &mut S, tx: &mut rune::Tx| {
                    act_open(s, FilesAction::OpenFile(open_rel.clone()), tx);
                })
                .child(star_toggle_btn(
                    format!("files-starred-unpin-{idx}"),
                    rel.clone(),
                    true,
                    theme,
                    hooks,
                ))
                .child(
                    text(title)
                        .font(theme.tree_row_font(is_active))
                        .color(if is_active {
                            theme.ink
                        } else {
                            theme.ink.alpha(0.84)
                        })
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0)
                        .a11y_hidden(),
                ),
        );
    }

    section
}

pub(in crate::files_panel) fn build_drill_down_list<
    S: 'static,
    E: EditHook<S>,
    A: ActionHook<S>,
>(
    panel: &FilesPanel,
    config: &FilesViewConfig,
    hooks: &PanelHooks<S, E, A>,
) -> El {
    let theme = config.theme;
    let mut container = col()
        .key(FILES_TREE_LIST_KEY)
        .w_full()
        .min_w(0.0)
        .px(6.0)
        .py(4.0)
        .gap(2.0);

    // Sticky scope header when drilled into a subfolder.
    if let Some(dir) = panel.focused_dir.as_ref() {
        let ed_up = hooks.edit.clone();
        let act_gallery = hooks.on_action.clone();
        let dir_str = dir.as_str().to_owned();
        let dir_label = dir.file_name().to_owned();
        container = container.child(
            row()
                .key("files-drill-scope-header")
                .w_full()
                .min_w(0.0)
                .h(28.0)
                .px(4.0)
                .mb(4.0)
                .gap(6.0)
                .items_center()
                .radius(6.0)
                .fill(theme.sunken)
                .child(
                    button_base(FILES_DRILL_UP_KEY, tr("files.nav_up"), theme)
                        .px(6.0)
                        .h(22.0)
                        .items_center()
                        .radius(4.0)
                        .hover_fill(theme.active_tab)
                        .on_press(move |s: &mut S| {
                            let (p, ws) = ed_up(s);
                            p.drill_up(ws);
                        })
                        .child(
                            text(format!("← {}", tr("files.nav_up")))
                                .font(theme.caption_strong)
                                .color(theme.ink)
                                .a11y_hidden(),
                        ),
                )
                .child(
                    text(dir_label)
                        .font(theme.label_sm)
                        .color(theme.ink)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    button_base(
                        "files-drill-gallery",
                        tr("files.open_folder_gallery"),
                        theme,
                    )
                    .help(tr("files.open_folder_gallery"))
                    .size(22.0, 22.0)
                    .center()
                    .radius(4.0)
                    .hover_fill(theme.active_tab)
                    .on_press(move |s: &mut S, tx: &mut rune::Tx| {
                        act_gallery(s, FilesAction::OpenFolderBrowser(Some(dir_str.clone())), tx);
                    })
                    .child(
                        icon(&glyphs::FOLDER_OPEN, 12.0)
                            .color(theme.muted)
                            .a11y_hidden(),
                    ),
                ),
        );
    }

    if panel.scoped_entries.is_empty() {
        return container.child(
            col()
                .key("files-empty")
                .w_full()
                .min_w(0.0)
                .px(8.0)
                .py(18.0)
                .child(
                    text(tr("files.empty_folder_hint"))
                        .font(theme.detail)
                        .color(theme.muted)
                        .w_full()
                        .min_w(0.0)
                        .wrap_anywhere(),
                ),
        );
    }

    for entry in &panel.scoped_entries {
        container = container.child(build_drill_down_row(panel, entry, config, hooks));
    }
    container
}

pub(in crate::files_panel) fn build_drill_down_row<S: 'static, E: EditHook<S>, A: ActionHook<S>>(
    panel: &FilesPanel,
    entry: &TreeEntry,
    config: &FilesViewConfig,
    hooks: &PanelHooks<S, E, A>,
) -> El {
    let theme = config.theme;
    let path = entry.path.clone();
    let kind = entry.kind;
    let is_dir = kind == EntryKind::Directory;
    let rkey = row_key(&path);
    let vis = entry_row_visual(panel, &path, kind, false, None, 0.84, theme);

    let extracted_title = if kind == EntryKind::Markdown {
        panel
            .cached_note_title(path.as_str())
            .filter(|t| {
                let stem = Path::new(&entry.name)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&entry.name);
                !t.eq_ignore_ascii_case(stem)
            })
            .map(str::to_owned)
    } else {
        None
    };

    let mut label_col = col().grow(1.0).min_w(0.0).gap(1.0).child(
        text(extracted_title.as_deref().unwrap_or(&entry.name))
            .font(theme.tree_row_font(vis.highlighted))
            .color(vis.name_color)
            .truncate(),
    );
    if extracted_title.is_some() {
        label_col = label_col.child(
            text(&entry.name)
                .font(theme.micro)
                .color(theme.muted.alpha(0.82))
                .truncate(),
        );
    }

    let mut row_el = row()
        .key(rkey.clone())
        .role("treeitem")
        .label(entry.name.clone())
        .help(path.to_string())
        .w_full()
        .min_w(0.0)
        .min_h(28.0)
        .px(7.0)
        .py(4.0)
        .gap(6.0)
        .items_center()
        .radius(6.0)
        .cursor(Cursor::Pointer)
        .fill(vis.bg);
    if !vis.highlighted && !vis.is_selected {
        row_el = row_el.hover_fill(theme.hover);
    }

    row_el = row_el
        .child(
            icon(vis.entry_icon, 13.5)
                .color(vis.icon_color)
                .shrink_by(0.0)
                .a11y_hidden(),
        )
        .child(label_col);

    if vis.dirty {
        row_el = row_el.child(dirty_dot(theme));
    }
    if is_dir {
        row_el = row_el.child(
            text("›")
                .font(theme.ui)
                .color(theme.muted.alpha(0.7))
                .shrink_by(0.0)
                .a11y_hidden(),
        );
    } else if kind == EntryKind::Markdown {
        let rel = path.as_str().to_owned();
        let is_starred = config.pinned_notes.iter().any(|p| p == &rel);
        row_el = row_el.child(star_toggle_btn(
            format!("files-star-{rkey}"),
            rel,
            is_starred,
            theme,
            hooks,
        ));
    }

    let (ed_click, act_click, p_click) =
        (hooks.edit.clone(), hooks.on_action.clone(), path.clone());
    let (ed_dbl, act_dbl, p_dbl) = (hooks.edit.clone(), hooks.on_action.clone(), path.clone());
    let (ed_sec, p_sec, gesture) = (hooks.edit.clone(), path, config.open_gesture);

    row_el
        .on_press(move |s: &mut S, tx: &mut rune::Tx| {
            tx.focus(FILES_TREE_SCROLL_KEY, false);
            if is_dir {
                let (p, ws) = ed_click(s);
                p.drill_into(Some(p_click.clone()), ws);
            } else {
                let rel = p_click.as_str().to_owned();
                {
                    let (p, _) = ed_click(s);
                    p.select_path(&p_click);
                    p.close_menus();
                }
                match gesture {
                    FileOpenGesture::Preview => act_click(s, FilesAction::PreviewFile(rel), tx),
                    FileOpenGesture::SingleClick => act_click(s, FilesAction::OpenFile(rel), tx),
                    FileOpenGesture::DoubleClick => {}
                }
            }
        })
        .on_double_press(move |s: &mut S, tx: &mut rune::Tx| {
            if !is_dir {
                let rel = p_dbl.as_str().to_owned();
                let (p, _) = ed_dbl(s);
                p.select_path(&p_dbl);
                p.close_menus();
                act_dbl(s, FilesAction::OpenFile(rel), tx);
            }
        })
        .on_secondary_press(move |s: &mut S, point, _tx| {
            ed_sec(s).0.open_row_context_menu(&p_sec, point);
        })
}

pub(in crate::files_panel) fn build_tree_row<S: 'static, E: EditHook<S>, A: ActionHook<S>>(
    panel: &FilesPanel,
    row_data: &FilesTreeRow,
    config: &FilesViewConfig,
    hooks: &PanelHooks<S, E, A>,
) -> El {
    let theme = config.theme;
    let path = row_data.entry.path.clone();
    let kind = row_data.entry.kind;
    let is_dir = kind == EntryKind::Directory;
    let drop_target = if is_dir {
        Some(path.clone())
    } else {
        path.parent()
    };
    let drop_state = panel
        .drag_destination
        .as_ref()
        .filter(|(t, _)| *t == drop_target && is_dir)
        .map(|(_, valid)| *valid);
    let vis = entry_row_visual(
        panel,
        &path,
        kind,
        row_data.expanded,
        drop_state,
        0.76,
        theme,
    );
    let tooltip = match &vis.hidden {
        Some(reason) => format!("{path}\n{}", reason.tooltip()),
        None => path.to_string(),
    };

    let mut row_el = row()
        .role("treeitem")
        .label(row_data.entry.name.clone())
        .help(tooltip)
        .w_full()
        .h(ROW_HEIGHT)
        .pl(6.0 + row_data.depth as f32 * INDENT_STEP)
        .pr(8.0)
        .gap(5.0)
        .items_center()
        .radius(5.0)
        .cursor(Cursor::Pointer)
        .fill(vis.bg);

    if let Some(valid) = drop_state {
        row_el = row_el.border(1.0, if valid { theme.accent } else { theme.error });
    } else if !vis.highlighted && !vis.is_selected {
        row_el = row_el.hover_fill(theme.hover);
    }

    for level in 0..row_data.depth {
        let guide_x = 6.0 + level as f32 * INDENT_STEP + 8.0;
        row_el = row_el.child(
            el().key(format!("guide-{level}"))
                .pin(Some(guide_x), Some(0.0), None, Some(0.0))
                .w(1.0)
                .fill(theme.rule.alpha(0.5))
                .a11y_hidden(),
        );
    }

    let disclosure = if is_dir {
        let ed_disc = hooks.edit.clone();
        let disc_path = path.clone();
        let disc_label = tr_fmt!(
            if row_data.expanded {
                "folders.collapse_tree"
            } else {
                "folders.expand_tree"
            },
            name => row_data.entry.name.clone()
        );
        button_base("disclosure", disc_label, theme)
            .size(16.0, 16.0)
            .center()
            .radius(4.0)
            .on_press(move |s: &mut S, tx: &mut rune::Tx| {
                let (p, ws) = ed_disc(s);
                p.toggle_directory(&disc_path, ws);
                tx.focus(FILES_TREE_SCROLL_KEY, false);
            })
            .child(
                icon(&glyphs::CHEVRON_DOWN, 11.0)
                    .color(theme.muted)
                    .icon_rotation(if row_data.expanded { 0.0 } else { -FRAC_PI_2 })
                    .motion(Spring::SNAPPY)
                    .a11y_hidden(),
            )
    } else {
        el().size(16.0, 16.0).a11y_hidden()
    };

    row_el = row_el
        .child(disclosure)
        .child(
            icon(vis.entry_icon, 13.0)
                .color(vis.icon_color)
                .a11y_hidden(),
        )
        .child(
            text(&row_data.entry.name)
                .font(theme.tree_row_font(vis.highlighted))
                .color(vis.name_color)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .truncate(),
        );

    if vis.dirty {
        row_el = row_el.child(dirty_dot(theme));
    }
    if vis.hidden.is_some() {
        row_el = row_el.child(
            icon(&glyphs::EYE_OFF, 12.0)
                .key("site-hidden")
                .color(theme.muted)
                .a11y_hidden(),
        );
    }
    if kind == EntryKind::Markdown {
        let rel = path.as_str().to_owned();
        let is_starred = config.pinned_notes.iter().any(|p| p == &rel);
        row_el = row_el.child(star_toggle_btn(
            format!("files-star-{}", row_data.row_key),
            rel,
            is_starred,
            theme,
            hooks,
        ));
    }

    let gesture = config.open_gesture;
    let click_hooks = hooks.clone();
    let p_click = path.clone();
    let dbl_hooks = hooks.clone();
    let p_dbl = path.clone();
    let ed_sec = hooks.edit.clone();
    let p_sec = path.clone();
    let p_drag = path;
    let ed_drag_end = hooks.edit.clone();
    let target_hover = drop_target.clone();
    let ed_hover = hooks.edit.clone();
    let target_drop = drop_target.clone();
    let drop_hooks = hooks.clone();
    let target_ext_hover = drop_target.clone();
    let ed_ext_hover = hooks.edit.clone();
    let ext_drop_hooks = hooks.clone();

    row_el
        .on_press(move |s: &mut S, tx: &mut rune::Tx| {
            tx.focus(FILES_TREE_SCROLL_KEY, false);
            click_hooks.run_actions(s, tx, |p, ws| {
                p.click_row(&p_click, 1, gesture, ws).into_iter().collect()
            });
        })
        .on_double_press(move |s: &mut S, tx: &mut rune::Tx| {
            tx.focus(FILES_TREE_SCROLL_KEY, false);
            dbl_hooks.run_actions(s, tx, |p, ws| {
                p.click_row(&p_dbl, 2, gesture, ws).into_iter().collect()
            });
        })
        .on_secondary_press(move |s: &mut S, point, _tx| {
            ed_sec(s).0.open_row_context_menu(&p_sec, point);
        })
        .on_drag_payload(move |_s: &S| {
            Some(DragPayload::tagged(
                DRAG_ENTRY_TAG,
                DraggedEntry {
                    path: p_drag.clone(),
                    kind,
                },
            ))
        })
        .drag_preview_label(row_data.entry.name.clone())
        .on_payload_drag_end(move |s: &mut S, _outcome, tx| {
            let p = ed_drag_end(s).0;
            p.drag_destination = None;
            p.hover_expand = None;
            tx.cancel_wake(HOVER_EXPAND_WAKE_KEY);
        })
        .accepts_payload(|_s: &S, payload: &DragPayload| {
            payload.downcast_ref::<DraggedEntry>().is_some()
        })
        .on_payload_hover(move |s: &mut S, hover: &PayloadHover, tx| {
            let p = ed_hover(s).0;
            if hover.left() {
                if p.drag_destination
                    .as_ref()
                    .is_some_and(|(t, _)| *t == target_hover)
                {
                    p.drag_destination = None;
                }
                if let Some(dir) = &target_hover
                    && p.hover_expand.as_ref().is_some_and(|(d, _)| d == dir)
                {
                    p.hover_expand = None;
                    tx.cancel_wake(HOVER_EXPAND_WAKE_KEY);
                }
            } else {
                let valid = hover
                    .downcast_ref::<DraggedEntry>()
                    .is_some_and(|e| move_plan(&e.path, target_hover.as_ref()).is_ok());
                p.drag_destination = Some((target_hover.clone(), valid));
                if valid
                    && is_dir
                    && let Some(dir) = &target_hover
                    && !p.tree.is_expanded(dir)
                    && p.hover_expand.as_ref().is_none_or(|(d, _)| d != dir)
                {
                    let due = tx.clock() + HOVER_EXPAND_DELAY.as_secs_f64();
                    p.hover_expand = Some((dir.clone(), due));
                    tx.wake_at_key(HOVER_EXPAND_WAKE_KEY, due);
                }
            }
        })
        .on_payload_drop(move |s: &mut S, payload: &DragPayload, _pt, tx| {
            if let Some(dragged) = payload.downcast_ref::<DraggedEntry>().cloned() {
                drop_hooks.run_actions(s, tx, |p, ws| {
                    p.move_entry(ws, &dragged.path, target_drop.as_ref())
                });
            }
        })
        .on_drop_hover(move |s: &mut S, over: bool, _tx| {
            let p = ed_ext_hover(s).0;
            if over {
                p.drag_destination = Some((target_ext_hover.clone(), true));
            } else if p
                .drag_destination
                .as_ref()
                .is_some_and(|(t, _)| *t == target_ext_hover)
            {
                p.drag_destination = None;
            }
        })
        .on_drop_files(move |s: &mut S, files: &[PathBuf], tx| {
            ext_drop_hooks.run_actions(s, tx, |p, ws| {
                p.import_external(ws, files, drop_target.as_ref())
            });
        })
}
