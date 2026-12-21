//! Top-level 2D table island view, column track layout, and overlay mounting.

use std::ops::Range;
use std::rc::Rc;

use pica_buffer::BufferOffset;
use pica_editor::TableOp;
use rune::{Color, El, GridTrack, Span, Tx, col, el};

use crate::layout_engine::DocumentStyleSheet;
use crate::theme::WorkbenchTheme;

use super::INSERT_PREVIEW_BAR_PT;
use super::body::TableRows;
use super::menu::*;
use super::model::*;
use super::ops::*;
use super::view_rows::*;

pub(super) type TableCellClickCb<S> =
    Rc<dyn Fn(&mut S, Range<BufferOffset>, usize, usize, &mut Tx)>;
pub(super) type TableToggleMenuCb<S> =
    Rc<dyn Fn(&mut S, Range<BufferOffset>, (usize, usize), &mut Tx)>;
pub(super) type TableCloseMenuCb<S> = Rc<dyn Fn(&mut S, &mut Tx)>;
pub(super) type TableHoverOpCb<S> = Rc<dyn Fn(&mut S, Option<TableOp>, &mut Tx)>;
pub(super) type TableApplyOpCb<S> = Rc<dyn Fn(&mut S, Range<BufferOffset>, TableOp, &mut Tx)>;
pub(super) type TableOpenDefinitionCb<S> =
    Rc<dyn Fn(&mut S, crate::definitions::DefinitionPopover, &mut Tx)>;
pub(super) type TableFollowLinkCb<S> = Rc<dyn Fn(&mut S, &str, &mut Tx)>;
pub(super) type TablePresentationCb<S> =
    Rc<dyn Fn(&mut S, String, usize, usize, crate::sidecar_host::TableOverlayOp, &mut Tx)>;
pub(super) type TableLiveResizeCb<S> = Rc<dyn Fn(&mut S, Option<(String, usize, f32)>, &mut Tx)>;

/// Event callbacks wired by the host view into [`table_island_view`].
pub(crate) struct TableCallbacks<S: 'static> {
    /// The right-hand inspector owns the trigger when visible.
    pub inspector_trigger: bool,
    /// Fired when the user clicks a table cell `(table_range, row, column)`.
    pub on_cell_click: TableCellClickCb<S>,
    /// Fired when the user toggles the floating table actions trigger or right-clicks a cell.
    pub on_toggle_menu: TableToggleMenuCb<S>,
    /// Fired when the menu closes (Escape, outside press, or after selecting an action).
    pub on_close_menu: TableCloseMenuCb<S>,
    /// Fired when a menu item gains/loses hover or keyboard focus for live preview painting.
    pub on_hover_op: TableHoverOpCb<S>,
    /// Fired when an enabled [`TableOp`] is committed from the menu.
    pub on_apply_op: TableApplyOpCb<S>,
    /// Optional handler opening an anchored footnote/term popover from a table cell.
    pub on_open_definition: Option<TableOpenDefinitionCb<S>>,
    /// Optional handler following a Markdown link on `Cmd/Ctrl+Click` inside a non-active cell.
    pub on_follow_link: Option<TableFollowLinkCb<S>>,
    /// Optional handler persisting display-only presentation overlays (never mutates `.md`).
    pub on_presentation: Option<TablePresentationCb<S>>,
    /// Optional handler updating transient live column-resize preview during header drag.
    pub on_live_resize: Option<TableLiveResizeCb<S>>,
}

/// Live projected text, inline spans, caret, IME preedit, and highlights for the
/// single table cell currently containing the editor's caret/selection.
pub(crate) struct ActiveCellDisplay {
    /// Active `(row, column)` cell (`0` = header row).
    pub cell: (usize, usize),
    /// Projected visible text (including any revealed inline delimiters and IME preedit).
    pub text: String,
    /// Styled inline spans derived from CST runs and IME preedit.
    pub spans: Vec<Span>,
    /// Strikethrough byte ranges.
    pub strikes: Vec<(usize, usize, Option<Color>)>,
    /// Superscript / subscript vertical baseline offsets.
    pub baseline_offsets: Vec<(Range<usize>, f32)>,
    /// Keycap or inline box decorations (e.g. `<kbd>`).
    pub span_boxes: Vec<(Range<usize>, rune::SpanBox)>,
    /// Zero-width inline anchors (e.g. for live floating `$math$` edit micro-popovers).
    pub inline_anchors: Vec<(usize, f32, El)>,
    /// Caret byte offset within `text`, if inside this cell.
    pub caret_at: Option<usize>,
    /// Selection, find-match, inline-code, diagnostic, and agent highlights.
    pub highlights: Vec<(Range<usize>, Color)>,
    /// Caret mount and blink display state for this active table cell.
    pub caret: crate::view::CaretDisplay,
    /// Stable leaf-compatible element key (`leaf-{start}-{end}-{idx}`) for pointer offset hits.
    pub leaf_key: String,
}

