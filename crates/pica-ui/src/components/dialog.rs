//! Modal dialogs: a confirmation and a one-field prompt.
//!
//! A dialog traps focus while open, closes on Escape or Cancel, confirms on
//! Enter by default, and gives focus back to whatever held it before it opened.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    App, AppContext as _, Entity, FocusHandle, Focusable as _, ParentElement as _, SharedString,
    Styled as _, Window, div, px,
};
use gpui_kit::component::button::{Button as ComponentButton, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::{Disableable as _, WindowExt as _};

use super::{Button, Icon, TextInput, TextInputEvent, UiStrings};
use crate::theme::Theme;

/// The element id of a dialog's cancel button.
pub const CANCEL_BUTTON: &str = "close";

/// The element id of a confirmation's extra button.
pub const EXTRA_BUTTON: &str = "pica-dialog-extra";

/// The element id of a dialog's confirm button.
pub const CONFIRM_BUTTON: &str = "pica-dialog-confirm";

/// Asks the user to confirm one action.
#[derive(Clone, Debug)]
pub struct ConfirmDialog {
    title: SharedString,
    message: SharedString,
    confirm_label: Option<SharedString>,
    cancel_label: Option<SharedString>,
    danger: bool,
    extra: Option<ConfirmAction>,
    review: Option<ConfirmAction>,
    on_cancel: Option<OnConfirmCancel>,
}

#[derive(Clone)]
struct OnConfirmCancel(CancelHandler);

impl std::fmt::Debug for OnConfirmCancel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OnConfirmCancel")
    }
}

/// An action alongside the confirm and cancel controls.
#[derive(Clone)]
struct ConfirmAction {
    label: SharedString,
    run: CancelHandler,
}

impl std::fmt::Debug for ConfirmAction {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ConfirmAction")
            .field("label", &self.label)
            .finish()
    }
}

impl ConfirmDialog {
    /// A dialog titled `title` explaining `message`.
    #[must_use]
    pub fn new(title: impl Into<SharedString>, message: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
            message: message.into(),
            confirm_label: None,
            cancel_label: None,
            danger: false,
            extra: None,
            review: None,
            on_cancel: None,
        }
    }

    /// Adds a button that closes the dialog and runs `run`.
    #[must_use]
    pub fn extra_action(
        mut self,
        label: impl Into<SharedString>,
        run: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.extra = Some(ConfirmAction {
            label: label.into(),
            run: Rc::new(run),
        });
        self
    }

    /// Adds a review button that leaves the dialog open. The main action
    /// then requires activating the confirm button itself.
    #[must_use]
    pub fn review_action(
        mut self,
        label: impl Into<SharedString>,
        run: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.review = Some(ConfirmAction {
            label: label.into(),
            run: Rc::new(run),
        });
        self
    }

    /// Names the confirm button; defaults to OK, or Delete when
    /// [`ConfirmDialog::danger`].
    #[must_use]
    pub fn confirm_label(mut self, label: impl Into<SharedString>) -> Self {
        self.confirm_label = Some(label.into());
        self
    }

    /// Names the cancel button; defaults to Cancel.
    #[must_use]
    pub fn cancel_label(mut self, label: impl Into<SharedString>) -> Self {
        self.cancel_label = Some(label.into());
        self
    }

    /// Marks the action as destructive: the confirm button turns red.
    #[must_use]
    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    /// Runs when the confirmation is dismissed without accepting.
    #[must_use]
    pub fn on_cancel(mut self, cancel: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_cancel = Some(OnConfirmCancel(Rc::new(cancel)));
        self
    }

    /// Opens the dialog; `on_confirm` runs once if the user confirms.
    pub fn open(
        self,
        window: &mut Window,
        cx: &mut App,
        on_confirm: impl Fn(&mut Window, &mut App) + 'static,
    ) {
        let strings = UiStrings::current(cx);
        let confirm = self.confirm_label.unwrap_or(if self.danger {
            strings.delete
        } else {
            strings.ok
        });
        let cancel = self.cancel_label.unwrap_or(strings.cancel);
        let (title, message, danger) = (self.title, self.message, self.danger);
        let extra = self.extra;
        let review = self.review;
        let reviewing = review.is_some();
        let cancelled = self.on_cancel;
        let on_confirm = Rc::new(on_confirm);
        let first_render = Rc::new(Cell::new(true));
        let cancel_focus = danger.then(|| cx.focus_handle());
        let explicit_confirm = (danger || reviewing).then(|| Rc::new(Cell::new(false)));
        window.open_dialog(cx, move |dialog, window, cx| {
            if first_render.replace(false)
                && let Some(focus) = &cancel_focus
            {
                window.focus(focus, cx);
            }
            let shell = Theme::current(cx).shell;
            let on_confirm = Rc::clone(&on_confirm);
            let cancel_focus_for_ok = cancel_focus.clone();
            let explicit_confirm_for_ok = explicit_confirm.clone();
            let cancelled = cancelled.clone();
            let cancel_for_ok = cancelled.clone();
            let mut body = div().flex_1().min_w_0();
            if let Some(ConfirmAction { label, run }) = review.clone() {
                body = body
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(shell.space_sm))
                    .child(
                        Button::new("pica-dialog-review")
                            .icon(Icon::ExternalLink)
                            .label(label)
                            .on_click(move |_, window, cx| run(window, cx)),
                    );
            }
            dialog
                .title(title.clone())
                .w(px(shell.dialog_width))
                .close_button(false)
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(shell.space_sm))
                        .text_size(px(shell.ui_font_size))
                        .text_color(shell.text_muted)
                        .children(danger.then(|| {
                            div().flex_none().child(
                                Icon::Warning
                                    .element()
                                    .size(shell.inline_icon_size)
                                    .color(shell.danger),
                            )
                        }))
                        .child(body.child(message.clone())),
                )
                .on_ok(move |_, window, cx| {
                    // A review stays open until the confirm button is activated.
                    // The danger dialog otherwise keeps its safe Enter behavior.
                    let explicit_confirm = explicit_confirm_for_ok
                        .as_ref()
                        .is_some_and(|clicked| clicked.replace(false));
                    if reviewing && !explicit_confirm {
                        return false;
                    }
                    let cancel_focused = cancel_focus_for_ok
                        .as_ref()
                        .is_some_and(|focus| focus.is_focused(window));
                    if cancel_focused && !explicit_confirm {
                        if let Some(cancel) = &cancel_for_ok {
                            (cancel.0)(window, cx);
                        }
                        return true;
                    }
                    on_confirm(window, cx);
                    true
                })
                .on_cancel(move |_, window, cx| {
                    if let Some(cancel) = &cancelled {
                        (cancel.0)(window, cx);
                    }
                    true
                })
                .footer(footer(
                    cancel.clone(),
                    confirm.clone(),
                    danger,
                    false,
                    cancel_focus.clone(),
                    explicit_confirm.clone(),
                    extra.clone(),
                ))
        });
    }
}

