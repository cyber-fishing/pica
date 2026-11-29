//! Frontmatter metadata and structural updates over the shared Markdown CST.
//!
//! The Markdown block and its replacement range always come from
//! `pica-markdown`; YAML/TOML parsers only interpret the body of that block.

use pica_buffer::{BufferOffset, TextEdit, TextSource};
use pica_markdown::SyntaxKind;
use pica_markdown::cst::{child_of_kind, text_without_prefixes};
use pica_markdown::{RedNode, SyntaxTree};
use serde_json::{Map, Value};
use yaml_rust2::{Yaml, YamlEmitter, YamlLoader};

/// The nesting limit shared with metadata indexing and export.
const MAX_DEPTH: usize = 64;

/// Why frontmatter could not be rewritten safely.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FrontmatterError {
    /// An existing block is open, malformed or not a key/value map.
    #[error("existing frontmatter is not a closed, valid YAML/TOML map")]
    InvalidExisting,
    /// A patch key is empty or nested deeper than the metadata limit.
    #[error("invalid frontmatter patch: {0}")]
    InvalidPatch(String),
    /// A JSON value cannot be represented by the existing TOML block.
    #[error("frontmatter value is not representable in TOML: {0}")]
    Toml(String),
    /// Serializing YAML failed.
    #[error("cannot serialize YAML frontmatter: {0}")]
    Yaml(String),
}

/// Whether the document opens with a front matter block, closed or not.
#[must_use]
pub fn has_frontmatter(tree: &SyntaxTree) -> bool {
    frontmatter_block(tree).is_some()
}

/// The parsed closed YAML/TOML metadata map of the leading frontmatter block.
/// Missing, open, malformed and non-map blocks all return `None`.
#[must_use]
pub fn frontmatter_metadata(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
) -> Option<Map<String, Value>> {
    let block = frontmatter_block(tree)?;
    child_of_kind(&block, SyntaxKind::CloseFence)?;
    let body = frontmatter_body(source, &block);
    if is_toml(source, &block) {
        let table: toml::Table = body.parse().ok()?;
        Some(toml_map(&table, 0))
    } else {
        let documents = YamlLoader::load_from_str(&body).ok()?;
        match documents.first() {
            None | Some(Yaml::Null) => Some(Map::new()),
            Some(Yaml::Hash(hash)) => Some(yaml_map(hash, 0)),
            Some(_) => None,
        }
    }
}

/// Builds one whole-block replacement (or an insertion at byte zero) that
/// applies a recursive `patch` and removes top-level `remove_keys`.
///
/// Existing TOML stays TOML; all other frontmatter uses YAML. The Markdown body
/// is outside the returned edit and therefore remains byte-for-byte untouched.
/// Invalid existing metadata is rejected rather than discarded. The original
/// line-ending style and a UTF-8 BOM (which is not part of the rope) are kept.
///
/// # Errors
///
/// Returns [`FrontmatterError`] for malformed existing metadata or patch values.
pub fn frontmatter_rewrite(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    patch: &Map<String, Value>,
    remove_keys: &[String],
) -> Result<Option<TextEdit>, FrontmatterError> {
    if patch.is_empty() && remove_keys.is_empty() {
        return Ok(None);
    }
    validate_patch(patch, 0)?;
    if remove_keys.iter().any(|key| key.is_empty()) {
        return Err(FrontmatterError::InvalidPatch(
            "remove_keys contains an empty key".to_owned(),
        ));
    }
    let existing = frontmatter_block(tree);
    let newline_source = existing.as_ref().map_or_else(
        || source.slice(BufferOffset::ZERO..source.end()).into_owned(),
        |block| text_without_prefixes(source, block),
    );
    let newline = if newline_source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    if let Some(block) = existing {
        if child_of_kind(&block, SyntaxKind::CloseFence).is_none() {
            return Err(FrontmatterError::InvalidExisting);
        }
        let toml = is_toml(source, &block);
        let body = if toml {
            rewrite_toml(&frontmatter_body(source, &block), patch, remove_keys)?
        } else {
            rewrite_yaml(&frontmatter_body(source, &block), patch, remove_keys)?
        };
        let fence = if toml { "+++" } else { "---" };
        let replacement = format!(
            "{fence}{newline}{}{fence}{newline}",
            with_newline(&body, newline)
        );
        return Ok(Some(TextEdit::replace(block.range(), replacement)));
    }
    let body = emit_yaml(&patch_to_yaml(patch, 0)?)?;
    Ok(Some(TextEdit::insert(
        pica_buffer::BufferOffset::ZERO,
        format!(
            "---{newline}{}---{newline}{newline}",
            with_newline(&body, newline)
        ),
    )))
}

