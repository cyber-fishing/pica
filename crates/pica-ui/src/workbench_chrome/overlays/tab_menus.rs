//! Shared menu row helpers, tab context menu, and tab overflow popover.

#[allow(unused_imports)]
use super::super::{dock_view::*, modals::*, *};
#[allow(unused_imports)]
use super::{dialogs_status::*, editor_popovers::*, *};
use crate::state::WinKey;

pub(in crate::workbench_chrome) fn menu_row_item(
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
        .disabled(disabled)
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
        item = item
            .focusable(true)
            .cursor(Cursor::Pointer)
            .hover(theme.hover)
            .on_press(on_press);
    }
    item
}

pub(super) fn tab_ctx_item(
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

pub(super) fn mount_tab_context_menu_overlay(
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
                crate::workbench_host::split_tab_right(s, k, slot, &t, tx);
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

pub(super) fn mount_tab_overflow_overlay(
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

    let parents = crate::view::tab_parents(window_view);
    for (idx, (_h, tab)) in pane.iter_tabs().enumerate() {
        let is_active = active_tab == Some(tab);
        let mut title = pane_tab_title(window_view, tab);
        if let crate::dock::PaneTab::Document(id) = tab
            && let Some(parent) = parents.get(id)
        {
            title = format!("{parent} / {title}");
        }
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

pub(super) fn mount_single_file_menu_overlay(
    wk: &WinKey,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) {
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
