//! Keep the heading aligned to the text column. Reveal the level and section
//! fold toggle calmly on hover, and collapse folded sections to one title line.

use pica_buffer::BufferOffset;
use pica_settings::HeadingBadgeMode;
use rune::{Cursor, El, col, row, text};

use crate::document::LeafSnapshot;
use crate::layout_engine::DocumentStyleSheet;
use crate::section_fold::{
    HeadingFoldVisual, heading_fold_leading_chevron, heading_fold_trailing_controls,
};
use crate::state::WorkbenchState;
use crate::theme::WorkbenchTheme;
use crate::view::blocks::{BlockControl, DisplayChange, resolve_block_offset};

/// Optional collapsible heading section descriptor wired from `BlockRenderCtx`.
pub(in crate::view) struct HeadingFoldSlot<'a> {
    pub(in crate::view) visual: &'a HeadingFoldVisual,
    pub(in crate::view) control: BlockControl,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn frame(
    key_prefix: &str,
    element: El,
    block_index: usize,
    block_start: BufferOffset,
    leaf: &LeafSnapshot,
    level: u8,
    theme: WorkbenchTheme,
    sheet: &DocumentStyleSheet,
    leaf_revealed: bool,
    window_key: Option<&str>,
    section_fold: Option<HeadingFoldSlot<'_>>,
    heading_badge_mode: HeadingBadgeMode,
    rail_visible: bool,
    is_read_only: bool,
) -> El {
    let hb = sheet.heading(level);
    let clamped_level = level.clamp(1, 6);
    let level_label = format!("H{clamped_level}");
    let badge_h = 16.0_f32;
    let top_pad = hb.anchor_top_offset(badge_h, 0.0) - hb.padding_y;
    let (_badge_fill, _badge_border, badge_ink) =
        theme.heading_badge_colors(clamped_level, leaf_revealed);
    let show_trailing_badge = match heading_badge_mode {
        HeadingBadgeMode::Trailing => true,
        HeadingBadgeMode::MergedMargin => !rail_visible,
        HeadingBadgeMode::Hidden => false,
    };
    let badge_pill = show_trailing_badge.then(|| {
        // Attach `.group_opacity(0., 1.)` directly on `badge_pill` (the same
        // node as `.hover(theme.hover)`) so `.hover(...)` never shadows group
        // opacity reveal (#594 Phase 1 / §7 #4).
        let mut pill = row()
            .key(format!(
                "{key_prefix}heading-level-{block_index}-{}",
                leaf.index
            ))
            .role("note")
            .label(format!("Heading level {clamped_level}"))
            .w(24.0)
            .h(badge_h)
            .center()
            .group_opacity(0., 1.)
            .child(
                text(level_label)
                    .font(theme.mono_xs)
                    .color(badge_ink)
                    .a11y_hidden(),
            );
        if let Some(wkey) = window_key {
            let wkey_cb = wkey.to_owned();
            let rel_off = leaf
                .content_range
                .start
                .get()
                .saturating_sub(block_start.get());
            pill = pill.cursor(Cursor::Pointer).hover(theme.hover).on_press(
                move |s: &mut WorkbenchState, tx: &mut rune::Tx| {
                    use crate::state::WindowHost as _;
                    let _ = s.route(&wkey_cb, |w| {
                        if let Some(at) = resolve_block_offset(w, block_index, rel_off) {
                            w.select_buffer_range(at..at, false);
                        }
                    });
                    tx.focus(s.active_editor_key(&wkey_cb), false);
                },
            );
        }
        pill
    });
    let is_collapsed = section_fold.as_ref().is_some_and(|s| s.visual.is_collapsed);
    let mut heading_row = row()
        .key(format!(
            "{key_prefix}heading-row-{block_index}-{}",
            leaf.index
        ))
        .w_full()
        .min_w(0.)
        .hover_group()
        .items_start()
        .gap(6.);

    let mut trailing_fold: Option<El> = None;
    if let Some(slot) = section_fold
        && let Some(wkey) = window_key
    {
        let next_collapsed = !slot.visual.is_collapsed;
        let body_range = BufferOffset::new(slot.visual.body_byte_range.start)
            ..BufferOffset::new(slot.visual.body_byte_range.end);
        let heading_end = leaf.content_range.end;
        let make_toggle = |control: BlockControl, wkey_cb: String| {
            let body_r = body_range.clone();
            move |s: &mut WorkbenchState, tx: &mut rune::Tx| {
                control.apply(
                    s,
                    &wkey_cb,
                    block_index,
                    DisplayChange::HeadingSection {
                        collapsed: next_collapsed,
                        body_range: body_r.clone(),
                        heading_end,
                    },
                    tx,
                );
            }
        };
        if slot.visual.is_collapsed {
            let leading = heading_fold_leading_chevron(
                format!("{key_prefix}heading-fold-b{block_index}"),
                theme,
                make_toggle(slot.control.clone(), wkey.to_owned()),
            );
            heading_row = heading_row.child(
                col()
                    .key(format!(
                        "{key_prefix}heading-lead-slot-{block_index}-{}",
                        leaf.index
                    ))
                    .pt(top_pad)
                    .shrink_by(0.)
                    .child(leading),
            );
        }
        trailing_fold = Some(heading_fold_trailing_controls(
            key_prefix,
            block_index,
            slot.visual,
            is_read_only,
            theme,
            make_toggle(slot.control, wkey.to_owned()),
        ));
    }

    heading_row = heading_row.child(
        col()
            .key(format!(
                "{key_prefix}heading-body-slot-{block_index}-{}",
                leaf.index
            ))
            .grow(1.)
            .min_w(0.)
            .child(element),
    );
    let collapsed_fold = if let Some(fold_ctrl) = trailing_fold {
        if !is_collapsed {
            heading_row = heading_row.child(
                col()
                    .key(format!(
                        "{key_prefix}heading-fold-slot-{block_index}-{}",
                        leaf.index
                    ))
                    .pt(top_pad)
                    .shrink_by(0.)
                    .child(fold_ctrl),
            );
            None
        } else {
            Some(fold_ctrl)
        }
    } else {
        None
    };
    if let Some(badge_pill) = badge_pill {
        heading_row = heading_row.child(
            col()
                .key(format!(
                    "{key_prefix}heading-badge-slot-{block_index}-{}",
                    leaf.index
                ))
                .pt(top_pad)
                .shrink_by(0.)
                .child(badge_pill),
        );
    }

    let mut box_el = col()
        .key(format!(
            "{key_prefix}heading-frame-{block_index}-{}",
            leaf.index
        ))
        .motion(rune::Spring::NONE)
        .instant_changes()
        .w_full()
        .min_w(0.0);
    if hb.padding_x > 0.0 {
        box_el = box_el.px(hb.padding_x);
    }
    if hb.padding_y > 0.0 {
        box_el = box_el.py(hb.padding_y);
    } else if hb.border_bottom > 0.0 || is_collapsed {
        box_el = box_el.pb(6.0);
    }
    if let Some(bg) = hb.background {
        box_el = box_el.fill(bg).radius(hb.radius);
    }
    if hb.border_left > 0.0 || hb.border_bottom > 0.0 {
        box_el = box_el.border_sides(
            [0.0, 0.0, hb.border_bottom, hb.border_left],
            hb.accent_color,
        );
    } else if is_collapsed {
        box_el = box_el.border_sides(
            [0.0, 0.0, sheet.lines.heading_fold_rule_thickness, 0.0],
            sheet.lines.heading_fold_rule_color,
        );
    }
    let out = box_el.child(heading_row);
    if let Some(fold_ctrl) = collapsed_fold {
        out.child(
            row()
                .key(format!(
                    "{key_prefix}heading-fold-slot-{block_index}-{}",
                    leaf.index
                ))
                .w_full()
                .min_w(0.)
                .pl(24.0)
                .pt(2.0)
                .items_center()
                .child(fold_ctrl),
        )
    } else {
        out
    }
}
