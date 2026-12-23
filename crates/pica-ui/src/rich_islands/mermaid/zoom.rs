//! The first gesture should start at the fitted scale of the actual pane.
use super::*;
use std::rc::Rc;

/// Canvas measures a temporary viewport before the user has interacted with
/// this diagram. Seed the lazily allocated controller with that same geometry.
pub(super) fn measured_lens<S: 'static>(
    lens: impl Fn(&mut S) -> &mut ZoomPan + Clone + 'static,
    initial: Option<Rc<ZoomPan>>,
) -> impl Fn(&mut S) -> &mut ZoomPan + Clone + 'static {
    move |state| {
        let zoom = lens(state);
        if let Some(first) = &initial {
            zoom.measure(first.geom());
        }
        zoom
    }
}

pub(super) fn zoom_toolbar<S: 'static>(
    diagram_key: &str,
    zoom: &ZoomPan,
    theme: WorkbenchTheme,
    zoom_lens: impl for<'a> Fn(&'a mut S) -> &'a mut ZoomPan + Clone + 'static,
    on_edit: Option<impl Fn(&mut S, &mut Tx) + 'static>,
    on_export_png: Option<impl Fn(&mut S, &mut Tx) + 'static>,
    extra_actions: Option<El>,
) -> El {
    let kit = theme.kit();
    let pct = (zoom.scale() * 100.0).round() as u32;
    let out_lens = zoom_lens.clone();
    let fit_lens = zoom_lens.clone();
    let actual_lens = zoom_lens.clone();
    let in_lens = zoom_lens;

    let zoom_out = IconButton::new(&glyphs::MINUS)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label(tr("mermaid.zoom_out"))
        .on_press(move |s: &mut S, tx: &mut Tx| {
            out_lens(s).zoom_by(1.0 / ZOOM_STEP, tx);
        })
        .build(&kit)
        .key(format!("{diagram_key}-zoom-out"))
        .help(tr("mermaid.zoom_out"));

    let zoom_fit = IconButton::new(&glyphs::FIT)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label(tr("mermaid.fit"))
        .on_press(move |s: &mut S, tx: &mut Tx| {
            fit_lens(s).fit(tx);
        })
        .build(&kit)
        .key(format!("{diagram_key}-fit"))
        .help(tr("mermaid.fit"));

    let zoom_in = IconButton::new(&glyphs::PLUS)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label(tr("mermaid.zoom_in"))
        .on_press(move |s: &mut S, tx: &mut Tx| {
            in_lens(s).zoom_by(ZOOM_STEP, tx);
        })
        .build(&kit)
        .key(format!("{diagram_key}-zoom-in"))
        .help(tr("mermaid.zoom_in"));

    let mut bar = row()
        .key(format!("{diagram_key}-zoom-bar"))
        .w_full()
        .px(4.0)
        .py(4.0)
        .gap(6.0)
        .items_center()
        .child(text("Mermaid").font(theme.mono_xs).color(theme.muted))
        .child(spacer())
        .child(
            Button::new(format!("{pct}%"))
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    let zoom = actual_lens(s);
                    zoom.zoom_by(zoom.scale().recip(), tx);
                })
                .build(&kit)
                .key(format!("{diagram_key}-actual-size"))
                .label(tr("mermaid.actual_size"))
                .help(tr("mermaid.actual_size")),
        )
        .child(zoom_out)
        .child(zoom_fit)
        .child(zoom_in);
    if let Some(actions) = extra_actions {
        bar = bar.child(actions);
        bar
    } else {
        append_card_actions(bar, diagram_key, &kit, on_export_png, on_edit)
    }
}

pub(super) fn diagram_a11y_label(trimmed: &str) -> String {
    let header = trimmed
        .lines()
        .find(|line| !line.trim().is_empty() && !line.trim().starts_with("%%"))
        .and_then(|line| line.split_whitespace().next())
        .unwrap_or("diagram");
    format!("Mermaid {header} diagram")
}

