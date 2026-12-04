//! The Outline panel: fixed-height rows with inline formatting and formulas
//! derived from the same CST and display projection as the editor.

use std::sync::Arc;

use gpui::{
    AnyElement, Context, Entity, EventEmitter, FontWeight, IntoElement, ParentElement, Render,
    Styled, Subscription, Window, div, img, px, uniform_list,
};
use pica_buffer::{BufferOffset, Rope, TextSource};
use pica_editor::{ProjectionPolicy, Run, RunStyle, ViewportProjection, present_block};
use pica_markdown::{SyntaxKind, SyntaxTree};
use pica_workspace::DocumentId;

use crate::components::{CountBadge, EmptyState, Icon, ListRow, SectionHeader};
use crate::math::render::MathError;
use crate::math::source::inline_formulas;
use crate::math::{MathImage, MathKey, MathStore};
use crate::model::{ModelEvent, WorkspaceModel};
use crate::render_queue::{Job, RETRY_DELAY, Slot};
use crate::sidebar::visibility::PanelGate;
use crate::theme::Theme;
use std::rc::Rc;

/// One semantic piece of a heading. Text and math source are derived view
/// data; the document's Rope remains the only editable text truth.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutlinePart {
    /// Visible text after folding Markdown control markers.
    Text {
        /// Readable text, including link labels and image alt text.
        text: String,
        /// Inline semantics preserved from the editor's presentation runs.
        style: RunStyle,
    },
    /// A formula discovered from `InlineMath` runs, never by scanning dollars.
    Math {
        /// LaTeX between the delimiters, also used as pending/failure text.
        source: String,
        /// Whether the source used display-style delimiters.
        display: bool,
    },
}

/// One fixed-height line of the outline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlineRow {
    /// The heading level, `1` to `6`.
    pub level: u8,
    /// Plain readable text for accessibility, empty states and tests.
    pub title: String,
    /// Rich inline content derived from the heading's resolved CST.
    pub parts: Vec<OutlinePart>,
    /// Where the caret goes when the row is clicked: the start of the
    /// heading's source title, independent of the render cache.
    pub target: BufferOffset,
}

