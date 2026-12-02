//! Setting values and the errors of checking them against a schema.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// One setting's value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Value {
    /// A yes/no setting.
    Flag(bool),
    /// Text, also the value chosen in a list of choices.
    Text(String),
}

/// The settings of one target, by field key.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ConfigValues(BTreeMap<String, Value>);

impl ConfigValues {
    /// No values.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets a text value.
    pub fn set_text(&mut self, key: &str, value: impl Into<String>) {
        self.0.insert(key.to_owned(), Value::Text(value.into()));
    }

    /// Sets a yes/no value.
    pub fn set_flag(&mut self, key: &str, value: bool) {
        self.0.insert(key.to_owned(), Value::Flag(value));
    }

    /// Removes a value.
    pub fn remove(&mut self, key: &str) {
        self.0.remove(key);
    }

    /// The value of `key`.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.0.get(key)
    }

    /// The text of `key`, empty when it is not set or not text.
    #[must_use]
    pub fn text(&self, key: &str) -> &str {
        match self.0.get(key) {
            Some(Value::Text(text)) => text,
            _ => "",
        }
    }

    /// The text of `key` when it is set and not empty.
    #[must_use]
    pub fn optional(&self, key: &str) -> Option<&str> {
        Some(self.text(key)).filter(|text| !text.is_empty())
    }

    /// The yes/no value of `key`, `false` when it is not set.
    #[must_use]
    pub fn flag(&self, key: &str) -> bool {
        matches!(self.0.get(key), Some(Value::Flag(true)))
    }

    /// Every key and value, by key.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.0.iter().map(|(key, value)| (key.as_str(), value))
    }

    /// Whether no value is set.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Why values do not fit a schema. Messages name the field, never its value:
/// a value may hold something private.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    /// The values have a key the schema does not.
    #[error("unknown setting {key}")]
    UnknownField {
        /// The field key.
        key: String,
    },
    /// The value is text where the field takes yes/no, or the other way round.
    #[error("setting {key} has the wrong kind of value")]
    WrongKind {
        /// The field key.
        key: String,
    },
    /// A required field is empty.
    #[error("setting {key} is required")]
    Missing {
        /// The field key.
        key: String,
    },
    /// The value is not one of the field's choices.
    #[error("setting {key} is not one of its choices")]
    NotAChoice {
        /// The field key.
        key: String,
    },
    /// The value is not a public http or https address without credentials,
    /// query or fragment.
    #[error("setting {key} must be a public http or https address without credentials")]
    InvalidUrl {
        /// The field key.
        key: String,
    },
    /// A secret field was given a value; secrets are only kept by the
    /// credential store, never in settings.
    #[error("setting {key} is a secret and cannot be stored with the settings")]
    SecretInValues {
        /// The field key.
        key: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_round_trip_through_json_with_cjk_keys_and_text() {
        let mut values = ConfigValues::new();
        values.set_text("标题", "笔记 🙂");
        values.set_flag("strict", true);
        let json = serde_json::to_string(&values).expect("serialise");
        let back: ConfigValues = serde_json::from_str(&json).expect("parse");
        assert_eq!(back, values);
        assert_eq!(back.text("标题"), "笔记 🙂");
        assert!(back.flag("strict"));
    }

    #[test]
    fn accessors_treat_missing_and_mismatched_values_as_empty() {
        let mut values = ConfigValues::new();
        values.set_flag("on", true);
        values.set_text("empty", "");
        assert_eq!(values.text("on"), "");
        assert!(!values.flag("empty"));
        assert_eq!(values.optional("empty"), None);
        assert_eq!(values.optional("absent"), None);
        values.remove("on");
        assert!(values.get("on").is_none());
        assert!(!values.is_empty());
        assert_eq!(values.iter().count(), 1);
    }

    #[test]
    fn errors_never_print_a_value() {
        let error = ConfigError::InvalidUrl {
            key: "url".to_owned(),
        };
        assert_eq!(
            error.to_string(),
            "setting url must be a public http or https address without credentials"
        );
    }
}
