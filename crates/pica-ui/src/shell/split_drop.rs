//! Dropping tree files and tabs on the body of an editor pane: tracking which
//! zone the pointer is in, drawing where the result will land, and handing the
//! drop to the pane operations.

use gpui::{
    App, Bounds, Context, DragMoveEvent, ExternalPaths, InteractiveElement, IntoElement, Pixels,
    Point, SharedString, Styled, div, px, relative,
};

use super::split_zones::{DropZone, tab_zone, zone_at};
use super::tab_bar::DraggedTab;
use super::{Open, WorkbenchView};
use crate::sidebar::DraggedEntry;
use crate::theme::ShellTheme;

/// The zone of one pane a drag is currently over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DropHint {
    pane_id: u64,
    zone: DropZone,
}

/// What is being dragged over a pane body.
enum Payload {
    /// A tree row; `opens` is whether it is a file a pane can show.
    File { opens: bool },
    /// A tab picked up in the pane at this index.
    Tab { from: usize },
}

/// Makes `element`, the body of the pane `pane_id`, accept tree files and
/// tabs. Finder files (`ExternalPaths`) are taken by a Markdown editor beneath
/// it first; otherwise the pane opens them as resources.
pub(super) fn accepting_pane_drops<E: InteractiveElement>(
    element: E,
    pane_id: u64,
    cx: &mut Context<WorkbenchView>,
) -> E {
    element
        .can_drop(|value, _, _| {
            value.downcast_ref::<DraggedEntry>().map_or_else(
                || value.is::<DraggedTab>() || value.is::<ExternalPaths>(),
                DraggedEntry::opens_in_tab,
            )
        })
        .on_drag_move(
            cx.listener(move |this, event: &DragMoveEvent<DraggedEntry>, _, cx| {
                let payload = Payload::File {
                    opens: event.drag(cx).opens_in_tab(),
                };
                this.hover_pane(pane_id, event.bounds, event.event.position, &payload, cx);
            }),
        )
        .on_drag_move(
            cx.listener(move |this, event: &DragMoveEvent<DraggedTab>, _, cx| {
                let payload = Payload::Tab {
                    from: event.drag(cx).pane,
                };
                this.hover_pane(pane_id, event.bounds, event.event.position, &payload, cx);
            }),
        )
        .on_drop(cx.listener(move |this, entry: &DraggedEntry, window, cx| {
            let Some((pane, zone)) = this.take_drop(pane_id) else {
                return;
            };
            this.open_dropped_file_on_body(
                &entry.path,
                pane,
                zone.unwrap_or(DropZone::Center),
                window,
                cx,
            );
        }))
        .on_drop(cx.listener(move |this, tab: &DraggedTab, window, cx| {
            if let Some((pane, Some(zone))) = this.take_drop(pane_id) {
                this.drop_tab_on_body(tab, pane, zone, window, cx);
            }
        }))
        .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
            if let Some(pane) = this.open.as_ref().and_then(|open| open.pane_index(pane_id)) {
                this.open_external_paths(paths.paths(), pane, window, cx);
            }
        }))
}

impl WorkbenchView {
    /// Records which zone of pane `pane_id` the pointer is in, or clears the
    /// record when it left the pane or the drop would do nothing.
    fn hover_pane(
        &mut self,
        pane_id: u64,
        bounds: Bounds<Pixels>,
        position: Point<Pixels>,
        payload: &Payload,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        let Some(index) = open.pane_index(pane_id) else {
            return;
        };
        let zone = bounds
            .contains(&position)
            .then(|| zone_at(bounds, position, open.can_split()))
            .and_then(|zone| match payload {
                Payload::File { opens } => opens.then_some(zone),
                Payload::Tab { from } => {
                    let alone = open
                        .panes
                        .get(*from)
                        .is_none_or(|pane| pane.all_tabs.tabs().len() <= 1);
                    tab_zone(zone, *from == index, alone)
                }
            });
        let hint = zone.map(|zone| DropHint { pane_id, zone });
        let ours = open.drop_hint.is_some_and(|hint| hint.pane_id == pane_id);
        if hint.is_some() && open.drop_hint != hint || hint.is_none() && ours {
            open.drop_hint = hint;
            cx.notify();
        }
    }

    /// Forgets a hover whose drag ended without a drop on the pane (released
    /// outside the window or over other chrome).
    pub(super) fn clear_stale_drop_hint(&mut self, cx: &App) {
        if let Some(open) = self.open.as_mut()
            && open.drop_hint.is_some()
            && !cx.has_active_drag()
        {
            open.drop_hint = None;
        }
    }

    /// Ends the hover and returns the pane's index and the zone the pointer
    /// was last in (`None` when a drop there would do nothing).
    fn take_drop(&mut self, pane_id: u64) -> Option<(usize, Option<DropZone>)> {
        let open = self.open.as_mut()?;
        let index = open.pane_index(pane_id)?;
        let hint = open.drop_hint.take();
        let zone = hint
            .filter(|hint| hint.pane_id == pane_id)
            .map(|hint| hint.zone);
        Some((index, zone))
    }
}

impl Open {
    /// The translucent area the drop over pane `pane_index` would occupy. It
    /// is only visible while a tree row or a tab is dragged over the pane's
    /// body group (see [`body_group`]), so a stale hint never shows for a
    /// Finder drag.
    pub(super) fn drop_highlight(
        &self,
        pane_index: usize,
        shell: &ShellTheme,
    ) -> Option<impl IntoElement + use<>> {
        let pane = self.panes.get(pane_index)?;
        let hint = self.drop_hint.filter(|hint| hint.pane_id == pane.id)?;
        let (start, width) = hint.zone.span();
        let group = body_group(pane.id);
        Some(
            div()
                .debug_selector(|| "pane-drop-highlight".to_owned())
                .absolute()
                .top(px(0.0))
                .bottom(px(0.0))
                .left(relative(start))
                .w(relative(width))
                .bg(shell.accent.opacity(0.16))
                .border_1()
                .border_color(shell.accent)
                .invisible()
                .group_drag_over::<DraggedEntry>(group.clone(), |style| style.visible())
                .group_drag_over::<DraggedTab>(group, |style| style.visible()),
        )
    }
}

/// The style group of the body of pane `pane_id`.
pub(super) fn body_group(pane_id: u64) -> SharedString {
    format!("pane-body-{pane_id}").into()
}
