//! Live table actions use the painted grid for anchoring and previews.

use gpui::{
    AnyElement, App, AvailableSpace, Context, Entity, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, ParentElement, ScrollHandle, Styled, Window, canvas,
    div, px,
};
use pica_buffer::{BufferOffset, Revision, SelectionSet};
use pica_editor::{ColumnAlignment, ProjectionPolicy, TableOp, TableView};

use super::EditorView;
use crate::canvas::{BlockOffset, Grid, PreparedFrame, Rect};
use crate::components::{Button, Icon, PreviewMenuItem, preview_menu, test_target};
use crate::i18n::tr;
use crate::theme::Theme;

const MENU_WIDTH: f32 = 264.0;
const MENU_HEIGHT: f32 = 366.0;
const INSERT_MARK: f32 = 3.0;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Target {
    revision: Revision,
    head: BufferOffset,
    start: BufferOffset,
    row: usize,
    column: usize,
    columns: usize,
    alignment: ColumnAlignment,
}

pub(super) struct TableMenu {
    target: Target,
    anchor: MenuAnchor,
    active: Option<usize>,
    scroll: ScrollHandle,
}

enum MenuAnchor {
    Table,
    Cell,
}

struct Choice {
    item: PreviewMenuItem,
    operation: TableOp,
}

impl Choice {
    fn new(label: &'static str, operation: TableOp) -> Self {
        Self {
            item: PreviewMenuItem {
                label: tr(label),
                heading: None,
                enabled: true,
                checked: false,
            },
            operation,
        }
    }

    fn heading(mut self, label: &'static str) -> Self {
        self.item.heading = Some(tr(label));
        self
    }

    fn enabled(mut self, enabled: bool) -> Self {
        self.item.enabled = enabled;
        self
    }
}

impl Target {
    fn choices(self) -> [Choice; 10] {
        let Self {
            row,
            column,
            columns,
            alignment,
            ..
        } = self;
        let valid_column = column < columns;
        let align = |target, label| {
            let mut choice = Choice::new(
                label,
                TableOp::SetAlignment {
                    column,
                    alignment: target,
                },
            )
            .enabled(valid_column);
            choice.item.checked = target == alignment;
            choice
        };
        [
            Choice::new(
                if row == 0 {
                    "table.insert_row_above_header_disabled"
                } else {
                    "table.insert_row_above"
                },
                TableOp::InsertRow { at: row },
            )
            .heading("table.rows")
            .enabled(row != 0),
            Choice::new("table.insert_row", TableOp::InsertRow { at: row + 1 }),
            Choice::new(
                if row == 0 {
                    "table.delete_row_header_disabled"
                } else {
                    "table.delete_row"
                },
                TableOp::DeleteRow { row },
            )
            .enabled(row != 0),
            Choice::new(
                "table.insert_column_left",
                TableOp::InsertColumn { at: column },
            )
            .heading("table.columns")
            .enabled(valid_column),
            Choice::new(
                "table.insert_column",
                TableOp::InsertColumn { at: column + 1 },
            )
            .enabled(valid_column),
            Choice::new(
                if columns <= 1 {
                    "table.delete_column_last_disabled"
                } else {
                    "table.delete_column"
                },
                TableOp::DeleteColumn { column },
            )
            .enabled(valid_column && columns > 1),
            align(ColumnAlignment::None, "table.align_default").heading("table.alignment"),
            align(ColumnAlignment::Left, "table.align_left"),
            align(ColumnAlignment::Center, "table.align_center"),
            align(ColumnAlignment::Right, "table.align_right"),
        ]
    }
}

struct Geometry<'a> {
    grid: &'a Grid,
    bounds: Rect,
    dx: f32,
    dy: f32,
}

impl<'a> Geometry<'a> {
    fn in_frame(frame: &'a PreparedFrame, start: BufferOffset) -> Option<Self> {
        let block = frame.blocks.iter().find(|block| {
            let end = block.layout.range.end.absolute(block.origin);
            (block.origin..end).contains(&start)
        })?;
        let grid = block
            .layout
            .leaf_for(BlockOffset::relative(block.origin, start))?
            .grid
            .as_ref()?;
        let dx = frame.content_left;
        let dy = frame.padding_top + block.top;
        Some(Self {
            grid,
            bounds: grid.bounds()?.translated(dx, dy),
            dx,
            dy,
        })
    }

