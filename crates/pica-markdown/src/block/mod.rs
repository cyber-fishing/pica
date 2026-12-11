//! The block-level parser.
//!
//! A faithful line-by-line implementation of the CommonMark 0.31.2
//! Appendix A open-container-stack algorithm (following the structure of the
//! reference implementation), extended with the GFM and Pica block rules
//! gated by [`DialectFlags`]. Unlike a renderer-oriented parser it is
//! lossless: every byte of every line is assigned to exactly one leaf token
//! of the finished green tree. See `docs/markdown-frontend.zh-CN.md` §5.1.

mod build;
mod container;
mod fence;
mod html;
mod leaf;
mod link_def;
mod list;
mod open;
mod paragraph;
mod starts;
mod table;

use std::sync::Arc;

use pica_buffer::TextSource;

pub(crate) use build::{bom_token, node};

use crate::dialect::DialectFlags;
use crate::green::{GreenChild, GreenNode, NodeFlags};
use crate::refs::BlockReferences;
use crate::syntax_kind::SyntaxKind;
use crate::text::{Cursor, is_blank, line_bounds, slice, sub};
use open::{OpenBlock, OpenKind};

/// A finished top-level block with the side information that incremental
/// reparsing needs.
#[derive(Clone, Debug)]
pub(crate) struct TopBlock {
    /// The block itself.
    pub green: Arc<GreenNode>,
    /// `true` when the parser state was clean (only the document open) at
    /// the start of the block's first line.
    pub clean: bool,
    /// The definitions inside the block, if any.
    pub refs: Option<Arc<BlockReferences>>,
}

/// Where a parse starts.
#[derive(Debug, Default)]
pub(crate) struct Resume {
    /// The absolute offset of the first line to parse.
    pub position: usize,
    /// A run of document-level blank lines that precedes `position` and may
    /// still grow.
    pub pending_blank: Vec<GreenChild>,
    /// Whether the parser state was clean when that run started.
    pub pending_clean: bool,
}

/// Decides whether a resumed parse may stop and splice the old tree.
pub(crate) trait SyncProbe {
    /// Called at the start of every line at which only the document is open.
    /// Returns `true` to stop before parsing the line.
    fn should_stop(&mut self, position: usize, line_blank: bool, pending_blank: bool) -> bool;
}

/// Parses top-level blocks from `resume.position` to the end of `source`, or
/// until `probe` asks to stop. Returns the blocks and whether it stopped.
pub(crate) fn parse_blocks<S: TextSource + ?Sized>(
    source: &S,
    dialect: DialectFlags,
    resume: Resume,
    mut probe: Option<&mut dyn SyncProbe>,
    allow_pack: bool,
) -> (Vec<TopBlock>, bool) {
    let mut parser = Parser::new(source, dialect, &resume, allow_pack);
    let mut document = OpenBlock::new(OpenKind::Document, 0, true);
    document.blank = resume.pending_blank;
    document.blank_clean = resume.pending_clean;
    parser.stack.push(document);

    let len = source.len();
    let mut position = resume.position;
    let mut stopped = false;
    while position < len {
        let (content_end, eol_end) = line_bounds(source, position);
        if eol_end <= position {
            break;
        }
        let line = slice(source, position..eol_end);
        let text = sub(&line, 0, content_end - position);
        let eol = sub(&line, content_end - position, line.len());

        parser.line_clean = parser.stack.len() == 1;
        if parser.line_clean
            && let Some(probe) = probe.as_deref_mut()
        {
            let pending = parser
                .stack
                .first()
                .is_some_and(|doc| !doc.blank.is_empty());
            if probe.should_stop(position, is_blank(text), pending) {
                parser.flush_blank();
                stopped = true;
                break;
            }
        }
        let mut cursor = Cursor::new(text, eol, position);
        parser.incorporate_line(&mut cursor);
        position = eol_end;
    }
    if !stopped {
        while parser.stack.len() > 1 {
            parser.finalize_top();
        }
        parser.flush_blank();
    }
    (parser.top, stopped)
}

/// The outcome of a continuation or block-start check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// The check did not apply.
    No,
    /// A container matched or opened; keep going on the same line.
    Container,
    /// The line has been fully handled.
    LineDone,
}

/// The block parser state.
pub(crate) struct Parser<'s, S: TextSource + ?Sized> {
    /// The text being parsed.
    pub source: &'s S,
    /// The enabled extensions.
    pub dialect: DialectFlags,
    /// The open blocks; `stack[0]` is the document.
    pub stack: Vec<OpenBlock>,
    /// Finished top-level blocks.
    pub top: Vec<TopBlock>,
    /// Large documents retain the compact representation of finished blocks.
    pack_blocks: bool,
    /// The number of the current line, starting at 1.
    pub line_no: u64,
    /// Whether only the document was open at the start of the current line.
    pub line_clean: bool,
    /// `true` until the first line of the document has been read.
    pub at_doc_start: bool,
    /// `true` while the byte order mark of the first line is unplaced.
    pub bom: bool,
    /// Container prefix pieces of the current line not yet placed.
    pub prefix: Vec<GreenChild>,
    /// The byte offset in the current line up to which bytes are placed.
    pub mark: usize,
    /// The index of the last container matched on the current line.
    pub last_matched: usize,
    /// `true` once unmatched containers have been closed on this line.
    pub all_closed: bool,
}

