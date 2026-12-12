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

    let bar = row()
        .key(format!("{diagram_key}-zoom-bar"))
        .w_full()
        .px(10.0)
        .py(4.0)
        .gap(4.0)
        .items_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
        .child(
            Badge::new("Mermaid")
                .variant(BadgeVariant::Subtle)
                .mono()
                .build(&kit),
        )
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
    append_card_actions(bar, diagram_key, &kit, on_export_png, on_edit)
}
