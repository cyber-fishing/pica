//! Flattening a top-level block into leaves with their container stacks.
//!
//! The walk keeps the open containers in a vector and uses an explicit work
//! stack, so nesting depth costs heap, not call stack.

use std::ops::Range;

use pica_buffer::{BufferOffset, Rope, TextSource};
use pica_markdown::{RedElement, RedNode, RedToken, SyntaxKind, SyntaxTree, TokenKind};

use super::runs::into_runs;
use super::text::{node_text, tokens_text};
use super::types::{Container, Leaf, LeafKind, ListMarker, RunStyle, TokenClass};
use super::walk::{Span, Walk};
use crate::DisplayMap;

enum Work {
    /// Visits a node; `ordinal` is the number of an item of an ordered list.
    Visit(RedNode, Option<u64>),
    /// The title line of a callout: its header and the line ending after it.
    Title(RedNode, Option<RedToken>),
    /// Leaves the container opened by the node.
    Exit(RedNode),
}

/// Returns the leaves of the top-level `block`, in document order.
pub(super) fn leaves(
    text: &Rope,
    syntax: &SyntaxTree,
    map: &DisplayMap,
    block: RedNode,
) -> Vec<Leaf> {
    let block_range = block.range();
    let mut flattener = Flattener {
        text,
        syntax,
        map,
        tokens: block.descendant_tokens(),
        cursor: block_range.start,
        containers: Vec::new(),
        opened: Vec::new(),
        pending: Vec::new(),
    };
    let mut stack = vec![Work::Visit(block, None)];
    while let Some(work) = stack.pop() {
        match work {
            Work::Visit(node, ordinal) => flattener.visit(node, ordinal, &mut stack),
            Work::Title(header, ending) => flattener.title(&header, ending),
            Work::Exit(node) => flattener.exit(&node),
        }
    }
    flattener.finish(&block_range)
}

/// A leaf whose runs are not computed yet: the last leaf of a block also
/// takes the bytes after its content, which are only known at the end.
struct Pending {
    content_range: Range<BufferOffset>,
    kind: LeafKind,
    containers: Vec<Container>,
    spans: Vec<Span>,
}

struct Flattener<'a> {
    text: &'a Rope,
    syntax: &'a SyntaxTree,
    map: &'a DisplayMap,
    /// Every token of the block, in order.
    tokens: Vec<RedToken>,
    /// Where the previous leaf ended.
    cursor: BufferOffset,
    containers: Vec<Container>,
    /// For each open container, how many leaves existed when it opened.
    opened: Vec<usize>,
    pending: Vec<Pending>,
}