impl<'s, S: TextSource + ?Sized> Parser<'s, S> {
    fn new(source: &'s S, dialect: DialectFlags, resume: &Resume, allow_pack: bool) -> Self {
        Self {
            source,
            dialect,
            stack: Vec::new(),
            top: Vec::new(),
            pack_blocks: allow_pack && source.len() >= 16 * 1024,
            line_no: 0,
            line_clean: true,
            at_doc_start: resume.position == 0,
            bom: false,
            prefix: Vec::new(),
            mark: 0,
            last_matched: 0,
            all_closed: true,
        }
    }

    /// Processes one line (CommonMark Appendix A, phases 1–3).
    fn incorporate_line(&mut self, cur: &mut Cursor<'_>) {
        self.line_no += 1;
        self.mark = 0;
        self.prefix.clear();
        if self.at_doc_start {
            self.at_doc_start = false;
            if cur.text.starts_with('\u{feff}') {
                self.bom = true;
                cur.offset = '\u{feff}'.len_utf8();
                self.mark = cur.offset;
                cur.find_next_nonspace();
            }
            if self.dialect.frontmatter && self.try_frontmatter(cur) {
                return;
            }
        }

        // Phase 1: match the continuation markers of the open blocks.
        let mut container = 0;
        let mut index = 1;
        while index < self.stack.len() {
            cur.find_next_nonspace();
            match self.continue_block(index, cur) {
                Step::Container => container = index,
                Step::No => break,
                Step::LineDone => return,
            }
            index += 1;
        }
        self.last_matched = container;
        self.all_closed = container + 1 == self.stack.len();

        // Phase 2: open new blocks.
        let mut opened = false;
        let matched_leaf = self
            .stack
            .get(container)
            .is_some_and(|block| block.kind.accepts_lines());
        if !matched_leaf {
            loop {
                cur.find_next_nonspace();
                match self.try_start(container, cur) {
                    Step::No => break,
                    Step::Container => {
                        container = self.stack.len() - 1;
                        opened = true;
                    }
                    Step::LineDone => return,
                }
            }
        }

        // Phase 3: add the rest of the line.
        let blank = is_blank(cur.rest_from(self.mark));
        let tip_is_paragraph = self
            .stack
            .last()
            .is_some_and(|block| matches!(block.kind, OpenKind::Paragraph(_)));
        if !self.all_closed && !blank && tip_is_paragraph {
            self.add_paragraph_line(cur);
            return;
        }
        self.close_unmatched();
        let Some(tip) = self.stack.last() else {
            return;
        };
        match &tip.kind {
            OpenKind::Paragraph(_) => self.add_paragraph_line(cur),
            OpenKind::Fence(_) => self.add_fence_line(cur, blank),
            OpenKind::IndentedCode(_) => self.add_indented_code_line(cur, blank),
            OpenKind::Html(kind) => {
                let kind = *kind;
                self.add_html_line(cur, kind);
            }
            OpenKind::Table => self.add_table_row(cur),
            _ if blank && opened => {
                let pieces = self.rest_of_line(cur);
                if let Some(tip) = self.stack.last_mut() {
                    tip.children.extend(pieces);
                }
            }
            _ if blank => self.add_blank_line(cur),
            _ => self.open_paragraph(cur),
        }
    }

    /// Returns the line prefix pieces that belong at the start of the first
    /// node beginning on the current line, and clears them.
    pub fn take_lead(&mut self) -> Vec<GreenChild> {
        let mut lead = Vec::new();
        if std::mem::take(&mut self.bom) {
            lead.push(bom_token());
        }
        if !self.prefix.is_empty() {
            let pieces = std::mem::take(&mut self.prefix);
            lead.push(GreenChild::Node(node(SyntaxKind::ContainerPrefix, pieces)));
        }
        lead
    }

    /// Returns the lead, the unplaced rest of the line and the line ending.
    pub fn rest_of_line(&mut self, cur: &Cursor<'_>) -> Vec<GreenChild> {
        let mut pieces = self.take_lead();
        build::push_tokens(&mut pieces, cur.rest_from(self.mark));
        build::push_tokens(&mut pieces, cur.eol);
        self.mark = cur.text.len();
        pieces
    }

    /// Closes the open blocks that the current line did not match.
    pub fn close_unmatched(&mut self) {
        if !self.all_closed {
            while self.stack.len() > self.last_matched + 1 {
                self.finalize_top();
            }
            self.all_closed = true;
        }
    }

    /// Closes blocks until the tip can contain `kind`, then opens it.
    pub fn add_child(&mut self, kind: OpenKind) {
        while self.stack.len() > 1
            && !self
                .stack
                .last()
                .is_some_and(|tip| tip.kind.can_contain(&kind))
        {
            self.finalize_top();
        }
        self.flush_blank();
        let clean = self.stack.len() == 1 && self.line_clean;
        if let Some(parent) = self.stack.last_mut() {
            parent.blocks += 1;
        }
        self.stack.push(OpenBlock::new(kind, self.line_no, clean));
    }

