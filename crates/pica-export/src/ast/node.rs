//! Constructors for Pandoc JSON AST nodes (pandoc-types 1.23.1).
//!
//! Every node of the produced document is built here, so the exact JSON
//! shape of the format lives in one place. Nodes are `{"t": Tag, "c": ...}`;
//! constructors with no contents omit `"c"`.

use serde_json::{Map, Value, json};

/// The `pandoc-api-version` this crate emits.
pub(super) const API_VERSION: [u32; 3] = [1, 23, 1];

/// The horizontal alignment of a table column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Align {
    /// No alignment given.
    Default,
    /// `:---`
    Left,
    /// `---:`
    Right,
    /// `:---:`
    Center,
}

impl Align {
    fn tag_name(self) -> &'static str {
        match self {
            Self::Default => "AlignDefault",
            Self::Left => "AlignLeft",
            Self::Right => "AlignRight",
            Self::Center => "AlignCenter",
        }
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
pub(super) fn tag_of(value: &Value) -> Option<&str> {
    value.get("t")?.as_str()
}

/// An `Attr`: identifier, classes and key/value pairs.
pub(super) fn attr(id: &str, classes: &[&str], pairs: &[(&str, &str)]) -> Value {
    json!([id, classes, pairs])
}

/// The empty `Attr`.
pub(super) fn null_attr() -> Value {
    attr("", &[], &[])
}

// --- Inlines -----------------------------------------------------------

/// `Str`.
pub(super) fn str_(text: &str) -> Value {
    node("Str", json!(text))
}

/// `Space`.
pub(super) fn space() -> Value {
    bare("Space")
}

/// `SoftBreak`.
pub(super) fn soft_break() -> Value {
    bare("SoftBreak")
}

/// `LineBreak`.
pub(super) fn line_break() -> Value {
    bare("LineBreak")
}

/// `Emph`.
pub(super) fn emph(inlines: Vec<Value>) -> Value {
    node("Emph", list(inlines))
}

/// `Strong`.
pub(super) fn strong(inlines: Vec<Value>) -> Value {
    node("Strong", list(inlines))
}

/// `Strikeout`.
pub(super) fn strikeout(inlines: Vec<Value>) -> Value {
    node("Strikeout", list(inlines))
}

/// `Superscript`.
pub(super) fn superscript(inlines: Vec<Value>) -> Value {
    node("Superscript", list(inlines))
}

/// `Subscript`.
pub(super) fn subscript(inlines: Vec<Value>) -> Value {
    node("Subscript", list(inlines))
}

/// Inline `Code`.
pub(super) fn code(attr: Value, text: &str) -> Value {
    node("Code", json!([attr, text]))
}

/// `Math` with `InlineMath` or `DisplayMath`.
pub(super) fn math(display: bool, text: &str) -> Value {
    let kind = bare(if display { "DisplayMath" } else { "InlineMath" });
    node("Math", json!([kind, text]))
}

/// `Link attr inlines (url, title)`.
pub(super) fn link(attr: Value, inlines: Vec<Value>, url: &str, title: &str) -> Value {
    node("Link", json!([attr, inlines, [url, title]]))
}

/// `Image attr alt (url, title)`.
pub(super) fn image(attr: Value, alt: Vec<Value>, url: &str, title: &str) -> Value {
    node("Image", json!([attr, alt, [url, title]]))
}

/// `Note blocks`.
pub(super) fn note(blocks: Vec<Value>) -> Value {
    node("Note", list(blocks))
}

/// `RawInline format text`.
pub(super) fn raw_inline(format: &str, text: &str) -> Value {
    node("RawInline", json!([format, text]))
}

// --- Blocks ------------------------------------------------------------

/// `Para`.
pub(super) fn para(inlines: Vec<Value>) -> Value {
    node("Para", list(inlines))
}

/// `Plain`.
pub(super) fn plain(inlines: Vec<Value>) -> Value {
    node("Plain", list(inlines))
}

/// `Header level attr inlines`.
pub(super) fn header(level: usize, attr: Value, inlines: Vec<Value>) -> Value {
    node("Header", json!([level, attr, inlines]))
}

/// `BlockQuote`.
pub(super) fn block_quote(blocks: Vec<Value>) -> Value {
    node("BlockQuote", list(blocks))
}

/// `BulletList`; every item is a list of blocks.
pub(super) fn bullet_list(items: Vec<Vec<Value>>) -> Value {
    node("BulletList", json!(items))
}

/// `OrderedList (start, Decimal, delimiter) items`.
pub(super) fn ordered_list(start: u64, one_paren: bool, items: Vec<Vec<Value>>) -> Value {
    let delimiter = bare(if one_paren { "OneParen" } else { "Period" });
    node(
        "OrderedList",
        json!([[start, bare("Decimal"), delimiter], items]),
    )
}

/// Block `CodeBlock`.
pub(super) fn code_block(attr: Value, text: &str) -> Value {
    node("CodeBlock", json!([attr, text]))
}

/// `RawBlock format text`.
pub(super) fn raw_block(format: &str, text: &str) -> Value {
    node("RawBlock", json!([format, text]))
}

/// `HorizontalRule`.
pub(super) fn horizontal_rule() -> Value {
    bare("HorizontalRule")
}

/// `Div`.
pub(super) fn div(attr: Value, blocks: Vec<Value>) -> Value {
    node("Div", json!([attr, blocks]))
}

fn cell(align: Align, blocks: Vec<Value>) -> Value {
    json!([null_attr(), bare(align.tag_name()), 1, 1, blocks])
}

fn row(aligns: &[Align], cells: Vec<Vec<Value>>) -> Value {
    let cells: Vec<Value> = aligns
        .iter()
        .zip(cells)
        .map(|(align, blocks)| cell(*align, blocks))
        .collect();
    json!([null_attr(), cells])
}

/// A pandoc-types 1.23 `Table` with an empty caption. `head` and every row
/// of `body` already have exactly `aligns.len()` cells, each a list of blocks.
pub(super) fn table(aligns: &[Align], head: Vec<Vec<Value>>, body: Vec<Vec<Vec<Value>>>) -> Value {
    let specs: Vec<Value> = aligns
        .iter()
        .map(|align| json!([bare(align.tag_name()), bare("ColWidthDefault")]))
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
pub(super) fn prepend_inlines(block: &mut Value, inlines: Vec<Value>) -> bool {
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
pub(super) fn meta_string(text: &str) -> Value {
    node("MetaString", json!(text))
}

/// `MetaBool`.
pub(super) fn meta_bool(value: bool) -> Value {
    node("MetaBool", json!(value))
}

/// `MetaList`.
pub(super) fn meta_list(items: Vec<Value>) -> Value {
    node("MetaList", list(items))
}

/// `MetaMap`.
pub(super) fn meta_map(entries: Map<String, Value>) -> Value {
    node("MetaMap", Value::Object(entries))
}

/// The whole document.
pub(super) fn document(meta: Map<String, Value>, blocks: Vec<Value>) -> Value {
    json!({
        "pandoc-api-version": API_VERSION,
        "meta": meta,
        "blocks": blocks,
    })
}
