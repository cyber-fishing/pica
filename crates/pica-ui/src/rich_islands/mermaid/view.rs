//! Mermaid card and interactive `ZoomPan` view builders on [`MermaidStore`].

use super::*;

impl MermaidStore {
    /// Renders a Mermaid diagram card asynchronously: returns a lightweight loading
    /// placeholder on cache miss while a background worker parses, lays out, and
    /// prepares the diagram, or renders the cached result/error card immediately.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn render_card(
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
                    .padding(12.0)
                    .items_center()
                    .fill(diagram.surface)
                    .border_sides([1.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.55))
                    .child(diagram.drawing(w, h))
            }
            LookupResult::Failed(message) => {
                error_fallback_card(diagram_key, trimmed, &message, theme)
            }
            LookupResult::Pending => loading_placeholder_card(diagram_key, trimmed, theme),
        }
    }

    /// Renders a Mermaid diagram (interactive `ZoomPan` when wider than `max_width`),
    /// framelessly when both `on_edit` and `on_export_png` are `None`.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_zoomable_card<S: 'static>(
        &self,
        diagram_key: &str,
        source: &str,
        theme: WorkbenchTheme,
        max_width: f32,
        zoom: Option<&ZoomPan>,
        zoom_lens: impl for<'a> Fn(&'a mut S) -> &'a mut ZoomPan + Clone + 'static,
        on_edit: Option<impl Fn(&mut S, &mut Tx) + Clone + 'static>,
        on_export_png: Option<impl Fn(&mut S, &mut Tx) + Clone + 'static>,
    ) -> El {
        self.render_zoomable_card_inner(
            diagram_key,
            source,
            theme,
            max_width,
            zoom,
            zoom_lens,
            on_edit,
            on_export_png,
            None,
        )
    }

    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_zoomable_card_with_actions<S: 'static>(
        &self,
        diagram_key: &str,
        source: &str,
        theme: WorkbenchTheme,
        max_width: f32,
        zoom: Option<&ZoomPan>,
        zoom_lens: impl for<'a> Fn(&'a mut S) -> &'a mut ZoomPan + Clone + 'static,
        on_select: Option<impl Fn(&mut S, &mut Tx) + Clone + 'static>,
        actions: El,
    ) -> El {
        self.render_zoomable_card_inner(
            diagram_key,
            source,
            theme,
            max_width,
            zoom,
            zoom_lens,
            on_select,
            None::<fn(&mut S, &mut Tx)>,
            Some(actions),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_zoomable_card_inner<S: 'static>(
        &self,
        diagram_key: &str,
        source: &str,
        theme: WorkbenchTheme,
        max_width: f32,
        zoom: Option<&ZoomPan>,
        zoom_lens: impl for<'a> Fn(&'a mut S) -> &'a mut ZoomPan + Clone + 'static,
        on_edit: Option<impl Fn(&mut S, &mut Tx) + Clone + 'static>,
        on_export_png: Option<impl Fn(&mut S, &mut Tx) + Clone + 'static>,
        extra_actions: Option<El>,
    ) -> El {
        let frameless = on_edit.is_none() && on_export_png.is_none() && extra_actions.is_none();
        let viewport_w = sanitize_viewport_width(max_width);
        let trimmed = source.trim();
        let outcome = match self.lookup_or_schedule(source, trimmed, theme) {
            LookupResult::Ready(diagram) => {
                let mut inner = lock(&self.shared.inner);
                if inner.last_ready.len() >= MAX_CACHE_ENTRIES
                    && !inner.last_ready.contains_key(diagram_key)
                {
                    inner.last_ready.clear();
                }
                inner
                    .last_ready
                    .insert(diagram_key.to_owned(), (theme.dark, Arc::clone(&diagram)));
                LookupResult::Ready(diagram)
            }
            LookupResult::Pending => lock(&self.shared.inner)
                .last_ready
                .get(diagram_key)
                .filter(|(dark, _)| *dark == theme.dark)
                .map_or(LookupResult::Pending, |(_, d)| {
                    LookupResult::Ready(Arc::clone(d))
                }),
            failed => failed,
        };
        match outcome {
            LookupResult::Ready(diagram) => {
                let capture_key = format!("{diagram_key}-capture");
                let manual_zoom = zoom.is_some_and(|state| !state.fitted());
                if diagram.size[0] <= viewport_w + 16.0 && !manual_zoom {
                    let (w, h) = fitted_dimensions(diagram.size, viewport_w);
                    let capture_body = col()
                        .key(capture_key)
                        .label(diagram_a11y_label(trimmed))
                        .w_full()
                        .padding(if frameless { 4.0 } else { 12.0 })
                        .items_center()
                        .child(diagram.drawing(w, h).a11y_hidden());
                    if let Some(actions) = extra_actions {
                        // Fitted non-zoomed diagrams stay frameless (#583): transparent,
                        // borderless, and without a permanent "Mermaid" caption; the quiet
                        // icon strip reveals cleanly on hover/active caret.
                        let header = row()
                            .key(format!("{diagram_key}-header"))
                            .w_full()
                            .px(4.0)
                            .pt(2.0)
                            .items_center()
                            .child(spacer())
                            .child(actions);
                        let body = attach_edit_press(capture_body, on_edit);
                        return col()
                            .key(diagram_key.to_owned())
                            .motion(rune::Spring::NONE)
                            .role("img")
                            .label(diagram_a11y_label(trimmed))
                            .w_full()
                            .child(header)
                            .child(body);
                    }
                    if on_export_png.is_some() {
                        let kit = theme.kit();
                        let header = append_card_actions(
                            row()
                                .key(format!("{diagram_key}-header"))
                                .w_full()
                                .px(4.0)
                                .py(4.0)
                                .gap(6.0)
                                .items_center()
                                .child(text("Mermaid").font(theme.mono_xs).color(theme.muted))
                                .child(spacer()),
                            diagram_key,
                            &kit,
                            on_export_png,
                            on_edit.clone(),
                        );
                        let body = attach_edit_press(capture_body, on_edit);
                        return col()
                            .key(diagram_key.to_owned())
                            .motion(rune::Spring::NONE)
                            .role("img")
                            .label(diagram_a11y_label(trimmed))
                            .w_full()
                            .fill(diagram.surface)
                            .border_sides([1.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.55))
                            .child(header)
                            .child(body);
                    }
                    let mut card = col()
                        .key(diagram_key.to_owned())
                        .motion(rune::Spring::NONE)
                        .role("img")
                        .label(diagram_a11y_label(trimmed))
                        .w_full()
                        .child(capture_body);
                    if !frameless {
                        card = card
                            .fill(diagram.surface)
                            .border_sides([1.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.55));
                    }
                    return attach_edit_press(card, on_edit);
                }

                let default_zoom;
                let (active_zoom, initial) = if let Some(zoom) = zoom {
                    (zoom, None)
                } else {
                    default_zoom = std::rc::Rc::new(ZoomPan::new());
                    (default_zoom.as_ref(), Some(default_zoom.clone()))
                };
                let zoom_lens = measured_lens(zoom_lens, initial);
                let viewport_h =
                    diagram.size[1].clamp(ZOOM_VIEWPORT_MIN_HEIGHT, ZOOM_VIEWPORT_MAX_HEIGHT);
                let drawing_el = diagram.drawing(diagram.size[0], diagram.size[1]);
                let canvas = Canvas::new(zoom_lens.clone(), diagram.size, drawing_el)
                    .key(format!("{diagram_key}-canvas"))
                    .label(diagram_a11y_label(trimmed))
                    .min_scale(
                        0.35_f32
                            .min((viewport_w - 24.0) / diagram.size[0])
                            .min((viewport_h - 24.0) / diagram.size[1]),
                    )
                    .max_scale(4.0)
                    .padding(12.0)
                    .build(active_zoom, [viewport_w, viewport_h]);

                let toolbar = zoom_toolbar(
                    diagram_key,
                    active_zoom,
                    theme,
                    zoom_lens,
                    on_edit,
                    on_export_png,
                    extra_actions,
                );
                let mut container = col()
                    .key(diagram_key.to_owned())
                    .motion(rune::Spring::NONE)
                    .role("region")
                    .label(diagram_a11y_label(trimmed))
                    .w_full()
                    .child(toolbar)
                    .child(el().key(capture_key).w_full().h(viewport_h).child(canvas));
                if !frameless {
                    container = container
                        .fill(diagram.surface)
                        .border_sides([1.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.55));
                }
                container
            }
            LookupResult::Failed(message) => {
                let mut card = error_fallback_card(diagram_key, trimmed, &message, theme);
                if let Some(actions) = extra_actions {
                    card = col()
                        .w_full()
                        .child(
                            row()
                                .w_full()
                                .px(4.0)
                                .py(4.0)
                                .items_center()
                                .child(text("Mermaid").font(theme.mono_xs).color(theme.muted))
                                .child(spacer())
                                .child(actions),
                        )
                        .child(card);
                }
                attach_edit_press(card, on_edit)
            }
            LookupResult::Pending => {
                let mut card = loading_placeholder_card(diagram_key, trimmed, theme);
                if let Some(actions) = extra_actions {
                    card = col()
                        .w_full()
                        .child(
                            row()
                                .w_full()
                                .px(4.0)
                                .py(4.0)
                                .items_center()
                                .child(text("Mermaid").font(theme.mono_xs).color(theme.muted))
                                .child(spacer())
                                .child(actions),
                        )
                        .child(card);
                }
                attach_edit_press(card, on_edit)
            }
        }
    }
}
