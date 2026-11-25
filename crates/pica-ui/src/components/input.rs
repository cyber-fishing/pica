//! Labelled single-line fields: free text ([`TextInput`]) and numbers
//! ([`NumberInput`]).
//!
//! These are chrome fields. Documents are edited only by the
//! [`EditorView`](crate::EditorView); the multi-line and code-editor modes of
//! the library's input are not reachable from here (invariant 6).

use std::ops::Range;

use gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Subscription, Window, div, px,
};
use gpui_kit::component::input::{Input, InputEvent, InputState, NumberInput as ComponentNumber};

use super::UiStrings;
use crate::theme::Theme;

/// What a [`TextInput`] reports to its owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextInputEvent {
    /// The text changed by typing, pasting or deleting.
    Changed,
    /// The user pressed Enter.
    Submitted,
}

/// A single-line text field with an optional label above it and an error
/// below it. A shown error is cleared as soon as the text changes.
pub struct TextInput {
    state: Entity<InputState>,
    label: Option<SharedString>,
    error: Option<SharedString>,
    _subscription: Subscription,
}

impl EventEmitter<TextInputEvent> for TextInput {}

impl TextInput {
    /// An empty field.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = cx.new(|cx| InputState::new(window, cx));
        let subscription = cx.subscribe_in(&state, window, |this, _, event, _, cx| match event {
            InputEvent::Change => {
                if this.error.take().is_some() {
                    cx.notify();
                }
                cx.emit(TextInputEvent::Changed);
            }
            InputEvent::PressEnter { .. } => cx.emit(TextInputEvent::Submitted),
            InputEvent::Focus | InputEvent::Blur => {}
        });
        Self {
            state,
            label: None,
            error: None,
            _subscription: subscription,
        }
    }

    /// Sets the label drawn above the field, which is also its accessible
    /// name.
    #[must_use]
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Sets the hint shown while the field is empty.
    #[must_use]
    pub fn placeholder(
        self,
        placeholder: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = placeholder.into();
        self.state.update(cx, |state, cx| {
            state.set_placeholder(placeholder, window, cx)
        });
        self
    }

    /// The current text.
    #[must_use]
    pub fn value(&self, cx: &App) -> SharedString {
        self.state.read(cx).value()
    }

    /// Replaces the text without reporting [`TextInputEvent::Changed`].
    pub fn set_value(
        &mut self,
        value: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let value: SharedString = value.into();
        self.state
            .update(cx, |state, cx| state.set_value(value, window, cx));
    }

    /// Selects the UTF-8 byte range `range` of the text, widened outwards to
    /// character boundaries and clamped to the text.
    pub fn select(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        let value = self.value(cx);
        let range = char_range(&value, range);
        self.state
            .update(cx, |state, cx| state.set_selected_range(range, cx));
    }

    /// The selected UTF-8 byte range; empty at the caret.
    #[must_use]
    pub fn selection(&self, cx: &App) -> Range<usize> {
        self.state.read(cx).selected_range()
    }

    /// The error shown under the field.
    #[must_use]
    pub fn error(&self) -> Option<&SharedString> {
        self.error.as_ref()
    }

    /// Shows `error` under the field, or hides it.
    pub fn set_error(&mut self, error: Option<SharedString>, cx: &mut Context<Self>) {
        if self.error != error {
            self.error = error;
            cx.notify();
        }
    }

    /// Moves keyboard focus into the field.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        let handle = self.state.focus_handle(cx);
        window.focus(&handle, cx);
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.state.focus_handle(cx)
    }
}

impl Render for TextInput {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = Theme::current(cx).shell;
        let mut input = Input::new(&self.state);
        if let Some(label) = &self.label {
            input = input.aria_label(label.clone());
        }
        if self.error.is_some() {
            input = input.border_color(shell.danger);
        }
        field(
            self.label.clone(),
            self.error.clone(),
            input.into_any_element(),
            cx,
        )
    }
}

/// What a [`NumberInput`] reports to its owner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NumberInputEvent {
    /// The text now holds a number in range.
    Changed(f64),
}

/// A numeric field with stepper buttons and an inclusive range. Text that is
/// not a number in range shows an error and is not reported.
pub struct NumberInput {
    state: Entity<InputState>,
    label: Option<SharedString>,
    error: Option<SharedString>,
    value: f64,
    range: Range<f64>,
    _subscription: Subscription,
}

