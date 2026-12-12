use std::borrow::Cow;
use std::ops::Range;

use pica_pdf::{LinkTarget, PageInfo, PageText};
use rune::{
    Color, Cursor, El, GrowthSpec, InputMode, Key, KeyEvent, MagnifyEvent, ScrollPos, Spring,
    SpringPair, SurfaceFit, Transition, Tx, WheelEvent, canvas, col, el, row, text, text_input,
};
use rune_kit::{Button, ButtonVariant, ControlSize, ScrollBar as _, Spinner};

use crate::i18n::{tr, tr_fmt};
use crate::theme::{WorkbenchTheme, focus_color, frosted_surface};

use super::layout::{PdfZoomMode, content_width, page_scale, raster_scale};
use super::state::{PdfAction, PdfTabState};
use super::state_input::page_row_key;
use super::{PAGE_GAP, PAGE_MARGIN, PDF_PAGES_KEY};

pub(super) fn pages_viewport_view<S: 'static>(
    tab: &PdfTabState,
    theme: WorkbenchTheme,
    kit: &rune_kit::Kit,
    get: impl for<'a> Fn(&'a S) -> &'a PdfTabState + Clone + 'static,
    get_mut: impl for<'a> Fn(&'a mut S) -> &'a mut PdfTabState + Clone + 'static,
    on_action: impl Fn(&mut S, PdfAction, &mut Tx) + Clone + 'static,
) -> El {
    let page_count = tab.page_count();
    let est_h = tab
        .layout
        .pages
        .first()
        .map_or(842.0 + PAGE_GAP, |p| p.height.max(1.0) + PAGE_GAP);
    let list_width = content_width(&tab.layout, PAGE_MARGIN).max(tab.viewport.0);
    let doc_gen = tab.doc_generation();
    let layout_ver = tab.layout_version();

    let get_heights = get.clone();
    let get_build = get;
    let build_mut = get_mut.clone();
    let build_action = on_action;
    let visible_mut = get_mut.clone();
    let layout_mut = get_mut.clone();
    let magnify_mut = get_mut.clone();
    let wheel_mut = get_mut;
    let scroll_live = tab.scroll_pos.clone();
    let row_pane_key = tab.pane_key.clone();

    let list = col()
        .key(tab.el_key(PDF_PAGES_KEY))
        .selection_group(true)
        .w(list_width)
        .pt(PAGE_GAP)
        .growth(GrowthSpec::default())
        .virtual_rows(
            page_count,
            est_h,
            move |_state: &S, index: usize| {
                Cow::Owned(page_row_key(row_pane_key.as_deref(), index))
            },
            move |state: &S, index: usize| {
                build_page_row(
                    get_build(state),
                    index,
                    theme,
                    build_mut.clone(),
                    build_action.clone(),
                )
            },
        )
        .virtual_row_heights(move |state: &S, index: usize| get_heights(state).row_height(index))
        .virtual_rows_version(doc_gen)
        .virtual_row_heights_version(layout_ver)
        .virtual_overscan(1.5, 0.75)
        .on_visible_rows(move |state: &mut S, range: Range<usize>| {
            visible_mut(state).on_visible_pages(range)
        });

    col()
        .key(tab.viewport_key())
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .fill(theme.sunken)
        .scroll_xy()
        .scroll_resize_proportion(true)
        .scroll_edge_fade(14.0)
        .on_layout_tx(move |state: &mut S, rect: [f32; 4], tx: &mut Tx| {
            let pdf = layout_mut(state);
            let (pw, ph) = pdf.viewport;
            if (pw - rect[2]).abs() < 0.5 && (ph - rect[3]).abs() < 0.5 {
                tx.live_only();
            } else {
                pdf.set_viewport(rect[2], rect[3]);
            }
        })
        .on_scroll_offset(move |pos: ScrollPos| {
            scroll_live.set([
                pos.offset[0],
                pos.offset[1],
                pos.viewport[0],
                pos.viewport[1],
            ]);
        })
        .on_magnify(move |state: &mut S, event: MagnifyEvent, tx: &mut Tx| {
            magnify_mut(state).pinch_zoom(event.delta, Some(tx));
            true
        })
        .on_wheel(move |state: &mut S, event: WheelEvent, tx: &mut Tx| {
            if (event.mods.primary() || event.mods.ctrl) && event.dy.abs() > 0.0 {
                let pdf = wheel_mut(state);
                let next = PdfZoomMode::wheel_zoom(pdf.resolved_scale(), event.dy);
                pdf.set_zoom(next, Some(tx));
                true
            } else {
                false
            }
        })
        .child(list)
        .scroll_bars_xy(kit)
}

