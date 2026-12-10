//! Native GPU vector Mermaid diagrams via `rune-mermaid` + optional `ZoomPan` controls.
//!
//! Supports all 17 diagram families built into `rune-mermaid` (flowcharts, sequence,
//! state, class, ER, gantt, pie, mindmap, timeline, journey, gitGraph, quadrant,
//! xychart, sankey, block, requirement, C4) with interactive edge/node hover
//! highlighting (`Hover::Edges`), bounded source size ([`MAX_SOURCE_BYTES`]),
//! panic isolation (`catch_unwind`), cached validation/error outcomes, and clear
//! diagnostic fallback cards.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rune::{Cursor, El, Tx, col, el, row, spacer, text};
use rune_kit::zoom_pan::ZOOM_STEP;
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Canvas, ControlSize, IconButton, IconButtonVariant,
    ZoomPan, glyphs,
};
use rune_mermaid::{Hover, MermaidError, try_render_drawing, try_render_with_hover};

use crate::i18n::tr;
use crate::theme::WorkbenchTheme;

/// Maximum Mermaid fence body accepted for rendering (64 KiB).
pub(crate) const MAX_SOURCE_BYTES: usize = 64 * 1024;

/// Maximum number of diagram outcomes cached in [`MermaidStore`].
const MAX_CACHE_ENTRIES: usize = 64;

/// Minimum height reserved for an interactive `ZoomPan` canvas viewport.
const ZOOM_VIEWPORT_MIN_HEIGHT: f32 = 220.0;

/// Maximum height of an inline zoomable diagram viewport before panning.
const ZOOM_VIEWPORT_MAX_HEIGHT: f32 = 520.0;

/// Width quantization bucket (in points) so tiny resize jitters share cache entries.
const WIDTH_BUCKET_PT: f32 = 16.0;

/// Returns `true` when a fenced code block info string selects Mermaid.
#[must_use]
pub(crate) fn is_mermaid_language(info: &str) -> bool {
    info.split_whitespace()
        .next()
        .is_some_and(|token| token.eq_ignore_ascii_case("mermaid"))
}

/// Content-and-theme cache identity for a Mermaid diagram.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct MermaidKey {
    source: Arc<str>,
    dark: bool,
    width_bucket: u32,
    epoch: u64,
}

impl MermaidKey {
    fn new(source: &str, theme: WorkbenchTheme, max_width: f32, epoch: u64) -> Self {
        let clamped = if max_width.is_finite() {
            max_width.clamp(240.0, 4096.0)
        } else {
            640.0
        };
        let width_bucket = (clamped / WIDTH_BUCKET_PT).round() as u32;
        Self {
            source: Arc::from(source),
            dark: theme.dark,
            width_bucket,
            epoch,
        }
    }
}

/// Cached parse/layout outcome for one Mermaid diagram key.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum MermaidStatus {
    /// Diagram parsed and laid out cleanly at `size` points (`wide` indicates overflow).
    Ready {
        /// Laid-out logical `[width, height]` in points.
        size: [f32; 2],
        /// Whether the natural diagram width exceeds the container width.
        wide: bool,
    },
    /// Parsing, size validation, or layout failed with a user-visible explanation.
    Failed(Arc<str>),
}

struct CacheEntry {
    status: MermaidStatus,
    used: u64,
}

#[derive(Default)]
struct MermaidInner {
    entries: HashMap<MermaidKey, CacheEntry>,
    clock: u64,
    epoch: u64,
}

impl MermaidInner {
    fn touch_cached(&mut self, key: &MermaidKey) -> Option<MermaidStatus> {
        self.clock = self.clock.saturating_add(1);
        let clock = self.clock;
        let entry = self.entries.get_mut(key)?;
        entry.used = clock;
        Some(entry.status.clone())
    }

    fn record(&mut self, key: MermaidKey, status: MermaidStatus) {
        self.clock = self.clock.saturating_add(1);
        let used = self.clock;
        self.entries.insert(key, CacheEntry { status, used });
        while self.entries.len() > MAX_CACHE_ENTRIES {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.used)
                .map(|(k, _)| k.clone());
            match oldest {
                Some(key) => {
                    self.entries.remove(&key);
                }
                None => break,
            }
        }
    }
}