impl EventEmitter<NumberInputEvent> for NumberInput {}

impl NumberInput {
    /// A field holding `value`, accepting `min..=max` and stepping by `step`.
    pub fn new(
        value: f64,
        min: f64,
        max: f64,
        step: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = cx.new(|cx| {
            InputState::new(window, cx)
                .min(min)
                .max(max)
                .step(step)
                .default_value(format_number(value))
        });
        let subscription = cx.subscribe_in(&state, window, |this, state, event, _, cx| {
            if !matches!(event, InputEvent::Change) {
                return;
            }
            let text = state.read(cx).value();
            match text.trim().parse::<f64>() {
                Ok(number) if number >= this.range.start && number <= this.range.end => {
                    this.error = None;
                    this.value = number;
                    cx.emit(NumberInputEvent::Changed(number));
                }
                _ => {
                    this.error = Some(out_of_range(&UiStrings::current(cx), &this.range));
                }
            }
            cx.notify();
        });
        Self {
            state,
            label: None,
            error: None,
            value,
            range: min..max,
            _subscription: subscription,
        }
    }

    /// Sets the label drawn above the field.
    #[must_use]
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// The last number in range the field held.
    #[must_use]
    pub fn value(&self) -> f64 {
        self.value
    }

    /// The error shown under the field.
    #[must_use]
    pub fn error(&self) -> Option<&SharedString> {
        self.error.as_ref()
    }

    /// Replaces the number without reporting it.
    pub fn set_value(&mut self, value: f64, window: &mut Window, cx: &mut Context<Self>) {
        self.value = value;
        self.error = None;
        self.state.update(cx, |state, cx| {
            state.set_value(format_number(value), window, cx)
        });
        cx.notify();
    }

    /// Moves keyboard focus into the field.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        let handle = self.state.focus_handle(cx);
        window.focus(&handle, cx);
    }
}

impl Focusable for NumberInput {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.state.focus_handle(cx)
    }
}

impl Render for NumberInput {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let input = ComponentNumber::new(&self.state);
        let input = match &self.label {
            Some(label) => input.accessibility_label(label.clone()),
            None => input,
        };
        field(
            self.label.clone(),
            self.error.clone(),
            input.into_any_element(),
            cx,
        )
    }
}

/// A label, the control and an error, stacked.
fn field(
    label: Option<SharedString>,
    error: Option<SharedString>,
    control: gpui::AnyElement,
    cx: &App,
) -> gpui::Div {
    let shell = Theme::current(cx).shell;
    let mut column = div().flex().flex_col().gap(px(shell.space_xs));
    if let Some(label) = label {
        column = column.child(
            div()
                .text_size(px(shell.ui_font_size_small))
                .text_color(shell.text_muted)
                .child(label),
        );
    }
    column = column.child(control);
    if let Some(error) = error {
        column = column.child(
            div()
                .text_size(px(shell.ui_font_size_small))
                .text_color(shell.danger)
                .child(error),
        );
    }
    column
}

/// `range` widened to character boundaries of `text` and clamped to it.
fn char_range(text: &str, range: Range<usize>) -> Range<usize> {
    let mut start = range.start.min(text.len());
    while !text.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = range.end.clamp(start, text.len());
    while !text.is_char_boundary(end) {
        end += 1;
    }
    start..end
}

fn format_number(value: f64) -> String {
    format!("{value}")
}

fn out_of_range(strings: &UiStrings, range: &Range<f64>) -> SharedString {
    strings
        .number_range
        .replace("{min}", &format_number(range.start))
        .replace("{max}", &format_number(range.end))
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_snap_outwards_to_characters() {
        let text = "笔记 🦀.md";
        // Inside the first ideograph: widened to cover it.
        assert_eq!(char_range(text, 1..2), 0..3);
        // The crab is four bytes starting at byte 7.
        assert_eq!(char_range(text, 8..9), 7..11);
        assert_eq!(char_range(text, 3..100), 3..text.len());
        assert_eq!(char_range(text, 100..200), text.len()..text.len());
    }

    #[test]
    fn numbers_format_without_trailing_zeros() {
        assert_eq!(format_number(16.0), "16");
        assert_eq!(format_number(1.6), "1.6");
        let message = out_of_range(&UiStrings::english(), &(8.0..32.0));
        assert!(message.contains('8') && message.contains("32"), "{message}");
    }
}
