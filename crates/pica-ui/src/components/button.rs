//! Push buttons, with or without an icon.

use std::rc::Rc;

use gpui::{
    App, ClickEvent, ElementId, FocusHandle, IntoElement, RenderOnce, SharedString, Styled as _,
    Window,
};
use gpui_kit::component::button::{Button as ComponentButton, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _};

use crate::theme::Theme;

use super::{Icon, Menu};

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
type MenuHandler = Rc<dyn Fn(&mut Window, &mut App) -> Menu>;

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
    toggled: Option<bool>,
    tooltip: Option<SharedString>,
    accessibility_label: Option<SharedString>,
    on_click: Option<ClickHandler>,
    menu: Option<MenuHandler>,
    flex_fill: bool,
    focus_handle: Option<FocusHandle>,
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
            toggled: None,
            tooltip: None,
            accessibility_label: None,
            on_click: None,
            menu: None,
            flex_fill: false,
            focus_handle: None,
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

    /// Exposes the pressed state of a toggle to assistive technology. Use
    /// [`Button::selected`] as well to paint the same state.
    #[must_use]
    pub fn toggled(mut self, toggled: bool) -> Self {
        self.toggled = Some(toggled);
        self
    }

    /// Shows `text` on hover; for an icon-only button it is also the name
    /// assistive technology reads.
    #[must_use]
    pub fn tooltip(mut self, text: impl Into<SharedString>) -> Self {
        self.tooltip = Some(text.into());
        self
    }

    /// Overrides the accessible name when a visible count or short label is
    /// not enough to describe the action.
    #[must_use]
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    /// Opens a menu built from Pica's facade entries. The builder runs each
    /// time the menu opens, so labels and enabled state stay current.
    #[must_use]
    pub fn dropdown_menu(
        mut self,
        build: impl Fn(&mut Window, &mut App) -> Menu + 'static,
    ) -> Self {
        self.menu = Some(Rc::new(build));
        self
    }

    /// Lets the button share the remaining row width and truncate its label.
    #[must_use]
    pub fn flex_fill(mut self) -> Self {
        self.flex_fill = true;
        self
    }

    /// Uses a caller-owned focus handle so a keyboard command can focus and
    /// later restore this exact native button.
    #[must_use]
    pub fn track_focus(mut self, focus_handle: &FocusHandle) -> Self {
        self.focus_handle = Some(focus_handle.clone());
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
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let mut button = ComponentButton::new(self.id)
            .disabled(self.disabled)
            .selected(self.selected);
        if self.flex_fill {
            button = button.flex_1().min_w_0();
        }
        if let Some(focus_handle) = self.focus_handle {
            button = button.track_focus(&focus_handle);
        }
        if let Some(toggled) = self.toggled {
            button = button.toggled(toggled);
        }
        button = match self.kind {
            ButtonKind::Secondary => button,
            ButtonKind::Primary => button.primary(),
            ButtonKind::Danger => button.danger(),
            ButtonKind::Ghost => button.ghost(),
        };
        if self.disabled {
            // The library derives disabled labels at 50% opacity. Inactive
            // controls still carry information, so preserve the readable
            // token and let the disabled background/cursor convey the state.
            button = button.text_color(Theme::current(cx).shell.text_muted);
        }
        if self.size == ControlSize::Small {
            button = button.small();
        }
        if let Some(icon) = self.icon {
            button = button.icon(icon.component());
        }
        if let Some(label) = self.label {
            button = button.label(label);
        }
        if let Some(tooltip) = &self.tooltip {
            button = button.accessibility_label(tooltip.clone());
        }
        if let Some(label) = self.accessibility_label {
            button = button.accessibility_label(label);
        }
        if let Some(tooltip) = self.tooltip {
            button = button.tooltip(tooltip);
        }
        if let Some(handler) = self.on_click {
            button = button.on_click(move |event, window, cx| handler(event, window, cx));
        }
        if let Some(build) = self.menu {
            button
                .dropdown_menu(move |mut popup, window, cx| {
                    for entry in build(window, cx).entries {
                        popup = match entry {
                            super::menu::Entry::Separator => popup.separator(),
                            super::menu::Entry::Item {
                                label,
                                icon,
                                disabled,
                                handler,
                            } => {
                                let mut item = PopupMenuItem::new(label)
                                    .disabled(disabled)
                                    .on_click(move |_, window, cx| handler(window, cx));
                                if let Some(icon) = icon {
                                    item = item.icon(icon.component());
                                }
                                popup.item(item)
                            }
                        };
                    }
                    popup
                })
                .into_any_element()
        } else {
            button.into_any_element()
        }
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
