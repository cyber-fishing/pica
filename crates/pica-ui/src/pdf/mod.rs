//! Read-only PDF resources with continuously scrolled, directly painted pages.
//!
//! Parsing and rasterisation belong to `pica-pdf` and run on the background
//! executor. This module owns only pane-local scroll state and a bounded cache
//! of GPUI images; no PDF bytes enter the Markdown `Rope` or document registry.

mod cache;
mod element;

use gpui::{
    App, Bounds, Context, CursorStyle, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyBinding, MouseButton, ParentElement, Pixels, Render,
    ScrollEvent, Styled, Window, div, point, px, size,
};
use pica_pdf::{ContinuousLayout, FileVersion, PdfDocument, PdfError};
use pica_workspace::WorkspacePath;
use std::path::{Path, PathBuf};

use crate::editor::{MoveDocEnd, MoveDocStart, PageDown, PageUp};
use crate::theme::Theme;
use cache::{CacheKey, PdfCache};
use element::PdfCanvasElement;

const PAGE_MARGIN: f32 = 16.0;
const PAGE_GAP: f32 = 12.0;
const OVERSCAN_PAGES: usize = 1;
const KEY_CONTEXT: &str = "PicaPdf";

/// Binds keyboard scrolling only while a PDF has focus.
pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys(bindings_for(crate::keymap::CURRENT_PLATFORM));
}

/// The PDF scrolling bindings for one platform (#37).
#[must_use]
pub fn bindings_for(platform: crate::keymap::ShortcutPlatform) -> Vec<KeyBinding> {
    let context = Some(KEY_CONTEXT);
    let mac = platform == crate::keymap::ShortcutPlatform::Mac;
    let p = move |mac_keys: &'static str, other: &'static str| if mac { mac_keys } else { other };
    vec![
        KeyBinding::new("pageup", PageUp, context),
        KeyBinding::new("pagedown", PageDown, context),
        KeyBinding::new("home", MoveDocStart, context),
        KeyBinding::new("end", MoveDocEnd, context),
        KeyBinding::new(p("cmd-up", "ctrl-home"), MoveDocStart, context),
        KeyBinding::new(p("cmd-down", "ctrl-end"), MoveDocEnd, context),
    ]
}

/// Changes the surrounding workbench may need to reflect in its status bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PdfEvent {
    /// The document or its visible page changed.
    Changed,
}

/// One independently scrolled view of a workspace PDF.
pub struct PdfView {
    root: PathBuf,
    path: WorkspacePath,
    focus_handle: FocusHandle,
    document: Option<PdfDocument>,
    error: Option<PdfError>,
    failed_version: Option<FileVersion>,
    loading: bool,
    load_generation: u64,
    cache: PdfCache,
    layout: ContinuousLayout,
    scroll_top: f32,
    viewport: (f32, f32),
    current_page: usize,
    requested_page: Option<usize>,
}

impl PdfView {
    /// Creates a view and starts loading `path` beneath the canonical `root`.
    pub fn open(
        root: &Path,
        path: WorkspacePath,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self {
            root: root.to_path_buf(),
            path,
            focus_handle: cx.focus_handle(),
            document: None,
            error: None,
            failed_version: None,
            loading: false,
            load_generation: 0,
            cache: PdfCache::new(),
            layout: ContinuousLayout::new(&[], 0.0, PAGE_GAP),
            scroll_top: 0.0,
            viewport: (0.0, 0.0),
            current_page: 0,
            requested_page: None,
        };
        view.reload(cx);
        view
    }

    /// The workspace-relative resource path.
    #[must_use]
    pub fn path(&self) -> &WorkspacePath {
        &self.path
    }

    /// This view's keyboard focus.
    #[must_use]
    pub fn focus(&self) -> &FocusHandle {
        &self.focus_handle
    }

    /// Total pages, once loading has succeeded.
    #[must_use]
    pub fn page_count(&self) -> Option<usize> {
        self.document.as_ref().map(PdfDocument::page_count)
    }

    /// The one-based page at the viewport centre.
    #[must_use]
    pub fn current_page(&self) -> Option<usize> {
        self.page_count().map(|_| self.current_page + 1)
    }

    /// The logical vertical scroll offset, primarily for integration tests.
    #[must_use]
    pub fn scroll_top(&self) -> f32 {
        self.scroll_top
    }