/// Renders an interactive, accessible 2D CST-backed GFM table with:
/// - `role="table"`, `row_count`, `column_count`, `row_index`, `column_index`
/// - GFM alignments, header/zebra styling, cell click & right-click menu entry
/// - Live geometric preview highlight bars/tints for hovered/focused [`TableOp`]s
/// - Floating [`El::anchored_fit`] trigger button + [`rune_kit::Menu`] mounted in `overlay_layer`
#[cfg(test)]
#[must_use]
pub(crate) fn table_island_view<S: 'static>(
    model: &TableModel,
    menu_state: &TableMenuState,
    theme: WorkbenchTheme,
    callbacks: TableCallbacks<S>,
    overlay_layer: &mut Vec<El>,
) -> El {
    table_island_view_configured(model, menu_state, theme, callbacks, overlay_layer, true)
}

/// Renders an interactive 2D CST-backed GFM table, optionally omitting the
/// structural row/column operations trigger when `table_operations` is disabled.
#[cfg(test)]
#[must_use]
pub(crate) fn table_island_view_configured<S: 'static>(
    model: &TableModel,
    menu_state: &TableMenuState,
    theme: WorkbenchTheme,
    callbacks: TableCallbacks<S>,
    overlay_layer: &mut Vec<El>,
    show_ops_menu: bool,
) -> El {
    table_island_view_with_edit(
        model.clone(),
        [680., 720.],
        menu_state,
        theme,
        callbacks,
        Some(overlay_layer),
        show_ops_menu,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
    )
}

