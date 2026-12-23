//! Fixed-width document & surface tab pills rendered inside the titlebar strip.

#[allow(unused_imports)]
use super::*;

/// Fixed tab width so adjacent tabs never overlap and left-aligned close buttons
/// line up at the exact same horizontal coordinate for rapid consecutive closing.
pub(in crate::view) const TAB_ITEM_WIDTH: f32 = 158.0;

#[allow(clippy::too_many_arguments)]
pub(in crate::view) fn tab_view(
    state: &WindowView<'_>,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    id: DocumentId,
    qualifier: Option<&str>,
    active: bool,
    is_preview: bool,
    index: usize,
    theme: WorkbenchTheme,
) -> El {
    let path = state
        .document_path(id)
        .map_or("Unknown document", |path| path.as_str());
    let title = state
        .document_path(id)
        .map_or("Unknown document", |path| path.file_name());
    let dirty = state.document_is_dirty(id).unwrap_or(false);
    let tc = theme.tab_chrome(active);
    let title_font = theme.tab_label_font(active, is_preview);
    let wk = WinKey::new(window_key);
    let wk_ctx = wk.clone();
    let close_btn = super::super::titlebar::tab_close_button(
        close_key(id),
        format!("Close {path}"),
        tc.close_icon,
        theme,
        move |state, tx| {
            let key = WorkbenchState::event_key(tx).to_owned();
            let _ = crate::workbench_host::request_dirty_guarded_action(
                state,
                &key,
                crate::workbench_host::PendingDirtyAction::CloseDocument(id),
                tx,
            );
        },
    );
    let mut label = super::super::titlebar::note_label(state, slot, id, title);
    let is_title = active && super::super::titlebar::tab_is_title(state, id);
    let parent = (is_title && super::super::titlebar::single_tab(state))
        .then(|| {
            path.rsplit_once('/')
                .map(|(dir, _)| dir.rsplit('/').next().unwrap_or(dir))
        })
        .flatten()
        .or(qualifier);
    if is_title {
        label = label.key("document-title");
    }
    let tab = row()
        .key(tab_key(id))
        .help(path.to_owned())
        .role("tab")
        .label(format!(
            "{path}{}{}",
            if dirty { ", unsaved changes" } else { "" },
            if is_preview { ", preview" } else { "" }
        ))
        .checked(active)
        .position_in_set(index + 1, state.tabs().tabs().len())
        .focusable(true)
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .pl(2.0)
        .pr(8.0)
        .gap(5.0)
        .items_center()
        .clip_rounded(0.0)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_press(move |state: &mut WorkbenchState, tx: &mut rune::Tx| {
            let key = WorkbenchState::event_key(tx).to_owned();
            // Clicking an already-active preview tab pins it permanently.
            if active && is_preview {
                crate::workbench_host::keep_preview_tab(
                    state,
                    &key,
                    slot,
                    &crate::dock::PaneTab::Document(id),
                );
            }
            crate::workbench_host::activate_pane_tab(
                state,
                &key,
                slot,
                &crate::dock::PaneTab::Document(id),
                tx,
            );
        })
        .on_secondary_press(move |s: &mut WorkbenchState, pos, _tx| {
            crate::workbench_host::open_tab_context_menu(
                s,
                &wk_ctx,
                slot,
                crate::dock::PaneTab::Document(id),
                [pos.x, pos.y],
            );
        })
        .children(parent.map(|name| super::super::titlebar::tab_parent_label(name, theme)))
        .child(
            label
                .font(title_font)
                .color(tc.label)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
        .child(
            el().key(tab_dirty_key(id))
                .size(5.0, 5.0)
                .shrink_by(0.0)
                .radius(3.0)
                .fill(if dirty {
                    theme.accent
                } else {
                    Color::TRANSPARENT
                })
                .label(if dirty { "Unsaved" } else { "Saved" }),
        );
    let mut pill = row()
        .key(tab_item_key(id))
        .w(if super::super::titlebar::single_tab(state) {
            super::super::titlebar::single_width(state, id)
        } else if qualifier.is_some() {
            TAB_ITEM_WIDTH + 54.
        } else {
            TAB_ITEM_WIDTH
        })
        .shrink_by(0.0)
        .h(26.0)
        .pl(4.0)
        .gap(2.0)
        .items_center()
        .radius(6.0)
        .clip_rounded(6.0)
        .motion(rune::Spring::NONE)
        .cursor(Cursor::Pointer)
        .fill(tc.fill)
        .hover(tc.hover)
        .on_middle_press(move |state: &mut WorkbenchState, tx: &mut rune::Tx| {
            let key = WorkbenchState::event_key(tx).to_owned();
            let _ = crate::workbench_host::request_dirty_guarded_action(
                state,
                &key,
                crate::workbench_host::PendingDirtyAction::CloseDocument(id),
                tx,
            );
        })
        .child(close_btn)
        .child(tab);
    if let Some((oy, blur, color)) = tc.shadow {
        pill = pill.shadow(oy, blur, color);
    }
    pill
}

pub(in crate::view) fn surface_tab_view(
    state: &WindowView<'_>,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    tab: &crate::dock::PaneTab,
    active: bool,
    is_preview: bool,
    theme: WorkbenchTheme,
) -> El {
    let title = pane_tab_title(state, tab);
    let tc = theme.tab_chrome(active);
    let title_font = theme.tab_label_font(active, is_preview);
    let wk = WinKey::new(window_key);
    let tab_act = tab.clone();
    let tab_cls = tab.clone();
    let tab_mid = tab.clone();
    let tab_ctx = tab.clone();
    let wk_ctx = wk.clone();
    let mut pill = row()
        .key(format!("surface-tab-{}", tab.tab_key()))
        .w(TAB_ITEM_WIDTH)
        .shrink_by(0.0)
        .h(26.0)
        .pl(4.0)
        .gap(2.0)
        .items_center()
        .radius(6.0)
        .clip_rounded(6.0)
        .motion(rune::Spring::NONE)
        .cursor(Cursor::Pointer)
        .fill(tc.fill)
        .hover(tc.hover)
        .on_middle_press(wk.on_tx(move |s, k, tx| {
            crate::workbench_host::close_pane_tab_guarded(s, k, slot, &tab_mid, tx);
        }))
        .child(super::super::titlebar::tab_close_button(
            format!("close-surface-tab-{}", tab.tab_key()),
            "Close tab".to_owned(),
            tc.close_icon,
            theme,
            wk.on_tx(move |s, k, tx| {
                crate::workbench_host::close_pane_tab_guarded(s, k, slot, &tab_cls, tx);
            }),
        ))
        .child(
            row()
                .role("tab")
                .label(title.clone())
                .checked(active)
                .focusable(true)
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .pl(2.0)
                .pr(8.0)
                .items_center()
                .clip_rounded(0.0)
                .focus_ring(1.5, 1.0, focus_color(theme))
                .on_press(wk.on_tx(move |s, k, tx| {
                    if active && is_preview {
                        crate::workbench_host::keep_preview_tab(s, k, slot, &tab_act);
                    }
                    crate::workbench_host::activate_pane_tab(s, k, slot, &tab_act, tx);
                }))
                .on_secondary_press(move |s: &mut WorkbenchState, pos, _tx| {
                    crate::workbench_host::open_tab_context_menu(
                        s,
                        &wk_ctx,
                        slot,
                        tab_ctx.clone(),
                        [pos.x, pos.y],
                    );
                })
                .child(
                    text(title)
                        .font(title_font)
                        .color(tc.label)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .a11y_hidden(),
                ),
        );
    if let Some((oy, blur, color)) = tc.shadow {
        pill = pill.shadow(oy, blur, color);
    }
    pill
}
