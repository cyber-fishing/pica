//! Rune element builders, context menus, and modal dialogs for the Files panel.

#[allow(unused_imports)]
use super::{panel_ops::*, *};

// ── Rune view & overlays ─────────────────────────────────────────────────────

/// View configuration passed to [`view`].
#[derive(Clone, Debug)]
pub(crate) struct FilesViewConfig {
    /// Active workbench color/typography tokens.
    pub theme: WorkbenchTheme,
    /// Active official plugin enablement flags.
    pub plugins: PluginSettings,
    /// User file-open click gesture setting.
    pub open_gesture: FileOpenGesture,
    /// Persisted starred Markdown note relative paths for the active workspace.
    pub pinned_notes: Vec<String>,
    /// Up to 5 recently edited workspace Markdown notes `(rel_path, title)`.
    pub recent_notes: Vec<(String, String)>,
}

pub(super) trait EditHook<S>:
    for<'a> Fn(&'a mut S) -> (&'a mut FilesPanel, &'a mut WorkspaceSession) + Clone + 'static
{
}
impl<S, F> EditHook<S> for F where
    F: for<'a> Fn(&'a mut S) -> (&'a mut FilesPanel, &'a mut WorkspaceSession) + Clone + 'static
{
}

pub(super) trait ActionHook<S>: Fn(&mut S, FilesAction, &mut Tx) + Clone + 'static {}
impl<S, F> ActionHook<S> for F where F: Fn(&mut S, FilesAction, &mut Tx) + Clone + 'static {}

pub(super) struct PanelHooks<S, E, A> {
    edit: E,
    on_action: A,
    _state: PhantomData<fn(&mut S)>,
}

impl<S, E: Clone, A: Clone> Clone for PanelHooks<S, E, A> {
    fn clone(&self) -> Self {
        Self {
            edit: self.edit.clone(),
            on_action: self.on_action.clone(),
            _state: PhantomData,
        }
    }
}

impl<S: 'static, E: EditHook<S>, A: ActionHook<S>> PanelHooks<S, E, A> {
    fn new(edit: E, on_action: A) -> Self {
        Self {
            edit,
            on_action,
            _state: PhantomData,
        }
    }

    fn run_actions(
        &self,
        state: &mut S,
        tx: &mut Tx,
        mutate: impl FnOnce(&mut FilesPanel, &mut WorkspaceSession) -> Vec<FilesAction>,
    ) {
        let actions = {
            let (p, ws) = (self.edit)(state);
            mutate(p, ws)
        };
        for action in actions {
            (self.on_action)(state, action, tx);
        }
    }

    fn close_dialog_cb(&self) -> impl Fn(&mut S) + Clone + 'static {
        let edit = self.edit.clone();
        move |s: &mut S| edit(s).0.close_dialog()
    }

    fn action_item(&self, label: String, action: FilesAction) -> MenuItem {
        let hooks = self.clone();
        MenuItem::new(label).on_select_tx(move |s: &mut S, tx| {
            (hooks.edit)(s).0.close_menus();
            (hooks.on_action)(s, action.clone(), tx);
        })
    }

    fn dialog_input(
        &self,
        panel: &FilesPanel,
        theme: WorkbenchTheme,
        key: &'static str,
        mode: InputMode,
        placeholder: String,
        on_change: fn(&mut FilesPanel, &WorkspaceSession),
    ) -> El {
        let ed_in = self.edit.clone();
        let ed_chg = self.edit.clone();
        text_input(&panel.dialog_input, theme.ui)
            .key(key)
            .single_line()
            .input_mode(mode)
            .placeholder(placeholder, theme.muted)
            .color(theme.ink)
            .caret(theme.accent, theme.selection)
            .autofocus()
            .w_full()
            .px(10.0)
            .py(8.0)
            .radius(6.0)
            .fill(theme.paper)
            .border(1.0, focus_color(theme))
            .on_edit(move |s: &mut S| &mut ed_in(s).0.dialog_input)
            .on_input_change(move |s: &mut S, _tx| {
                let (p, ws) = ed_chg(s);
                on_change(p, ws);
            })
    }

    fn dialog_footer(
        &self,
        kit: &Kit,
        confirm_label: String,
        variant: ButtonVariant,
        disabled: bool,
        on_confirm: fn(&mut FilesPanel, &mut WorkspaceSession) -> Vec<FilesAction>,
    ) -> El {
        let hooks = self.clone();
        row()
            .gap(8.0)
            .child(
                Button::new(tr("files.cancel"))
                    .variant(ButtonVariant::Neutral)
                    .on_press::<S>(self.close_dialog_cb())
                    .build(kit),
            )
            .child(
                Button::new(confirm_label)
                    .variant(variant)
                    .disabled(disabled)
                    .on_press_tx(move |s: &mut S, tx| hooks.run_actions(s, tx, on_confirm))
                    .build(kit),
            )
    }
}

