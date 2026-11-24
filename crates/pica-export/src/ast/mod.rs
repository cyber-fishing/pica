//! Conversion of the Markdown CST into a Pandoc JSON AST.
//!
//! Pure and free of I/O: all structure comes from the `pica-markdown` CST, no
//! Markdown text is scanned. See `docs/architecture.zh-CN.md` §11.2.

mod blocks;
mod inlines;
mod meta;
mod node;
mod text;

use std::collections::HashMap;

use pica_buffer::TextSource;
use pica_markdown::{RedNode, SyntaxKind, SyntaxTree, normalize_label, outline};
use serde_json::{Map, Value};

use pica_markdown::cst::{child_of_kind, text_without_prefixes};

/// Nesting depth (blocks, inlines and footnote expansions together) beyond
/// which content degrades to plain text.
const MAX_DEPTH: usize = 64;
/// The most footnote references expanded in one document; further ones become
/// literal `[^id]` text. Bounds the output when footnotes reference each
/// other repeatedly.
const MAX_NOTE_EXPANSIONS: usize = 10_000;

/// What to do with raw HTML (`HtmlBlock`, `InlineHtml`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RawHtmlPolicy {
    /// Pass it through `pica_markdown::sanitize_html` and emit it as
    /// `RawBlock` / `RawInline` with format `html`.
    #[default]
    Sanitize,
    /// Omit it.
    Drop,
}

/// Options for [`to_pandoc`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AstOptions {
    /// How raw HTML is handled.
    pub raw_html: RawHtmlPolicy,
}

/// A Pandoc JSON AST document (pandoc-types 1.23.1).
#[derive(Clone, Debug, PartialEq)]
pub struct PandocDocument {
    value: Value,
}

impl PandocDocument {
    /// The document as compact JSON. Object keys are in sorted order, so the
    /// output is deterministic.
    #[must_use]
    pub fn to_json(&self) -> String {
        self.value.to_string()
    }

    /// The document as a JSON value.
    #[must_use]
    pub fn as_value(&self) -> &Value {
        &self.value
    }

    /// The `title` metadata field, when it is a plain string.
    #[must_use]
    pub fn title(&self) -> Option<&str> {
        let title = self.value.get("meta")?.get("title")?;
        if node::tag_of(title) == Some("MetaString") {
            title.get("c")?.as_str()
        } else {
            None
        }
    }
}

/// Converts a parsed document into a Pandoc AST. `source` must be the text
/// `tree` was parsed from.
///
/// Link and image destinations whose scheme is `javascript`, `vbscript`,
/// `file` or `data` are emitted with an empty URL (`data:image/...` is kept
/// on images). The scheme is decided after removing ASCII whitespace and
/// control characters. Nesting deeper than an internal limit degrades to
/// plain text instead of recursing further.
#[must_use]
pub fn to_pandoc(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    options: &AstOptions,
) -> PandocDocument {
    let mut converter = Converter::new(tree, source, options);
    let blocks = converter.blocks(&tree.root(), false);
    PandocDocument {
        value: node::document(converter.meta, blocks),
    }
}

/// The state of one conversion run.
struct Converter<'a, S: TextSource + ?Sized> {
    tree: &'a SyntaxTree,
    source: &'a S,
    policy: RawHtmlPolicy,
    /// Heading slugs by start offset of the top-level heading.
    slugs: HashMap<usize, String>,
    /// The first definition of every footnote, by normalised label.
    footnotes: HashMap<String, RedNode>,
    /// Labels of the footnotes being expanded right now.
    expanding: Vec<String>,
    expansions: usize,
    depth: usize,
    in_cell: bool,
    meta: Map<String, Value>,
}

impl<'a, S: TextSource + ?Sized> Converter<'a, S> {
    fn new(tree: &'a SyntaxTree, source: &'a S, options: &AstOptions) -> Self {
        let slugs = outline(tree, source)
            .into_iter()
            .map(|item| (item.range.start.get(), item.slug))
            .collect();
        let mut converter = Self {
            tree,
            source,
            policy: options.raw_html,
            slugs,
            footnotes: HashMap::new(),
            expanding: Vec::new(),
            expansions: 0,
            depth: 0,
            in_cell: false,
            meta: Map::new(),
        };
        if !tree.references().footnotes().is_empty() {
            converter.collect_footnotes();
        }
        converter
    }

    /// Finds every footnote definition (they may sit inside containers); the
    /// first definition of a label wins.
    fn collect_footnotes(&mut self) {
        let mut stack = vec![
            self.tree
                .root()
                .child_nodes()
                .collect::<Vec<_>>()
                .into_iter(),
        ];
        while let Some(level) = stack.last_mut() {
            let Some(node) = level.next() else {
                stack.pop();
                continue;
            };
            match node.kind() {
                SyntaxKind::FootnoteDefinition => {
                    let label = footnote_label(self.source, &node);
                    self.footnotes
                        .entry(normalize_label(&label))
                        .or_insert_with(|| node.clone());
                    stack.push(node.child_nodes().collect::<Vec<_>>().into_iter());
                }
                SyntaxKind::BlockQuote
                | SyntaxKind::Callout
                | SyntaxKind::List
                | SyntaxKind::ListItem => {
                    stack.push(node.child_nodes().collect::<Vec<_>>().into_iter());
                }
                _ => {}
            }
        }
    }
}

/// The label, as written, of a footnote definition or reference node.
fn footnote_label(source: &(impl TextSource + ?Sized), node: &RedNode) -> String {
    let marker = if node.kind() == SyntaxKind::FootnoteMarker {
        Some(node.clone())
    } else {
        child_of_kind(node, SyntaxKind::FootnoteMarker)
    };
    marker
        .and_then(|marker| child_of_kind(&marker, SyntaxKind::FootnoteId))
        .map(|id| text_without_prefixes(source, &id))
        .unwrap_or_default()
}