    /// The last prepared layout, primarily for integration tests.
    #[must_use]
    pub fn layout(&self) -> &ContinuousLayout {
        &self.layout
    }

    /// The last loading failure.
    #[must_use]
    pub fn error(&self) -> Option<&PdfError> {
        self.error.as_ref()
    }

    /// Whether the initial or replacement file load is running.
    #[must_use]
    pub fn is_loading(&self) -> bool {
        self.loading
    }

    /// Scrolls a one-based page number to the viewport top. Numbers beyond the
    /// final page clamp to it; page zero is ignored.
    pub fn show_page(&mut self, page: usize, cx: &mut Context<Self>) {
        if page == 0 {
            return;
        }
        let requested = page - 1;
        let index = self
            .page_count()
            .map_or(requested, |count| requested.min(count - 1));
        self.requested_page = Some(index);
        if self.page_count().is_some() {
            self.current_page = index;
            if let Some(top) = self.layout.page_top(index) {
                self.scroll_top = self.clamp_scroll(top);
            }
        }
        cx.emit(PdfEvent::Changed);
        cx.notify();
    }

    /// Checks the file fingerprint and reloads a created, replaced or removed
    /// resource. Called when the containing window becomes active.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        let current = FileVersion::of(&self.root.join(self.path.as_str()));
        let stale = self
            .document
            .as_ref()
            .is_some_and(|document| document.version() != current);
        let failed_unchanged =
            self.document.is_none() && self.error.is_some() && self.failed_version == current;
        if stale || (self.document.is_none() && current.is_some() && !failed_unchanged) {
            self.reload(cx);
        }
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.load_generation = self.load_generation.wrapping_add(1);
        let generation = self.load_generation;
        let root = self.root.clone();
        let path = self.root.join(self.path.as_str());
        self.loading = true;
        self.error = None;
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { pica_pdf::load(&root, &path) })
                .await;
            this.update(cx, |this, cx| this.load_ready(generation, outcome, cx))
                .ok();
        })
        .detach();
        cx.notify();
    }

    fn load_ready(
        &mut self,
        generation: u64,
        outcome: Result<PdfDocument, PdfError>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.load_generation {
            return;
        }
        self.loading = false;
        match outcome {
            Ok(document) => {
                let requested = self.requested_page.take().unwrap_or(self.current_page);
                self.current_page = requested.min(document.page_count() - 1);
                self.requested_page = Some(self.current_page);
                self.cache.reset(generation);
                self.document = Some(document);
                self.error = None;
                self.failed_version = None;
            }
            Err(error) => {
                self.failed_version = FileVersion::of(&self.root.join(self.path.as_str()));
                self.document = None;
                self.error = Some(error);
                self.cache.clear();
                self.layout = ContinuousLayout::new(&[], 0.0, PAGE_GAP);
                self.scroll_top = 0.0;
            }
        }
        cx.emit(PdfEvent::Changed);
        cx.notify();
    }

    fn clamp_scroll(&self, offset: f32) -> f32 {
        offset.clamp(0.0, (self.layout.content_height - self.viewport.1).max(0.0))
    }

    fn scroll_to(&mut self, offset: f32, cx: &mut Context<Self>) {
        let next = self.clamp_scroll(offset);
        if next != self.scroll_top {
            self.scroll_top = next;
            self.requested_page = None;
            if let Some(page) = self.layout.page_at_center(next, self.viewport.1) {
                self.current_page = page;
            }
            cx.emit(PdfEvent::Changed);
            cx.notify();
        }
    }

    fn on_scroll(&mut self, event: &ScrollEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let line = Theme::current(cx).base_font_size * Theme::current(cx).line_height_ratio;
        let delta = -f32::from(event.delta.pixel_delta(px(line)).y);
        self.scroll_to(self.scroll_top + delta, cx);
    }

    fn prepare(
        &mut self,
        view: &Entity<Self>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> element::PreparedFrame {
        let viewport = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        let content_width = (viewport.0 - 2.0 * PAGE_MARGIN).max(1.0);
        let old_layout = self.layout.clone();
        let old_viewport = self.viewport;
        let old_scroll = self.scroll_top;
        let old_width = old_viewport.0;
        self.viewport = viewport;
        if let Some(document) = &self.document {
            self.layout = ContinuousLayout::new(document.pages(), content_width, PAGE_GAP);
        }
        self.scroll_top = if let Some(page) = self.requested_page.take() {
            self.layout.page_top(page).unwrap_or(0.0)
        } else if old_width > 0.0
            && (old_width != viewport.0 || old_viewport.1 != viewport.1)
            && !old_layout.pages.is_empty()
        {
            self.layout.restore(old_layout.anchor(old_scroll))
        } else {
            old_scroll
        };
        self.scroll_top = self.clamp_scroll(self.scroll_top);
        if let Some(page) = self.layout.page_at_center(self.scroll_top, viewport.1) {
            self.current_page = page;
        }

        let mut pages = Vec::new();
        let mut requests = Vec::new();
        if let Some(document) = &self.document
            && let Some(range) =
                self.layout
                    .visible_range(self.scroll_top, viewport.1, OVERSCAN_PAGES)
        {
            let device_scale = window.scale_factor();
            for index in range {
                let Some(page) = self.layout.pages.get(index) else {
                    continue;
                };
                let Some(info) = document.pages().get(index) else {
                    continue;
                };
                let scale = page.width / info.width.max(0.0001) * device_scale;
                let key = CacheKey::new(self.load_generation, index, scale);
                let cached = self.cache.get(key);
                let fallback = if cached.is_none() {
                    self.cache.fallback(self.load_generation, index)
                } else {
                    None
                };
                let (image, error) = match cached {
                    Some(Ok(image)) => (Some(image), None),
                    Some(Err(error)) => (fallback, Some(error)),
                    None => {
                        if self.cache.mark_loading(key) {
                            requests.push((key, document.clone(), scale));
                        }
                        (fallback, None)
                    }
                };
                let origin = point(
                    bounds.origin.x + px(PAGE_MARGIN),
                    bounds.origin.y + px(page.top - self.scroll_top),
                );
                pages.push(element::PaintPage {
                    bounds: gpui::Bounds::new(origin, size(px(page.width), px(page.height))),
                    image,
                    error,
                });
            }
        }
        for (key, document, scale) in requests {
            let weak = view.downgrade();
            cx.spawn(async move |cx| {
                let outcome = cx
                    .background_executor()
                    .spawn(async move { cache::rasterise(&document, key.page, scale) })
                    .await;
                weak.update(cx, |view, cx| view.cache.complete(key, outcome, cx))
                    .ok();
            })
            .detach();
        }
        element::PreparedFrame {
            bounds,
            pages,
            content_height: self.layout.content_height,
            scroll_top: self.scroll_top,
        }
    }
}