pub(super) fn error_banner(
    key: &'static str,
    message: impl Into<String>,
    theme: WorkbenchTheme,
) -> El {
    col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(6.0)
        .fill(theme.error.alpha(if theme.dark { 0.15 } else { 0.09 }))
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.error.alpha(0.32))
        .child(
            text(message)
                .font(theme.detail)
                .color(theme.error)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        )
}

/// Renders the complete Rune-native Files sidebar panel: toolbar, error
/// banners, virtualized `El::virtual_rows` tree, frosted context menu,
/// Workspace Actions menu, and modal dialogs.
pub(crate) fn view<S: 'static>(
    panel: &FilesPanel,
    config: FilesViewConfig,
    overlays: &mut Vec<El>,
    read_panel: impl for<'a> Fn(&'a S) -> Option<&'a FilesPanel> + Clone + 'static,
    edit: impl for<'a> Fn(&'a mut S) -> (&'a mut FilesPanel, &'a mut WorkspaceSession) + Clone + 'static,
    on_action: impl Fn(&mut S, FilesAction, &mut Tx) + Clone + 'static,
) -> El {
    let theme = config.theme;
    let kit = theme.kit();
    let hooks = PanelHooks::new(edit, on_action);
    let toolbar = build_toolbar(panel, &config, &kit, overlays, &hooks);
    let tree_region = build_tree_region(panel, &config, &kit, overlays, read_panel, &hooks);
    build_active_dialog(panel, &config, &kit, overlays, &hooks);

    let mut root = col()
        .key(FILES_PANEL_KEY)
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(toolbar);
    if let Some(site_err) = panel.site_config_error() {
        root = root.child(error_banner(FILES_SITE_CONFIG_ERROR_KEY, site_err, theme));
    }
    if let Some(err) = panel.error() {
        root = root.child(error_banner(FILES_ERROR_BANNER_KEY, err, theme));
    }
    root.child(tree_region)
}

