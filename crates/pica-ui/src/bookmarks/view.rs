//! Calm `#583` editorial UI views for line bookmarks:
//! 1. Anchored Document Location Bookmarks popover (`bookmarks_popover_overlay`)
//! 2. Compact Outline Inspector top Bookmarks strip (`outline_bookmarks_strip`)
//! 3. Subtle Live/Reading block bookmark marker (`block_bookmark_tag`)

use pica_workspace::ResolvedBookmark;
use rune::{Color, Cursor, El, Tx, col, el, icon, row, text};

use crate::i18n::{tr, tr_fmt};
use crate::theme::WorkbenchTheme;
use crate::ui_kit::button_base;

use super::{
    BOOKMARKS_POPOVER_KEY, BookmarkUiAction, ICON_BOOKMARK, ICON_BOOKMARK_FILLED,
    OUTLINE_BOOKMARKS_STRIP_KEY,
};

/// Calm `#583` editorial trigger button opening the per-document Line Bookmarks popover.
/// Shared by `document_location.rs` and `view/titlebar.rs` (mutually exclusive via `tab_is_title`).
pub(crate) fn bookmarks_trigger_button<S: 'static>(
    key: String,
    bookmark_count: usize,
    current_line_bookmarked: bool,
    theme: WorkbenchTheme,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let tip = if bookmark_count > 0 {
        tr_fmt!("bookmarks.trigger_count", count => bookmark_count)
    } else {
        tr("bookmarks.open_list")
    };
    let glyph = if current_line_bookmarked {
        &ICON_BOOKMARK_FILLED
    } else {
        &ICON_BOOKMARK
    };
    let icon_color = if current_line_bookmarked || bookmark_count > 0 {
        theme.accent
    } else {
        theme.muted
    };
    let icon_key = format!("{key}-icon");
    let count_key = format!("{key}-count");
    let mut btn = button_base(key, tip.clone(), theme)
        .help(tip)
        .h(24.0)
        .px(if bookmark_count > 0 { 7.0 } else { 6.0 })
        .gap(4.0)
        .items_center()
        .shrink_by(0.0)
        .radius(5.0)
        .cursor(Cursor::Pointer)
        .fill(Color::TRANSPARENT)
        .hover_fill(theme.hover)
        .on_press(on_press)
        .child(
            icon(glyph, 12.0)
                .key(icon_key)
                .color(icon_color)
                .shrink_by(0.0)
                .a11y_hidden(),
        );
    if bookmark_count > 0 {
        btn = btn.child(
            text(format!("{bookmark_count}"))
                .key(count_key)
                .font(theme.mono_xs)
                .color(theme.accent)
                .shrink_by(0.0)
                .a11y_hidden(),
        );
    }
    btn
}

