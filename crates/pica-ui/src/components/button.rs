//! Push buttons, with or without an icon.

use std::rc::Rc;

use gpui::{App, ClickEvent, ElementId, IntoElement, RenderOnce, SharedString, Window};
use gpui_kit::component::button::{Button as ComponentButton, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _};

use super::Icon;

/// What a button does, which decides how loudly it is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ButtonKind {
    /// A neutral, outlined action. The default.
    #[default]
    Secondary,
    /// The one action a surface recommends, filled with the accent.
    Primary,
    /// An action that destroys or discards, filled with the danger colour.
    Danger,
    /// A borderless action in a dense toolbar or row.
    Ghost,
}

/// How tall a control is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ControlSize {
    /// Compact, for toolbars and rows.
    Small,
    /// The default for dialogs and forms.
    #[default]
    Medium,
}

type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// A push button. Give it a label, an icon, or both; an icon-only button
/// needs a [`Button::tooltip`], which also serves as its accessible name.
#[derive(IntoElement)]
pub struct Button {
    id: ElementId,
    label: Option<SharedString>,
    icon: Option<Icon>,
    kind: ButtonKind,
    size: ControlSize,
    disabled: bool,
    selected: bool,
    tooltip: Option<SharedString>,
    on_click: Option<ClickHandler>,
}

impl Button {
    /// A secondary, medium button without content.
    #[must_use]
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            label: None,
            icon: None,
            kind: ButtonKind::default(),
            size: ControlSize::default(),
            disabled: false,
            selected: false,
            tooltip: None,
            on_click: None,
        }
    }

    /// Sets the text.
    #[must_use]
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Sets the leading icon.
    #[must_use]
    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Sets the kind.
    #[must_use]
    pub fn kind(mut self, kind: ButtonKind) -> Self {
        self.kind = kind;
        self
    }

    /// Makes this the surface's primary action.
    #[must_use]
    pub fn primary(self) -> Self {
        self.kind(ButtonKind::Primary)
    }

    /// Makes this a destructive action.
    #[must_use]
    pub fn danger(self) -> Self {
        self.kind(ButtonKind::Danger)
    }

    /// Draws the button without a border or fill until hovered.
    #[must_use]
    pub fn ghost(self) -> Self {
        self.kind(ButtonKind::Ghost)
    }

    /// Sets the height.
    #[must_use]
    pub fn size(mut self, size: ControlSize) -> Self {
        self.size = size;
        self
    }

    /// Makes the button compact.
    #[must_use]
    pub fn small(self) -> Self {
        self.size(ControlSize::Small)
    }

    /// Greys the button out and ignores clicks.
    #[must_use]
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Draws the button pressed, for toggles.
    #[must_use]
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// Shows `text` on hover; for an icon-only button it is also the name
    /// assistive technology reads.
    #[must_use]
    pub fn tooltip(mut self, text: impl Into<SharedString>) -> Self {
        self.tooltip = Some(text.into());
        self
    }

    /// Runs `handler` on click.
    #[must_use]
    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Button {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let mut button = ComponentButton::new(self.id)
            .disabled(self.disabled)
            .selected(self.selected);
        button = match self.kind {
            ButtonKind::Secondary => button,
            ButtonKind::Primary => button.primary(),
            ButtonKind::Danger => button.danger(),
            ButtonKind::Ghost => button.ghost(),
        };
        if self.size == ControlSize::Small {
            button = button.small();
        }
        if let Some(icon) = self.icon {
            button = button.icon(icon.component());
        }
        if let Some(label) = self.label {
            button = button.label(label);
        } else if let Some(tooltip) = &self.tooltip {
            button = button.accessibility_label(tooltip.clone());
        }
        if let Some(tooltip) = self.tooltip {
            button = button.tooltip(tooltip);
        }
        if let Some(handler) = self.on_click {
            button = button.on_click(move |event, window, cx| handler(event, window, cx));
        }
        button
    }
}

/// A small, borderless, icon-only button. `tooltip` names it.
#[must_use]
pub fn icon_button(
    id: impl Into<ElementId>,
    icon: Icon,
    tooltip: impl Into<SharedString>,
) -> Button {
    Button::new(id).icon(icon).ghost().small().tooltip(tooltip)
}
