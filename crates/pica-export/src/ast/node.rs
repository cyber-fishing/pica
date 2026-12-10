//! Constructors for Pandoc JSON AST nodes (pandoc-types 1.23.1).
//!
//! Every node of the produced document is built here, so the exact JSON
//! shape of the format lives in one place. Nodes are `{"t": Tag, "c": ...}`;
//! constructors with no contents omit `"c"`.

use pica_markdown::cst::ColumnAlignment;
use serde_json::{Map, Value, json};

/// The `pandoc-api-version` this crate emits.
pub(crate) const API_VERSION: [u32; 3] = [1, 23, 1];

fn alignment_tag(alignment: ColumnAlignment) -> &'static str {
    match alignment {
        ColumnAlignment::None => "AlignDefault",
        ColumnAlignment::Left => "AlignLeft",
        ColumnAlignment::Right => "AlignRight",
        ColumnAlignment::Center => "AlignCenter",
    }
}

fn bare(tag: &str) -> Value {
    json!({ "t": tag })
}

fn node(tag: &str, contents: Value) -> Value {
    json!({ "t": tag, "c": contents })
}

fn list(items: Vec<Value>) -> Value {
    Value::Array(items)
}

/// Returns the tag of a node, if it is one.
pub(crate) fn tag_of(value: &Value) -> Option<&str> {
    value.get("t")?.as_str()
}

/// An `Attr`: identifier, classes and key/value pairs.
pub(crate) fn attr(id: &str, classes: &[&str], pairs: &[(&str, &str)]) -> Value {
    json!([id, classes, pairs])
}

/// The empty `Attr`.
pub(crate) fn null_attr() -> Value {
    attr("", &[], &[])
}

// --- Inlines -----------------------------------------------------------

/// `Str`.
pub(crate) fn str_(text: &str) -> Value {
    node("Str", json!(text))
}

/// `Space`.
pub(crate) fn space() -> Value {
    bare("Space")
}

/// `SoftBreak`.
pub(crate) fn soft_break() -> Value {
    bare("SoftBreak")
}

/// `LineBreak`.
pub(crate) fn line_break() -> Value {
    bare("LineBreak")
}

/// `Emph`.
pub(crate) fn emph(inlines: Vec<Value>) -> Value {
    node("Emph", list(inlines))
}

/// `Strong`.
pub(crate) fn strong(inlines: Vec<Value>) -> Value {
    node("Strong", list(inlines))
}

/// `Strikeout`.
pub(crate) fn strikeout(inlines: Vec<Value>) -> Value {
    node("Strikeout", list(inlines))
}

/// `Superscript`.
pub(crate) fn superscript(inlines: Vec<Value>) -> Value {
    node("Superscript", list(inlines))
}

/// `Subscript`.
pub(crate) fn subscript(inlines: Vec<Value>) -> Value {
    node("Subscript", list(inlines))
}

/// Inline `Code`.
pub(crate) fn code(attr: Value, text: &str) -> Value {
    node("Code", json!([attr, text]))
}

/// `Math` with `InlineMath` or `DisplayMath`.
pub(crate) fn math(display: bool, text: &str) -> Value {
    let kind = bare(if display { "DisplayMath" } else { "InlineMath" });
    node("Math", json!([kind, text]))
}

/// `Link attr inlines (url, title)`.
pub(crate) fn link(attr: Value, inlines: Vec<Value>, url: &str, title: &str) -> Value {
    node("Link", json!([attr, inlines, [url, title]]))
}

/// `Image attr alt (url, title)`.
pub(crate) fn image(attr: Value, alt: Vec<Value>, url: &str, title: &str) -> Value {
    node("Image", json!([attr, alt, [url, title]]))
}

/// `Span attr inlines`.
pub(crate) fn span(attr: Value, inlines: Vec<Value>) -> Value {
    node("Span", json!([attr, inlines]))
}

/// `Note blocks`.
pub(crate) fn note(blocks: Vec<Value>) -> Value {
    node("Note", list(blocks))
}

/// `RawInline format text`.
pub(crate) fn raw_inline(format: &str, text: &str) -> Value {
    node("RawInline", json!([format, text]))
}

// --- Blocks ------------------------------------------------------------

/// `Para`.
pub(crate) fn para(inlines: Vec<Value>) -> Value {
    node("Para", list(inlines))
}

/// `Plain`.
pub(crate) fn plain(inlines: Vec<Value>) -> Value {
    node("Plain", list(inlines))
}

