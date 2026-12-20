//! Frontmatter metadata and structural updates over the shared Markdown CST.
//!
//! The Markdown block and its replacement range always come from
//! `pica-markdown`; YAML/TOML parsers only interpret the body of that block.

use pica_buffer::{BufferOffset, TextEdit, TextSource, Transaction};
use pica_markdown::SyntaxKind;
use pica_markdown::cst::{child_of_kind, text_without_prefixes};
use pica_markdown::frontmatter::{Frontmatter, FrontmatterFormat, MAX_METADATA_DEPTH};
use pica_markdown::{RedNode, SyntaxTree};
use serde_json::{Map, Value};
use yaml_rust2::{Yaml, YamlEmitter, YamlLoader};

mod yaml_draft;
use yaml_draft::yaml_draft_edits;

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
    /// The draft field is ambiguous or uses a scalar layout that cannot be
    /// replaced without disturbing the rest of the metadata.
    #[error("frontmatter draft field is not a single editable boolean state")]
    InvalidDraft,
}

/// The user-facing draft state of valid frontmatter.
///
/// Key names and boolean strings follow the website visibility rules. An
/// absent `draft` key is ready to publish; malformed or conflicting values are
/// unknown rather than silently interpreted as public.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrontmatterDraft {
    /// At least one case-insensitive `draft` value is true and none is unclear.
    Draft,
    /// No true or unclear `draft` value is present.
    Ready,
    /// Any `draft` value is not a recognized boolean, even alongside a true one.
    Unknown,
}

/// Interprets the case-insensitive `draft` fields of parsed frontmatter.
#[must_use]
pub fn frontmatter_draft(metadata: &Map<String, Value>) -> FrontmatterDraft {
    let mut draft = false;
    let mut unknown = false;
    for (name, value) in metadata {
        if !name.eq_ignore_ascii_case("draft") {
            continue;
        }
        match boolean_flag(value) {
            Some(true) => draft = true,
            Some(false) => {}
            None => unknown = true,
        }
    }
    if unknown {
        FrontmatterDraft::Unknown
    } else if draft {
        FrontmatterDraft::Draft
    } else {
        FrontmatterDraft::Ready
    }
}

fn boolean_flag(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(value) => Some(*value),
        Value::String(value)
            if matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "true" | "yes" | "on"
            ) =>
        {
            Some(true)
        }
        Value::String(value)
            if matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "false" | "no" | "off"
            ) =>
        {
            Some(false)
        }
        _ => None,
    }
}

/// How frontmatter alone affects website publication.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrontmatterPublication {
    /// No hiding or unclear `draft` / `publish` value is present.
    Published,
    /// A true draft or false publish value hides the page.
    Hidden,
    /// A value cannot be interpreted safely; consumers should fail closed.
    Unclear,
}

/// Applies the shared `draft` / `publish` visibility vocabulary.
#[must_use]
pub fn frontmatter_publication(metadata: &Map<String, Value>) -> FrontmatterPublication {
    let mut unclear = false;
    for (name, value) in metadata {
        let hides_on = if name.eq_ignore_ascii_case("draft") {
            true
        } else if name.eq_ignore_ascii_case("publish") {
            false
        } else {
            continue;
        };
        match boolean_flag(value) {
            Some(set) if set == hides_on => return FrontmatterPublication::Hidden,
            Some(_) => {}
            None => unclear = true,
        }
    }
    if unclear {
        FrontmatterPublication::Unclear
    } else {
        FrontmatterPublication::Published
    }
}

/// One metadata field shown in the compact Live summary.
#[derive(Clone, Debug, PartialEq)]
pub struct FrontmatterField {
    /// A single-line, bounded display of the key, including its case.
    pub key: String,
    /// A single-line, bounded display of the parsed YAML/TOML value.
    pub value: String,
}

/// The bounded metadata model shared by canvas measurement and its island.
#[derive(Clone, Debug, PartialEq)]
pub struct FrontmatterSummary {
    /// Fields other than publication controls, in metadata order.
    pub fields: Vec<FrontmatterField>,
    /// How many further ordinary fields are not shown.
    pub omitted: usize,
    /// The editable draft state.
    pub draft: FrontmatterDraft,
    /// The publication effect of the frontmatter alone.
    pub publication: FrontmatterPublication,
}

