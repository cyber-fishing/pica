//! Root modal, popover, context-menu, and toast overlay mounting.

mod dialogs_status;
mod editor_popovers;
mod tab_menus;

#[allow(unused_imports)]
pub(crate) use self::editor_popovers::apply_editor_quickfix_popover;
#[allow(unused_imports)]
pub(super) use self::tab_menus::menu_row_item;

#[allow(unused_imports)]
use self::{dialogs_status::*, editor_popovers::*, tab_menus::*};
#[allow(unused_imports)]
use super::{dock_view::*, modals::*, *};
use crate::state::WinKey;

pub(super) struct AnchoredMenuConfig<'a> {
    pub(super) backdrop_key: &'static str,
    pub(super) card_key: &'static str,
    pub(super) role: &'static str,
    pub(super) label: String,
    pub(super) anchor_key: &'a str,
    pub(super) align: rune::Align,
    pub(super) width: f32,
    pub(super) max_width: Option<f32>,
    pub(super) radius: f32,
    pub(super) scroll_key: &'static str,
    pub(super) scrollbar_key: &'static str,
    pub(super) max_height: f32,
    pub(super) absorb_card_press: bool,
}

/// Shared frosted anchored scrollable menu/popover shell used by Location Siblings,
/// Open Tabs Overflow, and Code Language Picker overlays.
pub(super) fn anchored_menu_overlay(
    cfg: AnchoredMenuConfig<'_>,
    header: Option<El>,
    list: El,
    theme: WorkbenchTheme,
    on_dismiss: impl Fn(&mut WorkbenchState) + 'static,
    overlays: &mut Vec<El>,
) {
    let mut inner = col()
        .key(cfg.card_key)
        .role(cfg.role)
        .label(cfg.label)
        .w(cfg.width)
        .clip_rounded(cfg.radius);
    if let Some(mw) = cfg.max_width {
        inner = inner.max_w(mw);
    }
    if cfg.absorb_card_press {
        inner = inner.on_press(|_s: &mut WorkbenchState, tx: &mut rune::Tx| tx.live_only());
    }
    if let Some(hdr) = header {
        inner = inner.child(hdr);
    }
    inner = inner.child(
        rune_kit::scroll_bar(&theme.kit(), cfg.scroll_key, cfg.scrollbar_key, list)
            .w_full()
            .max_h(cfg.max_height),
    );
    let card = crate::theme::frosted_surface(inner, theme, cfg.radius)
        .anchored_fit(cfg.anchor_key, rune::Side::Bottom, cfg.align, 4.0)
        .anchored_margin(8.0);
    overlays.push(
        col()
            .key(cfg.backdrop_key)
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .on_press(on_dismiss),
    );
    overlays.push(card);
}

