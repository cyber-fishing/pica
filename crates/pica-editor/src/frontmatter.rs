//! Frontmatter metadata and structural updates over the shared Markdown CST.
//!
//! The Markdown block and its replacement range always come from
//! `pica-markdown`; YAML/TOML parsers only interpret the body of that block.

use pica_buffer::{BufferOffset, TextEdit, TextSource, Transaction};
use pica_markdown::SyntaxKind;
use pica_markdown::cst::{child_of_kind, text_without_prefixes};
use pica_markdown::{RedNode, SyntaxTree};
use serde_json::{Map, Value};
use yaml_rust2::parser::{Event, MarkedEventReceiver, Parser};
use yaml_rust2::scanner::{Marker, TScalarStyle};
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
        let hides_on = match name.to_lowercase().as_str() {
            "publish" => false,
            "draft" => true,
            _ => continue,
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
    let ordinary: Vec<_> = metadata
        .iter()
        .filter(|(key, _)| {
            !key.eq_ignore_ascii_case("draft") && !key.eq_ignore_ascii_case("publish")
        })
        .collect();
    FrontmatterSummary {
        fields: ordinary
            .iter()
            .take(FRONTMATTER_SUMMARY_LIMIT)
            .map(|(key, value)| FrontmatterField {
                key: display_key(key),
                value: display_value(value),
            })
            .collect(),
        omitted: ordinary.len().saturating_sub(FRONTMATTER_SUMMARY_LIMIT),
        draft: frontmatter_draft(metadata),
        publication: frontmatter_publication(metadata),
    }
}

fn display_key(value: &str) -> String {
    inline_display(value)
}

fn display_value(value: &Value) -> String {
    let text = match value {
        Value::String(value) => value.clone(),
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
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(240)
        .collect()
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
    if child_of_kind(&block, SyntaxKind::CloseFence).is_none() {
        return Err(FrontmatterError::InvalidExisting);
    }
    let metadata = frontmatter_metadata(tree, source).ok_or(FrontmatterError::InvalidExisting)?;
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
    let body = frontmatter_body(source, &block);
    if is_toml(source, &block) {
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
        let newline = newline_of(&body);
        let Some(body_node) = body_node else {
            return Err(FrontmatterError::InvalidExisting);
        };
        return Ok(Some(Transaction::new(vec![TextEdit::replace(
            body_node.range(),
            with_newline(&document.to_string(), newline),
        )])));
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
        let newline = newline_of(&body);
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

#[derive(Default)]
struct YamlDrafts {
    mapping_depth: usize,
    sequence_depth: usize,
    expecting_key: bool,
    key: Option<String>,
    values: Vec<(Marker, String, TScalarStyle)>,
    documents: usize,
}

impl MarkedEventReceiver for YamlDrafts {
    fn on_event(&mut self, event: Event, mark: Marker) {
        match event {
            Event::DocumentStart => self.documents += 1,
            Event::MappingStart(_, _) => {
                self.mapping_depth += 1;
                if self.mapping_depth == 1 && self.sequence_depth == 0 {
                    self.expecting_key = true;
                }
            }
            Event::MappingEnd => {
                self.mapping_depth = self.mapping_depth.saturating_sub(1);
                if self.mapping_depth == 1 && self.sequence_depth == 0 {
                    self.expecting_key = true;
                }
            }
            Event::SequenceStart(_, _) => self.sequence_depth += 1,
            Event::SequenceEnd => {
                self.sequence_depth = self.sequence_depth.saturating_sub(1);
                if self.mapping_depth == 1 && self.sequence_depth == 0 {
                    self.expecting_key = true;
                }
            }
            Event::Scalar(value, style, _, _)
                if self.mapping_depth == 1 && self.sequence_depth == 0 =>
            {
                if self.expecting_key {
                    self.key = Some(value);
                    self.expecting_key = false;
                } else {
                    if self
                        .key
                        .as_ref()
                        .is_some_and(|key| key.eq_ignore_ascii_case("draft"))
                    {
                        self.values.push((mark, value, style));
                    }
                    self.expecting_key = true;
                }
            }
            Event::Alias(_) if self.mapping_depth == 1 && self.sequence_depth == 0 => {
                self.expecting_key = true;
            }
            _ => {}
        }
    }
}

fn yaml_draft_edits(
    body: &str,
    body_origin: BufferOffset,
    draft: bool,
) -> Result<(Vec<TextEdit>, bool, usize), FrontmatterError> {
    let mut receiver = YamlDrafts::default();
    Parser::new_from_str(body)
        .load(&mut receiver, true)
        .map_err(|_| FrontmatterError::InvalidExisting)?;
    if receiver.documents > 1 {
        return Err(FrontmatterError::InvalidExisting);
    }
    let explicit_document_end = body.lines().any(|line| {
        line.strip_prefix("...").is_some_and(|rest| {
            rest.is_empty()
                || rest
                    .chars()
                    .next()
                    .is_some_and(|character| character.is_whitespace() || character == '#')
        })
    });
    let value_count = receiver.values.len();
    let edits = receiver
        .values
        .into_iter()
        .map(|(marker, value, style)| {
            let range = yaml_scalar_range(body, marker, &value, style)
                .ok_or(FrontmatterError::InvalidDraft)?;
            let start = body_origin + range.start;
            Ok(TextEdit::replace(
                start..body_origin + range.end,
                draft.to_string(),
            ))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok((edits, explicit_document_end, value_count))
}

fn yaml_scalar_range(
    source: &str,
    marker: Marker,
    value: &str,
    style: TScalarStyle,
) -> Option<std::ops::Range<usize>> {
    let start = source
        .char_indices()
        .nth(marker.index())
        .map_or(source.len(), |(index, _)| index);
    let tail = source.get(start..)?;
    let len = match style {
        TScalarStyle::Plain => {
            let len = tail
                .char_indices()
                .take_while(|(_, character)| character.is_ascii_alphanumeric())
                .map(|(index, character)| index + character.len_utf8())
                .last()?;
            tail.get(..len)?
                .eq_ignore_ascii_case(value)
                .then_some(len)?
        }
        TScalarStyle::SingleQuoted => quoted_scalar_len(tail, '\'')?,
        TScalarStyle::DoubleQuoted => quoted_scalar_len(tail, '"')?,
        _ => return None,
    };
    Some(start..start + len)
}

fn quoted_scalar_len(source: &str, quote: char) -> Option<usize> {
    if !source.starts_with(quote) {
        return None;
    }
    let mut escaped = false;
    let mut characters = source.char_indices().skip(1).peekable();
    while let Some((index, character)) = characters.next() {
        if quote == '"' && character == '\\' && !escaped {
            escaped = true;
            continue;
        }
        if character == quote && !escaped {
            // YAML escapes a single quote by doubling it.
            if quote == '\'' && characters.peek().is_some_and(|(_, next)| *next == quote) {
                characters.next();
                continue;
            }
            return Some(index + character.len_utf8());
        }
        escaped = false;
    }
    None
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
