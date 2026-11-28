//! Labelled single-line fields: free text ([`TextInput`]) and numbers
//! ([`NumberInput`]).
//!
//! These are chrome fields. Documents are edited only by the
//! [`EditorView`](crate::EditorView); the multi-line and code-editor modes of
//! the library's input are not reachable from here (invariant 6).

use std::ops::Range;
use std::rc::Rc;

use gpui::{
    App, AppContext as _, ClipboardItem, Context, Entity, EntityInputHandler as _, EventEmitter,
    FocusHandle, Focusable, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, Subscription, Window, div, px,
};
use gpui_kit::component::input::{
    Enter, Escape, Input, InputEvent, InputState, MoveDown, MoveUp, NumberInput as ComponentNumber,
    Paste,
};

use super::UiStrings;
use crate::theme::Theme;

/// What a [`TextInput`] reports to its owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextInputEvent {
    /// The text changed by typing, pasting, deleting or [`TextInput::set_text`].
    Changed,
    /// The user pressed Enter; `reverse` for Shift+Enter.
    Submitted {
        /// Whether the confirmation asks for the opposite direction.
        reverse: bool,
    },
    /// The user pressed Escape outside an input-method composition.
    Cancelled,
}

/// `text` as one line: every run of line breaks (`\n`, `\r`, `\r\n`) between
/// two pieces of text becomes one space, and breaks at either end are dropped.
/// Chrome fields are single-line, so a pasted paragraph reads as a sentence
/// instead of words glued together, and no invisible `\r` is left behind.
#[must_use]
fn single_line(text: &str) -> String {
    text.split(['\r', '\n'])
        .filter(|piece| !piece.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Inserts the clipboard's text into `state` as one line, replacing the
/// selection. Returns whether it took the paste; a clipboard without text is
/// left to the library, which inserts nothing.
fn paste_single_line(
    state: &Entity<InputState>,
    clipboard: &ClipboardItem,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let Some(text) = clipboard.text() else {
        return false;
    };
    let line = single_line(&text);
    state.update(cx, |state, cx| state.replace(line, window, cx));
    true
}

/// Runs when the field's owner takes the Up or Down arrow (`true`: down).
type VerticalHandler = Rc<dyn Fn(bool, &mut Window, &mut App)>;

/// A single-line text field with an optional label above it and an error
/// below it. A shown error is cleared as soon as the text changes.
pub struct TextInput {
    state: Entity<InputState>,
    label: Option<SharedString>,
    name: Option<SharedString>,
    error: Option<SharedString>,
    on_vertical: Option<VerticalHandler>,
    /// The text last reported, so an edit that leaves it as it was (Enter's
    /// newline stripped from a single line) is not reported as a change.
    reported: SharedString,
    _subscription: Subscription,
}

impl EventEmitter<TextInputEvent> for TextInput {}

impl TextInput {
    /// An empty field.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = cx.new(|cx| InputState::new(window, cx));
        let subscription =
            cx.subscribe_in(
                &state,
                window,
                |this, state, event, window, cx| match event {
                    InputEvent::Change => {
                        let text = state.read(cx).value();
                        if text == this.reported {
                            return;
                        }
                        this.reported = text;
                        if this.error.take().is_some() {
                            cx.notify();
                        }
                        cx.emit(TextInputEvent::Changed);
                    }
                    InputEvent::PressEnter { shift, .. } => {
                        // IME confirmation belongs to the candidate window, not to
                        // the palette/search owning this chrome field.
                        let composing = state.update(cx, |state, cx| {
                            state.marked_text_range(window, cx).is_some()
                        });
                        if composing {
                            return;
                        }
                        cx.emit(TextInputEvent::Submitted { reverse: *shift });
                    }
                    InputEvent::Focus | InputEvent::Blur => {}
                },
            );
        Self {
            state,
            label: None,
            name: None,
            error: None,
            on_vertical: None,
            reported: SharedString::default(),
            _subscription: subscription,
        }
    }

    /// Hands the Up and Down arrows to `handler` (`true` for down) instead of
    /// the field, which has no other line to move to: a palette moves its
    /// selection with them.
    #[must_use]
    pub fn on_vertical_arrow(
        mut self,
        handler: impl Fn(bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_vertical = Some(Rc::new(handler));
        self
    }

    /// Sets the label drawn above the field, which is also its accessible
    /// name.
    #[must_use]
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Sets the accessible name of a field drawn without a label, such as
    /// one in a toolbar.
    #[must_use]
    pub fn aria_label(mut self, name: impl Into<SharedString>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Sets the hint shown while the field is empty.
    #[must_use]
    pub fn placeholder(
        mut self,
        placeholder: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        self.set_placeholder(placeholder, window, cx);
        self
    }

    /// Replaces the hint shown while the field is empty, leaving the text and
    /// the caret alone. Views whose placeholders are translated call this when
    /// the interface language changes.
    pub fn set_placeholder(
        &mut self,
        placeholder: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let placeholder = placeholder.into();
        self.state.update(cx, |state, cx| {
            state.set_placeholder(placeholder, window, cx)
        });
    }

    /// Replaces the accessible name of a field drawn without a label.
    pub fn set_aria_label(&mut self, name: impl Into<SharedString>, cx: &mut Context<Self>) {
        let name = name.into();
        if self.name.as_ref() != Some(&name) {
            self.name = Some(name);
            cx.notify();
        }
    }

    /// The current text.
    #[must_use]
    pub fn value(&self, cx: &App) -> SharedString {
        self.state.read(cx).value()
    }

    /// Replaces the text, puts the caret at its end and reports
    /// [`TextInputEvent::Changed`] when the text differs, as an edit by the
    /// user would.
    pub fn set_text(
        &mut self,
        text: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text: SharedString = text.into();
        if self.value(cx) == text {
            return;
        }
        self.set_value(text, window, cx);
        self.error = None;
        cx.emit(TextInputEvent::Changed);
        cx.notify();
    }

    /// Selects the whole text.
    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        let len = self.value(cx).len();
        self.state
            .update(cx, |state, cx| state.set_selected_range(0..len, cx));
    }

    /// Replaces the text without reporting [`TextInputEvent::Changed`].
    pub fn set_value(
        &mut self,
        value: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let value: SharedString = value.into();
        self.reported = value.clone();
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

    /// Whether an input-method composition is in progress (the text holds
    /// uncommitted marked text).
    pub fn is_composing(&self, window: &mut Window, cx: &mut App) -> bool {
        self.state.update(cx, |state, cx| {
            state.marked_text_range(window, cx).is_some()
        })
    }

    /// Moves keyboard focus into the field.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        let handle = self.state.focus_handle(cx);
        window.focus(&handle, cx);
    }
}

/// Drives the field's real input handler in crate-level IME tests without
/// exposing the component library's test API beyond the facade.
#[cfg(test)]
pub(crate) fn test_input<'a>(
    field: &TextInput,
    window: &'a mut Window,
) -> gpui_kit::test::TestInput<'a> {
    use gpui_kit::test::TestWindowExt as _;

    let bounds = window.find(("input", field.state.entity_id())).bounds();
    gpui_kit::test::TestInput::new(
        gpui::ElementInputHandler::new(bounds, field.state.clone()),
        window,
    )
}

