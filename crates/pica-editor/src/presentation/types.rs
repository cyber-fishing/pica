//! The data model of a presented block.

use std::ops::Range;

use bitflags::bitflags;
use pica_buffer::BufferOffset;

/// The presentation of one top-level block: what a canvas draws for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockPresentation {
    /// The byte range of the top-level block.
    pub range: Range<BufferOffset>,
    /// The leaf blocks of the block in document order.
    pub leaves: Vec<Leaf>,
}

/// One leaf block with the containers it sits in.
///
/// The canvas lays out one text box per leaf, indented by its containers, and
/// draws the container decorations beside it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Leaf {
    /// Everything the leaf paints: it starts where the previous leaf of the
    /// block ended (the first leaf at the block start) and ends with the leaf
    /// block node, line ending included; the last leaf of a block also takes
    /// any bytes after its node (a trailing space after a callout header, say). So the leaves of a block are
    /// contiguous and together cover exactly the block; the container
    /// markers, checkboxes and whitespace before the content (`> `, `- [ ] `,
    /// `[^1]: `) belong to the leaf they open.
    pub range: Range<BufferOffset>,
    /// The leaf block node itself, the part of `range` after the markers.
    pub content_range: Range<BufferOffset>,
    /// What kind of leaf block this is.
    pub kind: LeafKind,
    /// The containers the leaf sits in, outermost first.
    pub containers: Vec<Container>,
    /// The leaf's display text in order, see [`Run`]. Unfolded markers in
    /// front of the content are `SYNTAX` runs.
    pub runs: Vec<Run>,
}

/// The kind of a leaf block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LeafKind {
    /// A paragraph.
    Paragraph,
    /// The title line of a callout. `marker` covers `[!TYPE]`, its optional
    /// fold sign and the separating whitespace; `title` is the custom inline
    /// title, absent when the canvas should supply the type's default title.
    CalloutTitle {
        /// The source marker hidden by the default Live projection.
        marker: Range<BufferOffset>,
        /// The optional custom title, including inline formatting and math.
        title: Option<Range<BufferOffset>>,
    },
    /// An ATX or setext heading.
    Heading {
        /// The heading level, `1` to `6`.
        level: u8,
    },
    /// A fenced or indented code block.
    CodeBlock {
        /// The first word of the info string, if any.
        language: Option<String>,
    },
    /// A `$$` math block.
    MathBlock,
    /// A thematic break.
    ThematicBreak,
    /// An HTML block.
    HtmlBlock,
    /// A pipe table.
    Table,
    /// A YAML or TOML frontmatter block.
    Frontmatter,
    /// A link reference definition.
    Definition,
    /// One or more lines with only whitespace.
    Blank,
    /// A line holding only container markers, such as an empty list item,
    /// quote or footnote. It still owns a visible marker or an editing row.
    ContainerLine,
}

/// A container a leaf sits in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Container {
    /// A block quote.
    Quote,
    /// A block quote promoted to a callout.
    Callout {
        /// The lowercased callout type, `note` for `[!NOTE]`.
        kind: String,
        /// The callout node's source range, distinguishing adjacent callouts
        /// of the same type when the canvas paints one continuous card.
        range: Range<BufferOffset>,
        /// Optional fold modifier from `[!TYPE]-` (`Some(true)` = collapsed by
        /// default) or `[!TYPE]+` (`Some(false)` = expanded by default).
        fold: Option<bool>,
    },
    /// A list item.
    ListItem {
        /// The kind of marker the item has.
        marker: ListMarker,
        /// `true` only for the first leaf of the item, where the bullet is
        /// drawn.
        first: bool,
    },
    /// A footnote definition.
    Footnote {
        /// The footnote label as written.
        id: String,
        /// `true` only for the first leaf of the definition.
        first: bool,
    },
}

/// The marker of a list item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListMarker {
    /// A `-`, `*` or `+` bullet.
    Bullet,
    /// An ordered item.
    Ordered {
        /// The item number: the list's start number plus the item's index.
        number: u64,
        /// The delimiter written in the source (`.` or `)`).
        delimiter: char,
    },
    /// A task item.
    Task {
        /// Whether the checkbox is checked.
        checked: bool,
        /// The offset of the checkbox's opening bracket, for toggling it.
        at: BufferOffset,
    },
}

/// The semantic role of a run in the Markdown concrete syntax tree.
///
/// Unlike [`RunStyle`], which describes inline presentation such as bold and
/// italic, this class survives in Raw Source mode and lets a theme colour
/// structural tokens without reparsing their text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TokenClass {
    /// Ordinary prose or code without a more specific role.
    #[default]
    Text,
    /// Heading content.
    Heading,
    /// Block quote, list, task, footnote and callout markers.
    Marker,
    /// Emphasis, code, math, link and fence delimiters.
    Delimiter,
    /// Literal code content.
    Code,
    /// Mathematical source.
    Math,
    /// Link text or image alt text.
    Link,
    /// A link/image destination or title.
    LinkTarget,
    /// Frontmatter content.
    Frontmatter,
    /// Table content.
    Table,
    /// Raw HTML.
    Html,
}

/// A piece of a leaf's display text with one style.
///
/// The runs of a leaf tile its text exactly: concatenating `text[run.range]`
/// yields the leaf's buffer text without the display map's folds and without
/// the leaf's last visible line ending. A run never spans a fold, a style change or
/// a line ending; a line ending inside the leaf is a run of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    /// The buffer range of the run, on character boundaries.
    pub range: Range<BufferOffset>,
    /// How the run is styled.
    pub style: RunStyle,
    /// The source-level semantic token, derived from the CST.
    pub class: TokenClass,
    /// The link or image the run belongs to.
    pub link: Option<LinkTarget>,
}

/// Where a link, image or autolink points.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkTarget {
    /// The resolved, unescaped destination; empty for a reference whose
    /// definition has an empty destination.
    pub destination: String,
    /// The range of the `Link`, `Image` or `Autolink` node.
    pub node: Range<BufferOffset>,
}

bitflags! {
    /// The styles of a [`Run`]; nested nodes combine by union.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct RunStyle: u16 {
        /// Inside strong emphasis.
        const STRONG = 1 << 0;
        /// Inside emphasis.
        const EMPHASIS = 1 << 1;
        /// Inside strikethrough.
        const STRIKETHROUGH = 1 << 2;
        /// Inside a code span, or a code block.
        const CODE = 1 << 3;
        /// Inside a superscript.
        const SUPERSCRIPT = 1 << 4;
        /// Inside a subscript.
        const SUBSCRIPT = 1 << 5;
        /// Inside inline or block math.
        const MATH = 1 << 6;
        /// Inside a link or autolink.
        const LINK = 1 << 7;
        /// Inside an image.
        const IMAGE = 1 << 8;
        /// Raw inline HTML or an HTML block.
        const HTML = 1 << 9;
        /// A revealed marker or delimiter, drawn dimmed.
        const SYNTAX = 1 << 10;
        /// A footnote reference.
        const FOOTNOTE_REF = 1 << 11;
        /// Part of a hard line break.
        const HARD_BREAK = 1 << 12;
        /// Inside highlighted text (`==x==`).
        const HIGHLIGHT = 1 << 13;
        /// An explicit inline glossary reference (`[[term:Term]]` / `[[term:Term|Display]]`).
        const TERM_REF = 1 << 14;
    }
}