/// Turns top-level headings into rich rows through the editor's ViewportProjection and
/// presentation runs. No Markdown text is reparsed or scanned here.
#[must_use]
pub fn outline_rows(text: &Rope, syntax: &SyntaxTree) -> Vec<OutlineRow> {
    let items = pica_markdown::outline(syntax, text);
    if items.is_empty() {
        return Vec::new();
    }
    let map = ViewportProjection::new(text, syntax, ProjectionPolicy::LiveWysiwyg, &[], None);
    let mut rows = Vec::with_capacity(items.len());
    let mut item_index = 0;
    for block_index in 0..syntax.top_level_count() {
        if syntax.top_level_kind(block_index) != Some(SyntaxKind::Heading) {
            continue;
        }
        let Some(item) = items.get(item_index) else {
            continue;
        };
        item_index += 1;
        let runs = present_block(text, syntax, &map, block_index)
            .and_then(|block| block.leaves.into_iter().next())
            .map(|leaf| {
                leaf.runs
                    .into_iter()
                    .filter(|run| {
                        run.range.start >= item.title_range.start
                            && run.range.end <= item.title_range.end
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let empty = item.title.trim().is_empty();
        let title = item.title.clone();
        // An empty heading keeps no parts; the view draws the placeholder so
        // it follows the interface language.
        let parts = if empty {
            Vec::new()
        } else {
            inline_parts(text, &runs)
        };
        rows.push(OutlineRow {
            level: item.level,
            title,
            parts,
            target: item.title_range.start,
        });
    }
    rows
}

fn inline_parts(text: &Rope, runs: &[Run]) -> Vec<OutlinePart> {
    let formulas = inline_formulas(text, runs);
    let mut parts = Vec::new();
    let mut at = 0;
    for formula in formulas {
        for run in runs.get(at..formula.runs.start).unwrap_or_default() {
            push_text(&mut parts, text, run);
        }
        let source = text.slice(formula.body.clone());
        if source.trim().is_empty() {
            for run in runs.get(formula.runs.clone()).unwrap_or_default() {
                push_text(&mut parts, text, run);
            }
        } else {
            parts.push(OutlinePart::Math {
                source: source.trim().to_owned(),
                display: formula.display,
            });
        }
        at = formula.runs.end;
    }
    for run in runs.get(at..).unwrap_or_default() {
        push_text(&mut parts, text, run);
    }
    parts
}

fn push_text(parts: &mut Vec<OutlinePart>, source: &Rope, run: &Run) {
    let raw = source.slice(run.range.clone());
    let text = raw.replace("\r\n", " ").replace(['\r', '\n'], " ");
    if text.is_empty() {
        return;
    }
    if let Some(OutlinePart::Text {
        text: previous,
        style,
    }) = parts.last_mut()
        && *style == run.style
    {
        previous.push_str(&text);
        return;
    }
    parts.push(OutlinePart::Text {
        text,
        style: run.style,
    });
}

/// What the Outline panel announces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutlineEvent {
    /// The user clicked a heading: put the caret here.
    Jump(BufferOffset),
}

/// The Outline panel view.
pub struct OutlinePanel {
    model: Entity<WorkspaceModel>,
    doc: Option<DocumentId>,
    rows: Vec<OutlineRow>,
    math: Option<Rc<MathStore>>,
    gate: PanelGate,
    _model_events: Subscription,
    _plugins: Subscription,
}

impl EventEmitter<OutlineEvent> for OutlinePanel {}

impl OutlinePanel {
    /// Creates an empty panel; call [`OutlinePanel::set_document`].
    pub fn new(model: Entity<WorkspaceModel>, cx: &mut Context<Self>) -> Self {
        let events = cx.subscribe(&model, |this, _, event: &ModelEvent, cx| {
            let ModelEvent::DocumentChanged(id) = event else {
                return;
            };
            if this.doc == Some(*id) {
                this.document_changed(cx);
            }
        });
        let plugins = cx.observe_global::<crate::official_plugins::ActivePlugins>(|this, cx| {
            if crate::math::PLUGIN.enabled(cx) != this.math.is_some() {
                this.math = crate::math::active_store(cx);
                cx.notify();
            }
        });
        Self {
            model,
            doc: None,
            rows: Vec::new(),
            math: crate::math::active_store(cx),
            _plugins: plugins,
            gate: PanelGate::new(),
            _model_events: events,
        }
    }

    /// The rows currently shown.
    #[must_use]
    pub fn rows(&self) -> &[OutlineRow] {
        &self.rows
    }

    /// The bounded, single-flight RaTeX cache used by visible rows.
    #[must_use]
    pub fn math(&self) -> Option<&MathStore> {
        self.math.as_deref()
    }

    /// Shows the outline of `doc` (or nothing).
    pub fn set_document(&mut self, doc: Option<DocumentId>, cx: &mut Context<Self>) {
        if self.doc == doc {
            return;
        }
        self.doc = doc;
        self.document_changed(cx);
    }

    /// Tells the panel whether it is on screen. A hidden panel keeps its last
    /// rows and catches up once when shown again.
    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.gate.set_visible(visible).is_some() {
            self.recompute(cx);
        }
    }

    /// How many times the rows were rebuilt from the document.
    #[must_use]
    pub fn rebuilds(&self) -> usize {
        self.gate.runs()
    }

    fn document_changed(&mut self, cx: &mut Context<Self>) {
        let revision = self
            .doc
            .and_then(|doc| self.model.read(cx).document(doc))
            .map(|document| document.revision());
        if self.gate.admit(self.doc, revision) {
            self.recompute(cx);
        }
    }

    fn recompute(&mut self, cx: &mut Context<Self>) {
        self.gate.ran();
        self.rows = self
            .doc
            .and_then(|doc| self.model.read(cx).document(doc))
            .map(|document| outline_rows(document.text(), document.syntax()))
            .unwrap_or_default();
        cx.notify();
    }

    /// Handles a click on row `index`.
    pub fn click_row(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(row) = self.rows.get(index) {
            cx.emit(OutlineEvent::Jump(row.target));
        }
    }

    fn spawn_math(&mut self, cx: &mut Context<Self>) {
        let Some(store) = self.math.clone() else {
            return;
        };
        // Cancelled titles lost their pending slot; the next paint asks again.
        if !store.renders.take_cancelled().is_empty() {
            cx.notify();
        }
        while let Some(job) = store.renders.start_next() {
            let Job {
                key,
                generation,
                permit,
            } = job;
            let owner = Rc::downgrade(&store);
            let render = store.render;
            cx.spawn(async move |this, cx| {
                let work = key.clone();
                let outcome = cx
                    .background_executor()
                    .spawn(async move { render(&work) })
                    .await;
                drop(permit);
                this.update(cx, |this, cx| {
                    if let Some(store) = owner.upgrade()
                        && store.renders.finish_job(&key, generation)
                    {
                        this.math_ready(key, outcome, cx);
                    }
                    this.spawn_math(cx);
                })
                .ok();
            })
            .detach();
        }
        if store.renders.needs_retry() {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(RETRY_DELAY).await;
                this.update(cx, |this, cx| this.spawn_math(cx)).ok();
            })
            .detach();
        }
    }

    fn math_ready(
        &mut self,
        key: MathKey,
        outcome: Result<MathImage, MathError>,
        cx: &mut Context<Self>,
    ) {
        let Some(store) = &self.math else { return };
        store.complete(key, outcome);
        // Row height is fixed; only the visible inline content changes.
        cx.notify();
    }
}