impl Focusable for TextInput {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.state.focus_handle(cx)
    }
}

impl Render for TextInput {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = Theme::current(cx).shell;
        let state = self.state.clone();
        let mut input = Input::new(&self.state).on_paste(move |clipboard, window, cx| {
            paste_single_line(&state, clipboard, window, cx)
        });
        if let Some(name) = self.label.as_ref().or(self.name.as_ref()) {
            input = input.aria_label(name.clone());
        }
        if self.error.is_some() {
            input = input.border_color(shell.danger);
        }
        // Escape during an input-method composition only ends the
        // composition. Otherwise the library hands the key on once it has
        // nothing of its own to dismiss, and that is the field's cancel.
        let composing = self.state.clone();
        // Enter confirms an IME candidate before it confirms the owner. Capture
        // the action before InputState clears the composition and emits submit.
        let enter_composing = self.state.clone();
        let mut control = div()
            .capture_action(move |_: &Enter, window, cx| {
                enter_composing.update(cx, |state, cx| {
                    if state.marked_text_range(window, cx).is_some() {
                        cx.stop_propagation();
                    }
                });
            })
            .capture_action(move |_: &Escape, window, cx| {
                composing.update(cx, |state, cx| {
                    if state.marked_text_range(window, cx).is_some() {
                        state.unmark_text(window, cx);
                        cx.stop_propagation();
                    }
                });
            })
            .on_action(cx.listener(|_, _: &Escape, _, cx| cx.emit(TextInputEvent::Cancelled)));
        if let Some(handler) = self.on_vertical.clone() {
            // During an input-method composition the arrows belong to the
            // candidate window, so the owner never sees them (invariant 7).
            let (up, up_state) = (Rc::clone(&handler), self.state.clone());
            let down_state = self.state.clone();
            control = control
                .capture_action(move |_: &MoveUp, window, cx| {
                    let composing = up_state.update(cx, |state, cx| {
                        state.marked_text_range(window, cx).is_some()
                    });
                    if !composing {
                        up(false, window, cx);
                        cx.stop_propagation();
                    }
                })
                .capture_action(move |_: &MoveDown, window, cx| {
                    let composing = down_state.update(cx, |state, cx| {
                        state.marked_text_range(window, cx).is_some()
                    });
                    if !composing {
                        handler(true, window, cx);
                        cx.stop_propagation();
                    }
                });
        }
        let control = control.child(input).into_any_element();
        field(self.label.clone(), self.error.clone(), control, cx)
    }
}