/// Mounts the anchored Bookmarks popover into `overlays`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn mount_bookmarks_popover<S: 'static>(
    anchor_key: &str,
    bookmarks: &[ResolvedBookmark],
    caret_line: usize,
    last_bookmark_id: Option<&str>,
    theme: WorkbenchTheme,
    on_action: impl Fn(&mut S, BookmarkUiAction, &mut Tx) + Clone + 'static,
    overlays: &mut Vec<El>,
) {
    let current_marked = bookmarks.iter().any(|b| b.line == caret_line);
    let toggle_label = if current_marked {
        tr_fmt!("bookmarks.remove_current_line", line => caret_line)
    } else {
        tr_fmt!("bookmarks.add_current_line", line => caret_line)
    };
    let on_toggle = on_action.clone();
    let on_clear = on_action.clone();
    let on_dismiss = on_action.clone();

    let mut header_actions = row().items_center().gap(4.0).shrink_by(0.0).child(
        button_base("bookmarks-toggle-current", toggle_label.clone(), theme)
            .h(24.0)
            .px(8.0)
            .radius(5.0)
            .items_center()
            .cursor(Cursor::Pointer)
            .fill(theme.accent.alpha(if theme.dark { 0.16 } else { 0.10 }))
            .hover_fill(theme.accent.alpha(if theme.dark { 0.24 } else { 0.16 }))
            .on_press(move |s: &mut S, tx: &mut Tx| {
                on_toggle(s, BookmarkUiAction::ToggleCurrentLine, tx);
            })
            .child(
                text(toggle_label)
                    .font(theme.caption_strong)
                    .color(theme.accent)
                    .a11y_hidden(),
            ),
    );
    if !bookmarks.is_empty() {
        let clear_label = tr("bookmarks.clear_all");
        header_actions = header_actions.child(
            button_base("bookmarks-clear-all", clear_label.clone(), theme)
                .h(24.0)
                .px(6.0)
                .radius(5.0)
                .items_center()
                .cursor(Cursor::Pointer)
                .hover_fill(theme.hover)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    on_clear(s, BookmarkUiAction::ClearAll, tx);
                })
                .child(
                    text(clear_label)
                        .font(theme.caption)
                        .color(theme.muted)
                        .a11y_hidden(),
                ),
        );
    }

    let header = row()
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(8.0)
        .items_center()
        .justify_between()
        .gap(8.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.45))
        .child(
            row()
                .items_center()
                .gap(6.0)
                .min_w(0.0)
                .child(
                    icon(&ICON_BOOKMARK, 13.0)
                        .color(theme.muted)
                        .shrink_by(0.0)
                        .a11y_hidden(),
                )
                .child(
                    text(tr("bookmarks.title"))
                        .font(theme.caption_strong)
                        .color(theme.ink),
                )
                .child(
                    text(format!("{}", bookmarks.len()))
                        .font(theme.mono_xs)
                        .color(theme.muted.alpha(0.75)),
                ),
        )
        .child(header_actions);

    let mut list = col().w_full().min_w(0.0).padding(6.0).gap(2.0);
    if bookmarks.is_empty() {
        list = list.child(
            col()
                .key("bookmarks-empty-state")
                .w_full()
                .px(8.0)
                .py(12.0)
                .gap(4.0)
                .child(
                    text(tr("bookmarks.empty_title"))
                        .font(theme.ui)
                        .color(theme.muted),
                )
                .child(
                    text(tr("bookmarks.empty_hint"))
                        .font(theme.detail)
                        .color(theme.muted.alpha(0.78))
                        .wrap_anywhere(),
                ),
        );
    } else {
        for (idx, bm) in bookmarks.iter().enumerate() {
            let is_current = bm.line == caret_line;
            let is_recent = last_bookmark_id == Some(bm.record.id.as_str());
            let label = bookmark_display_label(bm);
            let jump_id = bm.record.id.clone();
            let jump_line = bm.line;
            let del_id = bm.record.id.clone();
            let on_jump = on_action.clone();
            let on_del = on_action.clone();
            let row_a11y = format!("L{} {}", bm.line, label);
            let mut row_main = button_base(format!("bookmarks-row-{idx}"), row_a11y, theme)
                .grow(1.0)
                .min_w(0.0)
                .h(30.0)
                .px(8.0)
                .gap(8.0)
                .items_center()
                .radius(5.0)
                .cursor(Cursor::Pointer)
                .fill(if is_current {
                    theme.hover
                } else {
                    Color::TRANSPARENT
                })
                .hover_fill(theme.hover)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    on_jump(
                        s,
                        BookmarkUiAction::Jump {
                            id: jump_id.clone(),
                            line: jump_line,
                        },
                        tx,
                    );
                })
                .child(
                    text(format!("L{}", bm.line))
                        .font(theme.mono_xs)
                        .color(theme.accent)
                        .shrink_by(0.0)
                        .a11y_hidden(),
                )
                .child(
                    text(label)
                        .font(theme.ui)
                        .color(theme.ink)
                        .truncate()
                        .min_w(0.0)
                        .grow(1.0)
                        .shrink()
                        .a11y_hidden(),
                );
            if is_recent {
                row_main = row_main.child(
                    text(tr("bookmarks.recent_tag"))
                        .font(theme.micro)
                        .color(theme.muted)
                        .shrink_by(0.0)
                        .a11y_hidden(),
                );
            }
            let del_tip = tr("bookmarks.remove");
            let del_btn = button_base(format!("bookmarks-delete-{idx}"), del_tip.clone(), theme)
                .help(del_tip)
                .size(22.0, 22.0)
                .center()
                .radius(4.0)
                .shrink_by(0.0)
                .cursor(Cursor::Pointer)
                .hover_fill(theme.hover)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    on_del(s, BookmarkUiAction::Remove(del_id.clone()), tx);
                })
                .child(
                    text("×")
                        .font(theme.caption)
                        .color(theme.muted)
                        .a11y_hidden(),
                );
            list = list.child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .items_center()
                    .gap(4.0)
                    .child(row_main)
                    .child(del_btn),
            );
        }
    }

    let inner = col()
        .key(BOOKMARKS_POPOVER_KEY)
        .role("dialog")
        .label(tr("bookmarks.title"))
        .w(320.0)
        .max_w(360.0)
        .clip_rounded(10.0)
        .on_press(|_s: &mut S, tx: &mut Tx| tx.live_only())
        .child(header)
        .child(
            rune_kit::scroll_bar(
                &theme.kit(),
                "bookmarks-popover-scroll",
                "bookmarks-popover-scrollbar",
                list,
            )
            .w_full()
            .max_h(280.0),
        );

    let card = crate::theme::frosted_surface(inner, theme, 10.0)
        .anchored_fit(anchor_key, rune::Side::Bottom, rune::Align::End, 4.0)
        .anchored_margin(8.0);
    overlays.push(
        col()
            .key("bookmarks-popover-backdrop")
            .label(tr("components.close"))
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .on_press(move |s: &mut S, tx: &mut Tx| {
                on_dismiss(s, BookmarkUiAction::Dismiss, tx);
            }),
    );
    overlays.push(card);
}

