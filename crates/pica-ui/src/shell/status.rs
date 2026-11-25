//! The status bar: path, dirty marker, caret position, diagnostics, the
//! Live/Source toggle and the notice area.

use gpui::{
    Context, Entity, InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window, div, px,
};
use pica_buffer::Revision;
use pica_editor::ProjectionPolicy;
use pica_workspace::DocumentId;

use super::position::{LineColumn, line_column};
use super::widgets::{dirty_dot, toggle};
use crate::components::test_target;
use crate::editor::EditorView;
use crate::model::{ModelEvent, WorkspaceModel};
use crate::pdf::PdfView;
use crate::theme::Theme;

/// The status bar view; it follows one editor at a time.
pub struct StatusBar {
    model: Entity<WorkspaceModel>,
    target: Option<Entity<EditorView>>,
    pdf_target: Option<Entity<PdfView>>,
    notice: Option<SharedString>,
    diagnostics: Option<(DocumentId, Revision, usize)>,
    _model_changed: Subscription,
    _model_events: Subscription,
}

impl StatusBar {
    /// Creates a status bar with no target.
    pub fn new(model: Entity<WorkspaceModel>, cx: &mut Context<Self>) -> Self {
        let model_changed = cx.observe(&model, |_, _, cx| cx.notify());
        let model_events = cx.subscribe(&model, |this, _, event: &ModelEvent, cx| {
            if matches!(event, ModelEvent::DiagnosticsChanged(_)) {
                this.diagnostics = None;
            }
            cx.notify();
        });
        Self {
            model,
            target: None,
            pdf_target: None,
            notice: None,
            diagnostics: None,
            _model_changed: model_changed,
            _model_events: model_events,
        }
    }

    /// Follows `editor` (or nothing). The bar repaints when the workspace
    /// model changes or the workbench calls [`StatusBar::refresh`] for an
    /// editor event; it does not watch the editor's repaints (caret blink).
    pub fn set_target(&mut self, editor: Option<Entity<EditorView>>, cx: &mut Context<Self>) {
        self.set_targets(editor, None, cx);
    }

    pub(super) fn set_targets(
        &mut self,
        editor: Option<Entity<EditorView>>,
        pdf: Option<Entity<PdfView>>,
        cx: &mut Context<Self>,
    ) {
        self.target = editor;
        self.pdf_target = pdf;
        cx.notify();
    }

    /// Repaints after the followed editor's text or selection changed.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        cx.notify();
    }

    /// Shows `text` in the status area until dismissed or replaced.
    pub fn show_notice(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.notice = Some(text.into());
        cx.notify();
    }

    /// Removes the notice.
    pub fn clear_notice(&mut self, cx: &mut Context<Self>) {
        if self.notice.take().is_some() {
            cx.notify();
        }
    }

    /// The notice being shown.
    #[must_use]
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_ref().map(SharedString::as_ref)
    }

    /// The caret's line and column in the followed editor.
    #[must_use]
    pub fn position(&self, cx: &gpui::App) -> Option<LineColumn> {
        let editor = self.target.as_ref()?.read(cx);
        let document = self.model.read(cx).document(editor.document_id())?;
        let head = editor.selections(cx).primary().head;
        Some(line_column(document.text(), head))
    }

    /// The number of diagnostics of the followed document, recomputed only
    /// when its revision changed.
    pub fn diagnostic_count(&mut self, cx: &mut Context<Self>) -> Option<usize> {
        let doc = self.target.as_ref()?.read(cx).document_id();
        let revision = self.model.read(cx).document(doc)?.revision();
        if let Some((id, seen, count)) = self.diagnostics {
            if id == doc && seen == revision {
                return Some(count);
            }
        }
        let count = self.model.update(cx, |model, cx| {
            model.diagnostics(doc, cx).map(|set| set.len())
        })?;
        self.diagnostics = Some((doc, revision, count));
        Some(count)
    }

    /// Switches the followed editor between Live and Source.
    pub fn toggle_projection(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.target.clone() else {
            return;
        };
        editor.update(cx, |editor, cx| {
            let next = match editor.projection(cx) {
                ProjectionPolicy::LiveWysiwyg => ProjectionPolicy::RawSource,
                ProjectionPolicy::RawSource => ProjectionPolicy::LiveWysiwyg,
            };
            editor.set_projection(next, cx);
        });
        cx.notify();
    }
}

impl Render for StatusBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(cx);
        let shell = theme.shell;
        let diagnostics = self.diagnostic_count(cx);
        let position = self.position(cx);
        let (path, dirty, source, page) =
            if let Some(editor) = self.target.as_ref().map(|editor| editor.read(cx)) {
                let model = self.model.read(cx);
                let path = model
                    .session()
                    .document_path(editor.document_id())
                    .map(|path| path.as_str().to_owned())
                    .unwrap_or_default();
                let dirty = model
                    .document(editor.document_id())
                    .is_some_and(|document| document.is_dirty());
                (
                    path,
                    dirty,
                    editor.projection(cx) == ProjectionPolicy::RawSource,
                    None,
                )
            } else if let Some(pdf) = self.pdf_target.as_ref().map(|pdf| pdf.read(cx)) {
                (
                    pdf.path().as_str().to_owned(),
                    false,
                    false,
                    pdf.current_page().zip(pdf.page_count()),
                )
            } else {
                (String::new(), false, false, None)
            };
        let has_target = self.target.is_some();
        let mut bar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(shell.gap * 2.0))
            .h(px(shell.status_height))
            .px(px(shell.panel_padding))
            .flex_none()
            .bg(shell.chrome_background)
            .border_t_1()
            .border_color(shell.border)
            .text_size(px(shell.ui_font_size))
            .text_color(theme.text_muted)
            .child(test_target(
                div().id("status-path").aria_label(path.clone()).child(path),
            ))
            .children(dirty.then(|| dirty_dot(&theme)));
        bar = match &self.notice {
            Some(notice) => bar.child(
                div()
                    .id("notice")
                    .flex_1()
                    .truncate()
                    .px(px(shell.gap))
                    .rounded(px(theme.corner_radius))
                    .bg(shell.notice_background)
                    .text_color(shell.notice_text)
                    .child(notice.clone())
                    .on_click(cx.listener(|this, _, _, cx| this.clear_notice(cx))),
            ),
            None => bar.child(div().flex_1()),
        };
        if let Some(position) = position {
            bar = bar.child(crate::i18n::text(
                "status.position",
                &[
                    ("line".to_owned(), position.line.to_string()),
                    ("column".to_owned(), position.column.to_string()),
                ],
                &format!("Ln {}, Col {}", position.line, position.column),
            ));
        }
        if let Some((page, count)) = page {
            bar = bar.child(crate::i18n::text(
                "pdf.page_status",
                &[
                    ("page".to_owned(), page.to_string()),
                    ("count".to_owned(), count.to_string()),
                ],
                &format!("Page {page} / {count}"),
            ));
        }
        if let Some(count) = diagnostics {
            bar = bar.child(crate::i18n::text(
                if count == 1 {
                    "status.problems_one"
                } else {
                    "status.problems_many"
                },
                &[("count".to_owned(), count.to_string())],
                &format!(
                    "{count} {}",
                    if count == 1 { "problem" } else { "problems" }
                ),
            ));
        }
        if has_target {
            bar = bar.child(
                toggle(
                    "projection",
                    if source {
                        crate::i18n::tr("status.source")
                    } else {
                        crate::i18n::tr("status.live")
                    },
                    source,
                    &theme,
                )
                .on_click(cx.listener(|this, _, _, cx| this.toggle_projection(cx))),
            );
        }
        bar
    }
}
