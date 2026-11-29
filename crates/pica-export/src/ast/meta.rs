//! Projecting normalized frontmatter into Pandoc `meta`.

use serde_json::{Map, Value};

use super::node;

pub(super) fn to_pandoc(map: Map<String, Value>) -> Map<String, Value> {
    map.into_iter()
        .map(|(key, value)| (key, meta_value(value)))
        .collect()
}

fn meta_value(value: Value) -> Value {
    match value {
        Value::String(text) => node::meta_string(&text),
        Value::Bool(flag) => node::meta_bool(flag),
        Value::Array(items) => node::meta_list(items.into_iter().map(meta_value).collect()),
        Value::Object(map) => node::meta_map(to_pandoc(map)),
        Value::Number(number) => node::meta_string(&number.to_string()),
        Value::Null => node::meta_string(""),
    }
}
