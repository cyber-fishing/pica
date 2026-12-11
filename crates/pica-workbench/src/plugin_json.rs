//! Zero-dependency, `#![forbid(unsafe_code)]`, budget-enforcing RFC 8259 JSON
//! parser and serializer for plugin payloads, JSONL progress lines, and local
//! approval persistence.
//!
//! Enforces byte, nesting-depth, and node-count caps *during* parsing so
//! malicious or malformed plugin payloads are rejected before allocating large
//! trees.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::plugin_contract::{PAYLOAD_MAX_BYTES, PAYLOAD_MAX_DEPTH, PAYLOAD_MAX_NODES};

/// Hard resource budget for a single JSON payload crossing the plugin boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PayloadBudget {
    /// Maximum nesting depth for arrays and objects (default `16`).
    pub max_depth: usize,
    /// Maximum total JSON values/nodes (default `4096`).
    pub max_nodes: usize,
    /// Maximum serialized UTF-8 byte length (default `256 KiB`).
    pub max_bytes: usize,
}

impl Default for PayloadBudget {
    fn default() -> Self {
        Self {
            max_depth: PAYLOAD_MAX_DEPTH,
            max_nodes: PAYLOAD_MAX_NODES,
            max_bytes: PAYLOAD_MAX_BYTES,
        }
    }
}

/// Measured statistics for a validated JSON payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PayloadStats {
    /// Maximum observed nesting depth (`0` for scalar root, `1` for flat object/array).
    pub depth: usize,
    /// Total number of parsed JSON value nodes.
    pub nodes: usize,
    /// Serialized input length in bytes.
    pub bytes: usize,
}

/// Errors returned when validating or parsing a bounded JSON payload.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PayloadBudgetError {
    /// Input exceeded `PayloadBudget::max_bytes`.
    #[error("plugin payload exceeded byte limit ({actual} > {limit} bytes)")]
    BytesExceeded {
        /// Actual byte length.
        actual: usize,
        /// Configured ceiling.
        limit: usize,
    },
    /// Nesting depth exceeded `PayloadBudget::max_depth`.
    #[error("plugin payload exceeded maximum nesting depth of {limit}")]
    DepthExceeded {
        /// Configured depth ceiling.
        limit: usize,
    },
    /// Total node count exceeded `PayloadBudget::max_nodes`.
    #[error("plugin payload exceeded maximum node count of {limit}")]
    NodesExceeded {
        /// Configured node ceiling.
        limit: usize,
    },
    /// Input was not valid RFC 8259 JSON.
    #[error("invalid JSON payload: {0}")]
    InvalidJson(String),
}

/// Compact owned JSON DOM used internally by `pica-workbench` plugin modules.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum JsonValue {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<JsonValue>),
    Object(BTreeMap<String, JsonValue>),
}

impl JsonValue {
    pub(crate) fn as_object(&self) -> Option<&BTreeMap<String, JsonValue>> {
        match self {
            Self::Object(map) => Some(map),
            _ => None,
        }
    }

    pub(crate) fn as_array(&self) -> Option<&[JsonValue]> {
        match self {
            Self::Array(items) => Some(items),
            _ => None,
        }
    }

    pub(crate) fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub(crate) fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(n) => Some(*n),
            _ => None,
        }
    }

    pub(crate) fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Number(n) if n.is_finite() && *n >= 0.0 && n.fract() == 0.0 => {
                if *n <= (u64::MAX as f64) {
                    Some(*n as u64)
                } else {
                    None
                }
            }
            _ => None,
        }
    }
}

/// Parses `input` while strictly enforcing `budget` on bytes, depth, and nodes.
pub(crate) fn parse_json_with_budget(
    input: &str,
    budget: PayloadBudget,
) -> Result<(JsonValue, PayloadStats), PayloadBudgetError> {
    if input.len() > budget.max_bytes {
        return Err(PayloadBudgetError::BytesExceeded {
            actual: input.len(),
            limit: budget.max_bytes,
        });
    }
    let mut parser = Parser {
        bytes: input.as_bytes(),
        pos: 0,
        budget,
        nodes: 0,
        max_depth_seen: 0,
    };
    parser.skip_ws();
    let value = parser.parse_value(0)?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err(PayloadBudgetError::InvalidJson(format!(
            "unexpected trailing byte at offset {}",
            parser.pos
        )));
    }
    let stats = PayloadStats {
        depth: parser.max_depth_seen,
        nodes: parser.nodes,
        bytes: input.len(),
    };
    Ok((value, stats))
}

