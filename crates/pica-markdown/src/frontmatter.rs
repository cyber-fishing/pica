//! Read-only YAML and TOML metadata from the Markdown CST.

use pica_buffer::TextSource;
use serde_json::{Map, Value};
use yaml_rust2::{Yaml, YamlLoader};

use crate::cst::{child_of_kind, text_without_prefixes};
use crate::{RedNode, SyntaxKind};

/// The supported depth of metadata values. Reading degrades deeper values to
/// empty strings. Editors can use the same limit when accepting new values.
pub const MAX_METADATA_DEPTH: usize = 64;

/// The format indicated by a frontmatter block's opening fence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrontmatterFormat {
    /// YAML, fenced with `---`.
    Yaml,
    /// TOML, fenced with `+++`.
    Toml,
}

/// The source of a closed frontmatter block, ready to read or edit.
#[derive(Debug)]
pub struct Frontmatter {
    /// The format of this block.
    pub format: FrontmatterFormat,
    /// The body text, excluding the fences.
    pub body: String,
}

impl Frontmatter {
    /// Reads a frontmatter node, returning `None` if the node is not a closed
    /// frontmatter block. The body is returned even if it contains invalid data.
    #[must_use]
    pub fn read(source: &(impl TextSource + ?Sized), block: &RedNode) -> Option<Self> {
        if block.kind() != SyntaxKind::Frontmatter {
            return None;
        }
        child_of_kind(block, SyntaxKind::CloseFence)?;
        let format = if child_of_kind(block, SyntaxKind::OpenFence)
            .is_some_and(|fence| text_without_prefixes(source, &fence).starts_with('+'))
        {
            FrontmatterFormat::Toml
        } else {
            FrontmatterFormat::Yaml
        };
        let body = child_of_kind(block, SyntaxKind::FrontmatterBody)
            .map(|body| text_without_prefixes(source, &body))
            .unwrap_or_default();
        Some(Self { format, body })
    }

    /// Returns a normalized metadata map. Scalars other than booleans are
    /// rendered as strings. Invalid or non-map bodies return `None`.
    #[must_use]
    pub fn metadata(&self) -> Option<Map<String, Value>> {
        match self.format {
            FrontmatterFormat::Yaml => {
                let documents = YamlLoader::load_from_str(&self.body).ok()?;
                match documents.first() {
                    None | Some(Yaml::Null) => Some(Map::new()),
                    Some(Yaml::Hash(hash)) => Some(yaml_map(hash, 0)),
                    Some(_) => None,
                }
            }
            FrontmatterFormat::Toml => {
                let table: toml::Table = self.body.parse().ok()?;
                Some(toml_map(&table, 0))
            }
        }
    }
}

fn yaml_map(hash: &yaml_rust2::yaml::Hash, depth: usize) -> Map<String, Value> {
    hash.iter()
        .filter_map(|(key, value)| Some((yaml_key(key)?, yaml_value(value, depth + 1))))
        .collect()
}

fn yaml_key(key: &Yaml) -> Option<String> {
    match key {
        Yaml::String(text) | Yaml::Real(text) => Some(text.clone()),
        Yaml::Integer(number) => Some(number.to_string()),
        Yaml::Boolean(flag) => Some(flag.to_string()),
        _ => None,
    }
}

fn yaml_value(value: &Yaml, depth: usize) -> Value {
    if depth > MAX_METADATA_DEPTH {
        return Value::String(String::new());
    }
    match value {
        Yaml::String(text) | Yaml::Real(text) => Value::String(text.clone()),
        Yaml::Integer(number) => Value::String(number.to_string()),
        Yaml::Boolean(flag) => Value::Bool(*flag),
        Yaml::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| yaml_value(item, depth + 1))
                .collect(),
        ),
        Yaml::Hash(hash) => Value::Object(yaml_map(hash, depth)),
        Yaml::Null | Yaml::Alias(_) | Yaml::BadValue => Value::String(String::new()),
    }
}

fn toml_map(table: &toml::Table, depth: usize) -> Map<String, Value> {
    table
        .iter()
        .map(|(key, value)| (key.clone(), toml_value(value, depth + 1)))
        .collect()
}

fn toml_value(value: &toml::Value, depth: usize) -> Value {
    if depth > MAX_METADATA_DEPTH {
        return Value::String(String::new());
    }
    match value {
        toml::Value::String(text) => Value::String(text.clone()),
        toml::Value::Integer(number) => Value::String(number.to_string()),
        toml::Value::Float(number) => Value::String(number.to_string()),
        toml::Value::Datetime(date) => Value::String(date.to_string()),
        toml::Value::Boolean(flag) => Value::Bool(*flag),
        toml::Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| toml_value(item, depth + 1))
                .collect(),
        ),
        toml::Value::Table(table) => Value::Object(toml_map(table, depth)),
    }
}
