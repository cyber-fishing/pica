//! Pane-local tabs, view menu and editor body inside a split workspace.
use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn render_dock_pane(
    state: &WorkbenchState,
    window_view: &WindowView<'_>,
    cx: &mut Cx<WorkbenchState>,
    wk: &WinKey,
    slot: crate::dock::PaneSlotId,
    parents: &std::collections::BTreeMap<DocumentId, &str>,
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
    let mut several = false;
    if let Some(p) = pane {
        several = p.tab_count() > 1;
        for (_handle, tab) in p.iter_tabs() {
            let is_tab_active = active_tab.as_ref() == Some(tab);
            let tc = theme.tab_chrome(is_tab_active);
            let is_preview = p.is_preview(tab);
            let dirty = matches!(tab, crate::dock::PaneTab::Document(id) if window_view.document_is_dirty(*id).unwrap_or(false));
            let title = pane_tab_title(window_view, tab);
            let title_font = theme.tab_label_font(is_tab_active && is_focused, is_preview);
            let (label, help, parent) = if let crate::dock::PaneTab::Document(id) = tab {
                let mut label = crate::view::note_label(window_view, slot, *id, &title);
                if is_tab_active && crate::view::tab_is_title(window_view, *id) {
                    label = label.key(format!("{}-document-title", slot.key()));
                }
                let path = window_view
                    .document_path(*id)
                    .map_or(title.as_str(), |p| p.as_str());
                (label, path.to_owned(), parents.get(id).copied())
            } else {
                (text(title.clone()), title.clone(), None)
            };
            let tab_click = tab.clone();
            let tab_close = tab.clone();
            let tab_ctx = tab.clone();
            let tab_drag = tab.clone();
            let tab_drop = tab.clone();
            let k_drag = wk.clone();
            let k_ctx = wk.clone();
            let mut label_row = row()
                .role("tab")
                .label(help.clone())
                .help(help)
                .focusable(true)
                .checked(is_tab_active)
                .grow(1.0)
                .min_w(0.0)
                .gap(5.0)
                .items_center()
                .on_press(wk.on_tx(move |s, k, tx| {
                    let dragged = s
                        .with_window_mut(k, |w| w.sub.dragging_tab.take())
                        .flatten();
                    if let Some((from_slot, dragged_tab)) = dragged {
                        if from_slot == slot && dragged_tab != tab_drop {
                            crate::workbench_host::reorder_tab_before(
                                s,
                                k,
                                slot,
                                &dragged_tab,
                                Some(&tab_drop),
                            );
                        } else if from_slot != slot {
                            crate::workbench_host::move_tab(s, k, from_slot, dragged_tab, slot, tx);
                        }
                        return;
                    }
                    if is_tab_active && is_preview {
                        crate::workbench_host::keep_preview_tab(s, k, slot, &tab_click);
                    }
                    crate::workbench_host::activate_pane_tab(s, k, slot, &tab_click, tx);
                }))
                .on_drag(move |s: &mut WorkbenchState, drag, tx| match drag.phase {
                    rune::Phase::Down => {
                        tx.live_only();
                    }
                    rune::Phase::Move => {
                        if drag.cancelled() {
                            s.with_window_mut(&k_drag, |w| {
                                if w.sub.dragging_tab.is_some() {
                                    let _ = w.step_and_apply_g3(
                                        pica_workbench::state_graph::g3_runtime::G3Event::TabDropOrCancel,
                                        false,
                                        None,
                                    );
                                }
                                w.sub.dragging_tab = None;
                            });
                        } else if drag.dx.abs() > 6.0 || drag.dy.abs() > 6.0 {
                            s.with_window_mut(&k_drag, |w| {
                                if w.sub.dragging_tab.is_none() {
                                    let _ = w.step_g3(
                                        pica_workbench::state_graph::g3_runtime::G3Event::TabDragStart,
                                        false,
                                    );
                                }
                                w.sub.dragging_tab = Some((slot, tab_drag.clone()));
                            });
                        } else {
                            tx.live_only();
                        }
                    }
                    rune::Phase::Up => {
                        let dragged = s
                            .with_window_mut(&k_drag, |w| {
                                if w.sub.dragging_tab.is_some() {
                                    let _ = w.step_g3(
                                        pica_workbench::state_graph::g3_runtime::G3Event::TabDropOrCancel,
                                        false,
                                    );
                                }
                                w.sub.dragging_tab.take()
                            })
                            .flatten();
                        if drag.cancelled() {
                            return;
                        }
                        let Some((from_slot, dragged_tab)) = dragged else {
                            tx.live_only();
                            return;
                        };
                        let [wx, wy] = drag.window_point();
                        let k_drop_up = k_drag.clone();
                        tx.elements_at(wx, wy, move |s: &mut WorkbenchState, picks, tx| {
                            let target = s.with_window(&k_drop_up, |w| {
                                for pick in &picks {
                                    let Some(pk) = pick.key() else {
                                        continue;
                                    };
                                    for (&dest_slot, pane) in &w.sub.dock.panes {
                                        let slot_pfx = format!("{}-tab-", dest_slot.key());
                                        if let Some(tk) = pk.strip_prefix(&slot_pfx)
                                            && let Some((_, dest_tab)) = pane
                                                .ordered_tabs()
                                                .into_iter()
                                                .find(|(_, t)| t.tab_key() == tk)
                                        {
                                            return Some((dest_slot, Some(dest_tab.clone())));
                                        }
                                        if pk == format!("{}-content", dest_slot.key())
                                            || pk == format!("{}-tabs", dest_slot.key())
                                        {
                                            return Some((dest_slot, None));
                                        }
                                    }
                                }
                                None
                            });
                            if let Some(Some((dest_slot, dest_tab))) = target {
                                if dest_slot == from_slot {
                                    if let Some(before) = dest_tab
                                        && before != dragged_tab
                                    {
                                        crate::workbench_host::reorder_tab_before(
                                            s,
                                            &k_drop_up,
                                            from_slot,
                                            &dragged_tab,
                                            Some(&before),
                                        );
                                    }
                                } else {
                                    crate::workbench_host::move_tab(
                                        s,
                                        &k_drop_up,
                                        from_slot,
                                        dragged_tab,
                                        dest_slot,
                                        tx,
                                    );
                                }
                            }
                        });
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
                .children(parent.map(|name| crate::view::tab_parent_label(name, theme)))
                .child(label.font(title_font).color(tc.label).min_w(0.).truncate());
            label_row = label_row.child(el().size(5.0, 5.0).shrink_by(0.0).radius(3.0).fill(
                if dirty {
                    theme.accent
                } else {
                    Color::TRANSPARENT
                },
            ));
            let mut split_pill = row()
                .key(format!("{}-tab-{}", slot.key(), tab.tab_key()))
                .w(if parent.is_some() { 192. } else { 148. })
                .min_w(72.0)
                .max_w(192.0)
                .shrink()
                .h(25.0)
                .pl(if several { 4. } else { 10. })
                .pr(8.0)
                .gap(4.0)
                .items_center()
                .radius(5.5)
                .clip_rounded(5.5)
                .cursor(rune::Cursor::Pointer)
                .fill(if is_tab_active && is_focused {
                    theme.accent.alpha(0.12)
                } else {
                    tc.fill
                })
                .hover(tc.hover)
                .children(several.then(|| {
                    button_base(
                        format!("{}-close-{}", slot.key(), tab.tab_key()),
                        tr("tabs.close"),
                        theme,
                    )
                    .size(18.0, 18.0)
                    .shrink_by(0.0)
                    .center()
                    .radius(3.5)
                    .on_press(wk.on_tx(move |s, k, tx| {
                        crate::workbench_host::close_pane_tab_guarded(s, k, slot, &tab_close, tx);
                    }))
                    .child(
                        rune::icon(&glyphs::CLOSE, 10.5)
                            .color(tc.close_icon)
                            .a11y_hidden(),
                    )
                }))
                .child(label_row);
            if let Some((oy, blur, color)) = tc.shadow {
                split_pill = split_pill.shadow(oy, blur, color);
            }
            header_tabs = header_tabs.child(split_pill);
        }
    }

    let mode = match active_tab.as_ref() {
        Some(crate::dock::PaneTab::Document(id))
            if window_view
                .document_path(*id)
                .is_some_and(|path| path.is_markdown()) =>
        {
            Some(
                crate::view::projection_control(
                    wk,
                    window_view,
                    (*id, Some(slot)),
                    theme,
                    overlays,
                )
                .1,
            )
        }
        _ => None,
    };
    let pane_header = row()
        .key(format!("{}-header", slot.key()))
        .w_full()
        .h(34.0)
        .px(8.0)
        .gap(4.0)
        .items_center()
        .fill(theme.canvas)
        .child(header_tabs)
        .children(mode)
        .children(several.then(|| {
            icon_button(
                format!("{}-tab-overflow", slot.key()),
                "▾",
                tr("shell.tab_overflow"),
                22.0,
                theme,
                wk.on_win(move |w| {
                    w.sub.tab_context_menu = None;
                    w.sub.tab_overflow_open = if w.sub.tab_overflow_open == Some(slot) {
                        None
                    } else {
                        Some(slot)
                    };
                }),
            )
        }))
        .child(icon_button_tx(
            format!("{}-close-pane", slot.key()),
            "×",
            tr(
                if window.comparison_pair().is_some_and(|p| p.peer == slot) {
                    "search.end_comparison"
                } else {
                    "menu.close_pane"
                },
            ),
            22.0,
            theme,
            wk.on_tx(move |s, k, tx| {
                crate::workbench_host::close_split_pane_guarded(s, k, slot, tx);
            }),
        ));

    let body = match active_tab {
        Some(crate::dock::PaneTab::Settings) => {
            let backup_card = build_backup_settings_card(window_view, wk, theme);
            crate::settings_host::panel_view_with_backup(window_view, cx, wk, backup_card)
        }
        Some(crate::dock::PaneTab::SyntaxStudio) => {
            let avail_width = estimated_pane_width(window, Some(slot));
            render_syntax_studio_surface(state, window_view, wk, avail_width, theme, overlays)
        }
        None => crate::view::workspace_empty_stage_view(state, window_view, wk, theme),
        Some(tab) => {
            let (surface, doc_override) = match tab {
                crate::dock::PaneTab::Document(doc_id) => (ActiveSurface::Document, Some(doc_id)),
                crate::dock::PaneTab::Pdf(path) => (ActiveSurface::Pdf(path), None),
                crate::dock::PaneTab::Resource(path) => (ActiveSurface::Resource(path), None),
                crate::dock::PaneTab::Folders => (ActiveSurface::FolderBrowser, None),
                crate::dock::PaneTab::Problems => (ActiveSurface::Problems, None),
                crate::dock::PaneTab::Tasks => (ActiveSurface::Tasks, None),
                crate::dock::PaneTab::Review => (ActiveSurface::Review, None),
                crate::dock::PaneTab::Artifacts => (ActiveSurface::Artifacts, None),
                crate::dock::PaneTab::Settings | crate::dock::PaneTab::SyntaxStudio => {
                    unreachable!("handled above")
                }
            };
            render_surface(
                state,
                window_view,
                cx,
                wk,
                &surface,
                doc_override,
                Some(slot),
                theme,
                overlays,
            )
        }
    };

    let k_layout = wk.clone();
    let k_focus = wk.clone();
    let k_drop = wk.clone();
    col()
        .key(format!("{}-content", slot.key()))
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .on_layout_tx(move |s: &mut WorkbenchState, rect, tx| {
            let changed = s
                .with_window_mut(&k_layout, |w| {
                    let prev = w
                        .sub
                        .dock
                        .measured_pane_widths
                        .insert(slot, rect[2])
                        .unwrap_or(0.0);
                    (prev - rect[2]).abs() > 1.0
                })
                .unwrap_or(false);
            if !changed {
                tx.live_only();
            }
        })
        .on_any_press(move |s: &mut WorkbenchState, _btn, ev, tx| {
            let switched = ev.x >= 0.0
                && ev.y >= 0.0
                && ev.x <= ev.w
                && ev.y <= ev.h
                && s.with_window_ctx(&k_focus, |ctx| {
                    ctx.window
                        .focus_dock_slot(ctx.workspace, &mut ctx.app.save_flow, slot, tx)
                })
                .unwrap_or(false);
            if !switched {
                tx.live_only();
            }
        })
        .on_drop_files(move |s: &mut WorkbenchState, paths, tx| {
            crate::workbench_host::handle_pane_file_drop(s, &k_drop, Some(slot), paths, tx);
        })
        .child(pane_header)
        .child(body)
}