/// Per-window storage of [`ZoomPan`] controllers for wide Mermaid diagrams.
///
/// Kept separate from [`MermaidStore`] so each Rune window owns independent pan/zoom
/// viewports while sharing the thread-safe diagram validation cache.
#[derive(Default)]
pub(crate) struct MermaidZoomMap {
    states: HashMap<String, ZoomPan>,
}

impl MermaidZoomMap {
    /// Creates an empty zoom map.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Reads the [`ZoomPan`] state for `diagram_key`, if one was created.
    #[must_use]
    pub(crate) fn get(&self, diagram_key: &str) -> Option<&ZoomPan> {
        self.states.get(diagram_key)
    }

    /// Returns or initializes the [`ZoomPan`] state for `diagram_key`.
    pub(crate) fn get_mut(&mut self, diagram_key: &str) -> &mut ZoomPan {
        self.states.entry(diagram_key.to_owned()).or_default()
    }

    /// Clears all stored diagram zoom viewports.
    pub(crate) fn clear(&mut self) {
        self.states.clear();
    }
}

/// Theme-epoch-aware Mermaid diagram cache shared across views.
///
/// Uses interior mutability so Rune's immutable `view(state: &S, cx)` can query
/// and populate cached outcomes directly.
#[derive(Clone, Default)]
pub(crate) struct MermaidStore {
    inner: Arc<Mutex<MermaidInner>>,
}

impl MermaidStore {
    /// Creates an empty Mermaid cache.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Invalidates cached diagram outcomes when the theme or typography epoch changes.
    pub(crate) fn sync_epoch(&self, epoch: u64) {
        let mut inner = lock(&self.inner);
        if inner.epoch != epoch {
            inner.epoch = epoch;
            inner.entries.clear();
        }
    }

    /// Drops all cached outcomes.
    pub(crate) fn clear(&self) {
        lock(&self.inner).entries.clear();
    }

    /// Releases excess cache map capacity during Rune window rest without evicting live entries.
    pub(crate) fn trim_idle_capacity(&self) {
        let mut inner = lock(&self.inner);
        let floor = (inner.entries.len().saturating_mul(2)).max(16);
        if inner.entries.capacity() > floor {
            inner.entries.shrink_to(floor);
        }
    }

    /// Returns the number of cached diagram outcomes.
    #[must_use]
    pub(crate) fn cached_len(&self) -> usize {
        lock(&self.inner).entries.len()
    }

    /// Looks up the cached status for `(source, theme, max_width)` without triggering layout.
    #[must_use]
    pub(crate) fn cached_status(
        &self,
        source: &str,
        theme: WorkbenchTheme,
        max_width: f32,
    ) -> Option<MermaidStatus> {
        let inner = lock(&self.inner);
        let key = MermaidKey::new(source.trim(), theme, max_width, inner.epoch);
        inner.entries.get(&key).map(|entry| entry.status.clone())
    }

