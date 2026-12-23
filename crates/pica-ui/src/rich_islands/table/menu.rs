//! Column resize grips and anchored table actions/presentation menus.

use std::ops::Range;
use std::rc::Rc;

use pica_buffer::BufferOffset;
use pica_editor::{ColumnAlignment, TableOp};
use rune::{Align, Cursor, El, Phase, Side, Tx, el, icon, row, spacer, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Menu, Placement};

use crate::i18n::tr;
use crate::theme::WorkbenchTheme;

use super::model::*;
use super::ops::*;
use super::view::*;

pub(super) fn build_col_resize_grip<S: 'static>(
    model: &TableModel,
    table_key: &str,
    col_idx: usize,
    start_width: f32,
    theme: WorkbenchTheme,
    on_pres: &TablePresentationCb<S>,
    on_live_resize: Option<&TableLiveResizeCb<S>>,
) -> El {
    let tk_owned = table_key.to_owned();
    let cols = model.columns.max(1);
    let rows = model.rows();
    let pres_cb = Rc::clone(on_pres);
    let live_cb = on_live_resize.cloned();
    el().key(format!("{}-col-resize-{col_idx}", model.element_key()))
        .role("separator")
        .label(tr("table.resize_column"))
        .w(6.0)
        .h_full()
        .cursor(Cursor::ResizeEw)
        .hover(theme.accent.alpha(0.35))
        .on_drag(move |s: &mut S, drag, tx: &mut Tx| {
            let min_w = crate::sidecar_host::TABLE_COL_WIDTH_MIN;
            let max_w = crate::sidecar_host::TABLE_COL_WIDTH_MAX;
            match drag.phase {
                Phase::Down if drag.clicks >= 2 => {
                    drag.data = f32::NAN;
                    if let Some(live) = &live_cb {
                        live(s, None, tx);
                    }
                    pres_cb(
                        s,
                        tk_owned.clone(),
                        cols,
                        rows,
                        crate::sidecar_host::TableOverlayOp::SetWidth {
                            col: col_idx,
                            width: None,
                        },
                        tx,
                    );
                }
                Phase::Down => {
                    drag.data = start_width.clamp(min_w, max_w);
                    tx.live_only();
                }
                Phase::Move => {
                    if drag.clicks >= 2 || !drag.data.is_finite() {
                        tx.live_only();
                        return;
                    }
                    let next = (drag.data + drag.dx).round().clamp(min_w, max_w);
                    if let Some(live) = &live_cb {
                        live(s, Some((tk_owned.clone(), col_idx, next)), tx);
                    }
                }
                Phase::Up => {
                    if let Some(live) = &live_cb {
                        live(s, None, tx);
                    }
                    if !drag.cancelled() && drag.clicks < 2 && drag.data.is_finite() {
                        let final_w = (drag.data + drag.dx).round().clamp(min_w, max_w);
                        pres_cb(
                            s,
                            tk_owned.clone(),
                            cols,
                            rows,
                            crate::sidecar_host::TableOverlayOp::SetWidth {
                                col: col_idx,
                                width: Some(final_w),
                            },
                            tx,
                        );
                    }
                }
            }
        })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_table_menu_trigger<S: 'static>(
    model: &TableModel,
    menu_key: &str,
    ref_cell: (usize, usize),
    is_open: bool,
    theme: WorkbenchTheme,
    callbacks: &TableCallbacks<S>,
) -> El {
    let kit = theme.kit();
    let toggle_range = model.range.clone();
    let on_toggle = Rc::clone(&callbacks.on_toggle_menu);
    let trigger_btn = Button::new("⋯")
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .expanded(is_open)
        .help(tr("table.current_scope"))
        .on_press(move |s: &mut S, tx: &mut Tx| {
            on_toggle(s, toggle_range.clone(), ref_cell, tx);
        })
        .build(&kit)
        .key(format!("{menu_key}-button"));

    Menu::new(menu_key)
        .trigger(trigger_btn)
        .open(is_open)
        .build_trigger(&kit)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn mount_table_menu_overlay<S: 'static>(
    model: &TableModel,
    menu_key: &str,
    ref_cell: (usize, usize),
    show_ops_menu: bool,
    preview_op: Option<&TableOp>,
    pres_ctx: Option<&TablePresentationContext<'_>>,
    col_widths: &[f32],
    theme: WorkbenchTheme,
    callbacks: &TableCallbacks<S>,
    overlay_layer: &mut Vec<El>,
) {
    let kit = theme.kit();
    let (ref_row, ref_col) = ref_cell;
    let on_close = Rc::clone(&callbacks.on_close_menu);
    let mut menu = Menu::new(menu_key)
        .label(tr("table.actions"))
        .open(true)
        .placement(Placement::BottomEnd)
        .min_width(256.0)
        .on_close_tx(move |s: &mut S, tx: &mut Tx| {
            on_close(s, tx);
        });

    if show_ops_menu {
        let items = table_action_items(
            ref_row,
            ref_col,
            model.schema_columns,
            model.alignment(ref_col),
        );
        for (idx, item) in items.into_iter().enumerate() {
            if let Some(ref section) = item.section {
                if idx > 0 {
                    menu = menu.separator();
                }
                menu = menu.group_label(section);
            }
            let is_previewed = preview_op == Some(&item.op);
            let row_el = menu_action_row(
                menu_key,
                idx,
                model.range.clone(),
                item,
                is_previewed,
                &kit,
                theme,
                callbacks,
            );
            menu = menu.custom(row_el);
        }
    }

    if let Some(pres) = pres_ctx.filter(|p| p.can_persist)
        && let Some(on_pres) = &callbacks.on_presentation
    {
        if show_ops_menu {
            menu = menu.separator();
        }
        menu = append_presentation_menu_items(
            menu,
            menu_key,
            model,
            ref_cell,
            pres,
            col_widths,
            &kit,
            theme,
            on_pres,
            &callbacks.on_close_menu,
        );
    }

    menu.build_overlay(&kit, overlay_layer);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn append_presentation_menu_items<S: 'static>(
    mut menu: Menu,
    menu_key: &str,
    model: &TableModel,
    ref_cell: (usize, usize),
    pres_ctx: &TablePresentationContext<'_>,
    col_widths: &[f32],
    kit: &Kit,
    theme: WorkbenchTheme,
    on_pres: &TablePresentationCb<S>,
    on_close: &TableCloseMenuCb<S>,
) -> Menu {
    use crate::sidecar_host::{TABLE_COL_WIDTH_MAX, TABLE_COL_WIDTH_MIN, TableOverlayOp};
    let (ref_row, ref_col) = ref_cell;
    let cols = model.columns.max(1);
    let rows = model.rows();
    let cur_w = col_widths.get(ref_col).copied().unwrap_or(140.0);
    let pres = pres_ctx.presentation;
    let is_nowrap = pres.is_some_and(|p| p.nowrap.get(ref_col).copied().unwrap_or(false));
    let is_merged = pres.is_some_and(|p| {
        p.merges
            .iter()
            .any(|m| crate::sidecar_host::merge_covers(m, ref_row, ref_col))
    });
    let has_overlay = pres.is_some_and(|p| !p.is_empty());

    menu = menu.group_label(tr("table.display_overlay"));
    let entries: Vec<(&str, String, bool, bool, TableOverlayOp)> = vec![
        (
            "widen",
            tr("table.widen_column"),
            ref_col < cols && cur_w < TABLE_COL_WIDTH_MAX,
            false,
            TableOverlayOp::SetWidth {
                col: ref_col,
                width: Some((cur_w + 48.0).clamp(TABLE_COL_WIDTH_MIN, TABLE_COL_WIDTH_MAX)),
            },
        ),
        (
            "narrow",
            tr("table.narrow_column"),
            ref_col < cols && cur_w > TABLE_COL_WIDTH_MIN,
            false,
            TableOverlayOp::SetWidth {
                col: ref_col,
                width: Some((cur_w - 48.0).clamp(TABLE_COL_WIDTH_MIN, TABLE_COL_WIDTH_MAX)),
            },
        ),
        (
            "nowrap",
            tr("table.nowrap_column"),
            ref_col < cols,
            is_nowrap,
            TableOverlayOp::ToggleNowrap { col: ref_col },
        ),
        (
            "merge-right",
            tr("table.merge_right"),
            ref_col + 1 < cols,
            false,
            TableOverlayOp::AddMerge(pica_workspace::CellMerge {
                row: ref_row,
                col: ref_col,
                row_span: 1,
                col_span: 2,
            }),
        ),
        (
            "merge-down",
            tr("table.merge_down"),
            ref_row + 1 < rows,
            false,
            TableOverlayOp::AddMerge(pica_workspace::CellMerge {
                row: ref_row,
                col: ref_col,
                row_span: 2,
                col_span: 1,
            }),
        ),
        (
            "unmerge",
            tr("table.unmerge_cell"),
            is_merged,
            false,
            TableOverlayOp::UnmergeCell {
                row: ref_row,
                col: ref_col,
            },
        ),
        (
            "reset-display",
            tr("table.reset_display"),
            has_overlay,
            false,
            TableOverlayOp::Reset,
        ),
    ];

    for (slug, label, enabled, checked, op) in entries {
        let tk = pres_ctx.table_key.to_owned();
        let cb = Rc::clone(on_pres);
        let close = Rc::clone(on_close);
        let is_check = slug == "nowrap";
        let mut r = row()
            .key(format!("{menu_key}-pres-{slug}"))
            .role(if is_check {
                "menuitemcheckbox"
            } else {
                "menuitem"
            })
            .label(label.clone())
            .min_h(28.0)
            .px(10.0)
            .py(4.0)
            .gap(8.0)
            .items_center()
            .radius(4.0)
            .disabled(!enabled)
            .focusable(enabled);
        if is_check {
            r = r.checked(checked);
        }
        if enabled {
            r = r
                .cursor(Cursor::Pointer)
                .hover(theme.hover)
                .focus_ring(1.5, 1.0, theme.accent)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    cb(s, tk.clone(), cols, rows, op.clone(), tx);
                    close(s, tx);
                });
        } else {
            r = r.opacity(0.55);
        }
        r = r.child(
            text(label)
                .font(theme.ui)
                .color(if enabled { theme.ink } else { theme.muted })
                .shrink()
                .a11y_hidden(),
        );
        if checked {
            r = r.child(spacer()).child(
                icon(kit.glyph.check_small, 14.0)
                    .color(theme.accent)
                    .a11y_hidden(),
            );
        }
        menu = menu.custom(r);
    }
    menu
}

