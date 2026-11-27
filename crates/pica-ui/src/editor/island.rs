//! The table island: a small floating toolbar for the table holding the
//! primary caret. It is mounted only while that table is visible, and every
//! button is one CST-backed [`TableOp`] committed as a single undo step.

use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, MouseButton, ParentElement, Styled, div,
    px,
};
use pica_editor::{ColumnAlignment, TableOp};

use super::EditorView;
use crate::components::{Button, Icon, Menu, icon_button};
use crate::i18n::tr;
use crate::theme::Theme;

/// Height the toolbar occupies above the table, in logical pixels.
const TOOLBAR_HEIGHT: f32 = 30.0;

impl EditorView {
    /// The toolbar for the table at the primary caret, or `None` when the
    /// caret is not in a table cell or the table is scrolled out of view.
    pub(crate) fn table_toolbar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let frame = self.prepared.as_ref()?;
        let (row, column, columns, alignment, table_start) = {
            let document = self.model.read(cx).document(self.doc)?;
            let head = document.pane(self.pane)?.selections().primary().head;
            let table = pica_editor::TableView::at(document.syntax(), head)?;
            let (row, column) = table.cell_at(head)?;
            let alignment = table.alignments().get(column).copied().unwrap_or_default();
            (
                row,
                column,
                table.column_count(),
                alignment,
                table.range().start,
            )
        };
        // Only a top-level table has a block of its own; a table nested in a
        // quote keeps text editing but gets no floating controls yet.
        let block = frame
            .blocks
            .iter()
            .find(|block| block.origin == table_start)?;
        let top = (frame.padding_top + block.top - TOOLBAR_HEIGHT).max(0.0);
        let right = f32::from(frame.bounds.size.width) - frame.content_left - frame.content_width;
        let shell = Theme::current(cx).shell;

        let insert_row = icon_button("table-insert-row", Icon::Plus, tr("table.insert_row"))
            .inline_icon()
            .on_click(cx.listener(move |this, _, _, cx| {
                let _ = this.apply_table_op(TableOp::InsertRow { at: row + 1 }, cx);
            }));
        let delete_row = icon_button("table-delete-row", Icon::Minus, tr("table.delete_row"))
            .inline_icon()
            .disabled(row == 0)
            .on_click(cx.listener(move |this, _, _, cx| {
                let _ = this.apply_table_op(TableOp::DeleteRow { row }, cx);
            }));
        let insert_column =
            icon_button("table-insert-column", Icon::Plus, tr("table.insert_column"))
                .inline_icon()
                .on_click(cx.listener(move |this, _, _, cx| {
                    let _ = this.apply_table_op(TableOp::InsertColumn { at: column + 1 }, cx);
                }));
        let delete_column = icon_button(
            "table-delete-column",
            Icon::Minus,
            tr("table.delete_column"),
        )
        .inline_icon()
        .disabled(columns <= 1)
        .on_click(cx.listener(move |this, _, _, cx| {
            let _ = this.apply_table_op(TableOp::DeleteColumn { column }, cx);
        }));

        let owner = cx.weak_entity();
        let align = Button::new("table-align")
            .label(alignment_label(alignment))
            .tooltip(tr("table.alignment"))
            .ghost()
            .small()
            .dropdown_menu(move |_, _| {
                let mut menu = Menu::new();
                for (target, label) in [
                    (ColumnAlignment::None, tr("table.align_default")),
                    (ColumnAlignment::Left, tr("table.align_left")),
                    (ColumnAlignment::Center, tr("table.align_center")),
                    (ColumnAlignment::Right, tr("table.align_right")),
                ] {
                    let owner = owner.clone();
                    menu = menu.item(label, move |_, cx| {
                        let _ = owner.update(cx, |this, cx| {
                            let _ = this.apply_table_op(
                                TableOp::SetAlignment {
                                    column,
                                    alignment: target,
                                },
                                cx,
                            );
                        });
                    });
                }
                menu
            });

        Some(
            div()
                .id("table-tools")
                .absolute()
                .right(px(right.max(0.0) + shell.gap))
                .top(px(top))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(2.0))
                .px(px(4.0))
                .py(px(2.0))
                .rounded(px(shell.radius_md))
                .bg(shell.surface)
                .border_1()
                .border_color(shell.border)
                // A press on the controls must not move the caret out of the
                // table through the editor's own mouse-down handler.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(insert_row)
                .child(delete_row)
                .child(insert_column)
                .child(delete_column)
                .child(align)
                .into_any_element(),
        )
    }
}

fn alignment_label(alignment: ColumnAlignment) -> gpui::SharedString {
    tr(match alignment {
        ColumnAlignment::None => "table.align_default",
        ColumnAlignment::Left => "table.align_left",
        ColumnAlignment::Center => "table.align_center",
        ColumnAlignment::Right => "table.align_right",
    })
}