impl Flattener<'_> {
    fn visit(&mut self, node: RedNode, ordinal: Option<u64>, stack: &mut Vec<Work>) {
        match node.kind() {
            SyntaxKind::BlockQuote => self.open(node, Container::Quote, stack),
            SyntaxKind::Callout => {
                let kind = self.callout_kind(&node);
                let range = node.range();
                let elements: Vec<RedElement> = node.children().collect();
                self.containers.push(Container::Callout { kind, range });
                self.opened.push(self.pending.len());
                stack.push(Work::Exit(node));
                for (index, element) in elements.iter().enumerate().rev() {
                    let RedElement::Node(child) = element else {
                        continue;
                    };
                    if child.kind() == SyntaxKind::CalloutHeader {
                        // The line ending after the header, past any
                        // trailing whitespace.
                        let ending = elements
                            .iter()
                            .skip(index + 1)
                            .find_map(|element| match element {
                                RedElement::Token(token)
                                    if token.kind() == TokenKind::Whitespace =>
                                {
                                    None
                                }
                                other => Some(other),
                            })
                            .and_then(|element| match element {
                                RedElement::Token(token)
                                    if token.kind() == TokenKind::LineEnding =>
                                {
                                    Some(token.clone())
                                }
                                _ => None,
                            });
                        stack.push(Work::Title(child.clone(), ending));
                    } else {
                        stack.push(Work::Visit(child.clone(), None));
                    }
                }
            }
            SyntaxKind::List => self.visit_list(&node, stack),
            SyntaxKind::ListItem => {
                let marker = self.list_marker(&node, ordinal);
                self.open(
                    node,
                    Container::ListItem {
                        marker,
                        first: true,
                    },
                    stack,
                );
            }
            SyntaxKind::FootnoteDefinition => {
                let id = self.footnote_id(&node);
                self.open(node, Container::Footnote { id, first: true }, stack);
            }
            SyntaxKind::Paragraph => self.leaf(&node, LeafKind::Paragraph, RunStyle::empty(), true),
            SyntaxKind::Heading => {
                let level = heading_level(&node);
                self.leaf(&node, LeafKind::Heading { level }, RunStyle::empty(), true);
            }
            SyntaxKind::FencedCodeBlock => {
                let language = self.language(&node);
                self.leaf(
                    &node,
                    LeafKind::CodeBlock { language },
                    RunStyle::CODE,
                    false,
                );
            }
            SyntaxKind::IndentedCodeBlock => {
                let kind = LeafKind::CodeBlock { language: None };
                self.leaf(&node, kind, RunStyle::CODE, false);
            }
            SyntaxKind::MathBlock => self.leaf(&node, LeafKind::MathBlock, RunStyle::MATH, false),
            SyntaxKind::HtmlBlock => self.leaf(&node, LeafKind::HtmlBlock, RunStyle::HTML, false),
            SyntaxKind::ThematicBreak => {
                self.leaf(&node, LeafKind::ThematicBreak, RunStyle::empty(), false);
            }
            SyntaxKind::Table => self.leaf(&node, LeafKind::Table, RunStyle::empty(), true),
            SyntaxKind::Frontmatter => {
                self.leaf(&node, LeafKind::Frontmatter, RunStyle::empty(), false);
            }
            SyntaxKind::LinkReferenceDefinition => {
                self.leaf(&node, LeafKind::Definition, RunStyle::empty(), false);
            }
            SyntaxKind::BlankLines => self.leaf(&node, LeafKind::Blank, RunStyle::empty(), false),
            // Markers, prefixes and checkboxes are not blocks.
            _ => {}
        }
    }

    /// Opens `container` for the children of `node`.
    fn open(&mut self, node: RedNode, container: Container, stack: &mut Vec<Work>) {
        self.flush_lines(node.range().start);
        self.containers.push(container);
        self.opened.push(self.pending.len());
        let children: Vec<RedNode> = node.child_nodes().collect();
        stack.push(Work::Exit(node));
        stack.extend(
            children
                .into_iter()
                .rev()
                .map(|child| Work::Visit(child, None)),
        );
    }

    /// Visits the items of a list, numbering them when the list is ordered.
    fn visit_list(&self, list: &RedNode, stack: &mut Vec<Work>) {
        let children: Vec<RedNode> = list.child_nodes().collect();
        let start = children
            .iter()
            .find(|child| child.kind() == SyntaxKind::ListItem)
            .and_then(|item| self.item_number(item));
        let mut items = 0_u64;
        let mut work = Vec::with_capacity(children.len());
        for child in children {
            let ordinal = if child.kind() == SyntaxKind::ListItem {
                let ordinal = start.map(|start| start.saturating_add(items));
                items = items.saturating_add(1);
                ordinal
            } else {
                None
            };
            work.push(Work::Visit(child, ordinal));
        }
        stack.extend(work.into_iter().rev());
    }

    /// The number written in the marker of an ordered item; `None` for a
    /// bullet.
    fn item_number(&self, item: &RedNode) -> Option<u64> {
        let marker = item
            .child_nodes()
            .find(|child| child.kind() == SyntaxKind::ListMarker)?;
        let digits = marker.children().find_map(|element| match element {
            RedElement::Token(token) if token.kind() == TokenKind::Text => Some(token),
            _ => None,
        })?;
        Some(
            self.text
                .slice(digits.range())
                .parse::<u64>()
                .unwrap_or_default(),
        )
    }

    fn list_marker(&self, item: &RedNode, ordinal: Option<u64>) -> ListMarker {
        let checkbox = item
            .child_nodes()
            .find(|child| child.kind() == SyntaxKind::TaskCheckbox);
        match (checkbox, ordinal) {
            (Some(checkbox), _) => ListMarker::Task {
                checked: checkbox.children().any(
                    |element| matches!(element, RedElement::Token(t) if t.kind() == TokenKind::Text),
                ),
                at: checkbox.range().start,
            },
            (None, Some(number)) => ListMarker::Ordered { number },
            (None, None) => ListMarker::Bullet,
        }
    }

    fn footnote_id(&self, definition: &RedNode) -> String {
        definition
            .child_nodes()
            .find(|child| child.kind() == SyntaxKind::FootnoteMarker)
            .and_then(|marker| {
                marker
                    .child_nodes()
                    .find(|child| child.kind() == SyntaxKind::FootnoteId)
            })
            .map(|id| node_text(self.text, &id))
            .unwrap_or_default()
    }

    /// The lowercased type of a callout, from the text between `[!` and `]`.
    fn callout_kind(&self, callout: &RedNode) -> String {
        let Some(header) = callout
            .child_nodes()
            .find(|child| child.kind() == SyntaxKind::CalloutHeader)
        else {
            return String::new();
        };
        let tokens: Vec<RedToken> = header
            .children()
            .filter_map(|element| match element {
                RedElement::Token(token) => Some(token),
                RedElement::Node(_) => None,
            })
            .skip_while(|token| token.kind() != TokenKind::Bang)
            .skip(1)
            .take_while(|token| token.kind() != TokenKind::CloseBracket)
            .collect();
        tokens_text(self.text, &tokens).to_lowercase()
    }

    /// The first word of a fenced block's info string.
    fn language(&self, block: &RedNode) -> Option<String> {
        let info = block
            .child_nodes()
            .find(|child| child.kind() == SyntaxKind::InfoString)?;
        let tokens: Vec<RedToken> = info
            .descendant_tokens()
            .into_iter()
            .take_while(|token| token.kind() != TokenKind::Whitespace)
            .collect();
        let word = tokens_text(self.text, &tokens);
        (!word.is_empty()).then_some(word)
    }

    /// Leaves a container; one that never held a leaf gets an empty one so
    /// its bullet has a line to sit on and its markers belong to a leaf.
    fn exit(&mut self, node: &RedNode) {
        let unfilled = self.opened.pop() == Some(self.pending.len());
        if unfilled {
            let ending = node.children().find_map(|element| match element {
                RedElement::Token(token) if token.kind() == TokenKind::LineEnding => {
                    Some(token.range())
                }
                _ => None,
            });
            let end = node.range().end;
            match ending {
                Some(ending) => self.blank_line(ending),
                None => self.record(end..end, LeafKind::Blank, Vec::new()),
            }
        }
        self.containers.pop();
    }

    /// Records a `Blank` leaf for one line holding only container markers; the
    /// line ending is its last one, like any other leaf's.
    fn blank_line(&mut self, ending: Range<BufferOffset>) {
        let span = Span {
            range: ending.clone(),
            style: RunStyle::SYNTAX,
            class: TokenClass::Marker,
            link: None,
            line_ending: true,
        };
        self.record(ending, LeafKind::Blank, vec![span]);
    }

    /// Gives every line between the previous leaf and `until` that holds no
    /// leaf of its own (the opening line of a container whose first child
    /// starts later) a `Blank` leaf in the containers open at that line, so
    /// each line that starts a container maps to a distinct leaf.
    fn flush_lines(&mut self, until: BufferOffset) {
        let first = self
            .tokens
            .partition_point(|token| token.range().start < self.cursor);
        let endings: Vec<Range<BufferOffset>> = self
            .tokens
            .iter()
            .skip(first)
            .take_while(|token| token.range().end <= until)
            .filter(|token| token.kind() == TokenKind::LineEnding)
            .map(RedToken::range)
            .filter(|range| range.start < range.end)
            .collect();
        for ending in endings {
            self.blank_line(ending);
        }
    }

    /// Presents the title line of a callout as a dedicated leaf: the header,
    /// the whitespace after it and the line ending. The marker and optional
    /// custom title remain separate ranges so the canvas can synthesize a
    /// default title without replacing or reparsing inline source.
    fn title(&mut self, header: &RedNode, ending: Option<RedToken>) {
        let walk = Walk {
            text: self.text,
            syntax: self.syntax,
            base: RunStyle::empty(),
            resolve_inline: true,
        };
        let title = header
            .child_nodes()
            .find(|child| child.kind() == SyntaxKind::InlineContent)
            .map(|title| title.range());
        let marker = header.range().start
            ..title
                .as_ref()
                .map_or_else(|| header.range().end, |title| title.start);
        let mut spans = walk.spans(vec![RedElement::Node(header.clone())]);
        let mut range = header.range();
        if let Some(ending) = ending {
            range.end = ending.range().end;
            spans.extend(self.marker_spans(header.range().end..range.end));
        }
        self.push_leaf(range, LeafKind::CalloutTitle { marker, title }, spans);
    }

    /// Presents a leaf block node.
    fn leaf(&mut self, node: &RedNode, kind: LeafKind, base: RunStyle, resolve_inline: bool) {
        let walk = Walk {
            text: self.text,
            syntax: self.syntax,
            base,
            resolve_inline,
        };
        let spans = walk.spans(vec![RedElement::Node(node.clone())]);
        self.push_leaf(node.range(), kind, spans);
    }

    /// Records a leaf after the empty lines before it.
    fn push_leaf(&mut self, content_range: Range<BufferOffset>, kind: LeafKind, spans: Vec<Span>) {
        self.flush_lines(content_range.start);
        self.record(content_range, kind, spans);
    }

    /// Records a leaf in the current containers and marks them as no longer
    /// waiting for their first leaf.
    fn record(&mut self, content_range: Range<BufferOffset>, kind: LeafKind, spans: Vec<Span>) {
        let containers = self.containers.clone();
        for container in &mut self.containers {
            match container {
                Container::ListItem { first, .. } | Container::Footnote { first, .. } => {
                    *first = false;
                }
                Container::Quote | Container::Callout { .. } => {}
            }
        }
        let mut all = self.marker_spans(self.cursor..content_range.start);
        all.extend(spans);
        self.cursor = content_range.end;
        self.pending.push(Pending {
            content_range,
            kind,
            containers,
            spans: all,
        });
    }

    /// The tokens in `range`, which lies between two leaves: container
    /// markers, checkboxes and the whitespace around them, all syntax.
    fn marker_spans(&self, range: Range<BufferOffset>) -> Vec<Span> {
        let first = self
            .tokens
            .partition_point(|token| token.range().start < range.start);
        self.tokens
            .iter()
            .skip(first)
            .take_while(|token| token.range().end <= range.end)
            .filter(|token| token.range().start < token.range().end)
            .map(|token| Span {
                range: token.range(),
                style: RunStyle::SYNTAX,
                class: TokenClass::Marker,
                link: None,
                line_ending: token.kind() == TokenKind::LineEnding,
            })
            .collect()
    }

    /// Computes the runs of every leaf; the first leaf starts at the block
    /// start, each other leaf where the previous one ended, and the last
    /// one ends at the block end.
    fn finish(mut self, block: &Range<BufferOffset>) -> Vec<Leaf> {
        let tail = self.marker_spans(self.cursor..block.end);
        if let Some(last) = self.pending.last_mut() {
            last.spans.extend(tail);
        }
        let count = self.pending.len();
        let mut leaves = Vec::with_capacity(count);
        let mut start = block.start;
        for (index, pending) in self.pending.into_iter().enumerate() {
            let end = if index + 1 == count {
                block.end.max(pending.content_range.end)
            } else {
                pending.content_range.end
            };
            let range = start..end;
            let folds: Vec<_> = self.map.folds_in(&range).map(|fold| fold.range).collect();
            start = end;
            leaves.push(Leaf {
                range,
                content_range: pending.content_range,
                kind: pending.kind,
                containers: pending.containers,
                runs: into_runs(&pending.spans, &folds),
            });
        }
        leaves
    }
}

/// The level of a heading from its first marker: the length of an ATX `#`
/// run, `1` for a `=` underline and `2` for a `-` underline.
fn heading_level(heading: &RedNode) -> u8 {
    let marker = heading
        .child_nodes()
        .find(|child| child.kind() == SyntaxKind::HeadingMarker);
    let token = marker.and_then(|marker| {
        marker.children().find_map(|element| match element {
            RedElement::Token(token) => Some(token),
            RedElement::Node(_) => None,
        })
    });
    match token.map(|token| (token.kind(), BufferOffset::range_len(&token.range()))) {
        Some((TokenKind::HashRun, len)) => u8::try_from(len).unwrap_or(6).clamp(1, 6),
        Some((TokenKind::HyphenRun, _)) => 2,
        _ => 1,
    }
}