/// Builds Rune's immutable [`rune::PositionedText`] overlay from `pica-pdf`'s
/// extracted page-space characters and lines, normalized to `page_info`'s PDF point
/// view box so zooming scales character hit boxes with zero rebuilds.
#[must_use]
pub(crate) fn build_positioned_text(
    page_text: &PageText,
    page_info: PageInfo,
) -> rune::PositionedText {
    let chars = page_text.chars();
    let lines = page_text.lines();
    let mut content = String::with_capacity(chars.len() + lines.len());
    let mut rects: Vec<[f32; 4]> = Vec::with_capacity(chars.len() + lines.len());
    for (line_idx, line) in lines.iter().enumerate() {
        if line_idx > 0 {
            content.push('\n');
            rects.push([0.0; 4]);
        }
        let start = line.range.start.min(chars.len());
        let end = line.range.end.min(chars.len());
        for tc in &chars[start..end] {
            content.push(tc.ch);
            rects.push([
                tc.rect.x0,
                tc.rect.y0,
                tc.rect.width().max(0.0),
                tc.rect.height().max(0.0),
            ]);
        }
    }
    rune::PositionedText::new(content, rects).view_box(page_info.width, page_info.height)
}

fn build_page_row<S: 'static>(
    tab: &PdfTabState,
    page: usize,
    theme: WorkbenchTheme,
    get_mut: impl for<'a> Fn(&'a mut S) -> &'a mut PdfTabState + Clone + 'static,
    on_action: impl Fn(&mut S, PdfAction, &mut Tx) + Clone + 'static,
) -> El {
    let slot = tab
        .layout
        .pages
        .get(page)
        .copied()
        .unwrap_or(pica_pdf::PageLayout {
            top: 0.0,
            width: 612.0,
            height: 792.0,
        });
    let scale = tab
        .document()
        .and_then(|doc| page_scale(&tab.layout, doc.pages(), page))
        .unwrap_or(1.0)
        .max(0.0001);
    let target_raster_scale = tab
        .document()
        .and_then(|doc| doc.pages().get(page))
        .map_or(scale * tab.device_scale, |info| {
            raster_scale(scale, tab.device_scale, (info.width, info.height))
        });

    let mut page_surface = el()
        .key(tab.el_key(&format!("pdf-page-surface-{page}")))
        .size(slot.width, slot.height)
        .fill(Color::WHITE)
        .shadow(
            2.0,
            10.0,
            Color::BLACK.alpha(if theme.dark { 0.36 } else { 0.14 }),
        );

    if let Some(pixels) = tab.cache.pixels_for(page, target_raster_scale) {
        page_surface = page_surface.child(
            el().key(tab.el_key(&format!("pdf-page-raster-{page}")))
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .pixels_fit(pixels, SurfaceFit::Fit),
        );
    }

    let highlights = tab.highlight_shape(page, theme);
    if !highlights.is_empty() {
        page_surface = page_surface.child(
            canvas(highlights)
                .key(tab.el_key(&format!("pdf-page-highlights-{page}")))
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)),
        );
    }

    let root_key = tab.root_key();
    if let Some(positioned) = tab.positioned_text_for(page) {
        let sel_mut = get_mut.clone();
        page_surface = page_surface.child(
            rune::positioned_text(&positioned)
                .key(tab.el_key(&format!("pdf-page-text-{page}")))
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .selection_color(theme.selection)
                .on_selection_change(move |state: &mut S, _change, tx: &mut Tx| {
                    let _ = sel_mut(state).clear_selection();
                    tx.focus(root_key.clone(), false);
                }),
        );
    } else {
        page_surface = page_surface.on_background_press(move |_state: &mut S, tx: &mut Tx| {
            tx.focus(root_key.clone(), false);
        });
    }

    if let Some(links) = tab.page_links_for(page) {
        for (link_idx, link) in links.iter().enumerate() {
            let x = (link.rect.x0 * scale).clamp(0.0, slot.width);
            let y = (link.rect.y0 * scale).clamp(0.0, slot.height);
            let w = (link.rect.width() * scale)
                .max(4.0)
                .min((slot.width - x).max(1.0));
            let h = (link.rect.height() * scale)
                .max(4.0)
                .min((slot.height - y).max(1.0));
            let target = link.target.clone();
            let link_mut = get_mut.clone();
            let link_act = on_action.clone();
            let tip = match &link.target {
                LinkTarget::Uri(uri) => uri.clone(),
                LinkTarget::Page { page: dest, .. } => format!("Page {}", dest + 1),
            };
            page_surface = page_surface.child(
                el().key(tab.el_key(&format!("pdf-link-{page}-{link_idx}")))
                    .absolute(x, y)
                    .size(w.max(1.0), h.max(1.0))
                    .radius(2.0)
                    .cursor(Cursor::Pointer)
                    .hover_fill(theme.accent.alpha(0.16))
                    .help(tip)
                    .on_press(move |state: &mut S, tx: &mut Tx| {
                        if let Some(action) = link_mut(state).activate_link(&target, Some(tx)) {
                            link_act(state, action, tx);
                        }
                    }),
            );
        }
    }

    col()
        .w_full()
        .h(slot.height + PAGE_GAP)
        .pb(PAGE_GAP)
        .items_center()
        .child(page_surface)
}

