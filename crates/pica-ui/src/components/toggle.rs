//! Binary and one-of-few choices: [`Switch`], [`Checkbox`] and
//! [`SegmentedControl`].

use std::rc::Rc;

use gpui::{App, ElementId, IntoElement, RenderOnce, SharedString, Styled as _, Window};
use gpui_kit::component::button::{Button as ComponentButton, ButtonGroup};
use gpui_kit::component::checkbox::Checkbox as ComponentCheckbox;
use gpui_kit::component::switch::Switch as ComponentSwitch;
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _};

use super::ControlSize;
use crate::theme::Theme;

type ToggleHandler = Rc<dyn Fn(bool, &mut Window, &mut App)>;
type ChoiceHandler = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// An on/off switch. It is controlled: the owner keeps the value, writes the
/// requested one in [`Switch::on_change`] and re-renders.
#[derive(IntoElement)]
pub struct Switch {
    id: ElementId,
    checked: bool,
    label: Option<SharedString>,
    accessibility_label: Option<SharedString>,
    disabled: bool,
    on_change: Option<ToggleHandler>,
}

impl Switch {
    /// An unchecked switch without a label.
    #[must_use]
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            checked: false,
            label: None,
            accessibility_label: None,
            disabled: false,
            on_change: None,
        }
    }

    /// Sets the value drawn.
    #[must_use]
    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    /// Sets the text beside the switch, which is also its accessible name.
    #[must_use]
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Names a switch when the setting's visible title is outside the control.
    #[must_use]
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    /// Greys the switch out and ignores input.
    #[must_use]
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Runs `handler` with the requested value on click, Space or Enter.
    #[must_use]
    pub fn on_change(mut self, handler: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Switch {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let mut switch = ComponentSwitch::new(self.id)
            .checked(self.checked)
            .disabled(self.disabled);
        if let Some(label) = self.label {
            switch = switch.label(label);
        }
        if let Some(label) = self.accessibility_label {
            switch = switch.accessibility_label(label);
        }
        if let Some(handler) = self.on_change {
            switch = switch.on_change(move |checked, window, cx| handler(*checked, window, cx));
        }
        switch
    }
}

/// A checkbox, optionally drawn as mixed for a group that is partly checked.
/// It is controlled like [`Switch`]: activating it requests a value that the
/// owner writes.
#[derive(IntoElement)]
pub struct Checkbox {
    id: ElementId,
    checked: bool,
    mixed: bool,
    label: Option<SharedString>,
    tooltip: Option<SharedString>,
    disabled: bool,
    on_change: Option<ToggleHandler>,
}

impl Checkbox {
    /// An unchecked checkbox without a label.
    #[must_use]
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            checked: false,
            mixed: false,
            label: None,
            tooltip: None,
            disabled: false,
            on_change: None,
        }
    }

    /// Sets the value drawn.
    #[must_use]
    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    /// Draws a dash instead of a check: some of what the box stands for is
    /// checked and some is not.
    #[must_use]
    pub fn mixed(mut self, mixed: bool) -> Self {
        self.mixed = mixed;
        self
    }

    /// Sets the text beside the box, which is also its accessible name.
    #[must_use]
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Sets the tooltip.
    #[must_use]
    pub fn tooltip(mut self, tooltip: impl Into<SharedString>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }

    /// Greys the box out and ignores input.
    #[must_use]
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Runs `handler` with the requested value on click, Space or Enter.
    #[must_use]
    pub fn on_change(mut self, handler: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Checkbox {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let mut checkbox = ComponentCheckbox::new(self.id)
            .checked(self.checked)
            .indeterminate(self.mixed)
            .disabled(self.disabled);
        if let Some(label) = self.label {
            checkbox = checkbox.label(label);
        }
        if let Some(tooltip) = self.tooltip {
            checkbox = checkbox.tooltip(tooltip);
        }
        if let Some(handler) = self.on_change {
            checkbox = checkbox.on_change(move |checked, window, cx| handler(*checked, window, cx));
        }
        checkbox
    }
}

/// A row of mutually exclusive options, such as Light / Dark. It is
/// controlled like [`Switch`].
#[derive(IntoElement)]
pub struct SegmentedControl {
    id: ElementId,
    options: Vec<SharedString>,
    selected: usize,
    size: ControlSize,
    disabled: bool,
    on_change: Option<ChoiceHandler>,
}

impl SegmentedControl {
    /// A control with no options; the first added is selected.
    #[must_use]
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            options: Vec::new(),
            selected: 0,
            size: ControlSize::default(),
            disabled: false,
            on_change: None,
        }
    }

    /// Appends an option.
    #[must_use]
    pub fn option(mut self, label: impl Into<SharedString>) -> Self {
        self.options.push(label.into());
        self
    }

    /// Sets which option is drawn selected.
    #[must_use]
    pub fn selected(mut self, index: usize) -> Self {
        self.selected = index;
        self
    }

    /// Sets the height.
    #[must_use]
    pub fn size(mut self, size: ControlSize) -> Self {
        self.size = size;
        self
    }

    /// Greys the control out and ignores input.
    #[must_use]
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Runs `handler` with the index of the option chosen.
    #[must_use]
    pub fn on_change(mut self, handler: impl Fn(usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }

    /// The element id of the option at `index`, for tests and focus.
    #[must_use]
    pub fn option_id(index: usize) -> ElementId {
        ElementId::NamedInteger("segment".into(), index as u64)
    }
}

impl RenderOnce for SegmentedControl {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let selected = self.selected;
        let disabled = self.disabled;
        let disabled_text = Theme::current(cx).shell.text_muted;
        let mut group = ButtonGroup::new(self.id).disabled(disabled).children(
            self.options.into_iter().enumerate().map(|(index, label)| {
                let mut button = ComponentButton::new(Self::option_id(index))
                    .label(label)
                    .selected(index == selected)
                    .disabled(disabled);
                if disabled {
                    button = button.text_color(disabled_text);
                }
                button
            }),
        );
        if self.size == ControlSize::Small {
            group = group.small();
        }
        if let Some(handler) = self.on_change {
            group = group.on_click(move |clicked, window, cx| {
                if let Some(&index) = clicked.first() {
                    handler(index, window, cx);
                }
            });
        }
        group
    }
}
