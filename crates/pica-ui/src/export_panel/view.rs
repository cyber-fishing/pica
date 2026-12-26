use std::rc::Rc;

use rune::{
    Color, El, Key, KeyEvent, ScrollSpec, Spring, SpringPair, Transition, Tx, col, el, row, text,
};
use rune_kit::{ControlSize, IconButton, IconButtonVariant};

use crate::i18n;
use crate::text_bounds::BoundedElExt;
use crate::theme::{WorkbenchTheme, frosted_surface};

use super::messages::unavailable_message;
use super::state::{ExportPanel, ExportTarget};
use super::view_sections::{
    footer_section, format_section, option_sections, output_section, overwrite_banner,
    run_status_section, runtime_section, theme_section,
};
use super::{EXPORT_PANEL_KEY, PANEL_WIDTH};

pub(super) type ExportCallback<S> = Rc<dyn Fn(&mut S, &mut Tx)>;

/// Host callbacks wired into [`view`] for actions that cross panel boundaries.
pub(crate) struct ExportPanelActions<S: 'static> {
    /// Start an export using the host's live [`WorkspaceSession`].
    pub start: ExportCallback<S>,
    /// Confirm replacing an existing output file using the live [`WorkspaceSession`].
    pub confirm_overwrite: ExportCallback<S>,
    /// Open Export runtime settings when tools are missing or damaged.
    pub open_settings: ExportCallback<S>,
    /// Close the panel UI (does not cancel a running export).
    pub close: ExportCallback<S>,
}

impl<S: 'static> Clone for ExportPanelActions<S> {
    fn clone(&self) -> Self {
        Self {
            start: Rc::clone(&self.start),
            confirm_overwrite: Rc::clone(&self.confirm_overwrite),
            open_settings: Rc::clone(&self.open_settings),
            close: Rc::clone(&self.close),
        }
    }
}

