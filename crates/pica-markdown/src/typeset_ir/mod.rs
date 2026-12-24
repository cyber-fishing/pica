//! Platform-agnostic Pica Unified Document & Typesetting IR (#594 Phase 3).
//!
//! Lowers Pica's lossless CST (`SyntaxTree` + `TextSource`) and active Layer 2
//! `CustomSyntaxRuleSet` into a deterministic intermediate representation with:
//! - Exact 1:1 `source_span: Range<usize>` on every semantic block & inline node,
//! - Forward `counter` evaluation with `counter_reset_on` heading levels
//!   (e.g. `Theorem 2.1`, `Lemma 2.2`, equation `(1)`),
//! - Read-only `SynthesizedAdornment`s (auto-numbers, QED `□`) cleanly separated
//!   from editable source bytes,
//! - `@label` cross-reference indexing (`{#thm:main}` -> `@thm:main`).
//!
//! Driven by one IR, Pica powers live rendering, Pandoc JSON AST lowering, and
//! sandbox-safe Typst lowering without duplicating parser logic.

mod lower;

use std::collections::BTreeMap;
use std::ops::Range;

use serde::{Deserialize, Serialize};

pub use self::lower::lower_to_typeset_ir;

/// Read-only synthesized decoration produced by the typesetting engine
/// (caret skips it; never written into `Rope`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SynthesizedAdornment {
    /// Display text such as `"Theorem 2.1"` or `"□"`.
    pub text: String,
    /// Placement relative to the owning block (`leading` or `trailing`).
    pub placement: AdornmentPlacement,
}

/// Position of a [`SynthesizedAdornment`] relative to its block.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdornmentPlacement {
    /// Leading prefix (e.g. `Theorem 2.1` or equation tag `(3)`).
    Leading,
    /// Trailing symbol (e.g. proof QED `□`).
    Trailing,
}

/// Indexed cross-reference target (`{#thm:foo}` / `{#eq:bar}`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrossRefTarget {
    /// Normalized label ID without leading `#` or `@` (e.g. `"thm:euler"`).
    pub label: String,
    /// Resolved human display text (e.g. `"Theorem 2.1"` or `"(1)"`).
    pub display: String,
    /// Owning top-level block byte range inside the source document.
    pub source_span: Range<usize>,
}

/// One inline semantic run inside a [`TypesetBlock`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TypesetInline {
    /// Plain prose run with exact source byte span.
    Text {
        /// Literal prose text.
        text: String,
        /// Exact source byte range.
        source_span: Range<usize>,
    },
    /// Strong emphasis (`**...**`).
    Strong {
        /// Nested inline children.
        children: Vec<TypesetInline>,
        /// Exact source byte range.
        source_span: Range<usize>,
    },
    /// Emphasis (`*...*`).
    Emphasis {
        /// Nested inline children.
        children: Vec<TypesetInline>,
        /// Exact source byte range.
        source_span: Range<usize>,
    },
    /// Strikethrough (`~~...~~`).
    Strikethrough {
        /// Nested inline children.
        children: Vec<TypesetInline>,
        /// Exact source byte range.
        source_span: Range<usize>,
    },
    /// Inline code (`` `...` ``).
    Code {
        /// Code text.
        code: String,
        /// Exact source byte range.
        source_span: Range<usize>,
    },
    /// Inline LaTeX math (`$...$`).
    Math {
        /// Raw LaTeX expression without `$` delimiters.
        latex: String,
        /// Exact source byte range.
        source_span: Range<usize>,
    },
    /// Hyperlink (`[text](url)`).
    Link {
        /// Link label children.
        children: Vec<TypesetInline>,
        /// Destination URL.
        destination: String,
        /// Exact source byte range.
        source_span: Range<usize>,
    },
    /// Inline image (`![alt](src)`).
    Image {
        /// Alternate text.
        alt: String,
        /// Destination source path or URL.
        destination: String,
        /// Exact source byte range.
        source_span: Range<usize>,
    },
    /// Resolved `@label` cross-reference (`#594 Phase 3`).
    CrossRef {
        /// Target label ID (e.g. `"thm:euler"`).
        label: String,
        /// Resolved counter/heading display string (or `@label` if unresolved).
        resolved_text: String,
        /// Exact source byte range.
        source_span: Range<usize>,
    },
    /// Soft line break.
    SoftBreak,
}

/// Semantic kind of one top-level [`TypesetBlock`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TypesetBlockKind {
    /// ATX or Setext heading (`level: 1..=6`).
    Heading {
        /// Heading level `1..=6`.
        level: u8,
        /// Optional anchor/label slug.
        slug: String,
        /// Inline heading content.
        inlines: Vec<TypesetInline>,
    },
    /// Standard prose paragraph.
    Paragraph {
        /// Inline prose runs.
        inlines: Vec<TypesetInline>,
    },
    /// Display math equation (`$$...$$`).
    MathBlock {
        /// LaTeX body text.
        latex: String,
        /// Optional resolved equation number (e.g. `"(1)"`).
        number: Option<String>,
    },
    /// Fenced or indented code block.
    CodeBlock {
        /// Optional language info string.
        language: String,
        /// Code body text.
        code: String,
    },
    /// Blockquote container.
    BlockQuote {
        /// Quoted plain or markdown text lines.
        body: String,
    },
    /// Bullet or ordered list.
    List {
        /// `true` for ordered list (`1.`), `false` for unordered list (`-`).
        ordered: bool,
        /// Flattened list item texts.
        items: Vec<String>,
    },
    /// GFM pipe table.
    Table {
        /// Header cell texts.
        headers: Vec<String>,
        /// Body rows of cell texts.
        rows: Vec<Vec<String>>,
    },
    /// Thematic horizontal rule (`---`).
    ThematicBreak,
    /// Layer 2 declarative custom environment block (`:::thm`, `:::proof`, `:::fold`, etc.).
    Environment {
        /// Rule ID (e.g. `"theorem-block"`).
        rule_id: String,
        /// Fence keyword (e.g. `"thm"`, `"proof"`).
        fence_type: String,
        /// Optional explicit title from the opening fence line.
        title: String,
        /// Optional counter label resolved by the typesetting engine (e.g. `"Theorem 2.1"`).
        counter_label: Option<String>,
        /// Optional QED trailing symbol (e.g. `"□"`).
        qed_symbol: Option<String>,
        /// Inner Markdown body text.
        body: String,
    },
}

/// One lowered block node in [`TypesetDocument`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypesetBlock {
    /// Exact top-level UTF-8 byte span inside the source `Rope`.
    pub source_span: Range<usize>,
    /// 1-based starting source line number.
    pub start_line: usize,
    /// Optional `{#label}` attached to this block.
    pub label: Option<String>,
    /// Read-only synthesized adornments (never stored in `Rope`).
    pub adornments: Vec<SynthesizedAdornment>,
    /// Semantic payload.
    pub kind: TypesetBlockKind,
}

/// Complete lowered Pica Unified Document & Typesetting IR.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypesetDocument {
    /// Ordered semantic blocks with exact lossless byte spans.
    pub blocks: Vec<TypesetBlock>,
    /// Indexed `{#label}` targets resolved across the document.
    pub cross_refs: BTreeMap<String, CrossRefTarget>,
}