    fn preview(&self, operation: &TableOp) -> Option<Rect> {
        let column = |at| self.grid.column_edges.get(at).map(|edge| edge + self.dx);
        let row = |at| self.grid.row_edges.get(at).map(|edge| edge + self.dy);
        let bounds = self.bounds;
        Some(match *operation {
            TableOp::InsertRow { at } => Rect {
                y: row(at)? - INSERT_MARK / 2.0,
                h: INSERT_MARK,
                ..bounds
            },
            TableOp::InsertColumn { at } => Rect {
                x: column(at)? - INSERT_MARK / 2.0,
                w: INSERT_MARK,
                ..bounds
            },
            TableOp::DeleteRow { row: at } => Rect {
                y: row(at)?,
                h: row(at + 1)? - row(at)?,
                ..bounds
            },
            TableOp::DeleteColumn { column: at } | TableOp::SetAlignment { column: at, .. } => {
                Rect {
                    x: column(at)?,
                    w: column(at + 1)? - column(at)?,
                    ..bounds
                }
            }
            TableOp::SetCell { .. } => return None,
        })
    }

    fn reference_cell(&self, target: Target) -> Option<Rect> {
        let x = *self.grid.column_edges.get(target.column)?;
        let y = *self.grid.row_edges.get(target.row)?;
        Some(Rect {
            x: x + self.dx,
            y: y + self.dy,
            w: self.grid.column_edges.get(target.column + 1)? - x,
            h: self.grid.row_edges.get(target.row + 1)? - y,
        })
    }

    fn visible_row(&self, frame: &PreparedFrame, target: Target) -> Option<Rect> {
        let y = *self.grid.row_edges.get(target.row)? + self.dy;
        let h = *self.grid.row_edges.get(target.row + 1)? + self.dy - y;
        let center = y + h / 2.0;
        (0.0..f32::from(frame.bounds.size.height))
            .contains(&center)
            .then_some(Rect {
                y,
                h,
                ..self.bounds
            })
    }

    fn beside(table: Rect, pane_width: f32, width: f32, gap: f32) -> Option<f32> {
        let left = table.x - gap - width;
        let right = table.x + table.w + gap;
        if left >= gap {
            Some(left)
        } else if right + width + gap <= pane_width {
            Some(right)
        } else {
            None
        }
    }

    fn trigger_bounds(&self, frame: &PreparedFrame, shell: crate::ShellTheme) -> Option<Rect> {
        let size = shell.inline_hit_target;
        let gap = shell.space_xs;
        let table = self.bounds;
        let y = table.y;
        if y < 0.0 || y + size > f32::from(frame.bounds.size.height) {
            return None;
        }
        let pane_width = f32::from(frame.bounds.size.width);
        let x = match Self::beside(table, pane_width, MENU_WIDTH, shell.space_sm) {
            Some(menu_x) if menu_x < table.x => table.x - gap - size,
            Some(_) => table.x + table.w + gap,
            None => Self::beside(table, pane_width, size, gap)?,
        };
        Some(Rect {
            x,
            y,
            w: size,
            h: size,
        })
    }