fn text_part(text: &str, style: RunStyle, failed: bool, last: bool, theme: &Theme) -> AnyElement {
    let mut element = div().whitespace_nowrap().child(text.to_owned());
    element = if last {
        element.flex_1().min_w_0().truncate()
    } else {
        element.flex_none()
    };
    if style.contains(RunStyle::STRONG) {
        element = element.font_weight(FontWeight::BOLD);
    }
    if style.intersects(RunStyle::EMPHASIS | RunStyle::IMAGE) {
        element = element.italic();
    }
    if style.intersects(RunStyle::CODE | RunStyle::MATH) {
        element = element.font(gpui::Font {
            fallbacks: Some(theme.mono_font_fallbacks.clone()),
            ..gpui::font(theme.mono_font.clone())
        });
    }
    if style.intersects(RunStyle::LINK | RunStyle::IMAGE | RunStyle::FOOTNOTE_REF) {
        element = element.text_color(theme.link);
    } else if failed || style.intersects(RunStyle::SYNTAX | RunStyle::HTML) {
        element = element.text_color(theme.text_muted);
    }
    if style.contains(RunStyle::STRIKETHROUGH) {
        element = element.line_through();
    }
    element.into_any_element()
}

fn formula_part(
    source: &str,
    display: bool,
    theme: &Theme,
    math: &MathStore,
    scale: f32,
) -> AnyElement {
    let key = MathKey::new(source, display, theme.shell.ui_font_size, theme.text, scale);
    match math.lookup(&key) {
        Slot::Ready(image) => {
            let max_height = (theme.shell.row_height - 4.0).max(1.0);
            let fit = (max_height / image.height.max(0.01)).min(1.0);
            img(Arc::clone(&image.image))
                .flex_none()
                .w(px(image.width * fit))
                .h(px(image.height * fit))
                .into_any_element()
        }
        Slot::Pending => text_part(source, RunStyle::MATH, false, false, theme),
        Slot::Failed(_) => text_part(source, RunStyle::MATH, true, false, theme),
    }
}

fn render_title(
    row: &OutlineRow,
    theme: &Theme,
    math: Option<&MathStore>,
    scale: f32,
) -> AnyElement {
    if row.parts.is_empty() {
        return div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_color(theme.text_muted)
            .child(crate::i18n::tr("outline.untitled"))
            .into_any_element();
    }
    let last = row.parts.len().saturating_sub(1);
    let parts = row
        .parts
        .iter()
        .enumerate()
        .map(|(index, part)| match part {
            OutlinePart::Text { text, style } => {
                text_part(text, *style, false, index == last, theme)
            }
            OutlinePart::Math { source, display } => {
                if let Some(math) = math {
                    formula_part(source, *display, theme, math, scale)
                } else {
                    text_part(source, RunStyle::MATH, false, index == last, theme)
                }
            }
        });
    div()
        .flex_1()
        .min_w_0()
        .h_full()
        .flex()
        .flex_row()
        .items_center()
        .overflow_hidden()
        .children(parts)
        .into_any_element()
}

