//! Flattening a top-level block into leaves with their container stacks.
//!
//! The walk keeps the open containers in a vector and uses an explicit work
//! stack, so nesting depth costs heap, not call stack.

mod finish;

use std::ops::Range;

use pica_buffer::{BufferOffset, Rope, TextSource};
use pica_markdown::cst::footnote_id;
use pica_markdown::{RedElement, RedNode, RedToken, SyntaxKind, SyntaxTree, TokenKind};

use super::types::{Container, Leaf, LeafKind, ListMarker, RunStyle, TokenClass};
use super::walk::{Span, Walk};
use crate::FoldSource;

/// The text of tokens from the same syntax tree.
fn tokens_text(text: &Rope, tokens: &[RedToken]) -> String {
    let mut out = String::new();
    for token in tokens {
        out.push_str(&text.slice(token.range()));
    }
    out
}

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
    map: &impl FoldSource,
    block: RedNode,
) -> Vec<Leaf> {
    let (flattener, block_range) = flatten(text, syntax, map, block);
    flattener.finish(&block_range, &mut |_: &[Leaf]| {
        std::iter::once(0..usize::MAX).collect()
    })
}

/// Returns the leaves of the top-level `block`, in document order, with the
/// runs of only the leaves `select` picks.
///
/// `select` sees every leaf with empty runs and answers with the ranges of
/// leaf indices to fill in. Leaves outside them keep their range, kind and
/// containers, so the leaf count and indices do not depend on the selection;
/// their styling (the inline resolution that dominates the cost of a large
/// list) is never computed.
pub(super) fn leaves_selected(
    text: &Rope,
    syntax: &SyntaxTree,
    map: &impl FoldSource,
    block: RedNode,
    select: &mut dyn FnMut(&[Leaf]) -> Vec<Range<usize>>,
) -> Vec<Leaf> {
    let (flattener, block_range) = flatten(text, syntax, map, block);
    flattener.finish(&block_range, select)
}

/// Walks the structure of `block`, recording every leaf without styling it.
fn flatten<'a, F: FoldSource>(
    text: &'a Rope,
    syntax: &'a SyntaxTree,
    map: &'a F,
    block: RedNode,
) -> (Flattener<'a, F>, Range<BufferOffset>) {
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
    (flattener, block_range)
}

/// Where the inline spans of a leaf come from.
enum Body {
    /// Spans that were cheap to compute when the leaf was recorded.
    Spans(Vec<Span>),
    /// A block node walked only if its leaf's runs are asked for.
    Node {
        node: RedNode,
        base: RunStyle,
        resolve_inline: bool,
    },
}

/// A leaf whose runs are not computed yet: the last leaf of a block also
/// takes the bytes after its content, which are only known at the end.
struct Pending {
    content_range: Range<BufferOffset>,
    kind: LeafKind,
    containers: Vec<Container>,
    /// Where the container markers between the previous leaf and this one lie.
    lead: Range<BufferOffset>,
    body: Body,
}

struct Flattener<'a, F> {
    text: &'a Rope,
    syntax: &'a SyntaxTree,
    map: &'a F,
    /// Every token of the block, in order.
    tokens: Vec<RedToken>,
    /// Where the previous leaf ended.
    cursor: BufferOffset,
    containers: Vec<Container>,
    /// For each open container, how many leaves existed when it opened.
    opened: Vec<usize>,
    pending: Vec<Pending>,
}

