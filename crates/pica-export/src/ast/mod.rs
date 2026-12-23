//! Conversion of the Markdown CST into a Pandoc JSON AST.
//!
//! Pure and free of I/O: all structure comes from the `pica-markdown` CST, no
//! Markdown text is scanned. See `docs/architecture.zh-CN.md` §11.2.

mod blocks;
pub(crate) mod image;
mod inlines;
mod meta;
pub(crate) mod node;
mod text;

use std::collections::{HashMap, HashSet};

use pica_buffer::TextSource;
use pica_markdown::glossary::{GlossaryEntry, GlossaryIndex, GlossarySource};
use pica_markdown::{
    CustomSyntaxRuleSet, ExportDegradeTarget, RedNode, SyntaxKind, SyntaxTree,
    degrade_markdown_for_export, normalize_label, outline,
};
use serde_json::{Map, Value};

use pica_markdown::cst::footnote_id;

/// Nesting depth (blocks and inlines together) beyond which content degrades
/// to plain text.
const MAX_DEPTH: usize = 64;
/// The default for [`AstOptions::max_note_bytes`].
const DEFAULT_MAX_NOTE_BYTES: usize = 16 * 1024 * 1024;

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

/// Which images are kept. The AST is what pandoc reads files and URLs from,
/// so this is the only gate between a document and the local file system or
/// the network.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ImagePolicy {
    /// Keep only images given as a relative path (no scheme, not absolute, no
    /// `~`, no drive or UNC form) that stays inside the document directory
    /// after normalisation. Every other image becomes its alt text.
    #[default]
    LocalOnly,
    /// Like [`LocalOnly`](Self::LocalOnly), and also keep `http` and `https`
    /// images, which pandoc then fetches.
    AllowRemote,
    /// Like [`LocalOnly`](Self::LocalOnly), but a relative path may climb out
    /// of the document directory with `..` (a workspace keeps its media in a
    /// folder next to or above its notes). The caller must contain every such
    /// path against the workspace root before a file is read; the portable
    /// export does, and turns an escaping path into its alt text.
    WorkspaceRelative,
}

/// How fenced Mermaid blocks are projected.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MermaidPolicy {
    /// Preserve the code block. This is the pure AST converter's default.
    #[default]
    Code,
    /// Reference a task-generated SVG asset.
    Svg,
    /// Reference a task-generated high-resolution PNG asset.
    Png,
}

/// How glossary references (`[[term:...]]`, `*[Term]:`, and vault terms) are
/// rendered in exported documents.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GlossaryExportMode {
    /// Strip `[[term:...]]` and `*[Term]:` syntax cleanly, leaving clean natural prose.
    Plain,
    /// Convert referenced terms into standard end-of-document footnotes (`[^g1]` / Pandoc `Note`).
    Footnotes,
    /// Keep clean prose and append a `Glossary` / `本篇名词解释` section for referenced terms.
    #[default]
    Appendix,
}

impl GlossaryExportMode {
    /// Parses `plain`, `footnotes`, or `appendix` case-insensitively.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "plain" => Some(Self::Plain),
            "footnotes" | "footnote" => Some(Self::Footnotes),
            "appendix" => Some(Self::Appendix),
            _ => None,
        }
    }

    /// Canonical lowercase CLI/config name of this mode.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Plain => "plain",
            Self::Footnotes => "footnotes",
            Self::Appendix => "appendix",
        }
    }
}

/// Options for [`to_pandoc`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AstOptions {
    /// How raw HTML is handled.
    pub raw_html: RawHtmlPolicy,
    /// Which images are kept.
    pub images: ImagePolicy,
    /// Whether Mermaid code is preserved or references prepared assets.
    pub mermaid: MermaidPolicy,
    /// How glossary terms are emitted during export.
    pub glossary_mode: GlossaryExportMode,
    /// The most bytes of footnote content (as compact JSON) emitted in one
    /// document. References beyond it are emitted as plain superscript
    /// markers.
    pub max_note_bytes: usize,
}

impl Default for AstOptions {
    fn default() -> Self {
        Self {
            raw_html: RawHtmlPolicy::default(),
            images: ImagePolicy::default(),
            mermaid: MermaidPolicy::default(),
            glossary_mode: GlossaryExportMode::default(),
            max_note_bytes: DEFAULT_MAX_NOTE_BYTES,
        }
    }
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