type SubmitHandler =
    Rc<dyn Fn(&str, &mut Window, &mut App) -> Result<PromptDecision, SharedString>>;
/// Validates the field's text as it changes; `Err` is shown under the field.
type ValidateHandler = Rc<dyn Fn(&str, &mut App) -> Result<(), SharedString>>;
/// A non-blocking explanation of the current value, such as an extension warning.
type WarningHandler = Rc<dyn Fn(&str, &mut App) -> Option<SharedString>>;
/// Runs when Escape, Cancel or the backdrop dismisses a prompt.
type CancelHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// What a controlled prompt does after a successful submission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PromptDecision {
    /// Dismiss the prompt and restore the opener's focus.
    Close,
    /// Keep it open, without turning the current value into an error.
    KeepOpen,
}

/// Asks the user for one line of text, such as a file name.
#[derive(Clone)]
pub struct PromptDialog {
    title: SharedString,
    description: Option<SharedString>,
    label: Option<SharedString>,
    value: SharedString,
    selection: Option<Range<usize>>,
    placeholder: Option<SharedString>,
    confirm_label: Option<SharedString>,
    validate: Option<ValidateHandler>,
    warning: Option<WarningHandler>,
    on_cancel: Option<CancelHandler>,
}

impl std::fmt::Debug for PromptDialog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PromptDialog")
            .field("title", &self.title)
            .field("value", &self.value)
            .finish_non_exhaustive()
    }
}