/// Validates a JSON payload against `budget` without retaining its parsed DOM.
///
/// # Errors
///
/// Returns [`PayloadBudgetError`] if the payload exceeds byte, depth, or node
/// ceilings, or is malformed JSON.
pub fn validate_payload_budget(
    raw_json: &str,
    budget: PayloadBudget,
) -> Result<PayloadStats, PayloadBudgetError> {
    let (_, stats) = parse_json_with_budget(raw_json, budget)?;
    Ok(stats)
}

/// Validates a JSON payload against the contract default budget
/// (`depth <= 16`, `nodes <= 4096`, `bytes <= 256 KiB`).
///
/// # Errors
///
/// Returns [`PayloadBudgetError`] on any budget breach or invalid JSON syntax.
pub fn validate_default_payload_budget(raw_json: &str) -> Result<PayloadStats, PayloadBudgetError> {
    validate_payload_budget(raw_json, PayloadBudget::default())
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
    budget: PayloadBudget,
    nodes: usize,
    max_depth_seen: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.pos += 1;
        Some(b)
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn bump_node(&mut self) -> Result<(), PayloadBudgetError> {
        self.nodes += 1;
        if self.nodes > self.budget.max_nodes {
            return Err(PayloadBudgetError::NodesExceeded {
                limit: self.budget.max_nodes,
            });
        }
        Ok(())
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonValue, PayloadBudgetError> {
        self.bump_node()?;
        self.skip_ws();
        let Some(b) = self.peek() else {
            return Err(PayloadBudgetError::InvalidJson(
                "unexpected end of JSON input".to_owned(),
            ));
        };
        match b {
            b'{' => self.parse_object(depth + 1),
            b'[' => self.parse_array(depth + 1),
            b'"' => self.parse_string().map(JsonValue::String),
            b't' => self.parse_literal(b"true", JsonValue::Bool(true)),
            b'f' => self.parse_literal(b"false", JsonValue::Bool(false)),
            b'n' => self.parse_literal(b"null", JsonValue::Null),
            b'-' | b'0'..=b'9' => self.parse_number().map(JsonValue::Number),
            other => Err(PayloadBudgetError::InvalidJson(format!(
                "unexpected byte 0x{other:02x} at offset {}",
                self.pos
            ))),
        }
    }

    fn parse_literal(
        &mut self,
        expected: &[u8],
        value: JsonValue,
    ) -> Result<JsonValue, PayloadBudgetError> {
        if self
            .bytes
            .get(self.pos..self.pos + expected.len())
            .is_some_and(|slice| slice == expected)
        {
            self.pos += expected.len();
            Ok(value)
        } else {
            Err(PayloadBudgetError::InvalidJson(format!(
                "invalid literal at offset {}",
                self.pos
            )))
        }
    }

    fn parse_array(&mut self, next_depth: usize) -> Result<JsonValue, PayloadBudgetError> {
        if next_depth > self.budget.max_depth {
            return Err(PayloadBudgetError::DepthExceeded {
                limit: self.budget.max_depth,
            });
        }
        if next_depth > self.max_depth_seen {
            self.max_depth_seen = next_depth;
        }
        self.pos += 1; // '['
        self.skip_ws();
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            items.push(self.parse_value(next_depth)?);
            self.skip_ws();
            match self.bump() {
                Some(b',') => self.skip_ws(),
                Some(b']') => return Ok(JsonValue::Array(items)),
                _ => {
                    return Err(PayloadBudgetError::InvalidJson(format!(
                        "expected ',' or ']' in array at offset {}",
                        self.pos
                    )));
                }
            }
        }
    }

    fn parse_object(&mut self, next_depth: usize) -> Result<JsonValue, PayloadBudgetError> {
        if next_depth > self.budget.max_depth {
            return Err(PayloadBudgetError::DepthExceeded {
                limit: self.budget.max_depth,
            });
        }
        if next_depth > self.max_depth_seen {
            self.max_depth_seen = next_depth;
        }
        self.pos += 1; // '{'
        self.skip_ws();
        let mut map = BTreeMap::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(map));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err(PayloadBudgetError::InvalidJson(format!(
                    "expected string key in object at offset {}",
                    self.pos
                )));
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.bump() != Some(b':') {
                return Err(PayloadBudgetError::InvalidJson(format!(
                    "expected ':' after object key at offset {}",
                    self.pos
                )));
            }
            let val = self.parse_value(next_depth)?;
            map.insert(key, val);
            self.skip_ws();
            match self.bump() {
                Some(b',') => self.skip_ws(),
                Some(b'}') => return Ok(JsonValue::Object(map)),
                _ => {
                    return Err(PayloadBudgetError::InvalidJson(format!(
                        "expected ',' or '}}' in object at offset {}",
                        self.pos
                    )));
                }
            }
        }
    }

    fn parse_string(&mut self) -> Result<String, PayloadBudgetError> {
        self.pos += 1; // opening '"'
        let mut out = String::new();
        while let Some(b) = self.peek() {
            match b {
                b'"' => {
                    self.pos += 1;
                    return Ok(out);
                }
                b'\\' => {
                    self.pos += 1;
                    let Some(esc) = self.bump() else {
                        return Err(PayloadBudgetError::InvalidJson(
                            "unterminated escape sequence".to_owned(),
                        ));
                    };
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let code = self.parse_hex4()?;
                            if (0xD800..=0xDBFF).contains(&code) {
                                if self.bytes.get(self.pos..self.pos + 2) != Some(b"\\u") {
                                    return Err(PayloadBudgetError::InvalidJson(
                                        "unpaired high UTF-16 surrogate".to_owned(),
                                    ));
                                }
                                self.pos += 2;
                                let low = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return Err(PayloadBudgetError::InvalidJson(
                                        "invalid low UTF-16 surrogate".to_owned(),
                                    ));
                                }
                                let scalar = 0x10000
                                    + (((u32::from(code) - 0xD800) << 10)
                                        | (u32::from(low) - 0xDC00));
                                let Some(ch) = char::from_u32(scalar) else {
                                    return Err(PayloadBudgetError::InvalidJson(
                                        "invalid unicode scalar".to_owned(),
                                    ));
                                };
                                out.push(ch);
                            } else {
                                let Some(ch) = char::from_u32(u32::from(code)) else {
                                    return Err(PayloadBudgetError::InvalidJson(
                                        "invalid unicode escape".to_owned(),
                                    ));
                                };
                                out.push(ch);
                            }
                        }
                        _ => {
                            return Err(PayloadBudgetError::InvalidJson(format!(
                                "invalid string escape at offset {}",
                                self.pos
                            )));
                        }
                    }
                }
                0x00..=0x1F => {
                    return Err(PayloadBudgetError::InvalidJson(format!(
                        "unescaped control character in string at offset {}",
                        self.pos
                    )));
                }
                _ => {
                    let rest = std::str::from_utf8(&self.bytes[self.pos..]).map_err(|_| {
                        PayloadBudgetError::InvalidJson("invalid UTF-8 in string".to_owned())
                    })?;
                    let Some(ch) = rest.chars().next() else {
                        return Err(PayloadBudgetError::InvalidJson(
                            "unterminated string".to_owned(),
                        ));
                    };
                    out.push(ch);
                    self.pos += ch.len_utf8();
                }
            }
        }
        Err(PayloadBudgetError::InvalidJson(
            "unterminated string literal".to_owned(),
        ))
    }

    fn parse_hex4(&mut self) -> Result<u16, PayloadBudgetError> {
        let Some(slice) = self.bytes.get(self.pos..self.pos + 4) else {
            return Err(PayloadBudgetError::InvalidJson(
                "incomplete \\uXXXX escape".to_owned(),
            ));
        };
        let s = std::str::from_utf8(slice)
            .map_err(|_| PayloadBudgetError::InvalidJson("invalid \\uXXXX escape".to_owned()))?;
        let val = u16::from_str_radix(s, 16)
            .map_err(|_| PayloadBudgetError::InvalidJson("invalid hex in \\uXXXX".to_owned()))?;
        self.pos += 4;
        Ok(val)
    }

    fn parse_number(&mut self) -> Result<f64, PayloadBudgetError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => {
                while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                    self.pos += 1;
                }
            }
            _ => {
                return Err(PayloadBudgetError::InvalidJson(format!(
                    "invalid number at offset {start}"
                )));
            }
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !self.peek().is_some_and(|b| b.is_ascii_digit()) {
                return Err(PayloadBudgetError::InvalidJson(format!(
                    "invalid fractional number at offset {start}"
                )));
            }
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !self.peek().is_some_and(|b| b.is_ascii_digit()) {
                return Err(PayloadBudgetError::InvalidJson(format!(
                    "invalid exponent at offset {start}"
                )));
            }
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| PayloadBudgetError::InvalidJson("invalid UTF-8 in number".to_owned()))?;
        let num: f64 = s
            .parse()
            .map_err(|_| PayloadBudgetError::InvalidJson(format!("unparseable number '{s}'")))?;
        if !num.is_finite() {
            return Err(PayloadBudgetError::InvalidJson(format!(
                "non-finite number '{s}'"
            )));
        }
        Ok(num)
    }
}

