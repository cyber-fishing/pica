//! Multi-pane dock surface rendering, location bars, and conflict/backup cards.

#[allow(unused_imports)]
use super::{modals::*, overlays::*, *};
use crate::state::WinKey;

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
    let wk = WinKey::new(window_key);
    if window.syntax_studio.is_open() {
        let hide_ws_chrome = window.sub.session_mode.hide_workspace_chrome();
        let activity_w = if hide_ws_chrome { 0.0 } else { 42.0 };
        let avail_width = (window.sub.viewport_width - activity_w).max(320.0);
        return render_syntax_studio_surface(state, window_view, &wk, avail_width, theme, overlays);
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
        let parents = crate::view::tab_parents(window_view);
        for slot in pane_slots {
            let pane_el =
                render_dock_pane(state, window_view, cx, &wk, slot, &parents, theme, overlays);
            rendered.insert(slot, pane_el);
        }
        let cells = std::cell::RefCell::new(rendered);
        let k_ratio = wk.clone();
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
            s.with_window_mut(&k_ratio, |w| w.sub.dock.set_split_ratio(&path, ratio));
        })
        .build(&kit);
    }

    render_surface(
        state,
        window_view,
        cx,
        &wk,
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
                    label = label.key(if is_focused {
                        "document-title".to_owned()
                    } else {
                        format!("{}-document-title", slot.key())
                    });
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
                            crate::workbench_host::move_or_split_tab(
                                s,
                                k,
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
                        crate::workbench_host::keep_preview_tab(s, k, slot, &tab_click);
                    }
                    crate::workbench_host::activate_pane_tab(s, k, slot, &tab_click, tx);
                }))
                .on_drag(move |s: &mut WorkbenchState, drag, _tx| {
                    if drag.dx.abs() > 6.0 || drag.dy.abs() > 6.0 {
                        s.with_window_mut(&k_drag, |w| {
                            w.sub.dragging_tab = Some((slot, tab_drag.clone()));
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
            tr("menu.close_pane"),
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
                    if ctx.window.sub.dock.active_pane != slot {
                        ctx.window.sub.dock.active_pane = slot;
                        crate::workbench_host::sync_active_surface_from_dock(ctx.window);
                        ctx.window.sub.sync_visibility(ctx.workspace);
                        true
                    } else {
                        false
                    }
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
        crate::dock::PaneTab::Tasks => tr("tasks.title"),
        crate::dock::PaneTab::Review => tr("status.agent_review"),
        crate::dock::PaneTab::Artifacts => tr("artifacts.title"),
        crate::dock::PaneTab::Settings => tr("settings.title"),
        crate::dock::PaneTab::SyntaxStudio => tr("syntax_studio.title"),
    }
}

/// Renders the independent Syntax Studio surface with live preview and host wiring.
pub(crate) fn render_syntax_studio_surface(
    state: &WorkbenchState,
    window_view: &WindowView<'_>,
    wk: &WinKey,
    avail_width: f32,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) -> El {
    let window = window_view.window;
    let applied = window.settings_panel.applied_settings();
    let has_workspace = state.has_workspace && window.sub.session_mode.is_workspace();
    let active_doc = window_view.active_document();
    let paper_theme = window.syntax_studio.preview_dark.map_or(theme, |dark| {
        WorkbenchTheme::with_accent(dark, applied.appearance.accent)
    });
    let active_note_preview = if window.syntax_studio.preview_source
        == crate::syntax_studio::StudioPreviewSource::ActiveNote
    {
        active_doc.map(|doc_id| {
            crate::view::document_view(
                state,
                window_view,
                wk,
                doc_id,
                None,
                paper_theme,
                window.display_scale,
                overlays,
            )
        })
    } else {
        None
    };

    let cfg = crate::syntax_studio::StudioViewConfig {
        paper_theme,
        theme,
        base_typography: &applied.typography,
        has_workspace,
        has_active_note: active_doc.is_some(),
        math_store: Some(&state.app.islands.math),
        scale: window.display_scale,
        avail_width,
    };
    let lens = wk.rc_lens(|w| &mut w.syntax_studio);
    let k_disp = wk.clone();
    let dispatch: crate::syntax_studio::StudioDispatch<WorkbenchState> =
        std::rc::Rc::new(move |s, action, tx| {
            crate::workbench_host::dispatch_studio_action(s, &k_disp, action, tx);
        });
    crate::syntax_studio::view(
        &window.syntax_studio,
        &cfg,
        active_note_preview,
        lens,
        dispatch,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_surface(
    state: &WorkbenchState,
    window_view: &WindowView<'_>,
    _cx: &mut Cx<WorkbenchState>,
    wk: &WinKey,
    surface: &ActiveSurface,
    doc_override: Option<DocumentId>,
    pane_slot: Option<crate::dock::PaneSlotId>,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) -> El {
    let window = window_view.window;
    let empty_with_drop = || {
        let k = wk.clone();
        crate::view::workspace_empty_stage_view(state, window_view, wk, theme).on_drop_files(
            move |s: &mut WorkbenchState, paths, tx| {
                crate::workbench_host::handle_pane_file_drop(s, &k, pane_slot, paths, tx);
            },
        )
    };
    match surface {
        ActiveSurface::FolderBrowser => crate::folders::view::<WorkbenchState>(
            state,
            theme,
            wk.read(|w| &w.sub.folder_browser),
            wk.lens(|w| &mut w.sub.folder_browser),
            wk.on_action_tx(dispatch_folder_action),
        ),
        ActiveSurface::Pdf(path) => {
            let slot = pane_slot.unwrap_or(window.sub.dock.active_pane);
            let Some(pdf) = window.sub.pdf_tab(slot, path) else {
                return empty_with_drop();
            };
            let p_get = path.clone();
            let p_mut = path.clone();
            let k_get = wk.clone();
            let k_mut = wk.clone();
            let loc = location_bar_for_path(
                state,
                wk,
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
                            .get(k_get.as_str())
                            .and_then(|w| w.sub.pdf_tab(slot, &p_get))
                            .unwrap_or_else(|| unreachable!("pdf tab exists"))
                    },
                    move |s| {
                        s.windows
                            .get_mut(k_mut.as_str())
                            .and_then(|w| w.sub.pdf_tab_mut(slot, &p_mut))
                            .unwrap_or_else(|| unreachable!("pdf tab exists"))
                    },
                    wk.on_action_tx(dispatch_pdf_action),
                ))
        }
        ActiveSurface::Resource(path) => {
            let Some(tab) = window.sub.resource_tabs.get(path) else {
                return empty_with_drop();
            };
            let p_mut = path.clone();
            let k_mut = wk.clone();
            let loc = location_bar_for_path(
                state,
                wk,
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
                            .get_mut(k_mut.as_str())
                            .and_then(|w| w.sub.resource_tabs.get_mut(&p_mut))
                            .unwrap_or_else(|| unreachable!("resource tab exists"))
                    },
                    wk.on_action_tx(dispatch_resource_action),
                ))
        }
        ActiveSurface::Problems => crate::problems::view::<WorkbenchState>(
            state,
            theme,
            wk.read(|w| &w.sub.problems),
            wk.on_action_tx(dispatch_problems_command),
        ),
        ActiveSurface::Tasks => crate::status_chrome::task_center_view(
            &window.sub.tasks,
            theme,
            wk.on_action_tx(dispatch_status_action),
        ),
        ActiveSurface::Review => crate::review::view::<WorkbenchState>(
            state,
            theme,
            wk.read(|w| &w.sub.review),
            wk.lens(|w| &mut w.sub.review),
            wk.on_action_tx(dispatch_review_command),
        ),
        ActiveSurface::Artifacts => crate::artifact_panel::view::<WorkbenchState>(
            state,
            theme,
            wk.read(|w| &w.sub.artifacts),
            wk.on_action_tx(dispatch_artifact_command),
        ),
        ActiveSurface::SyntaxStudio => {
            let avail_width = estimated_pane_width(window, pane_slot);
            render_syntax_studio_surface(state, window_view, wk, avail_width, theme, overlays)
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
            let projection_slot = if is_md && pane_slot.is_none() && !actions::writing(window) {
                let target = (doc_id, pane_slot);
                let (proj, proj_ctrl) =
                    crate::view::projection_control(wk, window_view, target, theme, overlays);
                if is_focused && !window.sub.session_mode.is_quick_note() && !window.search_open {
                    let compact_actions = estimated_pane_width(window, pane_slot) < 560.0;
                    let formatter_enabled = window
                        .settings_panel
                        .applied_settings()
                        .plugins
                        .enabled(plugin_ids::FORMATTER);
                    let is_read_only = matches!(proj, pica_editor::ProjectionPolicy::Reading);
                    let mut right_tools = row().shrink_by(0.0).items_center().gap(4.0);
                    if formatter_enabled && !is_read_only {
                        let fmt_label = tr("shell.format_short");
                        let fmt_shortcut = if cfg!(target_os = "macos") {
                            "⌥⇧F"
                        } else {
                            "Alt+Shift+F"
                        };
                        right_tools = right_tools.child(location_tool_btn(
                            "format-doc-btn",
                            &glyphs::SPARKLE,
                            fmt_label.clone(),
                            format!("{fmt_label} ({fmt_shortcut})"),
                            compact_actions,
                            theme,
                            wk.on_tx(|s, k, tx| {
                                format_active_document_with_feedback(s, k, tx);
                            }),
                        ));
                    }
                    let hist_label = tr("history.button");
                    let hist_btn = location_tool_btn(
                        "history-open-btn",
                        &crate::local_history::ICON_HISTORY,
                        hist_label.clone(),
                        hist_label,
                        compact_actions,
                        theme,
                        wk.on_tx(crate::workbench_host::open_local_history_dialog),
                    );
                    Some(right_tools.child(hist_btn).child(proj_ctrl))
                } else {
                    Some(proj_ctrl)
                }
            } else {
                None
            };
            let loc = (!crate::view::tab_is_title(window_view, doc_id)).then(|| {
                location_bar_for_path(
                    state,
                    wk,
                    rel_path,
                    save_state,
                    is_md,
                    projection_slot,
                    pane_slot,
                    theme,
                )
            });
            let conflict_banner = disk_conflict_banner_view(state, window_view, wk, doc_id, theme);
            col()
                .key("document-surface-col")
                .motion(rune::Spring::NONE)
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .children(loc)
                .child(conflict_banner)
                .child(crate::view::document_view(
                    state,
                    window_view,
                    wk,
                    doc_id,
                    pane_slot,
                    theme,
                    window.display_scale.max(1.0),
                    overlays,
                ))
        }
    }
}

fn location_tool_btn(
    key: &'static str,
    glyph: &'static Icon,
    label: String,
    tip: String,
    compact: bool,
    theme: WorkbenchTheme,
    on_press: impl Fn(&mut WorkbenchState, &mut Tx) + 'static,
) -> El {
    let mut btn = button_base(key, label.clone(), theme)
        .help(tip)
        .h(24.0)
        .px(if compact { 5.5 } else { 7.0 })
        .gap(4.0)
        .items_center()
        .radius(5.0)
        .on_press(on_press)
        .child(icon(glyph, 13.0).color(theme.muted));
    if !compact {
        btn = btn.child(
            text(label)
                .font(theme.caption)
                .color(theme.muted)
                .a11y_hidden(),
        );
    }
    btn
}

pub(super) fn doc_action_toast_view(
    window_key: &str,
    kind: DocFlashKind,
    top_offset: f32,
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
    let wk = WinKey::new(window_key);
    let pill = crate::theme::frosted_surface(
        row()
            .key("doc-action-toast")
            .role("status")
            .label(label.clone())
            .cursor(Cursor::Pointer)
            .min_h(30.0)
            .max_w(320.0)
            .min_w(0.0)
            .px(12.0)
            .py(4.0)
            .gap(7.0)
            .items_center()
            .hover_fill(theme.raised.alpha(if theme.dark { 0.96 } else { 0.98 }))
            .on_press(wk.on_state(dismiss_doc_flash))
            .child(icon(glyph, 13.0).color(tone).shrink_by(0.0))
            .child(
                text(label)
                    .font(theme.label_sm)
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
        .pin(Some(0.0), Some(top_offset), Some(0.0), None)
        .justify_center()
        .wheel_passes_below()
        .child(pill)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn location_bar_for_path(
    state: &WorkbenchState,
    wk: &WinKey,
    relative_path: &str,
    save_state: Option<DocumentSaveState>,
    _is_markdown: bool,
    projection_slot: Option<El>,
    pane_slot: Option<crate::dock::PaneSlotId>,
    theme: WorkbenchTheme,
) -> El {
    let Some(window) = state.windows.get(wk.as_str()) else {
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
    crate::document_location::view_with_projection::<WorkbenchState>(
        &props,
        projection_slot,
        theme,
        wk.on_action_tx(dispatch_location_action),
    )
}

/// Renders the top Disk Conflict banner when the active document diverged on disk
/// and the user has not explicitly hidden the notice.
pub(super) fn disk_conflict_banner_view(
    _state: &WorkbenchState,
    window_view: &WindowView<'_>,
    wk: &WinKey,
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
    let saving = window.sub.recovery.backing_up(doc_id);
    let msg = crate::i18n::tr_fmt!("shell.disk_conflict", name => name);
    let kit = theme.kit();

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
                        .on_press(wk.on_state(move |s, k| {
                            crate::workbench_host::open_disk_comparison_for(s, k, doc_id);
                        }))
                        .build(&kit)
                        .key("disk-conflict-compare"),
                )
                .child(
                    Button::new(tr(if saving {
                        "recovery.busy"
                    } else {
                        "shell.load_disk"
                    }))
                    .disabled(saving)
                    .variant(ButtonVariant::Neutral)
                    .on_press(wk.on_tx(move |s, k, tx| {
                        crate::workbench_host::load_disk_for_conflict(s, k, doc_id, tx);
                    }))
                    .build(&kit)
                    .key("disk-conflict-load-disk"),
                )
                .child(
                    Button::new(tr("shell.save_as"))
                        .variant(ButtonVariant::Outline)
                        .on_press(wk.on_tx(move |s, k, tx| {
                            crate::workbench_host::open_save_as_dialog(s, k, Some(doc_id), tx);
                        }))
                        .build(&kit)
                        .key("disk-conflict-save-as"),
                )
                .child(
                    Button::new(tr("shell.hide_conflict_notice"))
                        .variant(ButtonVariant::Ghost)
                        .on_press(wk.on_state(move |s, k| {
                            crate::workbench_host::hide_conflict_banner(s, k, doc_id);
                        }))
                        .build(&kit)
                        .key("disk-conflict-hide"),
                ),
        )
}

/// Builds the Backup & Sync Settings card dynamically when the official
/// `backup_sync` plugin is enabled in the settings draft.
pub(crate) fn build_backup_settings_card(
    window_view: &WindowView<'_>,
    window_key: &str,
    theme: WorkbenchTheme,
) -> Option<El> {
    let window = window_view.window;
    if window.settings_panel.effective_section()
        != Some(crate::settings_sections::SettingsSection::Backup)
    {
        return None;
    }
    let wk = WinKey::new(window_key);
    Some(crate::sync_panel::settings_card_view::<WorkbenchState>(
        &window.sub.sync_panel,
        theme,
        wk.lens(|w| &mut w.sub.sync_panel),
    ))
}
