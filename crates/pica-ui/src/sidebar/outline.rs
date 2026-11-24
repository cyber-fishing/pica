//! The Outline panel: the headings of the active document.

use gpui::{
    Context, Entity, EventEmitter, IntoElement, ParentElement, Render, StatefulInteractiveElement,
    Styled, Subscription, Window, div, px, uniform_list,
};
use pica_buffer::BufferOffset;
use pica_markdown::OutlineItem;
use pica_workspace::DocumentId;

use crate::model::{ModelEvent, WorkspaceModel};
use crate::shell::widgets::list_row;
use crate::theme::Theme;

/// Shown for a heading without text.
const UNTITLED: &str = "(untitled)";

/// One line of the outline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlineRow {
    /// The heading level, `1` to `6`.
    pub level: u8,
    /// The heading text, or a placeholder when it is empty.
    pub title: String,
    /// Where the caret goes when the row is clicked: the start of the
    /// heading's title.
    pub target: BufferOffset,
}

/// Turns the headings of a document into outline rows.
#[must_use]
pub fn outline_rows(items: &[OutlineItem]) -> Vec<OutlineRow> {
    items
        .iter()
        .map(|item| OutlineRow {
            level: item.level,
            title: if item.title.trim().is_empty() {
                UNTITLED.to_owned()
            } else {
                item.title.clone()
            },
            target: item.title_range.start,
        })
        .collect()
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
    _model_events: Subscription,
}

impl EventEmitter<OutlineEvent> for OutlinePanel {}

impl OutlinePanel {
    /// Creates an empty panel; call [`OutlinePanel::set_document`].
    pub fn new(model: Entity<WorkspaceModel>, cx: &mut Context<Self>) -> Self {
        let events = cx.subscribe(&model, |this, _, event: &ModelEvent, cx| {
            let ModelEvent::DocumentChanged(id) = event;
            if this.doc == Some(*id) {
                this.recompute(cx);
            }
        });
        Self {
            model,
            doc: None,
            rows: Vec::new(),
            _model_events: events,
        }
    }

    /// The rows currently shown.
    #[must_use]
    pub fn rows(&self) -> &[OutlineRow] {
        &self.rows
    }

    /// Shows the outline of `doc` (or nothing).
    pub fn set_document(&mut self, doc: Option<DocumentId>, cx: &mut Context<Self>) {
        self.doc = doc;
        self.recompute(cx);
    }

    fn recompute(&mut self, cx: &mut Context<Self>) {
        self.rows = self
            .doc
            .and_then(|doc| self.model.read(cx).document(doc))
            .map(|document| {
                outline_rows(&pica_markdown::outline(document.syntax(), document.text()))
            })
            .unwrap_or_default();
        cx.notify();
    }

    /// Handles a click on row `index`.
    pub fn click_row(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(row) = self.rows.get(index) {
            cx.emit(OutlineEvent::Jump(row.target));
        }
    }
}

impl Render for OutlinePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.rows.len();
        div().size_full().child(
            uniform_list(
                "outline",
                count,
                cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                    let theme = Theme::current(cx);
                    let rows: Vec<_> = range
                        .filter_map(|index| this.rows.get(index).map(|row| (index, row)))
                        .map(|(index, row)| {
                            let depth = f32::from(row.level.saturating_sub(1));
                            list_row(("outline-row", index), &theme, false)
                                .pl(px(
                                    theme.shell.panel_padding + depth * theme.shell.indent_step
                                ))
                                .child(div().flex_1().truncate().child(row.title.clone()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.click_row(index, cx);
                                }))
                        })
                        .collect();
                    rows
                }),
            )
            .size_full(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pica_buffer::Rope;
    use pica_markdown::{DialectFlags, SyntaxTree};

    fn rows_of(source: &str) -> Vec<OutlineRow> {
        let text = Rope::from(source);
        let tree = SyntaxTree::parse(&text, DialectFlags::pica());
        outline_rows(&pica_markdown::outline(&tree, &text))
    }

    #[test]
    fn headings_keep_level_title_and_title_start() {
        let rows = rows_of("# One\n\ntext\n\n## 二级 😀\n\n### \n");
        let summary: Vec<_> = rows
            .iter()
            .map(|row| (row.level, row.title.as_str(), row.target.get()))
            .collect();
        assert_eq!(
            summary,
            [(1, "One", 2), (2, "二级 😀", 16), (3, UNTITLED, 32)]
        );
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
