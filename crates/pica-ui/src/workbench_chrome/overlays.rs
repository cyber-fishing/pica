//! Root modal, popover, context-menu, and toast overlay mounting.

#[allow(unused_imports)]
use super::{dock_view::*, modals::*, *};
use crate::state::WinKey;

struct AnchoredMenuConfig<'a> {
    backdrop_key: &'static str,
    card_key: &'static str,
    role: &'static str,
    label: String,
    anchor_key: &'a str,
    align: rune::Align,
    width: f32,
    max_width: Option<f32>,
    radius: f32,
    scroll_key: &'static str,
    scrollbar_key: &'static str,
    max_height: f32,
    absorb_card_press: bool,
}

/// Shared frosted anchored scrollable menu/popover shell used by Location Siblings,
/// Open Tabs Overflow, and Code Language Picker overlays.
fn anchored_menu_overlay(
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
                tx.focus(crate::view::EDITOR_KEY, false);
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
                crate::workbench_host::dispatch_command_effect(
                    s,
                    k,
                    crate::commands::CommandEffect::Settings,
                    tx,
                );
            }),
            close: Rc::new(wk.on_win_tx(|w, tx| {
                w.sub.export_panel.close();
                tx.focus(crate::view::EDITOR_KEY, false);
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
                let cli_path = s.applied_settings(k).feishu.cli_path;
                let actions = s
                    .with_window_ctx(k, |ctx| {
                        ctx.window.sub.feishu.drain(ctx.workspace, &cli_path)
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

    // 10. Diagnostic QuickFix Popover (`markdown_checks` plugin)
    if plugins.enabled(plugin_ids::MARKDOWN_CHECKS)
        && let Some(popover) = &window.sub.quickfix_popover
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
        overlays.push(crate::editor_decorations::quickfix_popover_view::<
            WorkbenchState,
        >(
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
        ));
    }

    // 10b. Spell & Grammar QuickFix Popover (`El::anchored_fit` frosted card)
    if let Some(popover) = window.sub.spell.popover().cloned() {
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
        overlays.push(crate::spell_host::spell_quickfix_popover_view::<
            WorkbenchState,
        >(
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
                        pica_buffer::Timestamp::from_millis((tx.clock().max(0.0) * 1000.0) as u64),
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
        ));
    }

    // 10a. Footnote & Glossary Term Popover (`El::anchored_fit` frosted card)
    if let Some(popover) = &window.sub.definition_popover {
        let math_opt = plugins
            .enabled(plugin_ids::MATH_PREVIEW)
            .then_some((&state.app.islands.math, window.display_scale.max(1.0)));
        overlays.push(
            crate::definitions::definition_popover_view::<WorkbenchState>(
                popover,
                math_opt,
                theme,
                crate::definitions::PopoverActions {
                    on_jump: Box::new(wk.on_action_tx(|s, k, offset, tx| {
                        {
                            use crate::state::WindowHost as _;
                            let _ = s.route(k, |w| {
                                w.select_buffer_range(offset..offset, false);
                            });
                        }
                        s.with_window_mut(k, |w| w.sub.definition_popover = None);
                        tx.focus(crate::view::EDITOR_KEY, false);
                        crate::view::scroll_to_caret_smooth(s, k, tx);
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
            ),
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
                on_close: Rc::new(wk.on_win_tx(|w, _| w.sub.glossary_browser.close())),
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
        let live_text = doc.text().to_string();
        let snapshots = window.sub.local_history.snapshots(rel_path.as_str());
        let read_only = window
            .active_pane_id(doc_id)
            .and_then(|pid| doc.pane(pid))
            .is_some_and(|p| p.projection() == pica_editor::ProjectionPolicy::Reading);
        overlays.push(crate::local_history::local_history_overlay_view::<
            WorkbenchState,
        >(
            &doc_title,
            &live_text,
            snapshots,
            &window.sub.history_ui,
            read_only,
            theme,
            wk.on_win(|w| w.sub.history_ui.open = false),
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
    if let Some(draft) = window.sub.discard_recovery_confirm.clone() {
        mount_discard_recovery_dialog(&draft, &wk, theme, overlays);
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
            move |s, _tx| {
                s.with_window_mut(&k_deny, |w| {
                    w.sub.plugin_approval_modal = None;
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
    let toast_top_offset = crate::window::titlebar_band_height(cx.chrome_insets()) + 10.0;
    if let Some(top_pill) = window.sub.toasts.top_center_view::<WorkbenchState>(
        theme,
        toast_top_offset,
        wk.lens(|w| &mut w.sub.toasts),
        wk.on_action_tx(dispatch_result_action),
    ) {
        overlays.push(top_pill);
    } else if let Some(flash) = window.sub.doc_flash {
        overlays.push(doc_action_toast_view(
            window_key,
            flash.kind,
            toast_top_offset,
            theme,
        ));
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

fn mount_discard_recovery_dialog(
    draft: &pica_workspace::RecoveryDraft,
    wk: &WinKey,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) {
    let kit = theme.kit();
    let body = crate::i18n::tr_fmt!("recovery.discard_confirm", path => draft.path.as_str());
    let footer = row()
        .w_full()
        .justify_end()
        .gap(8.0)
        .child(
            Button::new(tr("documents.cancel"))
                .variant(ButtonVariant::Ghost)
                .on_press(wk.on_win(|w| w.sub.discard_recovery_confirm = None))
                .build(&kit)
                .key("recovery-discard-cancel"),
        )
        .child(
            Button::new(tr("shell.discard"))
                .variant(ButtonVariant::Danger)
                .on_press(wk.on_tx(crate::workbench_host::confirm_discard_recovery_draft))
                .build(&kit)
                .key("recovery-discard-confirm"),
        );
    Dialog::new("recovery-discard-dialog", tr("recovery.discard_title"))
        .open(true)
        .width(440.0)
        .child(
            text(body)
                .font(theme.ui)
                .color(theme.ink)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        )
        .footer(footer)
        .on_close(wk.on_win(|w| w.sub.discard_recovery_confirm = None))
        .build(&kit, overlays);
}

fn mount_unsaved_prompt_dialog(
    state: &WorkbenchState,
    prompt: &crate::workbench_host::UnsavedPrompt,
    wk: &WinKey,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) {
    use crate::workbench_host::{UnsavedPromptChoice, resolve_unsaved_prompt};

    let kit = theme.kit();
    let (title, save_label, discard_label) = if prompt.documents.len() == 1 {
        let name = state
            .workspace
            .document_path(prompt.documents[0])
            .map_or("Untitled", |p| p.file_name());
        (
            crate::i18n::tr_fmt!("documents.save_changes", name => name),
            tr("documents.save"),
            tr("documents.dont_save"),
        )
    } else {
        (
            tr("documents.unsaved"),
            tr("documents.save_all"),
            tr("documents.discard"),
        )
    };
    let names: Vec<String> = prompt
        .documents
        .iter()
        .filter_map(|&id| {
            state
                .workspace
                .document_path(id)
                .map(|p| p.as_str().to_owned())
        })
        .collect();
    let mut body = col().w_full().min_w(0.0).gap(8.0).child(
        text(tr("documents.save_changes_detail"))
            .font(theme.ui)
            .color(theme.muted)
            .w_full()
            .min_w(0.0)
            .wrap_anywhere(),
    );
    if names.len() > 1 {
        let mut list = col().w_full().min_w(0.0).gap(4.0).pl(8.0);
        for path in names {
            list = list.child(
                text(format!("• {path}"))
                    .font(theme.detail)
                    .color(theme.ink)
                    .w_full()
                    .min_w(0.0)
                    .wrap_anywhere(),
            );
        }
        body = body.child(list);
    }

    let choice_btn = |label: String, variant: ButtonVariant, key: &'static str, choice| {
        Button::new(label)
            .variant(variant)
            .on_press(wk.on_tx(move |s, k, tx| resolve_unsaved_prompt(s, k, choice, tx)))
            .build(&kit)
            .key(key)
    };
    let footer = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(choice_btn(
            discard_label,
            ButtonVariant::Danger,
            "unsaved-prompt-dont-save",
            UnsavedPromptChoice::DontSave,
        ))
        .child(
            row()
                .items_center()
                .gap(8.0)
                .child(choice_btn(
                    tr("documents.cancel"),
                    ButtonVariant::Ghost,
                    "unsaved-prompt-cancel",
                    UnsavedPromptChoice::Cancel,
                ))
                .child(choice_btn(
                    save_label,
                    ButtonVariant::Submit,
                    "unsaved-prompt-save",
                    UnsavedPromptChoice::Save,
                )),
        );
    Dialog::new(
        "unsaved-prompt-dialog",
        crate::text_bounds::soft_break_unbreakable(&title),
    )
    .open(true)
    .width(460.0)
    .child(body)
    .footer(footer)
    .on_close(wk.on_win(|w| w.sub.unsaved_prompt = None))
    .build(&kit, overlays);
}

fn mount_status_notice_pill(
    window_view: &WindowView<'_>,
    wk: &WinKey,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) {
    let window = window_view.window;
    let has_live_bottom_right_task = !window.sub.tasks.is_open()
        && window
            .sub
            .tasks
            .active()
            .iter()
            .any(|t| t.kind.is_long_running());
    if window.sub.unsaved_prompt.is_some()
        || window.sub.toasts.has_bottom_right()
        || has_live_bottom_right_task
    {
        return;
    }
    let Some(raw_status) = window.notice.as_deref().or_else(|| window_view.status()) else {
        return;
    };
    if raw_status.starts_with("Saved ") {
        return;
    }
    let is_error = window.status_is_error
        || raw_status.starts_with("could not")
        || raw_status.starts_with("save changes before closing")
        || raw_status.starts_with("Save unsaved changes")
        || raw_status.starts_with("not a Markdown document")
        || raw_status.contains("outside the workspace");
    let kit = theme.kit();
    let tone = if is_error { theme.error } else { theme.muted };
    let pill = row()
        .key("status-notice-pill")
        .role("status")
        .max_w(380.0)
        .min_w(0.0)
        .px(10.0)
        .py(6.0)
        .gap(8.0)
        .items_center()
        .child(
            icon(
                if is_error {
                    &glyphs::WARNING
                } else {
                    &glyphs::INFO
                },
                13.0,
            )
            .color(tone),
        )
        .child(
            text(raw_status)
                .font(theme.detail)
                .color(if is_error { theme.error } else { theme.ink })
                .wrap_anywhere()
                .max_lines(2)
                .shrink()
                .min_w(0.0),
        )
        .child(
            rune_kit::IconButton::new(&glyphs::CLOSE)
                .variant(rune_kit::IconButtonVariant::GhostMuted)
                .control_size(rune_kit::ControlSize::Small)
                .label(tr("components.close"))
                .help(tr("components.close"))
                .on_press(wk.on_win(|w| {
                    w.status = None;
                    w.notice = None;
                    w.status_is_error = false;
                }))
                .build(&kit)
                .key("status-notice-dismiss"),
        );
    overlays.push(crate::theme::frosted_surface(pill, theme, 8.0).pin(
        None,
        None,
        Some(16.0),
        Some(crate::status_chrome::STATUS_BAR_HEIGHT + 12.0),
    ));
}

fn mount_location_siblings_popover(
    popover: &crate::workbench_host::LocationSiblingPopover,
    wk: &WinKey,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) {
    let dir_gallery = popover.dir.clone();

    let mut header = row()
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(8.0)
        .gap(8.0)
        .items_center()
        .justify_between()
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.5));

    let mut left_head = row().grow(1.0).min_w(0.0).gap(6.0).items_center();
    if !popover.dir.is_empty() {
        let parent_dir = popover
            .dir
            .rsplit_once('/')
            .map_or_else(String::new, |(p, _)| p.to_owned());
        left_head = left_head.child(
            button_base("location-siblings-up", tr("files.nav_up"), theme)
                .px(6.0)
                .py(2.0)
                .radius(4.0)
                .hover_fill(theme.hover)
                .on_press(wk.on_state(move |s, k| {
                    crate::workbench_host::open_location_siblings_popover(s, k, &parent_dir, None);
                }))
                .child(
                    text("←")
                        .font(theme.detail)
                        .color(theme.muted)
                        .a11y_hidden(),
                ),
        );
    }
    left_head = left_head.child(
        text(&popover.heading)
            .font(theme.ui_strong)
            .color(theme.ink)
            .truncate()
            .grow(1.0)
            .min_w(0.0),
    );

    let browse_label = tr("shell.location_browse_folder");
    header = header.child(left_head).child(
        button_base(
            "location-siblings-browse-gallery",
            browse_label.clone(),
            theme,
        )
        .px(7.0)
        .py(3.0)
        .radius(5.0)
        .shrink_by(0.0)
        .fill(theme.hover)
        .hover_fill(theme.active_tab)
        .on_press(wk.on_state(move |s, k| {
            s.with_window_mut(k, |w| w.sub.location_siblings = None);
            crate::workbench_host::open_folder_browser(s, k, Some(&dir_gallery));
        }))
        .child(
            text(browse_label)
                .font(theme.caption_strong)
                .color(theme.muted)
                .a11y_hidden(),
        ),
    );

    let mut list = col()
        .key("location-siblings-list")
        .w_full()
        .min_w(0.0)
        .max_h(320.0)
        .px(6.0)
        .py(6.0)
        .pr(14.0)
        .gap(2.0)
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        });

    if popover.entries.is_empty() {
        list = list.child(
            text(tr("shell.location_siblings_empty"))
                .font(theme.detail)
                .color(theme.muted)
                .px(8.0)
                .py(10.0)
                .wrap_anywhere(),
        );
    } else {
        for (idx, entry) in popover.entries.iter().enumerate() {
            let is_current = !entry.is_dir && entry.rel_path == popover.active_rel;
            let is_selected = idx == popover.selected;
            let rel = entry.rel_path.clone();
            let is_dir = entry.is_dir;
            let display = entry
                .title
                .as_deref()
                .filter(|t| !t.is_empty())
                .unwrap_or(&entry.name);
            let show_caption = entry.title.as_deref().is_some_and(|t| {
                let stem = std::path::Path::new(&entry.name)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&entry.name);
                !t.eq_ignore_ascii_case(stem)
            });

            let mut label_col = col()
                .grow(1.0)
                .min_w(0.0)
                .gap(if show_caption { 1.0 } else { 0.0 })
                .child(text(display).font(theme.detail).color(theme.ink).truncate());
            if show_caption {
                label_col = label_col.child(
                    text(&entry.name)
                        .font(theme.micro)
                        .color(theme.muted)
                        .truncate(),
                );
            }

            list = list.child(
                row()
                    .key(format!("location-sibling-{idx}"))
                    .role("option")
                    .label(display.to_owned())
                    .focusable(true)
                    .w_full()
                    .min_w(0.0)
                    .px(8.0)
                    .py(6.0)
                    .gap(8.0)
                    .items_center()
                    .radius(6.0)
                    .cursor(Cursor::Pointer)
                    .fill(if is_selected {
                        theme.active_tab
                    } else if is_current {
                        theme.hover
                    } else {
                        Color::TRANSPARENT
                    })
                    .hover_fill(theme.hover)
                    .on_press(wk.on_tx(move |s, k, tx| {
                        if is_dir {
                            crate::workbench_host::open_location_siblings_popover(s, k, &rel, None);
                        } else {
                            s.with_window_mut(k, |w| w.sub.location_siblings = None);
                            let _ = crate::workbench_host::open_workspace_path_interactive(
                                s, k, &rel, false, tx,
                            );
                        }
                    }))
                    .child(
                        icon(
                            if is_dir {
                                &glyphs::FOLDER
                            } else {
                                &glyphs::FILE_TEXT
                            },
                            13.0,
                        )
                        .color(if is_current {
                            theme.accent
                        } else {
                            theme.muted
                        })
                        .shrink_by(0.0)
                        .a11y_hidden(),
                    )
                    .child(label_col)
                    .child(
                        text(if is_dir {
                            "›"
                        } else if is_current {
                            "✓"
                        } else {
                            ""
                        })
                        .font(theme.detail)
                        .color(if is_current {
                            theme.accent
                        } else {
                            theme.muted
                        })
                        .shrink_by(0.0)
                        .a11y_hidden(),
                    ),
            );
        }
    }

    anchored_menu_overlay(
        AnchoredMenuConfig {
            backdrop_key: "location-sibling-backdrop",
            card_key: "location-sibling-popover",
            role: "dialog",
            label: popover.heading.clone(),
            anchor_key: &popover.anchor_key,
            align: rune::Align::Start,
            width: 320.0,
            max_width: Some(360.0),
            radius: 10.0,
            scroll_key: "location-siblings-list",
            scrollbar_key: "location-siblings-scrollbar",
            max_height: 320.0,
            absorb_card_press: true,
        },
        Some(header),
        list,
        theme,
        wk.on_win(|w| w.sub.location_siblings = None),
        overlays,
    );
}

pub(super) fn menu_row_item(
    key: &'static str,
    label: String,
    disabled: bool,
    theme: WorkbenchTheme,
    on_press: impl Fn(&mut WorkbenchState, &mut Tx) + 'static,
) -> El {
    let mut item = row()
        .key(key)
        .role("menuitem")
        .label(label.clone())
        .w_full()
        .h(28.0)
        .px(10.0)
        .items_center()
        .radius(5.0)
        .child(
            text(label)
                .font(theme.detail)
                .color(if disabled {
                    theme.muted.alpha(0.55)
                } else {
                    theme.ink
                })
                .truncate(),
        );
    if !disabled {
        item = item.focusable(true).hover(theme.hover).on_press(on_press);
    }
    item
}

fn tab_ctx_item(
    wk: &WinKey,
    key: &'static str,
    label: String,
    disabled: bool,
    theme: WorkbenchTheme,
    action: impl Fn(&mut WorkbenchState, &str, &mut Tx) + Clone + 'static,
) -> El {
    menu_row_item(
        key,
        label,
        disabled,
        theme,
        wk.on_tx(move |s, k, tx| {
            crate::workbench_host::close_tab_context_menu(s, k);
            action(s, k, tx);
        }),
    )
}

fn mount_tab_context_menu_overlay(
    state: &WorkbenchState,
    window_view: &WindowView<'_>,
    wk: &WinKey,
    ctx: &crate::workbench_host::TabContextMenuState,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) {
    let window = window_view.window;
    let slot = ctx.slot;
    let tab = &ctx.tab;
    let pane = window.sub.dock.panes.get(&slot);
    let is_preview = pane.is_some_and(|p| p.is_preview(tab));
    let others = pane.map_or_else(Vec::new, |p| p.tabs_other_than(tab));
    let right_tabs = pane.map_or_else(Vec::new, |p| p.tabs_to_right_of(tab));
    let all_tabs = pane.map_or_else(Vec::new, crate::dock::DockPane::all_tabs);
    let can_reopen = !window.sub.dock.closed.is_empty();
    let can_split = window.sub.dock.can_split() && !tab.is_singleton();
    let export_enabled = window
        .settings_panel
        .applied_settings()
        .plugins
        .enabled(plugin_ids::DOCUMENT_EXPORT);

    let (file_rel, abs_path, md_doc_id) = match tab {
        crate::dock::PaneTab::Document(id) => {
            let wp = state.workspace.document_path(*id);
            (
                wp.map(|p| p.as_str().to_owned()),
                wp.map(|p| state.workspace.absolute(p)),
                wp.is_some_and(pica_workspace::WorkspacePath::is_markdown)
                    .then_some(*id),
            )
        }
        crate::dock::PaneTab::Pdf(p) | crate::dock::PaneTab::Resource(p) => (
            Some(p.as_str().to_owned()),
            Some(state.workspace.absolute(p)),
            None,
        ),
        _ => (None, None, None),
    };

    let mut panel = col()
        .key("tab-context-menu")
        .role("menu")
        .w(210.0)
        .padding(4.0)
        .gap(2.0)
        .radius(8.0)
        .fill(theme.raised)
        .border(1.0, theme.rule)
        .shadow(6.0, 20.0, Color::BLACK.alpha(0.24));

    if is_preview {
        let t = tab.clone();
        panel = panel.child(tab_ctx_item(
            wk,
            "tab-ctx-keep-open",
            tr("tabs.keep_open"),
            false,
            theme,
            move |s, k, _| crate::workbench_host::keep_preview_tab(s, k, slot, &t),
        ));
    }

    let t_close = tab.clone();
    panel = panel
        .child(tab_ctx_item(
            wk,
            "tab-ctx-close",
            tr("tabs.close"),
            false,
            theme,
            move |s, k, tx| crate::workbench_host::close_pane_tab_guarded(s, k, slot, &t_close, tx),
        ))
        .child(tab_ctx_item(
            wk,
            "tab-ctx-close-others",
            tr("tabs.close_others"),
            others.is_empty(),
            theme,
            move |s, k, tx| {
                crate::workbench_host::close_many_tabs_guarded(s, k, slot, others.clone(), tx);
            },
        ))
        .child(tab_ctx_item(
            wk,
            "tab-ctx-close-right",
            tr("tabs.close_right"),
            right_tabs.is_empty(),
            theme,
            move |s, k, tx| {
                crate::workbench_host::close_many_tabs_guarded(s, k, slot, right_tabs.clone(), tx);
            },
        ))
        .child(tab_ctx_item(
            wk,
            "tab-ctx-close-all",
            tr("tabs.close_all"),
            all_tabs.is_empty(),
            theme,
            move |s, k, tx| {
                crate::workbench_host::close_many_tabs_guarded(s, k, slot, all_tabs.clone(), tx);
            },
        ))
        .child(el().w_full().h(1.0).my(2.0).fill(theme.rule))
        .child(tab_ctx_item(
            wk,
            "tab-ctx-reopen-closed",
            tr("tabs.reopen_closed"),
            !can_reopen,
            theme,
            |s, k, tx| {
                crate::workbench_host::dispatch_command_effect(
                    s,
                    k,
                    crate::commands::CommandEffect::ReopenClosedTab,
                    tx,
                );
            },
        ));

    if can_split {
        let t = tab.clone();
        panel = panel.child(tab_ctx_item(
            wk,
            "tab-ctx-split-right",
            tr("menu.split_right"),
            false,
            theme,
            move |s, k, tx| {
                let _ = crate::workbench_host::move_or_split_tab(
                    s,
                    k,
                    slot,
                    t.clone(),
                    slot,
                    Some(rune_kit::DockEdge::Right),
                    tx,
                );
            },
        ));
    }
    if let Some(rel) = file_rel {
        panel = panel
            .child(el().w_full().h(1.0).my(2.0).fill(theme.rule))
            .child(tab_ctx_item(
                wk,
                "tab-ctx-copy-path",
                tr("tabs.copy_path"),
                false,
                theme,
                move |_s, _k, tx| tx.copy(rel.clone()),
            ));
    }
    if let Some(abs) = abs_path {
        panel = panel.child(tab_ctx_item(
            wk,
            "tab-ctx-reveal",
            tr("files.show_in_file_manager"),
            false,
            theme,
            move |_s, _k, tx| {
                let _ = tx.reveal_path(&abs);
            },
        ));
    }
    if export_enabled && let Some(doc_id) = md_doc_id {
        panel = panel.child(tab_ctx_item(
            wk,
            "tab-ctx-export",
            tr("menu.export"),
            false,
            theme,
            move |s, k, _| crate::workbench_host::open_export_for_document(s, k, doc_id),
        ));
    }

    let viewport_h = window.last_window_size.map_or(760.0, |sz| sz[1]);
    let x = ctx.pos[0].clamp(8.0, (window.sub.viewport_width - 220.0).max(8.0));
    let y = ctx.pos[1].clamp(40.0, (viewport_h - 290.0).max(40.0));
    overlays.push(
        col()
            .key("tab-context-menu-backdrop")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .items_start()
            .justify_start()
            .pl(x)
            .pt(y)
            .on_press(wk.on_state(crate::workbench_host::close_tab_context_menu))
            .child(panel),
    );
}

fn mount_tab_overflow_overlay(
    window_view: &WindowView<'_>,
    wk: &WinKey,
    slot: crate::dock::PaneSlotId,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) {
    let window = window_view.window;
    let Some(pane) = window.sub.dock.panes.get(&slot) else {
        return;
    };
    let active_tab = pane.active_tab();
    let anchor_key = if window.sub.dock.pane_count() > 1 {
        format!("{}-tab-overflow", slot.key())
    } else {
        "tab-overflow-btn".to_owned()
    };
    let mut rows = col()
        .w_full()
        .min_w(0.0)
        .max_h(320.0)
        .padding(4.0)
        .pr(10.0)
        .gap(2.0)
        .scroll(rune::ScrollSpec::default());

    for (idx, (_h, tab)) in pane.ordered_tabs().into_iter().enumerate() {
        let is_active = active_tab == Some(tab);
        let title = pane_tab_title(window_view, tab);
        let dirty = matches!(tab, crate::dock::PaneTab::Document(id) if window_view.document_is_dirty(*id).unwrap_or(false));
        let tab_pick = tab.clone();
        let mut item = row()
            .key(format!("tab-overflow-item-{idx}"))
            .role("menuitem")
            .label(title.clone())
            .focusable(true)
            .w_full()
            .h(28.0)
            .px(10.0)
            .gap(6.0)
            .items_center()
            .justify_between()
            .radius(5.0)
            .fill(if is_active {
                theme.active_tab
            } else {
                Color::TRANSPARENT
            })
            .hover(theme.hover)
            .on_press(wk.on_tx(move |s, k, tx| {
                s.with_window_mut(k, |w| w.sub.tab_overflow_open = None);
                crate::workbench_host::activate_pane_tab(s, k, slot, &tab_pick, tx);
            }))
            .child(
                text(title)
                    .font(if pane.is_preview(tab) {
                        theme.detail.italic()
                    } else {
                        theme.detail
                    })
                    .color(if is_active { theme.ink } else { theme.muted })
                    .truncate(),
            );
        if dirty {
            item = item.child(
                el().size(5.0, 5.0)
                    .shrink_by(0.0)
                    .radius(3.0)
                    .fill(theme.accent),
            );
        }
        rows = rows.child(item);
    }

    anchored_menu_overlay(
        AnchoredMenuConfig {
            backdrop_key: "tab-overflow-backdrop",
            card_key: "tab-overflow-menu",
            role: "menu",
            label: tr("shell.tab_overflow"),
            anchor_key: &anchor_key,
            align: rune::Align::End,
            width: 240.0,
            max_width: None,
            radius: 8.0,
            scroll_key: "tab-overflow-scroll",
            scrollbar_key: "tab-overflow-scrollbar",
            max_height: 320.0,
            absorb_card_press: false,
        },
        None,
        rows,
        theme,
        wk.on_win(|w| w.sub.tab_overflow_open = None),
        overlays,
    );
}

fn open_glossary_note_path(
    state: &mut WorkbenchState,
    window_key: &str,
    path_str: &str,
    tx: &mut Tx,
) {
    let candidate = std::path::Path::new(path_str);
    if !candidate.is_absolute() {
        let _ = crate::workbench_host::open_workspace_path_interactive(
            state, window_key, path_str, false, tx,
        );
        return;
    }
    if let Ok(rel) = candidate.strip_prefix(state.workspace.root()) {
        let rel_posix = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        let _ = crate::workbench_host::open_workspace_path_interactive(
            state, window_key, &rel_posix, false, tx,
        );
    } else {
        let _ = tx.open_path(candidate);
    }
}

fn toggle_glossary_note_mastered(
    state: &mut WorkbenchState,
    window_key: &str,
    path_str: &str,
    next_mastered: bool,
    tx: &mut Tx,
) {
    let root = state.workspace.root().to_path_buf();
    let global_dir = state
        .applied_settings(window_key)
        .glossary
        .global_dir_path();
    let abs = {
        let p = std::path::Path::new(path_str);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            root.join(p)
        }
    };
    match pica_workspace::GlossaryVault::set_mastered(&abs, Some(&root), next_mastered) {
        Ok(updated) => {
            for w in state.windows.values_mut() {
                w.sub.reload_glossary_now(&root, global_dir.as_deref());
                if let Some(pop) = w.sub.definition_popover.as_mut()
                    && let crate::definitions::DefinitionPopoverKind::GlossaryTerm {
                        term,
                        mastered,
                        ..
                    } = &mut pop.kind
                    && term.eq_ignore_ascii_case(&updated.term)
                {
                    *mastered = updated.mastered;
                }
            }
        }
        Err(err) => state.toast_error(window_key, err.to_string(), tx),
    }
}

fn save_glossary_term_to_vault(
    state: &mut WorkbenchState,
    window_key: &str,
    term: &str,
    summary: &str,
    tx: &mut Tx,
) {
    let root = state.workspace.root().to_path_buf();
    let global_dir = state
        .applied_settings(window_key)
        .glossary
        .global_dir_path();
    let current_source = state
        .with_window(window_key, |w| w.active_document_id())
        .flatten()
        .and_then(|id| state.workspace.document_path(id))
        .map(|p| p.as_str().to_owned());
    match pica_workspace::GlossaryVault::upsert_term(
        &root,
        &pica_workspace::GlossaryUpsert {
            term: term.to_owned(),
            summary: summary.to_owned(),
            aliases: Vec::new(),
            tags: Vec::new(),
            sources: current_source.into_iter().collect(),
            mastered: None,
            body: None,
            dry_run: false,
        },
    ) {
        Ok(written) => {
            let toast_msg = crate::i18n::tr_fmt!("definitions.saved_to_vault_toast", term => written.record.term.clone());
            for w in state.windows.values_mut() {
                w.sub.reload_glossary_now(&root, global_dir.as_deref());
            }
            state.with_window_mut(window_key, |w| {
                if let Some(pop) = w.sub.definition_popover.as_mut()
                    && let crate::definitions::DefinitionPopoverKind::GlossaryTerm {
                        source,
                        vault_path,
                        mastered,
                        ..
                    } = &mut pop.kind
                {
                    *source = pica_markdown::GlossarySource::Workspace;
                    *vault_path =
                        written.record.relative_path.clone().or_else(|| {
                            Some(written.record.file_path.to_string_lossy().into_owned())
                        });
                    *mastered = written.record.mastered;
                }
                w.sub.toasts.push_success(toast_msg, tx.clock(), Some(tx));
            });
        }
        Err(err) => state.toast_error(window_key, err.to_string(), tx),
    }
}

/// Applies one editor QuickFix popover action against its recorded `(doc_id, pane_id)`,
/// enforcing read-only validation and routing unified post-commit mutation notification.
pub(crate) fn apply_editor_quickfix_popover(
    state: &mut WorkbenchState,
    window_key: &str,
    doc_id: pica_workspace::DocumentId,
    pane_id: pica_editor::PaneId,
    diag_idx: usize,
    fix_index: usize,
) -> Option<
    Result<(pica_buffer::Revision, pica_buffer::BufferOffset), crate::problems::QuickFixError>,
> {
    let res = state.with_window_ctx(window_key, |ctx| {
        ctx.window.sub.problems.apply_active_quickfix_in_pane(
            ctx.workspace,
            doc_id,
            pane_id,
            diag_idx,
            fix_index,
        )
    });
    if matches!(res, Some(Ok(_))) {
        state.notify_document_mutated(window_key, doc_id);
    }
    res
}

const CODE_BLOCK_LANGUAGES: &[(&str, &str)] = &[
    ("", ""),
    ("rust", "Rust"),
    ("typescript", "TypeScript"),
    ("javascript", "JavaScript"),
    ("python", "Python"),
    ("bash", "Bash"),
    ("json", "JSON"),
    ("yaml", "YAML"),
    ("toml", "TOML"),
    ("html", "HTML"),
    ("css", "CSS"),
    ("sql", "SQL"),
    ("go", "Go"),
    ("c", "C"),
    ("cpp", "C++"),
    ("java", "Java"),
    ("markdown", "Markdown"),
    ("mermaid", "Mermaid"),
    ("diff", "Diff"),
    ("latex", "LaTeX"),
];

fn apply_code_language_choice(
    state: &mut WorkbenchState,
    window_key: &str,
    doc_id: DocumentId,
    block_index: usize,
    rel_offset: usize,
    language: &str,
    tx: &mut Tx,
) {
    let clean: String = language
        .trim()
        .chars()
        .take_while(|c| !c.is_whitespace() && *c != '`')
        .collect();
    state.with_window_mut(window_key, |w| w.sub.code_lang_popover = None);
    let _ = crate::state::WindowHost::route(state, window_key, |w| {
        if w.active_document() != Some(doc_id) {
            return;
        }
        let target_offset = w.workspace.document(doc_id).and_then(|doc| {
            let start = doc.syntax().top_level_range(block_index)?.start.get();
            let end = doc.text().end().get();
            Some(pica_buffer::BufferOffset::new(
                start.saturating_add(rel_offset).min(end),
            ))
        });
        if let Some(off) = target_offset {
            let _ = w.set_code_block_language_at(off, &clean);
        } else {
            let _ = w.set_code_block_language(&clean);
        }
    });
    tx.focus(crate::view::EDITOR_KEY, false);
}

fn mount_code_lang_popover(
    popover: &crate::workbench_host::CodeLanguagePopover,
    wk: &WinKey,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) {
    let query = popover.filter.text.trim().to_ascii_lowercase();
    let plain_label = tr("code.language_plain");
    let current_lower = popover.current_language.trim().to_ascii_lowercase();

    let mut filtered: Vec<(String, String)> = CODE_BLOCK_LANGUAGES
        .iter()
        .filter_map(|&(id, label)| {
            let display = if id.is_empty() {
                plain_label.clone()
            } else {
                label.to_owned()
            };
            (query.is_empty()
                || id.contains(&query)
                || display.to_ascii_lowercase().contains(&query))
            .then(|| (id.to_owned(), display))
        })
        .collect();

    if !query.is_empty()
        && !filtered.iter().any(|(id, _)| id == &query)
        && !query.contains(char::is_whitespace)
    {
        filtered.push((query.clone(), query.clone()));
    }

    let doc_id = popover.doc_id;
    let block_index = popover.block_index;
    let rel_offset = popover.rel_offset;
    let first_choice = filtered
        .first()
        .map(|(id, _)| id.clone())
        .unwrap_or_else(|| query.clone());

    let search_input = rune::text_input(&popover.filter, theme.ui)
        .key("code-lang-filter-input")
        .label(tr("code.change_language"))
        .placeholder(tr("code.language_search_placeholder"), theme.muted)
        .single_line()
        .w_full()
        .h(28.0)
        .px(8.0)
        .color(theme.ink)
        .caret(theme.accent, theme.selection)
        .radius(6.0)
        .fill(theme.sunken)
        .border(1.0, theme.rule)
        .on_edit(wk.lens(|w| {
            &mut w
                .sub
                .code_lang_popover
                .as_mut()
                .unwrap_or_else(|| unreachable!("code lang popover open"))
                .filter
        }))
        .on_submit(wk.on_tx(move |s, k, tx| {
            apply_code_language_choice(s, k, doc_id, block_index, rel_offset, &first_choice, tx);
        }));

    let mut list = col().w_full().min_w(0.0).px(4.0).py(4.0).gap(2.0);
    for (lang_id, display) in filtered {
        let is_current = lang_id == current_lower;
        let opt_key = if lang_id.is_empty() {
            "code-lang-opt-plain".to_owned()
        } else {
            format!("code-lang-opt-{lang_id}")
        };
        let lang_cb = lang_id.clone();
        list = list.child(
            row()
                .key(opt_key)
                .role("option")
                .label(display.clone())
                .focusable(true)
                .w_full()
                .min_w(0.0)
                .px(8.0)
                .py(5.0)
                .gap(8.0)
                .items_center()
                .justify_between()
                .radius(5.0)
                .cursor(Cursor::Pointer)
                .fill(if is_current {
                    theme.active_tab
                } else {
                    Color::TRANSPARENT
                })
                .hover_fill(theme.hover)
                .on_press(wk.on_tx(move |s, k, tx| {
                    apply_code_language_choice(s, k, doc_id, block_index, rel_offset, &lang_cb, tx);
                }))
                .child(
                    row()
                        .gap(6.0)
                        .items_center()
                        .min_w(0.0)
                        .grow(1.0)
                        .child(
                            text(display)
                                .font(theme.ui)
                                .color(theme.ink)
                                .truncate()
                                .min_w(0.0)
                                .shrink(),
                        )
                        .child(
                            text(if lang_id.is_empty() {
                                String::new()
                            } else {
                                lang_id
                            })
                            .font(theme.mono_xs)
                            .color(theme.muted)
                            .shrink_by(0.0),
                        ),
                )
                .child(
                    text(if is_current { "✓" } else { "" })
                        .font(theme.detail)
                        .color(theme.accent)
                        .shrink_by(0.0)
                        .a11y_hidden(),
                ),
        );
    }

    let search_header = col()
        .w_full()
        .px(8.0)
        .py(8.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.5))
        .child(search_input);

    anchored_menu_overlay(
        AnchoredMenuConfig {
            backdrop_key: "code-lang-popover-scrim",
            card_key: "code-lang-popover",
            role: "dialog",
            label: tr("code.change_language"),
            anchor_key: &popover.anchor_key,
            align: rune::Align::Start,
            width: 236.0,
            max_width: Some(260.0),
            radius: 10.0,
            scroll_key: "code-lang-list",
            scrollbar_key: "code-lang-scrollbar",
            max_height: 260.0,
            absorb_card_press: true,
        },
        Some(search_header),
        list,
        theme,
        wk.on_win(|w| w.sub.code_lang_popover = None),
        overlays,
    );
}