/// Formats `value` as deterministic pretty-printed JSON with 2-space indentation.
pub(crate) fn to_json_pretty(value: &JsonValue) -> String {
    let mut out = String::new();
    write_pretty(value, 0, &mut out);
    out.push('\n');
    out
}

fn write_pretty(value: &JsonValue, indent: usize, out: &mut String) {
    match value {
        JsonValue::Null => out.push_str("null"),
        JsonValue::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        JsonValue::Number(n) => {
            if n.fract() == 0.0 && *n >= (i64::MIN as f64) && *n <= (i64::MAX as f64) {
                let _ = write!(out, "{}", *n as i64);
            } else {
                let _ = write!(out, "{n}");
            }
        }
        JsonValue::String(s) => write_json_string(s, out),
        JsonValue::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push_str("[\n");
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push_str(",\n");
                }
                push_indent(out, indent + 2);
                write_pretty(item, indent + 2, out);
            }
            out.push('\n');
            push_indent(out, indent);
            out.push(']');
        }
        JsonValue::Object(map) => {
            if map.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push_str("{\n");
            for (idx, (k, v)) in map.iter().enumerate() {
                if idx > 0 {
                    out.push_str(",\n");
                }
                push_indent(out, indent + 2);
                write_json_string(k, out);
                out.push_str(": ");
                write_pretty(v, indent + 2, out);
            }
            out.push('\n');
            push_indent(out, indent);
            out.push('}');
        }
    }
}

