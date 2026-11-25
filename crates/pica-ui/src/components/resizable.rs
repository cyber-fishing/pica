//! Resizable docks built on gpui-component.
//!
//! The library owns panel measurement, minimum sizes, pointer capture, drag
//! rendering and proportional container resizing. This facade only adds the
//! missing grouped-handle double-click notification; it does not implement a
//! second drag path.

use std::rc::Rc;

use gpui::{
    Along, AnyElement, App, Axis, Bounds, Element, ElementId, Entity, GlobalElementId,
    InspectorElementId, IntoElement, MouseButton, MouseDownEvent, Pixels, RenderOnce, Window, px,
};
use gpui_kit::component::{
    ResizablePanel, ResizablePanelGroup, h_resizable as library_h_resizable,
    v_resizable as library_v_resizable,
};

pub use gpui_kit::component::{ResizablePanelEvent, ResizableState, resizable_panel};

type DoubleClickHandler = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// A horizontal or vertical group of resizable panels.
#[derive(IntoElement)]
pub struct ResizableGroup {
    id: ElementId,
    group: ResizablePanelGroup,
    state: Option<Entity<ResizableState>>,
    axis: Axis,
    on_double_click: Option<DoubleClickHandler>,
}

impl ResizableGroup {
    fn new(id: impl Into<ElementId>, axis: Axis) -> Self {
        let id = id.into();
        let group = match axis {
            Axis::Horizontal => library_h_resizable(id.clone()),
            Axis::Vertical => library_v_resizable(id.clone()),
        };
        Self {
            id,
            group,
            state: None,
            axis,
            on_double_click: None,
        }
    }

    /// Uses a caller-owned state that survives across frames.
    #[must_use]
    pub fn with_state(mut self, state: &Entity<ResizableState>) -> Self {
        self.group = self.group.with_state(state);
        self.state = Some(state.clone());
        self
    }

    /// Adds a panel.
    #[must_use]
    pub fn child(mut self, panel: impl Into<ResizablePanel>) -> Self {
        self.group = self.group.child(panel);
        self
    }

    /// Adds panels in order.
    #[must_use]
    pub fn children<I>(mut self, panels: impl IntoIterator<Item = I>) -> Self
    where
        I: Into<ResizablePanel>,
    {
        self.group = self.group.children(panels);
        self
    }

    /// Sets the cross-axis size, matching the library builder.
    #[must_use]
    pub fn size(mut self, size: Pixels) -> Self {
        self.group = self.group.size(size);
        self
    }

    /// Runs after a drag finishes or is cancelled.
    #[must_use]
    pub fn on_resize(
        mut self,
        handler: impl Fn(&Entity<ResizableState>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.group = self.group.on_resize(handler);
        self
    }

    /// Runs with the panel before a grouped handle when that handle is
    /// double-clicked. The hit test is the same narrow seam as the library's
    /// handle; clicks inside panel content are ignored.
    #[must_use]
    pub fn on_double_click(
        mut self,
        handler: impl Fn(usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_double_click = Some(Rc::new(handler));
        self
    }
}

/// Creates a side-by-side resizable group.
#[must_use]
pub fn h_resizable(id: impl Into<ElementId>) -> ResizableGroup {
    ResizableGroup::new(id, Axis::Horizontal)
}

/// Creates a stacked resizable group.
#[must_use]
pub fn v_resizable(id: impl Into<ElementId>) -> ResizableGroup {
    ResizableGroup::new(id, Axis::Vertical)
}

impl RenderOnce for ResizableGroup {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = self.state.unwrap_or_else(|| {
            window.use_keyed_state(format!("{}-pica-state", self.id), cx, |_, _| {
                ResizableState::default()
            })
        });
        let group = self.group.with_state(&state);
        DoubleClickReset {
            child: group.into_any_element(),
            state,
            axis: self.axis,
            on_double_click: self.on_double_click,
        }
    }
}

struct DoubleClickReset {
    child: AnyElement,
    state: Entity<ResizableState>,
    axis: Axis,
    on_double_click: Option<DoubleClickHandler>,
}

impl Element for DoubleClickReset {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, Self::RequestLayoutState) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
        let Some(handler) = self.on_double_click.clone() else {
            return;
        };
        let state = self.state.clone();
        let axis = self.axis;
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if !phase.bubble()
                || event.button != MouseButton::Left
                || event.click_count != 2
                || !bounds.contains(&event.position)
            {
                return;
            }
            let position = event.position.along(axis);
            let origin = bounds.origin.along(axis);
            let sizes = state.read(cx).sizes();
            let Some(panel) = handle_at(sizes, position - origin) else {
                return;
            };
            handler(panel, window, cx);
        });
    }
}

/// Finds the visible panel before a seam at `position`, relative to the group.
fn handle_at(sizes: &[Pixels], position: Pixels) -> Option<usize> {
    let mut edge = px(0.0);
    for (index, size) in sizes.iter().copied().enumerate() {
        edge += size;
        if index + 1 == sizes.len() || size == px(0.0) {
            continue;
        }
        if !sizes[index + 1..].iter().any(|size| *size != px(0.0)) {
            continue;
        }
        if (position - edge).abs() <= px(5.0) {
            return Some(index);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn double_click_hit_testing_uses_only_visible_seams() {
        let sizes = [px(260.0), px(500.0)];
        assert_eq!(handle_at(&sizes, px(255.0)), Some(0));
        assert_eq!(handle_at(&sizes, px(265.0)), Some(0));
        assert_eq!(handle_at(&sizes, px(250.0)), None);
        assert_eq!(handle_at(&sizes, px(300.0)), None);

        let collapsed_middle = [px(260.0), px(0.0), px(500.0)];
        assert_eq!(handle_at(&collapsed_middle, px(260.0)), Some(0));
        assert_eq!(handle_at(&[px(0.0), px(500.0)], px(0.0)), None);
    }
}
