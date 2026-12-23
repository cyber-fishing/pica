//! Caret-anchored floating view for the inline `/` slash command menu.

use rune::{Align, Color, Cursor, El, Side, col, row, text};

use super::{SLASH_MENU_KEY, active_query_for, execute_command, filter_commands};
use crate::state::{WinKey, WindowHost as _, WindowView, WorkbenchRead, WorkbenchState};
use crate::theme::{WorkbenchTheme, frosted_surface};

/// Mounts the non-blocking inline `/` slash command menu anchored to `EDITOR_CARET`.
pub(crate) fn mount_slash_menu_popover(
    window_view: &WindowView<'_>,
    wk: &WinKey,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) {
    let menu = &window_view.window.sub.slash_menu;
    if !menu.is_open() {
        return;
    }
    let Some(doc_id) = menu.doc_id else {
        return;
    };
    let Some((doc, pane)) = window_view.document_and_pane(doc_id) else {
        return;
    };
    let preedit = window_view.composition_text();
    let Some(query) = active_query_for(doc, pane, menu, preedit) else {
        return;
    };
    let items = filter_commands(&query);
    let is_zh = crate::i18n::current_locale().starts_with("zh");

    let header = row()
        .w_full()
        .px(10.0)
        .py(6.0)
        .items_center()
        .justify_between()
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.5))
        .child(
            text(if query.is_empty() {
                if is_zh {
                    "插入块 · /"
                } else {
                    "Insert Block · /"
                }
                .to_owned()
            } else {
                format!("/{query}")
            })
            .font(theme.caption_strong)
            .color(theme.muted),
        )
        .child(
            text(if preedit.is_some() { "IME" } else { "↵" })
                .font(theme.micro)
                .color(theme.accent),
        );

    let mut list = col().w_full().min_w(0.0).px(4.0).py(4.0).gap(2.0);
    if items.is_empty() {
        list = list.child(
            row().w_full().px(8.0).py(8.0).child(
                text(if is_zh {
                    "无匹配块"
                } else {
                    "No matching block"
                })
                .font(theme.detail)
                .color(theme.muted),
            ),
        );
    } else {
        let selected_idx = menu.selected.min(items.len() - 1);
        for (idx, spec) in items.iter().take(8).enumerate() {
            let active = idx == selected_idx;
            let title = if is_zh { spec.title_zh } else { spec.title_en };
            let subtitle = if is_zh { spec.title_en } else { spec.title_zh };
            let cmd_id = spec.id;
            let wk_click = wk.clone();
            let row_el = row()
                .key(format!("slash-item-{:?}", cmd_id))
                .role("option")
                .label(format!("{title} · {subtitle}"))
                .checked(active)
                .focusable(true)
                .focus_ring(1.5, 1.0, crate::theme::focus_color(theme))
                .w_full()
                .h(28.0)
                .px(8.0)
                .gap(8.0)
                .items_center()
                .radius(5.0)
                .cursor(Cursor::Pointer)
                .preserve_focus_on_press(true)
                .fill(if active {
                    theme.active_tab
                } else {
                    Color::TRANSPARENT
                })
                .hover(theme.hover)
                .on_press(wk_click.on_tx(move |s: &mut WorkbenchState, k: &str, tx| {
                    let _ = s.route(k, |w| {
                        if execute_command(w, cmd_id) {
                            tx.instant();
                        }
                    });
                }))
                .child(
                    row()
                        .w(24.0)
                        .h(20.0)
                        .shrink_by(0.0)
                        .center()
                        .radius(4.0)
                        .fill(theme.sunken)
                        .child(
                            text(spec.badge)
                                .font(theme.mono_xs)
                                .color(theme.muted)
                                .a11y_hidden(),
                        ),
                )
                .child(
                    text(title)
                        .font(theme.detail)
                        .color(theme.ink)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .a11y_hidden(),
                )
                .child(
                    text(subtitle)
                        .font(theme.micro)
                        .color(theme.muted.alpha(0.75))
                        .shrink_by(0.0)
                        .a11y_hidden(),
                );
            list = list.child(row_el);
        }
    }

    let card = frosted_surface(
        col()
            .key(SLASH_MENU_KEY)
            .role("listbox")
            .label("Slash commands")
            .w(248.0)
            .max_w(248.0)
            .child(header)
            .child(list),
        theme,
        8.0,
    );

    overlays.push(card.anchored_fit(crate::view::EDITOR_CARET, Side::Bottom, Align::Start, 6.0));
}