impl Focusable for PdfView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<PdfEvent> for PdfView {}

impl Render for PdfView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(cx);
        let root = div()
            .id("pdf-view")
            .key_context("PicaPdf")
            .track_focus(&self.focus_handle)
            .size_full()
            .overflow_hidden()
            .bg(theme.editor_background)
            .text_color(theme.text_muted)
            .text_size(px(theme.shell.ui_font_size))
            .cursor(CursorStyle::Arrow)
            .on_action(cx.listener(|this, _: &PageUp, _, cx| {
                let offset = this.scroll_top - this.viewport.1;
                this.scroll_to(offset, cx);
            }))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| {
                let offset = this.scroll_top + this.viewport.1;
                this.scroll_to(offset, cx);
            }))
            .on_action(cx.listener(|this, _: &MoveDocStart, _, cx| {
                this.scroll_to(0.0, cx);
            }))
            .on_action(cx.listener(|this, _: &MoveDocEnd, _, cx| {
                this.scroll_to(this.layout.content_height, cx);
            }))
            .on_scroll(cx.listener(Self::on_scroll))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    window.focus(&this.focus_handle.clone(), cx);
                }),
            );
        if let Some(error) = &self.error {
            let message = crate::i18n::text(
                "pdf.load_failed",
                &[("error".to_owned(), error.to_string())],
                &format!("Cannot display PDF: {error}"),
            );
            root.flex()
                .items_center()
                .justify_center()
                .child(message)
                .into_any_element()
        } else if self.document.is_none() {
            root.flex()
                .items_center()
                .justify_center()
                .child(crate::i18n::tr("pdf.loading"))
                .into_any_element()
        } else {
            root.child(PdfCanvasElement::new(cx.entity()))
                .into_any_element()
        }
    }
}