    /// A document the crate assembled itself (a generated index page).
    pub(crate) fn from_value(value: Value) -> Self {
        Self { value }
    }

    /// Mutable AST access for the crate's resource materialization pass.
    pub(crate) fn as_value_mut(&mut self) -> &mut Value {
        &mut self.value
    }

    /// Sets the `pagetitle` metadata field (the HTML `<title>`) as a plain
    /// string, so a title such as `true` or `1.0` is never reinterpreted the
    /// way a `--metadata=key=value` argument would be.
    pub(crate) fn set_pagetitle(&mut self, title: &str) {
        if let Some(Value::Object(map)) = self.value.get_mut("meta") {
            map.insert("pagetitle".to_owned(), node::meta_string(title));
        }
    }

    /// Removes the `title` metadata field, so Pandoc's template prints no
    /// title block of its own; returns whether there was one.
    pub(crate) fn remove_title(&mut self) -> bool {
        match self.value.get_mut("meta") {
            Some(Value::Object(map)) => map.remove("title").is_some(),
            _ => false,
        }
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
/// Link destinations that `pica_markdown::is_safe_url` refuses are emitted
/// with an empty URL. Images follow [`AstOptions::images`]; one that is not
/// kept becomes its alt text. Every footnote definition is converted once
/// and reused; a footnote reference inside a footnote is emitted as a plain
/// marker. Nesting deeper than an internal limit degrades to plain text
/// instead of recursing further.
#[must_use]
pub fn to_pandoc(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    options: &AstOptions,
) -> PandocDocument {
    to_pandoc_with_glossary(tree, source, options, &[])
}

/// Like [`to_pandoc`], merging optional workspace/global vault glossary entries
/// (document-local `*[Term]:` definitions still take precedence on collision).
#[must_use]
pub fn to_pandoc_with_glossary(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    options: &AstOptions,
    workspace_glossary: &[GlossaryEntry],
) -> PandocDocument {
    to_pandoc_with_glossary_and_mermaids(tree, source, options, workspace_glossary).0
}

/// Like [`to_pandoc_with_glossary`], also returning the exact Mermaid diagram
/// bodies emitted into the AST in index order (so footnote-embedded diagrams
/// stay 1:1 aligned with `.pica-generated/mermaid-<index>.*` references).
pub(crate) fn to_pandoc_with_glossary_and_mermaids(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    options: &AstOptions,
    workspace_glossary: &[GlossaryEntry],
) -> (PandocDocument, Vec<String>) {
    let mut converter = Converter::new(tree, source, options, workspace_glossary);
    let mut blocks = converter.blocks(&tree.root(), false);
    if let Some(appendix) = converter.glossary_appendix() {
        blocks.push(appendix);
    }
    (
        PandocDocument {
            value: node::document(converter.meta, blocks),
        },
        converter.mermaid_bodies,
    )
}

/// Converts a parsed document into a Pandoc AST after degrading any active
/// user-defined custom syntax rules into clean standard Markdown via
/// `pica-markdown`'s lossless CST.
#[must_use]
pub fn to_pandoc_with_custom_syntax(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    options: &AstOptions,
    custom_syntax: &CustomSyntaxRuleSet,
    target: ExportDegradeTarget,
) -> PandocDocument {
    let effective = custom_syntax.with_builtin_defaults().active_safe_subset();
    if !effective.has_enabled_rules() {
        return to_pandoc(tree, source, options);
    }
    let degraded = degrade_markdown_for_export(tree, source, &effective, target);
    let degraded_rope = pica_buffer::Rope::from(degraded.as_str());
    let degraded_tree = SyntaxTree::parse(&degraded_rope, tree.dialect());
    to_pandoc(&degraded_tree, &degraded_rope, options)
}

/// The converted blocks of one footnote definition and their JSON size.
struct Note {
    blocks: Vec<Value>,
    bytes: usize,
}

/// The state of one conversion run.
struct Converter<'a, S: TextSource + ?Sized> {
    tree: &'a SyntaxTree,
    source: &'a S,
    policy: RawHtmlPolicy,
    images: ImagePolicy,
    mermaid: MermaidPolicy,
    mermaid_bodies: Vec<String>,
    /// Heading slugs by start offset of the top-level heading.
    slugs: HashMap<usize, String>,
    /// The first definition of every footnote, by normalised label.
    footnotes: HashMap<String, RedNode>,
    /// Footnote definitions already converted, by normalised label.
    notes: HashMap<String, Note>,
    /// Bytes of note content emitted so far, and the most that may be.
    note_bytes: usize,
    max_note_bytes: usize,
    /// A footnote definition is being converted.
    in_note: bool,
    /// Suppresses glossary wrapping inside links, images, and headings.
    suppress_glossary: bool,
    /// How glossary references are rendered in this export.
    glossary_mode: GlossaryExportMode,
    /// Extracted `*[Term]: Definition` + vault entries for graceful export degradation.
    glossary: GlossaryIndex,
    /// Indices into `glossary.entries` referenced in document order (deduplicated).
    referenced_glossary: Vec<usize>,
    /// Fast membership check for `referenced_glossary`.
    seen_glossary: HashSet<usize>,
    depth: usize,
    in_cell: bool,
    meta: Map<String, Value>,
}

impl<'a, S: TextSource + ?Sized> Converter<'a, S> {
    fn new(
        tree: &'a SyntaxTree,
        source: &'a S,
        options: &AstOptions,
        workspace_glossary: &[GlossaryEntry],
    ) -> Self {
        let slugs = outline(tree, source)
            .into_iter()
            .map(|item| (item.range.start.get(), item.slug))
            .collect();
        let glossary = if tree.dialect().glossary {
            GlossaryIndex::extract(tree, source, workspace_glossary)
        } else {
            GlossaryIndex::default()
        };
        let mut converter = Self {
            tree,
            source,
            policy: options.raw_html,
            images: options.images,
            mermaid: options.mermaid,
            mermaid_bodies: Vec::new(),
            slugs,
            footnotes: HashMap::new(),
            notes: HashMap::new(),
            note_bytes: 0,
            max_note_bytes: options.max_note_bytes,
            in_note: false,
            suppress_glossary: false,
            glossary_mode: options.glossary_mode,
            glossary,
            referenced_glossary: Vec::new(),
            seen_glossary: HashSet::new(),
            depth: 0,
            in_cell: false,
            meta: Map::new(),
        };
        if !tree.references().footnotes().is_empty() {
            converter.collect_footnotes();
        }
        converter
    }