    /// Renders an interactive hoverable vector Mermaid diagram card via
    /// [`rune_mermaid::try_render_with_hover`] (`Hover::Edges`) or a clear
    /// error fallback showing the [`MermaidError`] and original source.
    #[must_use]
    pub(crate) fn render_card(
        &self,
        diagram_key: &str,
        source: &str,
        theme: WorkbenchTheme,
        max_width: f32,
    ) -> El {
        let trimmed = source.trim();
        let epoch = lock(&self.inner).epoch;
        let key = MermaidKey::new(trimmed, theme, max_width, epoch);

        if let Some(err_message) = validate_source_bounds(source, trimmed) {
            let msg: Arc<str> = Arc::from(err_message);
            lock(&self.inner).record(key, MermaidStatus::Failed(Arc::clone(&msg)));
            return error_fallback_card(diagram_key, trimmed, &msg, theme);
        }

        if let Some(MermaidStatus::Failed(message)) = lock(&self.inner).touch_cached(&key) {
            return error_fallback_card(diagram_key, trimmed, &message, theme);
        }

        let style = theme.mermaid_style(max_width);
        let rendered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            try_render_with_hover(trimmed, &style, Hover::Edges, theme.accent)
        }));
        match rendered {
            Ok(Ok(diagram)) => {
                lock(&self.inner).record(
                    key,
                    MermaidStatus::Ready {
                        size: [style.max_width, 0.0],
                        wide: false,
                    },
                );
                col()
                    .key(diagram_key.to_owned())
                    .role("img")
                    .label(diagram_a11y_label(trimmed))
                    .w_full()
                    .items_center()
                    .child(diagram)
            }
            Ok(Err(err)) => {
                let message: Arc<str> = Arc::from(err.to_string());
                lock(&self.inner).record(key, MermaidStatus::Failed(Arc::clone(&message)));
                error_fallback_card(diagram_key, trimmed, &message, theme)
            }
            Err(_) => {
                let message: Arc<str> = Arc::from(MermaidError::InternalError.to_string());
                lock(&self.inner).record(key, MermaidStatus::Failed(Arc::clone(&message)));
                error_fallback_card(diagram_key, trimmed, &message, theme)
            }
        }
    }

    /// Renders a Mermaid diagram with interactive `rune_kit::ZoomPan` zoom/pan
    /// controls whenever the diagram is wider than `max_width` (or has already
    /// been manually zoomed), falling back to a direct hoverable card otherwise
    /// without re-running Mermaid layout a second time.
    #[must_use]
    pub(crate) fn render_zoomable_card<S: 'static>(
        &self,
        diagram_key: &str,
        source: &str,
        theme: WorkbenchTheme,
        max_width: f32,
        zoom: Option<&ZoomPan>,
        zoom_lens: impl for<'a> Fn(&'a mut S) -> &'a mut ZoomPan + Clone + 'static,
    ) -> El {
        self.render_zoomable_card_inner(
            diagram_key,
            source,
            theme,
            max_width,
            zoom,
            zoom_lens,
            None::<fn(&mut S, &mut Tx)>,
            None::<fn(&mut S, &mut Tx)>,
        )
    }

    /// Renders a zoomable Mermaid diagram with click-to-edit / toolbar "Edit source" support.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_zoomable_card_editable<S: 'static>(
        &self,
        diagram_key: &str,
        source: &str,
        theme: WorkbenchTheme,
        max_width: f32,
        zoom: Option<&ZoomPan>,
        zoom_lens: impl for<'a> Fn(&'a mut S) -> &'a mut ZoomPan + Clone + 'static,
        on_edit: impl Fn(&mut S, &mut Tx) + Clone + 'static,
    ) -> El {
        self.render_zoomable_card_inner(
            diagram_key,
            source,
            theme,
            max_width,
            zoom,
            zoom_lens,
            Some(on_edit),
            None::<fn(&mut S, &mut Tx)>,
        )
    }

    /// Renders a Mermaid diagram with click-to-edit and an isolated subtree PNG export button
    /// (`Tx::capture_subtree` targeting `format!("{diagram_key}-capture")`).
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_zoomable_card_with_export<S: 'static>(
        &self,
        diagram_key: &str,
        source: &str,
        theme: WorkbenchTheme,
        max_width: f32,
        zoom: Option<&ZoomPan>,
        zoom_lens: impl for<'a> Fn(&'a mut S) -> &'a mut ZoomPan + Clone + 'static,
        on_edit: impl Fn(&mut S, &mut Tx) + Clone + 'static,
        on_export_png: impl Fn(&mut S, &mut Tx) + Clone + 'static,
    ) -> El {
        self.render_zoomable_card_inner(
            diagram_key,
            source,
            theme,
            max_width,
            zoom,
            zoom_lens,
            Some(on_edit),
            Some(on_export_png),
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
    ) -> El {
        let trimmed = source.trim();
        let epoch = lock(&self.inner).epoch;
        let key = MermaidKey::new(trimmed, theme, max_width, epoch);

        if let Some(err_message) = validate_source_bounds(source, trimmed) {
            let msg: Arc<str> = Arc::from(err_message);
            lock(&self.inner).record(key, MermaidStatus::Failed(Arc::clone(&msg)));
            return attach_edit_press(
                error_fallback_card(diagram_key, trimmed, &msg, theme),
                on_edit,
            );
        }

        if let Some(MermaidStatus::Failed(message)) = lock(&self.inner).touch_cached(&key) {
            return attach_edit_press(
                error_fallback_card(diagram_key, trimmed, &message, theme),
                on_edit,
            );
        }

        let viewport_w = if max_width.is_finite() {
            max_width.max(240.0)
        } else {
            640.0
        };
        // Lay out once at wide natural width so dense diagrams keep legible labels inside ZoomPan
        // and compact diagrams reuse the exact rendered `drawing.el` without parsing twice.
        let natural_style = theme.mermaid_style(viewport_w.max(1200.0)).min_scale(1.0);
        let prepared = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            try_render_drawing(trimmed, &natural_style, Hover::Edges, theme.accent)
        }));
        match prepared {
            Ok(Ok(drawing)) => {
                let wide = drawing.size[0] > viewport_w + 16.0;
                lock(&self.inner).record(
                    key,
                    MermaidStatus::Ready {
                        size: drawing.size,
                        wide,
                    },
                );
                let capture_key = format!("{diagram_key}-capture");
                let manual_zoom = zoom.is_some_and(|state| !state.fitted());
                if !wide && !manual_zoom {
                    let capture_body = col()
                        .key(capture_key)
                        .w_full()
                        .padding(12.0)
                        .items_center()
                        .child(drawing.el);
                    if let Some(export_cb) = on_export_png {
                        let kit = theme.kit();
                        let mut header = row()
                            .key(format!("{diagram_key}-header"))
                            .w_full()
                            .px(10.0)
                            .py(4.0)
                            .gap(4.0)
                            .items_center()
                            .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.5))
                            .child(
                                Badge::new("Mermaid")
                                    .variant(BadgeVariant::Subtle)
                                    .mono()
                                    .build(&kit),
                            )
                            .child(spacer())
                            .child(
                                Button::new(tr("editor.export_png"))
                                    .variant(ButtonVariant::GhostMuted)
                                    .control_size(ControlSize::Small)
                                    .on_press_tx(move |s: &mut S, tx: &mut Tx| export_cb(s, tx))
                                    .build(&kit)
                                    .key(format!("{diagram_key}-export-png")),
                            );
                        if let Some(edit_cb) = on_edit.clone() {
                            header = header.child(
                                Button::new(tr("status.source"))
                                    .variant(ButtonVariant::GhostMuted)
                                    .control_size(ControlSize::Small)
                                    .on_press_tx(move |s: &mut S, tx: &mut Tx| edit_cb(s, tx))
                                    .build(&kit),
                            );
                        }
                        let body = attach_edit_press(capture_body, on_edit);
                        return col()
                            .key(diagram_key.to_owned())
                            .role("img")
                            .label(diagram_a11y_label(trimmed))
                            .w_full()
                            .fill(drawing.surface)
                            .border(1.0, drawing.surface_border)
                            .radius(8.0)
                            .child(header)
                            .child(body);
                    }
                    let card = col()
                        .key(diagram_key.to_owned())
                        .role("img")
                        .label(diagram_a11y_label(trimmed))
                        .w_full()
                        .fill(drawing.surface)
                        .border(1.0, drawing.surface_border)
                        .radius(8.0)
                        .child(capture_body);
                    return attach_edit_press(card, on_edit);
                }

                let default_zoom = ZoomPan::new();
                let active_zoom = zoom.unwrap_or(&default_zoom);
                let viewport_h =
                    drawing.size[1].clamp(ZOOM_VIEWPORT_MIN_HEIGHT, ZOOM_VIEWPORT_MAX_HEIGHT);
                let canvas = Canvas::new(zoom_lens.clone(), drawing.size, drawing.el)
                    .key(format!("{diagram_key}-canvas"))
                    .label(diagram_a11y_label(trimmed))
                    .min_scale(0.35)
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
                );
                col()
                    .key(diagram_key.to_owned())
                    .role("region")
                    .label(diagram_a11y_label(trimmed))
                    .w_full()
                    .fill(drawing.surface)
                    .border(1.0, drawing.surface_border)
                    .radius(8.0)
                    .child(toolbar)
                    .child(el().key(capture_key).w_full().h(viewport_h).child(canvas))
            }
            Ok(Err(err)) => {
                let message: Arc<str> = Arc::from(err.to_string());
                lock(&self.inner).record(key, MermaidStatus::Failed(Arc::clone(&message)));
                attach_edit_press(
                    error_fallback_card(diagram_key, trimmed, &message, theme),
                    on_edit,
                )
            }
            Err(_) => {
                let message: Arc<str> = Arc::from(MermaidError::InternalError.to_string());
                lock(&self.inner).record(key, MermaidStatus::Failed(Arc::clone(&message)));
                attach_edit_press(
                    error_fallback_card(diagram_key, trimmed, &message, theme),
                    on_edit,
                )
            }
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn validate_source_bounds(raw: &str, trimmed: &str) -> Option<String> {
    if raw.len() > MAX_SOURCE_BYTES {
        return Some(format!(
            "Mermaid source is {} bytes long; maximum supported size is {MAX_SOURCE_BYTES} bytes",
            raw.len()
        ));
    }
    if trimmed.is_empty() {
        return Some(MermaidError::Empty.to_string());
    }
    None
}