pub(super) fn build_toolbar<S: 'static, E: EditHook<S>, A: ActionHook<S>>(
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
        let label = i18n_text(
            if *valid {
                "workbench.drop_into"
            } else {
                "workbench.invalid_drop"
            },
            &[("path".to_owned(), target_str.clone())],
            &target_str,
        );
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
        row()
            .key(FILES_WORKSPACE_ROOT_KEY)
            .role("button")
            .label(panel.workspace_label.clone())
            .help(tr("folders.browse"))
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .h(24.0)
            .px(6.0)
            .gap(5.0)
            .items_center()
            .radius(5.0)
            .cursor(Cursor::Pointer)
            .hover_fill(theme.hover)
            .on_press_tx(move |s: &mut S, tx| act(s, FilesAction::OpenFolderBrowser(None), tx))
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
        .on_press_tx(move |s: &mut S, tx| {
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
        .on_press_tx(move |s: &mut S, tx| {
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

pub(super) fn build_workspace_menu<S: 'static, E: EditHook<S>, A: ActionHook<S>>(
    panel: &FilesPanel,
    config: &FilesViewConfig,
    kit: &Kit,
    overlays: &mut Vec<El>,
    hooks: &PanelHooks<S, E, A>,
) -> El {
    let theme = config.theme;
    let frosted_fill = theme.raised.alpha(if theme.dark { 0.90 } else { 0.94 });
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
        .backdrop_blur(14.0)
        .surface_fill(frosted_fill)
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

pub(super) fn build_tree_region<S: 'static, E: EditHook<S>, A: ActionHook<S>>(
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

pub(super) fn build_quick_access_section<S: 'static, E: EditHook<S>, A: ActionHook<S>>(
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
            row()
                .key("files-quick-access-toggle")
                .role("button")
                .label(header_title.clone())
                .focusable(true)
                .w_full()
                .h(22.0)
                .px(6.0)
                .gap(5.0)
                .items_center()
                .radius(4.0)
                .cursor(Cursor::Pointer)
                .hover_fill(theme.hover)
                .on_press(move |s: &mut S| {
                    ed_toggle(s).0.toggle_quick_access();
                })
                .child(
                    text(if panel.quick_access_collapsed {
                        "▸"
                    } else {
                        "▾"
                    })
                    .font(rune::TextStyle::new(10.0, 500.0).lh(12.0))
                    .color(theme.muted)
                    .a11y_hidden(),
                )
                .child(
                    text(header_title)
                        .font(rune::TextStyle::new(11.0, 600.0).lh(14.0))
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
        let star_rel = rel.clone();
        let act_open = hooks.on_action.clone();
        let act_star = hooks.on_action.clone();
        section = section.child(
            row()
                .key(format!("files-starred-{idx}"))
                .role("button")
                .label(title.clone())
                .help(rel.clone())
                .focusable(true)
                .w_full()
                .min_w(0.0)
                .h(25.0)
                .px(6.0)
                .gap(5.0)
                .items_center()
                .radius(5.0)
                .cursor(Cursor::Pointer)
                .fill(if is_active {
                    theme.active_tab
                } else {
                    Color::TRANSPARENT
                })
                .hover_fill(theme.hover)
                .on_press_tx(move |s: &mut S, tx| {
                    act_open(s, FilesAction::OpenFile(open_rel.clone()), tx);
                })
                .child(
                    row()
                        .key(format!("files-starred-unpin-{idx}"))
                        .role("button")
                        .label(tr("files.unstar_note"))
                        .size(16.0, 16.0)
                        .center()
                        .radius(3.0)
                        .cursor(Cursor::Pointer)
                        .on_press_tx(move |s: &mut S, tx| {
                            act_star(s, FilesAction::ToggleStar(star_rel.clone()), tx);
                        })
                        .child(
                            text("★")
                                .font(rune::TextStyle::new(11.0, 500.0).lh(14.0))
                                .color(theme.accent)
                                .a11y_hidden(),
                        ),
                )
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

pub(super) fn build_drill_down_list<S: 'static, E: EditHook<S>, A: ActionHook<S>>(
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
                    row()
                        .key(FILES_DRILL_UP_KEY)
                        .role("button")
                        .label(tr("files.nav_up"))
                        .focusable(true)
                        .px(6.0)
                        .h(22.0)
                        .items_center()
                        .radius(4.0)
                        .cursor(Cursor::Pointer)
                        .hover_fill(theme.active_tab)
                        .on_press(move |s: &mut S| {
                            let (p, ws) = ed_up(s);
                            p.drill_up(ws);
                        })
                        .child(
                            text(format!("← {}", tr("files.nav_up")))
                                .font(rune::TextStyle::new(11.5, 540.0).lh(14.0))
                                .color(theme.ink)
                                .a11y_hidden(),
                        ),
                )
                .child(
                    text(dir_label)
                        .font(rune::TextStyle::new(12.0, 600.0).lh(16.0))
                        .color(theme.ink)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    row()
                        .key("files-drill-gallery")
                        .role("button")
                        .label(tr("files.open_folder_gallery"))
                        .help(tr("files.open_folder_gallery"))
                        .focusable(true)
                        .size(22.0, 22.0)
                        .center()
                        .radius(4.0)
                        .cursor(Cursor::Pointer)
                        .hover_fill(theme.active_tab)
                        .on_press_tx(move |s: &mut S, tx| {
                            act_gallery(
                                s,
                                FilesAction::OpenFolderBrowser(Some(dir_str.clone())),
                                tx,
                            );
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

pub(super) fn build_drill_down_row<S: 'static, E: EditHook<S>, A: ActionHook<S>>(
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
    let dirty = panel.dirty_paths.contains(&path);
    let hidden = panel.site_reason(&path);
    let is_active = panel.active.as_ref() == Some(&path);
    let is_selected = panel.selected.as_ref() == Some(&path);
    let highlighted = is_active || (panel.active.is_none() && is_selected);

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

    let bg = if highlighted {
        theme.active_tab
    } else if is_selected {
        theme.hover
    } else {
        Color::TRANSPARENT
    };
    let name_color = if kind == EntryKind::Other || hidden.is_some() {
        theme.muted.alpha(0.85)
    } else if highlighted {
        theme.ink
    } else {
        theme.ink.alpha(0.84)
    };

    let entry_icon = match kind {
        EntryKind::Directory => &glyphs::FOLDER,
        EntryKind::Markdown => &glyphs::FILE_TEXT,
        EntryKind::Pdf | EntryKind::Other => &glyphs::FILE,
    };

    let label_col = if let Some(title) = extracted_title {
        col()
            .grow(1.0)
            .min_w(0.0)
            .gap(1.0)
            .child(
                text(title)
                    .font(theme.tree_row_font(highlighted))
                    .color(name_color)
                    .truncate(),
            )
            .child(
                text(&entry.name)
                    .font(rune::TextStyle::new(10.5, 400.0).lh(13.0))
                    .color(theme.muted.alpha(0.82))
                    .truncate(),
            )
    } else {
        col().grow(1.0).min_w(0.0).child(
            text(&entry.name)
                .font(theme.tree_row_font(highlighted))
                .color(name_color)
                .truncate(),
        )
    };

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
        .fill(bg);
    if !highlighted && !is_selected {
        row_el = row_el.hover_fill(theme.hover);
    }

    row_el = row_el
        .child(
            icon(entry_icon, 13.5)
                .color(if highlighted || is_dir {
                    if highlighted {
                        theme.accent
                    } else {
                        theme.muted
                    }
                } else {
                    theme.muted.alpha(0.85)
                })
                .shrink_by(0.0)
                .a11y_hidden(),
        )
        .child(label_col);

    if dirty {
        row_el = row_el.child(
            el().key("dirty-dot")
                .size(6.0, 6.0)
                .radius(3.0)
                .fill(theme.accent)
                .shrink_by(0.0)
                .a11y_hidden(),
        );
    }

    if is_dir {
        row_el = row_el.child(
            text("›")
                .font(rune::TextStyle::new(13.0, 500.0).lh(14.0))
                .color(theme.muted.alpha(0.7))
                .shrink_by(0.0)
                .a11y_hidden(),
        );
    } else if kind == EntryKind::Markdown {
        let rel = path.as_str().to_owned();
        let is_starred = config.pinned_notes.iter().any(|p| p == &rel);
        let act_star = hooks.on_action.clone();
        row_el = row_el.child(
            row()
                .key(format!("files-star-{rkey}"))
                .role("button")
                .label(tr(if is_starred {
                    "files.unstar_note"
                } else {
                    "files.star_note"
                }))
                .size(18.0, 18.0)
                .center()
                .radius(4.0)
                .cursor(Cursor::Pointer)
                .shrink_by(0.0)
                .hover_fill(theme.hover)
                .on_press_tx(move |s: &mut S, tx| {
                    act_star(s, FilesAction::ToggleStar(rel.clone()), tx);
                })
                .child(
                    text(if is_starred { "★" } else { "☆" })
                        .font(rune::TextStyle::new(11.0, 500.0).lh(14.0))
                        .color(if is_starred {
                            theme.accent
                        } else {
                            theme.muted.alpha(0.55)
                        })
                        .a11y_hidden(),
                ),
        );
    }

    let ed_click = hooks.edit.clone();
    let act_click = hooks.on_action.clone();
    let p_click = path.clone();
    let gesture = config.open_gesture;
    let ed_dbl = hooks.edit.clone();
    let act_dbl = hooks.on_action.clone();
    let p_dbl = path.clone();
    let ed_sec = hooks.edit.clone();
    let p_sec = path;

    row_el
        .on_press_tx(move |s: &mut S, tx| {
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
                    FileOpenGesture::Preview => {
                        act_click(s, FilesAction::PreviewFile(rel), tx);
                    }
                    FileOpenGesture::SingleClick => {
                        act_click(s, FilesAction::OpenFile(rel), tx);
                    }
                    FileOpenGesture::DoubleClick => {}
                }
            }
        })
        .on_double_press_tx(move |s: &mut S, tx| {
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

pub(super) fn build_tree_row<S: 'static, E: EditHook<S>, A: ActionHook<S>>(
    panel: &FilesPanel,
    row_data: &FilesTreeRow,
    config: &FilesViewConfig,
    hooks: &PanelHooks<S, E, A>,
) -> El {
    let theme = config.theme;
    let path = row_data.entry.path.clone();
    let kind = row_data.entry.kind;
    let is_dir = kind == EntryKind::Directory;
    let dirty = panel.dirty_paths.contains(&path);
    let hidden = panel.site_reason(&path);
    let is_active = panel.active.as_ref() == Some(&path);
    let is_selected = panel.selected.as_ref() == Some(&path);
    let highlighted = is_active || (panel.active.is_none() && is_selected);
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

    let bg = match drop_state {
        Some(true) => theme.accent.alpha(0.16),
        Some(false) => theme.error.alpha(0.14),
        None if highlighted => theme.active_tab,
        None if is_selected => theme.hover,
        None => Color::TRANSPARENT,
    };
    let name_color = if kind == EntryKind::Other || hidden.is_some() {
        theme.muted.alpha(0.85)
    } else if highlighted {
        theme.ink
    } else {
        theme.ink.alpha(0.76)
    };
    let tooltip = match hidden {
        Some(reason) => format!("{path}\n{}", reason.tooltip()),
        None => path.to_string(),
    };
    let entry_icon = match (kind, row_data.expanded) {
        (EntryKind::Directory, true) => &glyphs::FOLDER_OPEN,
        (EntryKind::Directory, false) => &glyphs::FOLDER,
        (EntryKind::Markdown, _) => &glyphs::FILE_TEXT,
        (EntryKind::Pdf | EntryKind::Other, _) => &glyphs::FILE,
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
        .fill(bg);

    if let Some(valid) = drop_state {
        row_el = row_el.border(1.0, if valid { theme.accent } else { theme.error });
    } else if !highlighted && !is_selected {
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
        let disc_label = i18n_text(
            if row_data.expanded {
                "folders.collapse_tree"
            } else {
                "folders.expand_tree"
            },
            &[("name".to_owned(), row_data.entry.name.clone())],
            &row_data.entry.name,
        );
        el().key("disclosure")
            .role("button")
            .label(disc_label)
            .size(16.0, 16.0)
            .center()
            .radius(4.0)
            .hover_fill(theme.hover)
            .on_press_tx(move |s: &mut S, tx| {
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
            icon(entry_icon, 13.0)
                .color(if highlighted {
                    theme.accent
                } else {
                    theme.muted
                })
                .a11y_hidden(),
        )
        .child(
            text(&row_data.entry.name)
                .font(theme.tree_row_font(highlighted))
                .color(name_color)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .truncate(),
        );

    if dirty {
        row_el = row_el.child(
            el().key("dirty-dot")
                .size(6.0, 6.0)
                .radius(3.0)
                .fill(theme.accent)
                .a11y_hidden(),
        );
    }
    if hidden.is_some() {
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
        let act_star = hooks.on_action.clone();
        row_el = row_el.child(
            row()
                .key(format!("files-star-{}", row_data.row_key))
                .role("button")
                .label(tr(if is_starred {
                    "files.unstar_note"
                } else {
                    "files.star_note"
                }))
                .size(18.0, 18.0)
                .center()
                .radius(4.0)
                .cursor(Cursor::Pointer)
                .hover_fill(theme.hover)
                .on_press_tx(move |s: &mut S, tx| {
                    act_star(s, FilesAction::ToggleStar(rel.clone()), tx);
                })
                .child(
                    text(if is_starred { "★" } else { "☆" })
                        .font(rune::TextStyle::new(11.0, 500.0).lh(14.0))
                        .color(if is_starred {
                            theme.accent
                        } else {
                            theme.muted.alpha(0.55)
                        })
                        .a11y_hidden(),
                ),
        );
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
        .on_press_tx(move |s: &mut S, tx| {
            tx.focus(FILES_TREE_SCROLL_KEY, false);
            click_hooks.run_actions(s, tx, |p, ws| {
                p.click_row(&p_click, 1, gesture, ws).into_iter().collect()
            });
        })
        .on_double_press_tx(move |s: &mut S, tx| {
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

pub(super) fn build_context_menu<S: 'static, E: EditHook<S>, A: ActionHook<S>>(
    panel: &FilesPanel,
    config: &FilesViewConfig,
    kit: &Kit,
    overlays: &mut Vec<El>,
    trigger: El,
    hooks: &PanelHooks<S, E, A>,
) -> El {
    let theme = config.theme;
    let frosted_fill = theme.raised.alpha(if theme.dark { 0.90 } else { 0.94 });
    let ctx = panel.context_menu.clone();
    let point = ctx.as_ref().map(|m| m.point);
    let directory = ctx.as_ref().and_then(|m| m.directory.clone());

    let ed_close = hooks.edit.clone();
    let mut menu = context_menu(FILES_CONTEXT_MENU_KEY, trigger, point)
        .label(tr("panels.files"))
        .min_width(220.0)
        .backdrop_blur(14.0)
        .surface_fill(frosted_fill)
        .on_close(move |s: &mut S| ed_close(s).0.context_menu = None);

    menu = append_create_items(menu, directory.clone(), hooks);

    if let Some(ctx) = ctx
        && let Some(entry) = ctx.entry
    {
        let entry_kind = ctx.entry_kind;
        let entry_str = entry.as_str().to_owned();
        if entry_kind != Some(EntryKind::Directory) {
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
                                    .map_err(|e| {
                                        path_error("files.reveal_failed", "show", &p_reveal, &e)
                                    })
                                    .and_then(|real| {
                                        tx.reveal_path(&real).map_err(|e| {
                                            path_error("files.reveal_failed", "show", &p_reveal, &e)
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
        menu = append_workspace_plugin_items(menu, &config.plugins, None, hooks);
    }

    menu.build(kit, overlays).w_full().grow(1.0).min_h(0.0)
}

pub(super) fn append_create_items<S: 'static, E: EditHook<S>, A: ActionHook<S>>(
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

pub(super) fn append_workspace_plugin_items<S: 'static, E: EditHook<S>, A: ActionHook<S>>(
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

pub(super) fn build_active_dialog<S: 'static, E: EditHook<S>, A: ActionHook<S>>(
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
            let title = i18n_text(
                "files.new_kind",
                &[("kind".to_owned(), noun.clone())],
                &format!("New {noun}"),
            );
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
                body = body.child(
                    text(err)
                        .font(theme.detail)
                        .color(theme.error)
                        .w_full()
                        .min_w(0.0)
                        .wrap_anywhere(),
                );
            }

            Dialog::new(
                "files-create-dialog",
                crate::text_bounds::soft_break_unbreakable(&title),
            )
            .open(true)
            .fit()
            .width(440.0)
            .description(crate::text_bounds::soft_break_unbreakable(&target))
            .body_padded(true)
            .close_label(tr("files.cancel"))
            .child(body)
            .footer(hooks.dialog_footer(
                kit,
                tr("files.create"),
                ButtonVariant::Submit,
                state.error.is_some(),
                FilesPanel::confirm_create,
            ))
            .on_close::<S>(hooks.close_dialog_cb())
            .build(kit, overlays);
        }

        FilesDialog::Rename(state) => {
            let name = state.from.file_name().to_owned();
            let title = i18n_text(
                "files.rename_named",
                &[("name".to_owned(), name.clone())],
                &format!("Rename {name}"),
            );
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
                let approved = state.extension_approved.is_some();
                body = body.child(
                    row()
                        .key("files-rename-warning")
                        .w_full()
                        .min_w(0.0)
                        .px(8.0)
                        .py(6.0)
                        .gap(6.0)
                        .radius(6.0)
                        .fill(theme.warning.alpha(if approved { 0.22 } else { 0.12 }))
                        .border(1.0, theme.warning.alpha(0.45))
                        .clip_rounded(6.0)
                        .child(
                            icon(&glyphs::WARNING, 14.0)
                                .color(theme.warning)
                                .a11y_hidden(),
                        )
                        .child(
                            text(warn)
                                .font(theme.detail)
                                .color(theme.warning)
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0)
                                .wrap_anywhere(),
                        ),
                );
            }
            if let Some(err) = state.error.as_deref() {
                body = body.child(
                    text(err)
                        .font(theme.detail)
                        .color(theme.error)
                        .w_full()
                        .min_w(0.0)
                        .wrap_anywhere(),
                );
            }

            Dialog::new(
                "files-rename-dialog",
                crate::text_bounds::soft_break_unbreakable(&title),
            )
            .open(true)
            .fit()
            .width(440.0)
            .description(crate::text_bounds::soft_break_unbreakable(
                &state.from.to_string(),
            ))
            .body_padded(true)
            .close_label(tr("files.cancel"))
            .child(body)
            .footer(hooks.dialog_footer(
                kit,
                tr("files.confirm"),
                if state.extension_approved.is_some() {
                    ButtonVariant::Warning
                } else {
                    ButtonVariant::Submit
                },
                state.error.is_some(),
                FilesPanel::confirm_rename,
            ))
            .on_close::<S>(hooks.close_dialog_cb())
            .build(kit, overlays);
        }

        FilesDialog::IncompleteRename(state) => {
            let summary = skipped_summary(&state.skipped);
            let message = i18n_text(
                "files.rename_incomplete_message",
                &[("files".to_owned(), summary.clone())],
                &format!("Links in these files cannot be updated:\n{summary}"),
            );
            Dialog::new(
                "files-incomplete-rename-dialog",
                tr("files.rename_incomplete_title"),
            )
            .open(true)
            .fit()
            .width(460.0)
            .body_padded(true)
            .close_label(tr("files.cancel"))
            .child(
                text(message)
                    .font(theme.detail)
                    .color(theme.ink)
                    .wrap_anywhere(),
            )
            .footer(hooks.dialog_footer(
                kit,
                tr("files.rename_incomplete_confirm"),
                ButtonVariant::Warning,
                false,
                FilesPanel::confirm_incomplete_rename,
            ))
            .on_close::<S>(hooks.close_dialog_cb())
            .build(kit, overlays);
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
                        .on_double_press_tx(move |s: &mut S, tx| {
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
                .child(list);

            if let Some(err) = state.error.as_deref() {
                body = body.child(
                    text(err)
                        .font(theme.detail)
                        .color(theme.error)
                        .w_full()
                        .min_w(0.0)
                        .wrap_anywhere(),
                );
            }

            let can_confirm = state
                .filtered
                .get(state.selected)
                .and_then(|&idx| state.options.get(idx))
                .is_some_and(|opt| opt.refusal.is_none());

            Dialog::new("files-move-dialog", tr("files.move_to_folder"))
                .open(true)
                .fit()
                .width(460.0)
                .description(crate::text_bounds::soft_break_unbreakable(
                    &state.from.to_string(),
                ))
                .body_padded(true)
                .close_label(tr("files.cancel"))
                .child(body)
                .footer(hooks.dialog_footer(
                    kit,
                    tr("files.confirm"),
                    ButtonVariant::Submit,
                    !can_confirm,
                    FilesPanel::confirm_move_dialog,
                ))
                .on_close::<S>(hooks.close_dialog_cb())
                .build(kit, overlays);
        }

        FilesDialog::Delete(state) => {
            let name = state.path.file_name().to_owned();
            let title = i18n_text(
                "files.delete_named",
                &[("name".to_owned(), name.clone())],
                &format!("Move {name} to Trash?"),
            );
            let message = i18n_text(
                "files.delete_confirm",
                &[("path".to_owned(), state.path.to_string())],
                &format!("Move {} to the system trash?", state.path),
            );
            Dialog::new(
                "files-delete-dialog",
                crate::text_bounds::soft_break_unbreakable(&title),
            )
            .open(true)
            .fit()
            .width(440.0)
            .body_padded(true)
            .close_label(tr("files.cancel"))
            .child(
                text(message)
                    .font(theme.detail)
                    .color(theme.ink)
                    .w_full()
                    .min_w(0.0)
                    .wrap_anywhere(),
            )
            .footer(hooks.dialog_footer(
                kit,
                tr("files.delete"),
                ButtonVariant::Danger,
                false,
                FilesPanel::confirm_delete,
            ))
            .on_close::<S>(hooks.close_dialog_cb())
            .build(kit, overlays);
        }
    }
}