impl<F: FoldSource> Flattener<'_, F> {
    fn visit(&mut self, node: RedNode, ordinal: Option<u64>, stack: &mut Vec<Work>) {
        match node.kind() {
            SyntaxKind::BlockQuote => self.open(node, Container::Quote, stack),
            SyntaxKind::Callout => {
                let (kind, fold) = self.callout_kind_and_fold(&node);
                let range = node.range();
                let elements: Vec<RedElement> = node.children().collect();
                self.containers
                    .push(Container::Callout { kind, range, fold });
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
                let id = footnote_id(self.text, &node).unwrap_or_default();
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
            (None, Some(number)) => ListMarker::Ordered {
                number,
                delimiter: self.item_delimiter(item),
            },
            (None, None) => ListMarker::Bullet,
        }
    }

    /// The delimiter character of an ordered list item (`.` or `)`).
    fn item_delimiter(&self, item: &RedNode) -> char {
        let Some(marker) = item
            .child_nodes()
            .find(|child| child.kind() == SyntaxKind::ListMarker)
        else {
            return '.';
        };
        let slice = self.text.slice(marker.range());
        if slice.ends_with(')') { ')' } else { '.' }
    }

    /// The lowercased type of a callout from `[!TYPE]` plus its optional fold
    /// modifier (`-` -> `Some(true)` collapsed by default, `+` -> `Some(false)`
    /// expanded by default).
    fn callout_kind_and_fold(&self, callout: &RedNode) -> (String, Option<bool>) {
        let Some(header) = callout
            .child_nodes()
            .find(|child| child.kind() == SyntaxKind::CalloutHeader)
        else {
            return (String::new(), None);
        };
        let raw_tokens: Vec<RedToken> = header
            .children()
            .filter_map(|element| match element {
                RedElement::Token(token) => Some(token),
                RedElement::Node(_) => None,
            })
            .collect();
        let tokens: Vec<RedToken> = raw_tokens
            .iter()
            .skip_while(|token| token.kind() != TokenKind::Bang)
            .skip(1)
            .take_while(|token| token.kind() != TokenKind::CloseBracket)
            .cloned()
            .collect();
        let kind = tokens_text(self.text, &tokens).to_lowercase();
        let fold = raw_tokens
            .iter()
            .position(|token| token.kind() == TokenKind::CloseBracket)
            .and_then(|idx| raw_tokens.get(idx + 1))
            .and_then(|after| match self.text.slice(after.range()).as_ref() {
                "-" => Some(true),
                "+" => Some(false),
                _ => None,
            });
        (kind, fold)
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
                None => self.record(end..end, LeafKind::Blank, Body::Spans(Vec::new())),
            }
        }
        self.containers.pop();
    }

    /// Records an empty line, including any container markers ahead of its
    /// line ending.
    fn blank_line(&mut self, ending: Range<BufferOffset>) {
        let span = Span {
            range: ending.clone(),
            style: RunStyle::SYNTAX,
            class: TokenClass::Marker,
            link: None,
            line_ending: true,
            footnote_node_start: None,
        };
        self.record(ending, LeafKind::Blank, Body::Spans(vec![span]));
    }

    /// Gives every line between the previous leaf and `until` that holds no
    /// leaf of its own (the opening line of a container whose first child
    /// starts later) a leaf in the containers open at that line, so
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
        self.push_leaf(
            range,
            LeafKind::CalloutTitle { marker, title },
            Body::Spans(spans),
        );
    }

    /// Presents a leaf block node.
    fn leaf(&mut self, node: &RedNode, kind: LeafKind, base: RunStyle, resolve_inline: bool) {
        let body = Body::Node {
            node: node.clone(),
            base,
            resolve_inline,
        };
        self.push_leaf(node.range(), kind, body);
    }

    /// Records a leaf after the empty lines before it.
    fn push_leaf(&mut self, content_range: Range<BufferOffset>, kind: LeafKind, body: Body) {
        self.flush_lines(content_range.start);
        self.record(content_range, kind, body);
    }

    /// Records a leaf in the current containers and marks them as no longer
    /// waiting for their first leaf.
    fn record(&mut self, content_range: Range<BufferOffset>, kind: LeafKind, body: Body) {
        let containers = self.containers.clone();
        for container in &mut self.containers {
            match container {
                Container::ListItem { first, .. } | Container::Footnote { first, .. } => {
                    *first = false;
                }
                Container::Quote | Container::Callout { .. } => {}
            }
        }
        let lead = self.cursor..content_range.start;
        let kind = if matches!(kind, LeafKind::Blank)
            && !containers.is_empty()
            && self
                .text
                .chunks_in_range(lead.start..content_range.end)
                .any(|chunk| !chunk.trim().is_empty())
        {
            LeafKind::ContainerLine
        } else {
            kind
        };
        self.cursor = content_range.end;
        self.pending.push(Pending {
            content_range,
            kind,
            containers,
            lead,
            body,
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
                footnote_node_start: None,
            })
            .collect()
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
