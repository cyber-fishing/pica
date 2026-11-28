//! The safety net: edits are kept only while the reparsed document reads the
//! same as before.
//!
//! "Reads the same" is a structural fingerprint of the concrete syntax tree:
//! node kinds and nesting, and every token's text, with insignificant
//! whitespace (padding, line endings, blank runs, container prefixes,
//! delimiter-row dash counts) left out. Code, math, HTML, frontmatter and
//! code spans are compared byte for byte.

use pica_buffer::{Rope, TextEdit, TextSource};
use pica_markdown::{RedElement, SyntaxKind, SyntaxTree, TokenKind};

#[derive(Debug, PartialEq, Eq)]
enum Entry {
    Open(SyntaxKind),
    Close,
    Token(TokenKind, String),
}

/// Keeps the groups whose edits leave the fingerprint unchanged, searching
/// by bisection so a few bad blocks do not cost every other block its edits.
pub(super) fn accept(text: &Rope, tree: &SyntaxTree, groups: &[Vec<TextEdit>]) -> Vec<TextEdit> {
    let check = Check {
        text,
        tree,
        baseline: fingerprint(tree, text),
        groups,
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
    baseline: Vec<Entry>,
    groups: &'a [Vec<TextEdit>],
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
        let mut edited = self.text.clone();
        if edited.apply_edits(&edits).is_err() {
            return false;
        }
        let reparsed = SyntaxTree::parse(&edited, self.tree.dialect());
        fingerprint(&reparsed, &edited) == self.baseline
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

fn fingerprint(tree: &SyntaxTree, text: &impl TextSource) -> Vec<Entry> {
    let mut entries = Vec::new();
    let mut stack = vec![Work::Visit(RedElement::Node(tree.root()), Mode::Plain)];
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
                    let dashes = mode == Mode::Delimiter && token.kind() == TokenKind::HyphenRun;
                    let text = if dashes {
                        "-".to_owned()
                    } else {
                        source.into_owned()
                    };
                    entries.push(Entry::Token(token.kind(), text));
                }
            }
            RedElement::Node(node) => {
                let kind = node.kind();
                if matches!(kind, SyntaxKind::BlankLines | SyntaxKind::ContainerPrefix) {
                    continue;
                }
                entries.push(Entry::Open(kind));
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
