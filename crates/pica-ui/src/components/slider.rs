//! A bounded numeric slider, backed by the component library's keyboard- and
//! accessibility-aware state.

use gpui::{
    App, AppContext, Context, Entity, EventEmitter, IntoElement, ParentElement, Render,
    SharedString, Styled, Subscription, Window, div, px,
};
use gpui_kit::component::slider::{
    Slider as ComponentSlider, SliderEvent as ComponentSliderEvent, SliderState,
};

/// What a [`Slider`] reports to its owner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SliderEvent {
    /// The user moved the thumb to a new, stepped value.
    Changed(f32),
}

/// One single-value slider. Programmatic updates do not emit an event.
pub struct Slider {
    state: Entity<SliderState>,
    label: SharedString,
    _subscription: Subscription,
}

impl EventEmitter<SliderEvent> for Slider {}

impl Slider {
    /// Creates a slider accepting `min..=max`, moving in `step` increments.
    pub fn new(
        value: f32,
        min: f32,
        max: f32,
        step: f32,
        label: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = cx.new(|_| {
            SliderState::new()
                .min(min)
                .max(max)
                .step(step)
                .default_value(value)
        });
        let subscription = cx.subscribe_in(&state, window, |_, _, event, _, cx| {
            if let ComponentSliderEvent::Change(value) = event {
                cx.emit(SliderEvent::Changed(value.end()));
            }
        });
        Self {
            state,
            label: label.into(),
            _subscription: subscription,
        }
    }

    /// The current single value.
    #[must_use]
    pub fn value(&self, cx: &App) -> f32 {
        self.state.read(cx).value().end()
    }

    /// Replaces the value without reporting a user edit.
    pub fn set_value(&mut self, value: f32, window: &mut Window, cx: &mut Context<Self>) {
        let (min, max) = {
            let state = self.state.read(cx);
            (state.min_value(), state.max_value())
        };
        self.state.update(cx, |state, cx| {
            state.set_value(value.clamp(min, max), window, cx);
        });
    }

    /// Re-resolves the accessible name after a language change.
    pub fn set_label(&mut self, label: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.label = label.into();
        cx.notify();
    }
}

impl Render for Slider {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let height = crate::Theme::current(cx).shell.field_height;
        div().h(px(height)).flex().items_center().child(
            ComponentSlider::new(&self.state)
                .accessibility_label(self.label.clone())
                .w_full(),
        )
    }
}