    fn menu_bounds(
        &self,
        frame: &PreparedFrame,
        anchor: Rect,
        cell: Option<Rect>,
        gap: f32,
    ) -> Rect {
        let pane_width = f32::from(frame.bounds.size.width);
        let pane_height = f32::from(frame.bounds.size.height);
        let width = MENU_WIDTH.min((pane_width - 2.0 * gap).max(1.0));
        let height = MENU_HEIGHT.min((pane_height - 2.0 * gap).max(1.0));
        let max_x = (pane_width - width - gap).max(gap);
        let max_y = (pane_height - height - gap).max(gap);
        let alongside = anchor.y.clamp(gap, max_y);
        if let Some(x) = Self::beside(self.bounds, pane_width, width, gap) {
            return Rect {
                x,
                y: alongside,
                w: width,
                h: height,
            };
        }
        let cell = cell.unwrap_or(anchor);
        let top = anchor.y.min(cell.y);
        let bottom = (anchor.y + anchor.h).max(cell.y + cell.h);
        let above = top - 2.0 * gap;
        let below = pane_height - bottom - 2.0 * gap;
        let room = above.max(below);
        if room >= 96.0 {
            let height = height.min(room);
            let y = if above >= below {
                top - gap - height
            } else {
                bottom + gap
            };
            return Rect {
                x: self.bounds.x.clamp(gap, max_x),
                y,
                w: width,
                h: height,
            };
        }
        let x = if cell.x + cell.w / 2.0 < pane_width / 2.0 {
            max_x
        } else {
            gap
        };
        Rect {
            x,
            y: alongside,
            w: width,
            h: height,
        }
    }
}

pub(super) const TABLE_ACTION: crate::action_registry::ActionDescriptor = {
    use crate::action_registry::{
        ActionDescriptor, ActionFactory, DefaultBinding, MARKDOWN_TARGET, UnavailablePolicy,
    };
    ActionDescriptor {
        id: "editor.table_operations",
        title_key: "table.actions",
        accessibility_key: "table.actions",
        icon: crate::components::Icon::Ellipsis,
        default_binding: Some(DefaultBinding {
            mac: "shift-f10",
            other: "shift-f10",
            context: Some(super::actions::KEY_CONTEXT),
        }),
        target: MARKDOWN_TARGET,
        unavailable: UnavailablePolicy::Disable,
        unavailable_key: None,
        menu: false,
        command_palette: false,
        rebindable: false,
        action: ActionFactory::of::<super::actions::OpenTableMenu>(),
    }
};

pub(crate) const PLUGIN: crate::official_plugins::OfficialPlugin =
    crate::official_plugins::OfficialPlugin {
        id: "table_operations",
        title_key: "settings.plugin_table_operations",
        description_key: "settings.plugin_table_operations_description",
        category: crate::official_plugins::PluginCategory::Writing,
        use_hint_key: "settings.plugin_table_operations_use",
        contributions: &[
            crate::official_plugins::Contribution::Command(TABLE_ACTION),
            crate::official_plugins::Contribution::EditorActions(|root, cx| {
                root.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(EditorView::table_context_menu),
                )
                .on_action(cx.listener(
                    |view, _: &super::actions::OpenTableMenu, window, cx| {
                        view.open_table_menu(window, cx);
                    },
                ))
            }),
        ],
    };

impl EditorView {
    fn table_target(&self, cx: &App) -> Option<Target> {
        if !PLUGIN.enabled(cx) {
            return None;
        }
        let document = self.model.read(cx).document(self.doc)?;
        let pane = document.pane(self.pane)?;
        if pane.projection() != ProjectionPolicy::LiveWysiwyg {
            return None;
        }
        let selection = pane.selections().primary();
        if selection.anchor != selection.head {
            return None;
        }
        let head = selection.head;
        let table = TableView::at(document.syntax(), head)?;
        let (row, column) = table.cell_at(head)?;
        Some(Target {
            revision: document.revision(),
            start: table.range().start,
            head,
            row,
            column,
            columns: table.column_count(),
            alignment: table.alignments().get(column).copied().unwrap_or_default(),
        })
    }