/// Renders an interactive 2D GFM table that remains a crisp 2D grid even while
/// the caret or selection is actively editing one cell (`active_edit`).
#[must_use]
#[allow(clippy::too_many_arguments)]
pub(crate) fn table_island_view_with_edit<S: 'static>(
    model: TableModel,
    viewport: [f32; 2],
    menu_state: &TableMenuState,
    theme: WorkbenchTheme,
    callbacks: TableCallbacks<S>,
    overlay_layer: Option<&mut Vec<El>>,
    show_ops_menu: bool,
    active_edit: Option<&ActiveCellDisplay>,
    math_ctx: Option<TableMathContext<'_>>,
    media_ctx: Option<TableMediaContext<'_>>,
    glossary: Option<&Rc<pica_markdown::GlossaryIndex>>,
    stylesheet: Option<&DocumentStyleSheet>,
    selection: Option<&Range<BufferOffset>>,
    pres_ctx: Option<TablePresentationContext<'_>>,
) -> El {
    let fallback_sheet;
    let sheet = match stylesheet {
        Some(s) => s,
        None => {
            fallback_sheet = DocumentStyleSheet::resolve(
                theme,
                &pica_settings::TypographySettings::default(),
                &pica_settings::SyntaxStylesSettings::default(),
            );
            &fallback_sheet
        }
    };
    let columns = model.columns.max(1);
    let rows = model.rows();
    let table_key = model.element_key().to_owned();
    let menu_key = format!("{table_key}-actions");
    let is_open = menu_state.is_open_for(&model.range);
    let active_cell = active_edit
        .map(|edit| edit.cell)
        .or_else(|| menu_state.active_cell_for(&model.range));
    let preview_op = menu_state.hovered_op_for(&model.range);

    let outline_color = if is_open {
        theme.accent.alpha(0.55)
    } else {
        Color::TRANSPARENT
    };
    let merges = valid_merges(pres_ctx.as_ref(), rows, columns);
    let (col_widths, tracks, total_min_w, _) =
        compute_column_tracks(&model, pres_ctx.as_ref(), !merges.is_empty());
    let inline_corner_trigger =
        show_ops_menu && !callbacks.inspector_trigger && overlay_layer.is_none();

    let wide = total_min_w > viewport[0];
    let mut grid = col().w_full();
    if wide {
        grid = grid.min_w(total_min_w);
    }

    if matches!(preview_op, Some(TableOp::InsertRow { at: 0 })) {
        grid = grid.child(insert_row_bar(&table_key, 0, theme));
    }

    // Mount floating anchored trigger (`El::anchored_fit`) and `rune_kit::Menu` in `overlay_layer`.
    if show_ops_menu && let Some(layer) = overlay_layer {
        let ref_cell = active_cell.unwrap_or((0, 0));
        mount_table_menu(
            &model,
            &table_key,
            &menu_key,
            ref_cell,
            is_open,
            show_ops_menu,
            preview_op,
            pres_ctx.as_ref(),
            &col_widths,
            theme,
            &callbacks,
            layer,
        );
    }

    let data = TableRows {
        model,
        widths: col_widths,
        tracks,
        merges,
        nowrap: pres_ctx
            .and_then(|p| p.presentation)
            .map(|p| p.nowrap.clone())
            .unwrap_or_default(),
        active: active_cell,
        preview: preview_op.cloned(),
        theme,
        sheet: *sheet,
        math: math_ctx.map(|c| (c.store.clone(), c.scale)),
        media: media_ctx.map(|c| (c.store.clone(), c.doc_rel.to_owned())),
        glossary: glossary.cloned(),
        selection: selection.cloned(),
        callbacks,
    };
    let mut header_row = build_row(
        &data,
        0,
        active_edit,
        pres_ctx.as_ref(),
        inline_corner_trigger,
    );
    if data.model.body.len() >= 6 {
        header_row = header_row.sticky_top(0.0).stuck_shadow(rune::Shadow {
            x: 0.0,
            y: 1.0,
            blur: 4.0,
            spread: 0.0,
            color: Color::BLACK.alpha(if theme.dark { 0.28 } else { 0.08 }),
            inset: false,
        });
    }
    grid = grid.child(header_row);

    if inline_corner_trigger {
        let ref_cell = active_cell.unwrap_or((0, 0));
        let trigger = build_table_menu_trigger(
            &data.model,
            &menu_key,
            ref_cell,
            is_open,
            theme,
            &data.callbacks,
        );
        grid = grid.child(
            el().key(format!("{table_key}-corner-ops"))
                .pin(None, Some(4.0), Some(6.0), None)
                .child(trigger),
        );
    }

    grid = data.append(grid, active_edit);

    if matches!(preview_op, Some(TableOp::InsertRow { at }) if *at >= rows) {
        grid = grid.child(insert_row_bar(&table_key, rows, theme));
    }

    // Keep `{table_key}-grid-frame` permanently mounted around `grid` so dragging a
    // column across the viewport width threshold never changes keyed paths and
    // cancels the active drag (#550). Mount `{table_key}-scroll` as a non-interactive
    // overlay rect only when `wide` so Find-in-table centering only targets bounded
    // scroll containers (never unbounded multi-thousand-pixel narrow tables).
    let scroll_shell = el()
        .key(format!("{table_key}-grid-frame"))
        .motion(rune::Spring::NONE)
        .w_full()
        .min_w(0.0);
    let grid = if wide {
        if rows > super::body::EAGER_ROWS + 1 {
            scroll_shell
                .h((viewport[1] * 0.55).clamp(220., 620.))
                .scroll_xy()
                .child(grid)
        } else {
            scroll_shell.scroll_x().child(grid)
        }
    } else {
        scroll_shell.child(grid)
    };

    let mut table_col = col()
        .key(table_key.clone())
        .motion(rune::Spring::NONE)
        .role("table")
        .label(format!("Table: {rows} rows, {columns} columns"))
        .row_count(rows)
        .column_count(columns)
        .w_full()
        .fill(sheet.table.background.unwrap_or(theme.paper))
        .border(if is_open { 1.0 } else { 0.0 }, outline_color)
        .radius(sheet.table.radius)
        .clip_rounded(sheet.table.radius)
        .child(grid);
    if wide {
        table_col = table_col.child(
            el().key(format!("{table_key}-scroll"))
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .a11y_hidden(),
        );
    }
    table_col
}

/// Mounts only the open `rune_kit::Menu` overlay for `model` (used by virtualized
/// documents where individual row builders do not own the top-level `overlays` vector).
#[allow(clippy::too_many_arguments)]
pub(crate) fn mount_active_table_menu_overlay<S: 'static>(
    model: &TableModel,
    menu_state: &TableMenuState,
    show_ops_menu: bool,
    pres_ctx: Option<TablePresentationContext<'_>>,
    theme: WorkbenchTheme,
    callbacks: &TableCallbacks<S>,
    overlay_layer: &mut Vec<El>,
) {
    if !menu_state.is_open_for(&model.range) {
        return;
    }
    let table_key = model.element_key();
    let menu_key = format!("{table_key}-actions");
    let ref_cell = menu_state.active_cell_for(&model.range).unwrap_or((0, 0));
    let preview_op = menu_state.hovered_op_for(&model.range);
    let merges = valid_merges(pres_ctx.as_ref(), model.rows(), model.columns.max(1));
    let (col_widths, _, _, _) = compute_column_tracks(model, pres_ctx.as_ref(), !merges.is_empty());
    mount_table_menu_overlay(
        model,
        &menu_key,
        ref_cell,
        show_ops_menu,
        preview_op,
        pres_ctx.as_ref(),
        &col_widths,
        theme,
        callbacks,
        overlay_layer,
    );
}