/// `Header level attr inlines`.
pub(crate) fn header(level: usize, attr: Value, inlines: Vec<Value>) -> Value {
    node("Header", json!([level, attr, inlines]))
}

/// `BlockQuote`.
pub(crate) fn block_quote(blocks: Vec<Value>) -> Value {
    node("BlockQuote", list(blocks))
}

/// `BulletList`; every item is a list of blocks.
pub(crate) fn bullet_list(items: Vec<Vec<Value>>) -> Value {
    node("BulletList", json!(items))
}

/// `OrderedList (start, Decimal, delimiter) items`.
pub(crate) fn ordered_list(start: u64, one_paren: bool, items: Vec<Vec<Value>>) -> Value {
    let delimiter = bare(if one_paren { "OneParen" } else { "Period" });
    node(
        "OrderedList",
        json!([[start, bare("Decimal"), delimiter], items]),
    )
}

/// Block `CodeBlock`.
pub(crate) fn code_block(attr: Value, text: &str) -> Value {
    node("CodeBlock", json!([attr, text]))
}

/// `RawBlock format text`.
pub(crate) fn raw_block(format: &str, text: &str) -> Value {
    node("RawBlock", json!([format, text]))
}

/// `HorizontalRule`.
pub(crate) fn horizontal_rule() -> Value {
    bare("HorizontalRule")
}

/// `Div`.
pub(crate) fn div(attr: Value, blocks: Vec<Value>) -> Value {
    node("Div", json!([attr, blocks]))
}

/// `DefinitionList`: each item is `(term_inlines, Vec<definition_blocks>)`.
pub(crate) fn definition_list(items: Vec<(Vec<Value>, Vec<Vec<Value>>)>) -> Value {
    let encoded: Vec<Value> = items
        .into_iter()
        .map(|(term, defs)| json!([term, defs]))
        .collect();
    node("DefinitionList", Value::Array(encoded))
}

fn cell(align: ColumnAlignment, blocks: Vec<Value>) -> Value {
    json!([null_attr(), bare(alignment_tag(align)), 1, 1, blocks])
}

fn row(aligns: &[ColumnAlignment], cells: Vec<Vec<Value>>) -> Value {
    let cells: Vec<Value> = aligns
        .iter()
        .zip(cells)
        .map(|(align, blocks)| cell(*align, blocks))
        .collect();
    json!([null_attr(), cells])
}

/// A pandoc-types 1.23 `Table` with an empty caption. `head` and every row
/// of `body` already have exactly `aligns.len()` cells, each a list of blocks.
pub(crate) fn table(
    aligns: &[ColumnAlignment],
    head: Vec<Vec<Value>>,
    body: Vec<Vec<Vec<Value>>>,
) -> Value {
    let specs: Vec<Value> = aligns
        .iter()
        .map(|align| json!([bare(alignment_tag(*align)), bare("ColWidthDefault")]))
        .collect();
    let body_rows: Vec<Value> = body.into_iter().map(|cells| row(aligns, cells)).collect();
    node(
        "Table",
        json!([
            null_attr(),
            [Value::Null, []],
            specs,
            [null_attr(), [row(aligns, head)]],
            [[null_attr(), 0, [], body_rows]],
            [null_attr(), []],
        ]),
    )
}

/// Prepends inlines to a `Plain` or `Para`; returns `false` for other blocks.
pub(crate) fn prepend_inlines(block: &mut Value, inlines: Vec<Value>) -> bool {
    if !matches!(tag_of(block), Some("Plain" | "Para")) {
        return false;
    }
    match block.get_mut("c").and_then(Value::as_array_mut) {
        Some(existing) => {
            existing.splice(0..0, inlines);
            true
        }
        None => false,
    }
}

// --- Meta --------------------------------------------------------------

/// `MetaString`.
pub(crate) fn meta_string(text: &str) -> Value {
    node("MetaString", json!(text))
}

/// `MetaBool`.
pub(crate) fn meta_bool(value: bool) -> Value {
    node("MetaBool", json!(value))
}

/// `MetaList`.
pub(crate) fn meta_list(items: Vec<Value>) -> Value {
    node("MetaList", list(items))
}

/// `MetaMap`.
pub(crate) fn meta_map(entries: Map<String, Value>) -> Value {
    node("MetaMap", Value::Object(entries))
}

/// The whole document.
pub(crate) fn document(meta: Map<String, Value>, blocks: Vec<Value>) -> Value {
    json!({
        "pandoc-api-version": API_VERSION,
        "meta": meta,
        "blocks": blocks,
    })
}