    pub(super) fn open_table_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.marked_range(cx).is_some() {
            return;
        }
        let Some(target) = self.table_target(cx) else {
            return;
        };
        let shell = Theme::current(cx).shell;
        let Some(anchor) = self.prepared.as_ref().and_then(|frame| {
            let geometry = Geometry::in_frame(frame, target.start)?;
            if geometry.trigger_bounds(frame, shell).is_some() {
                Some(MenuAnchor::Table)
            } else {
                geometry
                    .visible_row(frame, target)
                    .map(|_| MenuAnchor::Cell)
            }
        }) else {
            return;
        };
        self.table_menu = Some(TableMenu {
            target,
            anchor,
            active: None,
            scroll: ScrollHandle::new(),
        });
        self.table_menu_focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn table_context_menu(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !PLUGIN.enabled(cx) {
            return;
        }
        let Some((block, x, y)) = self.block_at(event.position) else {
            return;
        };
        let Some(grid) = block
            .layout
            .leaf_at_y(y)
            .and_then(|leaf| leaf.grid.as_ref())
        else {
            return;
        };
        let Some(rect) = grid.bounds() else {
            return;
        };
        if !(rect.x..rect.x + rect.w).contains(&x)
            || !(rect.y..rect.y + rect.h).contains(&y)
            || self.marked_range(cx).is_some()
        {
            return;
        }
        let head = grid.offset_at(x, y).absolute(block.origin);
        self.set_selections(SelectionSet::caret(head), cx);
        self.open_table_menu(window, cx);
        cx.stop_propagation();
    }

