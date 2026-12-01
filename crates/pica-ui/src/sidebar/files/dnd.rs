//! Drag-and-drop wiring of the tree: the dragged payload, its preview, drop
//! targets and expand-on-hover for collapsed folders.

use std::any::Any;
use std::time::Duration;

use gpui::{
    App, Context, DragMoveEvent, Entity, ExternalPaths, Hsla, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, Styled, Task, Window, div, px,
};
use pica_workspace::{EntryKind, WorkspacePath};

use super::FilesPanel;
use super::plan::plan_move;
use crate::components::Icon;
use crate::theme::Theme;

/// How long a dragged item must rest on a collapsed folder before it opens.
const HOVER_EXPAND_DELAY: Duration = Duration::from_millis(600);

/// The payload of an internal drag: one row of the tree. Editor panes accept
/// it as well, so it is visible to the whole crate.
#[derive(Clone, Debug)]
pub(crate) struct DraggedEntry {
    pub(crate) path: WorkspacePath,
    pub(crate) kind: EntryKind,
}

impl DraggedEntry {
    /// Whether a click on this row would open it in a tab, which is also what
    /// a drop on an editor pane does: every listed regular file.
    pub(crate) fn opens_in_tab(&self) -> bool {
        self.kind != EntryKind::Directory
    }
}

/// A collapsed folder under a drag, and the timer that will open it.
pub(super) struct HoverExpand {
    path: WorkspacePath,
    _timer: Task<()>,
}

/// The floating chip that follows the pointer: icon and name.
pub(super) struct DragPreview {
    icon: Icon,
    name: SharedString,
}

impl DragPreview {
    pub(super) fn new(icon: Icon, name: impl Into<SharedString>) -> Self {
        Self {
            icon,
            name: name.into(),
        }
    }
}

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = Theme::current(cx).shell;
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(shell.gap))
            .px(px(shell.panel_padding))
            .h(px(shell.row_height))
            .rounded(px(shell.radius_sm))
            .bg(shell.surface)
            .border_1()
            .border_color(shell.border)
            .text_size(px(shell.ui_font_size))
            .text_color(shell.text)
            .child(
                self.icon
                    .element()
                    .size(shell.inline_icon_size)
                    .color(shell.text_muted),
            )
            .child(self.name.clone())
    }
}

/// Makes `element` accept dropped tree rows and Finder files, moving or
/// copying them into `target` (`None` is the workspace root). `tint` marks the
/// element while a drop would be accepted.
pub(super) fn accepting_drops<E: InteractiveElement>(
    element: E,
    files: &Entity<FilesPanel>,
    target: Option<WorkspacePath>,
    tint: Hsla,
) -> E {
    let allowed = {
        let target = target.clone();
        move |dragged: &dyn Any, _: &mut Window, _: &mut App| {
            dragged
                .downcast_ref::<DraggedEntry>()
                .is_none_or(|entry| plan_move(&entry.path, target.as_ref()).is_ok())
        }
    };
    let moved = {
        let (files, target) = (files.clone(), target.clone());
        move |entry: &DraggedEntry, window: &mut Window, cx: &mut App| {
            files.update(cx, |this, cx| {
                this.move_entry(&entry.path, target.as_ref(), window, cx);
            });
        }
    };
    let imported = {
        let files = files.clone();
        move |paths: &ExternalPaths, window: &mut Window, cx: &mut App| {
            files.update(cx, |this, cx| {
                this.import_external(paths.paths(), target.as_ref(), window, cx);
            });
        }
    };
    element
        .can_drop(allowed)
        .drag_over::<DraggedEntry>(move |style, _, _, _| {
            style.bg(tint).border_1().border_color(tint)
        })
        .drag_over::<ExternalPaths>(move |style, _, _, _| {
            style.bg(tint).border_1().border_color(tint)
        })
        .on_drop::<DraggedEntry>(moved)
        .on_drop::<ExternalPaths>(imported)
}

/// Reports to the panel whether a drag of type `T` is over the folder row
/// `path`, so a collapsed folder can open after a short rest.
pub(super) fn watching_hover<E: InteractiveElement>(
    element: E,
    files: &Entity<FilesPanel>,
    path: &WorkspacePath,
) -> E {
    fn listener<T: 'static>(
        files: Entity<FilesPanel>,
        path: WorkspacePath,
    ) -> impl Fn(&DragMoveEvent<T>, &mut Window, &mut App) + 'static {
        move |event, _, cx| {
            let inside = event.bounds.contains(&event.event.position);
            let valid = event
                .dragged_item()
                .downcast_ref::<DraggedEntry>()
                .is_none_or(|entry| plan_move(&entry.path, Some(&path)).is_ok());
            files.update(cx, |this, cx| {
                let current = this.drag_destination.as_ref().map(|(p, valid)| (p, *valid));
                if inside && current != Some((&path, valid)) {
                    this.drag_destination = Some((path.clone(), valid));
                    cx.notify();
                } else if !inside && current.is_some_and(|(p, _)| p == &path) {
                    this.drag_destination = None;
                    cx.notify();
                }
                this.drag_hovering(&path, inside && valid && !this.tree.is_expanded(&path), cx);
            });
        }
    }
    element
        .on_drag_move::<DraggedEntry>(listener(files.clone(), path.clone()))
        .on_drag_move::<ExternalPaths>(listener(files.clone(), path.clone()))
}

impl FilesPanel {
    /// Notes that a drag moved over (`inside`) or off the collapsed folder
    /// `path`; resting on it for [`HOVER_EXPAND_DELAY`] expands it.
    fn drag_hovering(&mut self, path: &WorkspacePath, inside: bool, cx: &mut Context<Self>) {
        let current = self.hover_expand.as_ref().map(|hover| &hover.path);
        match (inside, current) {
            (true, Some(current)) if current == path => {}
            (true, _) => {
                let timer = cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(HOVER_EXPAND_DELAY).await;
                    this.update(cx, |this, cx| this.expand_hovered(cx)).ok();
                });
                self.hover_expand = Some(HoverExpand {
                    path: path.clone(),
                    _timer: timer,
                });
            }
            (false, Some(current)) if current == path => self.hover_expand = None,
            (false, _) => {}
        }
    }

    /// Opens the folder the drag rested on, if the drag is still going.
    fn expand_hovered(&mut self, cx: &mut Context<Self>) {
        let Some(hover) = self.hover_expand.take() else {
            return;
        };
        if cx.has_active_drag() && !self.tree.is_expanded(&hover.path) {
            self.tree.toggle(&hover.path, self.model.read(cx).session());
            cx.notify();
        }
    }
}