fn diagram_a11y_label(trimmed: &str) -> String {
    let header = trimmed
        .lines()
        .find(|line| !line.trim().is_empty() && !line.trim().starts_with("%%"))
        .and_then(|line| line.split_whitespace().next())
        .unwrap_or("diagram");
    format!("Mermaid {header} diagram")
}

fn attach_edit_press<S: 'static>(
    card: El,
    on_edit: Option<impl Fn(&mut S, &mut Tx) + 'static>,
) -> El {
    if let Some(cb) = on_edit {
        card.cursor(Cursor::Pointer)
            .on_press_tx(move |s: &mut S, tx: &mut Tx| cb(s, tx))
    } else {
        card
    }
}

fn zoom_toolbar<S: 'static>(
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
    let in_lens = zoom_lens;

    let zoom_out = IconButton::new(&glyphs::MINUS)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("Zoom out diagram")
        .on_press_tx(move |s: &mut S, tx: &mut Tx| {
            out_lens(s).zoom_by(1.0 / ZOOM_STEP, tx);
        })
        .build(&kit);

    let zoom_fit = IconButton::new(&glyphs::FIT)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("Fit diagram to width")
        .on_press_tx(move |s: &mut S, tx: &mut Tx| {
            fit_lens(s).fit(tx);
        })
        .build(&kit);

    let zoom_in = IconButton::new(&glyphs::PLUS)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("Zoom in diagram")
        .on_press_tx(move |s: &mut S, tx: &mut Tx| {
            in_lens(s).zoom_by(ZOOM_STEP, tx);
        })
        .build(&kit);

    let mut bar = row()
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
            text(format!("{pct}%"))
                .font(theme.detail)
                .color(theme.muted),
        )
        .child(zoom_out)
        .child(zoom_fit)
        .child(zoom_in);
    if let Some(export_cb) = on_export_png {
        bar = bar.child(
            Button::new(tr("editor.export_png"))
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .on_press_tx(move |s: &mut S, tx: &mut Tx| export_cb(s, tx))
                .build(&kit)
                .key(format!("{diagram_key}-export-png")),
        );
    }
    if let Some(cb) = on_edit {
        bar = bar.child(
            Button::new(tr("status.source"))
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .on_press_tx(move |s: &mut S, tx: &mut Tx| cb(s, tx))
                .build(&kit),
        );
    }
    bar
}