/// Renders the frosted right-hand Export panel when open.
///
/// Format dropdown popovers mount into `layer` (pass `layer` to `rune_kit::root`).
#[must_use]
pub(crate) fn view<S: 'static>(
    panel: &ExportPanel,
    theme: WorkbenchTheme,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut ExportPanel + Clone + 'static,
    actions: ExportPanelActions<S>,
    layer: &mut Vec<El>,
) -> Option<El> {
    if !panel.is_open() {
        return None;
    }
    let kit = theme.kit();
    let mut body = col()
        .key("export-body")
        .w_full()
        .min_w(0.0)
        .shrink()
        .min_h(0.0)
        .pr(14.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_edge_fade(10.0)
        .gap(12.0);

    if panel.show_help() {
        body = body.child(
            card_box(
                "export-help-card",
                theme.sunken,
                Some(theme.rule.alpha(0.55)),
                theme,
            )
            .child(
                text(i18n::tr("export.help_title"))
                    .font(theme.caption_strong)
                    .color(theme.ink)
                    .wrap_in_box(),
            )
            .child(detail_wrap(
                i18n::tr("export.help_pipeline"),
                theme.muted,
                theme,
            ))
            .child(
                col()
                    .w_full()
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        text("pica export note.md --to pdf")
                            .font(theme.mono_xs)
                            .color(theme.ink)
                            .wrap_in_box(),
                    )
                    .child(
                        text("pica export-site ./site-out")
                            .font(theme.mono_xs)
                            .color(theme.ink)
                            .wrap_in_box(),
                    ),
            ),
        );
    }

    match &panel.target {
        Err(reason) => {
            body = body.child(
                detail_wrap(unavailable_message(*reason), theme.muted, theme)
                    .key("export-unavailable"),
            );
        }
        Ok(_) => {
            if panel.needs_pandoc_runtime() {
                body = body.child(runtime_section(
                    panel,
                    theme,
                    &kit,
                    lens.clone(),
                    actions.clone(),
                ));
            }
            body = body
                .child(format_section(panel, theme, &kit, lens.clone(), layer))
                .child(output_section(panel, theme, &kit, lens.clone()));
            if panel.format() != pica_export::ExportFormat::Pdf {
                body = body.child(theme_section(panel, theme, &kit, lens.clone()));
            }
            for section in option_sections(panel, theme, &kit, lens.clone()) {
                body = body.child(section);
            }
            if panel.pdf_has_emoji() {
                body = body.child(
                    detail_wrap(i18n::tr("export.runtime_pdf_emoji"), theme.warning, theme)
                        .key("export-pdf-emoji-warning"),
                );
            }
            if let Some(pending) = panel.pending_overwrite() {
                body = body.child(overwrite_banner(
                    pending,
                    theme,
                    &kit,
                    lens.clone(),
                    actions.clone(),
                ));
            }
        }
    }

    if let Some(status_section) = run_status_section(panel, theme, &kit, lens.clone()) {
        body = body.child(status_section);
    }

    let close_key = Rc::clone(&actions.close);
    let start_key = Rc::clone(&actions.start);
    let header_close = Rc::clone(&actions.close);
    let key_lens = lens.clone();
    let help_lens = lens.clone();
    let doc_name = panel
        .target
        .as_ref()
        .map(ExportTarget::name)
        .unwrap_or_default();

    let header = row()
        .key("export-header")
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(i18n::tr("export.title"))
                        .font(theme.heading_md)
                        .color(theme.ink),
                )
                .child(
                    text(doc_name)
                        .font(theme.detail)
                        .color(theme.muted)
                        .truncate(),
                ),
        )
        .child(
            row()
                .items_center()
                .gap(4.0)
                .child(
                    IconButton::new(&rune_kit::glyphs::INFO)
                        .variant(IconButtonVariant::Ghost)
                        .control_size(ControlSize::Regular)
                        .label(i18n::tr("export.help_toggle"))
                        .on_press(move |state: &mut S| help_lens(state).toggle_help())
                        .build(&kit)
                        .key("export-help-toggle"),
                )
                .child(
                    IconButton::new(kit.glyph.close)
                        .variant(IconButtonVariant::Ghost)
                        .control_size(ControlSize::Regular)
                        .label(i18n::tr("export.close"))
                        .on_press(move |state: &mut S, tx: &mut Tx| header_close(state, tx))
                        .build(&kit)
                        .key("export-close"),
                ),
        );

    let panel_transition = Transition::scale(0.98)
        .combined(Transition::opacity())
        .springs(SpringPair::new(Spring::SNAPPY, Spring::SMOOTH));

    let scrolled_body = rune_kit::scroll_bar(&kit, "export-body", "export-scrollbar", body)
        .w_full()
        .shrink()
        .min_h(0.0);

    let card = frosted_surface(
        col()
            .key(EXPORT_PANEL_KEY)
            .role("dialog")
            .label(i18n::tr("export.title"))
            .w_full()
            .max_w(PANEL_WIDTH)
            .max_h(640.0)
            .px(16.0)
            .py(14.0)
            .gap(12.0)
            .transition(panel_transition)
            .on_key_preview(move |state: &mut S, event: &KeyEvent, tx| {
                let primary = event.mods.cmd || event.mods.ctrl;
                match event.key {
                    Key::Escape if !key_lens(state).format_picker.is_open() => {
                        close_key(state, tx);
                        true
                    }
                    Key::Enter if primary => {
                        let panel = key_lens(state);
                        if !tx.key_repeat()
                            && panel.blocker().is_none()
                            && !panel.format_picker.is_open()
                            && panel.pending_overwrite().is_none()
                        {
                            start_key(state, tx);
                        }
                        true
                    }
                    _ => false,
                }
            })
            .child(header)
            .child(el().w_full().h(1.0).fill(theme.rule))
            .child(scrolled_body)
            .child(el().w_full().h(1.0).fill(theme.rule))
            .child(footer_section(panel, &kit, lens, actions)),
        theme,
        12.0,
    );

    Some(
        el().key("export-panel-anchor")
            .pin(None, Some(56.0), Some(16.0), None)
            .modal(true, |_: &mut S| {})
            .child(card),
    )
}

pub(super) fn detail_wrap(label: String, color: Color, theme: WorkbenchTheme) -> El {
    text(label).font(theme.detail).color(color).wrap_in_box()
}

pub(super) fn card_box(
    key: &'static str,
    fill: Color,
    left_bar: Option<Color>,
    _theme: WorkbenchTheme,
) -> El {
    let mut box_el = col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(8.0)
        .gap(6.0)
        .fill(fill);
    if let Some(bar) = left_bar {
        box_el = box_el.border_sides([0.0, 0.0, 0.0, 2.0], bar);
    }
    box_el
}

pub(super) fn labelled(theme: WorkbenchTheme, label: String, content: El) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .gap(5.0)
        .child(
            text(label)
                .font(theme.detail)
                .color(theme.muted)
                .wrap_in_box(),
        )
        .child(content)
}