pub(super) enum PlaceholderKind {
    Loading,
    Cancelled,
    Failed(String),
}

pub(super) fn state_placeholder_view<S: 'static>(
    tab: &PdfTabState,
    theme: WorkbenchTheme,
    kit: &rune_kit::Kit,
    kind: PlaceholderKind,
    get_mut: impl for<'a> Fn(&'a mut S) -> &'a mut PdfTabState + Clone + 'static,
    on_action: impl Fn(&mut S, PdfAction, &mut Tx) + Clone + 'static,
) -> El {
    let mut box_col = col()
        .key(tab.el_key("pdf-placeholder"))
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .center()
        .gap(10.0)
        .px(24.0);

    match kind {
        PlaceholderKind::Loading => {
            box_col = box_col
                .child(Spinner::new().size(22.0).color(theme.accent).build(kit))
                .child(text(tr("pdf.loading")).font(theme.ui).color(theme.muted));
        }
        PlaceholderKind::Cancelled => {
            box_col = box_col
                .child(
                    text(tr("tasks.cancelled"))
                        .font(theme.ui)
                        .color(theme.muted),
                )
                .child(
                    Button::new(tr("tasks.retry"))
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Regular)
                        .on_press(move |state: &mut S, tx: &mut Tx| {
                            get_mut(state).reload();
                            on_action(state, PdfAction::RetryLoad, tx);
                        })
                        .build(kit)
                        .key(tab.el_key("pdf-retry-load")),
                );
        }
        PlaceholderKind::Failed(error) => {
            let message = tr_fmt!("pdf.load_failed", error => error.clone());
            box_col = box_col
                .child(
                    text(message)
                        .font(theme.ui)
                        .color(theme.error)
                        .wrap_anywhere()
                        .max_w(480.0),
                )
                .child(
                    Button::new(tr("tasks.retry"))
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Regular)
                        .on_press(move |state: &mut S, tx: &mut Tx| {
                            get_mut(state).reload();
                            on_action(state, PdfAction::RetryLoad, tx);
                        })
                        .build(kit)
                        .key(tab.el_key("pdf-retry-load")),
                );
        }
    }

    box_col
}