#[allow(clippy::too_many_arguments)]
pub(super) fn mount_table_menu<S: 'static>(
    model: &TableModel,
    table_key: &str,
    menu_key: &str,
    ref_cell: (usize, usize),
    is_open: bool,
    show_ops_menu: bool,
    preview_op: Option<&TableOp>,
    pres_ctx: Option<&TablePresentationContext<'_>>,
    col_widths: &[f32],
    theme: WorkbenchTheme,
    callbacks: &TableCallbacks<S>,
    overlay_layer: &mut Vec<El>,
) {
    if !callbacks.inspector_trigger {
        let trigger_anchor =
            build_table_menu_trigger(model, menu_key, ref_cell, is_open, theme, callbacks)
                .anchored_fit(table_key, Side::Top, Align::End, 4.0);
        overlay_layer.push(trigger_anchor);
    }

    if is_open {
        mount_table_menu_overlay(
            model,
            menu_key,
            ref_cell,
            show_ops_menu,
            preview_op,
            pres_ctx,
            col_widths,
            theme,
            callbacks,
            overlay_layer,
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn menu_action_row<S: 'static>(
    menu_key: &str,
    idx: usize,
    table_range: Range<BufferOffset>,
    item: TableActionItem,
    is_previewed: bool,
    kit: &Kit,
    theme: WorkbenchTheme,
    callbacks: &TableCallbacks<S>,
) -> El {
    let role = if matches!(item.op, TableOp::SetAlignment { .. }) {
        "menuitemradio"
    } else {
        "menuitem"
    };
    let ink = if !item.enabled {
        theme.muted
    } else if item.danger {
        theme.error
    } else {
        theme.ink
    };

    let mut row_el = row()
        .key(format!("{menu_key}-op-{idx}"))
        .role(role)
        .label(item.label.clone())
        .min_h(28.0)
        .px(10.0)
        .py(4.0)
        .gap(8.0)
        .items_center()
        .radius(4.0)
        .disabled(!item.enabled)
        .focusable(item.enabled);

    if matches!(item.op, TableOp::SetAlignment { .. }) {
        row_el = row_el.checked(item.checked);
    }

    if is_previewed && item.enabled {
        row_el = row_el.fill(theme.hover);
    } else if item.enabled {
        row_el = row_el.hover(theme.hover).focus_ring(1.5, 1.0, theme.accent);
    }

    if item.enabled {
        let focus_op = item.op.clone();
        let on_focus = Rc::clone(&callbacks.on_hover_op);
        let apply_op = item.op.clone();
        let on_apply = Rc::clone(&callbacks.on_apply_op);
        let on_close = Rc::clone(&callbacks.on_close_menu);

        // Paint hover purely via Rune `.hover(...)` without committing `view()` on every
        // menu item crossed by the pointer; keyboard focus keeps structural previews active.
        row_el = row_el
            .cursor(Cursor::Pointer)
            .on_focus_change(move |s: &mut S, focused: bool, tx: &mut Tx| {
                on_focus(s, focused.then(|| focus_op.clone()), tx);
            })
            .on_press(move |s: &mut S, tx: &mut Tx| {
                on_apply(s, table_range.clone(), apply_op.clone(), tx);
                on_close(s, tx);
            });
    } else {
        row_el = row_el.opacity(0.55);
    }

    row_el = row_el.child(
        text(item.label)
            .font(theme.ui)
            .color(ink)
            .shrink()
            .a11y_hidden(),
    );

    if item.checked {
        row_el = row_el.child(spacer()).child(
            icon(kit.glyph.check_small, 14.0)
                .color(theme.accent)
                .a11y_hidden(),
        );
    }

    row_el
}

pub(super) fn align_of(alignment: ColumnAlignment) -> Align {
    match alignment {
        ColumnAlignment::None | ColumnAlignment::Left => Align::Start,
        ColumnAlignment::Center => Align::Center,
        ColumnAlignment::Right => Align::End,
    }
}
