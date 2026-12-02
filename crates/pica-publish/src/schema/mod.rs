//! The settings a target needs, described as data so that a host can build the
//! form without knowing the target.

use crate::values::{ConfigError, ConfigValues, Value};

/// One choice of a [`FieldKind::Choice`] field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choice {
    /// The stored value.
    pub value: &'static str,
    /// The interface string key shown to the user.
    pub label: &'static str,
}

/// What a field holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldKind {
    /// Free text.
    Text,
    /// A public http or https address.
    Url,
    /// Yes or no.
    Flag,
    /// One of a fixed list.
    Choice(&'static [Choice]),
    /// A secret (token, password). It is asked for and handed to the
    /// credential store; it can never be part of [`ConfigValues`].
    Secret,
}

/// A field's value when the user has not set one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Initial {
    /// Empty text, no choice, `false`.
    Empty,
    /// This text or choice.
    Text(&'static str),
    /// This yes/no value.
    Flag(bool),
}

/// One setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Field {
    /// The key in [`ConfigValues`].
    pub key: &'static str,
    /// The interface string key of the label.
    pub label: &'static str,
    /// What the field holds.
    pub kind: FieldKind,
    /// The field may not be empty.
    pub required: bool,
    /// The form shows it only after the user asks for advanced settings. Like
    /// a one-shot value it is not kept with the target, so nothing hidden in
    /// the form can be set in advance by a stored state file.
    pub advanced: bool,
    /// The value is meant for one run: it is not kept with the target (for
    /// example "replace the remote history").
    pub one_shot: bool,
    /// The value before the user sets one.
    pub initial: Initial,
}

impl Field {
    /// An optional, plain text field.
    #[must_use]
    pub const fn text(key: &'static str, label: &'static str) -> Self {
        Self {
            key,
            label,
            kind: FieldKind::Text,
            required: false,
            advanced: false,
            one_shot: false,
            initial: Initial::Empty,
        }
    }

    /// The same field with another kind.
    #[must_use]
    pub const fn kind(mut self, kind: FieldKind) -> Self {
        self.kind = kind;
        self
    }

    /// The same field, required.
    #[must_use]
    pub const fn required(mut self) -> Self {
        self.required = true;
        self
    }

    /// The same field, shown among the advanced settings.
    #[must_use]
    pub const fn advanced(mut self) -> Self {
        self.advanced = true;
        self
    }

    /// The same field, not kept between runs.
    #[must_use]
    pub const fn one_shot(mut self) -> Self {
        self.one_shot = true;
        self
    }

    /// The same field with an initial value.
    #[must_use]
    pub const fn initial(mut self, initial: Initial) -> Self {
        self.initial = initial;
        self
    }

    /// Whether the value is kept with the target between runs.
    const fn kept(&self) -> bool {
        !self.one_shot && !self.advanced
    }
}

/// The fields of a target's settings form, in display order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConfigSchema {
    /// The fields.
    pub fields: Vec<Field>,
}

impl ConfigSchema {
    /// The values every field has before the user sets anything.
    #[must_use]
    pub fn initial_values(&self) -> ConfigValues {
        let mut values = ConfigValues::new();
        for field in &self.fields {
            match (field.kind, field.initial) {
                (FieldKind::Secret, _) | (_, Initial::Empty) => {}
                (FieldKind::Flag, Initial::Flag(flag)) => values.set_flag(field.key, flag),
                (_, Initial::Text(text)) => values.set_text(field.key, text),
                (_, Initial::Flag(_)) => {}
            }
        }
        values
    }

    /// Checks `values` and returns them normalised: text trimmed, empty
    /// optional text dropped, missing yes/no fields filled in.
    ///
    /// # Errors
    ///
    /// The first [`ConfigError`] found: an unknown key, a value of the wrong
    /// kind, a secret, an empty required field, a value that is not a choice,
    /// or an address that is not a plain public http(s) address.
    pub fn validate(&self, values: &ConfigValues) -> Result<ConfigValues, ConfigError> {
        for (key, _) in values.iter() {
            if !self.fields.iter().any(|field| field.key == key) {
                return Err(ConfigError::UnknownField {
                    key: key.to_owned(),
                });
            }
        }
        let mut checked = ConfigValues::new();
        for field in &self.fields {
            self.check_field(field, values, &mut checked)?;
        }
        Ok(checked)
    }

    /// `values` without the one-shot and advanced fields, to keep with the
    /// target.
    #[must_use]
    pub fn remembered(&self, values: &ConfigValues) -> ConfigValues {
        let mut kept = values.clone();
        for field in self.fields.iter().filter(|field| !field.kept()) {
            kept.remove(field.key);
        }
        kept
    }

    /// Settings read back from the publish state, as a form may start with
    /// them. The stored file is not trusted: fields that are never remembered
    /// (one-shot and advanced) start at their initial value whatever the file
    /// says, and the rest must pass [`ConfigSchema::validate`].
    ///
    /// # Errors
    ///
    /// The [`ConfigError`] of [`ConfigSchema::validate`].
    pub fn restore(&self, stored: &ConfigValues) -> Result<ConfigValues, ConfigError> {
        let mut values = self.validate(&self.remembered(stored))?;
        let initial = self.initial_values();
        for field in self.fields.iter().filter(|field| !field.kept()) {
            match initial.get(field.key) {
                Some(Value::Flag(flag)) => values.set_flag(field.key, *flag),
                Some(Value::Text(text)) => values.set_text(field.key, text.clone()),
                None => values.remove(field.key),
            }
        }
        Ok(values)
    }

    fn check_field(
        &self,
        field: &Field,
        values: &ConfigValues,
        checked: &mut ConfigValues,
    ) -> Result<(), ConfigError> {
        let key = field.key.to_owned();
        match (field.kind, values.get(field.key)) {
            (FieldKind::Secret, Some(_)) => Err(ConfigError::SecretInValues { key }),
            (FieldKind::Secret, None) => Ok(()),
            (FieldKind::Flag, Some(Value::Flag(flag))) => {
                checked.set_flag(field.key, *flag);
                Ok(())
            }
            (FieldKind::Flag, Some(Value::Text(_))) | (_, Some(Value::Flag(_))) => {
                Err(ConfigError::WrongKind { key })
            }
            (FieldKind::Flag, None) => {
                checked.set_flag(field.key, matches!(field.initial, Initial::Flag(true)));
                Ok(())
            }
            (kind, given) => {
                let text = match given {
                    Some(Value::Text(text)) => text.trim(),
                    _ => "",
                };
                check_text(field, kind, text, checked)
            }
        }
    }
}

fn check_text(
    field: &Field,
    kind: FieldKind,
    text: &str,
    checked: &mut ConfigValues,
) -> Result<(), ConfigError> {
    let key = field.key.to_owned();
    if text.is_empty() {
        return if field.required {
            Err(ConfigError::Missing { key })
        } else {
            Ok(())
        };
    }
    match kind {
        FieldKind::Choice(choices) if !choices.iter().any(|choice| choice.value == text) => {
            return Err(ConfigError::NotAChoice { key });
        }
        FieldKind::Url if !is_public_web_address(text) => {
            return Err(ConfigError::InvalidUrl { key });
        }
        _ => {}
    }
    checked.set_text(field.key, text);
    Ok(())
}

fn is_public_web_address(text: &str) -> bool {
    url::Url::parse(text).is_ok_and(|url| {
        matches!(url.scheme(), "https" | "http")
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
    })
}

#[cfg(test)]
mod tests;