pub(super) fn insert_row_bar(table_key: &str, at: usize, theme: WorkbenchTheme) -> El {
    el().key(format!("{table_key}-preview-insert-row-{at}"))
        .w_full()
        .h(INSERT_PREVIEW_BAR_PT)
        .fill(theme.accent)
        .a11y_hidden()
}

/// Validates persisted display-only cell merges against `(rows, columns)` and
/// drops any out-of-bounds or overlapping spans so display layout never glitches.
pub(super) fn valid_merges(
    pres_ctx: Option<&TablePresentationContext<'_>>,
    rows: usize,
    columns: usize,
) -> Vec<pica_workspace::CellMerge> {
    let Some(pres) = pres_ctx.and_then(|p| p.presentation) else {
        return Vec::new();
    };
    let mut accepted: Vec<pica_workspace::CellMerge> = Vec::new();
    for m in &pres.merges {
        if !m.fits_columns(columns)
            || (m.row_span == 1 && m.col_span == 1)
            || m.row.checked_add(m.row_span).is_none_or(|end| end > rows)
        {
            continue;
        }
        let overlaps = accepted.iter().any(|e| {
            e.row < m.row + m.row_span
                && m.row < e.row + e.row_span
                && e.col < m.col + m.col_span
                && m.col < e.col + e.col_span
        });
        if !overlaps {
            accepted.push(m.clone());
        }
    }
    accepted
}

/// Estimates proportional CSS grid tracks (`minmax(min, share fr)`) from cell
/// contents plus any fingerprint-guarded sidecar `widths` / `nowrap` overlays.
pub(super) fn compute_column_tracks(
    model: &TableModel,
    pres_ctx: Option<&TablePresentationContext<'_>>,
    has_merges: bool,
) -> (Vec<f32>, Vec<GridTrack>, f32, bool) {
    let cols = model.columns.max(1);
    let mut max_ems = vec![4.0_f32; cols];
    let measure = |s: &str| -> f32 {
        s.split('\n')
            .map(|line| {
                let mut width = 0.0_f32;
                for ch in line.chars() {
                    width += if (ch as u32) >= 0x1100 { 1.85 } else { 0.95 };
                }
                width
            })
            .fold(0.0_f32, f32::max)
    };
    for (c, cell) in model.header.iter().enumerate() {
        if let Some(slot) = max_ems.get_mut(c) {
            *slot = slot.max(measure(cell));
            if model.header_images.get(c).is_some_and(|v| !v.is_empty()) {
                *slot = slot.max(10.0);
            }
        }
    }
    for (r_idx, row_cells) in model.body.iter().enumerate() {
        for (c, cell) in row_cells.iter().enumerate() {
            if let Some(slot) = max_ems.get_mut(c) {
                *slot = slot.max(measure(cell));
                if model
                    .body_images
                    .get(r_idx)
                    .and_then(|row| row.get(c))
                    .is_some_and(|v| !v.is_empty())
                {
                    *slot = slot.max(10.0);
                }
            }
        }
    }
    let min_cap = if cols >= 6 { 180.0 } else { 220.0 };
    let pres = pres_ctx.and_then(|p| p.presentation);
    let live_resize = pres_ctx.and_then(|p| p.live_resize);
    let mut has_custom = false;
    let mut col_widths = Vec::with_capacity(cols);
    for (c, &em) in max_ems.iter().enumerate() {
        let explicit = live_resize
            .filter(|(lc, _)| *lc == c)
            .map(|(_, w)| w)
            .or_else(|| pres.and_then(|p| p.widths.get(c).copied().flatten()));
        let is_nowrap = pres.is_some_and(|p| p.nowrap.get(c).copied().unwrap_or(false));
        let w = if let Some(ew) = explicit {
            has_custom = true;
            ew.clamp(
                crate::sidecar_host::TABLE_COL_WIDTH_MIN,
                crate::sidecar_host::TABLE_COL_WIDTH_MAX,
            )
        } else if is_nowrap {
            has_custom = true;
            (em * 8.4 + 34.0).clamp(96.0, 420.0)
        } else {
            (em * 7.8 + 28.0).clamp(72.0, min_cap)
        };
        col_widths.push(w);
    }
    let proportional = has_custom || has_merges;
    let mut tracks = Vec::with_capacity(cols);
    let mut total_min = 0.0_f32;
    for (&w, &em) in col_widths.iter().zip(max_ems.iter()) {
        total_min += w;
        let share = if proportional {
            (w / 10.0).max(1.0)
        } else {
            em.clamp(4.0, 32.0)
        };
        tracks.push(GridTrack::new(w, share));
    }
    (col_widths, tracks, total_min, has_custom)
}