fn push_indent(out: &mut String, spaces: usize) {
    for _ in 0..spaces {
        out.push(' ');
    }
}

fn write_json_string(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_depth_nodes_and_bytes_budgets() {
        let valid = r#"{"ok":true,"title":"中文 🙂","items":[1,2,3]}"#;
        let stats = validate_default_payload_budget(valid).unwrap();
        assert_eq!(stats.depth, 2);
        assert_eq!(stats.nodes, 7);

        // Depth > 16 rejected immediately.
        let deep = format!("{}{}", "[".repeat(17), "]".repeat(17));
        assert!(matches!(
            validate_default_payload_budget(&deep),
            Err(PayloadBudgetError::DepthExceeded { limit: 16 })
        ));
        let exact_16 = format!("{}{}", "[".repeat(16), "]".repeat(16));
        assert!(validate_default_payload_budget(&exact_16).is_ok());

        // Nodes > 4096 rejected immediately.
        let many_nodes = format!(
            "[{}]",
            std::iter::repeat_n("1", 4096).collect::<Vec<_>>().join(",")
        );
        assert!(matches!(
            validate_default_payload_budget(&many_nodes),
            Err(PayloadBudgetError::NodesExceeded { limit: 4096 })
        ));

        // Bytes > 256 KiB rejected immediately.
        let huge = format!("\"{}\"", "x".repeat(PAYLOAD_MAX_BYTES + 1));
        assert!(matches!(
            validate_default_payload_budget(&huge),
            Err(PayloadBudgetError::BytesExceeded {
                limit: PAYLOAD_MAX_BYTES,
                ..
            })
        ));
    }

    #[test]
    fn pretty_round_trip_preserves_utf8_cjk_and_escapes() {
        let mut obj = BTreeMap::new();
        obj.insert(
            "text".to_owned(),
            JsonValue::String("line1\n\"quoted\"\\中文😀".to_owned()),
        );
        obj.insert("count".to_owned(), JsonValue::Number(42.0));
        obj.insert(
            "tags".to_owned(),
            JsonValue::Array(vec![JsonValue::Bool(true), JsonValue::Null]),
        );
        let original = JsonValue::Object(obj);
        let serialized = to_json_pretty(&original);
        let (parsed, _) = parse_json_with_budget(&serialized, PayloadBudget::default()).unwrap();
        assert_eq!(parsed, original);
    }
}