impl Render for OutlinePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.rows.len();
        let empty = match (&self.doc, count) {
            (None, _) => Some(
                EmptyState::new(Icon::Outline, crate::i18n::tr("outline.no_document"))
                    .description(crate::i18n::tr("outline.no_document_description")),
            ),
            (Some(_), 0) => Some(
                EmptyState::new(Icon::Outline, crate::i18n::tr("outline.empty"))
                    .description(crate::i18n::tr("outline.empty_description")),
            ),
            _ => None,
        };
        let content: AnyElement = if count == 0 {
            div().flex_1().min_h_0().children(empty).into_any_element()
        } else {
            uniform_list(
                "outline",
                count,
                cx.processor(|this, range: std::ops::Range<usize>, window, cx| {
                    let theme = Theme::current(cx);
                    let scale = window.scale_factor();
                    let rows: Vec<_> = range
                        .filter_map(|index| this.rows.get(index).map(|row| (index, row)))
                        .map(|(index, row)| {
                            let depth = usize::from(row.level.saturating_sub(1));
                            let title = render_title(row, &theme, this.math.as_deref(), scale);
                            let accessible = if row.title.is_empty() {
                                crate::i18n::tr("outline.untitled").to_string()
                            } else {
                                row.title.clone()
                            };
                            ListRow::new(("outline-row", index), accessible)
                                .depth(depth)
                                .rich_content(title)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.click_row(index, cx);
                                }))
                        })
                        .collect();
                    this.spawn_math(cx);
                    rows
                }),
            )
            .flex_1()
            .min_h_0()
            .w_full()
            .into_any_element()
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                SectionHeader::new(crate::i18n::tr("panels.outline")).count(CountBadge::new(count)),
            )
            .child(content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pica_markdown::DialectFlags;

    fn rows_of(source: &str) -> Vec<OutlineRow> {
        let text = Rope::from(source);
        let tree = SyntaxTree::parse(&text, DialectFlags::pica());
        outline_rows(&text, &tree)
    }

    #[test]
    fn headings_keep_level_title_and_title_start() {
        let rows = rows_of("# One\n\ntext\n\n## 二级 😀\n\n### \n");
        let summary: Vec<_> = rows
            .iter()
            .map(|row| (row.level, row.title.as_str(), row.target.get()))
            .collect();
        assert_eq!(summary, [(1, "One", 2), (2, "二级 😀", 16), (3, "", 32)]);
        assert!(
            rows[2].parts.is_empty(),
            "an empty heading has no parts; the placeholder is drawn by the view"
        );
    }

    #[test]
    fn inline_markup_math_multiple_formulas_and_alt_text_are_preserved() {
        let rows = rows_of(
            "# 欧拉 $e^{i\\pi}$ 与 **公式** `code` [链接](https://example.com) ![图解](image.png) $x^2$ 😀\n",
        );
        let row = &rows[0];
        assert_eq!(row.title, "欧拉 e^{i\\pi} 与 公式 code 链接 图解 x^2 😀");
        assert_eq!(row.target, BufferOffset::new(2));
        let math: Vec<_> = row
            .parts
            .iter()
            .filter_map(|part| match part {
                OutlinePart::Math { source, display } => Some((source.as_str(), *display)),
                _ => None,
            })
            .collect();
        assert_eq!(math, [("e^{i\\pi}", false), ("x^2", false)]);
        assert!(row.parts.iter().any(|part| matches!(
            part,
            OutlinePart::Text { text, style }
                if text == "公式" && style.contains(RunStyle::STRONG)
        )));
        assert!(row.parts.iter().any(|part| matches!(
            part,
            OutlinePart::Text { text, style }
                if text == "code" && style.contains(RunStyle::CODE)
        )));
        assert!(row.parts.iter().any(|part| matches!(
            part,
            OutlinePart::Text { text, style }
                if text == "链接" && style.contains(RunStyle::LINK)
        )));
        assert!(row.parts.iter().any(|part| matches!(
            part,
            OutlinePart::Text { text, style }
                if text == "图解" && style.contains(RunStyle::IMAGE)
        )));
        assert!(row.parts.iter().all(|part| match part {
            OutlinePart::Text { text, .. } => {
                !text.contains(['$', '*', '`', '[', ']', '(', ')'])
            }
            OutlinePart::Math { .. } => true,
        }));
    }

    #[test]
    fn setext_markers_do_not_leak_into_the_rich_title() {
        let rows = rows_of("Title **bold**\n===\n");
        assert_eq!(rows[0].title, "Title bold");
        assert!(rows[0].parts.iter().all(|part| match part {
            OutlinePart::Text { text, .. } => !text.contains('='),
            OutlinePart::Math { .. } => true,
        }));
    }

    #[test]
    fn a_document_without_headings_has_no_rows() {
        assert!(rows_of("just text\n").is_empty());
    }

    #[test]
    fn crlf_offsets_are_byte_offsets() {
        let rows = rows_of("# A\r\n\r\n## B\r\n");
        assert_eq!(rows.get(1).map(|row| row.target.get()), Some(10));
    }
}