fn frontmatter_block(tree: &SyntaxTree) -> Option<RedNode> {
    tree.root()
        .child_nodes()
        .find(|node| node.kind() == SyntaxKind::Frontmatter)
}

fn frontmatter_body(source: &(impl TextSource + ?Sized), block: &RedNode) -> String {
    child_of_kind(block, SyntaxKind::FrontmatterBody)
        .map(|body| text_without_prefixes(source, &body))
        .unwrap_or_default()
}

fn is_toml(source: &(impl TextSource + ?Sized), block: &RedNode) -> bool {
    child_of_kind(block, SyntaxKind::OpenFence)
        .is_some_and(|fence| text_without_prefixes(source, &fence).starts_with('+'))
}

fn rewrite_yaml(
    body: &str,
    patch: &Map<String, Value>,
    remove_keys: &[String],
) -> Result<String, FrontmatterError> {
    let documents =
        YamlLoader::load_from_str(body).map_err(|_| FrontmatterError::InvalidExisting)?;
    let mut metadata = match documents.first() {
        None | Some(Yaml::Null) => Yaml::Hash(yaml_rust2::yaml::Hash::new()),
        Some(Yaml::Hash(hash)) => Yaml::Hash(hash.clone()),
        Some(_) => return Err(FrontmatterError::InvalidExisting),
    };
    let Yaml::Hash(map) = &mut metadata else {
        return Err(FrontmatterError::InvalidExisting);
    };
    for key in remove_keys {
        map.remove(&Yaml::String(key.clone()));
    }
    merge_yaml(map, patch, 0)?;
    emit_yaml(&metadata)
}

fn merge_yaml(
    target: &mut yaml_rust2::yaml::Hash,
    patch: &Map<String, Value>,
    depth: usize,
) -> Result<(), FrontmatterError> {
    for (key, value) in patch {
        let key = Yaml::String(key.clone());
        if let (Some(Yaml::Hash(existing)), Value::Object(incoming)) = (target.get_mut(&key), value)
        {
            merge_yaml(existing, incoming, depth + 1)?;
        } else {
            target.insert(key, json_to_yaml(value, depth + 1)?);
        }
    }
    Ok(())
}

fn patch_to_yaml(patch: &Map<String, Value>, depth: usize) -> Result<Yaml, FrontmatterError> {
    if depth > MAX_DEPTH {
        return Err(FrontmatterError::InvalidPatch(
            "metadata nesting exceeds 64 levels".to_owned(),
        ));
    }
    Ok(Yaml::Hash(
        patch
            .iter()
            .map(|(key, value)| Ok((Yaml::String(key.clone()), json_to_yaml(value, depth + 1)?)))
            .collect::<Result<_, FrontmatterError>>()?,
    ))
}