pub(super) fn goto_dialog_overlay<S: 'static>(
    tab: &PdfTabState,
    theme: WorkbenchTheme,
    kit: &rune_kit::Kit,
    get_mut: impl for<'a> Fn(&'a mut S) -> &'a mut PdfTabState + Clone + 'static,
    on_action: impl Fn(&mut S, PdfAction, &mut Tx) + Clone + 'static,
) -> El {
    let count = tab.page_count();
    let label = tr_fmt!("pdf.goto_label", count => count);

    let edit_mut = get_mut.clone();
    let change_mut = get_mut.clone();
    let submit_mut = get_mut.clone();
    let submit_act = on_action.clone();
    let key_mut = get_mut.clone();
    let cancel_mut = get_mut.clone();
    let confirm_mut = get_mut.clone();
    let confirm_act = on_action;
    let scrim_mut = get_mut;

    let input = text_input(&tab.goto.input, theme.ui)
        .key(tab.goto_input_key())
        .single_line()
        .input_mode(InputMode::Numeric)
        .autofocus()
        .select_all_on_focus(true)
        .color(theme.ink)
        .caret(theme.accent, theme.selection)
        .w_full()
        .px(10.0)
        .py(8.0)
        .radius(6.0)
        .fill(theme.paper)
        .border(1.0, focus_color(theme))
        .on_edit(move |state: &mut S| edit_mut(state).goto.input_edit())
        .on_input_change(move |state: &mut S, _tx| {
            change_mut(state).goto.clear_error();
        })
        .on_submit(move |state: &mut S, tx| {
            if let Some(page) = submit_mut(state).confirm_goto(Some(tx)) {
                submit_act(state, PdfAction::JumpedToPage(page), tx);
            }
        })
        .on_input_key(move |state: &mut S, event: &KeyEvent, tx| match event.key {
            Key::Escape => {
                key_mut(state).close_goto(Some(tx));
                true
            }
            _ => false,
        });

    let mut card_content = col()
        .key(tab.el_key("pdf-goto-card"))
        .w(320.0)
        .px(16.0)
        .py(14.0)
        .gap(10.0)
        .transition(
            Transition::scale(0.97)
                .combined(Transition::opacity())
                .springs(SpringPair::new(Spring::SNAPPY, Spring::SMOOTH)),
        )
        .child(text(tr("pdf.goto_title")).font(theme.ui).color(theme.ink))
        .child(text(label).font(theme.detail).color(theme.muted))
        .child(input);

    if let Some(err) = tab.goto.error() {
        card_content = card_content.child(
            text(err.to_owned())
                .key(tab.el_key("pdf-goto-error"))
                .font(theme.detail)
                .color(theme.error),
        );
    }

    card_content = card_content.child(
        row()
            .w_full()
            .justify_end()
            .gap(8.0)
            .child(
                Button::new(tr("files.cancel"))
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Regular)
                    .on_press(move |state: &mut S, tx: &mut Tx| {
                        cancel_mut(state).close_goto(Some(tx));
                    })
                    .build(kit)
                    .key(tab.el_key("pdf-goto-cancel")),
            )
            .child(
                Button::new(tr("pdf.goto_confirm"))
                    .variant(ButtonVariant::Submit)
                    .control_size(ControlSize::Regular)
                    .on_press(move |state: &mut S, tx: &mut Tx| {
                        if let Some(page) = confirm_mut(state).confirm_goto(Some(tx)) {
                            confirm_act(state, PdfAction::JumpedToPage(page), tx);
                        }
                    })
                    .build(kit)
                    .key(tab.el_key("pdf-goto-confirm")),
            ),
    );

    let card = frosted_surface(card_content, theme, 10.0).hit();

    col()
        .key(tab.el_key("pdf-goto-overlay"))
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .items_center()
        .pt(84.0)
        .child(
            el().key(tab.el_key("pdf-goto-scrim"))
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .fill(Color::BLACK.alpha(if theme.dark { 0.36 } else { 0.16 }))
                .on_background_press(move |state: &mut S, tx: &mut Tx| {
                    scrim_mut(state).close_goto(Some(tx));
                }),
        )
        .child(card)
}