/// Maximum ordinary fields in a compact frontmatter card.
pub const FRONTMATTER_SUMMARY_LIMIT: usize = 5;

/// Builds the compact, bounded Live presentation of valid metadata.
#[must_use]
pub fn frontmatter_summary(metadata: &Map<String, Value>) -> FrontmatterSummary {
    let mut ordinary = metadata.iter().filter(|(key, _)| {
        !key.eq_ignore_ascii_case("draft") && !key.eq_ignore_ascii_case("publish")
    });
    FrontmatterSummary {
        fields: ordinary
            .by_ref()
            .take(FRONTMATTER_SUMMARY_LIMIT)
            .map(|(key, value)| FrontmatterField {
                key: inline_display(key),
                value: display_value(value),
            })
            .collect(),
        omitted: ordinary.count(),
        draft: frontmatter_draft(metadata),
        publication: frontmatter_publication(metadata),
    }
}

fn display_value(value: &Value) -> String {
    let text = match value {
        Value::String(value) => return inline_display(value),
        Value::Array(items)
            if items.iter().all(|item| {
                matches!(
                    item,
                    Value::String(_) | Value::Number(_) | Value::Bool(_) | Value::Null
                )
            }) =>
        {
            let mut shown = items.iter().take(16).map(display_value).collect::<Vec<_>>();
            if items.len() > 16 {
                shown.push("…".to_owned());
            }
            shown.join(", ")
        }
        Value::Array(_) => "[…]".to_owned(),
        Value::Object(_) => "{…}".to_owned(),
        _ => value.to_string(),
    };
    inline_display(&text)
}

fn inline_display(value: &str) -> String {
    // Stop even in a long unbroken scalar. A summary should never allocate
    // a normalized copy of the complete metadata value.
    let mut out = String::new();
    let mut space = false;
    let mut remaining = 240;
    for ch in value.chars() {
        if ch.is_whitespace() {
            space = !out.is_empty();
            continue;
        }
        if space {
            out.push(' ');
            space = false;
            remaining -= 1;
            if remaining == 0 {
                break;
            }
        }
        out.push(ch);
        remaining -= 1;
        if remaining == 0 {
            break;
        }
    }
    out
}

/// Whether the document opens with a front matter block, closed or not.
#[must_use]
pub fn has_frontmatter(tree: &SyntaxTree) -> bool {
    // The parser only accepts a fence on the very first line. This check
    // runs during view construction, including on long notes with no header.
    tree.top_level_kind(0) == Some(SyntaxKind::Frontmatter)
}

