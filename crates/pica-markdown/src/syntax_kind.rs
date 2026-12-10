//! Token and node kinds of the lossless concrete syntax tree.
//!
//! See `docs/markdown-frontend.zh-CN.md` §4 (lexer tokens) and §6.3 (node
//! structure). Leaf tokens carry a [`TokenKind`]; every interior node carries a
//! [`SyntaxKind`]. Syntactic roles such as delimiters and markers are interior
//! nodes wrapping the raw tokens they consist of, so each role has an exact
//! byte range.

/// The kind of a leaf token produced by the span-based lossless lexer.
///
/// The lexer never guesses at syntax: it only classifies runs of characters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TokenKind {
    /// A run of spaces, tabs or Unicode whitespace other than line endings.
    Whitespace,
    /// One line ending: `\n`, `\r\n` or a lone `\r`.
    LineEnding,
    /// A run of ordinary text with no syntactic significance.
    Text,
    /// A single `\`.
    Backslash,
    /// A run of `#`.
    HashRun,
    /// A run of `*`.
    AsteriskRun,
    /// A run of `_`.
    UnderscoreRun,
    /// A run of `` ` ``.
    BacktickRun,
    /// A run of `~`.
    TildeRun,
    /// A run of `$`.
    DollarRun,
    /// A single `^`.
    Caret,
    /// A single `>`.
    GreaterThan,
    /// A single `<`.
    LessThan,
    /// A single `[`.
    OpenBracket,
    /// A single `]`.
    CloseBracket,
    /// A single `(`.
    OpenParen,
    /// A single `)`.
    CloseParen,
    /// A single `!`.
    Bang,
    /// A single `|`.
    Pipe,
    /// A run of `-`.
    HyphenRun,
    /// A run of `=`.
    EqualsRun,
    /// A single `+`.
    Plus,
    /// A single `.`.
    Period,
    /// A single `:`.
    Colon,
    /// A single `"` or `'`.
    Quote,
    /// A single `&`.
    Ampersand,
    /// A single `;`.
    Semicolon,
    /// Any other punctuation, kept separate for flanking classification.
    OtherPunct,
    /// A UTF-8 byte order mark (`U+FEFF`) at offset `0`. The lexer itself
    /// never produces it; the block parser emits it only at the very start of
    /// a document, where it is not part of the first line's content.
    ByteOrderMark,
}

/// The kind of an interior node of the concrete syntax tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SyntaxKind {
    // --- Document and block containers -----------------------------------
    /// The root node. Its children are the top-level blocks.
    Document,
    /// A block quote (`> ...`).
    BlockQuote,
    /// A block quote promoted to a callout by a `[!TYPE]` header.
    Callout,
    /// The `[!TYPE]` marker and optional title on a callout's first line.
    CalloutHeader,
    /// A bullet or ordered list.
    List,
    /// One item of a [`SyntaxKind::List`].
    ListItem,
    /// A footnote definition block (`[^id]: ...`).
    FootnoteDefinition,

    // --- Leaf blocks ------------------------------------------------------
    /// One or more consecutive blank lines.
    BlankLines,
    /// A paragraph.
    Paragraph,
    /// An ATX or setext heading.
    Heading,
    /// A thematic break (`---`, `***`, `___`).
    ThematicBreak,
    /// A fenced code block.
    FencedCodeBlock,
    /// An indented code block.
    IndentedCodeBlock,
    /// A block-level math block (`$$ ... $$`).
    MathBlock,
    /// An HTML block.
    HtmlBlock,
    /// A link reference definition (`[label]: destination "title"`).
    LinkReferenceDefinition,
    /// A leading YAML (`---`) or TOML (`+++`) metadata block.
    Frontmatter,
    /// A GFM pipe table.
    Table,
    /// The header row of a table.
    TableHeaderRow,
    /// The delimiter row of a table, which carries column alignment.
    TableDelimiterRow,
    /// A body row of a table.
    TableBodyRow,
    /// One cell of a table row.
    TableCell,

    // --- Block-level roles ------------------------------------------------
    /// Container continuation markers and indentation repeated at the start
    /// of a line that belongs to an already open container.
    ContainerPrefix,
    /// A heading marker: an ATX `#` run or a setext underline.
    HeadingMarker,
    /// A block quote marker (`>` and its optional following space).
    QuoteMarker,
    /// A list item marker (`-`, `*`, `+`, `1.`, `1)`).
    ListMarker,
    /// A task list checkbox (`[ ]`, `[x]`, `[X]`).
    TaskCheckbox,
    /// The opening fence of a code block or frontmatter block.
    OpenFence,
    /// The closing fence of a code block or frontmatter block.
    CloseFence,
    /// The info string following an opening code fence.
    InfoString,
    /// The literal content of a code block.
    CodeBody,
    /// The literal content of a frontmatter block.
    FrontmatterBody,
    /// The opening `$$` of a math block.
    OpenMathFence,
    /// The closing `$$` of a math block.
    CloseMathFence,
    /// The literal content of a math block or inline math span.
    MathBody,
    /// The `[^` ... `]:` marker of a footnote definition, or `[^` ... `]` of a
    /// footnote reference.
    FootnoteMarker,
    /// The identifier inside a footnote marker.
    FootnoteId,
    /// A link or footnote reference label, including its brackets.
    RefLabel,
    /// A link or image destination.
    Destination,
    /// A link or image title, including its quotes or parentheses.
    Title,

    // --- Inline nodes -----------------------------------------------------
    /// The inline content of a paragraph, heading or table cell.
    InlineContent,
    /// Emphasis (`*x*`, `_x_`).
    Emphasis,
    /// Strong emphasis (`**x**`, `__x__`).
    Strong,
    /// GFM strikethrough (`~x~`, `~~x~~`).
    Strikethrough,
    /// Highlighted mark (`==x==`).
    Highlight,
    /// Superscript (`^x^`).
    Superscript,
    /// Subscript (`~x~` when the subscript extension claims it).
    Subscript,
    /// A code span.
    CodeSpan,
    /// An inline math span (`$x$`, `\(x\)`).
    InlineMath,
    /// An inline or reference link.
    Link,
    /// An inline or reference image.
    Image,
    /// The bracketed text of a link or the alt text of an image.
    LinkText,
    /// A `<scheme:...>` autolink or a GFM extended autolink.
    Autolink,
    /// Raw inline HTML.
    InlineHtml,
    /// A footnote reference (`[^id]`).
    FootnoteRef,
    /// An explicit inline glossary term reference (`[[term:Term]]` or `[[term:Term|Display]]`).
    TermRef,
    /// A backslash escape (`\*`).
    Escape,
    /// An entity or numeric character reference (`&amp;`, `&#35;`).
    CharacterReference,
    /// A hard line break.
    HardBreak,
    /// A soft line break.
    SoftBreak,
    /// The opening delimiter of an inline node.
    OpenDelim,
    /// The closing delimiter of an inline node.
    CloseDelim,
    /// The opening delimiter of an inline math span.
    OpenMathDelim,
    /// The closing delimiter of an inline math span.
    CloseMathDelim,
}