impl PromptDialog {
    /// An empty prompt titled `title`.
    #[must_use]
    pub fn new(title: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
            description: None,
            label: None,
            value: SharedString::default(),
            selection: None,
            placeholder: None,
            confirm_label: None,
            validate: None,
            warning: None,
            on_cancel: None,
        }
    }

    /// Sets muted explanatory text between the title and the field.
    #[must_use]
    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Sets the label above the field.
    #[must_use]
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Sets the initial text.
    #[must_use]
    pub fn value(mut self, value: impl Into<SharedString>) -> Self {
        self.value = value.into();
        self
    }

    /// Selects the UTF-8 byte range `range` of the initial text, such as a
    /// file name without its extension. Defaults to the whole text.
    #[must_use]
    pub fn select(mut self, range: Range<usize>) -> Self {
        self.selection = Some(range);
        self
    }

    /// Sets the hint shown while the field is empty.
    #[must_use]
    pub fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = Some(placeholder.into());
        self
    }

    /// Names the confirm button; defaults to OK.
    #[must_use]
    pub fn confirm_label(mut self, label: impl Into<SharedString>) -> Self {
        self.confirm_label = Some(label.into());
        self
    }

    /// Validates the text on every change, showing `Err` under the field and
    /// rejecting Enter with it. Runs once for the initial text too, so a
    /// prefilled name is checked before the first keystroke.
    #[must_use]
    pub fn validate(
        mut self,
        validate: impl Fn(&str, &mut App) -> Result<(), SharedString> + 'static,
    ) -> Self {
        self.validate = Some(Rc::new(validate));
        self
    }

    /// Shows non-blocking warning text for the current value. Unlike
    /// [`PromptDialog::validate`], this never disables the confirm button.
    #[must_use]
    pub fn warning(
        mut self,
        warning: impl Fn(&str, &mut App) -> Option<SharedString> + 'static,
    ) -> Self {
        self.warning = Some(Rc::new(warning));
        self
    }

    /// Runs when Escape, Cancel or the backdrop closes the prompt.
    #[must_use]
    pub fn on_cancel(mut self, on_cancel: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_cancel = Some(Rc::new(on_cancel));
        self
    }

    /// Opens the prompt. On confirm, `on_submit` receives the text; an
    /// `Err` keeps the dialog open and shows the message under the field.
    /// An empty text is rejected before `on_submit` runs.
    pub fn open(
        self,
        window: &mut Window,
        cx: &mut App,
        on_submit: impl Fn(&str, &mut Window, &mut App) -> Result<(), SharedString> + 'static,
    ) -> Entity<TextInput> {
        self.open_controlled(window, cx, move |text, window, cx| {
            on_submit(text, window, cx).map(|()| PromptDecision::Close)
        })
    }

    /// Opens a prompt whose submit handler can request a non-error second
    /// confirmation by returning [`PromptDecision::KeepOpen`].
    pub(crate) fn open_controlled(
        self,
        window: &mut Window,
        cx: &mut App,
        on_submit: impl Fn(&str, &mut Window, &mut App) -> Result<PromptDecision, SharedString>
        + 'static,
    ) -> Entity<TextInput> {
        let strings = UiStrings::current(cx);
        let confirm = self.confirm_label.unwrap_or(strings.ok);
        let cancel = strings.cancel;
        let required = strings.required;
        let Self {
            title,
            description,
            label,
            value,
            selection,
            placeholder,
            ..
        } = self;
        let input = cx.new(|cx| {
            let mut input = TextInput::new(window, cx);
            if let Some(label) = label {
                input = input.label(label);
            }
            if let Some(placeholder) = placeholder {
                input = input.placeholder(placeholder, window, cx);
            }
            input.set_value(value.clone(), window, cx);
            input.select(selection.unwrap_or(0..value.len()), cx);
            input
        });
        if let Some(validate) = &self.validate {
            let outcome = validate(value.as_ref(), cx);
            input.update(cx, |input, cx| input.set_error(outcome.err(), cx));
        }
        let validator = self.validate.clone();
        let on_cancel_for_escape = self.on_cancel.clone();
        let window_handle = window.window_handle();
        let field = input.downgrade();
        cx.subscribe(&input, move |_, event: &TextInputEvent, cx| match event {
            TextInputEvent::Changed => {
                if let Some(validator) = &validator {
                    let Some(field) = field.upgrade() else {
                        return;
                    };
                    let text = field.read(cx).value(cx);
                    let outcome = validator(text.as_ref(), cx);
                    field.update(cx, |field, cx| field.set_error(outcome.err(), cx));
                }
            }
            TextInputEvent::Cancelled => {
                // The input's own Escape action does not bubble to the dialog's
                // Cancel action. Close after the current window dispatch,
                // including the owner's cleanup.
                let on_cancel = on_cancel_for_escape.clone();
                cx.defer(move |cx| {
                    let _ = window_handle.update(cx, |_, window, cx| {
                        if let Some(on_cancel) = &on_cancel {
                            on_cancel(window, cx);
                        }
                        window.close_dialog(cx);
                    });
                });
            }
            TextInputEvent::Submitted { .. } => {}
        })
        .detach();
        let on_submit: SubmitHandler = Rc::new(on_submit);
        let validate = self.validate.clone();
        let warning = self.warning.clone();
        let on_cancel = self.on_cancel.clone();
        let first_render = Rc::new(Cell::new(true));
        let field = input.clone();
        window.open_dialog(cx, move |dialog, window, cx| {
            if first_render.replace(false) {
                let handle = field.focus_handle(cx);
                window.focus(&handle, cx);
            }
            let shell = Theme::current(cx).shell;
            let (field_for_ok, on_submit, required) =
                (field.clone(), Rc::clone(&on_submit), required.clone());
            let validate_for_ok = validate.clone();
            let on_cancel = on_cancel.clone();
            let confirm_disabled =
                field.read(cx).error().is_some() || field.read(cx).value(cx).trim().is_empty();
            let warning = warning
                .as_ref()
                .and_then(|warning| warning(field.read(cx).value(cx).as_ref(), cx));
            dialog
                .title(title.clone())
                .w(px(shell.dialog_width))
                .close_button(false)
                .children(description.clone().map(|description| {
                    div()
                        .text_size(px(shell.ui_font_size))
                        .text_color(shell.text_muted)
                        .child(description)
                }))
                .child(field.clone())
                .children(warning.map(|warning| {
                    div()
                        .text_size(px(shell.ui_font_size_small))
                        .text_color(shell.warning)
                        .child(warning)
                }))
                .on_ok(move |_, window, cx| {
                    let text = field_for_ok.read(cx).value(cx);
                    let outcome = if text.trim().is_empty() {
                        Err(required.clone())
                    } else if let Some(validate) = &validate_for_ok {
                        match validate(&text, cx) {
                            Ok(()) => on_submit(&text, window, cx),
                            Err(message) => Err(message),
                        }
                    } else {
                        on_submit(&text, window, cx)
                    };
                    match outcome {
                        Ok(PromptDecision::Close) => true,
                        Ok(PromptDecision::KeepOpen) => false,
                        Err(message) => {
                            field_for_ok.update(cx, |field, cx| field.set_error(Some(message), cx));
                            false
                        }
                    }
                })
                .on_cancel(move |_, window, cx| {
                    if let Some(on_cancel) = &on_cancel {
                        on_cancel(window, cx);
                    }
                    true
                })
                .footer(footer(
                    cancel.clone(),
                    confirm.clone(),
                    false,
                    confirm_disabled,
                    None,
                    None,
                    None,
                ))
        });
        input
    }
}

