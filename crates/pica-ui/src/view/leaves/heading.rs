//! Keep the heading aligned to the text column. Reveal the level on hover.
use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn frame(
    element: El,
    block_index: usize,
    block_start: BufferOffset,
    leaf: &LeafSnapshot,
    level: u8,
    theme: WorkbenchTheme,
    sheet: &DocumentStyleSheet,
    leaf_revealed: bool,
    window_key: Option<&str>,
) -> El {
    let hb = sheet.heading(level);
    let clamped_level = level.clamp(1, 6);
    let level_label = format!("H{clamped_level}");
    let badge_h = 16.0_f32;
    let top_pad = ((hb.font.line_px() - badge_h) * 0.5).max(0.0);
    let (badge_fill, badge_border, badge_ink) =
        theme.heading_badge_colors(clamped_level, leaf_revealed);
    let plain = hb.padding_x == 0.0 && hb.border_left == 0.0 && hb.background.is_none();
    let mut badge_pill = row()
        .key(format!("heading-level-{block_index}-{}", leaf.index))
        .role("note")
        .label(format!("Heading level {clamped_level}"))
        .w(24.0)
        .h(badge_h)
        .center()
        .child(
            row()
                .size(24., badge_h)
                .center()
                .group_opacity(if plain { 0. } else { 1. }, 1.)
                .radius(4.0)
                .fill(badge_fill)
                .border(1.0, badge_border)
                .child(
                    text(level_label)
                        .font(theme.mono_xs)
                        .color(badge_ink)
                        .a11y_hidden(),
                ),
        );
    if let Some(wkey) = window_key {
        let wkey_cb = wkey.to_owned();
        let rel_off = leaf
            .content_range
            .start
            .get()
            .saturating_sub(block_start.get());
        badge_pill = badge_pill
            .cursor(Cursor::Pointer)
            .hover(theme.hover)
            .on_press(move |s: &mut WorkbenchState, tx: &mut rune::Tx| {
                use crate::state::WindowHost as _;
                let _ = s.route(&wkey_cb, |w| {
                    if let Some(at) = resolve_block_offset(w, block_index, rel_off) {
                        w.select_buffer_range(at..at, false);
                    }
                });
                tx.focus(EDITOR_KEY, false);
            });
    }
    let heading_row = if plain {
        row()
            .w_full()
            .min_w(0.)
            .hover_group()
            .items_start()
            .gap(6.)
            .child(col().grow(1.).min_w(0.).child(element))
            .child(col().pt(top_pad).shrink_by(0.).child(badge_pill))
    } else {
        row()
            .w_full()
            .min_w(0.0)
            .items_start()
            .gap(8.0)
            .child(col().pt(top_pad).shrink_by(0.0).child(badge_pill))
            .child(col().grow(1.0).min_w(0.0).child(element))
    };
    let mut box_el = col()
        .key(format!("heading-frame-{block_index}-{}", leaf.index))
        .w_full()
        .min_w(0.0);
    if hb.padding_x > 0.0 {
        box_el = box_el.px(hb.padding_x);
    }
    if hb.padding_y > 0.0 {
        box_el = box_el.py(hb.padding_y);
    } else if hb.border_bottom > 0.0 {
        box_el = box_el.pb(8.0);
    }
    if let Some(bg) = hb.background {
        box_el = box_el.fill(bg).radius(hb.radius);
    }
    if hb.border_left > 0.0 || hb.border_bottom > 0.0 {
        box_el = box_el.border_sides(
            [0.0, 0.0, hb.border_bottom, hb.border_left],
            hb.accent_color,
        );
    }
    box_el.child(heading_row)
}