fn json_to_yaml(value: &Value, depth: usize) -> Result<Yaml, FrontmatterError> {
    if depth > MAX_DEPTH {
        return Err(FrontmatterError::InvalidPatch(
            "metadata nesting exceeds 64 levels".to_owned(),
        ));
    }
    Ok(match value {
        Value::Null => Yaml::Null,
        Value::Bool(value) => Yaml::Boolean(*value),
        Value::Number(number) => {
            if let Some(value) = number.as_i64() {
                Yaml::Integer(value)
            } else if number.as_u64().is_some() {
                // YAML's integer representation is signed; do not round a large
                // unsigned JSON integer through f64.
                Yaml::String(number.to_string())
            } else {
                Yaml::Real(number.to_string())
            }
        }
        Value::String(value) => Yaml::String(value.clone()),
        Value::Array(items) => Yaml::Array(
            items
                .iter()
                .map(|item| json_to_yaml(item, depth + 1))
                .collect::<Result<_, _>>()?,
        ),
        Value::Object(map) => patch_to_yaml(map, depth + 1)?,
    })
}

fn emit_yaml(metadata: &Yaml) -> Result<String, FrontmatterError> {
    let mut output = String::new();
    YamlEmitter::new(&mut output)
        .dump(metadata)
        .map_err(|error| FrontmatterError::Yaml(error.to_string()))?;
    // yaml-rust emits a YAML document marker; the Markdown fence already has it.
    if let Some(rest) = output.strip_prefix("---\n") {
        output = rest.to_owned();
    }
    Ok(output)
}

fn rewrite_toml(
    body: &str,
    patch: &Map<String, Value>,
    remove_keys: &[String],
) -> Result<String, FrontmatterError> {
    let mut metadata: toml::Table = body
        .parse()
        .map_err(|_| FrontmatterError::InvalidExisting)?;
    for key in remove_keys {
        metadata.remove(key);
    }
    merge_toml(&mut metadata, patch, 0)?;
    toml::to_string(&metadata).map_err(|error| FrontmatterError::Toml(error.to_string()))
}

fn merge_toml(
    target: &mut toml::Table,
    patch: &Map<String, Value>,
    depth: usize,
) -> Result<(), FrontmatterError> {
    if depth > MAX_DEPTH {
        return Err(FrontmatterError::InvalidPatch(
            "metadata nesting exceeds 64 levels".to_owned(),
        ));
    }
    for (key, value) in patch {
        if let (Some(toml::Value::Table(existing)), Value::Object(incoming)) =
            (target.get_mut(key), value)
        {
            merge_toml(existing, incoming, depth + 1)?;
        } else {
            let converted = toml::Value::try_from(value.clone())
                .map_err(|error| FrontmatterError::Toml(error.to_string()))?;
            target.insert(key.clone(), converted);
        }
    }
    Ok(())
}

fn validate_patch(patch: &Map<String, Value>, depth: usize) -> Result<(), FrontmatterError> {
    if depth > MAX_DEPTH {
        return Err(FrontmatterError::InvalidPatch(
            "metadata nesting exceeds 64 levels".to_owned(),
        ));
    }
    for (key, value) in patch {
        if key.is_empty() {
            return Err(FrontmatterError::InvalidPatch(
                "patch contains an empty key".to_owned(),
            ));
        }
        validate_value(value, depth)?;
    }
    Ok(())
}

fn validate_value(value: &Value, depth: usize) -> Result<(), FrontmatterError> {
    if depth > MAX_DEPTH {
        return Err(FrontmatterError::InvalidPatch(
            "metadata nesting exceeds 64 levels".to_owned(),
        ));
    }
    match value {
        Value::Object(map) => validate_patch(map, depth + 1),
        Value::Array(items) => {
            for item in items {
                validate_value(item, depth + 1)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn with_newline(body: &str, newline: &str) -> String {
    let normalized = body.replace("\r\n", "\n");
    let terminated = normalized.strip_suffix('\n').unwrap_or(&normalized);
    if newline == "\n" {
        format!("{terminated}\n")
    } else {
        format!("{}\r\n", terminated.replace('\n', newline))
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
    if depth > MAX_DEPTH {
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
    if depth > MAX_DEPTH {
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