/// The parsed closed YAML/TOML metadata map of the leading frontmatter block.
/// Missing, open, malformed and non-map blocks all return `None`.
#[must_use]
pub fn frontmatter_metadata(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
) -> Option<Map<String, Value>> {
    Frontmatter::read(source, &frontmatter_block(tree)?)?.metadata()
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
        let frontmatter =
            Frontmatter::read(source, &block).ok_or(FrontmatterError::InvalidExisting)?;
        let (fence, body) = match frontmatter.format {
            FrontmatterFormat::Toml => {
                ("+++", rewrite_toml(&frontmatter.body, patch, remove_keys)?)
            }
            FrontmatterFormat::Yaml => {
                ("---", rewrite_yaml(&frontmatter.body, patch, remove_keys)?)
            }
        };
        let replacement = format!(
            "{fence}{newline}{}{fence}{newline}",
            with_newline(&body, newline)
        );
        return Ok(Some(TextEdit::replace(block.range(), replacement)));
    }
    if patch.is_empty() {
        return Ok(None);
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

/// Sets the standard `draft` field without reformatting the existing metadata.
///
/// YAML scalar edits and TOML's format-preserving document editor keep comments,
/// key order, quoting elsewhere and every byte of the Markdown body. All
/// case-insensitive variants are set together so the visible state cannot
/// disagree with a second `Draft` key; exact duplicate YAML keys are rejected
/// because their map representation is ambiguous. Missing frontmatter is
/// created as YAML; a missing field is inserted before the closing fence.
///
/// The returned transaction has one undo boundary. `None` means the requested
/// state is already represented by every existing draft field.
///
/// # Errors
///
/// Rejects open/malformed metadata, an unknown existing draft value, multiple
/// YAML documents, and YAML scalar layouts for which a lossless edit cannot be
/// determined. In every error case the source is left untouched.
pub fn frontmatter_set_draft(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    draft: bool,
) -> Result<Option<Transaction>, FrontmatterError> {
    let Some(block) = frontmatter_block(tree) else {
        let patch = Map::from_iter([("draft".to_owned(), Value::Bool(draft))]);
        return Ok(frontmatter_rewrite(tree, source, &patch, &[])?
            .map(|edit| Transaction::new(vec![edit])));
    };
    let frontmatter = Frontmatter::read(source, &block).ok_or(FrontmatterError::InvalidExisting)?;
    let metadata = frontmatter
        .metadata()
        .ok_or(FrontmatterError::InvalidExisting)?;
    if frontmatter_draft(&metadata) == FrontmatterDraft::Unknown {
        return Err(FrontmatterError::InvalidDraft);
    }
    let metadata_draft_keys = metadata
        .keys()
        .filter(|key| key.eq_ignore_ascii_case("draft"))
        .count();
    let already_set = metadata_draft_keys > 0
        && metadata
            .iter()
            .filter(|(key, _)| key.eq_ignore_ascii_case("draft"))
            .all(|(_, value)| boolean_flag(value) == Some(draft));
    let body_node = child_of_kind(&block, SyntaxKind::FrontmatterBody);
    let body = frontmatter.body;
    if frontmatter.format == FrontmatterFormat::Toml {
        let mut document = body
            .parse::<toml_edit::DocumentMut>()
            .map_err(|_| FrontmatterError::InvalidExisting)?;
        let keys: Vec<String> = document
            .iter()
            .filter(|(key, _)| key.eq_ignore_ascii_case("draft"))
            .map(|(key, _)| key.to_owned())
            .collect();
        if already_set {
            return Ok(None);
        }
        if keys.is_empty() {
            document["draft"] = toml_edit::value(draft);
        } else {
            for key in keys {
                let item = document
                    .get_mut(&key)
                    .and_then(toml_edit::Item::as_value_mut)
                    .ok_or(FrontmatterError::InvalidDraft)?;
                let decor = item.decor().clone();
                *item = toml_edit::Value::from(draft);
                *item.decor_mut() = decor;
            }
        }
        let block_text = text_without_prefixes(source, &block);
        let newline = newline_of(&block_text);
        let rendered = with_newline(&document.to_string(), newline);
        let edit = match body_node {
            Some(body_node) => TextEdit::replace(body_node.range(), rendered),
            None => {
                let close = child_of_kind(&block, SyntaxKind::CloseFence)
                    .ok_or(FrontmatterError::InvalidExisting)?;
                TextEdit::insert(close.range().start, rendered)
            }
        };
        return Ok(Some(Transaction::new(vec![edit])));
    }

    let (mut edits, explicit_document_end, yaml_draft_values) = yaml_draft_edits(
        &body,
        body_node
            .as_ref()
            .map_or(BufferOffset::ZERO, |node| node.range().start),
        draft,
    )?;
    if yaml_draft_values != metadata_draft_keys {
        // Exact duplicate keys collapse in the metadata map. Rewriting only
        // the visible value would leave another consumer free to disagree.
        return Err(FrontmatterError::InvalidDraft);
    }
    if already_set {
        return Ok(None);
    }
    if edits.is_empty() {
        if explicit_document_end || body.trim_start().starts_with('{') {
            return Err(FrontmatterError::InvalidDraft);
        }
        let close = child_of_kind(&block, SyntaxKind::CloseFence)
            .ok_or(FrontmatterError::InvalidExisting)?;
        let block_text = text_without_prefixes(source, &block);
        let newline = newline_of(&block_text);
        let separator = if body.is_empty() || body.ends_with('\n') {
            String::new()
        } else {
            newline.to_owned()
        };
        edits.push(TextEdit::insert(
            close.range().start,
            format!("{separator}draft: {draft}{newline}"),
        ));
    }
    Ok(Some(Transaction::new(edits)))
}

fn newline_of(source: &str) -> &str {
    if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}

fn frontmatter_block(tree: &SyntaxTree) -> Option<RedNode> {
    if !has_frontmatter(tree) {
        return None;
    }
    tree.top_level_block(0)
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
    check_patch_depth(depth)?;
    Ok(Yaml::Hash(
        patch
            .iter()
            .map(|(key, value)| Ok((Yaml::String(key.clone()), json_to_yaml(value, depth + 1)?)))
            .collect::<Result<_, FrontmatterError>>()?,
    ))
}

fn json_to_yaml(value: &Value, depth: usize) -> Result<Yaml, FrontmatterError> {
    check_patch_depth(depth)?;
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
    if contains_closing_fence(&output, FrontmatterFormat::Yaml) {
        return Err(FrontmatterError::Yaml(
            "serialized YAML contains a line matching a frontmatter closing fence".to_owned(),
        ));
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
    let emitted = emit_toml_safe(&metadata)?;
    if contains_closing_fence(&emitted, FrontmatterFormat::Toml) {
        return Err(FrontmatterError::Toml(
            "serialized TOML contains a line matching a frontmatter closing fence".to_owned(),
        ));
    }
    Ok(emitted)
}

fn contains_closing_fence(body: &str, format: FrontmatterFormat) -> bool {
    body.lines().any(|line| {
        let trimmed = line.trim_end_matches([' ', '\t', '\r']);
        match format {
            FrontmatterFormat::Yaml => trimmed == "---" || trimmed == "...",
            FrontmatterFormat::Toml => trimmed == "+++",
        }
    })
}

fn emit_toml_safe(table: &toml::Table) -> Result<String, FrontmatterError> {
    let mut doc = toml_edit::DocumentMut::new();
    for (key, value) in table {
        doc.insert(key, toml_value_to_item(value)?);
    }
    Ok(doc.to_string())
}

fn toml_value_to_item(value: &toml::Value) -> Result<toml_edit::Item, FrontmatterError> {
    match value {
        toml::Value::Table(map) => {
            let mut tbl = toml_edit::Table::new();
            for (k, v) in map {
                tbl.insert(k, toml_value_to_item(v)?);
            }
            Ok(toml_edit::Item::Table(tbl))
        }
        other => Ok(toml_edit::Item::Value(toml_value_to_edit(other)?)),
    }
}

fn toml_value_to_edit(value: &toml::Value) -> Result<toml_edit::Value, FrontmatterError> {
    Ok(match value {
        toml::Value::String(s) => toml_edit::Value::from(s.as_str()),
        toml::Value::Integer(n) => toml_edit::Value::from(*n),
        toml::Value::Float(f) => toml_edit::Value::from(*f),
        toml::Value::Boolean(b) => toml_edit::Value::from(*b),
        toml::Value::Datetime(d) => {
            let parsed: toml_edit::Datetime =
                d.to_string()
                    .parse()
                    .map_err(|err: toml_edit::DatetimeParseError| {
                        FrontmatterError::Toml(err.to_string())
                    })?;
            toml_edit::Value::from(parsed)
        }
        toml::Value::Array(items) => {
            let mut arr = toml_edit::Array::new();
            for item in items {
                arr.push(toml_value_to_edit(item)?);
            }
            toml_edit::Value::Array(arr)
        }
        toml::Value::Table(map) => {
            let mut inline = toml_edit::InlineTable::new();
            for (k, v) in map {
                inline.insert(k, toml_value_to_edit(v)?);
            }
            toml_edit::Value::InlineTable(inline)
        }
    })
}

fn merge_toml(
    target: &mut toml::Table,
    patch: &Map<String, Value>,
    depth: usize,
) -> Result<(), FrontmatterError> {
    check_patch_depth(depth)?;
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
    check_patch_depth(depth)?;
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
    check_patch_depth(depth)?;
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

fn check_patch_depth(depth: usize) -> Result<(), FrontmatterError> {
    if depth > MAX_METADATA_DEPTH {
        return Err(FrontmatterError::InvalidPatch(format!(
            "metadata nesting exceeds {MAX_METADATA_DEPTH} levels"
        )));
    }
    Ok(())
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