pub(super) fn attach_edit_press<S: 'static>(
    card: El,
    on_edit: Option<impl Fn(&mut S, &mut Tx) + 'static>,
) -> El {
    if let Some(cb) = on_edit {
        card.cursor(Cursor::Pointer)
            .on_press(move |s: &mut S, tx: &mut Tx| cb(s, tx))
    } else {
        card
    }
}

pub(super) fn loading_placeholder_card(
    diagram_key: &str,
    trimmed: &str,
    theme: WorkbenchTheme,
) -> El {
    let label = diagram_a11y_label(trimmed);
    let status = tr("mermaid.rendering");
    island_placeholder_shell(
        Some(diagram_key.to_owned()),
        "status",
        format!("{label}: {status}"),
        4.0,
        theme,
    )
    .h(LOADING_PLACEHOLDER_HEIGHT)
    .px(12.0)
    .py(10.0)
    .gap(6.0)
    .items_center()
    .justify_center()
    .child(text("Mermaid").font(theme.mono_xs).color(theme.muted))
    .child(text(status).font(theme.detail).color(theme.muted))
}

pub(super) fn append_card_actions<S: 'static>(
    mut bar: El,
    diagram_key: &str,
    kit: &rune_kit::Kit,
    on_export_png: Option<impl Fn(&mut S, &mut Tx) + 'static>,
    on_edit: Option<impl Fn(&mut S, &mut Tx) + 'static>,
) -> El {
    if let Some(export_cb) = on_export_png {
        bar = bar.child(
            Button::new(tr("editor.export_png"))
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut S, tx: &mut Tx| export_cb(s, tx))
                .build(kit)
                .key(format!("{diagram_key}-export-png")),
        );
    }
    if let Some(cb) = on_edit {
        bar = bar.child(
            Button::new(tr("status.source"))
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut S, tx: &mut Tx| cb(s, tx))
                .build(kit),
        );
    }
    bar
}

impl MermaidStore {
    /// Renders a static, fitted Mermaid diagram preview (for inline visual diffs
    /// and component showcases) without allocating `ZoomPan` state or capturing
    /// scroll-wheel events.
    #[must_use]
    pub(crate) fn render_static_preview(
        &self,
        diagram_key: &str,
        source: &str,
        theme: WorkbenchTheme,
        max_width: f32,
    ) -> El {
        let viewport_w = sanitize_viewport_width(max_width);
        let trimmed = source.trim();
        match self.lookup_or_schedule(source, trimmed, theme) {
            LookupResult::Ready(diagram) => {
                let (w, h) = fitted_dimensions(diagram.size, viewport_w);
                col()
                    .key(diagram_key.to_owned())
                    .role("img")
                    .label(diagram_a11y_label(trimmed))
                    .w_full()
                    .min_w(0.0)
                    .padding(10.0)
                    .items_center()
                    .fill(diagram.surface)
                    .radius(4.0)
                    .child(diagram.drawing(w, h))
            }
            LookupResult::Failed(message) => {
                error_fallback_card(diagram_key, trimmed, &message, theme)
            }
            LookupResult::Pending => loading_placeholder_card(diagram_key, trimmed, theme),
        }
    }
}

pub(super) fn error_fallback_card(
    diagram_key: &str,
    source: &str,
    error_message: &str,
    theme: WorkbenchTheme,
) -> El {
    let heading = tr("mermaid.render_failed");
    let badge = island_warning_badge("Mermaid", theme);
    island_error_shell(
        Some(format!("{diagram_key}-error")),
        format!("{heading}: {error_message}"),
        theme.warning.alpha(0.45),
        6.0,
        12.0,
        10.0,
        theme,
    )
    .child(
        row()
            .w_full()
            .gap(8.0)
            .items_center()
            .child(badge)
            .child(text(heading).font(theme.ui).color(theme.ink).a11y_hidden()),
    )
    .child(
        text(error_message)
            .font(theme.detail)
            .color(theme.error)
            .wrap_anywhere(),
    )
    .child(
        text(if source.is_empty() {
            "(empty mermaid block)"
        } else {
            source
        })
        .w_full()
        .font(theme.source)
        .color(theme.muted)
        .wrap_anywhere(),
    )
}
