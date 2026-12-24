//! Recovery/unsaved modal dialogs, floating status notice pill, and location-siblings popover.

#[allow(unused_imports)]
use super::super::{dock_view::*, modals::*, *};
#[allow(unused_imports)]
use super::{editor_popovers::*, tab_menus::*, *};
use crate::state::WinKey;

pub(super) fn mount_discard_recovery_dialog(
    draft: &pica_workspace::WorkspacePath,
    wk: &WinKey,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) {
    let kit = theme.kit();
    let body = crate::i18n::tr_fmt!("recovery.discard_confirm", path => draft.as_str());
    let footer = row()
        .w_full()
        .justify_end()
        .gap(8.0)
        .child(
            Button::new(tr("documents.cancel"))
                .variant(ButtonVariant::Ghost)
                .on_press(wk.on_win_tx(|w, tx| {
                    w.sub.discard_recovery_confirm = None;
                    crate::window::shortcuts::restore_surface_focus(w, tx);
                }))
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
        .close_button(false)
        .child(
            text(body)
                .font(theme.ui)
                .color(theme.ink)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        )
        .footer(footer)
        .on_close_tx(wk.on_win_tx(|w, tx| {
            w.sub.discard_recovery_confirm = None;
            crate::window::shortcuts::restore_surface_focus(w, tx);
        }))
        .build(&kit, overlays);
}

pub(super) fn mount_unsaved_prompt_dialog(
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
    .close_button(false)
    .child(body)
    .footer(footer)
    .on_close_tx(wk.on_tx(|s, k, tx| resolve_unsaved_prompt(s, k, UnsavedPromptChoice::Cancel, tx)))
    .build(&kit, overlays);
}

pub(super) fn residual_status_notice_overlay(
    window_view: &WindowView<'_>,
    wk: &WinKey,
) -> Option<crate::status_chrome::StatusNoticeOverlay<WorkbenchState>> {
    let window = window_view.window;
    let has_live_bottom_right_task = !window.sub.tasks.is_open()
        && window
            .sub
            .tasks
            .active()
            .iter()
            .any(|t| t.kind.is_long_running());
    if window.sub.unsaved_prompt.is_some() || has_live_bottom_right_task {
        return None;
    }
    let raw = window
        .notice
        .as_deref()
        .or_else(|| window_view.status())
        .filter(|s| !s.starts_with("Saved "))?;
    let is_error = window.status_is_error
        || raw.starts_with("could not")
        || raw.starts_with("save changes before closing")
        || raw.starts_with("Save unsaved changes")
        || raw.starts_with("not a Markdown document")
        || raw.contains("outside the workspace");
    Some(crate::status_chrome::StatusNoticeOverlay {
        text: raw.to_owned(),
        is_error,
        on_dismiss: Box::new(wk.on_win(|w| {
            w.status = None;
            w.notice = None;
            w.status_is_error = false;
        })),
    })
}

pub(super) fn mount_location_siblings_popover(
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
        .on_press(wk.on_tx(move |s, k, tx| {
            s.with_window_mut(k, |w| w.sub.location_siblings = None);
            crate::workbench_host::open_folder_browser_mode(
                s,
                k,
                Some(&dir_gallery),
                Some(crate::folders::FolderViewMode::Gallery),
                None,
                true,
                tx,
            );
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
                        .truncate()
                        .a11y_hidden(),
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

pub(super) fn mount_plugin_approval_modal(
    modal: &crate::plugin_approval_ui::PluginApprovalModalState,
    wk: &WinKey,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) {
    let k_once = wk.clone();
    let k_ok = wk.clone();
    let k_deny = wk.clone();
    let k_tech = wk.clone();
    let run_approval = |s: &mut WorkbenchState, key: &WinKey, persist: bool, tx: &mut Tx| {
        let outcome = s.with_window_mut(key, |w| {
            let active = w.sub.plugin_approval_modal.as_ref()?;
            let res = if persist {
                active.try_approve(w.sub.external_plugins.approvals_mut())
            } else {
                active.try_approve_once(w.sub.external_plugins.approvals_mut())
            };
            match res {
                Ok(true) => {
                    let plugin_id = active.plugin_id.clone();
                    let pending = active.pending_command.clone();
                    w.sub.plugin_approval_modal = None;
                    w.sub
                        .external_plugins
                        .record_approval_decision(&plugin_id, true);
                    crate::window::shortcuts::restore_surface_focus(w, tx);
                    Some(Ok((plugin_id, pending)))
                }
                Ok(false) => None, // SettleGuard still active
                Err(err) => Some(Err(err.to_string())),
            }
        });
        match outcome.flatten() {
            Some(Ok((plugin_id, Some(cmd_id)))) => {
                s.invoke_external_plugin_command(key, &plugin_id, &cmd_id, tx);
            }
            Some(Ok((_, None))) | None => {}
            Some(Err(msg)) => s.toast_error(key, msg, tx),
        }
    };
    overlays.push(crate::plugin_approval_ui::decision_card_modal::<
        WorkbenchState,
    >(
        modal,
        theme,
        move |s, tx| run_approval(s, &k_once, false, tx),
        move |s, tx| run_approval(s, &k_ok, true, tx),
        move |s, tx| {
            s.with_window_mut(&k_deny, |w| {
                if let Some(modal) = w.sub.plugin_approval_modal.take() {
                    w.sub
                        .external_plugins
                        .record_approval_decision(&modal.plugin_id, false);
                }
                crate::window::shortcuts::restore_surface_focus(w, tx);
            });
        },
        move |s, _tx| {
            s.with_window_mut(&k_tech, |w| {
                if let Some(modal) = w.sub.plugin_approval_modal.as_mut() {
                    modal.toggle_technical_details();
                }
            });
        },
    ));
}