    fn close_table_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.table_menu.take().is_some() {
            if self.table_menu_focus.is_focused(window) {
                self.focus_handle.focus(window, cx);
            }
            cx.notify();
        }
    }

    fn hover_table_choice(
        &mut self,
        index: usize,
        over: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = &mut self.table_menu else {
            return;
        };
        if over {
            menu.active = Some(index);
        } else if menu.active == Some(index) && !window.last_input_was_keyboard() {
            menu.active = None;
        } else {
            return;
        }
        cx.notify();
    }

    fn commit_table_choice(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.table_menu.as_ref().map(|menu| menu.target) else {
            return;
        };
        self.close_table_menu(window, cx);
        if self.table_target(cx) == Some(target)
            && let Some(choice) = target.choices().into_iter().nth(index)
            && choice.item.enabled
        {
            let _ = self.apply_table_op(choice.operation, cx);
        }
    }

    fn table_menu_keys(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = &mut self.table_menu else {
            return;
        };
        match event.keystroke.key.as_str() {
            "escape" => self.close_table_menu(window, cx),
            "enter" | "space" => {
                if let Some(index) = menu.active {
                    self.commit_table_choice(index, window, cx);
                }
            }
            key @ ("down" | "up" | "home" | "end" | "tab") => {
                let choices = menu.target.choices();
                let available = || {
                    choices
                        .iter()
                        .enumerate()
                        .filter(|(_, choice)| choice.item.enabled)
                };
                let before = menu.active.unwrap_or(usize::MAX);
                let backwards = key == "up" || key == "tab" && event.keystroke.modifiers.shift;
                let next = if key == "home" {
                    available().next()
                } else if key == "end" {
                    available().next_back()
                } else if backwards {
                    available()
                        .rev()
                        .find(|(i, _)| *i < before)
                        .or_else(|| available().next_back())
                } else {
                    available()
                        .find(|(i, _)| *i > before)
                        .or_else(|| available().next())
                };
                if let Some((index, _)) = next {
                    menu.active = Some(index);
                    let headings = choices
                        .iter()
                        .take(index + 1)
                        .filter(|choice| choice.item.heading.is_some())
                        .count();
                    menu.scroll.scroll_to_item(index + headings);
                    cx.notify();
                }
            }
            _ => {}
        }
        cx.stop_propagation();
        window.prevent_default();
    }

    /// Laid out after the document canvas has prepared this frame's grid.
    /// Its sibling key scope keeps editing shortcuts out of the focused menu.
    pub(super) fn table_overlay(view: Entity<Self>) -> impl IntoElement {
        canvas(
            move |bounds, window, cx| {
                let island = view.update(cx, |view, cx| view.table_island(window, cx))?;
                let mut layer = div().size_full().child(island).into_any_element();
                layer.prepaint_as_root(
                    bounds.origin,
                    bounds.size.map(AvailableSpace::Definite),
                    window,
                    cx,
                );
                Some(layer)
            },
            |_, layer, window, cx| {
                if let Some(mut layer) = layer {
                    layer.paint(window, cx);
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    fn table_island(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let current =
            if self.focus_handle.is_focused(window) || self.table_menu_focus.is_focused(window) {
                self.table_target(cx)
            } else {
                None
            };
        if self
            .table_menu
            .as_ref()
            .is_some_and(|menu| Some(menu.target) != current)
        {
            self.close_table_menu(window, cx);
        }
        let Some((frame, geometry)) = current.and_then(|target| {
            let frame = self.prepared.as_ref()?;
            let geometry = Geometry::in_frame(frame, target.start)?;
            Some((frame, geometry))
        }) else {
            self.close_table_menu(window, cx);
            return None;
        };
        let shell = Theme::current(cx).shell;
        let bounds = geometry.bounds;
        let trigger_anchor = geometry.trigger_bounds(frame, shell);
        let Some(menu) = &self.table_menu else {
            let anchor = trigger_anchor?;
            let trigger = rect_element(anchor)
                .block_mouse_except_scroll()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    Button::new("table-actions")
                        .icon(Icon::Ellipsis)
                        .tooltip(tr("table.current_scope"))
                        .accessibility_label(tr("table.actions"))
                        .inline_icon()
                        .on_click(
                            cx.listener(|this, _, window, cx| this.open_table_menu(window, cx)),
                        ),
                );
            return Some(trigger.into_any_element());
        };
        let menu_anchor = match menu.anchor {
            MenuAnchor::Table => trigger_anchor,
            MenuAnchor::Cell => geometry.visible_row(frame, menu.target),
        };
        let Some(menu_anchor) = menu_anchor else {
            self.close_table_menu(window, cx);
            return None;
        };

        let choices = menu.target.choices();
        let preview = menu
            .active
            .and_then(|index| choices.get(index))
            .and_then(|choice| {
                let operation = &choice.operation;
                let bounds = geometry.preview(operation)?;
                let color = match operation {
                    TableOp::DeleteRow { .. } | TableOp::DeleteColumn { .. } => {
                        shell.danger.opacity(0.25)
                    }
                    TableOp::SetAlignment { .. } => shell.accent.opacity(0.24),
                    _ => shell.accent,
                };
                Some(test_target(
                    rect_element(bounds).id("table-operation-preview").bg(color),
                ))
            });
        let cell = geometry.reference_cell(menu.target);
        let decoration = div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .children(preview)
            .children(cell.map(|cell| {
                test_target(
                    rect_element(cell)
                        .id("table-reference-cell")
                        .border_1()
                        .border_color(shell.accent.opacity(0.75)),
                )
            }))
            .child(test_target(
                rect_element(bounds)
                    .id("table-object-outline")
                    .border_1()
                    .border_color(shell.accent),
            ));
        let panel = geometry.menu_bounds(frame, menu_anchor, cell, shell.space_sm);
        let popup = preview_menu(
            tr("table.actions"),
            choices.into_iter().map(|choice| choice.item),
            menu.active,
            &menu.scroll,
            {
                let owner = cx.weak_entity();
                move |index, over, window, cx| {
                    let _ = owner.update(cx, |this, cx| {
                        this.hover_table_choice(index, over, window, cx)
                    });
                }
            },
            {
                let owner = cx.weak_entity();
                move |index, window, cx| {
                    let _ =
                        owner.update(cx, |this, cx| this.commit_table_choice(index, window, cx));
                }
            },
            cx,
        )
        .absolute()
        .left(px(panel.x))
        .top(px(panel.y))
        .w(px(panel.w))
        .max_h(px(panel.h))
        .track_focus(&self.table_menu_focus)
        .on_key_down(cx.listener(Self::table_menu_keys))
        .on_mouse_down_out(cx.listener(|this, _, window, cx| this.close_table_menu(window, cx)));
        Some(
            div()
                .size_full()
                .child(decoration)
                .child(test_target(popup))
                .into_any_element(),
        )
    }
}

fn rect_element(bounds: Rect) -> gpui::Div {
    div()
        .absolute()
        .left(px(bounds.x))
        .top(px(bounds.y))
        .w(px(bounds.w))
        .h(px(bounds.h))
}
