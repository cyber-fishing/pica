//! The safety net: edits are kept only while the incrementally reparsed
//! affected top-level block range reads structurally the same as before.
//!
//! "Reads the same" is a structural fingerprint of the concrete syntax tree:
//! node kinds and nesting, and every token's text, with insignificant
//! whitespace (padding, line endings, blank runs, container prefixes,
//! delimiter-row dash counts) left out. Code, math, HTML, frontmatter and
//! code spans are compared byte for byte.
//!
//! Verification uses [`SyntaxTree::reparse`] + [`SyntaxTree::changed_blocks_since`]
//! so formatting one block inside a 1M-character document fingerprints only
//! the affected top-level block window instead of copying and reparsing the
//! whole document.

use std::ops::Range;

use pica_buffer::{InputEdit, Rope, TextEdit, TextSource};
use pica_markdown::cst::code_block_text;
use pica_markdown::{RedElement, SyntaxKind, SyntaxTree, TokenKind};

#[derive(Debug, PartialEq, Eq)]
enum Entry {
    Open(SyntaxKind),
    Close,
    Token(TokenKind, String),
    CodeText(String),
}

/// Keeps the groups whose edits leave the structural fingerprint unchanged,
/// searching by bisection so a few bad blocks do not cost every other block
/// its edits.
pub(super) fn accept(
    text: &Rope,
    tree: &SyntaxTree,
    groups: &[Vec<TextEdit>],
    coalesce_plain_text: bool,
) -> Vec<TextEdit> {
    if groups.is_empty() {
        return Vec::new();
    }
    let check = Check {
        text,
        tree,
        groups,
        coalesce_plain_text,
    };
    let mut kept = Vec::new();
    let all: Vec<usize> = (0..groups.len()).collect();
    check.extend(&mut kept, &all);
    kept.iter()
        .filter_map(|&index| groups.get(index))
        .flatten()
        .cloned()
        .collect()
}

struct Check<'a> {
    text: &'a Rope,
    tree: &'a SyntaxTree,
    groups: &'a [Vec<TextEdit>],
    coalesce_plain_text: bool,
}

impl Check<'_> {
    /// Adds `candidates` (ascending) to `kept` as far as they hold.
    fn extend(&self, kept: &mut Vec<usize>, candidates: &[usize]) {
        let mut trial = kept.clone();
        trial.extend_from_slice(candidates);
        if self.holds(&trial) {
            *kept = trial;
        } else if candidates.len() > 1 {
            let (front, back) = candidates.split_at(candidates.len() / 2);
            self.extend(kept, front);
            self.extend(kept, back);
        }
    }

    fn holds(&self, selection: &[usize]) -> bool {
        let edits: Vec<TextEdit> = selection
            .iter()
            .filter_map(|&index| self.groups.get(index))
            .flatten()
            .cloned()
            .collect();
        if edits.is_empty() {
            return true;
        }
        let mut edited = self.text.clone();
        if edited.apply_edits(&edits).is_err() {
            return false;
        }
        let Some(input) = InputEdit::covering(&edits) else {
            return true;
        };
        let reparsed = self.tree.reparse(&edited, input);
        if reparsed.references() != self.tree.references() {
            return false;
        }
        match reparsed.changed_blocks_since(self.tree.id()) {
            Some(change) => {
                fingerprint_blocks(self.tree, self.text, change.old, self.coalesce_plain_text)
                    == fingerprint_blocks(&reparsed, &edited, change.new, self.coalesce_plain_text)
            }
            None => {
                fingerprint_blocks(
                    self.tree,
                    self.text,
                    0..self.tree.top_level_count(),
                    self.coalesce_plain_text,
                ) == fingerprint_blocks(
                    &reparsed,
                    &edited,
                    0..reparsed.top_level_count(),
                    self.coalesce_plain_text,
                )
            }
        }
    }
}

/// How the tokens below a node are compared.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Insignificant whitespace is left out.
    Plain,
    /// Every byte counts.
    Literal,
    /// Like `Plain`, and a run of dashes counts as one dash.
    Delimiter,
}

enum Work {
    Visit(RedElement, Mode),
    Close,
}

fn fingerprint_blocks(
    tree: &SyntaxTree,
    text: &impl TextSource,
    block_range: Range<usize>,
    coalesce_plain_text: bool,
) -> Vec<Entry> {
    let mut entries = Vec::new();
    for block_idx in block_range {
        let Some(block) = tree.top_level_block(block_idx) else {
            continue;
        };
        if block.kind() == SyntaxKind::BlankLines {
            continue;
        }
        let mut stack = vec![Work::Visit(RedElement::Node(block), Mode::Plain)];
        while let Some(work) = stack.pop() {
            let (element, mode) = match work {
                Work::Close => {
                    entries.push(Entry::Close);
                    continue;
                }
                Work::Visit(element, mode) => (element, mode),
            };
            match element {
                RedElement::Token(token) => {
                    let source = text.slice(token.range());
                    let insignificant = match token.kind() {
                        TokenKind::Whitespace => source.bytes().all(|b| b == b' ' || b == b'\t'),
                        TokenKind::LineEnding => true,
                        _ => false,
                    };
                    if mode == Mode::Literal || !insignificant {
                        let dashes =
                            mode == Mode::Delimiter && token.kind() == TokenKind::HyphenRun;
                        let text = if dashes {
                            "-".to_owned()
                        } else {
                            source.into_owned()
                        };
                        if coalesce_plain_text
                            && mode == Mode::Plain
                            && token.kind() == TokenKind::Text
                            && let Some(Entry::Token(TokenKind::Text, prev)) = entries.last_mut()
                        {
                            prev.push_str(&text);
                        } else {
                            entries.push(Entry::Token(token.kind(), text));
                        }
                    }
                }
                RedElement::Node(node) => {
                    let kind = node.kind();
                    if matches!(kind, SyntaxKind::BlankLines | SyntaxKind::ContainerPrefix) {
                        continue;
                    }
                    entries.push(Entry::Open(kind));
                    if matches!(
                        kind,
                        SyntaxKind::FencedCodeBlock | SyntaxKind::IndentedCodeBlock
                    ) {
                        entries.push(Entry::CodeText(code_block_text(text, &node)));
                    }
                    stack.push(Work::Close);
                    let node = if kind == SyntaxKind::InlineContent {
                        tree.inline(text, &node)
                    } else {
                        node
                    };
                    let mode = match kind {
                        _ if mode == Mode::Literal || is_literal(kind) => Mode::Literal,
                        SyntaxKind::TableDelimiterRow => Mode::Delimiter,
                        _ => mode,
                    };
                    let children: Vec<RedElement> = node.children().collect();
                    stack.extend(
                        children
                            .into_iter()
                            .rev()
                            .map(|child| Work::Visit(child, mode)),
                    );
                }
            }
        }
    }
    entries
}

/// Kinds whose whitespace is content.
fn is_literal(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::CodeSpan
            | SyntaxKind::InlineMath
            | SyntaxKind::InlineHtml
            | SyntaxKind::Autolink
            | SyntaxKind::Destination
            | SyntaxKind::Title
            | SyntaxKind::CodeBody
            | SyntaxKind::FrontmatterBody
            | SyntaxKind::MathBody
            | SyntaxKind::HtmlBlock
            | SyntaxKind::IndentedCodeBlock
            | SyntaxKind::InfoString
    )
}