/// Mounts all floating modal dialogs, drawers, popovers, and the Toast stack
/// into `overlays` for `rune_kit::root`.
pub(crate) fn mount_overlays(
    state: &WorkbenchState,
    window_view: &WindowView<'_>,
    cx: &mut Cx<WorkbenchState>,
    window_key: &str,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) {
    let window = window_view.window;
    let applied = window.settings_panel.applied_settings();
    let plugins: &PluginSettings = &applied.plugins;
    let wk = WinKey::new(window_key);

    if window.file_menu_open
        && window.sub.session_mode.is_single_file()
        && effective_surface(window) == ActiveSurface::Document
    {
        use crate::document_location::LocationAction;
        let mut list = col()
            .w_full()
            .padding(6.)
            .gap(3.)
            .on_escape(wk.on_win_tx(|w, _| w.file_menu_open = false));
        for (key, label, action) in [
            (
                "location-promote-workspace",
                "shell.open_folder_as_workspace",
                LocationAction::PromoteToWorkspace,
            ),
            (
                "location-move-workspace",
                "shell.move_to_workspace",
                LocationAction::MoveToWorkspace,
            ),
        ] {
            list = list.child(
                button_base(key, tr(label), theme)
                    .role("menuitem")
                    .w_full()
                    .px(10.)
                    .h(32.)
                    .items_center()
                    .hover(theme.hover)
                    .radius(6.)
                    .child(text(tr(label)).font(theme.ui).color(theme.ink))
                    .on_press(wk.on_tx(move |s, k, tx| {
                        s.with_window_mut(k, |w| w.file_menu_open = false);
                        dispatch_location_action(s, k, action.clone(), tx);
                    })),
            );
        }
        anchored_menu_overlay(
            AnchoredMenuConfig {
                backdrop_key: "file-menu-backdrop",
                card_key: "file-menu",
                role: "menu",
                label: tr("shell.single_file_badge"),
                anchor_key: "location-mode-single-file",
                align: rune::Align::Start,
                width: 250.,
                max_width: None,
                radius: 10.,
                scroll_key: "file-menu-list",
                scrollbar_key: "file-menu-scrollbar",
                max_height: 160.,
                absorb_card_press: true,
            },
            None,
            list,
            theme,
            wk.on_win(|w| w.file_menu_open = false),
            overlays,
        );
    }
    // 1. Quick Open (`Mod+P`)
    if window.sub.quick_open.is_open()
        && let Some(el) = crate::quick_open::view_with_width::<WorkbenchState>(
            &window.sub.quick_open,
            theme,
            true,
            window.sub.viewport_width,
            wk.lens(|w| &mut w.sub.quick_open),
            wk.on_action_tx(dispatch_quick_open_action),
            wk.on_win_tx(|w, tx| {
                w.sub.quick_open.close();
                crate::window::shortcuts::restore_surface_focus(w, tx);
            }),
        )
    {
        overlays.push(el);
    }

    // 2. Command Palette (`Mod+Shift+P` / `Mod+K`)
    if window.palette.is_open() {
        overlays.push(crate::view::palette_view(window_view, cx));
    }

    // 3. Single-Document Export Drawer (`document_export` plugin)
    if window.sub.export_panel.is_open() {
        let actions = ExportPanelActions::<WorkbenchState> {
            start: wk.rc_on_tx(|s, k, _| {
                s.with_window_ctx(k, |ctx| {
                    let _ = ctx.window.sub.export_panel.start_export(ctx.workspace);
                });
            }),
            confirm_overwrite: wk.rc_on_tx(|s, k, _| {
                s.with_window_ctx(k, |ctx| {
                    ctx.window.sub.export_panel.confirm_overwrite(ctx.workspace);
                });
            }),
            open_settings: wk.rc_on_tx(|s, k, tx| {
                s.with_window_mut(k, |w| {
                    w.sub.export_panel.close();
                    w.settings_panel.clear_search();
                    w.settings_panel
                        .set_active_section(crate::settings_sections::SettingsSection::Export);
                });
                crate::workbench_host::dispatch_command_effect(
                    s,
                    k,
                    crate::commands::CommandEffect::Settings,
                    tx,
                );
            }),
            close: Rc::new(wk.on_win_tx(|w, tx| {
                w.sub.export_panel.close();
                crate::window::shortcuts::restore_surface_focus(w, tx);
            })),
        };
        if let Some(panel_el) = crate::export_panel::view::<WorkbenchState>(
            &window.sub.export_panel,
            theme,
            wk.lens(|w| &mut w.sub.export_panel),
            actions,
            overlays,
        ) {
            overlays.push(panel_el);
        }
    }

    // 4. Site Visibility Dialog (`site_publishing` plugin)
    if window.sub.site_visibility.is_open() {
        crate::site_visibility::view::<WorkbenchState>(
            &window.sub.site_visibility,
            theme,
            wk.read(|w| &w.sub.site_visibility),
            wk.lens(|w| &mut w.sub.site_visibility),
            SiteVisibilityActions {
                on_saved: wk.rc_on_tx(|s, k, _| {
                    s.with_window_ctx(k, |ctx| {
                        let site_enabled = ctx
                            .applied_settings()
                            .plugins
                            .enabled(plugin_ids::SITE_PUBLISHING);
                        ctx.window.sub.site_export.on_visibility_saved();
                        ctx.window
                            .sub
                            .files_panel
                            .sync_from_session(ctx.workspace, site_enabled);
                    });
                }),
                on_cancelled: Rc::new(wk.on_win(|w| w.sub.site_export.on_visibility_cancelled())),
            },
            overlays,
        );
    }

    // 5. Static Site Export Confirmation & Progress Dialog
    crate::site_export::view::<WorkbenchState>(
        &window.sub.site_export,
        theme,
        wk.lens(|w| &mut w.sub.site_export),
        SiteExportActions {
            on_manage: {
                let k = wk.clone();
                Rc::new(move |s, root, config, tx| {
                    s.with_window_mut(&k, |w| {
                        if let Err(err) = w.sub.site_visibility.open_async(root, config) {
                            w.sub.toasts.push_error(err, tx.clock(), Some(tx));
                        }
                    });
                })
            },
            on_terminal: {
                let k = wk.clone();
                Rc::new(move |s, ev, tx| {
                    let toast = crate::site_export::terminal_toast(&ev);
                    s.toast_info(&k, toast.message, tx);
                })
            },
        },
        overlays,
    );

    // 6. Disk Conflict / Crash Recovery Comparison Dialog
    if window.sub.comparison.is_open() {
        crate::comparison::view::<WorkbenchState>(
            state,
            &window.sub.comparison,
            theme,
            overlays,
            wk.read(|w| &w.sub.comparison),
            wk.lens(|w| &mut w.sub.comparison),
            wk.on_action_tx(dispatch_comparison_resolution),
        );
    }

    // 7. Feishu Sync Modals (`feishu` plugin)
    if plugins.enabled(plugin_ids::FEISHU) {
        crate::feishu_panel::modal_view::<WorkbenchState>(
            state,
            theme,
            wk.read(|w| &w.sub.feishu),
            wk.lens(|w| &mut w.sub.feishu),
            wk.on_tx(|s, k, tx| {
                let cli_path = &s.applied_settings(k).feishu.cli_path;
                let actions = s
                    .with_window_ctx(k, |ctx| {
                        ctx.window.sub.feishu.drain(ctx.workspace, cli_path)
                    })
                    .unwrap_or_default();
                for act in actions {
                    dispatch_feishu_action(s, k, act, tx);
                }
            }),
            overlays,
        );
    }

    // 8. GitHub Sign-In / Create Repo / Publish Docs Site Dialogs
    if plugins.enabled(plugin_ids::GITHUB) {
        state
            .app
            .github
            .overlays_view(theme, overlays, |s: &mut WorkbenchState| &mut s.app.github);
    }

    // 9. 5-Step Schema-Driven Publish Wizard (`site_publishing` plugin)
    if plugins.enabled(plugin_ids::SITE_PUBLISHING) {
        window.sub.publish_wizard.overlay_view::<WorkbenchState, _>(
            theme,
            overlays,
            wk.lens(|w| &mut w.sub.publish_wizard),
        );
    }

    let doc_surface_active = effective_surface(window) == ActiveSurface::Document;
    let active_doc = window.active_document_id();
    // 10. Diagnostic QuickFix Popover (`markdown_checks` plugin)
    if doc_surface_active
        && plugins.enabled(plugin_ids::MARKDOWN_CHECKS)
        && let Some(popover) = &window.sub.quickfix_popover
        && active_doc == Some(popover.doc_id)
        && window.sub.problems.active_doc_id() == Some(popover.doc_id)
        && let Some(row) = window
            .sub
            .problems
            .active_rows()
            .get(popover.diagnostic_index)
    {
        let diag_idx = popover.diagnostic_index;
        let target_doc_id = popover.doc_id;
        let target_pane_id = popover.pane_id;
        let target_read_only = state
            .workspace
            .document(target_doc_id)
            .and_then(|doc| doc.pane(target_pane_id))
            .is_none_or(|pane| pane.projection().is_read_only());
        let k_dismiss = wk.clone();
        overlays.push(
            crate::editor_decorations::quickfix_popover_view::<WorkbenchState>(
                &popover.anchor_key,
                &row.diagnostic,
                target_read_only,
                theme,
                wk.on_action_tx(move |s, k, fix_index, tx| {
                    let res = apply_editor_quickfix_popover(
                        s,
                        k,
                        target_doc_id,
                        target_pane_id,
                        diag_idx,
                        fix_index,
                    );
                    if let Some(Err(err)) = res {
                        s.toast_error(k, err.to_string(), tx);
                    }
                    s.with_window_mut(k, |w| w.sub.quickfix_popover = None);
                }),
                wk.on_win_tx(|w, _| w.sub.quickfix_popover = None),
            )
            .on_any_press(move |s: &mut WorkbenchState, _btn, ev, _tx| {
                let inside = (0.0..=ev.w).contains(&ev.x) && (0.0..=ev.h).contains(&ev.y);
                if !inside {
                    s.with_window_mut(&k_dismiss, |w| w.sub.quickfix_popover = None);
                }
            }),
        );
    }

    // 10b. Spell & Grammar QuickFix Popover (`El::anchored_fit` frosted card)
    if doc_surface_active
        && let Some(popover) = window.sub.spell.popover().cloned()
        && active_doc == Some(popover.doc_id)
    {
        let target_doc_id = popover.doc_id;
        let target_pane_id = popover.pane_id;
        let target_rev = popover.revision;
        let target_range = popover.diagnostic.range.clone();
        let target_matched = popover.diagnostic.matched_text.clone();
        let target_read_only = state
            .workspace
            .document(target_doc_id)
            .and_then(|doc| doc.pane(target_pane_id))
            .is_none_or(|pane| pane.projection().is_read_only());
        let k_dismiss = wk.clone();
        overlays.push(
            crate::spell_host::spell_quickfix_popover_view::<WorkbenchState>(
                &popover,
                target_read_only,
                theme,
                wk.on_action_tx(move |s, k, replacement: String, tx| {
                    let applied_ok = s.workspace.document_mut(target_doc_id).is_some_and(|doc| {
                        crate::spell_host::apply_spell_quickfix_replacement(
                            doc,
                            target_pane_id,
                            target_rev,
                            target_range.clone(),
                            &target_matched,
                            &replacement,
                            &pica_markdown::SpellRangeOptions::default(),
                            pica_buffer::Timestamp::from_millis(
                                (tx.clock().max(0.0) * 1000.0) as u64,
                            ),
                        )
                    });
                    s.with_window_mut(k, |w| {
                        w.sub.spell.close_popover();
                    });
                    if applied_ok {
                        s.notify_document_mutated(k, target_doc_id);
                        tx.focus(crate::view::EDITOR_KEY, false);
                    }
                }),
                wk.on_action_tx(|s, k, word: String, _| {
                    s.with_window_mut(k, |w| {
                        w.sub.spell.ignore_once(&word);
                    });
                }),
                wk.on_action_tx(|s, k, word: String, tx| {
                    let err = s
                        .with_window_mut(k, |w| w.sub.spell.add_user_word(&word).err())
                        .flatten();
                    if let Some(e) = err {
                        s.toast_error(k, e.to_string(), tx);
                    }
                }),
                wk.on_win_tx(|w, _| {
                    w.sub.spell.close_popover();
                }),
            )
            .on_any_press(move |s: &mut WorkbenchState, _btn, ev, _tx| {
                let inside = (0.0..=ev.w).contains(&ev.x) && (0.0..=ev.h).contains(&ev.y);
                if !inside {
                    s.with_window_mut(&k_dismiss, |w| {
                        w.sub.spell.close_popover();
                    });
                }
            }),
        );
    }

    // 10a. Footnote & Glossary Term Popover (`El::anchored_fit` frosted card)
    if doc_surface_active
        && let Some(popover) = &window.sub.definition_popover
        && popover.doc_id.is_none_or(|d| active_doc == Some(d))
    {
        let expected_doc = popover.doc_id;
        let math_opt = plugins
            .enabled(plugin_ids::MATH_PREVIEW)
            .then_some((&state.app.islands.math, window.display_scale.max(1.0)));
        let k_dismiss = wk.clone();
        overlays.push(
            crate::definitions::definition_popover_view::<WorkbenchState>(
                popover,
                math_opt,
                theme,
                crate::definitions::PopoverActions {
                    on_jump: Box::new(wk.on_action_tx(move |s, k, offset, tx| {
                        let jumped = {
                            use crate::state::WindowHost as _;
                            s.route(k, |w| {
                                if expected_doc.is_none_or(|d| w.active_document() == Some(d)) {
                                    w.select_buffer_range(offset..offset, false);
                                    true
                                } else {
                                    false
                                }
                            })
                            .unwrap_or(false)
                        };
                        s.with_window_mut(k, |w| w.sub.definition_popover = None);
                        if jumped {
                            tx.focus(crate::view::EDITOR_KEY, false);
                            crate::view::scroll_to_caret_smooth(s, k, tx);
                        }
                    })),
                    on_open_note: Box::new(wk.on_action_tx(|s, k, path_str: String, tx| {
                        s.with_window_mut(k, |w| w.sub.definition_popover = None);
                        open_glossary_note_path(s, k, &path_str, tx);
                    })),
                    on_toggle_mastered: {
                        let k = wk.clone();
                        Box::new(move |s, path_str, next_mastered, tx| {
                            toggle_glossary_note_mastered(s, &k, &path_str, next_mastered, tx);
                        })
                    },
                    on_save_to_vault: {
                        let k = wk.clone();
                        Box::new(move |s, term, summary, tx| {
                            save_glossary_term_to_vault(s, &k, &term, &summary, tx);
                        })
                    },
                    on_close: Box::new(wk.on_win_tx(|w, _| w.sub.definition_popover = None)),
                },
            )
            .on_any_press(move |s: &mut WorkbenchState, _btn, ev, _tx| {
                let inside = (0.0..=ev.w).contains(&ev.x) && (0.0..=ev.h).contains(&ev.y);
                if !inside {
                    s.with_window_mut(&k_dismiss, |w| w.sub.definition_popover = None);
                }
            }),
        );
    }

    // 10a1. Standalone Glossary Vault Browser & Search Modal
    if window.sub.glossary_browser.open {
        let k_mut = wk.clone();
        let k_master = wk.clone();
        overlays.push(crate::glossary_panel::glossary_browser_overlay_view::<
            WorkbenchState,
        >(
            &window.sub.glossary_browser,
            &window.sub.workspace_glossary_records,
            theme,
            crate::glossary_panel::GlossaryBrowserActions {
                mutate: Rc::new(move |s: &mut WorkbenchState, f| {
                    s.with_window_mut(&k_mut, |w| f(&mut w.sub.glossary_browser));
                }),
                edit_query: wk.rc_lens(|w| &mut w.sub.glossary_browser.query),
                on_open_note: Rc::new(wk.on_action_tx(|s, k, path_str: String, tx| {
                    s.with_window_mut(k, |w| w.sub.glossary_browser.close());
                    open_glossary_note_path(s, k, &path_str, tx);
                })),
                on_toggle_mastered: Rc::new(move |s, path_str, next_mastered, tx| {
                    toggle_glossary_note_mastered(s, &k_master, &path_str, next_mastered, tx);
                }),
                on_close: Rc::new(wk.on_win_tx(|w, tx| {
                    w.sub.glossary_browser.close();
                    crate::window::shortcuts::restore_surface_focus(w, tx);
                })),
            },
        ));
    }

    // 10a2. Local History Timeline & Three-View Editorial Diff
    if window.sub.history_ui.open
        && let Some(doc_id) = window.active_document_id()
        && let Some(rel_path) = state.workspace.document_path(doc_id)
        && let Some(doc) = state.workspace.document(doc_id)
    {
        let doc_title = rel_path.file_name().to_owned();
        let read_only = window
            .active_pane_id(doc_id)
            .and_then(|pid| doc.pane(pid))
            .is_some_and(|p| p.projection() == pica_editor::ProjectionPolicy::Reading);
        overlays.push(crate::local_history::local_history_overlay_view::<
            WorkbenchState,
        >(
            &doc_title,
            (doc_id, doc),
            (&window.sub.local_history, rel_path.as_str()),
            window.sub.viewport_width,
            &window.sub.history_ui,
            read_only,
            theme,
            wk.on_win_tx(|w, tx| {
                w.sub.history_ui.dismiss();
                crate::window::shortcuts::restore_surface_focus(w, tx);
            }),
            wk.on_action_tx(crate::workbench_host::handle_history_action),
        ));
    }

    // 10b. Move Quick Note / Single File to Workspace Modal
    if let Some(modal) = window.sub.move_to_workspace_modal.as_ref() {
        overlays.push(move_to_workspace_modal_view(
            state, window, modal, window_key, theme,
        ));
    }

    // 10b2. Document Location Breadcrumb Sibling Switcher Popover
    if let Some(popover) = window.sub.location_siblings.as_ref() {
        mount_location_siblings_popover(popover, &wk, theme, overlays);
    }

    // 10b3. Code Block Language Picker Popover
    if let Some(popover) = window.sub.code_lang_popover.as_ref() {
        mount_code_lang_popover(popover, &wk, theme, overlays);
    }

    // 10c. Discard Recovery Draft, Unsaved Changes & Plugin Permission Approval (`DecisionCard`)
    if let Some(draft) = window.sub.discard_recovery_confirm.as_ref() {
        mount_discard_recovery_dialog(&draft.path, &wk, theme, overlays);
    }
    if let Some(prompt) = window.sub.unsaved_prompt.clone() {
        mount_unsaved_prompt_dialog(state, &prompt, &wk, theme, overlays);
    }
    if let Some(modal) = window.sub.plugin_approval_modal.as_ref() {
        let k_ok = wk.clone();
        let k_deny = wk.clone();
        overlays.push(crate::plugin_approval_ui::decision_card_modal::<
            WorkbenchState,
        >(
            modal,
            theme,
            move |s, tx| {
                let outcome = s.with_window_mut(&k_ok, |w| {
                    let active = w.sub.plugin_approval_modal.as_ref()?;
                    match active.try_approve(w.sub.external_plugins.approvals_mut()) {
                        Ok(true) => {
                            let plugin_id = active.plugin_id.clone();
                            let pending = active.pending_command.clone();
                            w.sub.plugin_approval_modal = None;
                            crate::window::shortcuts::restore_surface_focus(w, tx);
                            Some(Ok((plugin_id, pending)))
                        }
                        Ok(false) => None, // SettleGuard still active
                        Err(err) => Some(Err(err.to_string())),
                    }
                });
                match outcome.flatten() {
                    Some(Ok((plugin_id, Some(cmd_id)))) => {
                        s.invoke_external_plugin_command(&k_ok, &plugin_id, &cmd_id, tx);
                    }
                    Some(Ok((_, None))) | None => {}
                    Some(Err(msg)) => s.toast_error(&k_ok, msg, tx),
                }
            },
            move |s, tx| {
                s.with_window_mut(&k_deny, |w| {
                    w.sub.plugin_approval_modal = None;
                    crate::window::shortcuts::restore_surface_focus(w, tx);
                });
            },
        ));
    }

    // 10d. Tab Right-Click Context Menu (`tabs.*`)
    if let Some(ctx_menu) = window.sub.tab_context_menu.clone() {
        mount_tab_context_menu_overlay(state, window_view, &wk, &ctx_menu, theme, overlays);
    }

    // 10e. Open Tabs Overflow Dropdown (`shell.tab_overflow`)
    if let Some(ov_slot) = window.sub.tab_overflow_open {
        mount_tab_overflow_overlay(window_view, &wk, ov_slot, theme, overlays);
    }

    // 10f. Compact dismissible floating pill for non-save window status notices
    mount_status_notice_pill(window_view, &wk, theme, overlays);

    // 11. Unified Top-Center Micro-Toast (instant confirmations: Save, Format, Export done, Copy...)
    // Leave the top row clickable while conflict or review actions are present.
    let has_banner = window
        .active_document_id()
        .is_some_and(|id| window.sub.autosave.is_conflicted(id))
        || !state.app.inline_review.is_empty()
        || window.sub.collision_ui.active_doc_has_banner;
    let toast_top_offset = crate::window::titlebar_band_height(cx.chrome_insets()) + 10.0;
    if let Some(top_pill) = window.sub.toasts.top_center_view::<WorkbenchState>(
        theme,
        toast_top_offset,
        wk.lens(|w| &mut w.sub.toasts),
        wk.on_action_tx(dispatch_result_action),
    ) {
        overlays.push(if has_banner {
            top_pill.pin(
                Some(0.),
                None,
                Some(0.),
                Some(crate::status_chrome::STATUS_BAR_HEIGHT + 12.),
            )
        } else {
            top_pill
        });
    } else if let Some(flash) = window.sub.doc_flash {
        let flash_pill = doc_action_toast_view(window_key, flash.kind, toast_top_offset, theme);
        overlays.push(if has_banner {
            flash_pill.pin(
                Some(0.),
                None,
                Some(0.),
                Some(crate::status_chrome::STATUS_BAR_HEIGHT + 12.),
            )
        } else {
            flash_pill
        });
    }

    // 12. Bottom-Right Live Progress Cards (long-running active tasks) + Actionable Warnings/Errors
    overlays.push(crate::status_chrome::bottom_right_status_stack_view::<
        WorkbenchState,
    >(
        &window.sub.toasts,
        &window.sub.tasks,
        theme,
        window.sub.toasts.last_clock(),
        wk.lens(|w| &mut w.sub.toasts),
        wk.on_action_tx(dispatch_result_action),
        wk.on_action_tx(dispatch_status_action),
    ));
}
