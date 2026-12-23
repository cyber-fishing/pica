//! Rendering for Top-Center micro-toast pills and Bottom-Right Sonner alert stacks.

use rune::{
    Color, Edge, El, Icon, LiveRegion, Spring, SpringPair, Transition, Tx, col, el, icon, row, text,
};
#[cfg(test)]
use rune_kit::ToastRegion;
use rune_kit::{
    Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, Toast, glyphs,
};

use super::super::ResultAction;
#[cfg(test)]
use super::super::STATUS_BAR_HEIGHT;
use super::{ToastHost, ToastSeverity};
use crate::elevation::{ElevationLevel, apply_elevation};
use crate::text_bounds::BoundedElExt;
use crate::theme::{WorkbenchTheme, frosted_surface};
use crate::ui_kit::{Tone, action_chip_tx};

impl ToastHost {
    #[cfg(test)]
    pub(crate) fn view<S: 'static>(
        &self,
        theme: WorkbenchTheme,
        now: f64,
        lens: impl Fn(&mut S) -> &mut ToastHost + Clone + 'static,
        on_action: impl Fn(&mut S, ResultAction, &mut Tx) + Clone + 'static,
    ) -> El {
        let mut container = el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0));
        if let Some(top) = self.top_center_view(
            theme,
            crate::window::TITLEBAR_HEIGHT + 10.0,
            lens.clone(),
            on_action.clone(),
        ) {
            container = container.child(top);
        }
        container.child(self.bottom_right_view(theme, now, lens, on_action))
    }

    #[cfg(test)]
    pub(crate) fn top_center_view<S: 'static>(
        &self,
        theme: WorkbenchTheme,
        top_offset: f32,
        lens: impl Fn(&mut S) -> &mut ToastHost + Clone + 'static,
        on_action: impl Fn(&mut S, ResultAction, &mut Tx) + Clone + 'static,
    ) -> Option<El> {
        self.top_center_view_with_dismiss(theme, top_offset, lens, on_action, |_: &mut S| {})
    }

    pub(crate) fn top_center_view_with_dismiss<S: 'static>(
        &self,
        theme: WorkbenchTheme,
        top_offset: f32,
        lens: impl Fn(&mut S) -> &mut ToastHost + Clone + 'static,
        on_action: impl Fn(&mut S, ResultAction, &mut Tx) + Clone + 'static,
        on_dismiss: impl Fn(&mut S) + Clone + 'static,
    ) -> Option<El> {
        let entry = self.top_stack.entries().last()?;
        let id = entry.id;
        let item = &entry.options;
        let (lead_icon, tone, role) = toast_style(item.severity, theme);
        let pill_icon = if item.severity == ToastSeverity::Success {
            &glyphs::CHECK
        } else {
            lead_icon
        };
        let hover_lens = lens.clone();
        let focus_lens = lens.clone();
        let dismiss_lens = lens.clone();

        let label = match &item.description {
            Some(desc) if !desc.is_empty() => format!("{} · {desc}", item.title),
            _ => item.title.clone(),
        };

        let mut pill_row = row()
            .key(entry.key.clone())
            .role(role)
            .label(label.clone())
            .live_region(LiveRegion::Polite)
            .cursor(rune::Cursor::Pointer)
            .min_h(30.0)
            .max_w(460.0)
            .min_w(0.0)
            .pl(12.0)
            .pr(if item.action.is_some() { 6.0 } else { 12.0 })
            .py(4.0)
            .gap(8.0)
            .items_center()
            .hover_fill(theme.raised.alpha(if theme.dark { 0.96 } else { 0.98 }))
            .on_hover_change(move |s: &mut S, over, tx| {
                hover_lens(s).set_top_hovered(over, tx.clock(), Some(tx));
            })
            .on_focus_within_change(move |s: &mut S, focused, tx| {
                focus_lens(s).set_top_hovered(focused, tx.clock(), Some(tx));
            })
            .on_press(move |s: &mut S, tx: &mut Tx| {
                let clock = tx.clock();
                dismiss_lens(s).dismiss(id, clock, Some(tx));
                on_dismiss(s);
            })
            .child(icon(pill_icon, 13.0).color(tone).shrink_by(0.0))
            .child(
                text(label)
                    .key("toast-top-center-title")
                    .font(theme.label_sm)
                    .color(theme.ink)
                    .truncate()
                    .min_w(0.0)
                    .shrink(),
            );

        if let Some(payload) = &item.action {
            let action_lens = lens;
            let cb = on_action;
            let action = payload.action.clone();
            pill_row = pill_row.child(
                action_chip_tx(
                    "toast-inline-action",
                    payload.display_label(),
                    Tone::Accent,
                    false,
                    false,
                    theme,
                    move |s: &mut S, tx| {
                        let clock = tx.clock();
                        action_lens(s).dismiss(id, clock, Some(tx));
                        cb(s, action.clone(), tx);
                    },
                )
                .h(22.0)
                .radius(4.0),
            );
        }

        let pill = frosted_surface(pill_row, theme, 8.0).transition(
            Transition::move_edge(Edge::Top)
                .combined(Transition::opacity())
                .springs(SpringPair::new(Spring::SNAPPY, Spring::SMOOTH)),
        );

        Some(
            row()
                .key("top-center-toast-anchor")
                .pin(Some(0.0), Some(top_offset), Some(0.0), None)
                .justify_center()
                .wheel_passes_below()
                .child(pill),
        )
    }

    #[cfg(test)]
    pub(crate) fn bottom_right_view<S: 'static>(
        &self,
        theme: WorkbenchTheme,
        now: f64,
        lens: impl Fn(&mut S) -> &mut ToastHost + Clone + 'static,
        on_action: impl Fn(&mut S, ResultAction, &mut Tx) + Clone + 'static,
    ) -> El {
        let kit = theme.kit();
        let mut region = ToastRegion::new()
            .pin(None, None, Some(16.0), Some(STATUS_BAR_HEIGHT + 12.0))
            .gap(8.0);
        for el in self.build_bottom_right_alert_cards(theme, &kit, now, lens, on_action) {
            region = region.toast(el);
        }
        region.build(&kit)
    }

    pub(in crate::status_chrome) fn build_bottom_right_alert_cards<S: 'static>(
        &self,
        theme: WorkbenchTheme,
        kit: &Kit,
        now: f64,
        lens: impl Fn(&mut S) -> &mut ToastHost + Clone + 'static,
        on_action: impl Fn(&mut S, ResultAction, &mut Tx) + Clone + 'static,
    ) -> Vec<El> {
        const TOAST_WIDTH: f32 = 316.0;
        const TOAST_RADIUS: f32 = 8.0;
        const TOAST_PROGRESS_H: f32 = 2.5;
        const COLLAPSED_VISIBLE: usize = 3;

        let entries = self.bottom_stack.entries();
        let expanded = self.is_bottom_expanded();
        let visible_slice = if expanded || entries.len() <= COLLAPSED_VISIBLE {
            entries
        } else {
            &entries[entries.len() - COLLAPSED_VISIBLE..]
        };

        let mut cards = Vec::with_capacity(visible_slice.len());
        for entry in visible_slice {
            let id = entry.id;
            let item = &entry.options;
            let (lead_icon, tone, role) = toast_style(item.severity, theme);
            let live = if role == "alert" {
                LiveRegion::Assertive
            } else {
                LiveRegion::Polite
            };
            let hover_lens = lens.clone();
            let focus_lens = lens.clone();
            let close_lens = lens.clone();

            let mut content = col()
                .key("content")
                .contain_flex()
                .gap(3.0)
                .a11y_hidden()
                .child(
                    text(item.title.clone())
                        .key("title")
                        .font(theme.ui_strong)
                        .color(kit.c.text_base)
                        .wrap_in_box(),
                );
            if let Some(description) = &item.description {
                content = content.child(
                    text(description.clone())
                        .key("description")
                        .font(theme.detail)
                        .color(kit.c.text_muted)
                        .wrap_in_box(),
                );
            }

            let close_btn = IconButton::new(kit.glyph.close)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .label(rune::labels::label(rune::Label::Close))
                .on_press(move |s: &mut S| {
                    let host = close_lens(s);
                    let clock = host.last_clock();
                    host.dismiss(id, clock, None);
                })
                .build(kit)
                .cursor(rune::Cursor::Pointer)
                .key("close")
                .shrink_by(0.0);

            let top = row()
                .key("top")
                .w_full()
                .min_w(0.0)
                .gap(9.0)
                .items_start()
                .child(
                    el().key("icon")
                        .size(16.0, 18.0)
                        .shrink_by(0.0)
                        .center()
                        .a11y_hidden()
                        .child(icon(lead_icon, 14.5).color(tone)),
                )
                .child(content)
                .child(close_btn);

            let mut inner = col()
                .key("toast-inner")
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(9.0)
                .gap(8.0)
                .clip_rounded(TOAST_RADIUS)
                .child(top);

            if let Some(payload) = &item.action {
                let action_lens = lens.clone();
                let cb = on_action.clone();
                let action = payload.action.clone();
                let btn = Button::new(payload.display_label())
                    .variant(ButtonVariant::Neutral)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut S, tx: &mut Tx| {
                        let clock = tx.clock();
                        action_lens(s).dismiss(id, clock, Some(tx));
                        cb(s, action.clone(), tx);
                    })
                    .build(kit)
                    .cursor(rune::Cursor::Pointer);
                inner = inner.child(
                    row()
                        .key("actions")
                        .w_full()
                        .min_w(0.0)
                        .pl(25.0)
                        .gap(6.0)
                        .flex_wrap()
                        .child(btn),
                );
            }

            let mut surface = apply_elevation(
                col()
                    .w(TOAST_WIDTH)
                    .max_w(TOAST_WIDTH)
                    .min_w(0.0)
                    .radius(TOAST_RADIUS)
                    .fill(kit.c.layer_01),
                ElevationLevel::Toast,
                theme.dark,
            )
            .child(inner);

            if let Some(total) = item.duration_secs
                && let Some(fraction) = Toast::countdown_fraction(entry.timer, total, now)
            {
                let track = row()
                    .key("progress")
                    .pin(Some(0.0), None, Some(0.0), Some(0.0))
                    .h(TOAST_PROGRESS_H)
                    .fill(kit.c.surface_base)
                    .a11y_hidden()
                    .child(
                        el().key("progress-fill")
                            .h_full()
                            .w_frac(fraction)
                            .fill(tone)
                            .a11y_hidden(),
                    );
                surface = surface.child(
                    el().key("progress-clip")
                        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                        .clip_rounded(TOAST_RADIUS)
                        .a11y_hidden()
                        .child(track),
                );
            }

            let mut toast_el = el()
                .key(entry.key.clone())
                .role(role)
                .label(item.title.clone())
                .live_region(live)
                .on_hover_change(move |s: &mut S, over, tx| {
                    hover_lens(s).set_bottom_hovered(over, tx.clock(), Some(tx));
                })
                .on_focus_within_change(move |s: &mut S, focused, tx| {
                    focus_lens(s).set_bottom_hovered(focused, tx.clock(), Some(tx));
                })
                .child(surface)
                .transition(Transition::move_edge(Edge::Bottom))
                .motion(Spring::new(0.28, 0.0));
            if let Some(description) = &item.description {
                toast_el = toast_el.description(description.clone());
            }
            cards.push(toast_el);
        }
        cards
    }
}

fn toast_style(
    severity: ToastSeverity,
    theme: WorkbenchTheme,
) -> (&'static Icon, Color, &'static str) {
    match severity {
        ToastSeverity::Info => (&glyphs::INFO, theme.info, "status"),
        ToastSeverity::Success => (&glyphs::CIRCLE_CHECK, theme.saved, "status"),
        ToastSeverity::Warning => (&glyphs::WARNING, theme.warning, "status"),
        ToastSeverity::Error => (&glyphs::CIRCLE_X, theme.error, "alert"),
    }
}
