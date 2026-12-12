use pica_publish::{Choice, ConfigError, ConfigSchema, ConfigValues, Field, FieldKind};
use rune::TextEdit;

// ---------------------------------------------------------------------------
// Schema-Driven Dynamic Form (`SchemaFormState`)
// ---------------------------------------------------------------------------

pub(super) enum FormFieldValue {
    Text(Box<TextEdit>),
    Choice(&'static [Choice], usize),
    Flag(bool),
}

pub(super) struct FormEntry {
    pub(super) field: Field,
    pub(super) value: FormFieldValue,
}

/// Dynamic form state built purely from a target's [`ConfigSchema`].
pub(crate) struct SchemaFormState {
    pub(super) schema: ConfigSchema,
    pub(super) entries: Vec<FormEntry>,
    pub(super) show_advanced: bool,
}

impl SchemaFormState {
    /// Builds form controls for every field in `schema`, seeded from `values`.
    #[must_use]
    pub(crate) fn new(schema: &ConfigSchema, values: &ConfigValues) -> Self {
        let entries = schema
            .fields
            .iter()
            .map(|field| {
                let value = match field.kind {
                    FieldKind::Text | FieldKind::Url => {
                        FormFieldValue::Text(Box::new(TextEdit::new(values.text(field.key))))
                    }
                    FieldKind::Choice(choices) => {
                        let selected = choices
                            .iter()
                            .position(|c| c.value == values.text(field.key))
                            .unwrap_or(0);
                        FormFieldValue::Choice(choices, selected)
                    }
                    FieldKind::Flag => FormFieldValue::Flag(values.flag(field.key)),
                };
                FormEntry {
                    field: *field,
                    value,
                }
            })
            .collect();
        Self {
            schema: schema.clone(),
            entries,
            show_advanced: false,
        }
    }

    /// Collects settings as [`ConfigValues`].
    #[must_use]
    pub(crate) fn config_values(&self) -> ConfigValues {
        let mut values = ConfigValues::new();
        for entry in &self.entries {
            match &entry.value {
                FormFieldValue::Text(edit) => {
                    values.set_text(entry.field.key, edit.text.trim());
                }
                FormFieldValue::Choice(choices, idx) => {
                    if let Some(choice) = choices.get(*idx) {
                        values.set_text(entry.field.key, choice.value);
                    }
                }
                FormFieldValue::Flag(flag) => values.set_flag(entry.field.key, *flag),
            }
        }
        values
    }

    /// Validates fields via [`ConfigSchema::validate`].
    pub(crate) fn validate(&self) -> Result<ConfigValues, ConfigError> {
        self.schema.validate(&self.config_values())
    }

    /// Resets one-shot flags (such as "replace branch history").
    pub(crate) fn clear_one_shots(&mut self) {
        for entry in &mut self.entries {
            if entry.field.one_shot
                && let FormFieldValue::Flag(flag) = &mut entry.value
            {
                *flag = false;
            }
        }
    }

    #[must_use]
    pub(crate) fn has_advanced(&self) -> bool {
        self.entries.iter().any(|e| e.field.advanced)
    }

    pub(crate) fn toggle_advanced(&mut self) {
        self.show_advanced = !self.show_advanced;
    }

    pub(crate) fn set_choice(&mut self, key: &str, idx: usize) {
        for entry in &mut self.entries {
            if entry.field.key == key
                && let FormFieldValue::Choice(choices, selected) = &mut entry.value
                && idx < choices.len()
            {
                *selected = idx;
            }
        }
    }

    pub(crate) fn toggle_flag(&mut self, key: &str) {
        for entry in &mut self.entries {
            if entry.field.key == key
                && let FormFieldValue::Flag(flag) = &mut entry.value
            {
                *flag = !*flag;
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn set_text_value(&mut self, key: &str, text: &str) {
        for entry in &mut self.entries {
            if entry.field.key == key
                && let FormFieldValue::Text(edit) = &mut entry.value
            {
                **edit = TextEdit::new(text);
            }
        }
    }

    pub(super) fn edit_mut(&mut self, key: &str) -> Option<&mut TextEdit> {
        self.entries.iter_mut().find_map(|entry| {
            if entry.field.key != key {
                return None;
            }
            match &mut entry.value {
                FormFieldValue::Text(edit) => Some(edit.as_mut()),
                _ => None,
            }
        })
    }
}