/// Compact `#583` editorial bookmarks strip displayed at the top of the Outline
/// inspector whenever the active document has at least one bookmark.
pub(crate) fn outline_bookmarks_strip<S: 'static>(
    bookmarks: &[ResolvedBookmark],
    caret_line: usize,
    last_bookmark_id: Option<&str>,
    theme: WorkbenchTheme,
    on_action: impl Fn(&mut S, BookmarkUiAction, &mut Tx) + Clone + 'static,
) -> Option<El> {
    if bookmarks.is_empty() {
        return None;
    }
    let mut rows = col().w_full().min_w(0.0).gap(1.0);
    for (idx, bm) in bookmarks.iter().enumerate() {
        let is_current = bm.line == caret_line;
        let is_recent = last_bookmark_id == Some(bm.record.id.as_str());
        let label = bookmark_display_label(bm);
        let jump_id = bm.record.id.clone();
        let jump_line = bm.line;
        let del_id = bm.record.id.clone();
        let on_jump = on_action.clone();
        let on_del = on_action.clone();
        let mut jump_btn = button_base(
            format!("outline-bookmark-row-{idx}"),
            format!("L{} {}", bm.line, label),
            theme,
        )
        .grow(1.0)
        .min_w(0.0)
        .h(26.0)
        .px(6.0)
        .gap(6.0)
        .items_center()
        .radius(4.0)
        .cursor(Cursor::Pointer)
        .fill(if is_current {
            theme.hover
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(theme.hover)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            on_jump(
                s,
                BookmarkUiAction::Jump {
                    id: jump_id.clone(),
                    line: jump_line,
                },
                tx,
            );
        })
        .child(
            text(format!("L{}", bm.line))
                .font(theme.mono_xs)
                .color(theme.accent)
                .shrink_by(0.0)
                .a11y_hidden(),
        )
        .child(
            text(label)
                .font(theme.caption)
                .color(theme.ink)
                .truncate()
                .min_w(0.0)
                .grow(1.0)
                .shrink()
                .a11y_hidden(),
        );
        if is_recent {
            jump_btn = jump_btn.child(
                el().size(5.0, 5.0)
                    .radius(3.0)
                    .fill(theme.accent)
                    .shrink_by(0.0)
                    .a11y_hidden(),
            );
        }
        let del_tip = tr("bookmarks.remove");
        let del_btn = button_base(
            format!("outline-bookmark-del-{idx}"),
            del_tip.clone(),
            theme,
        )
        .help(del_tip)
        .size(20.0, 20.0)
        .center()
        .radius(4.0)
        .shrink_by(0.0)
        .cursor(Cursor::Pointer)
        .hover_fill(theme.hover)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            on_del(s, BookmarkUiAction::Remove(del_id.clone()), tx);
        })
        .child(text("×").font(theme.micro).color(theme.muted).a11y_hidden());
        rows = rows.child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(2.0)
                .child(jump_btn)
                .child(del_btn),
        );
    }

    Some(
        col()
            .key(OUTLINE_BOOKMARKS_STRIP_KEY)
            .w_full()
            .min_w(0.0)
            .px(10.0)
            .pt(6.0)
            .pb(8.0)
            .gap(4.0)
            .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.45))
            .child(
                row()
                    .w_full()
                    .items_center()
                    .gap(5.0)
                    .px(2.0)
                    .child(
                        icon(&ICON_BOOKMARK_FILLED, 11.0)
                            .color(theme.accent)
                            .shrink_by(0.0)
                            .a11y_hidden(),
                    )
                    .child(
                        text(tr("bookmarks.title"))
                            .font(theme.caption_strong)
                            .color(theme.muted),
                    )
                    .child(
                        text(format!("{}", bookmarks.len()))
                            .font(theme.mono_xs)
                            .color(theme.muted.alpha(0.62)),
                    ),
            )
            .child(rows),
    )
}

/// Quiet `#583` editorial in-document bookmark indicator displayed on blocks that
/// contain one or more bookmarked lines in Live/Reading mode.
pub(crate) fn block_bookmark_tag<S: 'static>(
    key: String,
    lines: &[usize],
    theme: WorkbenchTheme,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let label = match lines {
        [] => String::new(),
        [one] => format!("L{one}"),
        [first, rest @ ..] => format!("L{first} +{}", rest.len()),
    };
    let tip = tr("bookmarks.open_list");
    button_base(key, format!("{} {label}", tr("bookmarks.title")), theme)
        .help(tip)
        .h(18.0)
        .px(5.0)
        .gap(3.0)
        .radius(4.0)
        .items_center()
        .shrink_by(0.0)
        .cursor(Cursor::Pointer)
        .hover_fill(theme.hover)
        .on_press(on_press)
        .child(
            icon(&ICON_BOOKMARK_FILLED, 10.0)
                .color(theme.accent)
                .shrink_by(0.0)
                .a11y_hidden(),
        )
        .child(
            text(label)
                .font(theme.mono_xs)
                .color(theme.accent)
                .a11y_hidden(),
        )
}

fn bookmark_display_label(bm: &ResolvedBookmark) -> String {
    if bm.record.label.trim().is_empty() {
        tr_fmt!("bookmarks.line_fallback", line => bm.line)
    } else {
        bm.record.label.clone()
    }
}
