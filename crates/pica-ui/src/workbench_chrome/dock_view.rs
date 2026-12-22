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

mod pane;
use pane::render_dock_pane;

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
            crate::view::document_view_for_studio_preview(
                state,
                window_view,
                wk,
                doc_id,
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
        ActiveSurface::FolderBrowser => crate::folders::view_with_nav::<WorkbenchState>(
            state,
            theme,
            window.sub.dock.history.has_previous(),
            window.sub.dock.history.has_next(),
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
            let slot = pane_slot.unwrap_or(window.sub.dock.active_pane);
            let Some(tab) = window.sub.resource_tab(slot, path) else {
                return empty_with_drop();
            };
            let p_mut = path.clone();
            let k_mut = wk.clone();
            let key_prefix = window.pane_key_prefix(pane_slot);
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
            let viewer = crate::resource_viewer::view_scoped::<WorkbenchState>(
                &key_prefix,
                tab,
                theme,
                move |s| {
                    s.windows
                        .get_mut(k_mut.as_str())
                        .and_then(|w| w.sub.resource_tab_mut(slot, &p_mut))
                        .unwrap_or_else(|| unreachable!("resource tab exists"))
                },
                wk.on_action_tx(dispatch_resource_action),
            );
            col().w_full().grow(1.0).min_h(0.0).child(loc).child(viewer)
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
                } else if state.app.save_flow.is_saving(doc_id) {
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
                            &crate::status_chrome::ICON_PENCIL,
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
            let surface_prefix = window.pane_key_prefix(pane_slot);
            let conflict_banner =
                disk_conflict_banner_view(state, window_view, wk, doc_id, &surface_prefix, theme);
            col()
                .key(format!("{surface_prefix}document-surface-col"))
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
    let (leading, label) = match kind {
        DocFlashKind::Saved => (
            crate::status_chrome::save_status_circle(
                crate::status_chrome::SaveIndicatorKind::Saved,
                theme,
            ),
            tr("save_state.saved"),
        ),
        DocFlashKind::Formatted => (
            icon(&glyphs::CHECK, 13.0).color(theme.saved).shrink_by(0.0),
            tr("shell.formatted"),
        ),
        DocFlashKind::AlreadyFormatted => (
            icon(&glyphs::CHECK, 13.0).color(theme.saved).shrink_by(0.0),
            tr("shell.format_unchanged"),
        ),
        DocFlashKind::ReadOnly => (
            icon(&glyphs::LOCK, 13.0)
                .color(theme.warning)
                .shrink_by(0.0),
            tr("shell.format_read_only"),
        ),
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
            .hover_fill(theme.raised)
            .on_press(wk.on_state(dismiss_doc_flash))
            .child(leading)
            .child(
                text(label)
                    .font(theme.label_sm)
                    .color(theme.ink)
                    .truncate()
                    .min_w(0.0)
                    .shrink(),
            ),
        theme,
        8.0,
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
    let key_prefix = window.pane_key_prefix(pane_slot);
    let pane_ref = pane_slot
        .and_then(|s| window.sub.dock.panes.get(&s))
        .or_else(|| window.sub.dock.active());
    let is_preview = pane_ref.is_some_and(|p| p.active_tab().is_some_and(|t| p.is_preview(t)));
    let mode = match window.sub.session_mode {
        crate::workbench_host::WindowSessionMode::Workspace => LocationBarMode::Workspace,
        crate::workbench_host::WindowSessionMode::SingleFile { .. } => LocationBarMode::SingleFile,
        crate::workbench_host::WindowSessionMode::QuickNote { .. } => LocationBarMode::QuickNote,
    };
    let props = LocationBarProps {
        workspace_name,
        relative_path: relative_path.to_owned(),
        return_origin: pane_ref
            .and_then(|p| p.return_origin.clone())
            .or_else(|| window.sub.return_origin.clone()),
        can_go_back: window.sub.dock.history.has_previous(),
        previous_is_folder: matches!(
            window.sub.dock.history.previous(),
            Some(crate::dock::NavPlace::Folder { .. })
        ),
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
    key_prefix: &str,
    theme: WorkbenchTheme,
) -> El {
    let window = window_view.window;
    if !window.sub.autosave.is_conflicted(doc_id)
        || window.sub.hidden_conflict_docs.contains(&doc_id)
    {
        return el().key(format!("{key_prefix}disk-conflict-banner-empty"));
    }
    let name = window_view
        .document_path(doc_id)
        .map_or("Document", |p| p.file_name());
    let saving = window.sub.recovery.backing_up(doc_id);
    let msg = crate::i18n::tr_fmt!("shell.disk_conflict", name => name);
    let kit = theme.kit();

    let (_, warn_bg) = theme.callout_colors(crate::theme::CalloutFamily::Warning);
    row()
        .key(format!("{key_prefix}disk-conflict-banner"))
        .role("alert")
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(10.0)
        .items_center()
        .justify_between()
        .fill(warn_bg)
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
                        .key(format!("{key_prefix}disk-conflict-message"))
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
                        .key(format!("{key_prefix}disk-conflict-compare")),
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
                    .key(format!("{key_prefix}disk-conflict-load-disk")),
                )
                .child(
                    Button::new(tr("shell.save_as"))
                        .variant(ButtonVariant::Outline)
                        .on_press(wk.on_tx(move |s, k, tx| {
                            crate::workbench_host::open_save_as_dialog(s, k, Some(doc_id), tx);
                        }))
                        .build(&kit)
                        .key(format!("{key_prefix}disk-conflict-save-as")),
                )
                .child(
                    Button::new(tr("shell.hide_conflict_notice"))
                        .variant(ButtonVariant::Ghost)
                        .on_press(wk.on_state(move |s, k| {
                            crate::workbench_host::hide_conflict_banner(s, k, doc_id);
                        }))
                        .build(&kit)
                        .key(format!("{key_prefix}disk-conflict-hide")),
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