/// Cancel on the left, the confirming action on the right.
fn footer(
    cancel: SharedString,
    confirm: SharedString,
    danger: bool,
    confirm_disabled: bool,
    cancel_focus: Option<FocusHandle>,
    explicit_confirm: Option<Rc<Cell<bool>>>,
    extra: Option<ConfirmAction>,
) -> DialogFooter {
    let confirm_button = ComponentButton::new(CONFIRM_BUTTON)
        .label(confirm)
        .disabled(confirm_disabled);
    let confirm_button = if let Some(clicked) = explicit_confirm {
        confirm_button.on_click(move |_, _, _| clicked.set(true))
    } else {
        confirm_button
    };
    let confirm_button = if danger {
        confirm_button.danger()
    } else {
        confirm_button.primary()
    };
    let mut footer = DialogFooter::new().child(DialogClose::new().trigger(move |button| {
        let button = button.label(cancel);
        if let Some(focus) = cancel_focus {
            button.track_focus(&focus)
        } else {
            button
        }
    }));
    if let Some(ConfirmAction { label, run }) = extra {
        footer = footer.child(ComponentButton::new(EXTRA_BUTTON).label(label).on_click(
            move |_, window, cx| {
                window.close_dialog(cx);
                run(window, cx);
            },
        ));
    }
    footer.child(DialogAction::new().child(confirm_button))
}

/// Closes the topmost dialog of `window`, as Cancel would.
pub fn close_dialog(window: &mut Window, cx: &mut App) {
    window.close_dialog(cx);
}

/// Whether `window` shows a dialog that accepts input.
#[must_use]
pub fn has_dialog(window: &mut Window, cx: &mut App) -> bool {
    window.has_active_dialog(cx)
}