/// What a [`NumberInput`] reports to its owner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NumberInputEvent {
    /// The text now holds a number in range.
    Changed(f64),
    /// The user pressed Enter.
    Submitted,
    /// The user pressed Escape.
    Cancelled,
}

/// A numeric field with stepper buttons and an inclusive range. Text that is
/// not a number in range shows an error and is not reported.
pub struct NumberInput {
    state: Entity<InputState>,
    label: Option<SharedString>,
    name: Option<SharedString>,
    error: Option<SharedString>,
    value: f64,
    range: Range<f64>,
    /// The text last checked; see [`TextInput`]'s field of the same name.
    reported: SharedString,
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
            if matches!(event, InputEvent::PressEnter { .. }) {
                cx.emit(NumberInputEvent::Submitted);
                return;
            }
            if !matches!(event, InputEvent::Change) {
                return;
            }
            let text = state.read(cx).value();
            this.report_text(text, cx);
            cx.notify();
        });
        Self {
            state,
            label: None,
            name: None,
            error: None,
            value,
            range: min..max,
            reported: format_number(value).into(),
            _subscription: subscription,
        }
    }

    /// Sets the label drawn above the field.
    #[must_use]
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Sets the accessible name without drawing another label above the field.
    #[must_use]
    pub fn aria_label(mut self, name: impl Into<SharedString>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Replaces the visible text and validates it through the normal change
    /// event. Malformed or out-of-range text remains visible with an error.
    pub fn set_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let text: SharedString = text.into();
        self.state.update(cx, |state, cx| {
            state.set_value(text.clone(), window, cx);
        });
        self.report_text(text, cx);
        cx.notify();
    }

    /// Replaces the visible label and, when present, the accessible name.
    pub fn set_label(&mut self, label: impl Into<SharedString>, cx: &mut Context<Self>) {
        let label = label.into();
        if self.name.is_some() {
            self.name = Some(label);
        } else {
            self.label = Some(label);
        }
        cx.notify();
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
        let value = value.clamp(self.range.start, self.range.end);
        self.value = value;
        self.error = None;
        self.reported = format_number(value).into();
        self.state.update(cx, |state, cx| {
            state.set_value(format_number(value), window, cx)
        });
        cx.notify();
    }

    /// Replaces a validated value with an exact display representation without
    /// reporting an edit. Used to keep f32-backed controls free of binary noise.
    pub(crate) fn set_display_value(
        &mut self,
        value: f64,
        display: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.value = value;
        self.error = None;
        self.reported = display.clone().into();
        self.state
            .update(cx, |state, cx| state.set_value(display, window, cx));
        cx.notify();
    }

    /// Moves keyboard focus into the field.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        let handle = self.state.focus_handle(cx);
        window.focus(&handle, cx);
    }

    fn report_text(&mut self, text: SharedString, cx: &mut Context<Self>) {
        if text == self.reported {
            return;
        }
        self.reported = text.clone();
        match text.trim().parse::<f64>() {
            Ok(number) if number >= self.range.start && number <= self.range.end => {
                self.error = None;
                self.value = number;
                cx.emit(NumberInputEvent::Changed(number));
            }
            _ => {
                self.error = Some(out_of_range(&UiStrings::current(cx), &self.range));
            }
        }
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
        let input = match self.name.as_ref().or(self.label.as_ref()) {
            Some(label) => input.accessibility_label(label.clone()),
            None => input,
        };
        // The library's number input has no paste hook, so the same capture
        // its `Input::on_paste` installs sits on the wrapper instead.
        let state = self.state.clone();
        let control = div()
            .capture_action(move |_: &Paste, window, cx| {
                if let Some(clipboard) = cx.read_from_clipboard()
                    && paste_single_line(&state, &clipboard, window, cx)
                {
                    cx.stop_propagation();
                }
            })
            .on_action(cx.listener(|_, _: &Escape, _, cx| {
                cx.emit(NumberInputEvent::Cancelled);
            }))
            .child(input)
            .into_any_element();
        field(self.label.clone(), self.error.clone(), control, cx)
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
    crate::i18n::fill(
        &strings.number_range,
        &[
            ("min".to_owned(), format_number(range.start)),
            ("max".to_owned(), format_number(range.end)),
        ],
    )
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
    fn pasted_line_breaks_become_single_spaces() {
        assert_eq!(single_line("foo\nbar"), "foo bar");
        assert_eq!(single_line("foo\r\nbar"), "foo bar");
        assert_eq!(single_line("foo\rbar"), "foo bar");
        assert_eq!(single_line("foo\n\n\r\nbar"), "foo bar");
        assert_eq!(single_line("\r\n周记 🙂\r\n"), "周记 🙂");
        assert_eq!(single_line("a \n b"), "a   b");
        assert_eq!(single_line("no breaks"), "no breaks");
        assert_eq!(single_line("\n\r"), "");
    }

    #[test]
    fn numbers_format_without_trailing_zeros() {
        assert_eq!(format_number(16.0), "16");
        assert_eq!(format_number(1.6), "1.6");
        let message = out_of_range(&UiStrings::english(), &(8.0..32.0));
        assert!(message.contains('8') && message.contains("32"), "{message}");
    }

    mod driven {
        use std::cell::RefCell;
        use std::rc::Rc;

        use gpui::{
            AppContext as _, ClipboardItem, Context, ElementInputHandler, Entity, Focusable as _,
            IntoElement, ParentElement as _, Render, Styled as _, TestAppContext,
            VisualTestContext, Window, div, px, size,
        };
        use gpui_kit::test::{TestInput, TestWindowExt as _};

        use super::super::{NumberInput, NumberInputEvent, TextInput, TextInputEvent};
        use crate::components;

        struct Host {
            field: Entity<TextInput>,
            number: Entity<NumberInput>,
        }

        impl Render for Host {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .size_full()
                    .w(px(320.0))
                    .child(self.field.clone())
                    .child(self.number.clone())
            }
        }

        struct Fixture<'a> {
            cx: &'a mut VisualTestContext,
            field: Entity<TextInput>,
            number: Entity<NumberInput>,
            events: Rc<RefCell<Vec<TextInputEvent>>>,
            numbers: Rc<RefCell<Vec<NumberInputEvent>>>,
        }

        fn fixture(cx: &mut TestAppContext) -> Fixture<'_> {
            cx.update(|cx| {
                components::init(cx);
                crate::Theme::light().install(cx);
            });
            let events = Rc::new(RefCell::new(Vec::new()));
            let numbers = Rc::new(RefCell::new(Vec::new()));
            let (sink, number_sink) = (Rc::clone(&events), Rc::clone(&numbers));
            let built = Rc::new(RefCell::new(None));
            let slot = Rc::clone(&built);
            let (_, visual) = cx.add_window_view(move |window, cx| {
                let field = cx.new(|cx| TextInput::new(window, cx).aria_label("Find"));
                let number = cx.new(|cx| NumberInput::new(16.0, 10.0, 32.0, 1.0, window, cx));
                cx.subscribe(&field, move |_, _, event: &TextInputEvent, _| {
                    sink.borrow_mut().push(*event);
                })
                .detach();
                cx.subscribe(&number, move |_, _, event: &NumberInputEvent, _| {
                    number_sink.borrow_mut().push(*event);
                })
                .detach();
                *slot.borrow_mut() = Some((field.clone(), number.clone()));
                let host = cx.new(|_| Host { field, number });
                components::window_root(host, window, cx)
            });
            visual.simulate_resize(size(px(480.0), px(200.0)));
            let (field, number) = built.borrow_mut().take().expect("fields");
            visual.update(|window, cx| {
                let handle = field.read(cx).state.focus_handle(cx);
                window.focus(&handle, cx);
            });
            visual.run_until_parked();
            visual.update(|window, cx| window.render_frame(cx));
            Fixture {
                cx: visual,
                field,
                number,
                events,
                numbers,
            }
        }

        impl Fixture<'_> {
            fn text(&mut self) -> String {
                self.field
                    .read_with(self.cx, |field, cx| field.value(cx).to_string())
            }

            fn take(&mut self) -> Vec<TextInputEvent> {
                std::mem::take(&mut *self.events.borrow_mut())
            }

            fn ime<R>(&mut self, f: impl FnOnce(&mut TestInput<'_>, &mut gpui::App) -> R) -> R {
                let state = self
                    .field
                    .read_with(self.cx, |field, _| field.state.clone());
                self.cx.update(|window, cx| {
                    let bounds = window.find(("input", state.entity_id())).bounds();
                    let mut input = TestInput::new(ElementInputHandler::new(bounds, state), window);
                    f(&mut input, cx)
                })
            }

            fn paste(&mut self, text: &str) {
                self.cx
                    .write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
                let paste = if cfg!(target_os = "macos") {
                    "cmd-v"
                } else {
                    "ctrl-v"
                };
                self.cx.simulate_keystrokes(paste);
                self.cx.run_until_parked();
            }
        }

        #[gpui::test]
        fn typing_cjk_and_emoji_reports_changes(cx: &mut TestAppContext) {
            let mut fx = fixture(cx);
            fx.cx.simulate_input("周记 🙂");
            assert_eq!(fx.text(), "周记 🙂");
            assert!(
                fx.take()
                    .iter()
                    .all(|event| *event == TextInputEvent::Changed)
            );
            // Backspace removes the whole emoji, not half a surrogate pair.
            fx.cx.simulate_keystrokes("backspace");
            assert_eq!(fx.text(), "周记 ");
        }

        #[gpui::test]
        fn enter_and_shift_enter_submit_in_both_directions(cx: &mut TestAppContext) {
            let mut fx = fixture(cx);
            fx.cx.simulate_input("搜索");
            fx.take();
            fx.cx.simulate_keystrokes("enter");
            fx.cx.simulate_keystrokes("shift-enter");
            assert_eq!(
                fx.take(),
                [
                    TextInputEvent::Submitted { reverse: false },
                    TextInputEvent::Submitted { reverse: true },
                ]
            );
            assert_eq!(fx.text(), "搜索");
        }

        #[gpui::test]
        fn escape_cancels_but_first_only_ends_a_composition(cx: &mut TestAppContext) {
            let mut fx = fixture(cx);
            fx.ime(|input, cx| input.compose_text(None, "shu", Some(3..3), cx));
            assert!(fx.ime(|input, cx| input.marked_text_range(cx)).is_some());
            fx.take();
            fx.cx.simulate_keystrokes("escape");
            assert!(fx.ime(|input, cx| input.marked_text_range(cx)).is_none());
            assert!(!fx.take().contains(&TextInputEvent::Cancelled));
            fx.cx.simulate_keystrokes("escape");
            assert_eq!(fx.take(), [TextInputEvent::Cancelled]);
        }

        #[gpui::test]
        fn composition_commits_cjk_text(cx: &mut TestAppContext) {
            let mut fx = fixture(cx);
            fx.cx.simulate_input("a");
            fx.ime(|input, cx| {
                input.compose_text(None, "bi", Some(2..2), cx);
                input.compose_text(None, "笔记", Some(2..2), cx);
            });
            assert_eq!(fx.ime(|input, cx| input.marked_text_range(cx)), Some(1..3));
            fx.take();
            fx.cx.simulate_keystrokes("enter");
            assert!(fx.take().is_empty(), "IME confirmation is not submission");
            assert_eq!(fx.ime(|input, cx| input.marked_text_range(cx)), Some(1..3));
            fx.ime(|input, cx| input.commit_text("笔记", cx));
            assert!(fx.ime(|input, cx| input.marked_text_range(cx)).is_none());
            assert_eq!(fx.text(), "a笔记");
            // Enter after the commit submits rather than inserting anything.
            fx.take();
            fx.cx.simulate_keystrokes("enter");
            assert_eq!(fx.take(), [TextInputEvent::Submitted { reverse: false }]);
        }

        #[gpui::test]
        fn pasted_line_breaks_become_one_space(cx: &mut TestAppContext) {
            let mut fx = fixture(cx);
            fx.paste("周记\r\n🙂\n\nend\r");
            assert_eq!(fx.text(), "周记 🙂 end");
            assert!(fx.take().contains(&TextInputEvent::Changed));
        }

        #[gpui::test]
        fn paste_replaces_the_selection(cx: &mut TestAppContext) {
            let mut fx = fixture(cx);
            fx.cx.simulate_input("老文字 old");
            fx.field.update(fx.cx, |field, cx| field.select_all(cx));
            fx.paste("new\rline");
            assert_eq!(fx.text(), "new line");
        }

        #[gpui::test]
        fn set_text_reports_a_change_only_when_the_text_differs(cx: &mut TestAppContext) {
            let mut fx = fixture(cx);
            let field = fx.field.clone();
            fx.cx.update(|window, cx| {
                field.update(cx, |field, cx| field.set_text("名字 🦀.md", window, cx));
            });
            assert_eq!(fx.take(), [TextInputEvent::Changed]);
            fx.cx.update(|window, cx| {
                field.update(cx, |field, cx| field.set_text("名字 🦀.md", window, cx));
            });
            assert!(fx.take().is_empty());
            assert_eq!(fx.text(), "名字 🦀.md");
        }

        #[gpui::test]
        fn number_input_submits_cancels_and_flattens_pastes(cx: &mut TestAppContext) {
            let mut fx = fixture(cx);
            let number = fx.number.clone();
            fx.cx.update(|window, cx| {
                let handle = number.read(cx).state.focus_handle(cx);
                window.focus(&handle, cx);
            });
            fx.cx.run_until_parked();
            fx.cx.simulate_keystrokes("enter");
            fx.cx.simulate_keystrokes("escape");
            assert_eq!(
                std::mem::take(&mut *fx.numbers.borrow_mut()),
                [NumberInputEvent::Submitted, NumberInputEvent::Cancelled]
            );
            let paste = if cfg!(target_os = "macos") {
                "cmd-a"
            } else {
                "ctrl-a"
            };
            fx.cx.simulate_keystrokes(paste);
            // A number copied with its line break, as from a table cell.
            fx.paste("24\r\n");
            let text = number.read_with(fx.cx, |number, cx| number.state.read(cx).value());
            assert_eq!(text, "24");
            assert_eq!(
                std::mem::take(&mut *fx.numbers.borrow_mut()),
                [NumberInputEvent::Changed(24.0)]
            );
            // Two numbers on two lines are not one number: the mask refuses
            // the flattened `2 0` and the field keeps its value.
            fx.cx.simulate_keystrokes(paste);
            fx.paste("2\r\n0");
            assert_eq!(number.read_with(fx.cx, |number, _| number.value()), 24.0);
        }
    }
}
