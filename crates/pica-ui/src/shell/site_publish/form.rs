//! The settings form, built from a target's [`ConfigSchema`]. Nothing here
//! knows a particular target: each field becomes a text input, a segmented
//! choice or a checkbox by its kind, and the values come back as
//! [`ConfigValues`].

use gpui::{
    AppContext as _, Context, Div, Entity, ParentElement, SharedString, Styled, Window, div, px,
};
use pica_publish::{Choice, ConfigSchema, ConfigValues, Field, FieldKind};

use super::wizard::PublishWizard;
use crate::components::{Button, ButtonKind, Checkbox, SegmentedControl, TextInput};
use crate::{Theme, i18n};

enum Input {
    Text(Entity<TextInput>),
    Choice(&'static [Choice], usize),
    Flag(bool),
}

struct FieldInput {
    field: Field,
    input: Input,
}

/// The inputs of one target's settings.
pub(super) struct Form {
    fields: Vec<FieldInput>,
    show_advanced: bool,
}

impl Form {
    /// Inputs for every field of `schema`, filled with `values`. Secret fields
    /// have no input: a secret is never typed into settings.
    pub(super) fn new(
        schema: &ConfigSchema,
        values: &ConfigValues,
        window: &mut Window,
        cx: &mut Context<PublishWizard>,
    ) -> Self {
        let fields = schema
            .fields
            .iter()
            .filter(|field| field.kind != FieldKind::Secret)
            .map(|field| FieldInput {
                field: *field,
                input: Self::input(field, values, window, cx),
            })
            .collect();
        Self {
            fields,
            show_advanced: false,
        }
    }

    fn input(
        field: &Field,
        values: &ConfigValues,
        window: &mut Window,
        cx: &mut Context<PublishWizard>,
    ) -> Input {
        match field.kind {
            FieldKind::Flag => Input::Flag(values.flag(field.key)),
            FieldKind::Choice(choices) => {
                let chosen = choices
                    .iter()
                    .position(|choice| choice.value == values.text(field.key))
                    .unwrap_or(0);
                Input::Choice(choices, chosen)
            }
            FieldKind::Text | FieldKind::Url | FieldKind::Secret => {
                let value = values.text(field.key).to_owned();
                let label = field.label;
                Input::Text(cx.new(|cx| {
                    let mut input = TextInput::new(window, cx).aria_label(i18n::tr(label));
                    input.set_value(value, window, cx);
                    input
                }))
            }
        }
    }

    /// What the inputs hold now.
    pub(super) fn values(&self, cx: &gpui::App) -> ConfigValues {
        let mut values = ConfigValues::new();
        for FieldInput { field, input } in &self.fields {
            match input {
                Input::Text(input) => {
                    values.set_text(field.key, input.read(cx).value(cx).trim());
                }
                Input::Choice(choices, chosen) => {
                    if let Some(choice) = choices.get(*chosen) {
                        values.set_text(field.key, choice.value);
                    }
                }
                Input::Flag(flag) => values.set_flag(field.key, *flag),
            }
        }
        values
    }

    /// Unchecks the fields meant for one run only, such as replacing history.
    pub(super) fn clear_one_shots(&mut self) {
        for entry in &mut self.fields {
            if entry.field.one_shot
                && let Input::Flag(flag) = &mut entry.input
            {
                *flag = false;
            }
        }
    }

    /// Whether the form has settings behind "Advanced options".
    pub(super) fn has_advanced(&self) -> bool {
        self.fields.iter().any(|entry| entry.field.advanced)
    }

    pub(super) fn toggle_advanced(&mut self) {
        self.show_advanced = !self.show_advanced;
    }

    fn set_choice(&mut self, index: usize, choice: usize) {
        if let Some(Input::Choice(_, chosen)) =
            self.fields.get_mut(index).map(|entry| &mut entry.input)
        {
            *chosen = choice;
        }
    }

    fn set_flag(&mut self, index: usize, value: bool) {
        if let Some(Input::Flag(flag)) = self.fields.get_mut(index).map(|entry| &mut entry.input) {
            *flag = value;
        }
    }
}

impl PublishWizard {
    pub(super) fn form_view(&self, cx: &mut Context<Self>) -> Div {
        let shell = Theme::current(cx).shell;
        let mut view = div().flex().flex_col().gap(px(shell.space_sm));
        let Some(form) = &self.form else {
            return view;
        };
        for (index, entry) in form.fields.iter().enumerate() {
            if entry.field.advanced && !form.show_advanced {
                continue;
            }
            view = view.child(self.field_view(index, entry, cx));
        }
        if form.has_advanced() {
            view = view.child(
                div().child(
                    Button::new("publish-site-advanced")
                        .kind(ButtonKind::Ghost)
                        .label(i18n::tr("site_publish.advanced"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(form) = &mut this.form {
                                form.toggle_advanced();
                            }
                            cx.notify();
                        })),
                ),
            );
        }
        view
    }

    fn field_view(&self, index: usize, entry: &FieldInput, cx: &mut Context<Self>) -> Div {
        let id: SharedString = format!("publish-site-{}", entry.field.key).into();
        let label = i18n::tr(entry.field.label);
        match &entry.input {
            Input::Text(input) => div().child(label).child(input.clone()),
            Input::Choice(choices, chosen) => {
                let view = cx.entity();
                let mut control = SegmentedControl::new(id);
                for choice in *choices {
                    control = control.option(i18n::tr(choice.label));
                }
                div().child(control.selected(*chosen).on_change(move |picked, _, cx| {
                    view.update(cx, |this, cx| {
                        if let Some(form) = &mut this.form {
                            form.set_choice(index, picked);
                        }
                        cx.notify();
                    });
                }))
            }
            Input::Flag(flag) => {
                let view = cx.entity();
                div().child(Checkbox::new(id).checked(*flag).label(label).on_change(
                    move |checked, _, cx| {
                        view.update(cx, |this, cx| {
                            if let Some(form) = &mut this.form {
                                form.set_flag(index, checked);
                            }
                            cx.notify();
                        });
                    },
                ))
            }
        }
    }
}
