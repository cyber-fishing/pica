//! The blocks on the open-container stack.

use crate::green::{GreenChild, NodeFlags};
use crate::refs::BlockReferences;

/// The marker data of a list or list item (CommonMark §5.2, §5.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ListData {
    /// The bullet character, or the ordered delimiter (`.` or `)`).
    pub marker: u8,
    /// `true` for an ordered list.
    pub ordered: bool,
    /// Columns of indentation before the marker.
    pub marker_offset: usize,
    /// Columns from the marker to the item content.
    pub padding: usize,
}

impl ListData {
    /// Returns `true` when an item with `other` continues a list of `self`.
    pub fn matches(&self, other: &Self) -> bool {
        self.ordered == other.ordered && self.marker == other.marker
    }
}

/// Which kind of fenced leaf block is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FenceKind {
    /// A fenced code block.
    Code,
    /// A `$$` math block.
    Math,
    /// A leading YAML or TOML frontmatter block.
    Frontmatter,
}

/// An open fenced block.
#[derive(Debug)]
pub(crate) struct Fence {
    /// What the fence opens.
    pub kind: FenceKind,
    /// The fence character.
    pub ch: u8,
    /// The length of the opening fence run.
    pub len: usize,
    /// Columns of indentation of the opening fence.
    pub indent: usize,
    /// The body lines collected so far.
    pub body: Vec<GreenChild>,
    /// For `FenceKind::Frontmatter`, whether a matching closing fence exists
    /// later in the document. When `false`, continuation is bounded to
    /// metadata header lines so an unclosed leading `---` does not swallow the
    /// document body.
    pub frontmatter_closed: bool,
    /// Blank lines buffered while an unclosed frontmatter block is open;
    /// flushed into `body` if another metadata line follows, otherwise emitted
    /// as sibling `BlankLines` when the unclosed frontmatter closes.
    pub pending_blank: Vec<GreenChild>,
}

/// One line of an open paragraph, as absolute byte offsets.
#[derive(Debug)]
pub(crate) struct ParaLine {
    /// Line prefix pieces (byte order mark, `ContainerPrefix`) that precede
    /// `start`.
    pub lead: Vec<GreenChild>,
    /// The first byte after the container prefix.
    pub start: usize,
    /// The end of the line content.
    pub end: usize,
    /// The end of the line ending.
    pub eol_end: usize,
}

/// The paragraph state.
#[derive(Debug, Default)]
pub(crate) struct Paragraph {
    /// The lines in order.
    pub lines: Vec<ParaLine>,
    /// `true` when the paragraph opened on the first line of a block quote,
    /// so its first line may be a callout header.
    pub callout_candidate: bool,
    /// `true` when the paragraph opened on the first line of a list item, so
    /// its first line may start with a task checkbox.
    pub task_candidate: bool,
}

/// The kind-specific state of an open block.
#[derive(Debug)]
pub(crate) enum OpenKind {
    /// The document root.
    Document,
    /// A block quote; `true` once its first line was promoted to a callout
    /// header.
    BlockQuote(bool),
    /// A list.
    List(ListData),
    /// A list item.
    Item(ListData),
    /// A footnote definition.
    Footnote,
    /// A paragraph.
    Paragraph(Paragraph),
    /// A fenced code, math or frontmatter block.
    Fence(Fence),
    /// An indented code block with its pending trailing blank lines.
    IndentedCode(Vec<GreenChild>),
    /// An HTML block of the given start condition (1–7).
    Html(u8),
    /// A GFM table.
    Table,
}

impl OpenKind {
    /// Returns `true` for leaf blocks that take every matched line verbatim.
    pub fn accepts_lines(&self) -> bool {
        matches!(self, Self::Fence(_) | Self::IndentedCode(_) | Self::Html(_))
    }

    /// Returns `true` when a block of this kind may contain leaf blocks.
    pub fn can_contain_leaf(&self) -> bool {
        matches!(
            self,
            Self::Document | Self::BlockQuote(_) | Self::Item(_) | Self::Footnote
        )
    }

    /// Returns `true` when a block of this kind may directly contain `child`.
    pub fn can_contain(&self, child: &Self) -> bool {
        match self {
            Self::List(_) => matches!(child, Self::Item(_)),
            _ => self.can_contain_leaf() && !matches!(child, Self::Item(_)),
        }
    }
}

/// A block on the open-container stack.
#[derive(Debug)]
pub(crate) struct OpenBlock {
    /// The kind-specific state.
    pub kind: OpenKind,
    /// The finished children so far.
    pub children: Vec<GreenChild>,
    /// A pending run of blank lines not yet wrapped in `BlankLines`.
    pub blank: Vec<GreenChild>,
    /// Whether the parser state was clean when `blank` started.
    pub blank_clean: bool,
    /// Definitions inside this block so far.
    pub refs: BlockReferences,
    /// Number of block children opened so far.
    pub blocks: u32,
    /// The line number on which the block was opened.
    pub line: u64,
    /// Whether the parser state was clean at the start of that line.
    pub clean: bool,
    /// Flags to record on the finished node.
    pub flags: NodeFlags,
}

impl OpenBlock {
    /// Creates an empty open block.
    pub fn new(kind: OpenKind, line: u64, clean: bool) -> Self {
        Self {
            kind,
            children: Vec::new(),
            blank: Vec::new(),
            blank_clean: false,
            refs: BlockReferences::default(),
            blocks: 0,
            line,
            clean,
            flags: NodeFlags::empty(),
        }
    }
}
