//! Frontmatter to Pandoc `meta`.

use serde_json::{Map, Value};
use yaml_rust2::{Yaml, YamlLoader};

use super::node;

/// Nesting beyond which metadata values degrade to empty strings.
const MAX_DEPTH: usize = 64;

/// Parses a YAML frontmatter body into a meta map. `None` when the YAML is
/// invalid or its top level is not a mapping; an empty body is an empty map.
pub(super) fn from_yaml(body: &str) -> Option<Map<String, Value>> {
    let documents = YamlLoader::load_from_str(body).ok()?;
    match documents.first() {
        None | Some(Yaml::Null) => Some(Map::new()),
        Some(Yaml::Hash(hash)) => Some(yaml_map(hash, 0)),
        Some(_) => None,
    }
}

fn yaml_key(key: &Yaml) -> Option<String> {
    match key {
        Yaml::String(text) | Yaml::Real(text) => Some(text.clone()),
        Yaml::Integer(number) => Some(number.to_string()),
        Yaml::Boolean(flag) => Some(flag.to_string()),
        _ => None,
    }
}

fn yaml_map(hash: &yaml_rust2::yaml::Hash, depth: usize) -> Map<String, Value> {
    hash.iter()
        .filter_map(|(key, value)| Some((yaml_key(key)?, yaml_value(value, depth + 1))))
        .collect()
}

fn yaml_value(value: &Yaml, depth: usize) -> Value {
    if depth > MAX_DEPTH {
        return node::meta_string("");
    }
    match value {
        Yaml::String(text) | Yaml::Real(text) => node::meta_string(text),
        Yaml::Integer(number) => node::meta_string(&number.to_string()),
        Yaml::Boolean(flag) => node::meta_bool(*flag),
        Yaml::Array(items) => node::meta_list(
            items
                .iter()
                .map(|item| yaml_value(item, depth + 1))
                .collect(),
        ),
        Yaml::Hash(hash) => node::meta_map(yaml_map(hash, depth)),
        Yaml::Null | Yaml::Alias(_) | Yaml::BadValue => node::meta_string(""),
    }
}

/// Parses a TOML frontmatter body into a meta map; `None` when invalid.
pub(super) fn from_toml(body: &str) -> Option<Map<String, Value>> {
    let table: toml::Table = body.parse().ok()?;
    Some(toml_map(&table, 0))
}

fn toml_map(table: &toml::Table, depth: usize) -> Map<String, Value> {
    table
        .iter()
        .map(|(key, value)| (key.clone(), toml_value(value, depth + 1)))
        .collect()
}

fn toml_value(value: &toml::Value, depth: usize) -> Value {
    if depth > MAX_DEPTH {
        return node::meta_string("");
    }
    match value {
        toml::Value::String(text) => node::meta_string(text),
        toml::Value::Integer(number) => node::meta_string(&number.to_string()),
        toml::Value::Float(number) => node::meta_string(&number.to_string()),
        toml::Value::Datetime(date) => node::meta_string(&date.to_string()),
        toml::Value::Boolean(flag) => node::meta_bool(*flag),
        toml::Value::Array(items) => node::meta_list(
            items
                .iter()
                .map(|item| toml_value(item, depth + 1))
                .collect(),
        ),
        toml::Value::Table(table) => node::meta_map(toml_map(table, depth)),
    }
}