    /// Appends a leaf block that is already complete (a heading or a
    /// thematic break), closing blocks that cannot contain it.
    pub fn push_leaf(&mut self, leaf: Arc<GreenNode>) {
        while self.stack.len() > 1
            && !self
                .stack
                .last()
                .is_some_and(|tip| tip.kind.can_contain_leaf())
        {
            self.finalize_top();
        }
        let clean = self.stack.len() == 1 && self.line_clean;
        if let Some(parent) = self.stack.last_mut() {
            parent.blocks += 1;
        }
        self.append(leaf, BlockReferences::default(), clean);
    }

    /// Appends a finished node to the tip of the stack.
    pub fn append(&mut self, mut green: Arc<GreenNode>, refs: BlockReferences, clean: bool) {
        self.flush_blank();
        if self.stack.len() == 1 {
            if self.pack_blocks {
                GreenNode::pack_block(&mut green);
            }
            self.top.push(TopBlock {
                green,
                clean,
                refs: refs.into_shared(),
            });
        } else if let Some(parent) = self.stack.last_mut() {
            parent.children.push(GreenChild::Node(green));
            parent.refs.extend(refs);
        }
    }

    /// Wraps the pending blank lines of the tip into a `BlankLines` node.
    pub fn flush_blank(&mut self) {
        let depth = self.stack.len();
        let Some(tip) = self.stack.last_mut() else {
            return;
        };
        if tip.blank.is_empty() {
            return;
        }
        let blank = node(SyntaxKind::BlankLines, std::mem::take(&mut tip.blank));
        if depth == 1 {
            self.top.push(TopBlock {
                green: blank,
                clean: tip.blank_clean,
                refs: None,
            });
        } else {
            tip.children.push(GreenChild::Node(blank));
        }
    }

    /// Adds `pieces` (one or more whole blank lines) to the pending blank
    /// run of the tip.
    pub fn push_blank(&mut self, pieces: Vec<GreenChild>, clean: bool) {
        if let Some(tip) = self.stack.last_mut() {
            if tip.blank.is_empty() {
                tip.blank_clean = clean;
            }
            tip.blank.extend(pieces);
        }
    }

    /// Adds the current (blank) line to the pending blank run of the tip.
    fn add_blank_line(&mut self, cur: &Cursor<'_>) {
        let clean = self.stack.len() == 1 && self.line_clean;
        let pieces = self.rest_of_line(cur);
        self.push_blank(pieces, clean);
    }

    /// Pops the tip and appends its finished node(s) to the new tip.
    pub fn finalize_top(&mut self) {
        if self.stack.len() <= 1 {
            return;
        }
        let Some(mut block) = self.stack.pop() else {
            return;
        };
        if !block.kind.accepts_lines() && !block.blank.is_empty() {
            let blank = node(SyntaxKind::BlankLines, std::mem::take(&mut block.blank));
            block.children.push(GreenChild::Node(blank));
        }
        let kind = match &mut block.kind {
            OpenKind::Document => return,
            OpenKind::BlockQuote(false) => SyntaxKind::BlockQuote,
            OpenKind::BlockQuote(true) => SyntaxKind::Callout,
            OpenKind::List(_) => {
                if list::is_tight(&block.children) {
                    block.flags |= NodeFlags::TIGHT_LIST;
                }
                SyntaxKind::List
            }
            OpenKind::Item(_) => SyntaxKind::ListItem,
            OpenKind::Footnote => SyntaxKind::FootnoteDefinition,
            OpenKind::Html(_) => SyntaxKind::HtmlBlock,
            OpenKind::Table => SyntaxKind::Table,
            OpenKind::Paragraph(paragraph) => {
                let paragraph = std::mem::take(paragraph);
                self.finalize_paragraph(paragraph, block.clean);
                return;
            }
            OpenKind::Fence(fence) => {
                let kind = fence.kind;
                let body = std::mem::take(&mut fence.body);
                let pending_blank = std::mem::take(&mut fence.pending_blank);
                fence::push_body(&mut block.children, kind, body);
                block.flags |= NodeFlags::MISSING_CLOSE;
                let green = GreenNode::new(fence::syntax_kind(kind), block.flags, block.children);
                self.append(green, block.refs, block.clean);
                if !pending_blank.is_empty() {
                    self.push_blank(pending_blank, false);
                }
                return;
            }
            OpenKind::IndentedCode(trailing) => {
                let trailing = std::mem::take(trailing);
                let code = node(SyntaxKind::IndentedCodeBlock, block.children);
                self.append(code, block.refs, block.clean);
                self.push_blank(trailing, false);
                return;
            }
        };
        if !block.refs.is_empty() {
            block.flags |= NodeFlags::HAS_REFERENCES;
        }
        let green = GreenNode::new(kind, block.flags, block.children);
        self.append(green, block.refs, block.clean);
    }
}
