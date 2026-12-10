//! Multi-pane dock surface rendering, location bars, and conflict/backup cards.

#[allow(unused_imports)]
use super::{modals::*, overlays::*, *};

/// Renders the active main-pane surface — using `rune_kit::Dock` when multiple
/// split panes are open, or a direct surface when single-pane.
pub(crate) fn main_surface_view(
    state: &WorkbenchState,
    window_view: &WindowView<'_>,
    cx: &mut Cx<WorkbenchState>,
    window_key: &str,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) -> El {
    let window = window_view.window;
    if super::style_studio_sidebar_visible(window)
        && (window.style_studio_show_sample_doc || window.pane.tabs().active().is_none())
    {
        let k_lens = window_key.to_owned();
        let lens: crate::settings::PanelLens<WorkbenchState> = Rc::new(move |s| {
            &mut s
                .windows
                .get_mut(&k_lens)
                .unwrap_or_else(|| unreachable!("window exists"))
                .settings_panel
        });
        let applied = window.settings_panel.applied_settings();
        let stage_w = (window.sub.viewport_width
            - 42.0
            - if window.sub.sidebar_collapsed && !window.search_open {
                0.0
            } else {
                window.sub.sidebar_width
            }
            - super::STYLE_STUDIO_SIDEBAR_WIDTH)
            .max(360.0);
        let (pad_x, outer_max_w, _) =
            crate::view::compute_page_column_geometry(stage_w, &applied.typography);
        let showcase = crate::style_customizer::live_full_document_showcase(
            &window.settings_panel,
            theme,
            Some(&state.app.islands.math),
            window.display_scale,
            lens,
        );
        let scroll_stage = col()
            .key("style-studio-main-stage-scroll")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .fill(theme.paper)
            .scroll(rune::ScrollSpec::default())
            .child(
                col()
                    .w_full()
                    .max_w(outer_max_w)
                    .self_center()
                    .px(pad_x)
                    .py(28.0)
                    .child(showcase),
            );
        let kit = theme.kit();
        return rune_kit::scroll_bar(
            &kit,
            "style-studio-main-stage-scroll",
            "style-studio-main-stage-scrollbar",
            scroll_stage,
        )
        .w_full()
        .grow(1.0)
        .min_h(0.0);
    }
    if window.settings_panel.is_open() {
        let backup_card = build_backup_settings_card(window_view, window_key, theme);
        return crate::settings_host::panel_view_with_backup(
            window_view,
            cx,
            window_key,
            backup_card,
        );
    }

    if window.sub.dock.pane_count() > 1 {
        let kit = theme.kit();
        let pane_slots = window.sub.dock.pane_order();
        let mut rendered: std::collections::BTreeMap<crate::dock::PaneSlotId, El> =
            std::collections::BTreeMap::new();
        for slot in pane_slots {
            let pane_el =
                render_dock_pane(state, window_view, cx, window_key, slot, theme, overlays);
            rendered.insert(slot, pane_el);
        }
        let cells = std::cell::RefCell::new(rendered);
        let k_ratio = window_key.to_owned();
        return rune_kit::Dock::new(&window.sub.dock.layout, move |slot| {
            cells
                .borrow_mut()
                .remove(slot)
                .unwrap_or_else(|| crate::view::empty_state(theme))
        })
        .key(format!("workbench-dock-{window_key}"))
        .pane_key(|slot| slot.key())
        .min_pane_size(240.0)
        .divider_width(1.0)
        .divider_color(theme.rule)
        .active_divider_color(theme.accent)
        .on_ratio_change(move |s: &mut WorkbenchState, path, ratio| {
            if let Some(w) = s.windows.get_mut(&k_ratio) {
                w.sub.dock.set_split_ratio(&path, ratio);
            }
        })
        .build(&kit);
    }

    render_surface(
        state,
        window_view,
        cx,
        window_key,
        &effective_surface(window),
        window_view.active_document(),
        None,
        theme,
        overlays,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_dock_pane(
    state: &WorkbenchState,
    window_view: &WindowView<'_>,
    cx: &mut Cx<WorkbenchState>,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) -> El {
    let window = window_view.window;
    let is_focused = window.sub.dock.active_pane == slot;
    let pane = window.sub.dock.panes.get(&slot);
    let active_tab = pane.and_then(crate::dock::DockPane::active_tab).cloned();

    let mut header_tabs = row()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .items_center()
        .scroll_x();
    if let Some(p) = pane {
        for (_handle, tab) in p.ordered_tabs() {
            let is_tab_active = active_tab.as_ref() == Some(tab);
            let tc = theme.tab_chrome(is_tab_active);
            let is_preview = p.is_preview(tab);
            let dirty = matches!(tab, crate::dock::PaneTab::Document(id) if window_view.document_is_dirty(*id).unwrap_or(false));
            let title = pane_tab_title(window_view, tab);
            let title_font = theme.tab_label_font(is_tab_active, is_preview);
            let tab_click = tab.clone();
            let tab_close = tab.clone();
            let tab_ctx = tab.clone();
            let tab_drag = tab.clone();
            let tab_drop = tab.clone();
            let k_act = window_key.to_owned();
            let k_cls = window_key.to_owned();
            let k_ctx = window_key.to_owned();
            let k_drag = window_key.to_owned();
            let mut label_row = row()
                .role("tab")
                .checked(is_tab_active)
                .grow(1.0)
                .min_w(0.0)
                .gap(5.0)
                .items_center()
                .on_press_tx(move |s: &mut WorkbenchState, tx| {
                    // If a tab drag is in progress, clicking/dropping onto this tab reorders it!
                    let dragged = s
                        .windows
                        .get_mut(&k_act)
                        .and_then(|w| w.sub.dragging_tab.take());
                    if let Some((from_slot, dragged_tab)) = dragged {
                        if from_slot == slot && dragged_tab != tab_drop {
                            crate::workbench_host::reorder_tab_before(
                                s,
                                &k_act,
                                slot,
                                &dragged_tab,
                                Some(&tab_drop),
                            );
                        } else if from_slot != slot {
                            crate::workbench_host::move_or_split_tab(
                                s,
                                &k_act,
                                from_slot,
                                dragged_tab,
                                slot,
                                None,
                                tx,
                            );
                        }
                        return;
                    }
                    if is_tab_active && is_preview {
                        crate::workbench_host::keep_preview_tab(s, &k_act, slot, &tab_click);
                    }
                    crate::workbench_host::activate_pane_tab(s, &k_act, slot, &tab_click, tx);
                })
                .on_drag(move |s: &mut WorkbenchState, drag, _tx| {
                    if (drag.dx.abs() > 6.0 || drag.dy.abs() > 6.0)
                        && let Some(w) = s.windows.get_mut(&k_drag)
                    {
                        w.sub.dragging_tab = Some((slot, tab_drag.clone()));
                    }
                })
                .on_secondary_press(move |s: &mut WorkbenchState, pos, _tx| {
                    crate::workbench_host::open_tab_context_menu(
                        s,
                        &k_ctx,
                        slot,
                        tab_ctx.clone(),
                        [pos.x, pos.y],
                    );
                })
                .child(text(title).font(title_font).color(tc.label).truncate());
            if dirty {
                label_row = label_row.child(
                    el().size(5.0, 5.0)
                        .shrink_by(0.0)
                        .radius(3.0)
                        .fill(theme.accent),
                );
            }
            let mut split_pill = row()
                .key(format!("{}-tab-{}", slot.key(), tab.tab_key()))
                .w(148.0)
                .min_w(72.0)
                .max_w(180.0)
                .shrink()
                .h(25.0)
                .pl(4.0)
                .pr(8.0)
                .gap(4.0)
                .items_center()
                .radius(5.5)
                .clip_rounded(5.5)
                .cursor(rune::Cursor::Pointer)
                .fill(tc.fill)
                .hover(tc.hover)
                .child(
                    row()
                        .key(format!("{}-close-{}", slot.key(), tab.tab_key()))
                        .role("button")
                        .label(tr("tabs.close"))
                        .size(18.0, 18.0)
                        .shrink_by(0.0)
                        .center()
                        .radius(3.5)
                        .hover(theme.hover)
                        .on_press_tx(move |s: &mut WorkbenchState, tx| {
                            crate::workbench_host::close_pane_tab_guarded(
                                s, &k_cls, slot, &tab_close, tx,
                            );
                        })
                        .child(
                            rune::icon(&glyphs::CLOSE, 10.5)
                                .color(tc.close_icon)
                                .a11y_hidden(),
                        ),
                )
                .child(label_row);
            if let Some((oy, blur, color)) = tc.shadow {
                split_pill = split_pill.shadow(oy, blur, color);
            }
            header_tabs = header_tabs.child(split_pill);
        }
    }

    let k_ov = window_key.to_owned();
    let k_close_pane = window_key.to_owned();
    let k_focus_pane = window_key.to_owned();
    let k_drop_pane = window_key.to_owned();
    let pane_header = row()
        .w_full()
        .h(32.0)
        .px(8.0)
        .gap(4.0)
        .items_center()
        .fill(theme.titlebar_bg())
        .border_sides(
            [0.0, 0.0, 1.0, 0.0],
            theme.rule.alpha(if is_focused { 0.55 } else { 0.30 }),
        )
        .child(header_tabs)
        .child(
            row()
                .key(format!("{}-tab-overflow", slot.key()))
                .role("button")
                .label(tr("shell.tab_overflow"))
                .size(22.0, 22.0)
                .shrink_by(0.0)
                .center()
                .radius(4.0)
                .hover(theme.hover)
                .on_press(move |s: &mut WorkbenchState| {
                    if let Some(w) = s.windows.get_mut(&k_ov) {
                        w.sub.tab_context_menu = None;
                        w.sub.tab_overflow_open = if w.sub.tab_overflow_open == Some(slot) {
                            None
                        } else {
                            Some(slot)
                        };
                    }
                })
                .child(
                    text("▾")
                        .font(theme.detail)
                        .color(theme.muted)
                        .a11y_hidden(),
                ),
        )
        .child(
            row()
                .key(format!("{}-close-pane", slot.key()))
                .role("button")
                .label(tr("menu.close_pane"))
                .size(22.0, 22.0)
                .shrink_by(0.0)
                .center()
                .radius(4.0)
                .hover(theme.hover)
                .on_press_tx(move |s: &mut WorkbenchState, tx| {
                    crate::workbench_host::close_split_pane_guarded(s, &k_close_pane, slot, tx);
                })
                .child(
                    text("×")
                        .font(theme.detail)
                        .color(theme.muted)
                        .a11y_hidden(),
                ),
        );

    let body = match active_tab {
        Some(crate::dock::PaneTab::Document(doc_id)) => render_surface(
            state,
            window_view,
            cx,
            window_key,
            &ActiveSurface::Document,
            Some(doc_id),
            Some(slot),
            theme,
            overlays,
        ),
        Some(crate::dock::PaneTab::Pdf(path)) => render_surface(
            state,
            window_view,
            cx,
            window_key,
            &ActiveSurface::Pdf(path),
            None,
            Some(slot),
            theme,
            overlays,
        ),
        Some(crate::dock::PaneTab::Resource(path)) => render_surface(
            state,
            window_view,
            cx,
            window_key,
            &ActiveSurface::Resource(path),
            None,
            Some(slot),
            theme,
            overlays,
        ),
        Some(crate::dock::PaneTab::Folders) => render_surface(
            state,
            window_view,
            cx,
            window_key,
            &ActiveSurface::FolderBrowser,
            None,
            Some(slot),
            theme,
            overlays,
        ),
        Some(crate::dock::PaneTab::Problems) => render_surface(
            state,
            window_view,
            cx,
            window_key,
            &ActiveSurface::Problems,
            None,
            Some(slot),
            theme,
            overlays,
        ),
        Some(crate::dock::PaneTab::Review) => render_surface(
            state,
            window_view,
            cx,
            window_key,
            &ActiveSurface::Review,
            None,
            Some(slot),
            theme,
            overlays,
        ),
        Some(crate::dock::PaneTab::Settings) => {
            let backup_card = build_backup_settings_card(window_view, window_key, theme);
            crate::settings_host::panel_view_with_backup(window_view, cx, window_key, backup_card)
        }
        None => crate::view::workspace_empty_stage_view(state, window_view, window_key, theme),
    };

    let k_layout_pane = window_key.to_owned();
    col()
        .key(format!("{}-content", slot.key()))
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .on_layout_tx(move |s: &mut WorkbenchState, rect, tx| {
            let mut changed = false;
            if let Some(w) = s.windows.get_mut(&k_layout_pane) {
                let prev = w
                    .sub
                    .dock
                    .measured_pane_widths
                    .insert(slot, rect[2])
                    .unwrap_or(0.0);
                changed = (prev - rect[2]).abs() > 1.0;
            }
            if !changed {
                tx.live_only();
            }
        })
        .on_any_press(move |s: &mut WorkbenchState, _btn, ev, tx| {
            if ev.x >= 0.0
                && ev.y >= 0.0
                && ev.x <= ev.w
                && ev.y <= ev.h
                && let Some(w) = s.windows.get_mut(&k_focus_pane)
                && w.sub.dock.active_pane != slot
            {
                w.sub.dock.active_pane = slot;
                crate::workbench_host::sync_active_surface_from_dock(w);
            } else {
                tx.live_only();
            }
        })
        .on_drop_files(move |s: &mut WorkbenchState, paths, tx| {
            crate::workbench_host::handle_pane_file_drop(s, &k_drop_pane, Some(slot), paths, tx);
        })
        .child(pane_header)
        .child(body)
}

pub(crate) fn pane_tab_title(window_view: &WindowView<'_>, tab: &crate::dock::PaneTab) -> String {
    match tab {
        crate::dock::PaneTab::Document(id) => window_view
            .document_path(*id)
            .map_or_else(|| "Untitled".to_owned(), |p| p.file_name().to_owned()),
        crate::dock::PaneTab::Pdf(p) | crate::dock::PaneTab::Resource(p) => {
            p.file_name().to_owned()
        }
        crate::dock::PaneTab::Folders => tr("folders.title"),
        crate::dock::PaneTab::Problems => tr("panels.problems"),
        crate::dock::PaneTab::Review => tr("review.title"),
        crate::dock::PaneTab::Settings => tr("settings.title"),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_surface(
    state: &WorkbenchState,
    window_view: &WindowView<'_>,
    _cx: &mut Cx<WorkbenchState>,
    window_key: &str,
    surface: &ActiveSurface,
    doc_override: Option<DocumentId>,
    pane_slot: Option<crate::dock::PaneSlotId>,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) -> El {
    let window = window_view.window;
    let k_empty_drop = window_key.to_owned();
    let empty_with_drop = move || {
        let k = k_empty_drop.clone();
        crate::view::workspace_empty_stage_view(state, window_view, window_key, theme)
            .on_drop_files(move |s: &mut WorkbenchState, paths, tx| {
                crate::workbench_host::handle_pane_file_drop(s, &k, pane_slot, paths, tx);
            })
    };
    match surface {
        ActiveSurface::FolderBrowser => {
            let k_read = window_key.to_owned();
            let k_write = window_key.to_owned();
            let k_act = window_key.to_owned();
            crate::folders::view::<WorkbenchState>(
                state,
                theme,
                move |s| {
                    &s.windows
                        .get(&k_read)
                        .unwrap_or_else(|| unreachable!("window exists"))
                        .sub
                        .folder_browser
                },
                move |s| {
                    &mut s
                        .windows
                        .get_mut(&k_write)
                        .unwrap_or_else(|| unreachable!("window exists"))
                        .sub
                        .folder_browser
                },
                move |s, action, tx| dispatch_folder_action(s, &k_act, action, tx),
            )
        }
        ActiveSurface::Pdf(path) => {
            let Some(pdf) = window.sub.pdf_tabs.get(path) else {
                return empty_with_drop();
            };
            let p_get = path.clone();
            let p_mut = path.clone();
            let k_get = window_key.to_owned();
            let k_mut = window_key.to_owned();
            let k_act = window_key.to_owned();
            let loc = location_bar_for_path(
                state,
                window_key,
                path.as_str(),
                None,
                false,
                None,
                pane_slot,
                theme,
            );
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(loc)
                .child(crate::pdf_viewer::view::<WorkbenchState>(
                    pdf,
                    theme,
                    move |s| {
                        s.windows
                            .get(&k_get)
                            .and_then(|w| w.sub.pdf_tabs.get(&p_get))
                            .unwrap_or_else(|| unreachable!("pdf tab exists"))
                    },
                    move |s| {
                        s.windows
                            .get_mut(&k_mut)
                            .and_then(|w| w.sub.pdf_tabs.get_mut(&p_mut))
                            .unwrap_or_else(|| unreachable!("pdf tab exists"))
                    },
                    move |s, action, tx| dispatch_pdf_action(s, &k_act, action, tx),
                ))
        }
        ActiveSurface::Resource(path) => {
            let Some(tab) = window.sub.resource_tabs.get(path) else {
                return empty_with_drop();
            };
            let p_mut = path.clone();
            let k_mut = window_key.to_owned();
            let k_act = window_key.to_owned();
            let loc = location_bar_for_path(
                state,
                window_key,
                path.as_str(),
                None,
                false,
                None,
                pane_slot,
                theme,
            );
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(loc)
                .child(crate::resource_viewer::view::<WorkbenchState>(
                    tab,
                    theme,
                    move |s| {
                        s.windows
                            .get_mut(&k_mut)
                            .and_then(|w| w.sub.resource_tabs.get_mut(&p_mut))
                            .unwrap_or_else(|| unreachable!("resource tab exists"))
                    },
                    move |s, action, tx| dispatch_resource_action(s, &k_act, action, tx),
                ))
        }
        ActiveSurface::Problems => {
            let k_get = window_key.to_owned();
            let k_cmd = window_key.to_owned();
            crate::problems::view::<WorkbenchState>(
                state,
                theme,
                move |s| {
                    &s.windows
                        .get(&k_get)
                        .unwrap_or_else(|| unreachable!("window exists"))
                        .sub
                        .problems
                },
                move |s, cmd, tx| dispatch_problems_command(s, &k_cmd, cmd, tx),
            )
        }
        ActiveSurface::Review => {
            let k_get = window_key.to_owned();
            let k_mut = window_key.to_owned();
            let k_cmd = window_key.to_owned();
            crate::review::view::<WorkbenchState>(
                state,
                theme,
                move |s| {
                    &s.windows
                        .get(&k_get)
                        .unwrap_or_else(|| unreachable!("window exists"))
                        .sub
                        .review
                },
                move |s| {
                    &mut s
                        .windows
                        .get_mut(&k_mut)
                        .unwrap_or_else(|| unreachable!("window exists"))
                        .sub
                        .review
                },
                move |s, cmd, tx| dispatch_review_command(s, &k_cmd, cmd, tx),
            )
        }
        ActiveSurface::Document | ActiveSurface::Settings => {
            let active = doc_override.or_else(|| window_view.active_document());
            let Some(doc_id) = active else {
                return empty_with_drop();
            };
            let rel_path = window_view.document_path(doc_id).map_or("", |p| p.as_str());
            let is_focused = pane_slot.is_none_or(|s| s == window.sub.dock.active_pane);
            let conflict_banner_visible = is_focused
                && window.sub.autosave.is_conflicted(doc_id)
                && !window.sub.hidden_conflict_docs.contains(&doc_id);
            let save_state =
                if window.sub.autosave.is_conflicted(doc_id) && !conflict_banner_visible {
                    Some(DocumentSaveState::Conflict)
                } else if window.sub.save_flow.is_saving(doc_id) {
                    Some(DocumentSaveState::Saving)
                } else if let Some(err) = window.sub.save_errors.get(&doc_id) {
                    Some(DocumentSaveState::Failed(err.clone()))
                } else if window_view.document_is_dirty(doc_id).unwrap_or(false) {
                    Some(DocumentSaveState::Unsaved)
                } else {
                    Some(DocumentSaveState::Saved)
                };
            let is_md = window_view
                .document_path(doc_id)
                .is_some_and(|p| p.is_markdown());
            let projection_slot = if is_md {
                let is_focused = pane_slot.is_none_or(|s| s == window.sub.dock.active_pane);
                let pfx = match pane_slot {
                    Some(slot) if !is_focused => format!("{}-", slot.key()),
                    _ => String::new(),
                };
                let proj = window_view
                    .document_and_pane_in_slot(pane_slot, doc_id)
                    .map(|(_, pane, _)| pane.projection())
                    .or_else(|| window_view.projection())
                    .unwrap_or(pica_editor::ProjectionPolicy::RawSource);
                let proj_ctrl =
                    crate::view::projection_control(window_key, pane_slot, &pfx, proj, theme);
                if is_focused {
                    let compact_actions = estimated_pane_width(window, pane_slot) < 560.0;
                    let formatter_enabled = window
                        .settings_panel
                        .applied_settings()
                        .plugins
                        .enabled(plugin_ids::FORMATTER);
                    let is_read_only = matches!(proj, pica_editor::ProjectionPolicy::Reading);
                    let mut right_tools = row().shrink_by(0.0).items_center().gap(4.0);
                    if formatter_enabled && !is_read_only {
                        let k_fmt = window_key.to_owned();
                        let fmt_label = tr("shell.format_short");
                        let fmt_shortcut = if cfg!(target_os = "macos") {
                            "⌥⇧F"
                        } else {
                            "Alt+Shift+F"
                        };
                        let fmt_tip = format!("{fmt_label} ({fmt_shortcut})");
                        let mut fmt_btn = row()
                            .key("format-doc-btn")
                            .role("button")
                            .label(fmt_label.clone())
                            .help(fmt_tip)
                            .focusable(true)
                            .h(24.0)
                            .px(if compact_actions { 5.5 } else { 7.0 })
                            .gap(4.0)
                            .items_center()
                            .radius(5.0)
                            .cursor(Cursor::Pointer)
                            .hover(theme.hover)
                            .on_press_tx(move |s: &mut WorkbenchState, tx| {
                                format_active_document_with_feedback(s, &k_fmt, tx);
                            })
                            .child(icon(&glyphs::SPARKLE, 13.0).color(theme.muted));
                        if !compact_actions {
                            fmt_btn = fmt_btn.child(
                                text(fmt_label)
                                    .font(TextStyle::new(11.5, 460.0).lh(14.0))
                                    .color(theme.muted)
                                    .a11y_hidden(),
                            );
                        }
                        right_tools = right_tools.child(fmt_btn);
                    }
                    let k_hist = window_key.to_owned();
                    let hist_label = tr("history.button");
                    let mut hist_btn = row()
                        .key("history-open-btn")
                        .role("button")
                        .label(hist_label.clone())
                        .help(hist_label.clone())
                        .focusable(true)
                        .h(24.0)
                        .px(if compact_actions { 5.5 } else { 7.0 })
                        .gap(4.0)
                        .items_center()
                        .radius(5.0)
                        .cursor(Cursor::Pointer)
                        .hover(theme.hover)
                        .on_press_tx(move |s: &mut WorkbenchState, tx| {
                            crate::workbench_host::open_local_history_dialog(s, &k_hist, tx);
                        })
                        .child(icon(&crate::local_history::ICON_HISTORY, 13.0).color(theme.muted));
                    if !compact_actions {
                        hist_btn = hist_btn.child(
                            text(hist_label)
                                .font(TextStyle::new(11.5, 460.0).lh(14.0))
                                .color(theme.muted)
                                .a11y_hidden(),
                        );
                    }
                    Some(right_tools.child(hist_btn).child(proj_ctrl))
                } else {
                    Some(proj_ctrl)
                }
            } else {
                None
            };
            let loc = location_bar_for_path(
                state,
                window_key,
                rel_path,
                save_state,
                is_md,
                projection_slot,
                pane_slot,
                theme,
            );
            let conflict_banner =
                disk_conflict_banner_view(state, window_view, window_key, doc_id, theme);
            let mut surface_col = col()
                .key("document-surface-col")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(loc)
                .child(conflict_banner)
                .child(crate::view::document_view(
                    state,
                    window_view,
                    window_key,
                    doc_id,
                    pane_slot,
                    theme,
                    window.display_scale.max(1.0),
                    overlays,
                ));
            if let Some(flash) = window.sub.doc_flash.filter(|f| f.doc_id == doc_id)
                && pane_slot.is_none_or(|s| s == window.sub.dock.active_pane)
            {
                surface_col =
                    surface_col.child(doc_action_toast_view(window_key, flash.kind, theme));
            }
            surface_col
        }
    }
}

pub(super) fn doc_action_toast_view(
    window_key: &str,
    kind: DocFlashKind,
    theme: WorkbenchTheme,
) -> El {
    let (glyph, tone, label) = match kind {
        DocFlashKind::Saved => (&glyphs::CHECK, theme.saved, tr("save_state.saved")),
        DocFlashKind::Formatted => (&glyphs::CHECK, theme.saved, tr("shell.formatted")),
        DocFlashKind::AlreadyFormatted => {
            (&glyphs::CHECK, theme.saved, tr("shell.format_unchanged"))
        }
        DocFlashKind::ReadOnly => (&glyphs::LOCK, theme.warning, tr("shell.format_read_only")),
    };
    let k_dismiss = window_key.to_owned();
    let pill = crate::theme::frosted_surface(
        row()
            .key("doc-action-toast")
            .role("status")
            .label(label.clone())
            .cursor(Cursor::Pointer)
            .h(28.0)
            .max_w(280.0)
            .min_w(0.0)
            .px(12.0)
            .gap(6.0)
            .items_center()
            .hover_fill(theme.raised.alpha(if theme.dark { 0.96 } else { 0.98 }))
            .on_press(move |s: &mut WorkbenchState| {
                dismiss_doc_flash(s, &k_dismiss);
            })
            .child(icon(glyph, 13.0).color(tone).shrink_by(0.0))
            .child(
                text(label)
                    .font(TextStyle::new(12.0, 500.0).lh(16.0))
                    .color(theme.ink)
                    .truncate()
                    .min_w(0.0)
                    .shrink(),
            ),
        theme,
        999.0,
    )
    .transition(
        Transition::move_edge(Edge::Top)
            .combined(Transition::opacity())
            .springs(SpringPair::new(Spring::SNAPPY, Spring::SMOOTH)),
    );

    row()
        .key("doc-action-toast-anchor")
        .pin(Some(0.0), Some(42.0), Some(0.0), None)
        .justify_center()
        .wheel_passes_below()
        .child(pill)
}

pub(super) fn estimated_pane_width(
    window: &crate::state::WindowState,
    pane_slot: Option<crate::dock::PaneSlotId>,
) -> f32 {
    let inspector_w = if outline_inspector_visible(window) {
        window.outline_inspector_width
    } else {
        0.0
    };
    let sidebar_w = if window.sub.sidebar_collapsed && !window.search_open {
        0.0
    } else {
        window.sub.sidebar_width
    };
    let total_main_w = (window.sub.viewport_width - 42.0 - inspector_w - sidebar_w).max(240.0);
    window.sub.dock.slot_width(pane_slot, total_main_w)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn location_bar_for_path(
    state: &WorkbenchState,
    window_key: &str,
    relative_path: &str,
    save_state: Option<DocumentSaveState>,
    _is_markdown: bool,
    projection_slot: Option<El>,
    pane_slot: Option<crate::dock::PaneSlotId>,
    theme: WorkbenchTheme,
) -> El {
    let Some(window) = state.windows.get(window_key) else {
        return el();
    };
    let workspace_name = state
        .workspace
        .root()
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("Workspace")
        .to_owned();
    let pane_width = estimated_pane_width(window, pane_slot);
    let is_focused = pane_slot.is_none_or(|s| s == window.sub.dock.active_pane);
    let key_prefix = match pane_slot {
        Some(slot) if !is_focused => format!("{}-", slot.key()),
        _ => String::new(),
    };
    let is_preview = pane_slot
        .and_then(|s| window.sub.dock.panes.get(&s))
        .or_else(|| window.sub.dock.active())
        .is_some_and(|p| p.active_tab().is_some_and(|t| p.is_preview(t)));
    let mode = match window.sub.session_mode {
        crate::workbench_host::WindowSessionMode::Workspace => LocationBarMode::Workspace,
        crate::workbench_host::WindowSessionMode::SingleFile { .. } => LocationBarMode::SingleFile,
        crate::workbench_host::WindowSessionMode::QuickNote { .. } => LocationBarMode::QuickNote,
    };
    let props = LocationBarProps {
        workspace_name,
        relative_path: relative_path.to_owned(),
        return_origin: window.sub.return_origin.clone(),
        can_go_back: window.sub.dock.history.has_previous(),
        can_go_forward: window.sub.dock.history.has_next(),
        key_prefix,
        save_state,
        is_preview,
        pane_width,
        mode,
    };
    let k_act = window_key.to_owned();
    crate::document_location::view_with_projection::<WorkbenchState>(
        &props,
        projection_slot,
        theme,
        move |s, action, tx| {
            dispatch_location_action(s, &k_act, action, tx);
        },
    )
}

/// Renders the top Disk Conflict banner when the active document diverged on disk
/// and the user has not explicitly hidden the notice.
pub(super) fn disk_conflict_banner_view(
    _state: &WorkbenchState,
    window_view: &WindowView<'_>,
    window_key: &str,
    doc_id: DocumentId,
    theme: WorkbenchTheme,
) -> El {
    let window = window_view.window;
    if !window.sub.autosave.is_conflicted(doc_id)
        || window.sub.hidden_conflict_docs.contains(&doc_id)
    {
        return el().key("disk-conflict-banner-empty");
    }
    let name = window_view
        .document_path(doc_id)
        .map_or("Document", |p| p.file_name());
    let msg = crate::i18n::text(
        "shell.disk_conflict",
        &[("name".to_owned(), name.to_owned())],
        &format!("{name} changed on disk. Your unsaved edits were kept."),
    );
    let kit = theme.kit();
    let k_cmp = window_key.to_owned();
    let k_load = window_key.to_owned();
    let k_save = window_key.to_owned();
    let k_hide = window_key.to_owned();

    row()
        .key("disk-conflict-banner")
        .role("alert")
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(10.0)
        .items_center()
        .justify_between()
        .fill(theme.warning.alpha(if theme.dark { 0.16 } else { 0.10 }))
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.warning.alpha(0.35))
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .gap(8.0)
                .items_center()
                .child(icon(&glyphs::WARNING, 15.0).color(theme.warning))
                .child(
                    text(msg)
                        .key("disk-conflict-message")
                        .font(theme.detail)
                        .color(theme.ink)
                        .truncate(),
                ),
        )
        .child(
            row()
                .shrink()
                .gap(6.0)
                .items_center()
                .child(
                    Button::new(tr("save_state.compare_versions"))
                        .variant(ButtonVariant::Submit)
                        .on_press(move |s: &mut WorkbenchState| {
                            crate::workbench_host::open_disk_comparison_for(s, &k_cmp, doc_id);
                        })
                        .build(&kit)
                        .key("disk-conflict-compare"),
                )
                .child(
                    Button::new(tr("shell.load_disk"))
                        .variant(ButtonVariant::Neutral)
                        .on_press_tx(move |s: &mut WorkbenchState, tx| {
                            crate::workbench_host::load_disk_for_conflict(s, &k_load, doc_id, tx);
                        })
                        .build(&kit)
                        .key("disk-conflict-load-disk"),
                )
                .child(
                    Button::new(tr("shell.save_as"))
                        .variant(ButtonVariant::Outline)
                        .on_press_tx(move |s: &mut WorkbenchState, tx| {
                            crate::workbench_host::open_save_as_dialog(
                                s,
                                &k_save,
                                Some(doc_id),
                                tx,
                            );
                        })
                        .build(&kit)
                        .key("disk-conflict-save-as"),
                )
                .child(
                    Button::new(tr("shell.hide_conflict_notice"))
                        .variant(ButtonVariant::Ghost)
                        .on_press(move |s: &mut WorkbenchState| {
                            crate::workbench_host::hide_conflict_banner(s, &k_hide, doc_id);
                        })
                        .build(&kit)
                        .key("disk-conflict-hide"),
                ),
        )
}

/// Builds the Backup & Sync Settings card dynamically when the official
/// `backup_sync` plugin is enabled in the settings draft.
pub(super) fn build_backup_settings_card(
    window_view: &WindowView<'_>,
    window_key: &str,
    theme: WorkbenchTheme,
) -> Option<El> {
    let window = window_view.window;
    if !window
        .settings_panel
        .draft()
        .plugins
        .enabled(plugin_ids::BACKUP_SYNC)
    {
        return None;
    }
    let k_sync = window_key.to_owned();
    Some(crate::sync_panel::settings_card_view::<WorkbenchState>(
        &window.sub.sync_panel,
        theme,
        move |s| {
            &mut s
                .windows
                .get_mut(&k_sync)
                .unwrap_or_else(|| unreachable!("window exists"))
                .sub
                .sync_panel
        },
    ))
}