    /// Marks `entry_index` as referenced and returns `true` on its first occurrence.
    pub(super) fn record_glossary_ref(&mut self, entry_index: usize) -> bool {
        if self.seen_glossary.insert(entry_index) {
            self.referenced_glossary.push(entry_index);
            true
        } else {
            false
        }
    }

    fn glossary_appendix(&self) -> Option<Value> {
        if self.glossary_mode != GlossaryExportMode::Appendix || self.glossary.entries.is_empty() {
            return None;
        }
        let mut indices: Vec<usize> = self.referenced_glossary.clone();
        // If a document has explicit `*[Term]:` entries that didn't happen to match prose,
        // keep them in the appendix while never dumping unreferenced workspace/global vault entries.
        for (idx, entry) in self.glossary.entries.iter().enumerate() {
            if entry.source == GlossarySource::Document && !self.seen_glossary.contains(&idx) {
                indices.push(idx);
            }
        }
        if indices.is_empty() {
            return None;
        }
        let has_cjk = indices.iter().any(|&idx| {
            let e = &self.glossary.entries[idx];
            contains_cjk(&e.term) || contains_cjk(&e.definition)
        });
        let heading_label = if has_cjk {
            "本篇名词解释"
        } else {
            "Glossary"
        };
        let items: Vec<(Vec<Value>, Vec<Vec<Value>>)> = indices
            .into_iter()
            .filter_map(|idx| self.glossary.entries.get(idx))
            .map(|entry| {
                let term = text::words(&entry.term);
                let def = vec![vec![node::plain(text::words(&entry.definition))]];
                (term, def)
            })
            .collect();
        Some(node::div(
            node::attr("glossary", &["pica-glossary"], &[]),
            vec![
                node::header(
                    2,
                    node::attr("glossary-heading", &["pica-glossary-heading"], &[]),
                    vec![node::str_(heading_label)],
                ),
                node::definition_list(items),
            ],
        ))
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
                    let label = footnote_id(self.source, &node).unwrap_or_default();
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

pub(crate) fn contains_cjk(text: &str) -> bool {
    text.chars().any(|c| {
        matches!(
            c as u32,
            0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x3040..=0x30FF | 0xAC00..=0xD7AF
        )
    })
}
