//! Modal dialogs: a confirmation and a one-field prompt.
//!
//! A dialog traps focus while open, closes on Escape or Cancel, confirms on
//! Enter, and gives focus back to whatever held it before it opened.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    App, AppContext as _, Entity, Focusable as _, ParentElement as _, SharedString, Styled as _,
    Window, div, px,
};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button as ComponentButton, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};

use super::{TextInput, UiStrings};
use crate::theme::Theme;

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
        }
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
        let on_confirm = Rc::new(on_confirm);
        window.open_dialog(cx, move |dialog, _, cx| {
            let shell = Theme::current(cx).shell;
            let on_confirm = Rc::clone(&on_confirm);
            dialog
                .title(title.clone())
                .w(px(shell.dialog_width))
                .close_button(false)
                .child(
                    div()
                        .text_size(px(shell.ui_font_size))
                        .text_color(shell.text_muted)
                        .child(message.clone()),
                )
                .on_ok(move |_, window, cx| {
                    on_confirm(window, cx);
                    true
                })
                .footer(footer(cancel.clone(), confirm.clone(), danger))
        });
    }
}

type SubmitHandler = Rc<dyn Fn(&str, &mut Window, &mut App) -> Result<(), SharedString>>;

/// Asks the user for one line of text, such as a file name.
#[derive(Clone, Debug)]
pub struct PromptDialog {
    title: SharedString,
    label: Option<SharedString>,
    value: SharedString,
    selection: Option<Range<usize>>,
    placeholder: Option<SharedString>,
    confirm_label: Option<SharedString>,
}

impl PromptDialog {
    /// An empty prompt titled `title`.
    #[must_use]
    pub fn new(title: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
            label: None,
            value: SharedString::default(),
            selection: None,
            placeholder: None,
            confirm_label: None,
        }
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

    /// Opens the prompt. On confirm, `on_submit` receives the text; an
    /// `Err` keeps the dialog open and shows the message under the field.
    /// An empty text is rejected before `on_submit` runs.
    pub fn open(
        self,
        window: &mut Window,
        cx: &mut App,
        on_submit: impl Fn(&str, &mut Window, &mut App) -> Result<(), SharedString> + 'static,
    ) -> Entity<TextInput> {
        let strings = UiStrings::current(cx);
        let confirm = self.confirm_label.unwrap_or(strings.ok);
        let cancel = strings.cancel;
        let required = strings.required;
        let Self {
            title,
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
        let on_submit: SubmitHandler = Rc::new(on_submit);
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
            dialog
                .title(title.clone())
                .w(px(shell.dialog_width))
                .close_button(false)
                .child(field.clone())
                .on_ok(move |_, window, cx| {
                    let text = field_for_ok.read(cx).value(cx);
                    let outcome = if text.trim().is_empty() {
                        Err(required.clone())
                    } else {
                        on_submit(&text, window, cx)
                    };
                    match outcome {
                        Ok(()) => true,
                        Err(message) => {
                            field_for_ok.update(cx, |field, cx| field.set_error(Some(message), cx));
                            false
                        }
                    }
                })
                .footer(footer(cancel.clone(), confirm.clone(), false))
        });
        input
    }
}

/// Cancel on the left, the confirming action on the right.
fn footer(cancel: SharedString, confirm: SharedString, danger: bool) -> DialogFooter {
    let confirm_button = ComponentButton::new(CONFIRM_BUTTON).label(confirm);
    let confirm_button = if danger {
        confirm_button.danger()
    } else {
        confirm_button.primary()
    };
    DialogFooter::new()
        .child(DialogClose::new().trigger(move |button| button.label(cancel)))
        .child(DialogAction::new().child(confirm_button))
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
