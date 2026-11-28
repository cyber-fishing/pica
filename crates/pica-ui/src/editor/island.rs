//! The table island: a small floating toolbar for the table holding the
//! primary caret. It is mounted only while that table is visible, and every
//! button is one CST-backed [`TableOp`] committed as a single undo step.

use gpui::{
    AnyElement, App, Context, InteractiveElement, IntoElement, MouseButton, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, WeakEntity, Window, div, px,
};
use pica_editor::{ColumnAlignment, TableOp};

use super::EditorView;
use crate::components::{Button, Icon, Menu, icon_button, test_target};
use crate::i18n::{text, tr};
use crate::theme::Theme;

/// Height the toolbar occupies above the table, in logical pixels.
const TOOLBAR_HEIGHT: f32 = 30.0;
/// Below this content width, full action names live in a menu instead of
/// squeezing two indistinguishable pairs of icons into the table.
const COMPACT_TOOLBAR_WIDTH: f32 = 520.0;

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
        let compact = frame.content_width < COMPACT_TOOLBAR_WIDTH;
        let top = (frame.padding_top + block.top - TOOLBAR_HEIGHT).max(0.0);
        let right = f32::from(frame.bounds.size.width) - frame.content_left - frame.content_width;
        let shell = Theme::current(cx).shell;
        let owner = cx.weak_entity();

        let tools = div()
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
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

        let tools = if compact {
            let owner = owner.clone();
            tools.child(
                Button::new("table-actions")
                    .label(tr("table.actions"))
                    .tooltip(tr("table.current_scope"))
                    .accessibility_label(tr("table.actions"))
                    .ghost()
                    .small()
                    .dropdown_menu(move |_, _| {
                        compact_table_menu(&owner, row, column, columns, alignment)
                    }),
            )
        } else {
            let insert_row = icon_button("table-insert-row", Icon::Plus, tr("table.insert_row"))
                .inline_icon()
                .on_click(cx.listener(move |this, _, _, cx| {
                    let _ = this.apply_table_op(TableOp::InsertRow { at: row + 1 }, cx);
                }));
            let delete_row =
                icon_button("table-delete-row", Icon::Minus, delete_row_name(row == 0))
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
                delete_column_name(columns <= 1),
            )
            .inline_icon()
            .disabled(columns <= 1)
            .on_click(cx.listener(move |this, _, _, cx| {
                let _ = this.apply_table_op(TableOp::DeleteColumn { column }, cx);
            }));

            let align_owner = owner.clone();
            let align = Button::new("table-align")
                .label(alignment_label(alignment))
                .tooltip(tr("table.alignment_current"))
                .accessibility_label(alignment_accessibility_label(alignment))
                .ghost()
                .small()
                .dropdown_menu(move |_, _| alignment_menu(&align_owner, column, alignment));

            tools
                .child(group_label("table-row-label", tr("table.rows"), cx))
                .child(insert_row)
                .child(delete_row)
                .child(group_label("table-column-label", tr("table.columns"), cx))
                .child(insert_column)
                .child(delete_column)
                .child(group_label(
                    "table-alignment-label",
                    tr("table.alignment"),
                    cx,
                ))
                .child(align)
        };
        Some(tools.into_any_element())
    }
}

fn group_label(id: &'static str, label: SharedString, cx: &App) -> impl IntoElement {
    let shell = Theme::current(cx).shell;
    test_target(
        div()
            .id(id)
            .role(gpui::Role::Label)
            .aria_label(label.clone())
            .flex_none()
            .px(px(2.0))
            .text_size(px(shell.ui_font_size_small))
            .text_color(shell.text_muted)
            .child(label),
    )
}

fn delete_row_name(header: bool) -> SharedString {
    tr(if header {
        "table.delete_row_header_disabled"
    } else {
        "table.delete_row"
    })
}

fn delete_column_name(last: bool) -> SharedString {
    tr(if last {
        "table.delete_column_last_disabled"
    } else {
        "table.delete_column"
    })
}

fn operation_handler(
    owner: &WeakEntity<EditorView>,
    operation: TableOp,
) -> impl Fn(&mut Window, &mut App) + 'static {
    let owner = owner.clone();
    move |_, cx| {
        let operation = operation.clone();
        let _ = owner.update(cx, |this, cx| {
            let _ = this.apply_table_op(operation, cx);
        });
    }
}

fn compact_table_menu(
    owner: &WeakEntity<EditorView>,
    row: usize,
    column: usize,
    columns: usize,
    alignment: ColumnAlignment,
) -> Menu {
    let mut menu = Menu::new().item(
        tr("table.insert_row"),
        operation_handler(owner, TableOp::InsertRow { at: row + 1 }),
    );
    menu = if row == 0 {
        menu.disabled_item(delete_row_name(true))
    } else {
        menu.item(
            tr("table.delete_row"),
            operation_handler(owner, TableOp::DeleteRow { row }),
        )
    };
    menu = menu.separator().item(
        tr("table.insert_column"),
        operation_handler(owner, TableOp::InsertColumn { at: column + 1 }),
    );
    menu = if columns <= 1 {
        menu.disabled_item(delete_column_name(true))
    } else {
        menu.item(
            tr("table.delete_column"),
            operation_handler(owner, TableOp::DeleteColumn { column }),
        )
    };
    menu = menu
        .separator()
        .disabled_item(tr("table.alignment_current"));
    for (target, label) in [
        (ColumnAlignment::None, tr("table.align_default")),
        (ColumnAlignment::Left, tr("table.align_left")),
        (ColumnAlignment::Center, tr("table.align_center")),
        (ColumnAlignment::Right, tr("table.align_right")),
    ] {
        let operation = TableOp::SetAlignment {
            column,
            alignment: target,
        };
        menu = if target == alignment {
            menu.item_with_icon(Icon::Check, label, operation_handler(owner, operation))
        } else {
            menu.item(label, operation_handler(owner, operation))
        };
    }
    menu
}

fn alignment_menu(owner: &WeakEntity<EditorView>, column: usize, current: ColumnAlignment) -> Menu {
    let mut menu = Menu::new();
    for (target, label) in [
        (ColumnAlignment::None, tr("table.align_default")),
        (ColumnAlignment::Left, tr("table.align_left")),
        (ColumnAlignment::Center, tr("table.align_center")),
        (ColumnAlignment::Right, tr("table.align_right")),
    ] {
        let operation = TableOp::SetAlignment {
            column,
            alignment: target,
        };
        menu = if target == current {
            menu.item_with_icon(Icon::Check, label, operation_handler(owner, operation))
        } else {
            menu.item(label, operation_handler(owner, operation))
        };
    }
    menu
}

fn alignment_label(alignment: ColumnAlignment) -> SharedString {
    tr(match alignment {
        ColumnAlignment::None => "table.align_default",
        ColumnAlignment::Left => "table.align_left",
        ColumnAlignment::Center => "table.align_center",
        ColumnAlignment::Right => "table.align_right",
    })
}

fn alignment_accessibility_label(alignment: ColumnAlignment) -> SharedString {
    let value = alignment_label(alignment).to_string();
    text(
        "table.alignment_accessibility",
        &[("alignment".to_owned(), value.clone())],
        &format!("Current column alignment: {value}"),
    )
}