fn error_fallback_card(
    diagram_key: &str,
    source: &str,
    error_message: &str,
    theme: WorkbenchTheme,
) -> El {
    let kit = theme.kit();
    let heading = tr("mermaid.render_failed");
    let badge = Badge::new("Mermaid")
        .variant(BadgeVariant::Warning)
        .mono()
        .build(&kit);
    col()
        .key(format!("{diagram_key}-error"))
        .role("region")
        .label(format!("{heading}: {error_message}"))
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(6.0)
        .fill(theme.sunken)
        .border(1.0, theme.warning.alpha(0.45))
        .radius(6.0)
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
            col()
                .w_full()
                .px(8.0)
                .py(6.0)
                .fill(theme.paper)
                .border(1.0, theme.rule)
                .radius(4.0)
                .child(
                    text(if source.is_empty() {
                        "(empty mermaid block)"
                    } else {
                        source
                    })
                    .font(theme.source)
                    .color(theme.muted)
                    .wrap_anywhere(),
                ),
        )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use rune::{Cx, Env, Runtime};

    use super::*;

    #[test]
    fn language_detector_matches_mermaid_case_insensitively() {
        assert!(is_mermaid_language("mermaid"));
        assert!(is_mermaid_language("Mermaid title=\"Flow\""));
        assert!(is_mermaid_language("  MERMAID  "));
        assert!(!is_mermaid_language("rust"));
        assert!(!is_mermaid_language(""));
    }

    #[test]
    fn renders_multiple_mermaid_families_and_caches_ready_status() {
        let store = MermaidStore::new();
        let theme = WorkbenchTheme::new(false);
        let samples = [
            "flowchart TD\n  A[开始] --> B[结束 🙂]",
            "sequenceDiagram\n  Alice->>Bob: 你好\n  Bob-->>Alice: 收到",
            "stateDiagram-v2\n  [*] --> Active\n  Active --> [*]",
            "pie title Languages\n  \"Rust\" : 70\n  \"Other\" : 30",
        ];
        for (idx, src) in samples.iter().enumerate() {
            let _el = store.render_card(&format!("m-{idx}"), src, theme, 640.0);
            assert!(
                matches!(
                    store.cached_status(src, theme, 640.0),
                    Some(MermaidStatus::Ready { .. })
                ),
                "expected Ready for sample {idx}: {src}"
            );
        }
        assert_eq!(store.cached_len(), samples.len());
    }

    #[test]
    fn invalid_empty_and_oversized_sources_produce_error_fallback_cards() {
        let store = MermaidStore::new();
        let theme = WorkbenchTheme::new(true);

        let _ = store.render_card("bad", "notARealDiagram\n  a --> b", theme, 640.0);
        assert!(matches!(
            store.cached_status("notARealDiagram\n  a --> b", theme, 640.0),
            Some(MermaidStatus::Failed(msg)) if msg.contains("unsupported")
        ));

        let _ = store.render_card("empty", "   \n  ", theme, 640.0);
        assert!(matches!(
            store.cached_status("   \n  ", theme, 640.0),
            Some(MermaidStatus::Failed(_))
        ));

        let huge = format!(
            "flowchart TD\n{}",
            "  A --> B\n".repeat(MAX_SOURCE_BYTES / 8)
        );
        assert!(huge.len() > MAX_SOURCE_BYTES);
        let _ = store.render_card("huge", &huge, theme, 640.0);
        assert!(matches!(
            store.cached_status(&huge, theme, 640.0),
            Some(MermaidStatus::Failed(msg)) if msg.contains("maximum supported size")
        ));
    }

    #[test]
    fn sync_epoch_and_clear_evict_cached_outcomes() {
        let store = MermaidStore::new();
        let theme = WorkbenchTheme::new(false);
        let src = "flowchart LR\n  A --> B";
        let _ = store.render_card("m", src, theme, 640.0);
        assert_eq!(store.cached_len(), 1);
        store.sync_epoch(5);
        assert_eq!(store.cached_len(), 0);
        let _ = store.render_card("m", src, theme, 640.0);
        assert_eq!(store.cached_len(), 1);
        store.clear();
        assert_eq!(store.cached_len(), 0);
    }

    #[test]
    fn wide_mermaid_diagram_mounts_zoom_pan_controls_in_headless_runtime() {
        struct App {
            store: MermaidStore,
            zooms: MermaidZoomMap,
            source: String,
        }
        fn view(s: &App, _cx: &mut Cx<App>) -> El {
            s.store.render_zoomable_card(
                "wide-flow",
                &s.source,
                WorkbenchTheme::new(false),
                320.0,
                s.zooms.get("wide-flow"),
                |app: &mut App| app.zooms.get_mut("wide-flow"),
            )
        }

        let wide_src = "flowchart LR\n  A[Stage One Long Title] --> B[Stage Two Long Title] --> C[Stage Three Long Title] --> D[Stage Four Long Title] --> E[Stage Five Long Title]";
        let mut rt = Runtime::new(
            App {
                store: MermaidStore::new(),
                zooms: MermaidZoomMap::new(),
                source: wide_src.to_owned(),
            },
            view,
            (400.0, 400.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let elements = rt.elements();
        assert!(
            elements
                .iter()
                .any(|el| el.label.as_deref() == Some("Zoom in diagram")),
            "wide diagram mounts interactive ZoomPan toolbar controls"
        );
    }
}
